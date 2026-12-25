//! What must hold in both stores for enrollment
//! (`docs/design/agent-enrollment.md`, section 17, E2). Each scenario runs on
//! the in-memory repository here and on Firestore in
//! `firestore_repo/enrollment/tests.rs`.

use std::sync::Arc;

use chrono::{DateTime, Duration, TimeZone, Utc};
use ember_domain::enrollment::{Actor, Allowlist, AuditAction, NewMachineRequest, Verdict};
use ember_domain::{
    AgentProfile, AgentScope, AgentSecret, AskApprovalRequest, CheckpointTaskRequest,
    DecideApprovalRequest, DomainError, FailTaskRequest, HandMadeAgents, NewProject,
    RegisterRequest, Registered, Task, WorkRules, hash_api_key, slugs_of,
};
use uuid::Uuid;

use crate::repo::Repository;
use crate::test_wait::{while_busy, within};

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
    let both = async {
        tokio::join!(
            decide(repo.as_ref(), &code, &approve, start()),
            decide(repo.as_ref(), &code, &deny, start()),
        )
    };
    let (one, two) = within("two decisions at once", both).await;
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

pub(crate) async fn a_request_is_not_approved_for_an_archived_project(repo: &dyn Repository) {
    seed(repo).await;
    repo.archive_project(BEACON, None, "alex", start())
        .await
        .expect("archive");
    let new = request(&machine_id(), None);
    let code = ask(repo, &new, None).await.expect("request");
    let refused = decide(repo, &code, &approval(&[ATLAS, BEACON], None), start()).await;
    assert_eq!(code_of(refused), "PROJECT_ARCHIVED");
    assert!(repo.machine(&new.machine_id).await.expect("read").is_none());
}

/// The write of a registration and of a renewal checks the old credential
/// again: it may have ended while the request waited.
pub(crate) async fn a_replaced_credential_writes_nothing(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let wrong = (machine.0.clone(), hash_api_key("wrong"));
    let refused = register_on(repo, &wrong, &registration(ATLAS)).await;
    assert_eq!(code_of(refused), "UNAUTHORIZED");
    let renewal = request(&machine.0, Some(&wrong.1));
    assert_eq!(code_of(ask(repo, &renewal, None).await), "MACHINE_EXISTS");

    let renewal = request(&machine.0, Some(&machine.1));
    let code = ask(repo, &renewal, None).await.expect("renewal");
    decide(repo, &code, &approval(&[ATLAS], Some(1)), start())
        .await
        .expect("approve");
    let refused = register_on(repo, &machine, &registration(ATLAS)).await;
    assert_eq!(code_of(refused), "CREDENTIAL_REPLACED");
    let late = request(&machine.0, Some(&machine.1));
    assert_eq!(code_of(ask(repo, &late, None).await), "CREDENTIAL_REPLACED");
    assert!(
        repo.machine_request(&late.credential_hash)
            .await
            .expect("read")
            .is_none()
    );
    assert_eq!(places(repo, &machine.0).await, 0);
}

/// The same for a machine that was revoked. The caller revokes `machine`,
/// which `connected` gave.
pub(crate) async fn a_revoked_machine_writes_nothing(
    repo: &dyn Repository,
    machine: &(String, String),
) {
    let refused = register_on(repo, machine, &registration(ATLAS)).await;
    assert_eq!(code_of(refused), "MACHINE_REVOKED");
    let renewal = request(&machine.0, Some(&machine.1));
    assert_eq!(code_of(ask(repo, &renewal, None).await), "MACHINE_REVOKED");
    assert_eq!(places(repo, &machine.0).await, 0);
}

// ---------------------------------------------------------------------------
// E3: registration
// ---------------------------------------------------------------------------

