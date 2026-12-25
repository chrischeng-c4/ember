//! `hub projects backfill` and the storage of projects. See
//! `docs/design/projects.md`, section 8.2. The Firestore variants need the
//! emulator: `cargo test -p ember-infra -- --ignored`.

#[path = "../src/test_wait.rs"]
mod test_wait;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, AgentStatus, DEFAULT_PROJECT_ID, DomainError,
    MemoryActor, MemoryEntry, MemoryQuery, MemoryScope, Message, MessageRole, NewProject, Project,
    ProjectCounter, Task, TaskStatus, Thread, ThreadStatus,
};
use ember_infra::backfill::{Mode, Options, Report, backfill};
use ember_infra::{
    ContentKind, FileBackfill, FileList, FileState, FirestoreRepository, InMemoryRepository,
    ProjectStore, Repository,
};
use serde_json::{Value, json};
use test_wait::within;
use uuid::Uuid;

const DATABASES: [&str; 2] = ["(default)", "named-db"];
/// Stands for content, which must not show in any output.
const SECRET: &str = "secret-content@example.com";

// -----------------------------------------------------------------------------
// The files of a test
// -----------------------------------------------------------------------------

#[derive(Default)]
struct Files {
    states: Mutex<BTreeMap<String, FileState>>,
    writes: AtomicUsize,
}

impl Files {
    fn with(states: &[(&str, FileState)]) -> Self {
        let files = Self::default();
        for (id, state) in states {
            files.set(id, state.clone());
        }
        files
    }

    fn set(&self, id: &str, state: FileState) {
        self.states.lock().unwrap().insert(id.to_owned(), state);
    }
}

fn broken() -> FileState {
    FileState::Unchangeable("not a JSON object".into())
}

#[async_trait]
impl FileBackfill for Files {
    fn kind(&self) -> &'static str {
        "gcs"
    }

    async fn list_files(&self) -> Result<FileList, DomainError> {
        Ok(FileList {
            ids: self.states.lock().unwrap().keys().cloned().collect(),
            content_only: 1,
        })
    }

    async fn fill_project(&self, id: &str, write: bool) -> Result<FileState, DomainError> {
        let mut states = self.states.lock().unwrap();
        let state = states.get(id).cloned().unwrap_or(FileState::Deleted);
        if state == FileState::Missing && write {
            self.writes.fetch_add(1, Ordering::SeqCst);
            states.insert(id.to_owned(), FileState::Present);
            return Ok(FileState::Filled);
        }
        Ok(state)
    }
}

// -----------------------------------------------------------------------------
// The database of a test
// -----------------------------------------------------------------------------

/// A repository, and how to store a document without a project in it.
#[derive(Clone)]
enum Hub {
    Memory(InMemoryRepository),
    Firestore(FirestoreRepository),
}

fn at() -> DateTime<Utc> {
    "2026-01-02T03:04:05Z".parse().expect("time")
}

fn thread(id: &str, project_id: &str) -> Thread {
    Thread {
        id: id.into(),
        project_id: project_id.into(),
        title: SECRET.into(),
        participants: vec!["uid".into()],
        active_agent_id: None,
        status: ThreadStatus::Open,
        last_message_at: None,
        last_message_preview: None,
        unread_by: BTreeMap::new(),
        created_by: "uid".into(),
        created_at: at(),
        updated_at: at(),
    }
}

fn task(id: &str, project_id: &str) -> Task {
    Task {
        id: id.into(),
        project_id: project_id.into(),
        thread_id: "thread".into(),
        title: SECRET.into(),
        description: SECRET.into(),
        assigned_agent_id: None,
        idempotency_key: None,
        status: TaskStatus::Queued,
        step_count: 0,
        max_steps: 5,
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
        created_by: "uid".into(),
        created_at: at(),
        updated_at: at(),
    }
}

