use std::collections::HashSet;

use chrono::{DateTime, Utc};

use crate::error::DomainError;
use crate::model::{MemoryEntry, MemoryScope, Task, TaskStatus};
use crate::project::same_project;

/// Who is reading or changing memory entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryActor {
    /// An allowlisted human.
    Human,
    /// A human whose write names a project, which a stored entry must have.
    PersonInProject(String),
    /// An agent, by id and with its one project.
    Agent { id: String, project_id: String },
    /// A registered agent: its own memories and no shared one (section 8.2).
    RegisteredAgent { id: String, project_id: String },
}

impl MemoryActor {
    /// Whether the entry may be returned to this actor.
    pub fn can_view(&self, entry: &MemoryEntry) -> bool {
        match self {
            Self::Human | Self::PersonInProject(_) => true,
            Self::Agent { id, project_id } => {
                same_project(&entry.project_id, project_id)
                    && match &entry.scope {
                        MemoryScope::Shared => true,
                        MemoryScope::Agent(owner) => id == owner,
                    }
            }
            Self::RegisteredAgent { id, project_id } => {
                !project_id.is_empty()
                    && entry.project_id == *project_id
                    && matches!(&entry.scope, MemoryScope::Agent(owner) if id == owner)
            }
        }
    }

    /// Whether a visible entry may be updated or deleted by this actor.
    fn can_change(&self, entry: &MemoryEntry) -> bool {
        match (self, &entry.scope) {
            (Self::Agent { id, .. }, MemoryScope::Shared) => {
                self.can_view(entry) && *id == entry.created_by
            }
            _ => self.can_view(entry),
        }
    }
}

const SHARED_NOT_YOURS: &str = "only its creator may change a shared memory";

/// Decides a create or update and returns the entry to store.
///
/// `existing` is what is stored under the id of `entry`. Its project, creator and
/// creation time are kept. Callers must read `existing` and write the result atomically.
pub fn authorize_memory_put(
    actor: &MemoryActor,
    existing: Option<&MemoryEntry>,
    mut entry: MemoryEntry,
) -> Result<MemoryEntry, DomainError> {
    if let MemoryActor::RegisteredAgent { id, .. } = actor
        && !matches!(&entry.scope, MemoryScope::Agent(owner) if id == owner)
    {
        return Err(DomainError::Forbidden(
            "a registered agent may write only its own memories".into(),
        ));
    }
    if let MemoryActor::Agent { id, .. } = actor
        && let MemoryScope::Agent(owner) = &entry.scope
        && id != owner
    {
        return Err(DomainError::Forbidden(
            "agents may write only shared memories or their own".into(),
        ));
    }
    if let Some(existing) = existing {
        if !actor.can_view(existing) {
            // Says nothing about what holds the id.
            return Err(DomainError::Conflict("memory id is not available".into()));
        }
        if !actor.can_change(existing) {
            return Err(DomainError::Forbidden(SHARED_NOT_YOURS.into()));
        }
        if let MemoryActor::PersonInProject(named) = actor
            && !same_project(named, &existing.project_id)
        {
            return Err(DomainError::ProjectFixed(
                "the project of a memory cannot change".into(),
            ));
        }
        entry.project_id.clone_from(&existing.project_id);
        entry.created_by.clone_from(&existing.created_by);
        entry.created_at = existing.created_at;
    }
    Ok(entry)
}

/// Decides a change by id of what `actor` may see: an agent cannot choose the
/// id of a new memory, and a hidden one is reported as missing.
pub fn authorize_memory_update(
    actor: &MemoryActor,
    id: &str,
    existing: Option<&MemoryEntry>,
    entry: MemoryEntry,
) -> Result<MemoryEntry, DomainError> {
    match existing {
        Some(existing) if actor.can_view(existing) => {
            authorize_memory_put(actor, Some(existing), entry)
        }
        _ => Err(DomainError::NotFound(format!("memory {id}"))),
    }
}

/// Decides a delete of `existing`. A hidden entry is reported as missing.
pub fn authorize_memory_delete(
    actor: &MemoryActor,
    existing: &MemoryEntry,
) -> Result<(), DomainError> {
    if !actor.can_view(existing) {
        return Err(DomainError::NotFound(format!("memory {}", existing.id)));
    }
    if !actor.can_change(existing) {
        return Err(DomainError::Forbidden(SHARED_NOT_YOURS.into()));
    }
    Ok(())
}