/// A registration of a new installation in `project`, with a new key.
pub(crate) fn registration(project: &str) -> RegisterRequest {
    let key = hash_api_key(&Uuid::new_v4().to_string());
    RegisterRequest {
        installation_id: Uuid::new_v4().to_string(),
        name: "Coder".into(),
        description: String::new(),
        capabilities: Vec::new(),
        key_prefix: "emb_0123abcd".into(),
        key_hash: key,
        accepts_tasks: true,
        replace_key_version: None,
        project_id: Some(project.into()),
    }
}

pub(crate) async fn register_on(
    repo: &dyn Repository,
    machine: &(String, String),
    request: &RegisterRequest,
) -> Result<Registered, DomainError> {
    repo.register_agent(&machine.0, &machine.1, request, &everybody(), &start)
        .await
}

async fn places(repo: &dyn Repository, machine: &str) -> u32 {
    let machine = repo.machine(machine).await.expect("read").expect("machine");
    machine.places_used
}

fn task_for(agent: &str, uid: &str) -> Task {
    serde_json::from_value(serde_json::json!({
        "id": Uuid::new_v4().to_string(), "project_id": ATLAS, "thread_id": "th",
        "title": "t", "status": "queued", "max_steps": 5, "assigned_agent_id": agent,
        "started_by_uid": uid, "created_by": uid, "created_at": start(), "updated_at": start(),
    }))
    .expect("task")
}

/// Every write of a registered agent, with what each leaves stored.
pub(crate) async fn a_registered_agent_is_stored_and_revoked(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let request = registration(ATLAS);
    let made = register_on(repo, &machine, &request)
        .await
        .expect("register");
    assert!(made.created && made.places_used == 1);
    let agent = repo.get_agent(&made.agent.id).await.expect("agent");
    assert_eq!(agent, made.agent);
    let found = repo.authenticate_agent_key(&request.key_hash).await;
    assert_eq!(found.expect("key").id, agent.id);
    let again = register_on(repo, &machine, &request).await.expect("repeat");
    assert!(!again.created && again.places_used == 1);

    let mut second = request.clone();
    second.key_hash = hash_api_key("second");
    let refused = register_on(repo, &machine, &second).await;
    assert_eq!(code_of(refused), "KEY_MISMATCH");
    second.replace_key_version = Some(1);
    let replaced = register_on(repo, &machine, &second).await.expect("replace");
    assert_eq!(replaced.key_version, 2);
    let old = repo.authenticate_agent_key(&request.key_hash).await;
    assert_eq!(code_of(old), "UNAUTHORIZED");

    for _ in 0..2 {
        repo.revoke_agent_as(&agent.id, "bea", start())
            .await
            .expect("revoke");
        assert_eq!(places(repo, &machine.0).await, 0);
    }
    let refused = register_on(repo, &machine, &second).await;
    assert_eq!(code_of(refused), "AGENT_REVOKED");
    let events = events_of(repo, &machine.0).await;
    for action in [
        AuditAction::AgentRegistered,
        AuditAction::AgentKeyReplaced,
        AuditAction::AgentRevoked,
    ] {
        assert_eq!(events.iter().filter(|a| **a == action).count(), 1);
    }
}

/// A slug goes to one agent: a registration does not get that of a hand-made
/// one, whose name would give it the same.
pub(crate) async fn a_registration_passes_the_name_of_a_hand_made_agent(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let request = registration(ATLAS);
    let wanted = slugs_of(&machine.0, &request).swap_remove(0);
    hand_made(repo, &wanted).await;
    let made = register_on(repo, &machine, &request)
        .await
        .expect("register");
    assert_ne!(made.agent.slug, wanted);
}

