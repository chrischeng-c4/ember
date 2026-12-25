//! State shared by every workspace screen.

use super::project_dialogs::{MachineChoice, Phase, ProjectDialog, Step, drop_dialog};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet};

use ember_domain::{
    AgentProfile, ClientConfig, MemoryEntry, Message, Project, Task, TaskStatus, Thread,
};
use weave::{ReadSignal, WriteSignal, memo, signal};

use super::composer::Staged;
use super::projects::Link;
use crate::bridge::{self, AuthUser};

/// What the access check said about the signed-in account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Checking,
    Allowed,
    Denied,
    /// The server could not say; `rejected` when it refused the sign-in itself.
    Failed {
        rejected: bool,
    },
}

/// What came of "Check again".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AccessNote {
    StillDenied,
    Failed,
}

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
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) api_key: String,
}

/// Where the agent form says what went wrong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AgentErrors {
    pub(super) name: Option<String>,
    pub(super) project: Option<String>,
    pub(super) form: Option<String>,
}

/// Where the memory form says what went wrong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct MemoryErrors {
    pub(super) title: Option<String>,
    pub(super) summary: Option<String>,
    pub(super) project: Option<String>,
    pub(super) form: Option<String>,
}

/// What the confirmation dialog is about to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ConfirmKind {
    Revoke,
    Rotate,
    Delete,
}

/// The target of an open confirmation. It is fixed when the dialog opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Confirm {
    pub(super) kind: ConfirmKind,
    pub(super) id: String,
    pub(super) name: String,
}

/// Who asked and from where, to judge a reply that comes later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Ticket {
    pub(super) session: u64,
    pub(super) visit: u64,
}

pub(super) type SignalPair<T> = (ReadSignal<T>, WriteSignal<T>);

/// Copyable bundle of reactive signals backing the Ember workspace.
#[derive(Clone, Copy)]
pub(super) struct WorkspaceState {
    pub(super) config: SignalPair<Option<ClientConfig>>,
    pub(super) auth_user: SignalPair<Option<AuthUser>>,
    pub(super) auth_ready: SignalPair<bool>,
    /// Whose data is on screen; `auth_user` may change before it is checked.
    pub(super) account: SignalPair<Option<String>>,
    pub(super) active_tab: SignalPair<Tab>,
    pub(super) error_banner: SignalPair<Option<String>>,
    pub(super) notice_banner: SignalPair<Option<String>>,
    /// The success message stays until it is dismissed.
    notice_lasts: SignalPair<bool>,
    notice_holds: SignalPair<BTreeSet<Hold>>,
    /// Number of the newest countdown; older ones close nothing.
    notice_timer: SignalPair<u64>,
    pub(super) push_enabled: SignalPair<bool>,

    // Whether the signed-in account may use the workspace.
    pub(super) access: SignalPair<Access>,
    /// An access check is on its way.
    pub(super) access_checking: SignalPair<bool>,
    pub(super) access_note: SignalPair<Option<AccessNote>>,
    /// Whether the last copy of the UID worked.
    pub(super) uid_copied: SignalPair<Option<bool>>,

    // Auth gate manual/dev fallback inputs.
    pub(super) manual_token: SignalPair<String>,
    pub(super) manual_name: SignalPair<String>,
    pub(super) token_error: SignalPair<Option<String>>,

    // Projects.
    /// Every project, archived ones too.
    pub(super) projects: SignalPair<Vec<Project>>,
    pub(super) projects_loaded: SignalPair<bool>,
    pub(super) projects_failed: SignalPair<bool>,
    pub(super) projects_requested: SignalPair<u64>,
    pub(super) projects_applied: SignalPair<u64>,
    /// What the person picked in the switcher; `None` is All projects.
    pub(super) chosen_project: SignalPair<Option<String>>,
    /// The text of the field that filters a long list of projects.
    pub(super) project_search: SignalPair<String>,
    /// What the forms have in their project field; empty is nothing.
    pub(super) new_thread_project: SignalPair<String>,
    pub(super) new_agent_project: SignalPair<String>,
    pub(super) new_mem_project: SignalPair<String>,
    pub(super) thread_project_error: SignalPair<Option<String>>,
    /// What the address asked to open and is not open yet.
    pub(super) pending_link: SignalPair<Option<Link>>,
    /// The `?project=` next to a thread or task link.
    pub(super) link_project: SignalPair<Option<String>>,
    /// The server has been asked about the linked item.
    pub(super) link_asked: SignalPair<bool>,
    /// The project of each thread made on this page, by thread id.
    pub(super) created_threads: SignalPair<BTreeMap<String, String>>,
    /// A thread or task of an archived project, opened from a link.
    pub(super) linked_thread: SignalPair<Option<Thread>>,
    pub(super) linked_task: SignalPair<Option<Task>>,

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
    pub(super) threads_requested: SignalPair<u64>,
    pub(super) threads_applied: SignalPair<u64>,
    pub(super) messages_requested: SignalPair<u64>,
    pub(super) messages_applied: SignalPair<u64>,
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

