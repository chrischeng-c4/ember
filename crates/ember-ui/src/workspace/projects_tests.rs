//! What the screens show of projects (`docs/design/projects.md`, section 5).
//!
//! A slow reply is a call of its `apply_*` function after the choice changed,
//! so the order of events does not depend on time.

use chrono::Utc;
use ember_domain::{
    AgentProfile, AgentStatus, ApprovalRequest, CreateAgentResponse, MemoryEntry, MemoryScope,
    Message, MessageRole, Project, ProjectStatus, Task, TaskStatus, Thread, ThreadStatus,
};
use weave::View;

use super::agents::{
    apply_agents, apply_created, begin_agents_load, begin_create, render_agents_tab,
};
use super::composer::Staged;
use super::memories::{apply_memories, begin_memories_load, begin_save, render_memories_tab};
use super::projects::{
    Link, apply_linked_task, apply_linked_thread, apply_projects, begin_projects_load, choose,
    chosen, open_link, render_switcher, restore_choice,
};
use super::shell::render_authenticated_layout;
use super::state::{Access, Tab, WorkspaceState};
use super::tasks::{apply_tasks, begin_load, render_tasks_tab};
use super::test_support::sample_task;
use super::threads::{
    apply_messages, apply_new_thread, apply_threads, new_thread_request, render_threads_tab,
    select_thread, set_draft_text, stage_files,
};
use crate::bridge::{self, ApiError, AuthUser, PickedFile};

const ATLAS: &str = "p-atlas";
const BILLING: &str = "p-billing";

/// The view with the content of its reactive slots.
fn html(view: impl FnOnce() -> View) -> String {
    crate::reactive::render_expanded(view)
}