/// Section 7.2: a revoke of an agent that is already revoked succeeds and
/// changes nothing.
pub(crate) async fn a_second_revoke_changes_nothing(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let made = register_on(repo, &machine, &registration(ATLAS))
        .await
        .expect("register");
    register_on(repo, &machine, &registration(ATLAS))
        .await
        .expect("another one keeps its place");
    let (by_hand, _) = hand_made(repo, "reviewer").await;
    let later = start() + Duration::hours(1);
    for id in [made.agent.id, by_hand.id] {
        let first = repo
            .revoke_agent_as(&id, "bea", start())
            .await
            .expect("revoke");
        let stored = repo.get_agent(&id).await.expect("agent");
        let events = repo.machine_events(&machine.0).await.expect("events");
        let second = repo
            .revoke_agent_as(&id, "alex", later)
            .await
            .expect("again");
        assert_eq!(second, first);
        assert_eq!(repo.get_agent(&id).await.expect("agent"), stored);
        assert_eq!(places(repo, &machine.0).await, 1);
        let after = repo.machine_events(&machine.0).await.expect("events");
        assert_eq!(after, events);
    }
}

/// The rule of section 8.3 in the transactions that write a task.
pub(crate) async fn a_registered_agent_works_only_for_its_owner(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let made = register_on(repo, &machine, &registration(ATLAS))
        .await
        .expect("register");
    let scope = AgentScope {
        id: &made.agent.id,
        project_id: ATLAS,
    };
    let refused = repo.create_task(task_for(scope.id, "bea")).await;
    assert_eq!(code_of(refused), "TRIGGER_NOT_ALLOWED");
    let task = repo
        .create_task(task_for(scope.id, "alex"))
        .await
        .expect("assign");
    repo.claim_task(&task.id, scope, 60, start())
        .await
        .expect("claim");
    let ask = AskApprovalRequest {
        summary: "s".into(),
        action_type: "a".into(),
        payload: None,
    };
    repo.request_task_approval(&task.id, scope, ask, start())
        .await
        .expect("ask");
    let yes = DecideApprovalRequest {
        approved: true,
        comment: None,
    };
    let refused = repo
        .decide_task_approval(&task.id, "bea", yes.clone(), start())
        .await;
    assert_eq!(code_of(refused), "TRIGGER_NOT_ALLOWED");
    let approved = repo
        .decide_task_approval(&task.id, "alex", yes, start())
        .await
        .expect("approve");
    assert_eq!(approved.started_by_uid.as_deref(), Some("alex"));
    repo.claim_task(&task.id, scope, 60, start())
        .await
        .expect("claim again");

    // The owner left the allowlist after the claim: it cannot go on, but it
    // can end.
    let without_alex = repo.with_rules(WorkRules {
        hand_made: HandMadeAgents::On,
        allowed: Allowlist {
            uids: vec!["bea".into()],
            everybody: false,
        },
    });
    let refused = without_alex
        .checkpoint_task(&task.id, scope, CheckpointTaskRequest::default(), start())
        .await;
    assert_eq!(code_of(refused), "CLAIM_NOT_PERMITTED");
    let failed = FailTaskRequest {
        error_msg: "stop".into(),
    };
    without_alex
        .fail_task(&task.id, scope, failed, start())
        .await
        .expect("fail");
}

/// Of many registrations at once, through two servers, the places are not
/// exceeded.
pub(crate) async fn registrations_at_once_keep_the_limit(
    one: Arc<dyn Repository>,
    two: Arc<dyn Repository>,
) {
    seed(one.as_ref()).await;
    let new = request(&machine_id(), None);
    let code = ask(one.as_ref(), &new, None).await.expect("request");
    let verdict = Verdict {
        max_agents: Some(3),
        ..approval(&[ATLAS], None)
    };
    decide(one.as_ref(), &code, &verdict, start())
        .await
        .expect("approve");
    let machine = (new.machine_id, new.credential_hash);
    let mut running = tokio::task::JoinSet::new();
    for n in 0..6 {
        let repo = Arc::clone(if n % 2 == 0 { &one } else { &two });
        let machine = machine.clone();
        running.spawn(async move {
            let request = registration(ATLAS);
            while_busy("a registration", || {
                register_on(repo.as_ref(), &machine, &request)
            })
            .await
            .map(drop)
        });
    }
    let outcomes = within("six registrations", running.join_all()).await;
    assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 3);
    for refused in outcomes.into_iter().filter_map(Result::err) {
        assert_eq!(refused.error_code(), "AGENT_LIMIT");
    }
    assert_eq!(places(one.as_ref(), &machine.0).await, 3);
}

