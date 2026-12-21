use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ember_domain::{
    AgentKey, AgentPresence, AgentProfile, AgentScope, AgentSecret, AgentStatus, ApprovalDecision,
    ApprovalRequest, AskApprovalRequest, CheckpointTaskRequest, CompleteTaskRequest,
    DecideApprovalRequest, DeviceRegistration, DomainError, FailTaskRequest, MemoryActor,
    MemoryEntry, MemoryQuery, Message, Refusal, Task, TaskRun, TaskStatus, Thread,
    UpdateThreadRequest, Work, WorkRules, authorize_memory_delete, authorize_memory_put,
    authorize_memory_update, can_claim_task, clamp_lease_secs, ensure_assignable,
    ensure_running_by, is_registered_agent, may_work, same_project, truncate_fcm_text,
    validate_next_step, verify_hash_ct,
};
use ember_domain::{
    MAX_ACTIVE_PROJECTS, OPEN_TASK_STATUSES, cancel_for_archive, clean_name, ensure_project_open,
    ensure_same_archive, must_read_agent, start_archive, unarchive,
};
use tokio::sync::{Mutex, Notify, RwLock};

use std::collections::BTreeSet;

use ember_domain::{DEFAULT_PROJECT_ID, NewProject, Project, ProjectCounter, may_take, run_of};

use crate::enrollment::machine_set;
use crate::projects::{
    ContentKind, ProjectAdmin, ProjectStore, accepted_with, archivable, backfill_required,
    count_projects, default_project, no_free_slug, prepare_project, project_exists, project_limit,
    project_not_found, repeated_creation, room_for_project,
};
mod agent_keys;
mod enrollment;

use crate::agent_keys::{active_key, key_in_use, key_version};
use crate::repo::KeyAdoption;
use crate::repo::{
    POLL_TASK_LIMIT, Polled, Repository, apply_thread_update, claimable_at_of, filter_memories,
    is_claimable_at,
};

const PREVIEW_MAX_BYTES: usize = 160;

#[derive(Default)]
struct StoreState {
    agents: HashMap<String, AgentProfile>,
    agent_secrets: HashMap<String, AgentSecret>,
    threads: HashMap<String, Thread>,
    messages: HashMap<String, Vec<Message>>,
    tasks: HashMap<String, Task>,
    memories: HashMap<String, MemoryEntry>,
    /// Keyed by `(uid, device_id)`.
    devices: HashMap<(String, String), DeviceRegistration>,
    projects: HashMap<String, Project>,
    project_slugs: HashSet<String>,
    project_counter: Option<ProjectCounter>,
    accepted_files: BTreeSet<String>,
    task_runs: HashMap<String, TaskRun>,
    presence: HashMap<String, AgentPresence>,
    /// Keyed by key hash.
    agent_keys: HashMap<String, AgentKey>,
    /// A new store has no agent that lacks a key document.
    agent_keys_incomplete: bool,
    enrollment: enrollment::Records,
}

impl StoreState {
    fn project_mut(&mut self, id: &str) -> Result<&mut Project, DomainError> {
        self.projects
            .get_mut(id)
            .ok_or_else(|| project_not_found(id))
    }

    fn task_mut(&mut self, id: &str) -> Result<&mut Task, DomainError> {
        self.tasks
            .get_mut(id)
            .ok_or_else(|| DomainError::NotFound(format!("task {id}")))
    }

    /// Read under the lock of the write that depends on it.
    fn ensure_open(&self, project_id: &str) -> Result<(), DomainError> {
        ensure_project_open(self.projects.get(project_id))
    }

    /// The rule of section 8.3 for the agent `agent_id` and `work`, read under
    /// the lock of the write that depends on it. No agent with this id: nothing
    /// to refuse here.
    fn may_work(&self, rules: &WorkRules, agent_id: &str, work: Work<'_>) -> Result<(), Refusal> {
        let Some(agent) = self.agents.get(agent_id) else {
            return missing_agent(agent_id);
        };
        let machine = agent
            .machine_id
            .as_deref()
            .and_then(|id| self.enrollment.machine(id));
        may_work(rules, agent, machine, work)
    }

    /// The task of a request of an agent: its project is compared first, then
    /// the status of the project.
    fn agent_task(&mut self, id: &str, agent: AgentScope<'_>) -> Result<&mut Task, DomainError> {
        agent.ensure_task(self.task_mut(id)?)?;
        self.ensure_open(agent.project_id)?;
        self.task_mut(id)
    }

    /// Writes the run record of a task, under the lock of the write of the task.
    fn index(&mut self, task: &Task) {
        let agents: Vec<AgentProfile> = self.agents.values().cloned().collect();
        self.task_runs
            .insert(task.id.clone(), run_of(task, &agents));
    }
}

/// Without its record a registered agent has no work.
fn missing_agent(agent_id: &str) -> Result<(), Refusal> {
    if ember_domain::is_registered_id(agent_id) {
        Err(Refusal::Revoked)
    } else {
        Ok(())
    }
}

/// Thread-safe in-memory [`Repository`] for local development and unit tests.
#[derive(Clone, Default)]
pub struct InMemoryRepository {
    state: Arc<RwLock<StoreState>>,
    hooks: Arc<Mutex<Hooks>>,
    rules: WorkRules,
}

/// What a test makes the store do, to set the order of two requests or to make
/// one fail.
#[derive(Default)]
struct Hooks {
    pauses: HashMap<&'static str, Gate>,
    no_system_messages: bool,
    uncancellable: HashSet<String>,
    refuse_first: Option<Refusals>,
    cancel_takes: Option<std::time::Duration>,
}

/// The task that [`InMemoryRepository::refuse_first_cancel`] refuses.
#[derive(Clone, Default)]
pub struct Refusals(Arc<std::sync::Mutex<(Option<String>, usize)>>);

impl Refusals {
    /// How often an archive tried to cancel it.
    pub fn attempts(&self) -> usize {
        self.0.lock().expect("refusals").1
    }

    fn refuses(&self, task_id: &str) -> bool {
        let mut held = self.0.lock().expect("refusals");
        let refused = held.0.get_or_insert_with(|| task_id.to_owned()) == task_id;
        held.1 += usize::from(refused);
        refused
    }
}

/// One pause of the store. See [`InMemoryRepository::pause_at`].
#[derive(Clone, Default)]
pub struct Gate {
    reached: Arc<Notify>,
    resume: Arc<Notify>,
}

impl Gate {
    /// The side of the store: says that it got here, and waits.
    pub(crate) async fn hold(&self) {
        self.reached.notify_one();
        self.resume.notified().await;
    }

    pub async fn reached(&self) {
        self.reached.notified().await;
    }

    pub fn resume(&self) {
        self.resume.notify_one();
    }
}

