use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SubsecRound, Utc};
use ember_domain::{
    AgentPresence, AgentProfile, AgentScope, AgentSecret, AskApprovalRequest,
    CheckpointTaskRequest, CompleteTaskRequest, DecideApprovalRequest, DeviceRegistration,
    DomainError, FailTaskRequest, MemoryActor, MemoryEntry, MemoryQuery, Message, Task, TaskRun,
    TaskStatus, Thread, UpdateThreadRequest, WorkRules,
};

use crate::enrollment::EnrollmentStore;
use crate::projects::{ProjectAdmin, ProjectStore};
use ember_domain::run_of;

/// The most tasks that one poll returns.
pub const POLL_TASK_LIMIT: usize = 10;

/// What the key documents say about one agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAdoption {
    /// Registered or revoked: nothing to add.
    NotNeeded,
    /// It has no key that works, so there is none to add.
    NoKey,
    /// Its present key has an active document.
    Present,
    /// Its document was added, or would be in a dry run.
    Created,
    /// Its present key has a document that is not an active one of this agent.
    Missing,
}

/// What a poll found.
#[derive(Debug, Default)]
pub struct Polled {
    pub tasks: Vec<Task>,
    /// The documents that the store read for it.
    pub documents_read: usize,
}

/// Persistence boundary for all Ember entities.
///
/// Implementations must keep [`AgentProfile`] and [`AgentSecret`] strictly isolated:
/// `AgentProfile` records must never store or expose `key_hash`.
#[async_trait]
pub trait Repository: ProjectStore + ProjectAdmin + EnrollmentStore {
    // -------------------------------------------------------------------------
    // Agents & Secrets
    // -------------------------------------------------------------------------