/// A hand-made agent and the hash of its key.
pub(crate) async fn hand_made(repo: &dyn Repository, slug: &str) -> (AgentProfile, String) {
    let id = Uuid::new_v4().to_string();
    let hash = hash_api_key(&Uuid::new_v4().to_string());
    let profile: AgentProfile = serde_json::from_value(serde_json::json!({
        "id": id, "project_id": ATLAS, "name": slug, "slug": slug, "status": "active",
        "key_prefix": "emb_0123abcd", "created_by": "alex", "created_at": start(),
        "updated_at": start(),
    }))
    .expect("profile");
    let secret = AgentSecret {
        agent_id: id,
        key_hash: hash.clone(),
        key_prefix: "emb_0123abcd".into(),
        created_at: start(),
        revoked_at: None,
    };
    let made = repo.create_agent(profile, secret).await.expect("create");
    (made, hash)
}

/// Section 8.3 in the claim and in the request for an approval, the reserved
/// slug and the keys of others.
pub(crate) async fn the_store_refuses_what_an_agent_may_not_have(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let request = registration(ATLAS);
    let made = register_on(repo, &machine, &request)
        .await
        .expect("register");
    let scope = AgentScope {
        id: &made.agent.id,
        project_id: ATLAS,
    };
    let mut open = task_for(scope.id, "alex");
    open.assigned_agent_id = None;
    open.started_by_uid = None;
    let open = repo.create_task(open).await.expect("unassigned");
    let claim = repo.claim_task(&open.id, scope, 60, start()).await;
    assert_eq!(code_of(claim), "TASK_NOT_CLAIMABLE");

    let task = repo
        .create_task(task_for(scope.id, "alex"))
        .await
        .expect("assign");
    repo.claim_task(&task.id, scope, 60, start())
        .await
        .expect("claim");
    let without_alex = repo.with_rules(WorkRules {
        hand_made: HandMadeAgents::On,
        allowed: Allowlist {
            uids: vec!["bea".into()],
            everybody: false,
        },
    });
    let ask = AskApprovalRequest {
        summary: "s".into(),
        action_type: "a".into(),
        payload: None,
    };
    let refused = without_alex
        .request_task_approval(&task.id, scope, ask, start())
        .await;
    assert_eq!(code_of(refused), "CLAIM_NOT_PERMITTED");

    // A person cannot make an agent with the slug of a registered one.
    let slug = made.agent.slug.clone();
    let taken = serde_json::from_value::<AgentProfile>(serde_json::json!({
        "id": Uuid::new_v4().to_string(), "project_id": ATLAS, "name": "x", "slug": slug,
        "status": "active", "key_prefix": "emb_0123abcd", "created_at": start(),
        "updated_at": start(),
    }))
    .expect("profile");
    let secret = AgentSecret {
        agent_id: taken.id.clone(),
        key_hash: hash_api_key("another"),
        key_prefix: "emb_0123abcd".into(),
        created_at: start(),
        revoked_at: None,
    };
    assert!(repo.create_agent(taken, secret).await.is_err());

    let (_, hash) = hand_made(repo, "reviewer").await;
    let mut theirs = registration(ATLAS);
    theirs.key_hash = hash;
    let refused = register_on(repo, &machine, &theirs).await;
    assert_eq!(code_of(refused), "KEY_IN_USE");
}