impl InMemoryRepository {
    pub fn new() -> Self {
        Self::default()
    }

    /// For tests: the next `"open_task_ids"` or `"task_completed"` waits after
    /// its work, before it returns.
    pub async fn pause_at(&self, point: &'static str) -> Gate {
        let gate = Gate::default();
        self.hooks.lock().await.pauses.insert(point, gate.clone());
        gate
    }

    /// For tests: an archive can never cancel this task.
    pub async fn refuse_to_cancel(&self, task_id: &str) {
        let mut hooks = self.hooks.lock().await;
        hooks.uncancellable.insert(task_id.to_owned());
    }

    /// For tests: the first task that an archive tries to cancel can never be
    /// cancelled.
    pub async fn refuse_first_cancel(&self) -> Refusals {
        let refusals = Refusals::default();
        self.hooks.lock().await.refuse_first = Some(refusals.clone());
        refusals
    }

    /// For tests: each cancel of an archive takes this long.
    pub async fn cancel_takes(&self, time: std::time::Duration) {
        self.hooks.lock().await.cancel_takes = Some(time);
    }

    /// For tests: what no request can do before E3 and E4, revoke a machine or
    /// give it places in use.
    pub async fn alter_machine(&self, machine_id: &str, revoked: bool, places_used: u32) {
        let mut state = self.state.write().await;
        state.enrollment.alter(machine_id, revoked, places_used);
    }

    /// For tests: what E4 does when it releases the place of an agent.
    pub async fn make_dormant(&self, agent_id: &str) {
        let mut state = self.state.write().await;
        let state = &mut *state;
        let Some(agent) = state.agents.get_mut(agent_id) else {
            return;
        };
        agent.registration.dormant_at = Some(Utc::now());
        if std::mem::take(&mut agent.registration.holds_place)
            && let Some(id) = &agent.machine_id
            && let Some(machine) = state.enrollment.machine_mut(id)
        {
            machine.places_used = machine.places_used.saturating_sub(1);
        }
    }

    /// For tests: what E4 does for a revoke of a machine with its agents.
    pub async fn disable_machine_agents(&self, machine_id: &str) {
        let mut state = self.state.write().await;
        if let Some(machine) = state.enrollment.machine_mut(machine_id) {
            machine.agents_disabled = true;
        }
    }

    /// For tests: an agent, task, thread or memory from before projects.
    pub async fn forget_project(&self, id: &str) {
        let mut state = self.state.write().await;
        if let Some(agent) = state.agents.get_mut(id) {
            agent.project_id.clear();
        }
        if let Some(task) = state.tasks.get_mut(id) {
            task.project_id.clear();
        }
        if let Some(thread) = state.threads.get_mut(id) {
            thread.project_id.clear();
        }
        if let Some(memory) = state.memories.get_mut(id) {
            memory.project_id.clear();
        }
    }

    /// For tests: a task that an older server wrote again.
    pub async fn forget_starter(&self, task_id: &str) {
        let mut state = self.state.write().await;
        if let Some(task) = state.tasks.get_mut(task_id) {
            task.started_by_uid = None;
        }
    }

    /// For tests: a record that an older server wrote again, and so without
    /// its machine id or its key version.
    pub async fn damage_agent(&self, agent_id: &str, machine_id: bool) {
        let mut state = self.state.write().await;
        if let Some(agent) = state.agents.get_mut(agent_id) {
            if machine_id {
                agent.machine_id = None;
            } else {
                agent.key_version = None;
            }
        }
    }

    /// For tests: General before its document was written.
    pub async fn forget_document_of_general(&self) {
        let mut state = self.state.write().await;
        state.projects.remove(ember_domain::DEFAULT_PROJECT_ID);
    }

    /// For tests: the record of a machine is gone.
    pub async fn forget_machine(&self, id: &str) {
        self.state.write().await.enrollment.forget(id);
    }

    /// For tests: a hash that only `agent_secrets` has, as before E1.
    pub async fn forget_agent_key(&self, hash: &str) {
        self.state.write().await.agent_keys.remove(hash);
    }

    /// For tests: the system messages after this cannot be stored.
    pub async fn refuse_system_messages(&self) {
        self.hooks.lock().await.no_system_messages = true;
    }

    async fn pause(&self, point: &'static str) {
        let gate = self.hooks.lock().await.pauses.remove(point);
        if let Some(gate) = gate {
            gate.hold().await;
        }
    }
}

#[async_trait]
impl ProjectAdmin for InMemoryRepository {
    async fn create_project_with_machines(
        &self,
        new: NewProject,
        machine_ids: &[String],
    ) -> Result<(Project, bool), DomainError> {
        let (mut project, candidates) = prepare_project(new)?;
        project.created_machines = machine_set(machine_ids);
        let mut state = self.state.write().await;
        if let Some(stored) = state.projects.get(&project.id) {
            return repeated_creation(stored, &project).map(|stored| (stored, false));
        }
        let counter = room_for_project(
            state.projects.get(DEFAULT_PROJECT_ID),
            state.project_counter,
        )?;
        let slug = candidates
            .into_iter()
            .find(|slug| !state.project_slugs.contains(slug))
            .ok_or_else(no_free_slug)?;
        project.slug.clone_from(&slug);
        // Refused machines leave nothing written.
        let machines = state.enrollment.with_project(&project)?;
        state.enrollment.write_changed(machines);
        state.project_slugs.insert(slug);
        state.projects.insert(project.id.clone(), project.clone());
        state.project_counter = Some(counter);
        Ok((project, true))
    }

    async fn list_projects(&self) -> Result<Vec<Project>, DomainError> {
        Ok(self.state.read().await.projects.values().cloned().collect())
    }

    async fn rename_project(
        &self,
        id: &str,
        name: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        let name = clean_name(name)?;
        let mut state = self.state.write().await;
        if id == DEFAULT_PROJECT_ID && !state.projects.contains_key(id) {
            state.project_slugs.insert("general".into());
            state.projects.insert(id.to_owned(), default_project(now));
        }
        let project = state.project_mut(id)?;
        project.name = name;
        project.updated_at = now;
        Ok(project.clone())
    }

    async fn archive_project(
        &self,
        id: &str,
        expected: Option<u64>,
        by: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        let mut state = self.state.write().await;
        let mut counter = archivable(id, state.project_counter)?;
        let project = state.project_mut(id)?;
        if start_archive(project, expected, by, now)? {
            let project = project.clone();
            counter.active = counter.active.saturating_sub(1);
            state.project_counter = Some(counter);
            return Ok(project);
        }
        Ok(project.clone())
    }