fn project(id: &str, name: &str, slug: &str, status: ProjectStatus) -> Project {
    Project {
        id: id.into(),
        name: name.into(),
        slug: slug.into(),
        status,
        created_by: "user-a".into(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
        archived_at: None,
        archived_by: None,
        cleanup_pending: false,
        archive_seq: 0,
        backfilled_at: None,
        backfill_failed_at: None,
        created_machines: Vec::new(),
    }
}

fn general() -> Project {
    project("default", "General", "general", ProjectStatus::Active)
}

fn atlas() -> Project {
    project(
        ATLAS,
        "Atlas website",
        "atlas-website",
        ProjectStatus::Active,
    )
}

fn billing() -> Project {
    project(
        BILLING,
        "Billing service",
        "billing-service",
        ProjectStatus::Active,
    )
}

fn thread(id: &str, project: &str, unread: bool) -> Thread {
    Thread {
        id: id.into(),
        project_id: project.into(),
        title: format!("Title {id}"),
        participants: Vec::new(),
        active_agent_id: None,
        status: ThreadStatus::Open,
        last_message_at: None,
        last_message_preview: None,
        unread_by: [("user-a".to_owned(), unread)].into(),
        created_by: "user-a".into(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn task(id: &str, project: &str, status: TaskStatus) -> Task {
    let mut task = sample_task(status);
    task.id = id.into();
    task.project_id = project.into();
    task.title = format!("Task {id}");
    if status == TaskStatus::WaitingApproval {
        task.approval_request = Some(ApprovalRequest {
            summary: "Roll out".into(),
            action_type: "deploy".into(),
            payload: None,
            requested_at: Utc::now(),
        });
    }
    task
}

fn agent(slug: &str, project: &str) -> AgentProfile {
    AgentProfile {
        id: format!("id-{slug}"),
        project_id: project.into(),
        name: format!("Name {slug}"),
        slug: slug.into(),
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: "emb_abc".into(),
        last_polled_at: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        revoked_at: None,
        mentions_read_at: None,
        machine_id: None,
        created_by: None,
        key_version: None,
    }
}

fn memory(id: &str, project: &str) -> MemoryEntry {
    MemoryEntry {
        id: id.into(),
        project_id: project.into(),
        scope: MemoryScope::Shared,
        title: format!("Memory {id}"),
        summary: "Summary".into(),
        tags: Vec::new(),
        source_thread_id: None,
        embedding: None,
        created_by: "user-a".into(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn message(thread: &str, content: &str) -> Message {
    Message {
        id: format!("m-{thread}"),
        thread_id: thread.into(),
        role: MessageRole::Human,
        author_id: "user-a".into(),
        author_name: "Alice".into(),
        content: content.into(),
        mentions: Vec::new(),
        task_id: None,
        attachments: Vec::new(),
        content_offloaded: false,
        created_at: Utc::now(),
    }
}

fn signed_in() -> WorkspaceState {
    let state = WorkspaceState::new();
    state.access.1.set(Access::Allowed);
    state.account.1.set(Some("user-a".into()));
    state.auth_user.1.set(Some(AuthUser {
        uid: "user-a".into(),
        email: "a@example.test".into(),
        display_name: "Alice".into(),
        is_demo: false,
        token_sign_in: None,
    }));
    state
}

fn load_projects(state: WorkspaceState, projects: Vec<Project>) {
    let seq = begin_projects_load(state);
    apply_projects(state, seq, Ok(projects));
}

fn load_threads(state: WorkspaceState, threads: Vec<Thread>) {
    let session = state.session.0.get_untracked();
    apply_threads(state, session, Ok(threads));
}

fn load_tasks(state: WorkspaceState, tasks: Vec<Task>) {
    let seq = begin_load(state);
    apply_tasks(state, seq, Ok(tasks));
}

fn load_agents(state: WorkspaceState, agents: Vec<AgentProfile>) {
    let seq = begin_agents_load(state);
    apply_agents(state, seq, Ok(agents));
}

fn load_memories(state: WorkspaceState, memories: Vec<MemoryEntry>) {
    let seq = begin_memories_load(state);
    apply_memories(state, seq, Ok(memories));
}

/// General, Atlas and Billing, with one thing of each kind in each.
fn hub() -> WorkspaceState {
    let state = signed_in();
    load_projects(state, vec![atlas(), billing(), general()]);
    load_threads(
        state,
        vec![
            thread("t-atlas", ATLAS, true),
            thread("t-billing", BILLING, true),
            thread("t-general", "default", false),
        ],
    );
    load_tasks(
        state,
        vec![
            task("k-atlas", ATLAS, TaskStatus::WaitingApproval),
            task("k-billing", BILLING, TaskStatus::Queued),
        ],
    );
    load_agents(
        state,
        vec![agent("atlas-bot", ATLAS), agent("billing-bot", BILLING)],
    );
    load_memories(
        state,
        vec![memory("n-atlas", ATLAS), memory("n-billing", BILLING)],
    );
    state
}

fn screens(state: WorkspaceState) -> [String; 4] {
    [
        html(move || render_threads_tab(state)),
        html(move || render_tasks_tab(state)),
        html(move || render_agents_tab(state)),
        html(move || render_memories_tab(state)),
    ]
}

const ATLAS_ITEMS: [&str; 4] = [
    "Title t-atlas",
    "Task k-atlas",
    "Name atlas-bot",
    "Memory n-atlas",
];
const BILLING_ITEMS: [&str; 4] = [
    "Title t-billing",
    "Task k-billing",
    "Name billing-bot",
    "Memory n-billing",
];

#[test]
fn a_chosen_project_filters_all_four_screens() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    for (screen, (own, other)) in screens(state)
        .iter()
        .zip(ATLAS_ITEMS.iter().zip(BILLING_ITEMS))
    {
        assert!(screen.contains(own), "{own}: {screen}");
        assert!(!screen.contains(other), "{other}: {screen}");
        assert!(!screen.contains("ember-project-tag"), "{screen}");
    }
}

#[test]
fn all_projects_shows_everything_with_the_project_name() {
    let state = hub();
    choose(state, None);
    for (screen, (own, other)) in screens(state)
        .iter()
        .zip(ATLAS_ITEMS.iter().zip(BILLING_ITEMS))
    {
        assert!(screen.contains(own) && screen.contains(other), "{screen}");
        assert!(screen.contains("ember-project-tag"), "{screen}");
        assert!(screen.contains("Atlas website"), "{screen}");
        assert!(screen.contains("Billing service"), "{screen}");
    }
}

#[test]
fn the_approval_card_names_the_project_before_the_approve_button() {
    let state = hub();
    let shown = html(move || render_tasks_tab(state));
    let tag = shown.find("Atlas website").expect("the project is named");
    let approve = shown
        .find("task-approve-k-atlas")
        .expect("an approve button");
    assert!(tag < approve, "{shown}");
}

#[test]
fn with_one_project_nothing_is_shown_about_projects() {
    let state = signed_in();
    let old = project(
        "p-old",
        "Old campaign",
        "old-campaign",
        ProjectStatus::Archived,
    );
    load_projects(state, vec![general(), old]);
    load_threads(state, vec![thread("t-general", "default", false)]);
    load_tasks(state, vec![task("k", "default", TaskStatus::Queued)]);
    load_agents(state, vec![agent("bot", "default")]);
    load_memories(state, vec![memory("n", "default")]);
    assert_eq!(
        html(move || render_switcher(state))
            .matches("<button")
            .count(),
        0
    );
    for screen in screens(state) {
        assert!(!screen.contains("General"), "{screen}");
        assert!(!screen.contains("ember-project"), "{screen}");
    }
    let request = new_thread_request(state, "Plan".into()).expect("nothing to choose");
    assert_eq!(request.project_id.as_deref(), Some("default"));
}

#[test]
fn the_switcher_lists_the_projects_with_what_needs_attention() {
    let state = hub();
    choose(state, Some(BILLING.into()));
    let shown = html(move || render_switcher(state));
    assert!(
        shown.contains("aria-label=\"Project: Billing service\""),
        "{shown}"
    );
    assert!(
        shown.contains("aria-label=\"Another project needs attention\""),
        "{shown}"
    );
    assert!(shown.contains("aria-label=\"Choose a project\""), "{shown}");
    let all = shown.find("All projects").unwrap();
    let atlas = shown[all..].find("Atlas website").unwrap() + all;
    let general = shown[atlas..].find("General").unwrap() + atlas;
    assert!(all < atlas && atlas < general, "{shown}");
    // Atlas: an unread thread and a waiting task. Billing: an unread thread.
    assert!(shown.contains("aria-label=\"2 need attention\""), "{shown}");
    assert!(shown.contains("aria-label=\"1 need attention\""), "{shown}");
    assert!(shown.contains("aria-label=\"3 need attention\""), "{shown}");
    assert_eq!(shown.matches("aria-current=\"true\"").count(), 1, "{shown}");
    assert!(!shown.contains("Find a project"), "{shown}");
    assert!(!shown.contains("billing-service"), "{shown}");
}

#[test]
fn an_expired_lease_needs_attention() {
    let state = signed_in();
    load_projects(state, vec![atlas(), general()]);
    let mut stopped = task("k", ATLAS, TaskStatus::Running);
    stopped.lease_expires_at = Some(Utc::now() - chrono::Duration::minutes(1));
    load_tasks(state, vec![stopped]);
    choose(state, Some("default".into()));
    let shown = html(move || render_switcher(state));
    assert!(
        shown.contains("aria-label=\"Another project needs attention\""),
        "{shown}"
    );
}

#[test]
fn equal_names_show_their_slugs_and_long_names_keep_their_title() {
    let state = signed_in();
    let twin = project(
        "p-twin",
        "Atlas website",
        "atlas-website-3f9a",
        ProjectStatus::Active,
    );
    let long = "二〇二七年度客戶服務入口網站改版與資料移轉專案第二階段";
    load_projects(
        state,
        vec![
            atlas(),
            twin,
            project("p-long", long, "project-9c04d1ee", ProjectStatus::Active),
        ],
    );
    choose(state, Some("p-long".into()));
    let shown = html(move || render_switcher(state));
    assert!(shown.contains("atlas-website-3f9a"), "{shown}");
    assert!(shown.contains(">atlas-website<"), "{shown}");
    assert!(!shown.contains(">project-9c04d1ee<"), "{shown}");
    assert!(shown.contains(&format!("title=\"{long}\"")), "{shown}");
}

#[test]
fn more_than_eight_projects_can_be_filtered_by_name_or_slug() {
    let state = signed_in();
    let mut list = vec![general()];
    for n in 1..=8 {
        list.push(project(
            &format!("p{n}"),
            &format!("Site {n}"),
            &format!("s-{n}"),
            ProjectStatus::Active,
        ));
    }
    load_projects(state, list);
    assert!(html(move || render_switcher(state)).contains("Find a project"));
    state.project_search.1.set("S-3".into());
    let shown = html(move || render_switcher(state));
    assert!(shown.contains("Site 3"), "{shown}");
    assert!(!shown.contains("Site 4"), "{shown}");
}

#[test]
fn a_failed_list_says_so_and_leaves_the_screens_in_all_projects() {
    let state = signed_in();
    bridge::storage_set("ember.project.user-a", Some(ATLAS));
    restore_choice(state, "user-a");
    let seq = begin_projects_load(state);
    let loading = html(move || render_switcher(state));
    assert!(
        loading.contains("aria-label=\"Loading projects\""),
        "{loading}"
    );
    apply_projects(
        state,
        seq,
        Err(ApiError {
            status: 0,
            code: "NETWORK".into(),
            message: "timed out".into(),
        }),
    );
    let failed = html(move || render_switcher(state));
    assert!(failed.contains("Could not load projects."), "{failed}");
    assert!(failed.contains("Retry"), "{failed}");
    assert_eq!(chosen(state), None);
}

#[test]
fn a_slow_reply_does_not_bring_back_an_older_project_list() {
    let state = signed_in();
    let old = begin_projects_load(state);
    load_projects(state, vec![atlas(), billing(), general()]);
    apply_projects(state, old, Ok(vec![general()]));
    assert_eq!(state.projects.0.get_untracked().len(), 3);
}

#[test]
fn the_last_choice_is_remembered_for_each_account() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    let next = signed_in();
    restore_choice(next, "user-a");
    load_projects(next, vec![atlas(), billing(), general()]);
    assert_eq!(chosen(next).as_deref(), Some(ATLAS));

    let other = signed_in();
    restore_choice(other, "user-b");
    load_projects(other, vec![atlas(), billing(), general()]);
    assert_eq!(chosen(other), None);
}

#[test]
fn a_last_choice_that_is_archived_or_gone_opens_all_projects() {
    let archived = project(
        ATLAS,
        "Atlas website",
        "atlas-website",
        ProjectStatus::Archived,
    );
    for (list, notice) in [
        (
            vec![archived, billing(), general()],
            Some("Atlas website is archived. Showing all projects."),
        ),
        (vec![billing(), general()], None),
    ] {
        bridge::storage_set("ember.project.user-a", Some(ATLAS));
        let state = signed_in();
        restore_choice(state, "user-a");
        load_projects(state, list);
        assert_eq!(chosen(state), None);
        assert_eq!(state.notice_banner.0.get_untracked().as_deref(), notice);
    }
}

#[test]
fn switching_leaves_a_thread_of_another_project() {
    let state = hub();
    select_thread(state, "t-atlas".into());
    choose(state, Some(BILLING.into()));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-billing")
    );
}

#[test]
fn messages_that_arrive_after_a_switch_are_not_shown() {
    let state = hub();
    select_thread(state, "t-atlas".into());
    let session = state.session.0.get_untracked();
    choose(state, Some(BILLING.into()));
    apply_messages(
        state,
        session,
        "t-atlas".into(),
        Ok(vec![message("t-atlas", "ATLAS SECRET")]),
    );
    let shown = html(move || render_threads_tab(state));
    assert!(!shown.contains("ATLAS SECRET"), "{shown}");
}

#[test]
fn lists_that_arrive_after_a_switch_show_only_the_chosen_project() {
    let state = hub();
    let session = state.session.0.get_untracked();
    let tasks = begin_load(state);
    let agents = begin_agents_load(state);
    let memories = begin_memories_load(state);
    choose(state, Some(BILLING.into()));
    state.selected_thread_id.1.set(None);
    apply_threads(
        state,
        session,
        Ok(vec![
            thread("t-atlas", ATLAS, false),
            thread("t-billing", BILLING, false),
        ]),
    );
    apply_tasks(
        state,
        tasks,
        Ok(vec![task("k-atlas", ATLAS, TaskStatus::Queued)]),
    );
    apply_agents(state, agents, Ok(vec![agent("atlas-bot", ATLAS)]));
    apply_memories(state, memories, Ok(vec![memory("n-atlas", ATLAS)]));
    for (screen, item) in screens(state).iter().zip(ATLAS_ITEMS) {
        assert!(!screen.contains(item), "{item}: {screen}");
    }
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-billing")
    );
}

#[test]
fn a_thread_created_before_a_switch_is_not_opened_in_the_other_project() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    let session = state.session.0.get_untracked();
    choose(state, Some(BILLING.into()));
    apply_new_thread(state, session, Ok(thread("t-new", ATLAS, false)));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-billing")
    );
}

#[test]
fn a_key_that_arrives_after_a_switch_is_not_shown() {
    let state = hub();
    state.active_tab.1.set(Tab::Agents);
    choose(state, Some(ATLAS.into()));
    state.new_agent_name.1.set("Bot".into());
    let (_, ticket) = begin_create(state).expect("sent");
    choose(state, Some(BILLING.into()));
    apply_created(
        state,
        ticket,
        Ok(CreateAgentResponse {
            agent: agent("new-bot", ATLAS),
            api_key: "emb_secret_value".into(),
        }),
    );
    let shown = html(move || render_agents_tab(state));
    assert!(!shown.contains("emb_secret_value"), "{shown}");
    let notice = state.notice_banner.0.get_untracked().unwrap_or_default();
    assert!(notice.contains("Rotate the key"), "{notice}");
}

#[test]
fn a_new_thread_goes_to_the_chosen_project_without_a_field() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    assert!(!html(move || render_threads_tab(state)).contains("ember-new-thread-project"));
    let request = new_thread_request(state, "Plan".into()).expect("sent");
    assert_eq!(request.project_id.as_deref(), Some(ATLAS));
}

