use chrono::{TimeZone, Utc};
use ember_domain::{Project, ProjectStatus, TaskStatus};
use serde_json::{Value, json};

use super::manage::{
    apply_open_left, apply_unarchived, begin_unarchive, open_manage, render_manage,
};
use super::project_dialogs::{
    ArchiveReply, DialogKind, MachineChoice, Next, Phase, Request, apply_archived, apply_created,
    apply_machines, apply_renamed, apply_reread, begin_submit, close_dialog, continue_archive,
    dialog_closed, open_archive, open_new, open_rename, pick_machine, render_project_dialog,
    reset_dialogs, set_name,
};
use super::projects::{
    Link, ProjectEntry, apply_linked_task, apply_linked_thread, apply_projects,
    begin_projects_load, choose, has_entry, open_link, render_switcher,
};
use super::projects_tests::{
    ATLAS, BILLING, agent, atlas, billing, general, html, hub, load_agents, load_memories,
    load_tasks, load_threads, memory, project, signed_in, task, thread,
};
use super::shell::render_header;
use super::state::{SignalPair, Tab, WorkspaceState};
use super::tasks::render_tasks_tab;
use super::threads::render_threads_tab;
use crate::bridge::{ApiError, test_dom};

/// A list as `GET /projects` answers it, with the same `can_create` on each.
fn load(state: WorkspaceState, projects: Vec<Project>, can_create: bool) {
    let seq = begin_projects_load(state);
    let entries = projects
        .into_iter()
        .map(|project| ProjectEntry {
            project,
            can_create,
        })
        .collect();
    apply_projects(state, seq, Ok(entries));
}

fn old() -> Project {
    let mut old = project(
        "p-old",
        "Old campaign",
        "old-campaign",
        ProjectStatus::Archived,
    );
    old.archived_at = Some(Utc.with_ymd_and_hms(2026, 11, 28, 10, 5, 0).unwrap());
    old.archive_seq = 1;
    old
}

fn archived(mut project: Project, pending: bool) -> Project {
    project.status = ProjectStatus::Archived;
    project.cleanup_pending = pending;
    project.archive_seq += 1;
    project.archived_at = Some(Utc::now());
    project
}

fn creating() -> WorkspaceState {
    let state = hub();
    load(state, vec![atlas(), billing(), general()], true);
    state
}

fn dialog(state: WorkspaceState) -> String {
    html(move || render_project_dialog(state))
}

fn manage(state: WorkspaceState) -> String {
    html(move || render_manage(state))
}

fn read<T: Clone + 'static>(signal: &SignalPair<T>) -> T {
    signal.0.get_untracked()
}

fn asked() -> (String, String) {
    test_dom::focus_asked().expect("a focus")
}

fn focused_back(opener: &str) {
    assert_eq!(
        asked(),
        (opener.to_owned(), "ember-screen-title".to_owned())
    );
}

fn lost() -> ApiError {
    error(0, "NETWORK", "connection lost")
}

fn error(status: u16, code: &str, message: &str) -> ApiError {
    ApiError {
        status,
        code: code.into(),
        message: message.into(),
    }
}

fn banner(state: WorkspaceState) -> String {
    state.error_banner.0.get_untracked().unwrap_or_default()
}

fn notice(state: WorkspaceState) -> String {
    format!("{:?}", state.notice_banner.0.get_untracked())
}

fn submit(state: WorkspaceState) -> Request {
    begin_submit(state).expect("a request")
}

fn body(request: &Request) -> Value {
    request.body.clone().unwrap_or(Value::Null)
}

fn reply(project: Project, cancelled: usize, remaining: usize) -> Result<ArchiveReply, ApiError> {
    Ok(ArchiveReply {
        project,
        cancelled_tasks: cancelled,
        remaining_tasks: remaining,
    })
}

fn sent(next: Next) -> Request {
    match next {
        Next::Send(request) => request,
        other => panic!("expected another request, got {other:?}"),
    }
}

fn kind(state: WorkspaceState) -> Option<DialogKind> {
    read(&state.dialog).map(|d| d.kind)
}

fn status_of(state: WorkspaceState, id: &str) -> (ProjectStatus, bool) {
    let project = read(&state.projects)
        .into_iter()
        .find(|p| p.id == id)
        .expect("in the list");
    (project.status, project.cleanup_pending)
}

fn header(state: WorkspaceState) -> (String, String) {
    let shown = html(move || render_header("Ember Hub".into(), state));
    let (wide, phone) = shown
        .split_once("ember-actions-phone")
        .expect("both action rows");
    (wide.to_owned(), phone.to_owned())
}

// --- the ways in (section 5.7) ---