    async fn open_task_ids_in(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        let ids = self
            .state
            .read()
            .await
            .tasks
            .values()
            .filter(|task| {
                same_project(&task.project_id, project_id)
                    && OPEN_TASK_STATUSES.contains(&task.status)
            })
            .map(|task| task.id.clone())
            .collect();
        self.pause("open_task_ids").await;
        Ok(ids)
    }

    async fn cancel_task_for_archive(
        &self,
        task_id: &str,
        project_id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let (refused, takes) = {
            let hooks = self.hooks.lock().await;
            let refused = hooks.uncancellable.contains(task_id)
                || hooks
                    .refuse_first
                    .as_ref()
                    .is_some_and(|first| first.refuses(task_id));
            (refused, hooks.cancel_takes)
        };
        if let Some(takes) = takes {
            tokio::time::sleep(takes).await;
        }
        if refused {
            return Err(DomainError::Busy("this task cannot be cancelled".into()));
        }
        let mut state = self.state.write().await;
        ensure_same_archive(state.project_mut(project_id)?, archive_seq)?;
        let task = state.task_mut(task_id)?;
        if !cancel_for_archive(task, now) {
            return Ok(false);
        }
        let task = task.clone();
        state.index(&task);
        Ok(true)
    }

    async fn finish_archive(
        &self,
        id: &str,
        archive_seq: u64,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        let mut state = self.state.write().await;
        let project = state.project_mut(id)?;
        ensure_same_archive(project, archive_seq)?;
        project.cleanup_pending = false;
        project.updated_at = now;
        Ok(project.clone())
    }

    async fn unarchive_project(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<Project, DomainError> {
        let mut state = self.state.write().await;
        let mut counter = state.project_counter.ok_or_else(backfill_required)?;
        let mut project = state.project_mut(id)?.clone();
        if unarchive(&mut project, now)? {
            if counter.active >= MAX_ACTIVE_PROJECTS {
                return Err(project_limit());
            }
            counter.active += 1;
            state.project_counter = Some(counter);
            state.projects.insert(id.to_owned(), project.clone());
        }
        Ok(project)
    }
}

#[async_trait]
impl Repository for InMemoryRepository {
    async fn create_agent(
        &self,
        mut profile: AgentProfile,
        secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError> {
        let mut state = self.state.write().await;
        state.ensure_open(&profile.project_id)?;
        if state.agents.contains_key(&profile.id) {
            return Err(DomainError::Conflict(format!(
                "agent {} already exists",
                profile.id
            )));
        }
        if state.agents.values().any(|a| a.slug == profile.slug) {
            return Err(DomainError::Conflict(format!(
                "agent slug {} already exists",
                profile.slug
            )));
        }
        if state.agent_keys.contains_key(&secret.key_hash)
            || state.holds_hash(&secret.key_hash, &profile.id)
        {
            return Err(key_in_use());
        }
        // A registered agent has its keys only in `agent_keys`.
        let registered = is_registered_agent(&profile);
        if registered {
            profile.key_version = Some(key_version(&profile));
        }
        let key = active_key(&profile, key_version(&profile));
        state.agent_keys.insert(secret.key_hash.clone(), key);
        state.agents.insert(profile.id.clone(), profile.clone());
        if !registered {
            state.agent_secrets.insert(profile.id.clone(), secret);
        }
        Ok(profile)
    }

    async fn get_agent(&self, agent_id: &str) -> Result<AgentProfile, DomainError> {
        let state = self.state.read().await;
        state
            .agents
            .get(agent_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("agent {agent_id}")))
    }

    async fn get_agent_by_slug(&self, slug: &str) -> Result<Option<AgentProfile>, DomainError> {
        let state = self.state.read().await;
        Ok(state.agents.values().find(|a| a.slug == slug).cloned())
    }

    async fn find_agents_by_slugs(
        &self,
        slugs: &[String],
    ) -> Result<Vec<AgentProfile>, DomainError> {
        let state = self.state.read().await;
        Ok(state
            .agents
            .values()
            .filter(|a| slugs.contains(&a.slug))
            .cloned()
            .collect())
    }

    async fn list_agents(&self) -> Result<Vec<AgentProfile>, DomainError> {
        let state = self.state.read().await;
        let mut agents: Vec<AgentProfile> = state.agents.values().cloned().collect();
        agents.sort_by_key(|a| a.created_at);
        Ok(agents)
    }

    async fn find_agent_by_key_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<(AgentProfile, AgentSecret)>, DomainError> {
        let state = self.state.read().await;
        for secret in state.agent_secrets.values() {
            if verify_hash_ct(&secret.key_hash, key_hash)
                && let Some(profile) = state.agents.get(&secret.agent_id)
            {
                return Ok(Some((profile.clone(), secret.clone())));
            }
        }
        Ok(None)
    }

    async fn authenticate_agent_key(&self, key_hash: &str) -> Result<AgentProfile, DomainError> {
        self.state.write().await.authenticate(key_hash)
    }

    async fn agent_ids(&self) -> Result<Vec<String>, DomainError> {
        Ok(self.state.read().await.agents.keys().cloned().collect())
    }

    async fn adopt_agent_key(
        &self,
        agent_id: &str,
        dry_run: bool,
    ) -> Result<KeyAdoption, DomainError> {
        Ok(self.state.write().await.backfill_key(agent_id, dry_run))
    }

    async fn set_agent_keys_mark(&self, at: Option<DateTime<Utc>>) -> Result<(), DomainError> {
        self.state.write().await.agent_keys_incomplete = at.is_none();
        Ok(())
    }

    async fn agent_keys_complete(&self) -> Result<bool, DomainError> {
        Ok(!self.state.read().await.agent_keys_incomplete)
    }

    async fn rotate_agent_key_as(
        &self,
        agent_id: &str,
        uid: &str,
        new_secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError> {
        self.state
            .write()
            .await
            .rotate_key(agent_id, uid, new_secret)
    }

    fn with_rules(&self, rules: WorkRules) -> Arc<dyn Repository> {
        Arc::new(Self {
            rules,
            ..self.clone()
        })
    }

    async fn revoke_agent_as(
        &self,
        agent_id: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<AgentProfile, DomainError> {
        self.state.write().await.revoke_key(agent_id, uid, now)
    }

    async fn mark_mentions_read(
        &self,
        agent_id: &str,
        read_up_to: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        let agent = state
            .agents
            .get_mut(agent_id)
            .ok_or_else(|| DomainError::NotFound(format!("agent {agent_id}")))?;
        agent.mentions_read_at = Some(read_up_to);
        Ok(())
    }

    async fn put_presence(
        &self,
        agent_id: &str,
        presence: AgentPresence,
    ) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        state.presence.insert(agent_id.to_owned(), presence);
        Ok(())
    }

    async fn get_presence(&self, agent_id: &str) -> Result<Option<AgentPresence>, DomainError> {
        Ok(self.state.read().await.presence.get(agent_id).copied())
    }

    async fn list_presence(&self) -> Result<HashMap<String, AgentPresence>, DomainError> {
        Ok(self.state.read().await.presence.clone())
    }

    async fn get_task_run(&self, task_id: &str) -> Result<Option<TaskRun>, DomainError> {
        Ok(self.state.read().await.task_runs.get(task_id).cloned())
    }

    async fn create_thread(&self, thread: Thread) -> Result<Thread, DomainError> {
        let mut state = self.state.write().await;
        if state.threads.contains_key(&thread.id) {
            return Err(DomainError::Conflict(format!(
                "thread {} already exists",
                thread.id
            )));
        }
        state.threads.insert(thread.id.clone(), thread.clone());
        state.messages.entry(thread.id.clone()).or_default();
        Ok(thread)
    }

    async fn get_thread(&self, thread_id: &str) -> Result<Thread, DomainError> {
        let state = self.state.read().await;
        state
            .threads
            .get(thread_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("thread {thread_id}")))
    }