fn agent(id: &str, slug: &str, project_id: &str) -> (AgentProfile, AgentSecret) {
    let profile = AgentProfile {
        id: id.into(),
        project_id: project_id.into(),
        name: SECRET.into(),
        slug: slug.into(),
        description: SECRET.into(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        key_prefix: "emb_0000".into(),
        last_polled_at: None,
        created_at: at(),
        updated_at: at(),
        revoked_at: None,
        mentions_read_at: None,
        machine_id: None,
        created_by: None,
        key_version: None,
        registration: Default::default(),
    };
    let secret = AgentSecret {
        agent_id: id.into(),
        key_hash: format!("hash-{id}"),
        key_prefix: "emb_0000".into(),
        created_at: at(),
        revoked_at: None,
    };
    (profile, secret)
}

fn memory(id: &str, project_id: &str) -> MemoryEntry {
    MemoryEntry {
        id: id.into(),
        project_id: project_id.into(),
        scope: MemoryScope::Shared,
        title: SECRET.into(),
        summary: SECRET.into(),
        tags: Vec::new(),
        source_thread_id: None,
        embedding: None,
        created_by: "uid".into(),
        created_at: at(),
        updated_at: at(),
    }
}

impl Hub {
    async fn firestore(database: &str) -> Self {
        let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
        let project_id = format!("demo-bf-{}", &Uuid::new_v4().simple().to_string()[..12]);
        Self::Firestore(
            FirestoreRepository::connect(project_id, database, Some(&host))
                .await
                .expect("connect"),
        )
    }

    fn repo(&self) -> &dyn Repository {
        match self {
            Self::Memory(repo) => repo,
            Self::Firestore(repo) => repo,
        }
    }

    fn store(&self) -> &dyn ProjectStore {
        match self {
            Self::Memory(repo) => repo,
            Self::Firestore(repo) => repo,
        }
    }

    /// The project that a new document of a test gets: none. In memory that is
    /// an empty value; on Firestore the field is removed afterwards.
    fn none(&self) -> &'static str {
        match self {
            Self::Memory(_) => "",
            Self::Firestore(_) => DEFAULT_PROJECT_ID,
        }
    }

    async fn remove_field(&self, collection: &str, id: &str) {
        let Self::Firestore(repo) = self else {
            return;
        };
        repo.db()
            .fluent()
            .update()
            .fields(["project_id"])
            .in_col(collection)
            .document_id(id)
            .object(&json!({}))
            .execute::<Value>()
            .await
            .expect("remove the field");
    }

    async fn old_thread(&self, id: &str) {
        let doc = thread(id, self.none());
        self.repo().create_thread(doc).await.expect("thread");
        self.remove_field("threads", id).await;
    }

    async fn old_task(&self, id: &str) {
        let doc = task(id, self.none());
        self.repo().create_task(doc).await.expect("task");
        self.remove_field("tasks", id).await;
    }

    async fn old_agent(&self, id: &str, slug: &str) {
        let (profile, secret) = agent(id, slug, self.none());
        self.repo()
            .create_agent(profile, secret)
            .await
            .expect("agent");
        self.remove_field("agents", id).await;
    }

    async fn old_memory(&self, id: &str) {
        let doc = memory(id, self.none());
        self.repo()
            .put_memory(&MemoryActor::Human, doc)
            .await
            .expect("memory");
        self.remove_field("memories", id).await;
    }

    /// One document of each kind without a project.
    async fn seed(&self) {
        self.old_thread("thread").await;
        self.old_task("task").await;
        self.old_agent("agent", "bot").await;
        self.old_memory("memory").await;
    }

    async fn missing(&self) -> Vec<(ContentKind, Vec<String>)> {
        let mut all = Vec::new();
        for kind in ContentKind::ALL {
            let mut ids = self.store().ids_without_project(kind).await.expect("ids");
            ids.sort();
            all.push((kind, ids));
        }
        all
    }

    async fn marks(&self) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
        match self.store().get_project("default").await.expect("project") {
            Some(project) => (project.backfilled_at, project.backfill_failed_at),
            None => (None, None),
        }
    }
}