#[test]
fn the_four_states_of_the_ways_in() {
    // Only General, creating off: as before.
    let state = signed_in();
    load(state, vec![general()], false);
    assert!(!has_entry(state));
    let (wide, phone) = header(state);
    assert!(wide.contains("ember-user-pill"), "{wide}");
    assert!(!wide.contains("Projects"), "{wide}");
    assert!(!phone.contains("Projects"), "{phone}");
    assert_eq!(
        html(move || render_switcher(state))
            .matches("<button")
            .count(),
        0
    );

    // Only General, creating on.
    load(state, vec![general()], true);
    assert!(has_entry(state));
    let (wide, phone) = header(state);
    assert!(wide.contains("Projects"), "{wide}");
    assert!(wide.contains("aria-label=\"Account: Alice\""), "{wide}");
    assert!(
        wide.contains("Enable Push") && wide.contains("Sign Out"),
        "{wide}"
    );
    assert!(phone.contains("Projects"), "{phone}");
    assert_eq!(
        html(move || render_switcher(state))
            .matches("<button")
            .count(),
        0
    );
    assert!(manage(state).contains("New project"));

    // Another project, fewer than two active: no switcher, but the entry stays.
    for can_create in [false, true] {
        let state = signed_in();
        load(state, vec![general(), old()], can_create);
        assert!(has_entry(state));
        assert!(header(state).0.contains("Projects"));
        assert!(!html(move || render_switcher(state)).contains("<button"));
        assert_eq!(manage(state).contains("New project"), can_create);
    }

    // Two active: switcher and entry, "New project" by `can_create`.
    for can_create in [false, true] {
        let state = hub();
        load(state, vec![atlas(), billing(), general()], can_create);
        assert!(has_entry(state));
        let switcher = html(move || render_switcher(state));
        assert!(switcher.contains("Manage projects"), "{switcher}");
        assert_eq!(switcher.contains("New project"), can_create, "{switcher}");
    }
}

#[test]
fn there_is_no_way_in_before_the_list_has_loaded() {
    let state = signed_in();
    assert!(!has_entry(state));
    let seq = begin_projects_load(state);
    apply_projects(state, seq, Err(lost()));
    assert!(!has_entry(state));
    assert!(!header(state).0.contains("ember-account-wide"));
    assert!(!header(state).1.contains("Projects"));
}

#[test]
fn a_hub_that_does_not_say_can_create_cannot() {
    let entry: ProjectEntry =
        serde_json::from_value(serde_json::to_value(general()).expect("a project"))
            .expect("an entry without the field");
    assert!(!entry.can_create);
}

// --- Manage projects ---

#[test]
fn manage_projects_lists_active_and_archived_with_what_is_in_them() {
    let state = creating();
    let mut mobile = project(
        "p-mobile",
        "Mobile app",
        "mobile-app",
        ProjectStatus::Active,
    );
    mobile.created_at = Utc.with_ymd_and_hms(2026, 12, 16, 22, 30, 0).unwrap();
    load(state, vec![atlas(), general(), mobile, old()], true);
    load_threads(state, vec![thread("t-atlas", ATLAS, false)]);
    load_tasks(
        state,
        vec![
            task("k1", ATLAS, TaskStatus::Queued),
            task("k2", ATLAS, TaskStatus::Completed),
        ],
    );
    load_agents(state, vec![agent("atlas-bot", ATLAS)]);
    load_memories(state, vec![]);
    let shown = manage(state);
    assert!(shown.contains("Agents see only their own project. People see all projects."));
    assert!(
        shown.contains("1 thread · 1 agent · 1 open task"),
        "{shown}"
    );
    assert!(shown.contains("No content yet · Created"), "{shown}");
    assert!(shown.contains("Default"), "{shown}");
    assert!(
        shown.contains("New content from older apps goes here"),
        "{shown}"
    );
    assert!(shown.contains("id=\"project-rename-default\""), "{shown}");
    assert!(!shown.contains("id=\"project-archive-default\""), "{shown}");
    assert!(shown.contains("id=\"project-rename-p-atlas\""), "{shown}");
    assert!(shown.contains("id=\"project-archive-p-atlas\""), "{shown}");
    let archived = shown.find(">Archived<").expect("the second section");
    assert!(shown[archived..].contains("Old campaign"), "{shown}");
    assert!(shown[archived..].contains("Read only"), "{shown}");
    assert!(
        shown[archived..].contains("id=\"project-unarchive-p-old\""),
        "{shown}"
    );
    assert!(!shown[..archived].contains("Old campaign"), "{shown}");
}

#[test]
fn manage_projects_without_creating_and_with_only_general() {
    let state = hub();
    load(state, vec![atlas(), billing(), general()], false);
    let shown = manage(state);
    assert!(
        shown.contains("Creating projects is turned off."),
        "{shown}"
    );
    assert!(!shown.contains("New project"), "{shown}");
    assert!(shown.contains("project-archive-p-atlas"), "{shown}");

    let state = signed_in();
    load(state, vec![general()], true);
    let shown = manage(state);
    assert!(shown.contains("No projects yet"), "{shown}");
    assert!(shown.contains("Everything is in General."), "{shown}");
    assert!(shown.contains("id=\"ember-new-project\""), "{shown}");
}