    async fn create_agent(
        &self,
        profile: AgentProfile,
        secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError>;

    async fn get_agent(&self, agent_id: &str) -> Result<AgentProfile, DomainError>;

    async fn get_agent_by_slug(&self, slug: &str) -> Result<Option<AgentProfile>, DomainError>;

    /// The agents that have one of these slugs, at most 20 slugs, in one query.
    async fn find_agents_by_slugs(
        &self,
        slugs: &[String],
    ) -> Result<Vec<AgentProfile>, DomainError>;

    async fn list_agents(&self) -> Result<Vec<AgentProfile>, DomainError>;

    async fn find_agent_by_key_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<(AgentProfile, AgentSecret)>, DomainError>;

    /// The agent of a key that may be used now
    /// (`docs/design/agent-enrollment.md`, section 5.2). A key without a
    /// document in `agent_keys` gets one.
    async fn authenticate_agent_key(&self, key_hash: &str) -> Result<AgentProfile, DomainError>;

    /// The ids of every agent, also of those whose record cannot be read.
    async fn agent_ids(&self) -> Result<Vec<String>, DomainError>;

    /// Adds the missing key document of a hand-made agent, unless `dry_run`.
    async fn adopt_agent_key(
        &self,
        agent_id: &str,
        dry_run: bool,
    ) -> Result<KeyAdoption, DomainError>;

    /// Sets or removes the mark that `agent_keys` is complete.
    async fn set_agent_keys_mark(&self, at: Option<DateTime<Utc>>) -> Result<(), DomainError>;

    async fn agent_keys_complete(&self) -> Result<bool, DomainError>;

    async fn rotate_agent_key(
        &self,
        agent_id: &str,
        new_secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError>;

    /// [`Self::revoke_agent_as`] without a person.
    async fn revoke_agent(
        &self,
        agent_id: &str,
        now: DateTime<Utc>,
    ) -> Result<AgentProfile, DomainError> {
        self.revoke_agent_as(agent_id, "", now).await
    }

    /// Revokes an agent for the person `uid`. A registered agent gives its
    /// place back, in the same transaction, with an event of its machine.
    async fn revoke_agent_as(
        &self,
        agent_id: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<AgentProfile, DomainError>;

    /// This store, deciding with `rules` who may work. Every transaction that
    /// writes a task asks them (agent enrollment, section 8.3).
    fn with_rules(&self, rules: WorkRules) -> Arc<dyn Repository>;

    /// Moves the mention cursor of an agent, and writes nothing else of it.
    async fn mark_mentions_read(
        &self,
        agent_id: &str,
        read_up_to: DateTime<Utc>,
    ) -> Result<(), DomainError>;

    async fn put_presence(
        &self,
        agent_id: &str,
        presence: AgentPresence,
    ) -> Result<(), DomainError>;

    async fn get_presence(&self, agent_id: &str) -> Result<Option<AgentPresence>, DomainError>;

    /// Keyed by agent id.
    async fn list_presence(&self) -> Result<HashMap<String, AgentPresence>, DomainError>;

    async fn get_task_run(&self, task_id: &str) -> Result<Option<TaskRun>, DomainError>;

    // -------------------------------------------------------------------------
    // Threads & Messages
    // -------------------------------------------------------------------------

    async fn create_thread(&self, thread: Thread) -> Result<Thread, DomainError>;

    async fn get_thread(&self, thread_id: &str) -> Result<Thread, DomainError>;

    async fn list_threads(&self) -> Result<Vec<Thread>, DomainError>;

    async fn update_thread(
        &self,
        thread_id: &str,
        req: UpdateThreadRequest,
        now: DateTime<Utc>,
    ) -> Result<Thread, DomainError>;

    async fn mark_thread_read(&self, thread_id: &str, uid: &str) -> Result<Thread, DomainError>;

    async fn append_message(
        &self,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError>;

    /// [`Self::append_message`] for an agent: only to a thread of
    /// `project_id`, checked with the same read of the thread that the write
    /// depends on. Another thread is reported as missing.
    async fn append_message_in(
        &self,
        project_id: &str,
        msg: Message,
        unread_uids: &[String],
    ) -> Result<Message, DomainError>;

    async fn list_messages(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> Result<Vec<Message>, DomainError>;

    async fn list_recent_mentions(
        &self,
        agent_slug: &str,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<Message>, DomainError>;

    // -------------------------------------------------------------------------
    // Tasks
    // -------------------------------------------------------------------------

    /// Stores a task in one transaction: it takes the project of its thread,
    /// and its assigned agent must be in that project. A repeat with the same
    /// idempotency key gives the stored task.
    async fn create_task(&self, task: Task) -> Result<Task, DomainError>;

    async fn get_task(&self, task_id: &str) -> Result<Task, DomainError>;

    /// The tasks assigned to `agent_id`. One that cannot be read is left out.
    async fn tasks_of_agent(&self, agent_id: &str) -> Result<Vec<Task>, DomainError> {
        let mut tasks = self.list_tasks(None, None).await?;
        tasks.retain(|task| task.assigned_agent_id.as_deref() == Some(agent_id));
        Ok(tasks)
    }

    /// A replacement of a key by the person `uid`.
    async fn rotate_agent_key_as(
        &self,
        agent_id: &str,
        uid: &str,
        new_secret: AgentSecret,
    ) -> Result<AgentProfile, DomainError> {
        let _ = uid;
        self.rotate_agent_key(agent_id, new_secret).await
    }

    async fn list_tasks(
        &self,
        status: Option<TaskStatus>,
        thread_id: Option<&str>,
    ) -> Result<Vec<Task>, DomainError>;

    /// The tasks that `agent` can claim, found through the run records.
    async fn poll_claimable_tasks(
        &self,
        agent: &AgentProfile,
        now: DateTime<Utc>,
    ) -> Result<Polled, DomainError>;

    async fn claim_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        lease_secs: u64,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError>;

    async fn checkpoint_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: CheckpointTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError>;

    async fn request_task_approval(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: AskApprovalRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError>;

    async fn decide_task_approval(
        &self,
        task_id: &str,
        decided_by: &str,
        req: DecideApprovalRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError>;

    async fn complete_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: CompleteTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError>;

    async fn fail_task(
        &self,
        task_id: &str,
        agent: AgentScope<'_>,
        req: FailTaskRequest,
        now: DateTime<Utc>,
    ) -> Result<Task, DomainError>;

    async fn cancel_task(&self, task_id: &str, now: DateTime<Utc>) -> Result<Task, DomainError>;

    // -------------------------------------------------------------------------
    // Memories
    // -------------------------------------------------------------------------

    /// Creates or updates a memory entry if `actor` may, atomically with the read
    /// of what is stored under its id. See [`ember_domain::authorize_memory_put`].
    async fn put_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<MemoryEntry, DomainError>;

    async fn get_memory(&self, memory_id: &str) -> Result<Option<MemoryEntry>, DomainError>;

    /// Like [`Self::put_memory`], but only for an entry that exists and that
    /// `actor` may see. See [`ember_domain::authorize_memory_update`].
    async fn update_memory(
        &self,
        actor: &MemoryActor,
        entry: MemoryEntry,
    ) -> Result<MemoryEntry, DomainError>;

    /// Lists the entries `actor` may view. `query.limit` applies after that filter.
    async fn query_memories(
        &self,
        actor: &MemoryActor,
        query: &MemoryQuery,
    ) -> Result<Vec<MemoryEntry>, DomainError>;

    /// Deletes a memory entry if `actor` may, atomically with the read of it.
    async fn delete_memory(&self, actor: &MemoryActor, memory_id: &str) -> Result<(), DomainError>;

    // -------------------------------------------------------------------------
    // Devices
    // -------------------------------------------------------------------------

    /// Saves `reg` and removes every other registration of its token, so that a
    /// token belongs to at most one user.
    async fn upsert_device(
        &self,
        reg: DeviceRegistration,
    ) -> Result<DeviceRegistration, DomainError>;

    async fn list_devices_for_users(
        &self,
        uids: &[String],
    ) -> Result<Vec<DeviceRegistration>, DomainError>;

    async fn delete_device(&self, uid: &str, device_id: &str) -> Result<(), DomainError>;

    async fn delete_device_by_token(&self, fcm_token: &str) -> Result<(), DomainError>;
}

/// Shared helper to apply [`UpdateThreadRequest`] onto a [`Thread`].
pub(crate) fn apply_thread_update(
    thread: &mut Thread,
    req: UpdateThreadRequest,
    now: DateTime<Utc>,
) {
    if let Some(title) = req.title {
        thread.title = title;
    }
    if let Some(status) = req.status {
        thread.status = status;
    }
    if let Some(active_agent_id) = req.active_agent_id {
        thread.active_agent_id = Some(active_agent_id);
    }
    if let Some(participants) = req.participants {
        thread.participants = participants;
    }
    // Never back: a newer message may have set it already.
    thread.updated_at = thread.updated_at.max(now);
}

/// Shared helper to filter and sort memory entries for [`Repository::query_memories`].
pub(crate) fn filter_memories(
    entries: impl IntoIterator<Item = MemoryEntry>,
    actor: &MemoryActor,
    query: &MemoryQuery,
) -> Vec<MemoryEntry> {
    let needle = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let tag_filter = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut matched: Vec<MemoryEntry> = entries
        .into_iter()
        .filter(|entry| {
            if !actor.can_view(entry) {
                return false;
            }
            if let Some(scope) = &query.scope
                && &entry.scope != scope
            {
                return false;
            }
            if let Some(tag) = &tag_filter
                && !entry.tags.iter().any(|t| t.to_ascii_lowercase() == *tag)
            {
                return false;
            }
            if let Some(q) = &needle {
                let in_title = entry.title.to_ascii_lowercase().contains(q);
                let in_summary = entry.summary.to_ascii_lowercase().contains(q);
                let in_tags = entry
                    .tags
                    .iter()
                    .any(|t| t.to_ascii_lowercase().contains(q));
                if !(in_title || in_summary || in_tags) {
                    return false;
                }
            }
            true
        })
        .collect();

    matched.sort_by_key(|a| std::cmp::Reverse(a.updated_at));

    if let Some(limit) = query.limit {
        matched.truncate(limit);
    }
    matched
}

/// The `claimable_at` that the run record of `task` should have, given what it
/// says now (connector protocol, 16.1). The poll and `backfill-runs` both use
/// it, so that neither undoes the other. `record_lease` is that of a claim of a
/// later version.
pub(crate) fn claimable_at_of(
    task: &Task,
    record: Option<&TaskRun>,
    record_lease: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let of_task = run_of(task, &[]).claimable_at;
    if task.status != TaskStatus::Running {
        return of_task;
    }
    record_lease
        .or(of_task)
        // Without a lease, what was set before: else each run would move it.
        .or_else(|| {
            record
                .filter(|record| record.status == TaskStatus::Running)
                .and_then(|record| record.claimable_at)
        })
        .or_else(|| Some(now.trunc_subsecs(6)))
}

/// Whether a task that an agent may take can be claimed at `now`: it is queued,
/// or its lease has ended. A running task without a lease counts as ended.
pub(crate) fn is_claimable_at(task: &Task, now: DateTime<Utc>) -> bool {
    match task.status {
        TaskStatus::Queued => true,
        TaskStatus::Running => task.lease_expires_at.is_none_or(|exp| exp <= now),
        TaskStatus::WaitingApproval
        | TaskStatus::Completed
        | TaskStatus::Failed
        | TaskStatus::Cancelled => false,
    }
}