async fn run(hub: &Hub, files: &Files, mode: Mode) -> Report {
    backfill(hub.store(), files, &Options::new(mode), Utc::now())
        .await
        .expect("backfill")
}

async fn accept(hub: &Hub, files: &Files, ids: &[&str]) -> Report {
    let options = Options {
        mode: Mode::Run,
        accept: ids.iter().map(|id| (*id).to_owned()).collect(),
    };
    backfill(hub.store(), files, &options, Utc::now())
        .await
        .expect("backfill")
}

fn count(report: &Report, kind: ContentKind) -> usize {
    report.filled.get(&kind).copied().unwrap_or(0)
}

// -----------------------------------------------------------------------------
// Scenarios. Each gets an empty hub.
// -----------------------------------------------------------------------------

async fn dry_run_writes_nothing(hub: Hub) {
    hub.seed().await;
    let files = Files::with(&[("f", FileState::Missing)]);
    let before = hub.missing().await;

    let report = run(&hub, &files, Mode::DryRun).await;

    assert!(report.success(), "{:?}", report.failures);
    for kind in ContentKind::ALL {
        assert_eq!(report.missing[&kind].len(), 1, "{kind:?}");
    }
    assert_eq!(report.files_left.len(), 1);
    assert_eq!(hub.missing().await, before);
    assert_eq!(files.writes.load(Ordering::SeqCst), 0);
    let store = hub.store();
    assert_eq!(store.get_project("default").await.expect("read"), None);
    assert_eq!(store.project_counter().await.expect("counter"), None);
    assert!(store.accepted_files().await.expect("accepted").is_empty());
}

async fn a_run_fills_everything_once(hub: Hub) {
    hub.seed().await;
    let files = Files::with(&[("f", FileState::Missing), ("g", FileState::Present)]);

    let report = run(&hub, &files, Mode::Run).await;

    assert!(report.success(), "{:?}", report.failures);
    for kind in ContentKind::ALL {
        assert_eq!(count(&report, kind), 1, "{kind:?}");
        assert!(report.missing[&kind].is_empty(), "{kind:?}");
    }
    assert_eq!((report.files_filled, report.content_only), (1, 1));
    assert!(hub.missing().await.iter().all(|(_, ids)| ids.is_empty()));
    let general = hub
        .store()
        .get_project("default")
        .await
        .expect("read")
        .expect("General");
    assert_eq!(
        (general.name.as_str(), general.slug.as_str()),
        ("General", "general")
    );
    assert!(general.backfilled_at.is_some());
    assert_eq!(general.backfill_failed_at, None);
    assert_eq!(
        hub.store().project_counter().await.expect("counter"),
        Some(ProjectCounter {
            active: 1,
            total: 1
        })
    );
    let stored = hub.repo().get_thread("thread").await.expect("thread");
    assert_eq!(
        (stored.project_id.as_str(), stored.title.as_str()),
        ("default", SECRET)
    );

    let again = run(&hub, &files, Mode::Run).await;
    assert!(again.success());
    assert!(
        ContentKind::ALL
            .iter()
            .all(|&kind| count(&again, kind) == 0)
    );
    assert_eq!(again.files_filled, 0);
    assert_eq!(files.writes.load(Ordering::SeqCst), 1);

    let check = run(&hub, &files, Mode::Check).await;
    assert!(check.success(), "{:?}", check.failures);
}

async fn a_field_removed_later_is_found_again(hub: Hub) {
    let files = Files::default();
    assert!(run(&hub, &files, Mode::Run).await.success());
    let (first, _) = hub.marks().await;
    hub.old_thread("late").await;

    let check = run(&hub, &files, Mode::Check).await;
    assert!(!check.success());
    assert_eq!(check.missing[&ContentKind::Thread], ["late"]);
    assert_eq!(hub.marks().await, (first, None), "--check writes nothing");

    let report = run(&hub, &files, Mode::Run).await;
    assert_eq!(count(&report, ContentKind::Thread), 1);
    assert!(report.success());
}