#[test]
fn manage_projects_says_when_the_list_cannot_be_loaded() {
    let state = signed_in();
    let seq = begin_projects_load(state);
    apply_projects(state, seq, Err(lost()));
    let shown = manage(state);
    assert!(shown.contains("Could not load projects."), "{shown}");
    assert!(shown.contains("Retry"), "{shown}");
    assert!(!shown.contains("No projects yet"), "{shown}");
}

#[test]
fn manage_projects_is_not_one_of_the_four_screens() {
    let state = hub();
    open_manage(state);
    assert!(read(&state.managing));
    assert_eq!(asked().0, "ember-screen-title");
    // The tab that was open leads back to it.
    state.show_tab(Tab::Threads);
    assert!(!read(&state.managing));
}

#[test]
fn an_unfinished_archive_offers_to_continue_and_not_to_unarchive() {
    let state = creating();
    load(
        state,
        vec![general(), atlas(), archived(billing(), true)],
        true,
    );
    load_tasks(state, vec![task("k", BILLING, TaskStatus::Queued)]);
    let shown = manage(state);
    assert!(shown.contains("Archive not finished"), "{shown}");
    assert!(
        shown.contains("id=\"project-continue-p-billing\""),
        "{shown}"
    );
    let unarchive = shown
        .find("id=\"project-unarchive-p-billing\"")
        .expect("a disabled button");
    let tag = &shown[shown[..unarchive].rfind('<').unwrap()..];
    let tag = &tag[..tag.find('>').unwrap()];
    assert!(tag.contains("aria-disabled=\"true\""), "{tag}");
    assert!(begin_unarchive(state, BILLING).is_none());
}

#[test]
fn unarchive_needs_no_confirmation_and_is_sent_once() {
    let state = creating();
    load(state, vec![general(), atlas(), old()], true);
    let session = begin_unarchive(state, "p-old").expect("sent");
    assert!(begin_unarchive(state, "p-old").is_none(), "a second click");
    let mut back = old();
    back.status = ProjectStatus::Active;
    apply_unarchived(state, "p-old", session, Ok(back));
    assert_eq!(status_of(state, "p-old").0, ProjectStatus::Active);
    assert!(
        notice(state).contains(
            "Old campaign is active again. Its agents start working again within 15 minutes."
        ),
        "{}",
        notice(state)
    );
    assert!(kind(state).is_none());
}

#[test]
fn a_refused_unarchive_says_why() {
    for (code, text) in [
        (
            "PROJECT_CLEANUP_PENDING",
            "Old campaign is not completely archived yet. Finish archiving first.",
        ),
        (
            "PROJECT_LIMIT",
            "There are 100 active projects. Archive one to create another.",
        ),
    ] {
        let state = creating();
        load(state, vec![general(), atlas(), old()], true);
        let session = begin_unarchive(state, "p-old").unwrap();
        apply_unarchived(state, "p-old", session, Err(error(409, code, "no")));
        assert_eq!(banner(state), text);
        assert_eq!(status_of(state, "p-old").0, ProjectStatus::Archived);
        assert!(
            begin_unarchive(state, "p-old").is_some(),
            "can be tried again"
        );
    }
}

#[test]
fn a_reply_to_the_user_before_changes_nothing() {
    let state = creating();
    load(state, vec![general(), atlas(), old()], true);
    let session = begin_unarchive(state, "p-old").unwrap();
    state.session.1.set(session + 1);
    let mut back = old();
    back.status = ProjectStatus::Active;
    apply_unarchived(state, "p-old", session, Ok(back));
    assert_eq!(status_of(state, "p-old").0, ProjectStatus::Archived);

    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    let request = submit(state);
    reset_dialogs(state);
    state.session.1.set(session + 2);
    apply_created(
        state,
        request.ticket,
        Ok(project(
            "p-mobile",
            "Mobile",
            "mobile",
            ProjectStatus::Active,
        )),
    );
    assert!(!read(&state.projects).iter().any(|p| p.id == "p-mobile"));
    assert!(banner(state).is_empty() && !notice(state).contains("Mobile"));
}

// --- New project ---

fn machine(id: &str, name: &str, owner: &str) -> MachineChoice {
    MachineChoice {
        id: id.into(),
        name: name.into(),
        owner_uid: owner.into(),
        places_used: 12,
        max_agents: 50,
        revoked_at: None,
    }
}

#[test]
fn a_new_project_has_a_name_field_and_focuses_it() {
    let state = creating();
    open_new(state, "ember-new-project");
    let shown = dialog(state);
    assert!(shown.contains("<dialog"), "{shown}");
    assert!(shown.contains("New project"), "{shown}");
    assert!(shown.contains("Project name"), "{shown}");
    assert!(
        shown.contains("Up to 64 characters. You can change it later."),
        "{shown}"
    );
    assert!(
        shown.contains("Create project") && shown.contains("Cancel"),
        "{shown}"
    );
    assert!(!shown.contains("Machines"), "{shown}");
    assert_eq!(read(&state.dialog).unwrap().opener, "ember-new-project");
}