#[test]
fn in_all_projects_a_new_thread_needs_a_chosen_project() {
    let state = hub();
    let shown = html(move || render_threads_tab(state));
    assert!(shown.contains("ember-new-thread-project"), "{shown}");
    assert!(shown.contains("Choose a project<"), "{shown}");
    assert!(new_thread_request(state, "Plan".into()).is_none());
    assert_eq!(
        state.thread_project_error.0.get_untracked().as_deref(),
        Some("Choose a project for this thread.")
    );
    state.new_thread_project.1.set(BILLING.into());
    let request = new_thread_request(state, "Plan".into()).expect("sent");
    assert_eq!(request.project_id.as_deref(), Some(BILLING));
}

#[test]
fn a_new_agent_and_a_new_memory_carry_a_project() {
    let state = hub();
    state.new_agent_name.1.set("Bot".into());
    state.new_mem_title.1.set("Title".into());
    state.new_mem_summary.1.set("Fact".into());
    assert!(begin_create(state).is_none());
    assert!(begin_save(state).is_none());
    assert_eq!(
        state.agent_errors.0.get_untracked().project.as_deref(),
        Some("Choose a project for this agent.")
    );
    assert_eq!(
        state.memory_errors.0.get_untracked().project.as_deref(),
        Some("Choose a project for this memory.")
    );

    choose(state, Some(ATLAS.into()));
    state.new_agent_name.1.set("Bot".into());
    state.new_mem_title.1.set("Title".into());
    state.new_mem_summary.1.set("Fact".into());
    let (created, _) = begin_create(state).expect("sent");
    assert_eq!(created.project_id.as_deref(), Some(ATLAS));
    let (saved, _) = begin_save(state).expect("sent");
    assert_eq!(saved.project_id.as_deref(), Some(ATLAS));
}

