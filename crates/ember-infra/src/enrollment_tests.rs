//! What must hold in both stores for enrollment
//! (`docs/design/agent-enrollment.md`, section 17, E2). Each scenario runs on
//! the in-memory repository here and on Firestore in
//! `firestore_repo/enrollment/tests.rs`.

use std::sync::Arc;

use chrono::{DateTime, Duration, TimeZone, Utc};
use ember_domain::enrollment::{Allowlist, AuditAction, NewMachineRequest, Verdict};
use ember_domain::{DomainError, NewProject, hash_api_key};
use uuid::Uuid;

use crate::repo::Repository;

pub(crate) const ATLAS: &str = "6f1d9c2a-0b7e-4a53-9a1f-2f4c8d5e7b10";
pub(crate) const BEACON: &str = "7a2e0d3b-1c8f-4b64-8b20-3a5d9e6f8c21";

/// The start of a 10-minute window.
pub(crate) fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 1, 10, 12, 0, 0).unwrap()
}

fn everybody() -> Allowlist {
    Allowlist {
        uids: Vec::new(),
        everybody: true,
    }
}

pub(crate) async fn seed(repo: &dyn Repository) {
    let now = Utc::now();
    repo.ensure_default_project(now).await.expect("general");
    repo.ensure_project_counter().await.expect("counter");
    repo.record_backfill(true, now).await.expect("mark");
    for (id, name) in [(ATLAS, "Atlas"), (BEACON, "Beacon")] {
        repo.create_project_as(new_project(id, name))
            .await
            .expect("project");
    }
}

fn new_project(id: &str, name: &str) -> NewProject {
    NewProject {
        id: id.into(),
        name: name.into(),
        created_by: "alex".into(),
        created_at: start(),
    }
}

pub(crate) fn request(machine_id: &str, old: Option<&str>) -> NewMachineRequest {
    NewMachineRequest {
        machine_id: machine_id.into(),
        machine_name: "Mini".into(),
        credential_hash: hash_api_key(&Uuid::new_v4().to_string()),
        old_hash: old.map(str::to_owned),
    }
}

pub(crate) fn machine_id() -> String {
    Uuid::new_v4().simple().to_string()
}

pub(crate) fn approval(projects: &[&str], version: Option<u64>) -> Verdict {
    Verdict {
        approve: true,
        uid: "alex".into(),
        name: "Alex".into(),
        project_ids: projects.iter().map(|p| (*p).to_owned()).collect(),
        projects_version: version,
        ..Verdict::default()
    }
}

pub(crate) async fn ask(
    repo: &dyn Repository,
    new: &NewMachineRequest,
    source: Option<&str>,
) -> Result<String, DomainError> {
    repo.create_machine_request(new, source, &everybody(), start())
        .await
        .map(|(request, _)| request.user_code)
}

pub(crate) async fn decide(
    repo: &dyn Repository,
    code: &str,
    verdict: &Verdict,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let time = move || now;
    repo.decide_machine_request(code, verdict, &time)
        .await
        .map(|decided| decided.newly)
}

/// An approved machine of `alex` with `projects`: id and credential hash.
pub(crate) async fn connected(repo: &dyn Repository, projects: &[&str]) -> (String, String) {
    let new = request(&machine_id(), None);
    let code = ask(repo, &new, None).await.expect("request");
    decide(repo, &code, &approval(projects, None), start())
        .await
        .expect("approve");
    (new.machine_id, new.credential_hash)
}

pub(crate) fn code_of<T: std::fmt::Debug>(outcome: Result<T, DomainError>) -> &'static str {
    outcome.expect_err("refused").error_code()
}

async fn events_of(repo: &dyn Repository, machine: &str) -> Vec<AuditAction> {
    let events = repo.machine_events(machine).await.expect("events");
    events.into_iter().map(|event| event.action).collect()
}

async fn list_of(repo: &dyn Repository, machine: &str) -> (Vec<String>, u64) {
    let machine = repo.machine(machine).await.expect("read").expect("machine");
    (machine.project_ids, machine.projects_version)
}