#[test]
fn only_the_persons_usable_machines_are_offered() {
    let state = creating();
    open_new(state, "ember-new-project");
    let ticket = super::project_dialogs::Ticket {
        session: read(&state.session),
        serial: read(&state.dialog).unwrap().serial,
    };
    let mut revoked = machine("m-gone", "Old Laptop", "user-a");
    revoked.revoked_at = Some("2026-12-01T00:00:00Z".into());
    apply_machines(
        state,
        ticket,
        Ok(vec![
            machine("m-mini", "Build Mini", "user-a"),
            machine("m-other", "Other Mini", "user-b"),
            revoked,
        ]),
    );
    let shown = dialog(state);
    assert!(
        shown.contains("Machines that can register agents here"),
        "{shown}"
    );
    assert!(shown.contains("Build Mini"), "{shown}");
    assert!(shown.contains("12 of 50 agents in use"), "{shown}");
    assert!(
        !shown.contains("Other Mini") && !shown.contains("Old Laptop"),
        "{shown}"
    );

    set_name(state, "Mobile");
    pick_machine(state, "m-mini", true);
    assert_eq!(body(&submit(state))["machine_ids"], json!(["m-mini"]));
}

#[test]
fn without_a_machine_nothing_speaks_of_machines() {
    for answer in [
        Ok(vec![]),
        Ok(vec![machine("m-other", "Other Mini", "user-b")]),
        Err(lost()),
    ] {
        let state = creating();
        open_new(state, "ember-new-project");
        let ticket = super::project_dialogs::Ticket {
            session: read(&state.session),
            serial: read(&state.dialog).unwrap().serial,
        };
        apply_machines(state, ticket, answer);
        let shown = dialog(state);
        assert!(!shown.to_lowercase().contains("machine"), "{shown}");
        assert!(banner(state).is_empty());
    }
}

#[test]
fn machines_of_a_dialog_that_was_closed_are_not_shown_in_the_next_one() {
    let state = creating();
    open_new(state, "ember-new-project");
    let first = super::project_dialogs::Ticket {
        session: read(&state.session),
        serial: read(&state.dialog).unwrap().serial,
    };
    close_dialog(state);
    open_new(state, "ember-new-project");
    apply_machines(state, first, Ok(vec![machine("m", "Build Mini", "user-a")]));
    assert!(!dialog(state).contains("Build Mini"));
}

#[test]
fn the_name_is_checked_before_sending() {
    let state = creating();
    open_new(state, "ember-new-project");
    for name in ["", "   ", "\u{200B}"] {
        set_name(state, name);
        assert!(begin_submit(state).is_none(), "{name:?}");
        assert!(
            dialog(state).contains("Project name is required."),
            "{name:?}"
        );
    }
    set_name(state, &"a".repeat(65));
    assert!(begin_submit(state).is_none());
    assert!(dialog(state).contains("A name can have up to 64 characters."));
}

#[test]
fn a_name_that_exists_warns_and_can_still_be_used() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, " atlas website ");
    let id = read(&state.dialog).unwrap().new_id;
    let shown = dialog(state);
    let warning = format!(
        "There is already a project with this name. The new one will show as atlas-website-{}.",
        &id[..4]
    );
    assert!(shown.contains(&warning), "{shown}");
    assert!(begin_submit(state).is_some());
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    assert!(!dialog(state).contains("There is already a project"));
}

#[test]
fn a_repeat_has_the_same_id_and_a_new_dialog_another() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    let first = submit(state);
    assert_eq!(
        (first.method, first.path.as_str()),
        ("POST", "/api/v1/projects")
    );
    let id = body(&first)["id"].as_str().expect("an id").to_owned();
    assert!(ember_domain::is_new_project_id(&id), "{id}");
    assert_eq!(body(&first)["name"], "Mobile");
    assert!(begin_submit(state).is_none(), "a second click");
    let shown = dialog(state);
    assert!(shown.contains("Creating\u{2026}"), "{shown}");
    assert!(shown.contains("aria-disabled=\"true\""), "{shown}");

    apply_created(state, first.ticket, Err(lost()));
    assert!(dialog(state).contains("connection lost"));
    assert_eq!(body(&submit(state))["id"], id.as_str());

    close_dialog(state);
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    assert_ne!(body(&submit(state))["id"], id.as_str());
}

#[test]
fn a_created_project_is_in_the_list_and_the_dialog_closes() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    let request = submit(state);
    let id = body(&request)["id"].as_str().unwrap().to_owned();
    let new = project(&id, "Mobile", "mobile", ProjectStatus::Active);
    apply_created(state, request.ticket, Ok(new));
    assert!(kind(state).is_none());
    assert!(read(&state.projects).iter().any(|p| p.id == id));
    assert!(
        notice(state).contains("Mobile was created."),
        "{}",
        notice(state)
    );
    focused_back("ember-new-project");
}