    async fn list_threads(&self) -> Result<Vec<Thread>, DomainError> {
        let state = self.state.read().await;
        let mut threads: Vec<Thread> = state.threads.values().cloned().collect();
        threads.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        Ok(threads)
    }

    async fn update_thread(
        &self,
        thread_id: &str,
        req: UpdateThreadRequest,
        now: DateTime<Utc>,
    ) -> Result<Thread, DomainError> {
        let mut state = self.state.write().await;
        let thread = state
            .threads
            .get_mut(thread_id)
            .ok_or_else(|| DomainError::NotFound(format!("thread {thread_id}")))?;
        apply_thread_update(thread, req, now);
        Ok(thread.clone())
    }

    async fn mark_thread_read(&self, thread_id: &str, uid: &str) -> Result<Thread, DomainError> {
        let mut state = self.state.write().await;
        let thread = state
            .threads
            .get_mut(thread_id)
            .ok_or_else(|| DomainError::NotFound(format!("thread {thread_id}")))?;
        thread.unread_by.insert(uid.to_owned(), false);
        Ok(thread.clone())
    }

    async fn append_message(
        &self,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError> {
        if msg.role == ember_domain::MessageRole::System
            && self.hooks.lock().await.no_system_messages
        {
            return Err(DomainError::Conflict("the message is not stored".into()));
        }
        let mut state = self.state.write().await;
        // The preview is the one of the message that `list_messages` puts last.
        let key = (msg.created_at, &msg.id);
        let newest = state
            .messages
            .get(&msg.thread_id)
            .is_none_or(|kept| kept.iter().all(|m| (m.created_at, &m.id) <= key));
        let thread = state
            .threads
            .get_mut(&msg.thread_id)
            .ok_or_else(|| DomainError::NotFound(format!("thread {}", msg.thread_id)))?;
        if newest {
            thread.last_message_at = Some(msg.created_at);
            thread.last_message_preview = Some(truncate_fcm_text(&msg.content, PREVIEW_MAX_BYTES));
        }
        thread.updated_at = thread.updated_at.max(msg.created_at);
        for uid in unread_uids {
            thread.unread_by.insert(uid.clone(), true);
        }
        state
            .messages
            .entry(msg.thread_id.clone())
            .or_default()
            .push(msg.clone());
        Ok(msg)
    }

    async fn append_message_in(
        &self,
        project_id: &str,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError> {
        // A project never changes, so the check holds for the write below.
        let own = self
            .state
            .read()
            .await
            .threads
            .get(&msg.thread_id)
            .is_some_and(|thread| same_project(&thread.project_id, project_id));
        if !own {
            return Err(DomainError::NotFound(format!("thread {}", msg.thread_id)));
        }
        self.append_message(msg, unread_uids).await
    }

    async fn list_messages(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> Result<Vec<Message>, DomainError> {
        let state = self.state.read().await;
        if !state.threads.contains_key(thread_id) {
            return Err(DomainError::NotFound(format!("thread {thread_id}")));
        }
        let mut msgs = state.messages.get(thread_id).cloned().unwrap_or_default();
        msgs.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        if limit > 0 && msgs.len() > limit {
            let start = msgs.len() - limit;
            msgs = msgs.split_off(start);
        }
        Ok(msgs)
    }

    async fn list_recent_mentions(
        &self,
        agent_slug: &str,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<Message>, DomainError> {
        let state = self.state.read().await;
        let slug_lower = agent_slug.to_ascii_lowercase();
        let mut matched: Vec<Message> = state
            .messages
            .values()
            .flat_map(|list| list.iter())
            .filter(|msg| {
                msg.mentions
                    .iter()
                    .any(|m| m.to_ascii_lowercase() == slug_lower)
                    && since.is_none_or(|cutoff| msg.created_at > cutoff)
            })
            .cloned()
            .collect();
        matched.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        if limit > 0 {
            matched.truncate(limit);
        }
        Ok(matched)
    }

    async fn create_task(&self, mut task: Task) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        if let Some(thread) = state.threads.get(&task.thread_id) {
            task.project_id.clone_from(&thread.project_id);
        }
        state.ensure_open(&task.project_id)?;
        if let Some(key) = task.idempotency_key.as_deref()
            && let Some(existing) = state.tasks.values().find(|t| {
                t.thread_id == task.thread_id && t.idempotency_key.as_deref() == Some(key)
            })
        {
            return Ok(existing.clone());
        }
        if let Some(assigned) = task
            .assigned_agent_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            ensure_assignable(state.agents.get(assigned), &task.project_id)?;
            state
                .may_work(&self.rules, assigned, Work::of(&task, true))
                .map_err(Refusal::for_person)?;
        }
        if state.tasks.contains_key(&task.id) {
            return Err(DomainError::Conflict(format!(
                "task {} already exists",
                task.id
            )));
        }
        state.tasks.insert(task.id.clone(), task.clone());
        state.index(&task);
        Ok(task)
    }

    async fn get_task(&self, task_id: &str) -> Result<Task, DomainError> {
        let state = self.state.read().await;
        state
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("task {task_id}")))
    }

    async fn list_tasks(
        &self,
        status: Option<TaskStatus>,
        thread_id: Option<&str>,
    ) -> Result<Vec<Task>, DomainError> {
        let state = self.state.read().await;
        let mut tasks: Vec<Task> = state
            .tasks
            .values()
            .filter(|t| {
                status.is_none_or(|s| t.status == s)
                    && thread_id.is_none_or(|tid| t.thread_id == tid)
            })
            .cloned()
            .collect();
        tasks.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(tasks)
    }