/// Every step of connect, renew and change, with what each leaves stored.
pub(crate) async fn a_machine_is_stored_renewed_and_changed(repo: &dyn Repository) {
    seed(repo).await;
    let (id, old) = connected(repo, &[ATLAS]).await;
    let stored = repo.machine(&id).await.expect("read").expect("machine");
    assert_eq!(stored.credential_hash, old);
    assert_eq!(stored.expires_at, start() + Duration::days(30));
    assert_eq!(stored.max_agents, 50);

    let new = request(&id, Some(&old));
    let code = ask(repo, &new, None).await.expect("renewal");
    let later = start() + Duration::minutes(5);
    let renewal = Verdict {
        max_agents: Some(7),
        ..approval(&[BEACON], Some(1))
    };
    assert!(decide(repo, &code, &renewal, later).await.expect("renew"));
    let renewed = repo.machine(&id).await.expect("read").expect("machine");
    assert_eq!(renewed.credential_hash, new.credential_hash);
    assert_eq!(renewed.previous_credential_hash.as_deref(), Some(&*old));
    assert_eq!(renewed.renewed_at, Some(later));
    assert_eq!(renewed.approved_at, stored.approved_at);
    assert_eq!(renewed.expires_at, later + Duration::days(30));
    assert_eq!(renewed.max_agents, 7);
    assert_eq!(renewed.project_ids, [BEACON]);
    let event = &repo.machine_events(&id).await.expect("events")[0];
    assert_eq!(event.added, [BEACON]);
    assert_eq!(event.removed, [ATLAS]);

    let changed = repo
        .change_machine_projects(
            &id,
            "alex",
            &[ATLAS.into()],
            2,
            later + Duration::seconds(1),
        )
        .await
        .expect("change");
    assert_eq!(changed.projects_version, 3);
    assert_eq!(list_of(repo, &id).await, (vec![ATLAS.to_owned()], 3));
    assert_eq!(
        events_of(repo, &id).await,
        [
            AuditAction::MachineProjectsChanged,
            AuditAction::MachineRenewed,
            AuditAction::MachineApproved,
        ]
    );
    assert_eq!(repo.list_machines().await.expect("list").len(), 1);
}

/// A new project and the machines that get it, all or nothing.
pub(crate) async fn a_new_project_joins_its_machines(repo: &dyn Repository) {
    seed(repo).await;
    let (id, _) = connected(repo, &[ATLAS]).await;
    let project = Uuid::new_v4().to_string();
    // Later than the approval, so that its event is the newest.
    let new = || NewProject {
        created_at: start() + Duration::seconds(1),
        ..new_project(&project, "Comet")
    };
    let both = [id.clone(), machine_id()];
    let refused = repo.create_project_with_machines(new(), &both).await;
    assert_eq!(code_of(refused), "NOT_MACHINE_OWNER");
    assert!(repo.get_project(&project).await.expect("read").is_none());
    assert_eq!(list_of(repo, &id).await.1, 1);

    let mine = std::slice::from_ref(&id);
    let (_, created) = repo
        .create_project_with_machines(new(), mine)
        .await
        .expect("create");
    assert!(created);
    assert_eq!(list_of(repo, &id).await.1, 2);
    let event = &repo.machine_events(&id).await.expect("events")[0];
    assert_eq!(event.action, AuditAction::MachineProjectsChanged);
    assert_eq!(event.added, std::slice::from_ref(&project));
    assert!(event.removed.is_empty());
    let (_, created) = repo
        .create_project_with_machines(new(), mine)
        .await
        .expect("repeat");
    assert!(!created);
    assert_eq!(code_of(repo.create_project_as(new()).await), "CONFLICT");
    assert_eq!(list_of(repo, &id).await.1, 2);
}

/// Two servers share the counted limits.
pub(crate) async fn each_limit_counts_for_both_servers(one: &dyn Repository, two: &dyn Repository) {
    seed(one).await;
    let server = |turn: u32| if turn.is_multiple_of(2) { one } else { two };
    for turn in 0..5 {
        let new = request(&machine_id(), None);
        ask(server(turn), &new, Some("203.0.113.7"))
            .await
            .expect("source");
    }
    let new = request(&machine_id(), None);
    for turn in 0..2 {
        let refused = ask(server(turn), &new, Some("203.0.113.7")).await;
        assert_eq!(code_of(refused), "RATE_LIMITED");
    }
    for turn in 5..60 {
        let new = request(&machine_id(), None);
        ask(server(turn), &new, None).await.expect("hub");
    }
    for turn in 0..2 {
        let refused = ask(server(turn), &new, None).await;
        assert_eq!(code_of(refused), "RATE_LIMITED");
    }
    for turn in 0..10 {
        let refused = server(turn)
            .open_request_of_code("BBBBBBBB", "alex", start())
            .await;
        assert_eq!(code_of(refused), "CODE_NOT_FOUND");
    }
    for turn in 0..2 {
        let refused = server(turn)
            .open_request_of_code("BBBBBBBB", "alex", start())
            .await;
        assert_eq!(code_of(refused), "RATE_LIMITED");
        let refused = decide(server(turn), "BBBBBBBB", &approval(&[ATLAS], None), start()).await;
        assert_eq!(code_of(refused), "RATE_LIMITED");
    }
}

/// Five renewals for one machine, whichever server gets them.
pub(crate) async fn renewals_count_for_their_machine(repo: &dyn Repository) {
    seed(repo).await;
    let (id, old) = connected(repo, &[ATLAS]).await;
    for _ in 0..5 {
        ask(repo, &request(&id, Some(&old)), None)
            .await
            .expect("renewal");
    }
    let refused = ask(repo, &request(&id, Some(&old)), None).await;
    assert_eq!(code_of(refused), "RATE_LIMITED");
}