async fn a_failed_run_keeps_the_earlier_mark(hub: Hub) {
    let files = Files::default();
    assert!(run(&hub, &files, Mode::Run).await.success());
    let (first, _) = hub.marks().await;
    assert!(first.is_some());

    files.set("bad", broken());
    let report = run(&hub, &files, Mode::Run).await;
    assert!(!report.success());
    let (done, failed) = hub.marks().await;
    assert_eq!(done, first);
    assert!(failed.is_some());

    files.set("bad", FileState::Present);
    assert!(run(&hub, &files, Mode::Run).await.success());
    let (done, failed) = hub.marks().await;
    assert!(done > first);
    assert_eq!(failed, None);
}

async fn check_fails_for_each_of_three_reasons(hub: Hub) {
    let files = Files::default();

    // No complete run yet, and nothing else.
    let check = run(&hub, &files, Mode::Check).await;
    assert_eq!(check.failures.len(), 1, "{:?}", check.failures);
    assert!(check.failures[0].contains("backfilled_at"));
    assert_eq!(
        hub.store().get_project("default").await.expect("read"),
        None
    );

    assert!(run(&hub, &files, Mode::Run).await.success());
    assert!(run(&hub, &files, Mode::Check).await.success());

    // Something is left.
    files.set("new", FileState::Missing);
    let check = run(&hub, &files, Mode::Check).await;
    assert_eq!(check.failures.len(), 1, "{:?}", check.failures);
    assert!(check.failures[0].contains("left"));
    assert_eq!(files.writes.load(Ordering::SeqCst), 0);

    // A later run failed.
    files.set("new", FileState::Present);
    hub.store()
        .record_backfill(false, Utc::now())
        .await
        .expect("mark");
    let marks = hub.marks().await;
    let check = run(&hub, &files, Mode::Check).await;
    assert_eq!(check.failures.len(), 1, "{:?}", check.failures);
    assert!(check.failures[0].contains("backfill_failed_at"));
    assert_eq!(hub.marks().await, marks);
}

async fn accepted_files_are_known_by_id(hub: Hub) {
    let files = Files::with(&[("a", broken())]);
    let report = run(&hub, &files, Mode::Run).await;
    assert!(!report.success());
    assert_eq!(report.files_left.keys().collect::<Vec<_>>(), ["a"]);
    assert_eq!(hub.marks().await.0, None);

    let report = accept(&hub, &files, &["a"]).await;
    assert!(report.success(), "{:?}", report.failures);
    assert_eq!(report.files_accepted, ["a"]);
    assert!(hub.marks().await.0.is_some());
    // The list is given only once.
    assert!(run(&hub, &files, Mode::Check).await.success());
    assert!(run(&hub, &files, Mode::Run).await.success());
    // What is stored are hashes.
    let stored = hub.store().accepted_files().await.expect("accepted");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored.first().expect("hash").len(), 64);

    // The accepted file is repaired and another one breaks.
    files.set("a", FileState::Missing);
    files.set("b", broken());
    let report = run(&hub, &files, Mode::Run).await;
    assert_eq!(report.files_filled, 1);
    assert!(!report.success());
    assert_eq!(report.files_left.keys().collect::<Vec<_>>(), ["b"]);
    assert!(hub.marks().await.1.is_some());
}

async fn at_most_1000_files_are_accepted(hub: Hub) {
    let hashes: BTreeSet<String> = (0..1000).map(|i| format!("{i:064}")).collect();
    hub.store().accept_files(&hashes).await.expect("1000");
    hub.store()
        .accept_files(&hashes)
        .await
        .expect("the same again");
    let one_more = BTreeSet::from(["f".repeat(64)]);
    let result = hub.store().accept_files(&one_more).await;
    assert!(
        matches!(result, Err(DomainError::InvalidInput(_))),
        "{result:?}"
    );
    assert_eq!(
        hub.store().accepted_files().await.expect("read").len(),
        1000
    );
}

