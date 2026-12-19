//! State shared by every workspace screen.

use std::collections::{BTreeMap, BTreeSet};

use ember_domain::{AgentProfile, ClientConfig, MemoryEntry, Message, Task, TaskStatus, Thread};
use weave::{ReadSignal, WriteSignal, signal};

use super::composer::Staged;
use crate::bridge::AuthUser;

/// Primary navigation tabs in the Ember workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Threads,
    Tasks,
    Agents,
    Memories,
}

/// Filter pills for the Tasks & Approvals view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFilter {
    All,
    NeedsApproval,
    Queued,
    Running,
    Done,
}

impl TaskFilter {
    /// Returns `true` if `task` matches this filter pill.
    pub fn matches(self, task: &Task) -> bool {
        match self {
            Self::All => true,
            Self::NeedsApproval => task.status == TaskStatus::WaitingApproval,
            Self::Queued => task.status == TaskStatus::Queued,
            Self::Running => task.status == TaskStatus::Running,
            Self::Done => task.status.is_terminal(),
        }
    }
}

/// What is being done to a task while the server has not replied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskAction {
    Approve,
    Reject,
    Cancel,
}

/// Scope filter for the Memories view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScopeFilter {
    All,
    Shared,
}

/// Issued one-time API key displayed in the Agents banner until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IssuedKeyBanner {
    pub(super) agent_name: String,
    pub(super) api_key: String,
}

pub(super) type SignalPair<T> = (ReadSignal<T>, WriteSignal<T>);

/// Copyable bundle of reactive signals backing the Ember workspace.
#[derive(Clone, Copy)]
pub(super) struct WorkspaceState {
    pub(super) config: SignalPair<Option<ClientConfig>>,
    pub(super) auth_user: SignalPair<Option<AuthUser>>,
    pub(super) auth_ready: SignalPair<bool>,
    pub(super) active_tab: SignalPair<Tab>,
    pub(super) error_banner: SignalPair<Option<String>>,
    pub(super) notice_banner: SignalPair<Option<String>>,
    pub(super) push_enabled: SignalPair<bool>,

    // Auth gate manual/dev fallback inputs.
    pub(super) manual_token: SignalPair<String>,
    pub(super) manual_name: SignalPair<String>,
    pub(super) token_error: SignalPair<Option<String>>,

    // Threads & messages.
    pub(super) threads: SignalPair<Vec<Thread>>,
    pub(super) selected_thread_id: SignalPair<Option<String>>,
    pub(super) messages: SignalPair<Vec<Message>>,
    pub(super) new_thread_title: SignalPair<String>,
    pub(super) new_thread_nonce: SignalPair<u64>,
    /// Each thread's unsent text, by thread id.
    pub(super) composer_texts: SignalPair<BTreeMap<String, String>>,
    pub(super) dispatch_as_task: SignalPair<bool>,
    pub(super) dispatch_max_steps: SignalPair<String>,
    pub(super) dispatch_agent_id: SignalPair<String>,

    /// Phones show either the list or the conversation.
    pub(super) conversation_open: SignalPair<bool>,
    pub(super) threads_loaded: SignalPair<bool>,
    /// The last load of the list failed.
    pub(super) threads_failed: SignalPair<bool>,
    /// The thread whose messages did not load the last time.
    pub(super) messages_failed: SignalPair<Option<String>>,
    /// The thread whose messages are in `messages`.
    pub(super) messages_for: SignalPair<Option<String>>,
    /// Threads with a message on its way.
    pub(super) sending: SignalPair<BTreeSet<String>>,
    pub(super) staged: SignalPair<Vec<Staged>>,
    pub(super) next_staged_key: SignalPair<u64>,
    /// Caret in the message field, as a UTF-16 offset.
    pub(super) composer_caret: SignalPair<usize>,
    pub(super) mention_index: SignalPair<usize>,
    /// Start of the `@word` whose list was closed.
    pub(super) mention_dismissed: SignalPair<Option<usize>>,

    // Tasks & approvals.
    pub(super) tasks: SignalPair<Vec<Task>>,
    pub(super) task_filter: SignalPair<TaskFilter>,
    pub(super) approval_comments: SignalPair<BTreeMap<String, String>>,
    pub(super) tasks_loaded: SignalPair<bool>,
    /// The last load of the list failed.
    pub(super) tasks_failed: SignalPair<bool>,
    /// Number of the newest load that was started.
    pub(super) tasks_requested: SignalPair<u64>,
    /// Replies to this load and older ones are out of date.
    pub(super) tasks_applied: SignalPair<u64>,
    /// When the task cards last changed places, in ms since the epoch.
    pub(super) tasks_moved_at: SignalPair<f64>,
    /// Tasks with a decision or cancellation on its way.
    pub(super) task_pending: SignalPair<BTreeMap<String, TaskAction>>,