#[test]
fn the_limit_is_said_in_the_dialog() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    let request = submit(state);
    apply_created(
        state,
        request.ticket,
        Err(error(409, "PROJECT_LIMIT", "no")),
    );
    assert!(
        dialog(state).contains("There are 100 active projects. Archive one to create another.")
    );
}

#[test]
fn a_late_answer_does_not_close_the_next_dialog() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    let first = submit(state);
    close_dialog(state);
    open_rename(state, ATLAS, "project-rename-p-atlas");
    let new = project("p-mobile", "Mobile", "mobile", ProjectStatus::Active);
    apply_created(state, first.ticket, Ok(new));
    assert_eq!(kind(state), Some(DialogKind::Rename(ATLAS.into())));
    assert!(read(&state.projects).iter().any(|p| p.id == "p-mobile"));

    apply_created(state, first.ticket, Err(lost()));
    assert!(!dialog(state).contains("connection lost"));
}

// --- Rename ---

#[test]
fn rename_keeps_the_short_name_and_sends_the_new_one() {
    let state = creating();
    open_rename(state, ATLAS, "project-rename-p-atlas");
    assert_eq!(read(&state.dialog_name), "Atlas website");
    let shown = dialog(state);
    assert!(shown.contains("Rename Atlas website"), "{shown}");
    assert!(
        shown.contains("Links, agents and the short name atlas-website stay the same."),
        "{shown}"
    );
    set_name(state, "Atlas 2027");
    let request = submit(state);
    assert_eq!(
        (request.method, request.path.as_str()),
        ("PATCH", "/api/v1/projects/p-atlas")
    );
    assert_eq!(body(&request), json!({"name": "Atlas 2027"}));
    let mut renamed = atlas();
    renamed.name = "Atlas 2027".into();
    apply_renamed(state, request.ticket, Ok(renamed));
    assert!(kind(state).is_none());
    assert!(read(&state.projects).iter().any(|p| p.name == "Atlas 2027"));
    focused_back("project-rename-p-atlas");
}

#[test]
fn a_failed_rename_stays_open() {
    let state = creating();
    open_rename(state, ATLAS, "project-rename-p-atlas");
    set_name(state, "Atlas 2027");
    let request = submit(state);
    apply_renamed(state, request.ticket, Err(lost()));
    assert!(dialog(state).contains("connection lost"));
    assert!(begin_submit(state).is_some());
}

// --- Archive ---

/// Billing with three open tasks and two agents.
fn busy() -> WorkspaceState {
    let state = creating();
    load_tasks(
        state,
        vec![
            task("k1", BILLING, TaskStatus::Queued),
            task("k2", BILLING, TaskStatus::Running),
            task("k3", BILLING, TaskStatus::WaitingApproval),
            task("k4", BILLING, TaskStatus::Completed),
            task("k5", ATLAS, TaskStatus::Queued),
        ],
    );
    load_agents(
        state,
        vec![
            agent("one", BILLING),
            agent("two", BILLING),
            agent("a", ATLAS),
        ],
    );
    load_memories(state, vec![memory("n", BILLING)]);
    state
}

fn archiving() -> (WorkspaceState, Request) {
    let state = busy();
    open_archive(state, BILLING, "project-archive-p-billing");
    let request = submit(state);
    (state, request)
}

#[test]
fn the_confirmation_counts_what_stops() {
    let state = busy();
    open_archive(state, BILLING, "project-archive-p-billing");
    let shown = dialog(state);
    for text in [
        "Archive Billing service?",
        "3 open tasks will be cancelled.",
        "Running work stops. Results that were not sent yet are not saved.",
        "2 agents stop getting work.",
        "cancelled tasks stay cancelled.",
        "Cancel",
        "Archive project",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
}

#[test]
fn general_has_no_archive_dialog() {
    let state = creating();
    open_archive(state, "default", "x");
    assert!(kind(state).is_none());
}

#[test]
fn before_the_first_answer_there_are_no_numbers_and_no_way_out() {
    let (state, request) = archiving();
    assert_eq!(
        (request.method, request.path.as_str(), request.body.clone()),
        ("POST", "/api/v1/projects/p-billing/archive", None)
    );
    let shown = dialog(state);
    assert!(
        shown.contains("Archiving Billing service\u{2026}"),
        "{shown}"
    );
    assert!(!shown.contains(" tasks cancelled"), "{shown}");
    let serial = request.ticket.serial;
    assert!(dialog_closed(state, serial), "opened again");
    assert!(kind(state).is_some());
    assert!(begin_submit(state).is_none(), "sent once");
}

#[test]
fn it_repeats_with_the_number_and_shows_the_progress() {
    let (state, request) = archiving();
    let next = apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 50, 70),
    );
    let next = sent(next);
    assert_eq!(next.body, Some(json!({"archive_seq": 1})));
    assert_eq!(next.path, request.path);
    let shown = dialog(state);
    assert!(shown.contains("50 of 120 tasks cancelled"), "{shown}");
    assert!(
        shown.contains("The project is archived already."),
        "{shown}"
    );
    // A task ended by itself: the total becomes smaller.
    let next = sent(apply_archived(
        state,
        next.ticket,
        reply(archived(billing(), true), 50, 10),
    ));
    assert!(dialog(state).contains("100 of 110 tasks cancelled"));
    let done = apply_archived(state, next.ticket, reply(archived(billing(), false), 10, 0));
    assert_eq!(done, Next::Nothing);
    assert!(kind(state).is_none());
    assert!(
        notice(state).contains("Billing service is archived. 110 tasks were cancelled."),
        "{}",
        notice(state)
    );
    assert_eq!(status_of(state, BILLING), (ProjectStatus::Archived, false));
    focused_back("project-archive-p-billing");
}

