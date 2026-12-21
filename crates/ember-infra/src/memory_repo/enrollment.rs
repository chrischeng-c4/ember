//! Enrollment in the in-memory repository. One lock makes each of these one
//! transaction.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ember_domain::enrollment::{
    Access, Allowlist, AuditEvent, MAX_LISTED_EVENTS, Machine, MachineRequest, MachineWrite,
    NewMachineRequest, Verdict, add_project, added_projects, change_projects, check_credential,
    check_open, decide, ensure_may_change, ensure_selectable, new_user_code,
};
use ember_domain::{
    AgentProfile, DomainError, KeySlot, Project, RegisterRequest, Registered, Registering,
    agent_id_of, register, slugs_of,
};

use super::InMemoryRepository;
use crate::agent_keys::release_revoked;
use crate::enrollment::{
    Counter, Decided, EnrollmentStore, TimeSource, active_of, code_not_found, no_free_code,
    open_request, rate_limited, request_conflict, request_counters, unknown_credential,
    wrong_codes,
};

#[derive(Default)]
pub(super) struct Records {
    /// Keyed by credential hash.
    requests: HashMap<String, MachineRequest>,
    /// Short code to credential hash.
    codes: HashMap<String, String>,
    machines: HashMap<String, Machine>,
    counters: HashMap<String, u32>,
    pub(super) events: Vec<AuditEvent>,
}

/// The machines that change with a new project, and their events.
pub(super) type Changed = Vec<(Machine, AuditEvent)>;

impl Records {
    fn full(&self, counter: &Counter) -> bool {
        self.counters
            .get(&counter.key)
            .is_some_and(|n| *n >= counter.max)
    }

    fn count(&mut self, counter: Counter) {
        *self.counters.entry(counter.key).or_default() += 1;
    }

    /// The request of a code, or a counted wrong code.
    fn of_code(
        &mut self,
        code: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<MachineRequest, DomainError> {
        let wrong = wrong_codes(uid, now);
        if self.full(&wrong) {
            return Err(rate_limited(wrong.scope, now));
        }
        let found = self
            .codes
            .get(code)
            .and_then(|hash| self.requests.get(hash))
            // The code document of a deleted request can point at a later one.
            .filter(|request| request.user_code == code && !request.deleted(now));
        match found {
            Some(request) => Ok(request.clone()),
            None => {
                self.count(wrong);
                Err(code_not_found())
            }
        }
    }

    pub(super) fn with_project(&self, project: &Project) -> Result<Changed, DomainError> {
        project
            .created_machines
            .iter()
            .map(|id| {
                let machine = self.machines.get(id).cloned();
                add_project(
                    machine,
                    &project.created_by,
                    &project.id,
                    project.created_at,
                )
            })
            .collect()
    }

    pub(super) fn write_changed(&mut self, changed: Changed) {
        for (machine, event) in changed {
            self.machines.insert(machine.id.clone(), machine);
            self.events.push(event);
        }
    }

    /// The part of a revoke that is about the machine of the agent.
    pub(super) fn revoked(&mut self, agent: &mut AgentProfile, uid: &str, now: DateTime<Utc>) {
        let machine = agent
            .machine_id
            .as_deref()
            .and_then(|id| self.machines.get_mut(id));
        if let Some(event) = release_revoked(agent, machine, uid, now) {
            self.events.push(event);
        }
    }

    pub(super) fn machine(&self, id: &str) -> Option<&Machine> {
        self.machines.get(id)
    }

    pub(super) fn machine_mut(&mut self, id: &str) -> Option<&mut Machine> {
        self.machines.get_mut(id)
    }

    pub(super) fn forget(&mut self, machine_id: &str) {
        self.machines.remove(machine_id);
    }

    pub(super) fn alter(&mut self, machine_id: &str, revoked: bool, places_used: u32) {
        if let Some(machine) = self.machines.get_mut(machine_id) {
            machine.revoked_at = revoked.then(Utc::now);
            machine.places_used = places_used;
        }
    }
}

#[async_trait]
impl EnrollmentStore for InMemoryRepository {
    async fn create_machine_request(
        &self,
        new: &NewMachineRequest,
        source: Option<&str>,
        allowed: &Allowlist,
        now: DateTime<Utc>,
    ) -> Result<(MachineRequest, bool), DomainError> {
        let mut state = self.state.write().await;
        let records = &mut state.enrollment;
        if let Some(stored) = records.requests.get(&new.credential_hash)
            && !stored.deleted(now)
        {
            return if new.repeats(stored) {
                Ok((stored.clone(), false))
            } else {
                Err(request_conflict())
            };
        }
        new.check_machine(records.machines.get(&new.machine_id), now, allowed)?;
        let counters = request_counters(new, source, now);
        if let Some(full) = counters.iter().find(|counter| records.full(counter)) {
            return Err(rate_limited(full.scope, now));
        }
        let code = std::iter::repeat_with(new_user_code)
            .take(5)
            .find(|code| !records.codes.contains_key(code))
            .ok_or_else(no_free_code)?;
        for counter in counters {
            records.count(counter);
        }
        let request = new.request(code, now);
        records
            .codes
            .insert(request.user_code.clone(), request.credential_hash.clone());
        records
            .requests
            .insert(request.credential_hash.clone(), request.clone());
        Ok((request, true))
    }