    async fn poll_claimable_tasks(
        &self,
        agent: &AgentProfile,
        now: DateTime<Utc>,
    ) -> Result<Polled, DomainError> {
        let mut state = self.state.write().await;
        let mut offered: Vec<(DateTime<Utc>, String)> = state
            .task_runs
            .iter()
            .filter(|(_, run)| run.poll_keys.contains(&agent.id))
            .filter_map(|(id, run)| Some((run.claimable_at.filter(|at| *at <= now)?, id.clone())))
            .collect();
        offered.sort();
        offered.truncate(POLL_TASK_LIMIT);
        let mut polled = Polled {
            // The records and their tasks. A query costs one read at least.
            documents_read: offered.len().max(1) + offered.len(),
            tasks: Vec::new(),
        };
        for (_, id) in offered {
            let state = &mut *state;
            match state.tasks.get(&id) {
                Some(task) if may_take(task, agent) => {
                    if is_claimable_at(task, now) {
                        polled.tasks.push(task.clone());
                    }
                    // A record that says something else would be found again.
                    if let Some(run) = state.task_runs.get_mut(&id) {
                        run.claimable_at = claimable_at_of(task, Some(run), None, now);
                        run.status = task.status;
                    }
                }
                _ => {
                    if let Some(run) = state.task_runs.get_mut(&id) {
                        run.poll_keys.retain(|key| key != &agent.id);
                    }
                }
            }
        }
        polled.tasks.sort_by_key(|a| a.created_at);
        Ok(polled)
    }

    async fn claim_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        lease_secs: u64,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state.agent_task(task_id, agent)?.clone();
        if must_read_agent(&self.rules, agent.id) {
            state
                .may_work(&self.rules, agent.id, Work::of(&task, true))
                .map_err(|refused| refused.for_claim(task_id))?;
        }
        let task = state.task_mut(task_id)?;
        can_claim_task(task, agent.id, now)?;
        let clamped = clamp_lease_secs(Some(lease_secs));
        task.status = TaskStatus::Running;
        task.claimed_by_agent_id = Some(agent.id.to_owned());
        task.lease_expires_at = Some(now + Duration::seconds(clamped as i64));
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        Ok(task)
    }

    async fn checkpoint_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: CheckpointTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state.agent_task(task_id, agent)?.clone();
        ensure_running_by(&task, agent.id)?;
        if must_read_agent(&self.rules, agent.id) {
            state
                .may_work(&self.rules, agent.id, Work::of(&task, true))
                .map_err(|refused| refused.for_running(task_id))?;
        }
        let task = state.task_mut(task_id)?;
        let next_step = validate_next_step(task)?;
        task.step_count = next_step;
        if let Some(cp) = req.checkpoint_state {
            task.checkpoint_state = Some(cp);
        }
        let lease = clamp_lease_secs(req.lease_secs);
        task.lease_expires_at = Some(now + Duration::seconds(lease as i64));
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        Ok(task)
    }

    async fn request_task_approval(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: AskApprovalRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state.agent_task(task_id, agent)?.clone();
        ensure_running_by(&task, agent.id)?;
        if must_read_agent(&self.rules, agent.id) {
            state
                .may_work(&self.rules, agent.id, Work::of(&task, true))
                .map_err(|refused| refused.for_running(task_id))?;
        }
        let task = state.task_mut(task_id)?;
        task.status = TaskStatus::WaitingApproval;
        task.lease_expires_at = None;
        task.approval_request = Some(ApprovalRequest {
            summary: req.summary,
            action_type: req.action_type,
            payload: req.payload,
            requested_at: now,
        });
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        Ok(task)
    }

    async fn decide_task_approval(
        &self,
        task_id: &str,
        decided_by: &str,
        req: DecideApprovalRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| DomainError::NotFound(format!("task {task_id}")))?;
        if req.approved {
            let project_id = task.project_id.clone();
            state.ensure_open(&project_id)?;
        }
        let task = state.task_mut(task_id)?;
        if task.status != TaskStatus::WaitingApproval {
            return Err(DomainError::Conflict(format!(
                "task {task_id} is in status {:?}, expected WaitingApproval",
                task.status
            )));
        }
        if req.approved {
            let work = task.clone();
            if let Some(agent_id) = work
                .claimed_by_agent_id
                .as_deref()
                .or(work.assigned_agent_id.as_deref())
            {
                let work = Work {
                    assigned: Some(agent_id),
                    started_by: Some(decided_by),
                    ..Work::of(&work, true)
                };
                state
                    .may_work(&self.rules, agent_id, work)
                    .map_err(Refusal::for_person)?;
            }
        }
        let task = state.task_mut(task_id)?;
        task.approval_decision = Some(ApprovalDecision {
            approved: req.approved,
            decided_by: decided_by.to_owned(),
            comment: req.comment,
            decided_at: now,
        });
        if req.approved {
            task.assigned_agent_id = task
                .claimed_by_agent_id
                .clone()
                .or_else(|| task.assigned_agent_id.clone());
            task.started_by_uid = Some(decided_by.to_owned());
            task.status = TaskStatus::Queued;
        } else {
            task.status = TaskStatus::Cancelled;
        }
        task.claimed_by_agent_id = None;
        task.lease_expires_at = None;
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        Ok(task)
    }

    async fn complete_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: CompleteTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state.agent_task(task_id, agent)?;
        ensure_running_by(task, agent.id)?;
        task.status = TaskStatus::Completed;
        task.result_summary = Some(req.result_summary);
        task.artifact_ids = req.artifact_ids;
        task.lease_expires_at = None;
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        drop(state);
        self.pause("task_completed").await;
        Ok(task)
    }

    async fn fail_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: FailTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state.agent_task(task_id, agent)?;
        ensure_running_by(task, agent.id)?;
        task.status = TaskStatus::Failed;
        task.error_msg = Some(req.error_msg);
        task.lease_expires_at = None;
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        Ok(task)
    }

    async fn cancel_task(&self, task_id: &str, now: DateTime<Utc>) -> Result<Task, DomainError> {
        let mut state = self.state.write().await;
        let task = state
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| DomainError::NotFound(format!("task {task_id}")))?;
        if task.status.is_terminal() {
            return Err(DomainError::Conflict(format!(
                "task {task_id} is already in terminal status {:?}",
                task.status
            )));
        }
        task.status = TaskStatus::Cancelled;
        task.claimed_by_agent_id = None;
        task.lease_expires_at = None;
        task.updated_at = now;
        let task = task.clone();
        state.index(&task);
        Ok(task)
    }

    async fn put_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<MemoryEntry, DomainError> {
        let mut state = self.state.write().await;
        let entry = authorize_memory_put(actor, state.memories.get(&entry.id), entry)?;
        state.memories.insert(entry.id.clone(), entry.clone());
        Ok(entry)
    }

    async fn get_memory(&self, memory_id: &str) -> Result<Option<MemoryEntry>, DomainError> {
        Ok(self.state.read().await.memories.get(memory_id).cloned())
    }

    async fn update_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<MemoryEntry, DomainError> {
        let mut state = self.state.write().await;
        let id = entry.id.clone();
        let entry = authorize_memory_update(actor, &id, state.memories.get(&id), entry)?;
        state.memories.insert(id, entry.clone());
        Ok(entry)
    }

    async fn query_memories(
        &self,
        actor: &MemoryActor,
        query: &MemoryQuery,
    ) -> Result<Vec<MemoryEntry>, DomainError> {
        let state = self.state.read().await;
        Ok(filter_memories(
            state.memories.values().cloned(),
            actor,
            query,
        ))
    }

    async fn delete_memory(&self, actor: &MemoryActor, memory_id: &str) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        let existing = state
            .memories
            .get(memory_id)
            .ok_or_else(|| DomainError::NotFound(format!("memory {memory_id}")))?;
        authorize_memory_delete(actor, existing)?;
        state.memories.remove(memory_id);
        Ok(())
    }

    async fn upsert_device(
        &self,
        reg: DeviceRegistration,
    ) -> Result<DeviceRegistration, DomainError> {
        let mut state = self.state.write().await;
        state.devices.retain(|_, old| {
            let same = old.fcm_token == reg.fcm_token;
            if same && old.uid != reg.uid {
                tracing::warn!(from = %old.uid, to = %reg.uid, "a push token changed its owner");
            }
            !same
        });
        state
            .devices
            .insert((reg.uid.clone(), reg.id.clone()), reg.clone());
        Ok(reg)
    }

    async fn list_devices_for_users(
        &self,
        uids: &[String],
    ) -> Result<Vec<DeviceRegistration>, DomainError> {
        let state = self.state.read().await;
        let devices = state
            .devices
            .values()
            .filter(|d| uids.iter().any(|u| u == &d.uid))
            .cloned()
            .collect();
        Ok(devices)
    }

    async fn delete_device(&self, uid: &str, device_id: &str) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        state
            .devices
            .remove(&(uid.to_owned(), device_id.to_owned()));
        Ok(())
    }

    async fn delete_device_by_token(&self, fcm_token: &str) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        state.devices.retain(|_, d| d.fcm_token != fcm_token);
        Ok(())
    }
}