#[test]
fn a_memory_of_another_project_has_no_source_thread() {
    for (picked, source) in [("", Some("t-atlas")), (BILLING, None)] {
        let state = hub();
        choose(state, Some(ATLAS.into()));
        select_thread(state, "t-atlas".into());
        state.new_mem_title.1.set("Title".into());
        state.new_mem_summary.1.set("Fact".into());
        state.new_mem_project.1.set(picked.into());
        let (saved, _) = begin_save(state).expect("sent");
        assert_eq!(saved.source_thread_id.as_deref(), source, "{picked}");
    }
}

#[test]
fn an_upload_uses_the_project_of_its_thread_also_after_a_switch() {
    let state = hub();
    select_thread(state, "t-atlas".into());
    stage_files(
        state,
        vec![PickedFile {
            key: 0,
            name: "a.txt".into(),
            size_bytes: 3,
        }],
    );
    choose(state, Some(BILLING.into()));
    let staged: Vec<Staged> = state.staged.0.get_untracked();
    assert_eq!(staged[0].project_id.as_deref(), Some(ATLAS));
}

#[test]
fn only_agents_of_the_threads_project_are_offered() {
    let state = hub();
    select_thread(state, "t-atlas".into());
    state.dispatch_as_task.1.set(true);
    let shown = html(move || render_threads_tab(state));
    assert!(shown.contains("@atlas-bot"), "{shown}");
    assert!(!shown.contains("@billing-bot"), "{shown}");
}