#[test]
fn without_progress_it_stops_and_can_be_continued() {
    let (state, request) = archiving();
    let next = apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 0, 70),
    );
    assert_eq!(next, Next::Nothing);
    let shown = dialog(state);
    for text in [
        "Billing service is archived",
        "Could not cancel all tasks. 70 tasks are still open.",
        "No agent can start work in this project.",
        "Continue archiving",
        "Close",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
    assert!(!shown.contains("Nothing was changed"), "{shown}");
    let again = submit(state);
    assert_eq!(again.body, Some(json!({"archive_seq": 1})));
}

#[test]
fn a_lost_answer_is_looked_up_before_anything_is_said() {
    for err in [
        lost(),
        error(500, "INTERNAL", "boom"),
        error(403, "FORBIDDEN", "no"),
    ] {
        let (state, request) = archiving();
        let next = apply_archived(state, request.ticket, Err(err));
        assert_eq!(next, Next::Reread(request.ticket, BILLING.into()));
        assert!(!dialog(state).contains("Nothing was changed"));
    }
}

#[test]
fn nothing_was_changed_only_when_the_project_is_still_active() {
    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    apply_reread(state, request.ticket, Ok((billing(), 3)));
    let shown = dialog(state);
    assert!(
        shown.contains("Could not archive the project. Nothing was changed. Try again."),
        "{shown}"
    );
    assert!(shown.contains("Archive project"), "{shown}");
    assert_eq!(submit(state).body, None);
}

#[test]
fn an_archived_project_after_a_lost_answer_is_continued() {
    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    apply_reread(state, request.ticket, Ok((archived(billing(), true), 2)));
    let shown = dialog(state);
    assert!(shown.contains("2 tasks are still open."), "{shown}");
    assert!(!shown.contains("Nothing was changed"), "{shown}");
    assert_eq!(submit(state).body, Some(json!({"archive_seq": 1})));

    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    apply_reread(state, request.ticket, Ok((archived(billing(), false), 0)));
    assert!(kind(state).is_none());
    assert!(notice(state).contains("Billing service is archived."));
}

#[test]
fn when_the_project_cannot_be_read_it_is_read_again_and_not_guessed() {
    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    apply_reread(state, request.ticket, Err(lost()));
    assert_eq!(read(&state.dialog_phase), Phase::Unknown);
    let shown = dialog(state);
    assert!(
        shown.contains("Could not check whether the project was archived."),
        "{shown}"
    );
    assert!(!shown.contains("Nothing was changed"), "{shown}");
    assert!(shown.contains("Try again"), "{shown}");
    let again = submit(state);
    assert_eq!(
        (again.method, again.path.as_str()),
        ("GET", "/api/v1/projects/p-billing")
    );
}

#[test]
fn an_archive_that_is_over_stops_and_says_who_changed_it() {
    let (state, request) = archiving();
    let next = sent(apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 50, 20),
    ));
    let done = apply_archived(
        state,
        next.ticket,
        Err(error(409, "CONFLICT", "this archive is over")),
    );
    assert_eq!(done, Next::Nothing);
    assert!(kind(state).is_none());
    assert_eq!(
        banner(state),
        "Archiving stopped. Somebody else changed Billing service in the meantime."
    );
}

#[test]
fn closing_after_the_first_answer_stops_the_repeating() {
    let (state, request) = archiving();
    let next = sent(apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 50, 70),
    ));
    assert!(!dialog_closed(state, next.ticket.serial));
    assert!(kind(state).is_none());
    focused_back("project-archive-p-billing");
    // The request on its way still answers.
    let done = apply_archived(state, next.ticket, reply(archived(billing(), true), 50, 20));
    assert_eq!(done, Next::Nothing);
    assert!(kind(state).is_none());
    assert!(banner(state).is_empty());
}