/// Maximum message content size (in bytes) kept inline in Firestore before offloading to GCS.
pub const INLINE_CONTENT_LIMIT_BYTES: usize = 200 * 1024;

/// Default maximum checkpoint steps for a task when not explicitly specified.
pub const DEFAULT_MAX_STEPS: u32 = 15;

/// Hard upper bound on `max_steps` for any task.
pub const MAX_ALLOWED_STEPS: u32 = 100;

/// Default task lease duration in seconds (10 minutes).
pub const DEFAULT_LEASE_SECS: u64 = 600;

/// Hard upper bound on task lease duration in seconds (1 hour).
pub const MAX_LEASE_SECS: u64 = 3600;

/// Firebase Cloud Messaging data payload byte limit.
pub const FCM_PAYLOAD_LIMIT_BYTES: usize = 4096;

/// Clamps a requested `max_steps` into `1..=MAX_ALLOWED_STEPS`, defaulting to `DEFAULT_MAX_STEPS`.
pub fn clamp_max_steps(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(DEFAULT_MAX_STEPS)
        .clamp(1, MAX_ALLOWED_STEPS)
}

/// Clamps a requested lease duration (seconds) into `1..=MAX_LEASE_SECS`, defaulting to `DEFAULT_LEASE_SECS`.
pub fn clamp_lease_secs(requested: Option<u64>) -> u64 {
    requested
        .unwrap_or(DEFAULT_LEASE_SECS)
        .clamp(1, MAX_LEASE_SECS)
}

/// Extracts unique lowercase `@slug` mentions from message content in first-seen order.
///
/// Ignores email addresses such as `alice@example.com` by requiring `@` to appear at the
/// start of the string or immediately after a non-identifier character.
pub fn parse_mentions(content: &str) -> Vec<String> {
    let bytes = content.as_bytes();
    let mut seen = HashSet::new();
    let mut mentions = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'@' {
            let preceded_by_ident = i > 0 && is_email_local_char(bytes[i - 1]);
            if !preceded_by_ident {
                let start = i + 1;
                if start < bytes.len() && bytes[start].is_ascii_alphanumeric() {
                    let mut end = start + 1;
                    while end < bytes.len() && is_slug_char(bytes[end]) {
                        end += 1;
                    }
                    let slug = content[start..end].to_ascii_lowercase();
                    if seen.insert(slug.clone()) {
                        mentions.push(slug);
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }

    mentions
}

fn is_email_local_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+')
}

fn is_slug_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Converts a human-readable agent name into a URL/mention-safe lowercase slug.
pub fn slugify_agent_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = true;

    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }

    out
}

/// Validates whether `agent_id` is permitted to claim (or renew the lease on) `task` at `now`.
pub fn can_claim_task(task: &Task, agent_id: &str, now: DateTime<Utc>) -> Result<(), DomainError> {
    if let Some(assigned) = task.assigned_agent_id.as_deref()
        && assigned != agent_id
    {
        return Err(DomainError::Forbidden(format!(
            "task {} is assigned to another agent",
            task.id
        )));
    }

    match task.status {
        TaskStatus::Queued => Ok(()),
        TaskStatus::Running => {
            if task.claimed_by_agent_id.as_deref() == Some(agent_id) {
                return Ok(());
            }
            // Without a lease it counts as ended (connector protocol, 16.1).
            if task.lease_expires_at.is_none_or(|exp| exp <= now) {
                return Ok(());
            }
            Err(DomainError::Conflict(format!(
                "task {} is currently leased by another agent",
                task.id
            )))
        }
        TaskStatus::WaitingApproval
        | TaskStatus::Completed
        | TaskStatus::Failed
        | TaskStatus::Cancelled => Err(DomainError::Conflict(format!(
            "task {} cannot be claimed in status {:?}",
            task.id, task.status
        ))),
    }
}