#[test]
fn a_typed_agent_of_another_project_is_pointed_out() {
    let state = hub();
    select_thread(state, "t-atlas".into());
    set_draft_text(state, "t-atlas", "@billing-bot @atlas-bot check".into());
    let shown = html(move || render_threads_tab(state));
    assert!(
        shown.contains("@billing-bot is in another project and will not see this."),
        "{shown}"
    );
    assert!(
        !shown.contains("@atlas-bot is in another project"),
        "{shown}"
    );
}

#[test]
fn a_project_without_agents_says_so_in_assign_to() {
    let state = hub();
    select_thread(state, "t-general".into());
    state.dispatch_as_task.1.set(true);
    let shown = html(move || render_threads_tab(state));
    assert!(shown.contains("No agents in this project"), "{shown}");
    assert!(
        shown.contains("Register an agent for General to dispatch tasks here."),
        "{shown}"
    );
    assert!(shown.contains("Register agent"), "{shown}");
}

#[test]
fn an_empty_project_says_so_on_each_screen() {
    let state = hub();
    load_projects(
        state,
        vec![
            atlas(),
            billing(),
            general(),
            project("p-m", "Mobile app", "mobile-app", ProjectStatus::Active),
        ],
    );
    choose(state, Some("p-m".into()));
    let [threads, tasks, agents, memories] = screens(state);
    assert!(threads.contains("Mobile app is empty"), "{threads}");
    assert!(
        threads.contains("Start a thread here, or register an agent for this project."),
        "{threads}"
    );
    assert!(tasks.contains("Mobile app has no tasks yet."), "{tasks}");
    assert!(agents.contains("Mobile app has no agents yet."), "{agents}");
    assert!(
        memories.contains("Mobile app has no memories yet."),
        "{memories}"
    );
}