#[test]
fn an_old_answer_does_not_touch_the_next_dialog() {
    let (state, request) = archiving();
    let next = sent(apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 50, 70),
    ));
    close_dialog(state);
    open_archive(state, ATLAS, "project-archive-p-atlas");
    for old_reply in [
        reply(archived(billing(), false), 70, 0),
        Err(lost()),
        Err(error(409, "CONFLICT", "over")),
    ] {
        assert_eq!(apply_archived(state, next.ticket, old_reply), Next::Nothing);
    }
    apply_reread(state, next.ticket, Ok((billing(), 3)));
    assert_eq!(kind(state), Some(DialogKind::Archive(ATLAS.into())));
    assert_eq!(read(&state.dialog_phase), Phase::Ready);
    assert!(banner(state).is_empty());
}

#[test]
fn continue_archiving_sends_the_number_at_once() {
    let state = busy();
    load(
        state,
        vec![general(), atlas(), archived(billing(), true)],
        true,
    );
    let request =
        continue_archive(state, BILLING, "project-continue-p-billing").expect("a request");
    assert_eq!(request.body, Some(json!({"archive_seq": 1})));
    assert!(dialog(state).contains("Archiving Billing service\u{2026}"));
    let done = apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), false), 2, 0),
    );
    assert_eq!(done, Next::Nothing);
    assert!(notice(state).contains("2 tasks were cancelled."));
}

#[test]
fn a_switch_to_another_project_or_screen_closes_the_dialog() {
    let state = creating();
    open_rename(state, ATLAS, "project-rename-p-atlas");
    assert!(kind(state).is_some());
    choose(state, Some(BILLING.into()));
    assert!(kind(state).is_none());
    open_rename(state, ATLAS, "project-rename-p-atlas");
    assert!(kind(state).is_some());
    state.show_tab(Tab::Tasks);
    assert!(kind(state).is_none());
}

#[test]
fn cancel_and_escape_give_the_focus_back() {
    for closed_by_element in [false, true] {
        let state = creating();
        open_archive(state, ATLAS, "project-archive-p-atlas");
        if closed_by_element {
            assert!(!dialog_closed(state, read(&state.dialog).unwrap().serial));
        } else {
            close_dialog(state);
        }
        assert!(kind(state).is_none());
        focused_back("project-archive-p-atlas");
    }
}

#[test]
fn an_archived_thread_and_task_offer_to_unarchive() {
    let state = creating();
    load(state, vec![atlas(), billing(), general(), old()], true);
    state.selected_thread_id.1.set(Some("t-old".into()));
    open_link(state, Link::Thread("t-old".into()));
    let session = read(&state.session);
    apply_linked_thread(state, session, Ok(thread("t-old", "p-old", false)));
    let shown = html(move || render_threads_tab(state));
    assert!(shown.contains("id=\"ember-archive-unarchive\""), "{shown}");

    let state = creating();
    load(state, vec![atlas(), billing(), general(), old()], true);
    state.active_tab.1.set(Tab::Tasks);
    open_link(state, Link::Task("k-old".into()));
    let session = read(&state.session);
    apply_linked_task(
        state,
        session,
        Ok(task("k-old", "p-old", TaskStatus::Completed)),
    );
    let shown = html(move || render_tasks_tab(state));
    assert!(shown.contains("id=\"ember-archive-unarchive\""), "{shown}");
}

#[test]
fn an_unfinished_archive_says_how_many_tasks_are_left() {
    let state = creating();
    load(
        state,
        vec![general(), atlas(), archived(billing(), true)],
        true,
    );
    assert!(manage(state).contains("Not all tasks are cancelled yet."));
    apply_open_left(state, read(&state.session), BILLING, Ok(1));
    let shown = manage(state);
    assert!(
        shown.contains("1 task is not cancelled yet. Finish archiving before you unarchive."),
        "{shown}"
    );
}

#[test]
fn a_repeat_that_the_server_sees_as_another_request_says_so() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Mobile");
    let request = submit(state);
    apply_created(state, request.ticket, Err(error(409, "CONFLICT", "other")));
    assert!(dialog(state).contains(
        "This project was created already. Close this dialog and check Manage projects."
    ));
}

#[test]
fn the_count_of_cancelled_tasks_survives_an_unreadable_project() {
    let (state, request) = archiving();
    let next = sent(apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 50, 20),
    ));
    apply_archived(state, next.ticket, Err(lost()));
    apply_reread(state, next.ticket, Err(lost()));
    submit(state);
    apply_reread(state, next.ticket, Ok((archived(billing(), false), 0)));
    assert!(
        notice(state).contains("50 tasks were cancelled."),
        "{}",
        notice(state)
    );
}

#[test]
fn an_unfinished_archive_without_open_tasks_does_not_count_zero() {
    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    apply_reread(state, request.ticket, Ok((archived(billing(), true), 0)));
    let shown = dialog(state);
    assert!(
        shown.contains("All tasks are cancelled, but archiving is not finished."),
        "{shown}"
    );
    assert!(!shown.contains("0 tasks"), "{shown}");
    assert!(!shown.contains("Continue to cancel"), "{shown}");
    assert!(shown.contains("Continue archiving"), "{shown}");
}