    // Agents.
    pub(super) agents: SignalPair<Vec<AgentProfile>>,
    pub(super) new_agent_name: SignalPair<String>,
    pub(super) new_agent_desc: SignalPair<String>,
    pub(super) new_agent_caps: SignalPair<String>,
    pub(super) new_agent_nonce: SignalPair<u64>,
    pub(super) issued_key: SignalPair<Option<IssuedKeyBanner>>,

    // Memories.
    pub(super) memories: SignalPair<Vec<MemoryEntry>>,
    pub(super) memory_query: SignalPair<String>,
    pub(super) memory_scope: SignalPair<MemoryScopeFilter>,
    pub(super) new_mem_title: SignalPair<String>,
    pub(super) new_mem_summary: SignalPair<String>,
    pub(super) new_mem_tags: SignalPair<String>,
    pub(super) new_mem_nonce: SignalPair<u64>,
}

impl WorkspaceState {
    pub(super) fn new() -> Self {
        Self {
            config: signal(None),
            auth_user: signal(None),
            auth_ready: signal(false),
            active_tab: signal(Tab::Threads),
            error_banner: signal(None),
            notice_banner: signal(None),
            push_enabled: signal(false),

            manual_token: signal(String::new()),
            manual_name: signal("Local Owner".to_owned()),
            token_error: signal(None),

            threads: signal(Vec::new()),
            selected_thread_id: signal(None),
            messages: signal(Vec::new()),
            new_thread_title: signal(String::new()),
            new_thread_nonce: signal(0),
            composer_texts: signal(BTreeMap::new()),
            dispatch_as_task: signal(false),
            dispatch_max_steps: signal("15".to_owned()),
            dispatch_agent_id: signal(String::new()),

            conversation_open: signal(false),
            threads_loaded: signal(false),
            threads_failed: signal(false),
            messages_failed: signal(None),
            messages_for: signal(None),
            sending: signal(BTreeSet::new()),
            staged: signal(Vec::new()),
            next_staged_key: signal(0),
            composer_caret: signal(0),
            mention_index: signal(0),
            mention_dismissed: signal(None),

            tasks: signal(Vec::new()),
            task_filter: signal(TaskFilter::All),
            approval_comments: signal(BTreeMap::new()),
            tasks_loaded: signal(false),
            tasks_failed: signal(false),
            tasks_requested: signal(0),
            tasks_applied: signal(0),
            tasks_moved_at: signal(0.0),
            task_pending: signal(BTreeMap::new()),

            agents: signal(Vec::new()),
            new_agent_name: signal(String::new()),
            new_agent_desc: signal(String::new()),
            new_agent_caps: signal(String::new()),
            new_agent_nonce: signal(0),
            issued_key: signal(None),

            memories: signal(Vec::new()),
            memory_query: signal(String::new()),
            memory_scope: signal(MemoryScopeFilter::All),
            new_mem_title: signal(String::new()),
            new_mem_summary: signal(String::new()),
            new_mem_tags: signal(String::new()),
            new_mem_nonce: signal(0),
        }
    }

    pub(super) fn set_error(self, message: impl Into<String>) {
        self.error_banner.1.set(Some(message.into()));
    }

    pub(super) fn clear_error(self) {
        self.error_banner.1.set(None);
    }

    pub(super) fn set_notice(self, message: impl Into<String>) {
        self.notice_banner.1.set(Some(message.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::sample_task;

    #[test]
    fn task_filter_matches_expected_statuses() {
        let queued = sample_task(TaskStatus::Queued);
        let running = sample_task(TaskStatus::Running);
        let waiting = sample_task(TaskStatus::WaitingApproval);
        let done = sample_task(TaskStatus::Completed);
        let failed = sample_task(TaskStatus::Failed);

        assert!(TaskFilter::All.matches(&queued));
        assert!(TaskFilter::NeedsApproval.matches(&waiting));
        assert!(!TaskFilter::NeedsApproval.matches(&running));
        assert!(TaskFilter::Queued.matches(&queued));
        assert!(TaskFilter::Running.matches(&running));
        assert!(TaskFilter::Done.matches(&done));
        assert!(TaskFilter::Done.matches(&failed));
        assert!(!TaskFilter::Done.matches(&waiting));
    }
}