    // Agents, memories and their confirmations.
    /// Manage projects is shown in place of the four screens.
    pub(super) managing: SignalPair<bool>,
    /// What `GET /projects` says about this hub.
    pub(super) can_create: SignalPair<bool>,
    /// The open dialog of projects, and what it shows.
    pub(super) dialog: SignalPair<Option<ProjectDialog>>,
    pub(super) dialog_phase: SignalPair<Phase>,
    pub(super) dialog_step: ReadSignal<Step>,
    pub(super) dialog_error: SignalPair<Option<String>>,
    pub(super) dialog_name: SignalPair<String>,
    /// The archive that the open dialog continues.
    pub(super) dialog_seq: SignalPair<Option<u64>>,
    /// `archive_seq` of the project when its archive dialog was opened.
    pub(super) dialog_base: SignalPair<u64>,
    /// Tasks that the answers to this dialog have cancelled.
    pub(super) dialog_cancelled: SignalPair<usize>,
    /// Open tasks of the unfinished archives, by project.
    pub(super) open_left: SignalPair<BTreeMap<String, usize>>,
    /// Numbers the dialogs, so that a late reply finds its own.
    pub(super) dialog_serial: SignalPair<u64>,
    pub(super) machines: SignalPair<Vec<MachineChoice>>,
    pub(super) machines_picked: SignalPair<BTreeSet<String>>,
    /// Projects whose unarchive is on its way.
    pub(super) unarchiving: SignalPair<BTreeSet<String>>,
    /// Counts sign-outs; replies to an earlier user are dropped.
    pub(super) session: SignalPair<u64>,
    /// Counts departures from the Agents screen.
    pub(super) agent_visit: SignalPair<u64>,
    pub(super) agents_loaded: SignalPair<bool>,
    pub(super) agents_failed: SignalPair<bool>,
    pub(super) agents_requested: SignalPair<u64>,
    pub(super) agents_applied: SignalPair<u64>,
    /// When each agent was last seen, from the changed documents of
    /// `agent_presence`. It changes the cards without a load of the list.
    pub(super) agent_presence: SignalPair<BTreeMap<String, DateTime<Utc>>>,
    pub(super) agent_errors: SignalPair<AgentErrors>,
    pub(super) agent_creating: SignalPair<bool>,
    /// Whether the last copy of the key worked.
    pub(super) copy_result: SignalPair<Option<bool>>,
    /// The search text that the list was asked for.
    pub(super) memory_searched: SignalPair<String>,
    pub(super) memories_loaded: SignalPair<bool>,
    pub(super) memories_failed: SignalPair<bool>,
    pub(super) memories_requested: SignalPair<u64>,
    pub(super) memories_applied: SignalPair<u64>,
    pub(super) memory_errors: SignalPair<MemoryErrors>,
    pub(super) memory_saving: SignalPair<bool>,
    pub(super) confirm: SignalPair<Option<Confirm>>,
    pub(super) confirm_error: SignalPair<Option<String>>,
    /// Confirmed actions that the server has not answered.
    pub(super) confirm_pending: SignalPair<BTreeSet<(ConfirmKind, String)>>,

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
        let dialog_phase = signal(Phase::Ready);
        Self {
            config: signal(None),
            auth_user: signal(None),
            auth_ready: signal(false),
            account: signal(None),
            active_tab: signal(Tab::Threads),
            error_banner: signal(None),
            notice_banner: signal(None),
            notice_lasts: signal(false),
            notice_holds: signal(BTreeSet::new()),
            notice_timer: signal(0),
            push_enabled: signal(false),

            access: signal(Access::Checking),
            access_checking: signal(false),
            access_note: signal(None),
            uid_copied: signal(None),

            manual_token: signal(String::new()),
            manual_name: signal("Local Owner".to_owned()),
            token_error: signal(None),

            projects: signal(Vec::new()),
            projects_loaded: signal(false),
            projects_failed: signal(false),
            projects_requested: signal(0),
            projects_applied: signal(0),
            chosen_project: signal(None),
            project_search: signal(String::new()),
            new_thread_project: signal(String::new()),
            new_agent_project: signal(String::new()),
            new_mem_project: signal(String::new()),
            thread_project_error: signal(None),
            pending_link: signal(None),
            link_project: signal(None),
            link_asked: signal(false),
            created_threads: signal(BTreeMap::new()),
            linked_thread: signal(None),
            linked_task: signal(None),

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
            threads_requested: signal(0),
            threads_applied: signal(0),
            messages_requested: signal(0),
            messages_applied: signal(0),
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

            managing: signal(false),
            can_create: signal(false),
            dialog: signal(None),
            dialog_phase,
            dialog_step: memo(move || dialog_phase.0.get().step()),
            dialog_error: signal(None),
            dialog_name: signal(String::new()),
            dialog_seq: signal(None),
            dialog_base: signal(0),
            dialog_cancelled: signal(0),
            open_left: signal(BTreeMap::new()),
            dialog_serial: signal(0),
            machines: signal(Vec::new()),
            machines_picked: signal(BTreeSet::new()),
            unarchiving: signal(BTreeSet::new()),
            session: signal(0),
            agent_visit: signal(0),
            agents_loaded: signal(false),
            agents_failed: signal(false),
            agents_requested: signal(0),
            agents_applied: signal(0),
            agent_presence: signal(BTreeMap::new()),
            agent_errors: signal(AgentErrors::default()),
            agent_creating: signal(false),
            copy_result: signal(None),
            memory_searched: signal(String::new()),
            memories_loaded: signal(false),
            memories_failed: signal(false),
            memories_requested: signal(0),
            memories_applied: signal(0),
            memory_errors: signal(MemoryErrors::default()),
            memory_saving: signal(false),
            confirm: signal(None),
            confirm_error: signal(None),
            confirm_pending: signal(BTreeSet::new()),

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

    /// Switches screens and forgets what must not outlive the one left.
    pub(super) fn show_tab(self, tab: Tab) {
        let old = self.active_tab.0.get_untracked();
        if old != tab {
            match old {
                Tab::Agents => {
                    self.issued_key.1.set(None);
                    self.copy_result.1.set(None);
                    self.agent_errors.1.set(AgentErrors::default());
                    self.agent_visit.1.update(|n| *n += 1);
                }
                Tab::Memories => self.memory_errors.1.set(MemoryErrors::default()),
                Tab::Threads | Tab::Tasks => {}
            }
            self.confirm_error.1.set(None);
            self.confirm.1.set(None);
        }
        if old != tab {
            self.release_banner();
        }
        drop_dialog(self);
        if self.managing.0.get_untracked() {
            self.managing.1.set(false);
            self.release_banner();
        }
        // The Tasks screen goes back to all tasks.
        if self.linked_task.0.with_untracked(Option::is_some) {
            self.linked_task.1.set(None);
        }
        self.active_tab.1.set(tab);
    }

    /// Leaves the present screen for one that is not a tab.
    pub(super) fn leave_screen(self) {
        drop_dialog(self);
        self.issued_key.1.set(None);
        self.copy_result.1.set(None);
        self.agent_errors.1.set(AgentErrors::default());
        self.memory_errors.1.set(MemoryErrors::default());
        self.agent_visit.1.update(|n| *n += 1);
        self.confirm_error.1.set(None);
        self.confirm.1.set(None);
        if self.linked_task.0.with_untracked(Option::is_some) {
            self.linked_task.1.set(None);
        }
        self.release_banner();
    }

    pub(super) fn set_error(self, message: impl Into<String>) {
        self.change_error(Some(message.into()));
    }

    pub(super) fn clear_error(self) {
        self.change_error(None);
    }

    fn change_error(self, error: Option<String>) {
        if self.error_banner.0.get_untracked() != error {
            self.error_banner.1.set(error);
        }
    }

    /// A success message, which closes by itself.
    pub(super) fn set_notice(self, message: impl Into<String>) {
        self.show_notice(Some(message.into()), false);
    }

    /// A success message that asks the user to do something: only Dismiss closes it.
    pub(super) fn set_lasting_notice(self, message: impl Into<String>) {
        self.show_notice(Some(message.into()), true);
    }

    pub(super) fn clear_notice(self) {
        self.show_notice(None, false);
    }

    fn show_notice(self, message: Option<String>, lasting: bool) {
        self.notice_lasts.1.set(lasting);
        self.notice_banner.1.set(message);
        self.release_banner();
    }

    /// Says that something keeps the success message open, or no longer does.
    pub(super) fn hold_notice(self, hold: Hold, on: bool) {
        if self.notice_holds.0.with_untracked(|h| h.contains(&hold)) == on {
            return;
        }
        self.notice_holds.1.update(|holds| {
            if on {
                holds.insert(hold);
            } else {
                holds.remove(&hold);
            }
        });
        self.restart_notice();
    }

    /// The banner that the pointer or the focus was on is gone, without an event.
    fn release_banner(self) {
        self.notice_holds
            .1
            .update(|holds| holds.retain(|hold| *hold == Hold::PageHidden));
        self.restart_notice();
    }

    /// Gives the message its whole time again, unless something keeps it open.
    fn restart_notice(self) {
        let timer = self.notice_timer.0.get_untracked() + 1;
        self.notice_timer.1.set(timer);
        let stays = self.notice_banner.0.with_untracked(Option::is_none)
            || self.notice_lasts.0.get_untracked()
            || !self.notice_holds.0.with_untracked(BTreeSet::is_empty);
        if stays {
            return;
        }
        self.count_down(timer, NOTICE_MS);
    }

    /// Looks every [`TICK_MS`] for a resting pointer: a message drawn under one
    /// gets no `pointerenter`, and so no `pointerleave` either.
    fn count_down(self, timer: u64, left: u32) {
        bridge::after(TICK_MS, move || {
            if self.notice_timer.0.get_untracked() != timer {
                return;
            }
            if bridge::is_hovered(".ember-banner-hold:hover") {
                self.count_down(timer, NOTICE_MS);
            } else if left > TICK_MS {
                self.count_down(timer, left - TICK_MS);
            } else {
                self.clear_notice();
            }
        });
    }
}

/// How long a success message stays.
const NOTICE_MS: u32 = 6_000;
const TICK_MS: u32 = 250;

/// What keeps a success message from closing by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Hold {
    Pointer,
    Focus,
    PageHidden,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::test_clock::advance;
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

