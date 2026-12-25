use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use ember_domain::enrollment::{Allowlist, Machine};
use ember_domain::{
    AgentPresence, AgentProfile, ArtifactMeta, AttachmentRef, ClientConfig, DEFAULT_PROJECT_ID,
    DomainError, EnrollmentError, Project, ProjectStatus, ProjectSummary, Refusal, Task, Work,
    WorkRules, can_be_document_id, choose_project, ensure_assignable, ensure_project_open,
    in_project, is_registered_agent, may_act, may_work, mention_candidates, mentioned_in_project,
    same_project, should_offload_content,
};
use ember_infra::{
    AgentAuth, ArtifactStore, EmberInfra, EmberRuntimeConfig, HumanAuth, PushEvent, PushNotifier,
    Repository,
};
use tokio::sync::OnceCell;
use tracing::warn;

use crate::enrollment::Memory;
use crate::presence::PresenceThrottle;
use crate::projects::general_without_document;

const OFFLOAD_PREVIEW_BYTES: usize = 4096;
/// How old the copy of a project may be (`docs/design/projects.md`, section 9).
const PROJECT_COPY_AGE: Duration = Duration::from_secs(60);
/// How much of a project name a notification title shows.
const TITLE_PROJECT_CHARS: usize = 40;

/// Shared application state injected into `ember-api` Axum handlers.
pub struct AppState {
    pub config: EmberRuntimeConfig,
    pub repo: Arc<dyn Repository>,
    pub artifacts: Arc<dyn ArtifactStore>,
    // Private, so that every push goes through `notify_best_effort`.
    push: Arc<dyn PushNotifier>,
    pub human_auth: HumanAuth,
    pub agent_auth: AgentAuth,
    pub client_config: ClientConfig,
    projects: Mutex<HashMap<String, (Instant, ProjectSummary)>>,
    presence_written: PresenceThrottle,
    /// What enrollment remembers of its public endpoints.
    pub(crate) machines: Memory,
    /// The time, so that a test can move it.
    pub(crate) clock: Clock,
    /// Who may work (agent enrollment, sections 8.2 and 8.3).
    pub(crate) rules: WorkRules,
}

/// Where enrollment takes the time from.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

impl AppState {
    /// Constructs [`AppState`] from an assembled [`EmberInfra`].
    pub fn from_infra(infra: EmberInfra) -> Self {
        let rules = WorkRules {
            hand_made: infra.config.hand_made_agents.unwrap_or_default(),
            allowed: Allowlist {
                uids: infra.config.allowed_uids.clone(),
                // As for signing in.
                everybody: infra.human_auth.allows_everybody(),
            },
        };
        Self {
            repo: infra.repo.with_rules(rules.clone()),
            rules,
            config: infra.config,
            artifacts: infra.artifacts,
            push: infra.push,
            human_auth: infra.human_auth,
            agent_auth: infra.agent_auth,
            client_config: infra.client_config,
            projects: Mutex::default(),
            presence_written: PresenceThrottle::default(),
            machines: Memory::default(),
            clock: Arc::new(Utc::now),
        }
    }