#[async_trait]
impl ProjectStore for InMemoryRepository {
    async fn create_project(&self, new: NewProject) -> Result<Project, DomainError> {
        let (mut project, candidates) = prepare_project(new)?;
        let mut state = self.state.write().await;
        if state.projects.contains_key(&project.id) {
            return Err(project_exists(&project.id));
        }
        project.slug = candidates
            .into_iter()
            .find(|slug| !state.project_slugs.contains(slug))
            .ok_or_else(no_free_slug)?;
        state.project_slugs.insert(project.slug.clone());
        state.projects.insert(project.id.clone(), project.clone());
        Ok(project)
    }

    async fn get_project(&self, id: &str) -> Result<Option<Project>, DomainError> {
        Ok(self.state.read().await.projects.get(id).cloned())
    }

    async fn ensure_default_project(&self, now: DateTime<Utc>) -> Result<bool, DomainError> {
        let mut state = self.state.write().await;
        if state.projects.contains_key(DEFAULT_PROJECT_ID) {
            return Ok(false);
        }
        let project = default_project(now);
        state.project_slugs.insert(project.slug.clone());
        state.projects.insert(project.id.clone(), project);
        Ok(true)
    }

    async fn ensure_project_counter(&self) -> Result<bool, DomainError> {
        let mut state = self.state.write().await;
        if state.project_counter.is_some() {
            return Ok(false);
        }
        state.project_counter = Some(count_projects(state.projects.values()));
        Ok(true)
    }

    async fn project_counter(&self) -> Result<Option<ProjectCounter>, DomainError> {
        Ok(self.state.read().await.project_counter)
    }