    fn notice(state: WorkspaceState) -> Option<String> {
        state.notice_banner.0.get_untracked()
    }

    #[test]
    fn a_success_message_closes_after_six_seconds() {
        let state = WorkspaceState::new();
        state.set_notice("Memory saved.");
        advance(5_999);
        assert!(notice(state).is_some());
        advance(1);
        assert_eq!(notice(state), None);
    }

    #[test]
    fn an_error_stays() {
        let state = WorkspaceState::new();
        state.set_error("Failed to load tasks.");
        advance(60_000);
        assert!(state.error_banner.0.get_untracked().is_some());
    }

    #[test]
    fn a_held_message_stays_and_gets_six_seconds_again_when_released() {
        for hold in [Hold::Pointer, Hold::Focus, Hold::PageHidden] {
            let state = WorkspaceState::new();
            state.set_notice("Memory saved.");
            advance(5_000);
            state.hold_notice(hold, true);
            advance(60_000);
            assert!(notice(state).is_some(), "{hold:?}");
            state.hold_notice(hold, false);
            advance(5_999);
            assert!(notice(state).is_some(), "{hold:?}");
            advance(1);
            assert_eq!(notice(state), None, "{hold:?}");
        }
    }

    #[test]
    fn every_hold_must_be_released() {
        let state = WorkspaceState::new();
        state.set_notice("Memory saved.");
        state.hold_notice(Hold::Pointer, true);
        state.hold_notice(Hold::Focus, true);
        state.hold_notice(Hold::Pointer, false);
        advance(60_000);
        assert!(notice(state).is_some());
        state.hold_notice(Hold::Focus, false);
        advance(6_000);
        assert_eq!(notice(state), None);
    }