    async fn machine_request(
        &self,
        credential_hash: &str,
    ) -> Result<Option<MachineRequest>, DomainError> {
        let state = self.state.read().await;
        Ok(state.enrollment.requests.get(credential_hash).cloned())
    }

    async fn open_request_of_code(
        &self,
        code: &str,
        uid: &str,
        now: DateTime<Utc>,
    ) -> Result<MachineRequest, DomainError> {
        let mut state = self.state.write().await;
        let request = state.enrollment.of_code(code, uid, now)?;
        open_request(request, now)
    }

    async fn decide_machine_request(
        &self,
        code: &str,
        verdict: &Verdict,
        time: &TimeSource,
    ) -> Result<Decided, DomainError> {
        let mut state = self.state.write().await;
        let now = time();
        let mut request = state.enrollment.of_code(code, &verdict.uid, now)?;
        if check_open(&request, verdict, now)? {
            return Ok(Decided {
                request,
                newly: false,
            });
        }
        let machine = state.enrollment.machines.get(&request.machine_id);
        let decision = verdict.decision(now)?;
        let present = machine.map_or(&[][..], |machine| &machine.project_ids);
        for id in added_projects(present, &decision.project_ids) {
            ensure_selectable(&id, state.projects.get(&id))?;
        }
        let (write, event) = decide(&mut request, machine, verdict, now)?;
        let records = &mut state.enrollment;
        match write {
            MachineWrite::None => {}
            MachineWrite::New(machine) | MachineWrite::Renewed(machine) => {
                records.machines.insert(machine.id.clone(), machine);
            }
        }
        records.events.push(event);
        records
            .requests
            .insert(request.credential_hash.clone(), request.clone());
        Ok(Decided {
            request,
            newly: true,
        })
    }

    async fn machine(&self, id: &str) -> Result<Option<Machine>, DomainError> {
        Ok(self.state.read().await.enrollment.machines.get(id).cloned())
    }

    async fn active_agents_of(&self, uid: &str) -> Result<usize, DomainError> {
        let state = self.state.read().await;
        Ok(active_of(state.agents.values(), uid))
    }

    async fn list_machines(&self) -> Result<Vec<Machine>, DomainError> {
        let state = self.state.read().await;
        Ok(state.enrollment.machines.values().cloned().collect())
    }

    async fn change_machine_projects(
        &self,
        id: &str,
        uid: &str,
        ids: &[String],
        version: u64,
        now: DateTime<Utc>,
    ) -> Result<Machine, DomainError> {
        let mut state = self.state.write().await;
        let mut machine = state
            .enrollment
            .machines
            .get(id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("machine {id}")))?;
        ensure_may_change(&machine, uid)?;
        for added in added_projects(&machine.project_ids, ids) {
            ensure_selectable(&added, state.projects.get(&added))?;
        }
        if let Some(event) = change_projects(&mut machine, uid, ids, version, now)? {
            state
                .enrollment
                .write_changed(vec![(machine.clone(), event)]);
        }
        Ok(machine)
    }

    async fn register_agent(
        &self,
        machine_id: &str,
        credential_hash: &str,
        request: &RegisterRequest,
        allowed: &Allowlist,
        time: &TimeSource,
    ) -> Result<Registered, DomainError> {
        let mut state = self.state.write().await;
        let now = time();
        let state = &mut *state;
        let machine = state
            .enrollment
            .machines
            .get(machine_id)
            .ok_or_else(unknown_credential)?;
        check_credential(machine, credential_hash, Access::Use, now, allowed)?;
        let id = agent_id_of(machine_id, &request.installation_id);
        let slug = slugs_of(machine_id, request)
            .into_iter()
            .find(|slug| state.agents.values().all(|agent| &agent.slug != slug));
        let step = register(
            request,
            &Registering {
                machine,
                agent: state.agents.get(&id),
                key: state.agent_keys.get(&request.key_hash),
                hash_in_secrets: state.holds_hash(&request.key_hash, &id),
                project: request
                    .project_id
                    .as_ref()
                    .and_then(|id| state.projects.get(id)),
                slug,
                now,
            },
        )?;
        let (places_used, max_agents) = {
            let machine = step.machine.as_ref().unwrap_or(machine);
            (machine.places_used, machine.max_agents)
        };
        let key_version = step.agent.key_version.unwrap_or(1);
        let created = step.is_new();
        if step.key != KeySlot::Unchanged {
            state.register_key(&step.agent, &request.key_hash);
        }
        if let Some(machine) = step.machine {
            state
                .enrollment
                .machines
                .insert(machine.id.clone(), machine);
        }
        state.enrollment.events.extend(step.events);
        state.agents.insert(id, step.agent.clone());
        Ok(Registered {
            agent: step.agent,
            key_version,
            places_used,
            max_agents,
            created,
        })
    }

    async fn machine_events(&self, machine_id: &str) -> Result<Vec<AuditEvent>, DomainError> {
        let state = self.state.read().await;
        Ok(state
            .enrollment
            .events
            .iter()
            .rev()
            .filter(|event| event.machine_id == machine_id)
            .take(MAX_LISTED_EVENTS)
            .cloned()
            .collect())
    }
}