#[test]
fn an_archive_that_was_undone_meanwhile_is_not_called_unchanged() {
    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    let mut undone = billing();
    undone.archive_seq = 1;
    apply_reread(state, request.ticket, Ok((undone, 0)));
    assert!(kind(state).is_none());
    assert_eq!(
        banner(state),
        "Archiving stopped. Somebody else changed Billing service in the meantime."
    );
}

#[test]
fn a_project_read_for_a_closed_dialog_still_updates_the_list() {
    let (state, request) = archiving();
    apply_archived(state, request.ticket, Err(lost()));
    apply_reread(state, request.ticket, Err(lost()));
    close_dialog(state);
    apply_reread(state, request.ticket, Ok((archived(billing(), true), 2)));
    assert_eq!(status_of(state, BILLING), (ProjectStatus::Archived, true));
    assert!(kind(state).is_none());
}

#[test]
fn a_name_that_was_cleared_stays_cleared() {
    let state = creating();
    open_rename(state, ATLAS, "project-rename-p-atlas");
    set_name(state, "");
    assert!(begin_submit(state).is_none());
    let shown = dialog(state);
    assert!(shown.contains("value=\"\""), "{shown}");
    assert!(shown.contains("Project name is required."), "{shown}");
}

#[test]
fn the_name_field_takes_the_focus_of_the_dialog() {
    let state = creating();
    open_new(state, "ember-new-project");
    let shown = dialog(state);
    let input = &shown[shown.find("<input").expect("a field")..];
    assert!(
        input[..input.find('>').unwrap()].contains("autofocus"),
        "{shown}"
    );
}

#[test]
fn the_phone_menu_has_projects_between_push_and_sign_out() {
    let state = creating();
    let phone = header(state).1;
    let push = phone.find("Enable Push").expect("push");
    let projects = phone.find(">Projects<").expect("projects");
    let out = phone.find("Sign Out").expect("sign out");
    assert!(push < projects && projects < out, "{phone}");
}

#[test]
fn only_a_new_project_takes_the_whole_screen_of_a_phone() {
    let state = creating();
    open_new(state, "ember-new-project");
    assert!(dialog(state).contains("data-kind=\"new\""));
    open_rename(state, ATLAS, "project-rename-p-atlas");
    assert!(dialog(state).contains("data-kind=\"rename\""));
}

// --- review of the first version ---

#[test]
fn the_progress_bar_of_an_archive_has_a_name() {
    let (state, request) = archiving();
    apply_archived(
        state,
        request.ticket,
        reply(archived(billing(), true), 50, 70),
    );
    let shown = dialog(state);
    assert!(shown.contains("<progress"), "{shown}");
    assert!(shown.contains("aria-label=\"Tasks cancelled\""), "{shown}");
}

fn unarchive_while_focus_is_on(id: Option<&str>) -> bool {
    let state = creating();
    load(state, vec![general(), atlas(), old()], true);
    let session = begin_unarchive(state, "p-old").expect("sent");
    if let Some(id) = id {
        crate::bridge::focus(id);
    }
    // Forget what was asked before, so a repeat of the same request counts.
    crate::bridge::focus_or("none", "none");
    let before = test_dom::focus_asked();
    let mut back = old();
    back.status = ProjectStatus::Active;
    apply_unarchived(state, "p-old", session, Ok(back));
    test_dom::focus_asked() != before
}

#[test]
fn unarchive_does_not_take_the_focus_from_another_field() {
    assert!(!unarchive_while_focus_is_on(Some("ember-thread-title")));
}

#[test]
fn unarchive_moves_the_focus_from_the_button_that_goes_away() {
    for on in [
        None,
        Some("project-unarchive-p-old"),
        Some("ember-archive-unarchive"),
    ] {
        assert!(unarchive_while_focus_is_on(on), "{on:?}");
    }
}

#[test]
fn a_new_project_that_arrived_early_is_not_called_a_second_one() {
    let state = creating();
    open_new(state, "ember-new-project");
    set_name(state, "Nova");
    let mut own = atlas();
    own.id = read(&state.dialog).expect("open").new_id;
    own.name = "Nova".into();
    own.slug = "nova".into();
    load(state, vec![atlas(), billing(), general(), own], true);
    let shown = dialog(state);
    assert!(!shown.contains("already a project"), "{shown}");
}

#[test]
fn the_buttons_of_a_row_name_their_project() {
    let state = creating();
    load(
        state,
        vec![general(), atlas(), old(), archived(billing(), true)],
        true,
    );
    let shown = manage(state);
    for name in [
        "Rename Atlas website",
        "Archive Atlas website",
        "Unarchive Old campaign",
        "Continue archiving Billing service",
    ] {
        assert!(
            shown.contains(&format!("aria-label=\"{name}\"")),
            "{name}: {shown}"
        );
    }
}