#[test]
fn the_badges_count_the_chosen_project() {
    let state = hub();
    choose(state, Some(BILLING.into()));
    let shown = html(move || render_authenticated_layout(state));
    let nav = &shown[..shown.find("ember-main").unwrap()];
    assert_eq!(
        nav.matches("aria-label=\"1 need attention\"").count(),
        1,
        "{nav}"
    );
    assert_eq!(
        nav.matches("aria-label=\"0 need attention\"").count(),
        3,
        "{nav}"
    );
}

#[test]
fn a_task_cancelled_by_the_archive_says_why() {
    let state = signed_in();
    let mut cancelled = task("k", "default", TaskStatus::Cancelled);
    cancelled.cancel_reason = Some("project_archived".into());
    load_tasks(state, vec![cancelled]);
    let shown = html(move || render_tasks_tab(state));
    assert!(
        shown.contains("Cancelled because the project was archived."),
        "{shown}"
    );
}

#[test]
fn a_linked_thread_of_another_project_switches_and_says_so() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    state.selected_thread_id.1.set(Some("t-billing".into()));
    open_link(state, Link::Thread("t-billing".into()));
    assert_eq!(chosen(state).as_deref(), Some(BILLING));
    assert_eq!(
        state.notice_banner.0.get_untracked().as_deref(),
        Some("Switched to Billing service.")
    );
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-billing")
    );
}

#[test]
fn a_link_in_all_projects_changes_nothing() {
    let state = hub();
    state.selected_thread_id.1.set(Some("t-billing".into()));
    open_link(state, Link::Thread("t-billing".into()));
    assert_eq!(chosen(state), None);
    assert_eq!(state.notice_banner.0.get_untracked(), None);
}