    #[test]
    fn a_new_message_gets_its_own_six_seconds() {
        let state = WorkspaceState::new();
        state.set_notice("first");
        advance(5_000);
        state.set_notice("second");
        advance(5_999);
        assert_eq!(notice(state).as_deref(), Some("second"));
        advance(1);
        assert_eq!(notice(state), None);
    }

    #[test]
    fn a_message_shown_while_the_page_is_hidden_waits_for_it() {
        let state = WorkspaceState::new();
        state.hold_notice(Hold::PageHidden, true);
        state.set_notice("Memory saved.");
        advance(60_000);
        assert!(notice(state).is_some());
        state.hold_notice(Hold::PageHidden, false);
        advance(6_000);
        assert_eq!(notice(state), None);
    }

    // The banner goes away without telling that the pointer or focus left.
    #[test]
    fn a_hold_does_not_outlive_the_banner_it_was_on() {
        let changes: [fn(WorkspaceState); 2] = [
            |state| state.set_notice("next"),
            |state| state.show_tab(Tab::Tasks),
        ];
        for change in changes {
            let state = WorkspaceState::new();
            state.set_notice("first");
            state.hold_notice(Hold::Pointer, true);
            state.hold_notice(Hold::Focus, true);
            change(state);
            advance(6_000);
            assert_eq!(notice(state), None);
        }
        let state = WorkspaceState::new();
        state.set_notice("first");
        state.hold_notice(Hold::Focus, true);
        state.clear_notice();
        state.set_notice("second");
        advance(6_000);
        assert_eq!(notice(state), None);
    }

