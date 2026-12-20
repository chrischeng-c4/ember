//! `hub tasks backfill-runs`: every row of the table in section 16.1 of the
//! connector protocol. Needs the emulator:
//! `cargo test -p ember-infra --test backfill_runs -- --ignored`.

#[path = "support/invariant.rs"]
mod invariant;

use chrono::{DateTime, Duration, SubsecRound, Utc};
use ember_domain::{AgentProfile, AgentScope, AgentSecret, AskApprovalRequest, Task, Thread};
use ember_infra::run_backfill::{Report, backfill_runs};
use ember_infra::{FirestoreRepository, Repository};
use invariant::assert_run_agrees;
use serde_json::{Value, json};
use uuid::Uuid;

const DATABASES: [&str; 2] = ["(default)", "named-db"];

async fn hub(database: &str) -> FirestoreRepository {
    let host = std::env::var("FIRESTORE_EMULATOR_HOST").expect("FIRESTORE_EMULATOR_HOST");
    let project_id = format!("demo-bfr-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let repo = FirestoreRepository::connect(project_id, database, Some(&host))
        .await
        .expect("connect");
    let agent: AgentProfile = serde_json::from_value(json!({
        "id": "a", "name": "a", "slug": "a", "status": "active", "key_prefix": "emb_",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("agent");
    let secret = AgentSecret {
        agent_id: "a".into(),
        key_hash: "hash".into(),
        key_prefix: "emb_".into(),
        created_at: Utc::now(),
        revoked_at: None,
    };
    repo.create_agent(agent, secret).await.expect("agent");
    let thread: Thread = serde_json::from_value(json!({
        "id": "th", "title": "t", "status": "open", "created_by": "uid",
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .expect("thread");
    repo.create_thread(thread).await.expect("thread");
    repo
}

fn scope() -> AgentScope<'static> {
    AgentScope {
        id: "a",
        project_id: "default",
    }
}

/// The text of a task as an older version stores it: no record.
fn old_task(id: &str, status: &str, lease: Option<DateTime<Utc>>) -> Value {
    json!({
        "id": id, "thread_id": "th", "title": "secret-content", "status": status,
        "max_steps": 5, "created_by": "uid", "created_at": "2026-01-02T03:04:05.123456Z",
        "updated_at": "2026-01-02T03:04:05Z", "lease_expires_at": lease,
        "claimed_by_agent_id": lease.map(|_| "a"),
    })
}

async fn put_raw(repo: &FirestoreRepository, collection: &str, id: &str, doc: &Value) {
    repo.db()
        .fluent()
        .update()
        .in_col(collection)
        .document_id(id)
        .object(doc)
        .execute::<Value>()
        .await
        .expect("write");
}

/// Every document of `collection`, with its fields and the time of its last write.
async fn dump(repo: &FirestoreRepository, collection: &str) -> Vec<String> {
    let mut documents: Vec<String> = repo
        .db()
        .fluent()
        .select()
        .from(collection)
        .query()
        .await
        .expect("query")
        .into_iter()
        .map(|d| {
            let fields: std::collections::BTreeMap<_, _> = d.fields.into_iter().collect();
            format!("{} {:?} {fields:?}", d.name, d.update_time)
        })
        .collect();
    documents.sort();
    documents
}

async fn run(repo: &FirestoreRepository, dry_run: bool) -> Report {
    backfill_runs(repo, dry_run, Utc::now())
        .await
        .expect("backfill-runs")
}

fn counts(report: &Report) -> (usize, usize, usize, usize) {
    (
        report.created,
        report.changed,
        report.running,
        report.waiting_approval,
    )
}

#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn each_row_of_the_table() {
    for database in DATABASES {
        let repo = hub(database).await;
        let lease = (Utc::now() + Duration::seconds(600)).trunc_subsecs(6);

        // Open tasks without a record, as before run records.
        put_raw(
            &repo,
            "tasks",
            "queued",
            &old_task("queued", "queued", None),
        )
        .await;
        put_raw(
            &repo,
            "tasks",
            "leased",
            &old_task("leased", "running", Some(lease)),
        )
        .await;
        put_raw(
            &repo,
            "tasks",
            "no-lease",
            &old_task("no-lease", "running", None),
        )
        .await;
        let waiting = old_task("waiting", "waiting_approval", None);
        put_raw(&repo, "tasks", "waiting", &waiting).await;
        // Ended without a record: it needs none.
        put_raw(&repo, "tasks", "done", &old_task("done", "completed", None)).await;

        // Ended by an older instance, which leaves the record open.
        let new: Task = serde_json::from_value(old_task("stale", "queued", None)).expect("task");
        repo.create_task(new).await.expect("create");
        put_raw(
            &repo,
            "tasks",
            "stale",
            &old_task("stale", "cancelled", None),
        )
        .await;

        // Data of a later version: the claim and its lease stay.
        let record_lease = lease + Duration::seconds(60);
        let new: Task = serde_json::from_value(old_task("claimed", "queued", None)).expect("task");
        repo.create_task(new).await.expect("create");
        repo.claim_task("claimed", scope(), 60, Utc::now())
            .await
            .expect("claim");
        repo.db()
            .fluent()
            .update()
            .fields([
                "lease_expires_at",
                "claim_id",
                "run_id",
                "attempt",
                "ended_claims",
            ])
            .in_col("task_runs")
            .document_id("claimed")
            .object(&json!({
                "lease_expires_at": firestore::FirestoreTimestamp(record_lease),
                "claim_id": "c", "run_id": "r", "attempt": 2, "ended_claims": ["old"],
            }))
            .execute::<Value>()
            .await
            .expect("write");
        put_raw(&repo, "agent_slots", "a", &json!({"task_id": "claimed"})).await;

        // A dry run writes nothing.
        let before = (
            dump(&repo, "tasks").await,
            dump(&repo, "task_runs").await,
            dump(&repo, "agent_slots").await,
        );
        let dry = run(&repo, true).await;
        assert_eq!(counts(&dry), (4, 2, 3, 1), "{database}");
        assert_eq!(dump(&repo, "task_runs").await, before.1, "{database}");
        assert_eq!(dump(&repo, "tasks").await, before.0, "{database}");

        let now = Utc::now().trunc_subsecs(6);
        let report = backfill_runs(&repo, false, now).await.expect("run");
        assert_eq!(counts(&report), (4, 2, 3, 1), "{database}");
        // Never a task or a slot.
        assert_eq!(dump(&repo, "tasks").await, before.0, "{database}");
        assert_eq!(dump(&repo, "agent_slots").await, before.2, "{database}");

        let record = async |id: &str| repo.get_task_run(id).await.unwrap();
        for id in ["queued", "waiting", "stale"] {
            assert_run_agrees(&repo, id, "backfill-runs").await;
        }
        let at = async |id: &str| record(id).await.expect("record").claimable_at;
        assert_eq!(at("leased").await, Some(lease), "the lease of the task");
        assert_eq!(at("no-lease").await, Some(now), "without both, now");
        assert_eq!(at("claimed").await, Some(record_lease), "of the record");
        assert!(record("done").await.is_none());
        let closed = record("stale").await.expect("record");
        assert_eq!((closed.claimable_at, closed.poll_keys), (None, Vec::new()));
        let kept: Value = repo
            .db()
            .fluent()
            .select()
            .by_id_in("task_runs")
            .obj()
            .one("claimed")
            .await
            .expect("read")
            .expect("record");
        for (field, value) in [
            ("claim_id", json!("c")),
            ("run_id", json!("r")),
            ("attempt", json!(2)),
            ("ended_claims", json!(["old"])),
        ] {
            assert_eq!(kept[field], value, "{database} {field}");
        }

        // Run again: the same, and nothing is written.
        let after = dump(&repo, "task_runs").await;
        let again = run(&repo, false).await;
        assert_eq!(counts(&again), (0, 0, 3, 1), "{database}");
        assert_eq!(dump(&repo, "task_runs").await, after, "{database}");

        // Counts only.
        for text in [dry.render(), report.render()] {
            assert!(!text.contains("secret-content"), "{text}");
            assert!(!text.contains("leased"), "{text}");
        }
        assert_eq!(
            report.render(),
            "run records created: 4\nrun records changed: 2\n\
             tasks running: 3\ntasks waiting_approval: 1\n"
        );
        assert!(
            dry.render()
                .starts_with("run records to create: 4\nrun records to change: 2\n")
        );
    }
}

/// A rollback to before run records, then the upgrade: the run repairs.
#[tokio::test]
#[ignore = "needs the Firestore emulator"]
async fn after_a_rollback_it_is_run_again() {
    let repo = hub("(default)").await;
    let new: Task = serde_json::from_value(old_task("one", "queued", None)).expect("task");
    repo.create_task(new).await.expect("create");
    repo.request_task_approval(
        "one",
        scope(),
        AskApprovalRequest {
            summary: "s".into(),
            action_type: "a".into(),
            payload: None,
        },
        Utc::now(),
    )
    .await
    .expect_err("not running");
    let lease = (Utc::now() + Duration::seconds(60)).trunc_subsecs(6);
    put_raw(
        &repo,
        "tasks",
        "one",
        &old_task("one", "running", Some(lease)),
    )
    .await;
    assert_eq!(counts(&run(&repo, false).await), (0, 1, 1, 0));
    assert_run_agrees(&repo, "one", "backfill-runs after a rollback").await;
}