/// The link is opened before the lists are there.
#[test]
fn a_link_waits_for_the_lists() {
    let state = signed_in();
    bridge::storage_set("ember.project.user-a", Some(ATLAS));
    restore_choice(state, "user-a");
    state.selected_thread_id.1.set(Some("t-billing".into()));
    open_link(state, Link::Thread("t-billing".into()));
    load_threads(state, vec![thread("t-billing", BILLING, false)]);
    load_projects(state, vec![atlas(), billing(), general()]);
    assert_eq!(chosen(state).as_deref(), Some(BILLING));
}

#[test]
fn a_linked_thread_of_an_archived_project_opens_read_only() {
    let state = hub();
    let old = project(
        "p-old",
        "Old campaign",
        "old-campaign",
        ProjectStatus::Archived,
    );
    load_projects(state, vec![atlas(), billing(), general(), old]);
    state.selected_thread_id.1.set(Some("t-old".into()));
    open_link(state, Link::Thread("t-old".into()));
    let session = state.session.0.get_untracked();
    apply_linked_thread(state, session, Ok(thread("t-old", "p-old", false)));
    let shown = html(move || render_threads_tab(state));
    assert!(shown.contains("Title t-old"), "{shown}");
    assert!(
        shown.contains("Old campaign is archived. You can read this thread but not reply."),
        "{shown}"
    );
    assert!(!shown.contains("<textarea"), "{shown}");
}

#[test]
fn a_linked_task_of_an_archived_project_has_no_buttons() {
    let state = hub();
    let old = project(
        "p-old",
        "Old campaign",
        "old-campaign",
        ProjectStatus::Archived,
    );
    load_projects(state, vec![atlas(), billing(), general(), old]);
    state.active_tab.1.set(Tab::Tasks);
    open_link(state, Link::Task("k-old".into()));
    let session = state.session.0.get_untracked();
    apply_linked_task(
        state,
        session,
        Ok(task("k-old", "p-old", TaskStatus::WaitingApproval)),
    );
    let shown = html(move || render_tasks_tab(state));
    assert!(shown.contains("Task k-old"), "{shown}");
    assert!(
        shown.contains("Old campaign is archived. You can read this task but not change it."),
        "{shown}"
    );
    assert!(!shown.contains("task-approve-k-old"), "{shown}");
    assert!(!shown.contains("task-cancel-k-old"), "{shown}");
    assert!(!shown.contains("Task k-atlas"), "{shown}");
}

#[test]
fn a_link_that_leads_nowhere_keeps_the_choice() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    state.selected_thread_id.1.set(Some("t-none".into()));
    open_link(state, Link::Thread("t-none".into()));
    let session = state.session.0.get_untracked();
    apply_linked_thread(
        state,
        session,
        Err(ApiError {
            status: 404,
            code: "NOT_FOUND".into(),
            message: "no thread".into(),
        }),
    );
    assert_eq!(
        state.error_banner.0.get_untracked().as_deref(),
        Some("This thread does not exist.")
    );
    assert_eq!(chosen(state).as_deref(), Some(ATLAS));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-atlas")
    );
}

#[test]
fn a_project_link_opens_that_project_and_an_unknown_one_all() {
    let state = hub();
    open_link(state, Link::Project(BILLING.into()));
    assert_eq!(chosen(state).as_deref(), Some(BILLING));
    open_link(state, Link::Project("nope".into()));
    assert_eq!(chosen(state), None);
}

#[test]
fn switching_leaves_a_linked_archived_thread() {
    let state = hub();
    let old = project(
        "p-old",
        "Old campaign",
        "old-campaign",
        ProjectStatus::Archived,
    );
    load_projects(state, vec![atlas(), billing(), general(), old]);
    state.selected_thread_id.1.set(Some("t-old".into()));
    open_link(state, Link::Thread("t-old".into()));
    let session = state.session.0.get_untracked();
    apply_linked_thread(state, session, Ok(thread("t-old", "p-old", false)));
    choose(state, Some(BILLING.into()));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-billing")
    );
}

#[test]
fn switching_leaves_a_new_thread_that_the_list_does_not_have_yet() {
    let state = hub();
    choose(state, Some(ATLAS.into()));
    let session = state.session.0.get_untracked();
    apply_new_thread(state, session, Ok(thread("t-new", ATLAS, false)));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-new")
    );
    choose(state, Some(BILLING.into()));
    assert_eq!(
        state.selected_thread_id.0.get_untracked().as_deref(),
        Some("t-billing")
    );
}