async fn the_counter_is_created_once_and_never_written_again(hub: Hub) {
    let store = hub.store();
    store
        .ensure_default_project(Utc::now())
        .await
        .expect("General");
    store
        .create_project(new_project("Atlas"))
        .await
        .expect("project");

    let both = async {
        tokio::join!(
            store.ensure_project_counter(),
            store.ensure_project_counter()
        )
    };
    let (one, two) = within("two first counters", both).await;
    let created = [one.expect("first"), two.expect("second")];
    assert_eq!(created.iter().filter(|&&c| c).count(), 1, "{created:?}");
    let counter = ProjectCounter {
        active: 2,
        total: 2,
    };
    assert_eq!(store.project_counter().await.expect("read"), Some(counter));

    store
        .create_project(new_project("Beta"))
        .await
        .expect("project");
    assert!(!store.ensure_project_counter().await.expect("again"));
    assert_eq!(store.project_counter().await.expect("read"), Some(counter));
}

fn new_project(name: &str) -> NewProject {
    NewProject {
        id: Uuid::new_v4().to_string(),
        name: name.into(),
        created_by: "uid".into(),
        created_at: at(),
    }
}

async fn projects_are_stored_with_their_slug(hub: Hub) {
    let store = hub.store();
    let first = store
        .create_project(new_project("  Atlas website "))
        .await
        .expect("first");
    assert_eq!(
        (first.name.as_str(), first.slug.as_str()),
        ("Atlas website", "atlas-website")
    );
    assert_eq!(
        store.get_project(&first.id).await.expect("read"),
        Some(first.clone())
    );

    let second_input = new_project("Atlas website");
    let expected = format!("atlas-website-{}", &second_input.id[..4]);
    let second = store.create_project(second_input).await.expect("second");
    assert_eq!(second.slug, expected);

    // The default project's slug is taken before its document exists.
    let general = store
        .create_project(new_project("General"))
        .await
        .expect("general");
    assert!(general.slug.starts_with("general-"), "{}", general.slug);
    assert!(
        store
            .ensure_default_project(Utc::now())
            .await
            .expect("create")
    );
    assert!(
        !store
            .ensure_default_project(Utc::now())
            .await
            .expect("again")
    );

    // Same name at once: two slugs.
    let both = async {
        tokio::join!(
            store.create_project(new_project("Twin")),
            store.create_project(new_project("Twin"))
        )
    };
    let (one, two) = within("two projects with one name", both).await;
    assert_ne!(one.expect("one").slug, two.expect("two").slug);

    let taken = store.create_project(NewProject {
        id: first.id.clone(),
        ..new_project("Other")
    });
    assert!(matches!(taken.await, Err(DomainError::Conflict(_))));
    let invalid = store.create_project(new_project("\u{200B}")).await;
    assert!(matches!(invalid, Err(DomainError::InvalidInput(_))));
    let default = store.create_project(NewProject {
        id: "default".into(),
        ..new_project("Mine")
    });
    assert!(default.await.is_err());
}

async fn agents_with_a_reserved_slug_are_counted(hub: Hub) {
    hub.old_agent("one", "here").await;
    hub.old_agent("two", "ember").await;
    hub.old_agent("three", "here-bot").await;
    hub.old_agent("four", "all").await;
    hub.repo()
        .revoke_agent("four", Utc::now())
        .await
        .expect("revoke");

    for mode in [Mode::DryRun, Mode::Run, Mode::Check] {
        let report = run(&hub, &Files::default(), mode).await;
        assert_eq!(report.reserved_agents, ["one", "two"], "{mode:?}");
        assert!(report.render(true).contains("reserved_agent one"));
        assert!(!report.render(false).contains("one\n"));
    }
}