    #[test]
    fn an_old_timer_does_not_close_a_later_message() {
        let state = WorkspaceState::new();
        state.set_notice("first");
        advance(3_000);
        state.clear_notice();
        state.set_lasting_notice("second");
        advance(60_000);
        assert_eq!(notice(state).as_deref(), Some("second"));
    }

    #[test]
    fn a_new_message_under_the_resting_pointer_stays() {
        let state = WorkspaceState::new();
        state.set_notice("First message");
        state.hold_notice(Hold::Pointer, true);
        bridge::test_dom::set_hovered(Some(".ember-banner-hold:hover"));
        state.set_notice("Second message");
        bridge::test_clock::advance(20_000);
        assert_eq!(
            state.notice_banner.0.get().as_deref(),
            Some("Second message")
        );
        bridge::test_dom::set_hovered(None);
        bridge::test_clock::advance(6_000);
        assert_eq!(state.notice_banner.0.get(), None);
    }

    #[test]
    fn a_list_that_opens_upwards_stays_below_the_floor() {
        assert_eq!(bridge::room_above(600.0, 0.0, 240.0), 240.0);
        assert_eq!(bridge::room_above(200.0, 64.0, 240.0), 128.0);
        assert_eq!(bridge::room_above(60.0, 64.0, 240.0), 48.0);
    }

    #[test]
    fn leaving_a_message_that_appeared_under_the_pointer_gives_six_seconds() {
        let state = WorkspaceState::new();
        bridge::test_dom::set_hovered(Some(".ember-banner-hold:hover"));
        state.set_notice("Memory saved.");
        advance(20_000);
        bridge::test_dom::set_hovered(None);
        advance(5_750);
        assert!(notice(state).is_some());
        advance(500);
        assert_eq!(notice(state), None);
    }

    /// The success banner has its own place, so an error does not redraw it.
    #[test]
    fn a_new_error_keeps_the_focused_success_message() {
        let state = WorkspaceState::new();
        state.set_notice("Memory saved.");
        state.hold_notice(Hold::Focus, true);
        state.set_error("Failed.");
        advance(60_000);
        assert!(notice(state).is_some());
    }

    #[test]
    fn a_list_scrolls_just_enough_to_show_an_item() {
        assert_eq!(bridge::scroll_to_show(56.0, 48.0, 0.0, 240.0), 0.0);
        assert_eq!(bridge::scroll_to_show(296.0, 48.0, 0.0, 240.0), 104.0);
        assert_eq!(bridge::scroll_to_show(56.0, 48.0, 104.0, 240.0), 56.0);
    }
}