/// The counts of section 5.1 are stored: 100 new agents a day, and no more.
pub(crate) async fn the_counts_of_a_day_are_stored(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let mut request = registration(ATLAS);
    let made = register_on(repo, &machine, &request)
        .await
        .expect("register");
    request.key_hash = hash_api_key("second");
    request.replace_key_version = Some(1);
    register_on(repo, &machine, &request)
        .await
        .expect("replace");
    let stored = repo.machine(&machine.0).await.expect("read").expect("it");
    let today = stored.today.expect("counts");
    assert_eq!((today.new_agents, today.key_replacements), (1, 1));
    repo.revoke_agent_as(&made.agent.id, "alex", start())
        .await
        .expect("revoke");
    for _ in 1..100 {
        let made = register_on(repo, &machine, &registration(ATLAS))
            .await
            .expect("register");
        repo.revoke_agent_as(&made.agent.id, "alex", start())
            .await
            .expect("revoke");
    }
    let refused = register_on(repo, &machine, &registration(ATLAS)).await;
    assert_eq!(code_of(refused), "REGISTRATION_LIMIT");
}

/// Section 14.5: a key that the owner replaced has its event.
pub(crate) async fn a_replacement_by_the_owner_is_in_the_log(repo: &dyn Repository) {
    seed(repo).await;
    let machine = connected(repo, &[ATLAS]).await;
    let made = register_on(repo, &machine, &registration(ATLAS))
        .await
        .expect("register");
    let secret = AgentSecret {
        agent_id: made.agent.id.clone(),
        key_hash: hash_api_key("by the owner"),
        key_prefix: "emb_0123abcd".into(),
        created_at: start(),
        revoked_at: None,
    };
    repo.rotate_agent_key_as(&made.agent.id, "alex", secret)
        .await
        .expect("replace");
    let events = repo.machine_events(&machine.0).await.expect("events");
    let replaced: Vec<_> = events
        .iter()
        .filter(|event| event.action == AuditAction::AgentKeyReplaced)
        .collect();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].actor, Actor::User("alex".into()));
    assert_eq!(replaced[0].agent_id.as_deref(), Some(&*made.agent.id));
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
        a_second_revoke_changes_nothing,
        a_registration_passes_the_name_of_a_hand_made_agent,
        a_machine_is_stored_renewed_and_changed,
        a_new_project_joins_its_machines,
        renewals_count_for_their_machine,
        an_approval_at_the_expiry_is_refused,
        an_archived_project_is_not_added,
        a_replaced_credential_writes_nothing,
        a_request_is_not_approved_for_an_archived_project,
        an_old_code_does_not_find_a_later_request,
        a_registered_agent_is_stored_and_revoked,
        a_registered_agent_works_only_for_its_owner,
        the_store_refuses_what_an_agent_may_not_have,
        the_counts_of_a_day_are_stored,
        a_replacement_by_the_owner_is_in_the_log
    );

    /// A hash that only `agent_secrets` has, as before E1.
    #[tokio::test]
    async fn a_key_that_only_the_secrets_have_is_in_use() {
        let repo = InMemoryRepository::new();
        super::seed(&repo).await;
        let machine = super::connected(&repo, &[super::ATLAS]).await;
        let (_, hash) = super::hand_made(&repo, "reviewer").await;
        repo.forget_agent_key(&hash).await;
        let mut theirs = super::registration(super::ATLAS);
        theirs.key_hash = hash;
        let refused = super::register_on(&repo, &machine, &theirs).await;
        assert_eq!(super::code_of(refused), "KEY_IN_USE");
    }

    #[tokio::test]
    async fn a_revoked_machine_writes_nothing() {
        let repo = InMemoryRepository::new();
        super::seed(&repo).await;
        let machine = super::connected(&repo, &[super::ATLAS]).await;
        repo.alter_machine(&machine.0, true, 0).await;
        super::a_revoked_machine_writes_nothing(&repo, &machine).await;
    }

    #[tokio::test]
    async fn registrations_at_once_keep_the_limit() {
        let repo = Arc::new(InMemoryRepository::new());
        super::registrations_at_once_keep_the_limit(repo.clone(), repo).await;
    }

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