async fn the_output_has_counts_and_ids_only(hub: Hub) {
    hub.seed().await;
    let files = Files::with(&[("lost", broken())]);
    for mode in [Mode::DryRun, Mode::Run, Mode::Check] {
        let report = run(&hub, &files, mode).await;
        let short = report.render(false);
        let long = report.render(true);
        for text in [&short, &long] {
            assert!(!text.contains(SECRET), "{text}");
            assert!(!text.contains("hash-agent"), "{text}");
        }
        assert!(!short.contains("lost"), "{short}");
        assert!(long.lines().any(|line| line == "file lost"), "{long}");
    }
}

/// Stops the run after the first batch of one kind.
struct Stops<'a> {
    inner: &'a dyn ProjectStore,
    batches: AtomicUsize,
}

#[async_trait]
impl ProjectStore for Stops<'_> {
    async fn create_project(&self, new: NewProject) -> Result<Project, DomainError> {
        self.inner.create_project(new).await
    }
    async fn get_project(&self, id: &str) -> Result<Option<Project>, DomainError> {
        self.inner.get_project(id).await
    }
    async fn ensure_default_project(&self, now: DateTime<Utc>) -> Result<bool, DomainError> {
        self.inner.ensure_default_project(now).await
    }
    async fn ensure_project_counter(&self) -> Result<bool, DomainError> {
        self.inner.ensure_project_counter().await
    }
    async fn project_counter(&self) -> Result<Option<ProjectCounter>, DomainError> {
        self.inner.project_counter().await
    }
    async fn record_backfill(&self, complete: bool, now: DateTime<Utc>) -> Result<(), DomainError> {
        self.inner.record_backfill(complete, now).await
    }
    async fn accepted_files(&self) -> Result<BTreeSet<String>, DomainError> {
        self.inner.accepted_files().await
    }
    async fn accept_files(&self, hashes: &BTreeSet<String>) -> Result<(), DomainError> {
        self.inner.accept_files(hashes).await
    }
    async fn ids_without_project(&self, kind: ContentKind) -> Result<Vec<String>, DomainError> {
        self.inner.ids_without_project(kind).await
    }
    async fn add_default_project(
        &self,
        kind: ContentKind,
        ids: &[String],
    ) -> Result<usize, DomainError> {
        if self.batches.fetch_add(1, Ordering::SeqCst) > 0 {
            return Err(DomainError::Internal("stopped".into()));
        }
        self.inner.add_default_project(kind, ids).await
    }
    async fn active_agents_with_slug(&self, slugs: &[&str]) -> Result<Vec<String>, DomainError> {
        self.inner.active_agents_with_slug(slugs).await
    }
}

async fn a_stopped_run_is_completed_by_the_next(hub: Hub) {
    let total = ember_infra::backfill::BATCH_SIZE + 1;
    for i in 0..total {
        hub.old_thread(&format!("t{i:04}")).await;
    }
    let stops = Stops {
        inner: hub.store(),
        batches: AtomicUsize::new(0),
    };
    let files = Files::default();
    let options = Options::new(Mode::Run);
    let result = backfill(&stops, &files, &options, Utc::now()).await;
    assert!(result.is_err());
    assert_eq!(hub.missing().await[0].1.len(), 1, "one batch was written");
    assert_eq!(hub.marks().await, (None, None));
    assert!(!run(&hub, &files, Mode::Check).await.success());

    let report = run(&hub, &files, Mode::Run).await;
    assert_eq!(count(&report, ContentKind::Thread), 1);
    assert!(report.success());
}