    async fn record_backfill(&self, complete: bool, now: DateTime<Utc>) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        let project = state
            .projects
            .get_mut(DEFAULT_PROJECT_ID)
            .ok_or_else(|| DomainError::NotFound("the default project".into()))?;
        if complete {
            project.backfilled_at = Some(now);
            project.backfill_failed_at = None;
        } else {
            project.backfill_failed_at = Some(now);
        }
        Ok(())
    }

    async fn accepted_files(&self) -> Result<BTreeSet<String>, DomainError> {
        Ok(self.state.read().await.accepted_files.clone())
    }

    async fn accept_files(&self, hashes: &BTreeSet<String>) -> Result<(), DomainError> {
        let mut state = self.state.write().await;
        let all = accepted_with(&state.accepted_files, hashes)?;
        state.accepted_files = all;
        Ok(())
    }

    async fn ids_without_project(&self, kind: ContentKind) -> Result<Vec<String>, DomainError> {
        let state = self.state.read().await;
        fn without<'a>(docs: impl Iterator<Item = (&'a String, &'a String)>) -> Vec<String> {
            let mut ids: Vec<String> = docs
                .filter(|(_, project_id)| project_id.is_empty())
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            ids
        }
        Ok(match kind {
            ContentKind::Thread => without(state.threads.values().map(|d| (&d.id, &d.project_id))),
            ContentKind::Task => without(state.tasks.values().map(|d| (&d.id, &d.project_id))),
            ContentKind::Agent => without(state.agents.values().map(|d| (&d.id, &d.project_id))),
            ContentKind::Memory => without(state.memories.values().map(|d| (&d.id, &d.project_id))),
        })
    }

    async fn add_default_project(
        &self,
        kind: ContentKind,
        ids: &[String],
    ) -> Result<usize, DomainError> {
        let mut state = self.state.write().await;
        let mut written = 0;
        for id in ids {
            let field = match kind {
                ContentKind::Thread => state.threads.get_mut(id).map(|d| &mut d.project_id),
                ContentKind::Task => state.tasks.get_mut(id).map(|d| &mut d.project_id),
                ContentKind::Agent => state.agents.get_mut(id).map(|d| &mut d.project_id),
                ContentKind::Memory => state.memories.get_mut(id).map(|d| &mut d.project_id),
            };
            if let Some(field) = field
                && field.is_empty()
            {
                DEFAULT_PROJECT_ID.clone_into(field);
                written += 1;
            }
        }
        Ok(written)
    }

    async fn active_agents_with_slug(&self, slugs: &[&str]) -> Result<Vec<String>, DomainError> {
        let state = self.state.read().await;
        let mut ids: Vec<String> = state
            .agents
            .values()
            .filter(|a| a.status == AgentStatus::Active && slugs.contains(&a.slug.as_str()))
            .map(|a| a.id.clone())
            .collect();
        ids.sort();
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ember_domain::{MemoryActor, MemoryScope, MessageRole, ThreadStatus, generate_api_key};
    use serde_json::json;

    use super::*;

    fn sample_task(id: &str, thread_id: &str, max_steps: u32, idem: Option<&str>) -> Task {
        let now = Utc::now();
        Task {
            id: id.into(),
            project_id: "default".into(),
            thread_id: thread_id.into(),
            title: "Build report".into(),
            description: "Generate weekly summary".into(),
            assigned_agent_id: None,
            idempotency_key: idem.map(str::to_owned),
            status: TaskStatus::Queued,
            step_count: 0,
            max_steps,
            checkpoint_state: None,
            approval_request: None,
            approval_decision: None,
            claimed_by_agent_id: None,
            lease_expires_at: None,
            result_summary: None,
            artifact_ids: Vec::new(),
            error_msg: None,
            cancel_reason: None,
            cancelled_while_running: false,
            started_by_uid: None,
            created_by: "uid-1".into(),
            created_at: now,
            updated_at: now,
        }
    }

    fn sample_agent(id: &str) -> AgentProfile {
        serde_json::from_value(json!({
            "id": id, "name": id, "slug": id, "status": "active", "key_prefix": "emb_",
            "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .expect("agent")
    }

    fn general(id: &str) -> AgentScope<'_> {
        AgentScope {
            id,
            project_id: "default",
        }
    }

    #[tokio::test]
    async fn concurrent_double_claim_allows_only_one_winner() {
        let repo = InMemoryRepository::new();
        let now = Utc::now();
        repo.create_task(sample_task("task-race", "thread-1", 5, None))
            .await
            .unwrap();

        let (res_a, res_b) = tokio::join!(
            repo.claim_task("task-race", general("agent-a"), 300, now),
            repo.claim_task("task-race", general("agent-b"), 300, now),
        );

        let outcomes = [res_a, res_b];
        let successes = outcomes.iter().filter(|r| r.is_ok()).count();
        let conflicts = outcomes
            .iter()
            .filter(|r| matches!(r, Err(DomainError::Conflict(_))))
            .count();

        assert_eq!(successes, 1, "exactly one agent must win the claim");
        assert_eq!(conflicts, 1, "the losing agent must receive Conflict");
    }

    #[tokio::test]
    async fn max_steps_circuit_breaker_stops_runaway_checkpoints() {
        let repo = InMemoryRepository::new();
        let now = Utc::now();
        repo.create_task(sample_task("task-steps", "thread-1", 2, None))
            .await
            .unwrap();
        repo.claim_task("task-steps", general("agent-a"), 60, now)
            .await
            .unwrap();

        let t1 = repo
            .checkpoint_task(
                "task-steps",
                general("agent-a"),
                CheckpointTaskRequest {
                    checkpoint_state: Some(json!({"step": 1})),
                    progress_message: None,
                    lease_secs: Some(60),
                },
                now + Duration::seconds(5),
            )
            .await
            .unwrap();
        assert_eq!(t1.step_count, 1);

        let t2 = repo
            .checkpoint_task(
                "task-steps",
                general("agent-a"),
                CheckpointTaskRequest {
                    checkpoint_state: Some(json!({"step": 2})),
                    progress_message: None,
                    lease_secs: Some(60),
                },
                now + Duration::seconds(10),
            )
            .await
            .unwrap();
        assert_eq!(t2.step_count, 2);

        let err = repo
            .checkpoint_task(
                "task-steps",
                general("agent-a"),
                CheckpointTaskRequest::default(),
                now + Duration::seconds(15),
            )
            .await
            .unwrap_err();
        assert_eq!(err, DomainError::MaxStepsExceeded { current: 2, max: 2 });
    }

    #[tokio::test]
    async fn approval_resume_and_rejection_flows() {
        let repo = InMemoryRepository::new();
        let now = Utc::now();
        for id in ["agent-a", "agent-b"] {
            let (_, key_prefix, key_hash) = generate_api_key();
            let secret = AgentSecret {
                agent_id: id.into(),
                key_hash,
                key_prefix,
                created_at: now,
                revoked_at: None,
            };
            repo.create_agent(sample_agent(id), secret).await.unwrap();
        }
        repo.create_task(sample_task("task-approve", "thread-1", 5, None))
            .await
            .unwrap();
        repo.claim_task("task-approve", general("agent-a"), 60, now)
            .await
            .unwrap();

        let waiting = repo
            .request_task_approval(
                "task-approve",
                general("agent-a"),
                AskApprovalRequest {
                    summary: "Deploy to staging".into(),
                    action_type: "deploy".into(),
                    payload: Some(json!({"env": "staging"})),
                },
                now + Duration::seconds(1),
            )
            .await
            .unwrap();
        assert_eq!(waiting.status, TaskStatus::WaitingApproval);
        assert!(waiting.lease_expires_at.is_none());

        // Approved -> returns to Queued assigned to agent-a so it resumes on next poll.
        let resumed = repo
            .decide_task_approval(
                "task-approve",
                "uid-human",
                DecideApprovalRequest {
                    approved: true,
                    comment: Some("Looks good".into()),
                },
                now + Duration::seconds(2),
            )
            .await
            .unwrap();
        assert_eq!(resumed.status, TaskStatus::Queued);
        assert_eq!(resumed.assigned_agent_id.as_deref(), Some("agent-a"));
        assert!(resumed.claimed_by_agent_id.is_none());

        // agent-a sees it in poll_claimable_tasks; agent-b does not.
        let for_a = repo
            .poll_claimable_tasks(&sample_agent("agent-a"), now + Duration::seconds(3))
            .await
            .unwrap();
        assert_eq!(for_a.tasks.len(), 1);
        let for_b = repo
            .poll_claimable_tasks(&sample_agent("agent-b"), now + Duration::seconds(3))
            .await
            .unwrap();
        assert!(for_b.tasks.is_empty());

        // Rejection path transitions to Cancelled.
        repo.create_task(sample_task("task-reject", "thread-1", 5, None))
            .await
            .unwrap();
        repo.claim_task("task-reject", general("agent-a"), 60, now)
            .await
            .unwrap();
        repo.request_task_approval(
            "task-reject",
            general("agent-a"),
            AskApprovalRequest {
                summary: "Delete DB".into(),
                action_type: "delete".into(),
                payload: None,
            },
            now + Duration::seconds(1),
        )
        .await
        .unwrap();
        let rejected = repo
            .decide_task_approval(
                "task-reject",
                "uid-human",
                DecideApprovalRequest {
                    approved: false,
                    comment: Some("No".into()),
                },
                now + Duration::seconds(2),
            )
            .await
            .unwrap();
        assert_eq!(rejected.status, TaskStatus::Cancelled);
    }

    #[tokio::test]
    async fn create_task_deduplicates_by_idempotency_key_within_thread() {
        let repo = InMemoryRepository::new();
        let first = repo
            .create_task(sample_task("task-1", "thread-1", 5, Some("req-abc")))
            .await
            .unwrap();
        let second = repo
            .create_task(sample_task("task-2", "thread-1", 5, Some("req-abc")))
            .await
            .unwrap();
        assert_eq!(first.id, second.id);

        // Same key in a different thread creates a new task.
        let other_thread = repo
            .create_task(sample_task("task-3", "thread-2", 5, Some("req-abc")))
            .await
            .unwrap();
        assert_eq!(other_thread.id, "task-3");
    }

    #[tokio::test]
    async fn agents_threads_messages_memories_and_devices_crud() {
        let repo = InMemoryRepository::new();
        let now = Utc::now();
        let (_raw, prefix, hash) = generate_api_key();

        let profile = AgentProfile {
            id: "agent-1".into(),
            project_id: "default".into(),
            name: "Research Bot".into(),
            slug: "research-bot".into(),
            description: "Helps with research".into(),
            capabilities: vec!["web".into()],
            status: AgentStatus::Active,
            key_prefix: prefix.clone(),
            last_polled_at: None,
            created_at: now,
            updated_at: now,
            revoked_at: None,
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        };
        let secret = AgentSecret {
            agent_id: "agent-1".into(),
            key_hash: hash.clone(),
            key_prefix: prefix,
            created_at: now,
            revoked_at: None,
        };

        repo.create_agent(profile, secret).await.unwrap();
        let (found_profile, found_secret) = repo
            .find_agent_by_key_hash(&hash)
            .await
            .unwrap()
            .expect("agent found");
        assert_eq!(found_profile.id, "agent-1");
        assert_eq!(found_secret.key_hash, hash);

        let thread = Thread {
            id: "thread-1".into(),
            project_id: "default".into(),
            title: "Ops".into(),
            participants: vec!["uid-1".into()],
            active_agent_id: Some("agent-1".into()),
            status: ThreadStatus::Open,
            last_message_at: None,
            last_message_preview: None,
            unread_by: BTreeMap::new(),
            created_by: "uid-1".into(),
            created_at: now,
            updated_at: now,
        };
        repo.create_thread(thread).await.unwrap();

        let msg = Message {
            id: "msg-1".into(),
            thread_id: "thread-1".into(),
            role: MessageRole::Human,
            author_id: "uid-1".into(),
            author_name: "Alice".into(),
            mentions: vec!["research-bot".into()],
            content: "Hey @research-bot check this".into(),
            content_offloaded: false,
            attachments: Vec::new(),
            task_id: None,
            created_at: now + Duration::seconds(1),
        };
        repo.append_message(msg, &["uid-2".into()]).await.unwrap();

        let updated_thread = repo.get_thread("thread-1").await.unwrap();
        assert_eq!(updated_thread.unread_by.get("uid-2"), Some(&true));
        let read_thread = repo.mark_thread_read("thread-1", "uid-2").await.unwrap();
        assert_eq!(read_thread.unread_by.get("uid-2"), Some(&false));

        let mentions = repo
            .list_recent_mentions("research-bot", None, 10)
            .await
            .unwrap();
        assert_eq!(mentions.len(), 1);

        let mem = MemoryEntry {
            id: "mem-1".into(),
            project_id: "default".into(),
            scope: MemoryScope::Shared,
            title: "Rust tips".into(),
            summary: "Always run clippy".into(),
            tags: vec!["rust".into(), "ci".into()],
            source_thread_id: Some("thread-1".into()),
            embedding: None,
            created_by: "uid-1".into(),
            created_at: now,
            updated_at: now,
        };
        repo.put_memory(&MemoryActor::Human, mem).await.unwrap();
        let hits = repo
            .query_memories(
                &MemoryActor::Human,
                &MemoryQuery {
                    scope: Some(MemoryScope::Shared),
                    q: Some("CLIPPY".into()),
                    tag: Some("RUST".into()),
                    limit: Some(5),
                },
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
    }

    async fn polled(repo: &InMemoryRepository, id: &str, now: DateTime<Utc>) -> Vec<String> {
        let agent = repo.get_agent(id).await.unwrap();
        let found = repo.poll_claimable_tasks(&agent, now).await.unwrap();
        found.tasks.into_iter().map(|t| t.id).collect()
    }

    /// Ten records that offer what cannot be claimed do not hide the task behind
    /// them for longer than one poll. The tasks are changed as an older version
    /// would: without their records.
    #[tokio::test]
    async fn stale_records_do_not_block_the_tasks_behind_them() {
        let repo = InMemoryRepository::new();
        for id in ["agent-a", "agent-b"] {
            let (_, _, hash) = generate_api_key();
            let secret = AgentSecret {
                agent_id: id.into(),
                key_hash: hash,
                key_prefix: "emb_".into(),
                created_at: Utc::now(),
                revoked_at: None,
            };
            repo.create_agent(sample_agent(id), secret).await.unwrap();
        }
        let stale: Vec<String> = (0..POLL_TASK_LIMIT).map(|i| format!("s{i}")).collect();
        for id in stale.iter().map(String::as_str).chain(["behind"]) {
            repo.create_task(sample_task(id, "thread-1", 5, None))
                .await
                .unwrap();
        }
        let now = Utc::now() + Duration::seconds(1);
        let lease = now + Duration::seconds(600);
        for id in &stale {
            let mut state = repo.state.write().await;
            let task = state.tasks.get_mut(id).unwrap();
            task.status = TaskStatus::Running;
            task.claimed_by_agent_id = Some("agent-b".into());
            task.lease_expires_at = Some(lease);
        }

        assert!(polled(&repo, "agent-a", now).await.is_empty());
        assert_eq!(polled(&repo, "agent-a", now).await, ["behind"]);
        repo.claim_task("behind", general("agent-a"), 3600, now)
            .await
            .unwrap();
        let mut found = polled(&repo, "agent-a", lease + Duration::seconds(1)).await;
        found.sort();
        assert_eq!(found, stale);

        // A running task without a lease can be claimed again.
        repo.state
            .write()
            .await
            .tasks
            .get_mut("s0")
            .unwrap()
            .lease_expires_at = None;
        let found = polled(&repo, "agent-a", lease + Duration::seconds(2)).await;
        assert!(found.contains(&"s0".to_owned()), "{found:?}");
        repo.claim_task("s0", general("agent-a"), 60, now)
            .await
            .unwrap();
    }
}