/// Ensures `task` is currently `Running` and leased by `agent_id`.
pub fn ensure_running_by(task: &Task, agent_id: &str) -> Result<(), DomainError> {
    if task.status != TaskStatus::Running {
        return Err(DomainError::Conflict(format!(
            "task {} is in status {:?}, expected Running",
            task.id, task.status
        )));
    }

    if task.claimed_by_agent_id.as_deref() != Some(agent_id) {
        return Err(DomainError::Forbidden(format!(
            "task {} is not claimed by agent {agent_id}",
            task.id
        )));
    }

    Ok(())
}

/// Validates that advancing `task` by one step does not exceed `task.max_steps`.
///
/// Returns the incremented `step_count` on success.
pub fn validate_next_step(task: &Task) -> Result<u32, DomainError> {
    if task.step_count >= task.max_steps {
        return Err(DomainError::MaxStepsExceeded {
            current: task.step_count,
            max: task.max_steps,
        });
    }
    Ok(task.step_count + 1)
}

/// Returns `true` when `content` exceeds [`INLINE_CONTENT_LIMIT_BYTES`] and should be offloaded.
pub fn should_offload_content(content: &str) -> bool {
    content.len() > INLINE_CONTENT_LIMIT_BYTES
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes without splitting a multi-byte character.
///
/// Appends `"..."` when truncation occurs and `max_bytes >= 3`.
pub fn truncate_fcm_text(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    if max_bytes == 0 {
        return String::new();
    }

    let (budget, ellipsis) = if max_bytes >= 3 {
        (max_bytes - 3, "...")
    } else {
        (max_bytes, "")
    };

    let mut cut = 0;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > budget {
            break;
        }
        cut = next;
    }

    let mut out = String::with_capacity(cut + ellipsis.len());
    out.push_str(&s[..cut]);
    out.push_str(ellipsis);
    out
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn sample_task(status: TaskStatus) -> Task {
        let now = Utc::now();
        Task {
            id: "task-1".into(),
            project_id: "default".into(),
            thread_id: "thread-1".into(),
            title: "Run tests".into(),
            description: String::new(),
            assigned_agent_id: None,
            idempotency_key: None,
            status,
            step_count: 0,
            max_steps: DEFAULT_MAX_STEPS,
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
            created_by: "user-1".into(),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn parse_mentions_extracts_unique_lowercase_and_ignores_emails() {
        let text = "Hey @Research-Bot, please ask @coder_1 and @research-bot! \
                    Contact alice@example.com or first.last+tag@sub.domain.org. \
                    Also (@OpsBot) at end @alpha.";
        assert_eq!(
            parse_mentions(text),
            vec!["research-bot", "coder_1", "opsbot", "alpha"]
        );
    }

    #[test]
    fn parse_mentions_handles_edge_cases() {
        assert_eq!(parse_mentions("@solo"), vec!["solo"]);
        assert!(parse_mentions("@").is_empty());
        assert!(parse_mentions("@-leading-dash").is_empty());
        assert!(parse_mentions("no mentions here").is_empty());
        assert!(parse_mentions("a@b.com").is_empty());
    }

    #[test]
    fn slugify_agent_name_normalizes_various_inputs() {
        assert_eq!(slugify_agent_name("Research Bot"), "research-bot");
        assert_eq!(slugify_agent_name("  Code__Reviewer!!  "), "code-reviewer");
        assert_eq!(slugify_agent_name("Agent 42 (v2)"), "agent-42-v2");
        assert_eq!(slugify_agent_name("already-slug"), "already-slug");
        assert_eq!(slugify_agent_name("---"), "");
    }

    #[test]
    fn can_claim_task_enforces_assignment_and_lease_rules() {
        let now = Utc::now();

        // Unassigned queued task can be claimed by anyone.
        let queued = sample_task(TaskStatus::Queued);
        assert!(can_claim_task(&queued, "agent-a", now).is_ok());

        // Assigned queued task rejects other agents.
        let mut assigned = sample_task(TaskStatus::Queued);
        assigned.assigned_agent_id = Some("agent-a".into());
        assert!(can_claim_task(&assigned, "agent-a", now).is_ok());
        assert!(matches!(
            can_claim_task(&assigned, "agent-b", now),
            Err(DomainError::Forbidden(_))
        ));

        // Running task with active lease rejects other agents but allows owner renewal.
        let mut running = sample_task(TaskStatus::Running);
        running.claimed_by_agent_id = Some("agent-a".into());
        running.lease_expires_at = Some(now + Duration::seconds(300));
        assert!(can_claim_task(&running, "agent-a", now).is_ok());
        assert!(matches!(
            can_claim_task(&running, "agent-b", now),
            Err(DomainError::Conflict(_))
        ));

        // Running task with expired lease can be reclaimed by another agent.
        running.lease_expires_at = Some(now - Duration::seconds(1));
        assert!(can_claim_task(&running, "agent-b", now).is_ok());

        // A running task without a lease counts as one whose lease ended.
        running.lease_expires_at = None;
        assert!(can_claim_task(&running, "agent-b", now).is_ok());

        // Non-claimable statuses return Conflict.
        for status in [
            TaskStatus::WaitingApproval,
            TaskStatus::Completed,
            TaskStatus::Failed,
            TaskStatus::Cancelled,
        ] {
            let t = sample_task(status);
            assert!(matches!(
                can_claim_task(&t, "agent-a", now),
                Err(DomainError::Conflict(_))
            ));
        }
    }

    #[test]
    fn ensure_running_by_checks_status_and_owner() {
        let mut task = sample_task(TaskStatus::Running);
        task.claimed_by_agent_id = Some("agent-a".into());

        assert!(ensure_running_by(&task, "agent-a").is_ok());
        assert!(matches!(
            ensure_running_by(&task, "agent-b"),
            Err(DomainError::Forbidden(_))
        ));

        task.status = TaskStatus::WaitingApproval;
        assert!(matches!(
            ensure_running_by(&task, "agent-a"),
            Err(DomainError::Conflict(_))
        ));
    }

    #[test]
    fn validate_next_step_enforces_max_steps() {
        let mut task = sample_task(TaskStatus::Running);
        task.max_steps = 3;
        task.step_count = 0;
        assert_eq!(validate_next_step(&task), Ok(1));

        task.step_count = 2;
        assert_eq!(validate_next_step(&task), Ok(3));

        task.step_count = 3;
        assert_eq!(
            validate_next_step(&task),
            Err(DomainError::MaxStepsExceeded { current: 3, max: 3 })
        );
    }

    #[test]
    fn should_offload_content_uses_inline_limit_boundary() {
        let at_limit = "a".repeat(INLINE_CONTENT_LIMIT_BYTES);
        assert!(!should_offload_content(&at_limit));

        let over_limit = "a".repeat(INLINE_CONTENT_LIMIT_BYTES + 1);
        assert!(should_offload_content(&over_limit));
    }

    #[test]
    fn truncate_fcm_text_respects_byte_budget_and_utf8_boundaries() {
        assert_eq!(truncate_fcm_text("hello", 10), "hello");
        assert_eq!(truncate_fcm_text("hello", 5), "hello");
        assert_eq!(truncate_fcm_text("hello world", 8), "hello...");
        assert_eq!(truncate_fcm_text("hello", 0), "");
        assert_eq!(truncate_fcm_text("hello", 2), "he");
        assert_eq!(truncate_fcm_text("hello", 3), "...");

        // Multi-byte UTF-8 characters (each CJK char is 3 bytes).
        let cjk = "你好世界测试";
        let truncated = truncate_fcm_text(cjk, 10);
        assert!(truncated.len() <= 10);
        assert_eq!(truncated, "你好...");
    }

    #[test]
    fn clamp_helpers_enforce_bounds() {
        assert_eq!(clamp_max_steps(None), DEFAULT_MAX_STEPS);
        assert_eq!(clamp_max_steps(Some(0)), 1);
        assert_eq!(clamp_max_steps(Some(500)), MAX_ALLOWED_STEPS);
        assert_eq!(clamp_max_steps(Some(25)), 25);

        assert_eq!(clamp_lease_secs(None), DEFAULT_LEASE_SECS);
        assert_eq!(clamp_lease_secs(Some(0)), 1);
        assert_eq!(clamp_lease_secs(Some(99999)), MAX_LEASE_SECS);
        assert_eq!(clamp_lease_secs(Some(120)), 120);
    }
}