/// An empty value counts as none, and so does `null` where the store can hold it.
async fn an_empty_project_id_is_filled(hub: Hub) {
    let repo = hub.repo();
    repo.create_thread(thread("empty", ""))
        .await
        .expect("thread");
    repo.create_task(task("empty", "")).await.expect("task");
    let (profile, secret) = agent("empty", "bot", "");
    repo.create_agent(profile, secret).await.expect("agent");
    repo.put_memory(&MemoryActor::Human, memory("empty", ""))
        .await
        .expect("memory");
    let mut expected = vec!["empty".to_owned()];
    if let Hub::Firestore(firestore) = &hub {
        repo.create_thread(thread("null", "x"))
            .await
            .expect("thread");
        firestore
            .db()
            .fluent()
            .update()
            .fields(["project_id"])
            .in_col("threads")
            .document_id("null")
            .object(&json!({"project_id": null}))
            .execute::<Value>()
            .await
            .expect("set null");
        expected.push("null".to_owned());
    }
    assert_eq!(hub.missing().await[0].1, expected);

    let report = run(&hub, &Files::default(), Mode::Run).await;

    assert!(report.success(), "{:?}", report.failures);
    assert_eq!(count(&report, ContentKind::Thread), expected.len());
    for kind in [ContentKind::Task, ContentKind::Agent, ContentKind::Memory] {
        assert_eq!(count(&report, kind), 1, "{kind:?}");
    }
    for id in &expected {
        let stored = repo.get_thread(id).await.expect("thread");
        assert_eq!(stored.project_id, "default");
    }
}

/// A document that has a project by the time it is written keeps it: a memory
/// can be deleted and stored again under its id after the listing.
async fn a_project_given_after_the_listing_is_kept(hub: Hub) {
    let repo = hub.repo();
    repo.create_thread(thread("x", "p-atlas"))
        .await
        .expect("thread");
    repo.create_task(task("x", "p-atlas")).await.expect("task");
    let (profile, secret) = agent("x", "bot", "p-atlas");
    repo.create_agent(profile, secret).await.expect("agent");
    repo.put_memory(&MemoryActor::Human, memory("x", "p-atlas"))
        .await
        .expect("memory");

    for kind in ContentKind::ALL {
        let written = hub
            .store()
            .add_default_project(kind, &["x".to_owned()])
            .await
            .expect("fill");
        assert_eq!(written, 0, "{kind:?}");
    }
    assert_eq!(repo.get_thread("x").await.expect("t").project_id, "p-atlas");
    assert_eq!(repo.get_task("x").await.expect("t").project_id, "p-atlas");
    assert_eq!(repo.get_agent("x").await.expect("a").project_id, "p-atlas");
    let all = repo
        .query_memories(&MemoryActor::Human, &MemoryQuery::default())
        .await
        .expect("query");
    assert_eq!(all[0].project_id, "p-atlas");
}

async fn the_output_names_the_file_store(hub: Hub) {
    for mode in [Mode::DryRun, Mode::Run, Mode::Check] {
        let report = run(&hub, &Files::default(), mode).await;
        let text = report.render(false);
        assert!(text.lines().any(|line| line == "file store: gcs"), "{text}");
    }
}

async fn a_document_deleted_after_the_listing_is_left_out(hub: Hub) {
    hub.old_memory("kept").await;
    let ids = ["gone".to_owned(), "kept".to_owned()];
    let written = hub
        .store()
        .add_default_project(ContentKind::Memory, &ids)
        .await
        .expect("fill");
    assert_eq!(written, 1);
    let all = hub
        .repo()
        .query_memories(&MemoryActor::Human, &MemoryQuery::default())
        .await
        .expect("query");
    assert_eq!(all.len(), 1, "nothing is created");
}

macro_rules! scenarios {
    ($($name:ident),* $(,)?) => {
        mod memory {
            $(#[tokio::test]
            async fn $name() {
                super::$name(super::Hub::Memory(Default::default())).await;
            })*
        }
        mod firestore {
            $(#[tokio::test]
            #[ignore = "needs the Firestore emulator"]
            async fn $name() {
                for database in super::DATABASES {
                    super::$name(super::Hub::firestore(database).await).await;
                }
            })*
        }
    };
}