    /// For tests: enrollment takes the time from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// The project an agent is in, for its own replies. General exists before
    /// its document does.
    pub(crate) async fn project_summary(
        &self,
        id: &str,
    ) -> Result<Option<ProjectSummary>, DomainError> {
        let copy = |projects: &Mutex<HashMap<String, (Instant, ProjectSummary)>>| {
            let projects = projects.lock().unwrap_or_else(PoisonError::into_inner);
            projects
                .get(id)
                .filter(|(read_at, _)| read_at.elapsed() < PROJECT_COPY_AGE)
                .map(|(_, project)| project.clone())
        };
        if let Some(project) = copy(&self.projects) {
            return Ok(Some(project));
        }
        let project = match self.repo.get_project(id).await? {
            Some(project) => Some(project.into()),
            None => same_project(id, DEFAULT_PROJECT_ID).then(ProjectSummary::general),
        };
        // A missing one is not kept: another instance may create it any time.
        if let Some(project) = &project {
            self.projects
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id.to_owned(), (Instant::now(), project.clone()));
        }
        Ok(project)
    }

    /// After a change of a project on this instance.
    pub(crate) fn forget_project(&self, id: &str) {
        self.projects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    /// The stored project that a person names, `404` if there is none.
    pub(crate) async fn named_project(&self, id: &str) -> Result<Project, DomainError> {
        match self.repo.get_project(id).await? {
            Some(project) => Ok(project),
            // General exists before its document does.
            None if id == DEFAULT_PROJECT_ID => Ok(general_without_document()),
            None => Err(DomainError::NotFound(format!("project {id}"))),
        }
    }

    /// Refuses work in an archived project. The status may be 60 seconds old
    /// (section 9); tasks are checked in their transaction instead.
    pub(crate) async fn ensure_open(&self, project_id: &str) -> Result<(), DomainError> {
        let id = if project_id.is_empty() {
            DEFAULT_PROJECT_ID
        } else {
            project_id
        };
        match self.project_summary(id).await? {
            Some(project) if project.status == ProjectStatus::Archived => Err(
                DomainError::ProjectArchived("this project is archived".into()),
            ),
            _ => Ok(()),
        }
    }

    /// The project of new content of a person (sections 3.2 and 8.4).
    pub(crate) async fn new_content_project(
        &self,
        named: Option<&str>,
    ) -> Result<String, DomainError> {
        let named = named.map(str::trim).filter(|id| !id.is_empty());
        let counter = match named {
            Some(_) => None,
            None => self.repo.project_counter().await?,
        };
        let id = choose_project(named, counter)?;
        ensure_project_open(Some(&self.named_project(&id).await?))?;
        Ok(id)
    }

    /// Records a poll in `agent_presence`, at most every 45 seconds while it
    /// says the same. A failure only delays what people see.
    pub(crate) async fn seen(&self, agent_id: &str, presence: AgentPresence) {
        let AgentPresence { state, slots, .. } = presence;
        if !self
            .presence_written
            .due(agent_id, state, slots, Instant::now())
        {
            return;
        }
        if let Err(err) = self.repo.put_presence(agent_id, presence).await {
            warn!(%err, "presence was not written");
            self.presence_written.forget(agent_id);
        }
    }

    /// `agent` as people see it: last polled when it was last seen, or at the
    /// stored time if that is later (an older version writes it after a
    /// rollback) or presence cannot be read: the change that returns the agent
    /// has been made.
    pub(crate) async fn with_presence(&self, mut agent: AgentProfile) -> AgentProfile {
        match self.repo.get_presence(&agent.id).await {
            Ok(presence) => {
                let seen = presence.map(|presence| presence.last_seen_at);
                agent.last_polled_at = agent.last_polled_at.max(seen);
            }
            Err(err) => warn!(%err, "presence was not read"),
        }
        agent
    }

    /// Whether the key of this agent may be used at all, and on `path`: the
    /// machine and the owner of a registered one, and the setting for one that
    /// a person created.
    pub(crate) async fn admit_agent(
        &self,
        agent: &AgentProfile,
        path: &str,
    ) -> Result<(), DomainError> {
        let machine = self.machine_of(agent).await?;
        match may_act(&self.rules, agent, machine.as_ref()) {
            // What a dormant agent may do comes with E4.
            Ok(()) | Err(Refusal::Dormant) => {}
            Err(Refusal::HandMadeOff) => {
                return Err(EnrollmentError::HandMadeDisabled { assigning: false }.into());
            }
            Err(Refusal::OwnerNotAllowed) => return Err(EnrollmentError::OwnerNotAllowed.into()),
            Err(_) => return Err(DomainError::Unauthorized("agent API key is revoked".into())),
        }
        // A registered agent without a project may only ask who it is.
        if is_registered_agent(agent)
            && agent.project_id.is_empty()
            && !matches!(path, "/agent/me" | "/agents/me")
        {
            return Err(EnrollmentError::ProjectNotAllowed.into());
        }
        Ok(())
    }

    /// The machine of a registered agent. Nothing is read for another one.
    async fn machine_of(&self, agent: &AgentProfile) -> Result<Option<Machine>, DomainError> {
        match agent.machine_id.as_deref() {
            Some(id) => self.repo.machine(id).await,
            None => Ok(None),
        }
    }

    /// Refuses, before anything is written, to give work of `project_id` to an
    /// agent that may not have it from `uid`. The write checks it again.
    pub(crate) async fn ensure_may_assign(
        &self,
        agent_id: &str,
        project_id: &str,
        uid: &str,
    ) -> Result<(), DomainError> {
        let agent = self.assignable_agent(agent_id, project_id).await?;
        let machine = self.machine_of(&agent).await?;
        let work = Work {
            project_id,
            project_active: true,
            assigned: Some(agent_id),
            started_by: Some(uid),
        };
        may_work(&self.rules, &agent, machine.as_ref(), work).map_err(Refusal::for_person)
    }

    /// The tasks of `agent`, read once for each request: `read` keeps them.
    pub(crate) async fn tasks_of<'a>(
        &self,
        agent: &AgentProfile,
        read: &'a OnceCell<Vec<Task>>,
    ) -> Result<&'a [Task], DomainError> {
        let tasks = read
            .get_or_try_init(|| self.repo.tasks_of_agent(&agent.id))
            .await?;
        Ok(tasks)
    }

    /// The metadata of a file that `agent` may reach: one of its project, and
    /// for a registered agent only its own or one of its tasks.
    pub(crate) async fn file_for_agent(
        &self,
        artifact_id: &str,
        agent: &AgentProfile,
        read: &OnceCell<Vec<Task>>,
    ) -> Result<Option<ArtifactMeta>, DomainError> {
        let Some(meta) = self.file_in_project(artifact_id, &agent.project_id).await? else {
            return Ok(None);
        };
        if !is_registered_agent(agent) {
            return Ok(Some(meta));
        }
        // The rule of a registered agent for the project. Until P6 a stored
        // file without a project is read as General, so it counts as one here.
        if !in_project(&agent.id, &agent.project_id, &meta.project_id) {
            return Ok(None);
        }
        if meta.created_by == agent.id {
            return Ok(Some(meta));
        }
        let tasks = self.tasks_of(agent, read).await?;
        let of_its_task = tasks
            .iter()
            .any(|task| task.artifact_ids.iter().any(|id| id == artifact_id));
        Ok(of_its_task.then_some(meta))
    }

    /// The metadata of a file of `project_id`, without its content. `None` if
    /// there is no such file there.
    pub(crate) async fn file_in_project(
        &self,
        artifact_id: &str,
        project_id: &str,
    ) -> Result<Option<ArtifactMeta>, DomainError> {
        match self.artifacts.meta(artifact_id).await {
            Ok(meta) if same_project(&meta.project_id, project_id) => Ok(Some(meta)),
            Ok(_) | Err(DomainError::NotFound(_) | DomainError::InvalidInput(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Refuses an agent that is not in `project_id` (section 3.2).
    pub(crate) async fn ensure_agent_in_project(
        &self,
        agent_id: &str,
        project_id: &str,
    ) -> Result<(), DomainError> {
        self.assignable_agent(agent_id, project_id).await.map(drop)
    }

    /// The agent, if it is in `project_id`.
    async fn assignable_agent(
        &self,
        agent_id: &str,
        project_id: &str,
    ) -> Result<AgentProfile, DomainError> {
        let agent = if can_be_document_id(agent_id) {
            match self.repo.get_agent(agent_id).await {
                Ok(agent) => Some(agent),
                Err(DomainError::NotFound(_)) => None,
                Err(err) => return Err(err),
            }
        } else {
            None
        };
        ensure_assignable(agent.as_ref(), project_id)?;
        agent.ok_or_else(|| DomainError::NotFound(format!("agent {agent_id}")))
    }

    /// The agents of `project_id` that a text calls: slug and agent id, in the
    /// order of the text (section 4.3).
    pub(crate) async fn mentions_in(
        &self,
        content: &str,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, DomainError> {
        let candidates = mention_candidates(content);
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let found = self.repo.find_agents_by_slugs(&candidates).await?;
        Ok(mentioned_in_project(candidates, &found, project_id))
    }

    /// Collects deduplicated human recipient UIDs for push notifications on a thread,
    /// combining thread participants with configured `allowed_uids`.
    pub async fn notification_uids_for_thread(
        &self,
        thread_id: &str,
        exclude_uid: Option<&str>,
    ) -> Vec<String> {
        let mut uids = Vec::new();
        if let Ok(thread) = self.repo.get_thread(thread_id).await {
            for participant in thread.participants {
                if exclude_uid != Some(participant.as_str()) && !uids.contains(&participant) {
                    uids.push(participant);
                }
            }
        }
        for allowed in &self.config.allowed_uids {
            if exclude_uid != Some(allowed.as_str()) && !uids.contains(allowed) {
                uids.push(allowed.clone());
            }
        }
        uids
    }

    /// Whether `uid` may receive push notifications. This follows the sign-in rule: only
    /// allowlisted users, except that emulator mode with an empty allowlist permits everyone.
    fn may_receive_push(&self, uid: &str) -> bool {
        if self.config.allowed_uids.is_empty() {
            return self.config.firebase_auth_emulator_host.is_some();
        }
        self.config
            .allowed_uids
            .iter()
            .any(|allowed| allowed == uid)
    }

    /// Names the project in the title when there are several (section 5.4).
    /// `false`: an archived project sends nothing (section 9).
    async fn name_project(&self, event: &mut PushEvent) -> Result<bool, DomainError> {
        let Some(id) = event.project_id.as_deref() else {
            return Ok(true);
        };
        let Some(project) = self.project_summary(id).await? else {
            return Ok(true);
        };
        if project.status == ProjectStatus::Archived {
            return Ok(false);
        }
        if (self.repo.project_counter().await?).is_some_and(|c| c.active > 1) {
            let name: String = project.name.chars().take(TITLE_PROJECT_CHARS).collect();
            event.title = format!("{name} · {}", event.title);
        }
        Ok(true)
    }

    /// Sends a push notification best-effort, logging a warning on failure.
    /// Recipients who may not sign in are dropped here.
    pub async fn notify_best_effort(&self, uids: &[String], mut event: PushEvent) {
        let uids: Vec<String> = uids
            .iter()
            .filter(|uid| self.may_receive_push(uid))
            .cloned()
            .collect();
        if uids.is_empty() {
            return;
        }
        match self.name_project(&mut event).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => warn!(%err, "the project of a notification was not read"),
        }
        if let Err(err) = self.push.notify_users(&uids, event).await {
            warn!(%err, "failed to deliver push notification");
        }
    }

    /// Offloads message content exceeding the 200 KiB inline limit to the artifact store,
    /// returning `(inline_content, content_offloaded, attachments)`. `project_id` is
    /// the one of the thread that gets the message.
    pub async fn maybe_offload_message(
        &self,
        raw_content: &str,
        mut attachments: Vec<AttachmentRef>,
        created_by: &str,
        project_id: &str,
    ) -> Result<(String, bool, Vec<AttachmentRef>), DomainError> {
        if !should_offload_content(raw_content) {
            return Ok((raw_content.to_owned(), false, attachments));
        }

        let meta = self
            .artifacts
            .put(
                "message.txt",
                "text/plain; charset=utf-8",
                raw_content.as_bytes(),
                created_by,
                project_id,
            )
            .await?;

        let artifact_id = meta.id.clone();
        attachments.push(AttachmentRef {
            artifact_id: meta.id,
            filename: meta.filename,
            content_type: meta.content_type,
            size_bytes: meta.size_bytes,
            gcs_uri: meta.gcs_uri,
        });

        let preview = truncate_utf8_bytes(raw_content, OFFLOAD_PREVIEW_BYTES);
        let inline = format!("{preview}\n\n[Offloaded full message to artifact {artifact_id}]");
        Ok((inline, true, attachments))
    }
}

/// Truncates `input` to at most `max_bytes` without splitting a UTF-8 codepoint.
pub(crate) fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut cut = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        cut = next;
    }
    &input[..cut]
}