/// Two decisions of one request at the same moment: one is made.
pub(crate) async fn of_two_decisions_at_once_one_wins(repo: Arc<dyn Repository>) {
    seed(repo.as_ref()).await;
    let new = request(&machine_id(), None);
    let code = ask(repo.as_ref(), &new, None).await.expect("request");
    let (approve, deny) = (
        approval(&[ATLAS], None),
        Verdict {
            approve: false,
            ..approval(&[], None)
        },
    );
    let (one, two) = tokio::join!(
        decide(repo.as_ref(), &code, &approve, start()),
        decide(repo.as_ref(), &code, &deny, start()),
    );
    let (won, lost) = match (one, two) {
        (Ok(true), Err(lost)) => (AuditAction::MachineApproved, lost),
        (Err(lost), Ok(true)) => (AuditAction::MachineDenied, lost),
        other => panic!("{other:?}"),
    };
    assert_eq!(lost.error_code(), "CODE_USED");
    assert_eq!(events_of(repo.as_ref(), &new.machine_id).await, [won]);
    let stored = repo.machine(&new.machine_id).await.expect("read");
    assert_eq!(stored.is_some(), won == AuditAction::MachineApproved);
}

/// A decision takes the time after it has read, so one that started before the
/// expiry and reads after it is refused.
pub(crate) async fn an_approval_at_the_expiry_is_refused(repo: &dyn Repository) {
    seed(repo).await;
    let new = request(&machine_id(), None);
    let code = ask(repo, &new, None).await.expect("request");
    let expiry = start() + Duration::minutes(10);
    let refused = decide(repo, &code, &approval(&[ATLAS], None), expiry).await;
    assert_eq!(code_of(refused), "CODE_EXPIRED");
    assert!(repo.machine(&new.machine_id).await.expect("read").is_none());
}

/// The code of a request that is deleted, but whose documents are still
/// there, does not find a later request of the same credential.
pub(crate) async fn an_old_code_does_not_find_a_later_request(repo: &dyn Repository) {
    seed(repo).await;
    let new = request(&machine_id(), None);
    let old = ask(repo, &new, None).await.expect("request");
    let later = start() + Duration::days(1) + Duration::minutes(10);
    let (again, created) = repo
        .create_machine_request(&new, None, &everybody(), later)
        .await
        .expect("again");
    assert!(created);
    assert_ne!(again.user_code, old);
    let refused = repo.open_request_of_code(&old, "alex", later).await;
    assert_eq!(code_of(refused), "CODE_NOT_FOUND");
    let refused = decide(repo, &old, &approval(&[ATLAS], None), later).await;
    assert_eq!(code_of(refused), "CODE_NOT_FOUND");
    assert!(repo.machine(&new.machine_id).await.expect("read").is_none());
    // Both were counted as wrong codes.
    for _ in 0..8 {
        let refused = repo.open_request_of_code(&old, "alex", later).await;
        assert_eq!(code_of(refused), "CODE_NOT_FOUND");
    }
    let refused = repo.open_request_of_code(&old, "alex", later).await;
    assert_eq!(code_of(refused), "RATE_LIMITED");
    repo.open_request_of_code(&again.user_code, "bea", later)
        .await
        .expect("the new code");
}

/// An archive before a change of the list: the project cannot be added.
pub(crate) async fn an_archived_project_is_not_added(repo: &dyn Repository) {
    seed(repo).await;
    let (id, _) = connected(repo, &[ATLAS]).await;
    repo.archive_project(BEACON, None, "alex", start())
        .await
        .expect("archive");
    let both = [ATLAS.to_owned(), BEACON.to_owned()];
    let refused = repo
        .change_machine_projects(&id, "alex", &both, 1, start())
        .await;
    assert_eq!(code_of(refused), "PROJECT_ARCHIVED");
    assert_eq!(list_of(repo, &id).await, (vec![ATLAS.to_owned()], 1));
}

#[cfg(test)]
mod memory {
    use super::*;
    use crate::memory_repo::InMemoryRepository;

    macro_rules! scenarios {
        ($($name:ident),*) => {$(
            #[tokio::test]
            async fn $name() {
                super::$name(&InMemoryRepository::new()).await;
            }
        )*};
    }

    scenarios!(
        a_machine_is_stored_renewed_and_changed,
        a_new_project_joins_its_machines,
        renewals_count_for_their_machine,
        an_approval_at_the_expiry_is_refused,
        an_archived_project_is_not_added,
        an_old_code_does_not_find_a_later_request
    );

    #[tokio::test]
    async fn each_limit_counts_for_both_servers() {
        let repo = InMemoryRepository::new();
        super::each_limit_counts_for_both_servers(&repo, &repo.clone()).await;
    }

    #[tokio::test]
    async fn of_two_decisions_at_once_one_wins() {
        super::of_two_decisions_at_once_one_wins(Arc::new(InMemoryRepository::new())).await;
    }
}