scenarios!(
    dry_run_writes_nothing,
    a_run_fills_everything_once,
    a_field_removed_later_is_found_again,
    a_failed_run_keeps_the_earlier_mark,
    check_fails_for_each_of_three_reasons,
    accepted_files_are_known_by_id,
    at_most_1000_files_are_accepted,
    the_counter_is_created_once_and_never_written_again,
    projects_are_stored_with_their_slug,
    agents_with_a_reserved_slug_are_counted,
    the_output_has_counts_and_ids_only,
    a_stopped_run_is_completed_by_the_next,
    a_document_deleted_after_the_listing_is_left_out,
    an_empty_project_id_is_filled,
    a_project_given_after_the_listing_is_kept,
    the_output_names_the_file_store,
);

// -----------------------------------------------------------------------------
// Firestore only
// -----------------------------------------------------------------------------

/// A second run at the same moment as a change of the counter.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_changed_counter_stays_on_firestore() {
    for database in DATABASES {
        let hub = Hub::firestore(database).await;
        assert!(run(&hub, &Files::default(), Mode::Run).await.success());
        let Hub::Firestore(repo) = &hub else {
            unreachable!()
        };
        let changed = ProjectCounter {
            active: 7,
            total: 9,
        };
        let files = Files::default();
        let both = async {
            tokio::join!(
                run(&hub, &files, Mode::Run),
                repo.db()
                    .fluent()
                    .update()
                    .in_col("project_counters")
                    .document_id("hub")
                    .object(&changed)
                    .execute::<ProjectCounter>()
            )
        };
        let (report, written) = within("the run and a change", both).await;
        written.expect("change");
        assert!(report.success());
        assert_eq!(
            hub.store().project_counter().await.expect("read"),
            Some(changed),
            "{database}"
        );
    }
}

/// The writes of P1 and the backfill at the same time.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn a_run_during_writes_loses_no_change_on_firestore() {
    for database in DATABASES {
        let hub = Hub::firestore(database).await;
        hub.seed().await;
        for i in 0..20 {
            hub.old_thread(&format!("thread-{i:02}")).await;
        }
        let repo = hub.repo();
        let writes = async {
            for i in 0..20 {
                let id = format!("thread-{i:02}");
                let message = Message {
                    id: format!("message-{i}"),
                    thread_id: id.clone(),
                    role: MessageRole::Human,
                    author_id: "uid".into(),
                    author_name: "Alice".into(),
                    mentions: Vec::new(),
                    content: format!("written {i}"),
                    content_offloaded: false,
                    attachments: Vec::new(),
                    task_id: None,
                    created_at: Utc::now(),
                };
                repo.append_message(message, &[format!("reader-{i}")])
                    .await
                    .expect("message");
            }
            let agent = AgentScope {
                id: "agent",
                project_id: "default",
            };
            repo.claim_task("task", agent, 60, Utc::now())
                .await
                .expect("claim");
            repo.mark_mentions_read("agent", Utc::now())
                .await
                .expect("cursor");
        };
        let files = Files::default();
        let both = async { tokio::join!(run(&hub, &files, Mode::Run), writes) };
        let (report, ()) = within("the run and the writes", both).await;
        assert!(report.success(), "{:?}", report.failures);

        for i in 0..20 {
            let thread = repo
                .get_thread(&format!("thread-{i:02}"))
                .await
                .expect("thread");
            assert_eq!(thread.last_message_preview, Some(format!("written {i}")));
            assert_eq!(thread.unread_by.get(&format!("reader-{i}")), Some(&true));
        }
        let task = repo.get_task("task").await.expect("task");
        assert_eq!(task.status, TaskStatus::Running);
        let agent = repo.get_agent("agent").await.expect("agent");
        assert!(agent.mentions_read_at.is_some());
        assert!(hub.missing().await.iter().all(|(_, ids)| ids.is_empty()));
    }
}
