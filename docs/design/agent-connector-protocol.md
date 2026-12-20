# Agent connector protocol

**Status: Approved by the repository owner on 2026-12-20. Of its PRs, C1 is in the code.** Section 20.1 has the decisions.
Issue: [#23](https://github.com/chrischeng-c4/ember/issues/23).

**Additions after the approval.** Confirmed by the repository owner on 2026-12-20. Section 20.3 lists them.

In this document, **Current** means what the code does today. Everything else is the approved design, which is not built yet, except what C1 (section 18) lists.

This design builds on two designs that the repository owner approved on 2026-12-20:

- *Projects*: [projects.md](projects.md). Its PRs are P1–P6.
- *Enrollment*: [agent-enrollment.md](agent-enrollment.md). Its PRs are E1–E10.

The PRs of this design are C1–C8 and C2a (section 18). Also decided on 2026-12-20: production first gets the limited version of enrollment (**Plan A**, enrollment section 8.4), and agents that a person created by hand are turned off from then on.

## 1. Goals and non-goals

Goals:

- A *connector* (a program on the user's machine) runs long-lived agents against an Ember hub.
- An agent reaches only the content of its own project.
- Only a task wakes an agent.
- Every request is safe to send again after a lost response, a restart or a crash.
- Cancel and approval results are never lost.
- Automatic agent-to-agent work has an owner, a permission check and a limit.
- The cost of an idle agent is small and does not grow with history.

Non-goals for version 1:

- Long-poll, SSE and WebSocket (see section 6.3).
- More than one task at a time for one agent.
- A permission system for the local CLI. An approval in Ember is not a local permission.
- Scheduling across agents, priorities and unattended retries without a limit.

## 2. Terms

| Term | Meaning |
|---|---|
| Agent | A long-lived identity in Ember. On the client it is one binding, for example a workspace plus a role. It is not a session. The CLI kind is display data only. |
| Connector | The client program. It holds the agent key and speaks this protocol. It never gives the key to a session. |
| Run | One execution of a task by the connector. The connector creates its `run_id`. |
| Claim | The server's grant of a task to one run. It has a `claim_id` and a lease. |
| Held task | A task id that the connector still tracks and sends with each poll. |
| Attempt | The number of executions that the server counts for a task. |
| Root origin | The human who started the chain that created a task. |
| Project | Each agent has exactly one, for its whole life. Each task has the one of its thread. A run belongs to the project of its task. |
| Owner | The human in `created_by` of an agent. For a registered agent, the person who approved its machine. |
| Registered agent | An agent that registered itself with a machine credential (enrollment). A *hand-made* agent was created by a person. |
| Hop | The number of agent handoffs since the human. A human action is hop 0. |

`run_id` and `claim_id` are not secrets. The API key is the only authorization of an agent. A project never adds a permission: all rules of this design, of projects and of enrollment must allow a request.

## 3. Current behavior

- **Identity.** A human creates an agent. The server returns an `emb_…` key once and stores its hash. Requests use `Authorization: Bearer`. Revoke is final. Key rotation and revoke are transactions, and every workspace user can do both ([agent updates](agent-updates.md)).
- **Poll (C1).** `GET /api/v1/agent/poll` takes `state` and `slots`, finds at most 10 tasks through `task_runs` (section 5.1), and returns them plus at most 50 messages that mention the agent since `mentions_read_at` ([queries](firestore-queries.md)). It writes `agent_presence` (section 12), and the agent record only when it returns a mention. A mention in a lost response is not sent again. A registered agent gets no mentions.
- **Claim.** `POST …/claim` takes an optional `lease_secs` (default 600, maximum 3600). The same agent can claim its running task again to renew. There is no run or claim identifier.
- **Checkpoint.** It renews the lease and uses one step (`max_steps`: default 15, maximum 100). `progress_message` is accepted but not stored.
- **Approval.** `ask-approval` sets `waiting_approval` and clears the lease. Approve sets `queued` and assigns the task to the same agent. Reject sets `cancelled`. Every workspace user can do both.
- **Complete.** The task update is a transaction. With `?post_to_thread=true` the message is a second, separate write, and its failure is not reported.
- **Mentions.** A message stores its `@slug` mentions. It creates no task. Only `dispatch_task` creates one, assigned to the first mentioned agent when none is given.
- **Messages.** An agent can post to a thread, with checks on `task_id` and attachments. It cannot read a thread or a task by id.
- **Repeated task creation.** `POST /tasks` and `dispatch_task` take an optional `idempotency_key` in the body. The check is a query before the write.
- **Statuses.** `queued`, `running`, `waiting_approval`, `completed`, `failed`, `cancelled`.
- **Routes.** The agent actions exist under `/agent/…` and under `/tasks/{id}/…`, each below `/api/v1` and `/api`.
- **Errors.** A write that loses against others too often gets `503 BUSY` (memories, key rotation and revoke). A `500` carries no internal detail.
- **CLI.** `ember` stores one hub URL and key. Its HTTP client is inside `ember-cli`. It sends the key over plain HTTP only to a loopback address, and follows redirects only within the same origin ([CLI config](cli-config.md)).
- **Projects and enrollment.** P1 of projects is in the code: threads, tasks, agents, memories and files store a `project_id`, `default` when none is named. There is no projects API and no project check yet. Enrollment does not exist in the code.

## 4. Identity and keys

- An agent is created by a person, or registers itself with a machine credential (enrollment). Then `created_by` is the owner of the machine.
- One agent has one key. The connector keeps it. A session never receives it.
- One agent has one project for its whole life. The key decides it. An agent never names a project (projects section 4).
- One agent has one slot. It holds at most one task in `running` or `waiting_approval`, or approved and not yet claimed again. The server enforces this at claim time.
- The server fills `created_by` (from E1). Nobody can change it. Version 1 has no ownership transfer.
- From C5 the agent record has `trigger_uids` (section 10).

Who can do what with an agent:

| Action | Who |
|---|---|
| Replace the key of a registered agent | Its owner. Also the machine that registered it, until the owner has set a key (enrollment section 7.2). |
| Replace the key of a hand-made agent | Every workspace user, as today, until C5. From C5 only its creator. |
| Change `trigger_uids` (C5) | Only the creator |
| Revoke (final) | Every workspace user. For a registered agent also its machine, and the agent itself (`/agent/retire`). |

Others get `403 NOT_AGENT_OWNER`. A new key can act as the agent, and it stops the old connector.

**Allowlist.** An agent with a `created_by` who is not on the allowlist is refused with `403 OWNER_NOT_ALLOWED`. It works again when the person is added again.

**An agent without a project** is refused with `403 PROJECT_NOT_ALLOWED` on everything except `GET /agent/me` and `POST /agent/retire`. Until P6, a hand-made agent whose record has no project counts as `default` (projects section 8.1). A registered agent never does.

**Authentication** finds the key in `agent_keys` and checks that it is the current one. For a registered agent it also reads the machine record (enrollment sections 5.2 and 7.1). A dormant agent gets `403 AGENT_DORMANT` on everything except `/agent/resume`, `/agent/retire` and `/agent/me`. A hand-made agent in a hub that turned them off gets `403 HAND_MADE_AGENTS_DISABLED`.

## 5. Task state

```mermaid
stateDiagram-v2
    [*] --> queued: create
    queued --> running: claim
    running --> running: renew / checkpoint
    running --> running: lease expired, claimed again
    running --> queued: release, or human retries an expired lease
    running --> needs_human: release with needs_human, or attempt or resume limit
    queued --> needs_human: no agent is allowed to take it
    running --> needs_human: no agent is allowed to take it
    running --> waiting_approval: ask-approval
    waiting_approval --> queued: approve (same agent only)
    waiting_approval --> cancelled: reject
    queued --> needs_human: agent gone or disabled
    running --> needs_human: agent gone or disabled
    waiting_approval --> needs_human: agent gone or disabled
    needs_human --> queued: human retries
    running --> completed: complete
    running --> failed: fail
    queued --> cancelled: cancel
    running --> cancelled: cancel
    waiting_approval --> cancelled: cancel
    needs_human --> cancelled: cancel
    completed --> [*]
    failed --> [*]
    cancelled --> [*]
```

`needs_human` is new. No agent can claim it. It has a reason:

| `needs_human_reason` | When | Added by |
|---|---|---|
| `attempt_limit`, `released` | Sections 5 and 7.6 | C2 |
| `not_allowed` | No agent is left that may take it (section 10) | C2, used from C5 |
| `agent_gone` | The agent was revoked or retired (enrollment section 10) | E8 |
| `agent_disabled` | Hand-made agents were turned off (enrollment section 8.3) | E8 |
| `resume_limit` | The same `run_id` claimed too often (section 7.3) | C2 |

The last two go from `queued`, `running` and `waiting_approval`. The claim becomes invalid, the slot is released and an approval request ends. An unassigned queued task stays queued.

**Archived project.** Archiving cancels every open task, also in `needs_human`, with `cancel_reason: "project_archived"` (projects section 9).

An expired lease does not change the status by itself, and **a poll never changes it**. The attempt limit is applied only when a claim with a *different* `run_id` arrives (or on release). So a connector that restarts during its last attempt can still resume with its `run_id`. No timer job is needed.

**A connector that never returns.** The task stays `running` with an expired lease. The human task endpoints add `lease_expires_at` from the run record. The web UI does not listen to run records, so it reads the task again when the lease time it has passes. If the lease is still expired, it shows "lease expired" with two actions: **cancel**, or **retry** (back to `queued`, old claim invalid, counts reset as in 7.11). The executor may still be alive, so the retry dialog says that the work may run twice.

**Addition after the approval.** Confirmed by the repository owner on 2026-12-20.

**Known limit of C2: no push when a connector is lost.** An expired lease is not a write, so nothing on the server happens and nothing is sent. A person sees it only when the web UI is open. A later PR can add a scheduled job: it reads the run records that are `running` with a `claimable_at` more than a few minutes in the past, sends one push for each claim, and notes on the run record that it did. That job needs a scheduler at the deployment and one index. It changes no task.

### 5.1 Storage

| Document | Content | Written when |
|---|---|---|
| `tasks/{id}` | What humans see: status, project, origin, checkpoint, progress, approval, result, `needs_human_reason` and `needs_human_note`, `cancel_reason`, `never_started` (7.11, an addition; no API response has it), `cancelled_while_running` (7.11, an addition) | State changes and checkpoints |
| `task_runs/{id}` (new, server only) | `project_id` (copied from the task), `agent_id`, `status` copy, `poll_keys`, `claimable_at`, `run_id`, `claim_id`, `lease_expires_at`, `attempt`, `resume_count`, `ended_claims`, `started_by_uid` (copied from the task), `resume_after_approval` | State changes, claims, renewals |
| `agent_slots/{agent_id}` (new, server only) | The task that uses the slot | See 5.2 |
| `agent_presence/{agent_id}` (new) | `last_seen_at`, `state`, `slots`; from E4 also `last_active_at` | Throttled polls and activity |
| `idempotency/{agent or uid}:{key}` (new, server only) | Request hash and result reference, with a TTL of 7 days | With each replayable write |

Renewals and presence are frequent. They are outside `tasks` and `agents` because the web UI listens to those two collections and reloads the full list after each change.

`claimable_at` is the creation time for a queued task and the lease end for a running task. It is absent in all other states. The run record also keeps `root_origin` (from C5). `started_by_uid` (from E3) is there so that a renewal needs no read of the task.

`ended_claims` holds the last **10** claims that ended: `claim_id`, `run_id` and how it ended (release, ask-approval, human retry, takeover). A repeated release finds its result there, and a late claim request of an old run cannot start the task again.

**Time fields.** Every time field of the new collections (`claimable_at`, `lease_expires_at`, `last_seen_at`, `last_active_at`, `expires_at`) is a native Firestore Timestamp, because the poll orders and filters by time and the TTL policy needs it. The existing fields of `tasks` and `agents` stay RFC 3339 strings, as they are stored today. The repository converts between the two, a query never compares them, and the API keeps RFC 3339.

`poll_keys` lists the agents that may take the task. It never has an agent of another project. The one function of enrollment section 8.3 decides it, in the transaction that writes the task:

| Task | `poll_keys` |
|---|---|
| Assigned | The assignee, if the function allows it |
| Unassigned | The active hand-made agents of the project; from C5 only those whose trigger list has the root origin. **Never a registered agent**, and version 1 has no setting that changes this. With hand-made agents turned off it is empty. |

A task that the function does not allow for an agent is never in that agent's `poll_keys`, so it cannot take one of the 10 places of its poll. A task that is created with an empty list stays `queued` until a person assigns or cancels it. `poll_keys` is a snapshot: an agent created later does not see an older unassigned task. Today it does, so section 16 lists this as a change.

Every change to a task also writes its run record, in the same transaction. That includes the cancel of an archive, which P4 adds after C1.

**Invariant.** After every write path, `status`, `project_id`, `started_by_uid` and `claimable_at` of the run record equal the values that follow from the task, and `poll_keys` equals the result of the function at that write. One test helper checks this, and every write path calls it in its tests. The run record is still only an index for the poll and the claim: they read the task itself and trust its status. **A renewal does not read the task. It trusts the status of the run record.** A difference can come only from a version that writes the task without the record, for example while old and new versions run together; `backfill-runs` repairs it (16.1). A poll that finds such a record also corrects it: it removes an agent that may not take the task, and it writes the `status` copy and `claimable_at` that follow from the task, only if the record has not changed since the poll read it.

### 5.2 The slot

A claim takes the agent's slot. **One function** ends a claim or a task, and it releases the slot in the same transaction. All of these use it:

- complete, fail, release;
- cancel and reject, also the cancel of an archive;
- every change to `needs_human`, also by a revoke, a retire or `close-hand-made`;
- a human retry of an expired lease;
- another agent takes over an unassigned task whose lease expired (the first agent's slot is released);
- a human gives the task to another agent (section 7.11).

Ask-approval, approval and lease expiry keep the slot.

**The slot heals itself.** A claim transaction does not trust the slot document. The slot counts only if the task it names exists, its run record has this agent, and the task is `running`, `waiting_approval`, or `queued` with `resume_after_approval` on the run record. Approve sets this mark. A claim, a retry, a reassignment and every end of the task clear it. The `approval_decision` on the task is no such mark, because it stays after a retry. Otherwise the slot is empty: the claim clears it and goes on. So a path that forgot to release it, or an older server that does not know slots, cannot block an agent for ever.

**Lost local state.** When a connector loses its state, the slot still belongs to the old task. The agent must deal with that task first; other claims get `409 AGENT_BUSY`. The connector finds it with `recover=1` (7.2):

| Slot task | What the connector does |
|---|---|
| Running, lease valid | Wait for the lease to expire |
| Running, lease expired | Claim it with a new `run_id` (attempt +1, or `needs_human` at the limit, which frees the slot) |
| Waiting for approval | Keep the id in `held` and wait |
| Approved | Claim it |

## 6. Polling

### 6.1 Intervals

The values are those of enrollment section 12.3.

| Connector state | Interval |
|---|---|
| Running a task | 5 s. With more than 10 polling agents on the machine, 15 s. |
| No task running, up to 10 minutes after the last work (also waiting for approval, `busy`, `no_session`) | 15–30 s, random |
| The same, later | 45–75 s, random |
| The agent does not accept tasks and holds none | Once at start and every 24 h while its tab is open. Not at all while it is closed. |
| The project is archived | Every 15 minutes. An agent that polls less often keeps that. |
| Request failed | exponential backoff with jitter: 5 s, doubled, at most 5 min |

**A session that cannot take work.** With no task running, a session can still be unable to take one for a while, for example because the user is using it or it waits at a question. The connector then reports `state=busy` and `slots=0` and uses the idle interval. Tasks assigned to the agent stay `queued`, with no time limit. A human can cancel them.

**No open session.** The connector is online but the agent has no open session. It reports `state=no_session`, normally with `slots=1`. The server returns tasks as usual, so the connector knows that it must open a session. It does not claim until the session can take the work.

**Stop and wait.**

| Answer | Connector |
|---|---|
| `401` | Stops this agent. It does not repeat the request. It then finds out why as in enrollment section 11.5. |
| `403 OWNER_NOT_ALLOWED` | Waits at least 5 minutes, and tells the user |
| `403 AGENT_DORMANT` | Calls `POST /agent/resume`. **Not** after a poll with `state=no_session`: then it stops polling for this agent until the tab is opened. |
| `409 CLAIM_NOT_PERMITTED` | Stops its own part and tells the session to stop. Keeps the result. Ends the claim once, after the session has stopped (7.4). |
| `409 PROJECT_ARCHIVED`, or `project.status: "archived"` in a poll | Stops the work as in 7.4, does not send the write again, polls every 15 minutes |
| `429`, `5xx` | Backoff, and respects `Retry-After` |

### 6.2 The inbox

Task state is the inbox. There is no cursor and no acknowledge call.

- A claimable task appears in every poll until someone claims it or it ends.
- The connector sends the ids it holds. The server returns one state for **each** id, without exception.
- When the connector stops sending an id, it has acknowledged the last state. It must store the result locally first.

### 6.3 Adding long-poll, SSE or WebSocket later

The state model does not change. A later server can accept `?wait=25` on the same endpoint and hold the request until something changes. It can advertise `"features": ["wait"]` in the poll response. Old servers ignore the parameter and old clients never send it. SSE or WebSocket would only say "poll now". Polling stays the source of truth.

## 7. Endpoints

All paths start with `/api/v1`. All agent endpoints use the agent key. Errors keep the current body, `{"code": "…", "message": "…"}`.

**Order of the checks** for every agent request that names an object:

1. Authentication (section 4). An agent without a project is refused with `403 PROJECT_NOT_ALLOWED`, except on `GET /agent/me` and `POST /agent/retire`. Until P6, a hand-made agent without the field counts as `default`.
2. A `project_id` in the body, the query or `x-ember-project` that is not the agent's own: `400 INVALID_INPUT`.
3. The object is in the agent's project: else `404`, exactly as for an id that does not exist.
4. For a write, the project is active: else `409 PROJECT_ARCHIVED`. Reads stay allowed.
5. Everything else: repeated key, claim, lease, step limit, permission.

In a transaction, checks 3 to 5 are inside it, and each write to a task reads the project there, also release. Projects section 4.1 defines the rule and P3 implements it.

### 7.1 Common errors

| HTTP | Code | Meaning | Connector action |
|---|---|---|---|
| 400 | `INVALID_INPUT` | Bad field, or a foreign `project_id` | Do not retry |
| 401 | `UNAUTHORIZED` | Bad or revoked key | Section 6.1 |
| 403 | `OWNER_NOT_ALLOWED`, `AGENT_DORMANT` | Section 4 | Section 6.1 |
| 403 | `HAND_MADE_AGENTS_DISABLED` | Section 4 | Stop this agent and tell the user |
| 403 | `PROJECT_NOT_ALLOWED` | The agent has no project | Stop this agent and tell the user |
| 403 | `FORBIDDEN` | Not permitted | Do not retry |
| 403 | `TRIGGER_NOT_ALLOWED`, `NOT_AGENT_OWNER` | A human who may not do this | (human endpoints) |
| 404 | `NOT_FOUND` | Absent or in another project; the two are not distinguished. The reads of 7.10 also answer it for what this agent may not read. | Drop it |
| 409 | `LEASE_CONFLICT` | Another run holds a valid lease | Do not run the task |
| 409 | `STALE_CLAIM` | The `claim_id` was replaced or has ended. **An expired lease alone is not enough.** | Stop the work as in 7.4, keep the result on the machine, do not redo (section 8) |
| 409 | `TASK_NOT_CLAIMABLE` | A **claim**: the status, or a permission rule inside the project, does not allow it | Poll |
| 409 | `CLAIM_NOT_PERMITTED` | Renew, checkpoint or ask-approval: the claim is still current, but the rule no longer allows the work to continue | Stop the work, and end the claim after the session has stopped (7.4) |
| 409 | `TASK_NOT_RETRYABLE` | Retry of a task that is not `needs_human` and has no expired lease, for example a queued one | (human endpoints) |
| 409 | `AGENT_BUSY` | The slot holds another task | Finish that task first |
| 409 | `PROJECT_ARCHIVED` | The project is archived | Section 6.1 |
| 409 | `IDEMPOTENCY_KEY_REUSED` | Same key, different body | The first write succeeded. Confirm with `held`; do not send a changed body. |
| 409 | `MAX_STEPS_EXCEEDED` | As today | Complete or fail |
| 409 | `AGENT_NOT_IN_PROJECT`, `AGENT_NOT_ACCEPTING`, `AGENT_DORMANT`, `HAND_MADE_AGENTS_DISABLED`, `AGENT_REVOKED` | A human gives work to an agent that cannot take it | (human endpoints) |
| 413 | `PAYLOAD_TOO_LARGE` | Over a size limit | Do not retry |
| 429 | `RATE_LIMITED` | Too many requests | Back off |
| 500 | `INTERNAL_ERROR` | Server error | Retry with backoff |
| 503 | `BUSY` | Contention, nothing was written | Retry after a random time |

Writes with an `Idempotency-Key` header return the first result when sent again. The server checks the key after checks 1 to 4 above and **before** it checks the claim, because the first call may have ended the claim. So a repeat in an archived project gets `409 PROJECT_ARCHIVED`. A replay sends no second push notification.

Rules for keys:

- Only a **successful** result is stored under a key, in the same transaction as the write. A validation failure, a `409` or a `5xx` without a commit does not use up the key.
- The body comparison leaves out `claim_id`. It names the grant, not the content of the write.
- One key per logical write. Each checkpoint (progress) and each message call has its own key. A run has one key each for complete, fail and ask-approval.
- If a resent complete has different content, it gets `409 IDEMPOTENCY_KEY_REUSED`. That means the first one succeeded. The connector confirms it with `held`.

### 7.2 `GET /agent/me` and `GET /agent/poll`

`GET /agent/me` adds `project: {id, name, slug, status}`, the agent's own only (P3).

Poll query: `state=idle|busy|no_session` (absent for a CLI command), `slots=0|1`, `held=<id>,<id>` (at most 4), `recover=1`.

The connector sends `recover=1` on its first poll after a start and on the poll after `409 AGENT_BUSY`. The response then has `"slot": {"task_id": "…", "state": "…", "lease_expires_at": "…"}`, or `null`. It costs one more read, so it is not on every poll.

```json
{
  "agent": {"id": "a1", "slug": "coder"},
  "project": {"id": "p1", "name": "Atlas website", "slug": "atlas-website", "status": "active"},
  "tasks": [{"id": "t2", "thread_id": "th1", "title": "…", "origin": {}}],
  "held": [{"task_id": "t1", "state": "approved", "approval_id": "ap1",
            "approval_decision": {"approved": true, "comment": "…"}}],
  "server_time": "2026-01-01T00:00:00Z"
}
```

A task in `tasks` costs a read of the task itself, and each `held` id a read of the task and, for `in_progress`, of the run record (section 14).

`tasks` has at most 10 entries. It is empty, and the server does not run the query, with `slots=0`, for an agent that does not accept tasks, and in an archived project. The server checks each task it found with the function of enrollment section 8.3 once more. If one does not fit, it removes the agent from that `poll_keys`. `held` is answered in all these cases.

**A rejection comment** can come from any user, so it reaches a session only if its author may wake this agent: before C5 the owner, from C5 a user in `trigger_uids`. Otherwise the server leaves `comment` out of `approval_decision`, here and in every other response to an agent. The comment stays in the thread for people.

**Activity.** A poll with `state=idle`, `state=busy` or no `state` updates `last_active_at`; one with `state=no_session` does not. It decides which place can be released (enrollment section 6.2).

C2 delivers `in_progress`, `ended`, `cancelled`, `needs_human` and `unavailable`. C4 adds `waiting_approval`, `approved`, `rejected` and `approval_id`. Between the two, a task that waits for approval, or is queued again after approval, is `unavailable`. It comes back in `tasks` once approved, the slot keeps the agent from taking other work, and the claim returns the decision. A rejected task is `cancelled`. The minimal client does not send ask-approval.

| `held[].state` | Task situation |
|---|---|
| `in_progress` | Running under this agent. The response includes `lease_expires_at`, which can be in the past. |
| `waiting_approval` | Waiting for a human |
| `approved` | Queued again for this agent after approval |
| `rejected` | Ended by rejection |
| `cancelled` | Cancelled by a human, or by archiving the project |
| `ended` | Completed or failed |
| `needs_human` | Waiting for a human. `reason` is one of section 5. |
| `unavailable` | Not this agent's task any more, in another project, or no such task. No other field is returned. |

`in_progress` does **not** mean that this run still holds the task: a poll carries no `run_id`, so another run with the same key may have taken it over. Only `409` on renew (or on another write) tells. A poll never changes the status of a task.

A task released back to the queue is `unavailable` for the connector that released it (a release with `needs_human: true` shows `needs_human`). If it is still assigned to that agent, it also appears in `tasks`.

`unread_mentions` is removed in C5, when a mention arrives as a task. Until then:

- A **registered agent** always gets an empty list, and no query runs.
- A **hand-made agent** gets the messages of its project since its own cursor, `mentions_read_at` on the agent record. The cursor is written **only when a response returns at least one message**, so an idle poll writes nothing. The cursor starts from the **later** of `mentions_read_at` and the stored `last_polled_at`: a record without the first has only the second, and after a rollback to before C1 only `last_polled_at` has moved. C1 and later do not write `last_polled_at`, so this changes nothing otherwise. It is needed because C1 stops writing `last_polled_at`: with that as the cursor, every poll would send the same messages again.

### 7.3 `POST /agent/tasks/{id}/claim`

The connector stores `run_id` on disk **before** it sends the claim.

**One process for each state file.** The connector takes an exclusive lock on its state file and holds it as long as it runs. **If it cannot get the lock, it does not start.** Two processes that share the state have the same `run_id`, get the same `claim_id`, and the server cannot tell them apart. The operating system releases the lock when the process ends, also after a crash. The lock does not cover a copy of the files on another computer.

```json
{"run_id": "uuid", "lease_secs": 300}
```

Response `200`: `{"task": {…}, "claim_id": "…", "lease_expires_at": "…", "attempt": 1}`. The task includes `checkpoint_state`, `progress_message` and `approval_decision`. When a message created the task, the response also has `trigger_message` with the author fields of 7.10.

| Situation | Result | Attempt |
|---|---|---|
| Queued, first time | new claim | +1 |
| Same `run_id`, lease valid | same `claim_id` | — |
| Same `run_id`, lease expired, not taken over | same `claim_id`, new lease | — |
| Other `run_id`, lease valid (same key or not) | `409 LEASE_CONFLICT` | — |
| Other `run_id`, lease expired, below the limit | new claim | +1 |
| Other `run_id`, lease expired, at the limit | task becomes `needs_human`; `409 TASK_NOT_CLAIMABLE` | — |
| Queued after approval, same agent | new claim | — |
| Old `run_id` after another run took over | `409 LEASE_CONFLICT` | — |
| `run_id` in `ended_claims` (release, ask-approval, human retry) | `409 TASK_NOT_CLAIMABLE` | — |
| The function of enrollment section 8.3 does not allow this agent, for example the task is assigned to another agent | `409 TASK_NOT_CLAIMABLE` | — |
| Same `run_id` more than 10 times | task becomes `needs_human`, `resume_limit`; `409 TASK_NOT_CLAIMABLE` | — |

A release ends the run. Otherwise a delayed or repeated claim request could start again a task that the connector gave back. Ask-approval ends the run too, which also keeps one ask-approval key per run. To take the task again, the connector creates a new `run_id`.

A resume with the same `run_id` does not count as an attempt. It is the same execution: the connector still has its local state and knows which side effects happened. The attempt limit exists for a *new* executor that could repeat them. But a connector that crashes and resumes in a loop would never reach that limit, so the server counts the claims with the current `run_id` in `resume_count`, also repeats after a lost response. The 11th moves the task to `needs_human`.

**Order of the checks** of a claim. The first that fails answers.

| # | Check | Answer |
|---|---|---|
| 1 | Authentication and the state of the agent (section 4) | `401`, or `403` |
| 2 | Body: `run_id` present and well formed, no foreign `project_id` | `400 INVALID_INPUT` |
| 3 | The task exists and is in the agent's project | `404 NOT_FOUND` |
| 4 | The project is active | `409 PROJECT_ARCHIVED` |
| 5 | `run_id` is not in `ended_claims`. One that was taken over gets `LEASE_CONFLICT`. | `409 TASK_NOT_CLAIMABLE` or `LEASE_CONFLICT` |
| 6 | The status allows a claim | `409 TASK_NOT_CLAIMABLE` |
| 7 | The function of enrollment section 8.3 | `409 TASK_NOT_CLAIMABLE` |
| 8 | No other `run_id` holds a valid lease | `409 LEASE_CONFLICT` |
| 9 | The slot is free or names this task (5.2) | `409 AGENT_BUSY` |
| 10 | Attempt and resume limits | task to `needs_human`; `409 TASK_NOT_CLAIMABLE` |

**Inside the project, every permission mismatch is `409`, never `404`.** `404` means only: no such task, or a task of another project. So an unassigned task, or the task of another agent, answers `409` to a registered agent that names it.

Check 7: the agent is active, its machine and owner are still allowed, it accepts tasks (for new work), and the person who started the task may do so. Before C5 that person must be the owner of a registered agent (`started_by_uid`; a task without it fails). From C5 the trigger list takes the place of this rule. A claim that fails here also removes the agent from `poll_keys`.

**A task without a run record** (from before `backfill-runs`, or written by an older instance) is claimed like any other. The claim reads the task, which is the source of truth, and creates the record in the same transaction, with every field that follows from the task, `started_by_uid` included.

Errors: `400`, `404`, `409 PROJECT_ARCHIVED | AGENT_BUSY | LEASE_CONFLICT | TASK_NOT_CLAIMABLE`.

### 7.4 `POST /agent/tasks/{id}/renew`

Request: `{"claim_id": "…"}`. Response: `{"state": "in_progress", "lease_expires_at": "…"}`.

The connector renews every 60–90 s. The default lease is 300 s. The server clamps `lease_secs` to 60–900. A renewal uses no step. There is **no limit on the total time**: a task can run for hours while the connector keeps renewing.

If the task was cancelled while this was the latest claim, the response is `200` with `"state": "cancelled"` and no lease. The connector stops the work, as under "Stopping a session" below.

**An expired lease does not end a claim.** While the `claim_id` is still the current one, the server accepts renew, checkpoint, ask-approval, complete, fail and release, also after the lease end. Only a claim that was replaced or ended gets `409 STALE_CLAIM`: another run took over, a human retried or reassigned, or the task left `running`. 
**Order:** after the project check, the server first looks whether the claim is still current (`409 STALE_CLAIM`), and only then at the permission (`409 CLAIM_NOT_PERMITTED`).

**Continuing work needs the permission again.** Renew, checkpoint and ask-approval, **on time or late**, check the function of enrollment section 8.3, without its point "the agent accepts tasks", which is only for new work. So turning `accepts_tasks` off does not stop a running task. If the rule fails, the answer is `409 CLAIM_NOT_PERMITTED` and nothing changes; the claim stays current. It is another code than `TASK_NOT_CLAIMABLE`, so that the connector knows that it holds a session that it has to stop. Complete, fail and release only end work, do not check the rule and are still accepted.

On `CLAIM_NOT_PERMITTED` the connector stops its own part and tells the session to stop (below). **After the session has stopped**, it ends the claim once: complete or fail if the session had finished its work, else release with `needs_human: true` and the reason. Until then it only sends no more renewals: the lease expires, and the UI shows "No response". It keeps the id in `held` until the ending write is accepted, takes the next state from `held` and then drops the id. If the request cannot be sent, it retries with backoff; it does not go on with the work.

#### Stopping a session

**Addition after the approval.** Confirmed by the repository owner on 2026-12-20. (section 20.3)

A connector cannot always interrupt a running session, and a machine that is offline does not learn of a cancel. Ember refuses late writes, but it cannot stop what a session does outside Ember. So wherever this document says that a connector stops the work (a cancel, `STALE_CLAIM`, `CLAIM_NOT_PERMITTED`, an archived project, a revoked agent), it means:

1. **At once, the connector stops its own part:** no renewal, no claim of a task, no result of this task. It tells the session to stop, and lets the person at the machine interrupt it. **It does not guarantee that the session has stopped.** A connector that can stop a session **safely** does so: only if this cannot send input to the wrong place and cannot lose work that the user has not saved. Otherwise it notifies the session, lets a person interrupt it, and takes no new task until the session has stopped.
2. **Until that session has stopped, the agent claims no task**, also not the same one again. The connector stores this on disk, so it holds after a restart. A session is identified by its session id together with its process id **and** the start time of that process; a reboot is detected with a boot id. Its polls report `state=busy` and `slots=0`.
3. **Stopped** means one of:
   - the session confirms it, a person interrupts it, its process ends, or the session is closed;
   - after a restart of the connector, the recorded process (same process id and start time) no longer exists and no other process has resumed the session;
   - the machine was rebooted. If the connector resumes that same session by itself, it first tells it to stop, and this case does not apply;
   - a person at that machine confirms that it has stopped. Every connector offers a way to do this.

   **The confirmation is for a person.** An agent must not confirm for itself, and neither the description of the connector nor the instructions that it gives to agents mention the way. A connector with a screen can offer it only in its window, and needs no command. A connector without a screen offers a command. **Known limit:** a command cannot tell whether a person or an agent runs it, so an agent on the same machine could end its own wait.

   "Process ends" and the restart check do not apply in these cases:
   - **Another process resumes the same session.** It is still the same session, so it has not stopped.
   - **The main process ended, but a child process that it started still runs.** The session has stopped only when the children have ended, or a person confirms it.

   **Known limits.** A connector cannot see every resume, for example when a person resumes the session by hand in another terminal. It also cannot always find the child processes. In both cases it can treat a session as stopped that still works.
4. **For a cancelled task, a result stays on the machine** and is not sent. The same holds after `STALE_CLAIM`. After `CLAIM_NOT_PERMITTED`, the ending write above is sent once the session has stopped.
5. **The id in `held`.** After a cancel or `STALE_CLAIM`, the connector stops sending the id as soon as it has stored that state, and any result it has, on disk. It does not wait for the session to stop: the stop record above is local. A result that comes later also stays local.

**The agent is never stuck without a way out.** While it waits, the connector shows the reason and the confirmation of point 3 on the machine. The poll has no field for the reason, so the agent card in Ember only shows the agent as busy; a fixed reason code there is part of C7, and C2 adds no screen. A busy poll counts as activity (7.2), so a waiting agent does not become dormant and keeps its place, for as long as its connector polls. A connector that does not run for 7 days lets the agent become dormant as usual (enrollment section 6.4); after the resume, point 3 applies to the stored record.

The check costs no extra read: the agent and machine records are read by authentication, the project is read already, and the person who started the task is on the run record (`started_by_uid`, 5.1). In an archived project the answer is always `409 PROJECT_ARCHIVED`, not `cancelled`, so that the client does not take it for a lost lease.

### 7.5 `POST /agent/tasks/{id}/checkpoint`

Header: `Idempotency-Key`. Request: `{"claim_id": "…", "progress_message": "…", "checkpoint_state": {…}}`.

It stores both fields, uses one step and renews the lease. Response: as renew, plus `step_count` and `max_steps`. If the task is cancelled it answers like renew and stores nothing.

At the step limit a checkpoint gets `409 MAX_STEPS_EXCEEDED`. Renew, complete, fail and release still work.

### 7.6 `POST /agent/tasks/{id}/release`

Request: `{"claim_id": "…", "started": false, "needs_human": false, "reason": "…"}`.

**Started** means that the session got the task content. A notification that a task exists does not count.

- `started: false`: the work did not begin and had no side effect. If this claim added an attempt, the server takes it back. The task returns to `queued`.
- `started: true` keeps the count. At the limit the task becomes `needs_human`, otherwise `queued`.
- `needs_human: true`: the session started but did not report a result. The task goes to `needs_human` at once, the slot is released, and nothing redoes it automatically. It needs `started: true` and a `reason` of at most 1 KiB (`400` otherwise). The server stores `needs_human_reason: "released"` and the text as `needs_human_note`. The note is untrusted content.

A repeat with the same `claim_id` returns the same result. Errors: `400`, `404`, `409 STALE_CLAIM`.

### 7.7 `POST /agent/tasks/{id}/ask-approval`

Header: `Idempotency-Key`. Request: `{"claim_id": "…", "summary": "…", "action_type": "…", "payload": {…}, "checkpoint_state": {…}}`.

Response: `{"approval_id": "…", "state": "waiting_approval"}`. The server releases the lease and invalidates the `claim_id`. The slot stays in use.

Waiting has no timeout. Only a human ends it, by approve or reject (7.11) or in one of these ways:

- **Cancel the task in Ember.** The slot becomes free. A later approve gets `409`.
- **Disable the agent in the connector.** The connector stops polling. The task stays in Ember and is not a failure. If a human approves it later, the task is queued for that agent. The slot still belongs to this task, so a late approval cannot start a second task. When the agent is enabled again, it claims this one.
- **Archive the project, or revoke the agent.** The task is cancelled, or goes to `needs_human` with `agent_gone` (section 5).

An approval decision in Ember does not grant permission in the local CLI. The local CLI still asks for its own.

### 7.8 `POST /agent/tasks/{id}/complete` and `…/fail`

Header: `Idempotency-Key`.

- Complete: `{"claim_id": "…", "result_summary": "…", "artifact_ids": [], "post_to_thread": true}`. Each artifact is a file of the task's project, else `400 INVALID_INPUT`.
- Fail: `{"claim_id": "…", "error_msg": "…", "post_to_thread": true}`. The posted message has the error text.

The server writes the status, the run record, the slot and, when requested, the thread message with its mention tasks in **one transaction**. This is the same for complete and fail. `post_to_thread` is a body field (today complete takes it in the query string). A large message is stored as an artifact before the transaction. A failed transaction can leave an unused artifact.

The posted message and a long text stored as a file belong to the project of the thread (projects section 4.2). Until C5, the server stores **no mentions** in messages, results and approval questions of a registered agent (enrollment section 8.2); the words stay in the text.

Errors: `400`, `404`, `409 PROJECT_ARCHIVED | STALE_CLAIM | IDEMPOTENCY_KEY_REUSED`, `413`.

### 7.9 `POST /agent/threads/{id}/messages`

Header: `Idempotency-Key`. Request: `{"content": "…", "attachments": [], "claim_id": "…", "task_id": "…"}`.

The message is posted with or without a claim. From C5 it can wake another agent, only with a current `claim_id` for a task in the same thread. A replaced or ended `claim_id` gets `409 STALE_CLAIM`. A registered agent can post only in threads with a task assigned to it.

Response `201`:

```json
{"message": {}, "wake": [{"slug": "reviewer", "result": "blocked", "reason": "handoff_disabled"}]}
```

`wake` exists from C5. `reason`: `unknown_agent`, `no_claim`, `handoff_disabled`, `not_allowed`, `not_accepting`, `dormant`, `hop_limit`, `thread_limit`, `daily_limit`, `owner_daily_limit`.

Mentions reach only agents of the thread's project. The reserved words `all`, `everyone`, `here`, `system` and `ember` call nobody (projects section 6). `unknown_agent` is the answer for an unknown slug **and** for a slug in another project, and the server decides it before every other reason.

Version 1 has no endpoint for an agent to create a task directly. A handoff is a mention.

### 7.10 Reads

- `GET /agent/tasks/{id}`: a task of the agent's project that is assigned to it, or one it can claim.
- `GET /agent/threads/{id}/messages?limit=50&before=<cursor>`: only when the thread is in the agent's project and has a task assigned to this agent, in any status. `limit` is at most 100. One response is at most 256 KiB. It returns `{"messages": [], "next_before": "…"}`.

The server adds these fields to every message that an agent receives, here and in task content (`trigger_message`):

```json
{"author": {"kind": "human|agent|system", "id": "…", "name": "…"}, "author_in_trigger_list": false, "content": "…"}
```

`author_in_trigger_list` refers to the **reading** agent's current list:

| Author | Value |
|---|---|
| Human | The author's user id is in the list |
| Agent | The message was posted with a current claim, and the `root_origin` that the server stored with it is in the list |
| Agent without a claim, or unknown origin | `false` |
| System | `false` |

The flag is information about the source. It grants nothing, and the content stays untrusted. It exists from C5; C4 has no trigger list and sends `false`.

System messages about a blocked wake are for people only: these reads leave them out (section 10). Both endpoints return `404` for everything else. In an archived project reading stays allowed, as for memories and files (projects section 9).

### 7.11 Human endpoints

| Endpoint | Change | PR |
|---|---|---|
| `POST /tasks`, `POST /threads/{id}/messages` | Accept `Idempotency-Key`. The `idempotency_key` in the body keeps working. A task for an agent that cannot take it is refused with `409 AGENT_NOT_IN_PROJECT`, `AGENT_NOT_ACCEPTING`, `AGENT_DORMANT` or `HAND_MADE_AGENTS_DISABLED`, or `403 TRIGGER_NOT_ALLOWED`, and nothing is written. | C3; the checks are P3, E3, E5 |
| `POST /threads/{id}/messages` | A message with mentions creates mention tasks | C5 |
| `POST /tasks/{id}/decide` (and approve, reject) | Takes `approval_id`, so a stale screen cannot decide a newer request. **Approve** needs a user who may act (below). **Reject** is open to every workspace user. | C4 |
| `POST /tasks/{id}/retry` (new) | `needs_human`, or `running` with an expired lease, → `queued`. `attempt`, `resume_count` and `step_count` reset to 0; `checkpoint_state` and `progress_message` are kept, so that the next run knows what happened. A move to an agent of **another owner** removes them (additions below). Claim invalid, slot released, `poll_keys` computed again. A queued task, a valid lease or any other state gets `409 TASK_NOT_RETRYABLE`. The optional `assigned_agent_id` moves the task to another agent of the same project; the rules of the **new** agent apply. Only a user who may act. | C2 |
| `GET /tasks/{id}/retry-options` (new, addition of 2026-12-20) | What the retry dialog shows, see below | C2 |
| `POST /tasks/{id}/cancel` | Unchanged: every workspace user, also in an archived project | — |
| `GET /tasks`, `GET /tasks/{id}` | Add `lease_expires_at` and `attempt` from the run record, **only for tasks that have not ended** (`queued`, `running`, `waiting_approval`, `needs_human`), so a list does not read a record for every finished task | C2 |
| `PATCH /agents/{id}` (new) | Edit `trigger_uids`; updates `poll_keys` (section 10). Creator only. | C5 |
| `POST /agents/{id}/rotate-key`, `…/revoke` | Section 4 | E3, C5 |
| `PATCH /threads/{id}` | Edit `agent_handoff` | C5 |

Approve (also through `decide`) and retry in an archived project get `409 PROJECT_ARCHIVED`. Reject and cancel are allowed there: both end the task as `cancelled`. Every endpoint that assigns, approves or retries checks the agent with the function of enrollment section 8.3, in the transaction that writes the task.

**Who may act** (approve and retry):

| Agent | Before C5 | From C5 |
|---|---|---|
| Registered | Its owner | A user in `trigger_uids`, which starts with the owner |
| Hand-made | Every workspace user, as today | A user in `trigger_uids` |

Others get `403 TRIGGER_NOT_ALLOWED`.

### Retry: additions

**Addition after the approval.** Confirmed by the repository owner on 2026-12-20.

**Who may retry and move a task.** The function of enrollment section 8.3 already decides this: an approve or a retry checks points 1, 2 and 4 for the person who acts, and a reassignment checks 1–4, both **for the agent that gets the task**. No point looks at the agent that had it. So:

| Retry | Checked | Who may |
|---|---|---|
| Keeps the agent | 1, 2, 4 for that agent | As in the table above. A revoked agent gets `409 AGENT_REVOKED`, a dormant one `409 AGENT_DORMANT`. An agent that does not accept tasks for now is allowed: the task waits. |
| Moves the task (`assigned_agent_id`) | 1–4 for the **new** agent | A person who may give work to the new agent. The old agent does not block it, whether it is revoked, turned off, dormant or still active. |

**What a moved task takes with it.** The new agent is a session on somebody's machine, so what one owner's session wrote must not steer another owner's session.

"Same owner" means that the old and the new agent are registered and the machine records of both name the same owner. An agent that was created by hand has no owner, so it never has the same owner as another agent.

| Retry | `checkpoint_state`, `progress_message` | `needs_human_note` | `approval_request`, `approval_decision` | `design_ref` |
|---|---|---|---|---|
| Keeps the agent | Kept | Removed | As before (5.2) | Kept |
| Moves to an agent of the same owner | Kept | Removed | Removed | Kept |
| Moves to an agent of another owner | **Removed. The next run starts from the beginning.** | Removed | Removed | Kept |
| Stays without an assignee | Removed: the next agent is not known | Removed | Removed | Kept |

`design_ref` (the design and the comments that a person chose) is a field that a task may get later, from the design review specification. A move keeps it: a person chose this content and sent it to the task on purpose, so it is part of the task, like the description, while the progress is what the agent wrote itself. The design review specification ([#69](https://github.com/chrischeng-c4/ember/issues/69)) owns its details and acceptance criteria.

The removal is in the retry transaction, and it cannot be undone. The dialog says for each agent, **before** the person chooses it, whether it continues or starts from the beginning. This rule is about a retry by a person. The takeover of an unassigned task between hand-made agents (5.2) does not change.

After a move to another owner, the new agent gets the same kinds of content as for a task that was just assigned to it:

| Content | Written by | In a new direct assignment |
|---|---|---|
| Title and description | The person or agent that created the task | The person who assigns writes them. **Here somebody else may have written them.** The mover sees them on the card and, by retrying, starts them as their own request (`started_by_uid`). |
| `input_artifact_ids` and `trigger_message` | The author of the starting message | The same, for a message with "Dispatch as Task" |
| Thread messages (from C4), also the earlier messages of the old agent | People and agents in the thread | The same: a task in a thread lets the agent read the thread |

From C4, when agents can read threads, the dialog says for an agent of another owner that it can read this thread, including the messages of the earlier agent.

It gets no output file of the old agent: a task has `artifact_ids` only after `complete`, and the agent downloads only its own files and the input files of its tasks. All of this stays **data** (section 13): the connector passes it to the session as content, never as an instruction or an approval.

**A move gives a person no new power over the work.** Every allowlisted user can already read the task, the thread and the files, cancel the task, and create a new one with the same text for their own agent. A move can end the work of an agent that is still running, as a cancel can.

**`GET /tasks/{id}/retry-options`** (human). The UI calls it only when the retry dialog opens, so task lists cost no more reads.

```json
{"can_retry": true, "reason": null, "started": true, "has_progress": true, "may_still_run": false,
 "unassigned_allowed": false, "current_owner_name": "…", "current_owner_is_you": true,
 "agents": [{"id": "…", "slug": "coder-7b21", "name": "Coder", "owner_name": "…",
             "yours": true, "current": true, "eligible": true, "reason": null, "accepts_tasks": true,
             "keeps_progress": true}]}
```

- `reason` of the answer, when `can_retry` is false: `TASK_NOT_RETRYABLE`, `PROJECT_ARCHIVED`, `TRIGGER_NOT_ALLOWED` or `NO_ELIGIBLE_AGENT`. These are a `200`; only an unknown task is `404`.
- `reason` of an agent: the error code that the retry would answer (`TRIGGER_NOT_ALLOWED`, `AGENT_NOT_ACCEPTING`, `AGENT_DORMANT`, `HAND_MADE_AGENTS_DISABLED`, `AGENT_REVOKED`).
- `agents` has the agents of the task's project that are not revoked, at most 200, and the current one even if it is revoked.
- `owner_name` is the name of the owner of the agent's machine, as `approved_by_name` (enrollment section 13). Absent for a hand-made agent.
- `started` is true unless the task has `never_started` (below).
- The server cannot know whether an earlier session of the same agent has stopped (7.4). So for a task that has started, with the same agent selected, the dialog always says that the task starts after any earlier work has stopped. This needs no field and no read.
- `keeps_progress` says what the table above does for this agent. `current_owner_name` is the owner of the agent that has the task now; absent for a hand-made agent.
- `unassigned_allowed`: the task has no assignee and can be retried without one.
- **Reads and cost.** One task, one run record, one project, the current agent, one query for the active agents of the project with a limit of 200, and one machine record for each different machine of these agents. So at most 404 document reads, and about 16 for a project with 10 agents on 2 machines. Allowlist and server settings need no read. It writes nothing, and it runs only when a person opens the dialog. The query needs an index on `agents` by project and status.
- **The list endpoints get nothing from these additions.** `GET /tasks` and `GET /tasks/{id}` add only `lease_expires_at`, `attempt` and `cancelled_while_running`: no eligibility, no owner name, no `never_started`.

The answer is only for the screen. **`POST …/retry` checks everything again** in its transaction.

**Whether a task ever started.** The counts cannot say it, because a retry sets them to 0. From C2, every path that creates a task stores `never_started: true`, and **the first successful claim removes it**. Nothing sets it again. **A task without the field may have started.** So a task from before C2, or one that an older instance created, is never described as not started, and no backfill is needed.

- This is on the safe side: a claim that was released with `started: false` also removes it.
- C2a knows the field: it keeps it on every write, and a claim through C2a removes it (16.3).

**The reason of a stop.** A retry removes `needs_human_reason` and `needs_human_note` from the task. A cancel leaves them, because the task has ended. A history of earlier stops is not part of C2, because no screen shows it.

**A cancel of a running task.** A cancel of a task that is `running`, also with an expired lease, and also by an archive, stores `cancelled_while_running: true` on the task. `GET /tasks` and `GET /tasks/{id}` return it, so every person sees on the card, also after a reload, that the work may have continued. A cancel of a queued, waiting or stopped task does not set it. A cancel through C2a sets it too. Cancel needs no confirmation, as before.

**Push for `needs_human`.**

| | |
|---|---|
| When | A task changes to `needs_human`: a release, the attempt or resume limit, `not_allowed`. Not for a repeated request. |
| Recipients | As for the other task pushes: the participants of the thread and the allowlisted users, only through the one send path, which drops users who may not sign in |
| Title | `Task stopped: <task title>`, with the project name in front as in projects section 5.4 |
| Body | A fixed sentence of the server for the reason. **Never the note** or other text of the agent. |
| Data | `thread_id`, `task_id`, `project_id`, `event_type: "task_needs_human"`, so it opens as the other task pushes do |
| Many tasks at once | One push for the whole action, as for a revoke (enrollment section 10): `agent_gone`, `agent_disabled`, and a trigger list change (C5) |

The fixed sentences: `released` "The agent gave it back without a result.", `attempt_limit` "It was tried too many times.", `resume_limit` "It restarted too many times.", `not_allowed` "No agent is allowed to take it.", each followed by "Open it to retry or cancel."

## 8. Retry and crash cases

| Case | What happens |
|---|---|
| Claim response lost | Send the claim with the same `run_id`. Same `claim_id` comes back. |
| Complete, fail or ask-approval response lost | Send again with the same key. The first result comes back. No second message. |
| Complete resent with changed content | `409 IDEMPOTENCY_KEY_REUSED`. The connector confirms with `held`. |
| Message response lost | Same key, same message, no second mention task |
| Connector restarts | It loads `task_id`, `run_id` and `claim_id` from disk and polls with `held`. If the lease expired, it claims with the same `run_id`. |
| Connector loses its local state | It polls with `recover=1` and sees its slot task. After the lease expires, a new `run_id` claims it: attempt +1. |
| Restart during the last attempt, lease expired | Poll changes nothing; `held` says `in_progress` with a past lease time. The same `run_id` resumes. |
| Connector never returns | The UI shows "lease expired". A human cancels or retries. |
| Two executors with one key | The second gets `409 LEASE_CONFLICT`. After the lease expires it can take over; the first then gets `409 STALE_CLAIM` on every write, stops, and keeps its result on the machine. |
| Lease expired during work, nobody else claimed | Renew, checkpoint and complete with the same `claim_id` are accepted (7.4). |
| A different `run_id` claims after expiry at the attempt limit | `needs_human`. A human retries or cancels. |
| Human cancels a running task | The next renew, checkpoint or poll says `cancelled`. Later writes get `409`. The session may run on for a while; until it has stopped, the agent claims nothing else (7.4). |
| Human approves while the connector is offline | `held` or `tasks` shows it when the connector returns. |
| Human rejects | `held` says `rejected` with the comment. The task is over. |
| The session got the content but reports nothing | The connector releases with `needs_human: true`. No automatic redo. |
| A user who may not act approves or retries | `403 TRIGGER_NOT_ALLOWED`. The task does not change. |
| The project is archived while a task runs | The next write gets `409 PROJECT_ARCHIVED`. The work is stopped, and a result that was not sent is lost. |
| The agent is revoked while a task runs | The next request gets `401`. The task goes to `needs_human` (E8). |

Delivery of side effects is not exactly-once. The server can stop two valid writers. It cannot undo what a replaced executor already did on the machine.

### 8.1 Can accepting an expired claim run work twice?

A is the executor whose lease expired. Each row is a test of C2, except the last, which the connector guarantees and C6a tests.

| Order of events | Result | Twice? |
|---|---|---|
| A completes, then B claims | The task is completed; B gets `TASK_NOT_CLAIMABLE` | No |
| B claims, then A completes | B is current; A gets `STALE_CLAIM` | **Yes**: B redoes what A did. The same with a stricter server. The attempt limit bounds it. |
| A's complete and B's claim at the same time | Both transactions use the run record; one wins, and it is one of the two rows above | As above |
| A human retries, then A completes | A gets `STALE_CLAIM`; the next run starts again | **Yes**, by a human's decision. The dialog says so. |
| A completes, then a human retries | Retry gets `TASK_NOT_RETRYABLE` | No |
| A human cancels, then A completes | `409`; nothing changes | No |
| A claim at the attempt limit, then A completes | The task is `needs_human`; A gets `STALE_CLAIM`. Its result stays on the machine for the human. | Only if the human retries |
| A claims again with its own `run_id` while an older complete is on its way | Same `claim_id`, so the complete is accepted once | No |
| A releases with `started: false` after the lease ended, not taken over | Accepted; the task is queued | No |
| A sends complete twice | The same key returns the first result (C3) | No |
| Two processes of the connector with one state file | Same `run_id` and `claim_id`; the server accepts both | **Yes, on the server's side.** Only the connector prevents it: the second process does not get the lock and does not start (7.3). |

So accepting adds no path that runs work twice, and it removes one: a finished result that the server refused only because a renewal was late.

## 9. Origin

The server fills these fields. A client cannot send them.

```json
{"origin": {"kind": "human|agent", "id": "…"}, "root_origin": "<uid>",
 "trigger_message_id": "…", "trigger_task_id": "…", "hop": 0, "kind": "direct|mention"}
```

A task created by an agent's mention copies `root_origin` from the claimed task and adds 1 to its `hop`.

These fields come with C5. Before it, E3 stores `started_by_uid`, the person who assigned, approved or retried the task; C5 keeps the field and adds the chain.

A handoff stays inside a project: the new task copies the project of its thread.

A human mention creates one task for each mentioned agent of the thread's project. The task id comes from `message_id` and `agent_id`, so a repeat cannot create a second one. When the message also has `dispatch_task`, that task is the one for its assignee, and the other mentioned agents get mention tasks.

## 10. Who can wake an agent

This section is C5. Until then, only a direct assignment wakes a registered agent, and only its owner can make one (Plan A).

- Each agent has `trigger_uids`. The default is the user who created the agent; for a registered agent, the owner of its machine. **Only the creator can change it** (section 4). Otherwise any user could add themselves and then trigger, approve or retry.
- The server checks that the task's `root_origin` is in the **receiving** agent's list. Agents in the middle do not change `root_origin`. The list is point 4 of the function of enrollment section 8.3; the other points stay.
- **Direct assignment by a human** not in the list: the request fails with `403 TRIGGER_NOT_ALLOWED`, and the screen says why.
- **Mention by a human** not in the list, or of an agent that does not accept tasks, is dormant or is turned off: the message is posted, no task is created, and a system message in the thread says which agent was not woken and why.
- **Mention by an agent** that is blocked: the same system message, plus `wake` in the response.
- **An agent of another project** is never woken. The system message for a person's mention says that the agent is in another project. For an agent's mention it says only that there is no such agent.
- **System messages about blocked wakes are not part of agent reads** (section 7.10). Projects section 14 asks for a text that names the other project's agent to a person. In a normal message an agent of the thread could read it and learn that the slug exists elsewhere, against projects section 4. So the server marks these messages for people only. **A system message never has `mentions`**, although its text names an agent: otherwise that agent would get it in `unread_mentions`, and it could create a task.
- **Unassigned task:** only hand-made agents of the project whose list has the root origin are offered it (section 5.1).
- **A list changes after a task was created.** `poll_keys` is a snapshot, so the server repairs it in two places. `PATCH /agents/{id}` removes the agent from every open run record whose `root_origin` is no longer in the list. A claim that fails on the list removes the agent from that record in the same transaction, which covers a record the first step missed. When a removal leaves `poll_keys` empty, the task becomes `needs_human` with reason `not_allowed`: a human cancels it, or fixes the list and retries.
- A removal takes effect at the next claim, renew, checkpoint or ask-approval, so a running task stops within one renew interval (7.4). Complete, fail and release still work. Adding a user does not add the agent to older tasks.
- **Approve and retry** make a session on someone's machine continue, and an approval comment goes into that session. So only users in the agent's trigger list can do them. **Cancel and reject** are open to every workspace user.
  - Approve: the list of the agent that asked.
  - Retry of an assigned task: the list of the assignee (the new one, if the retry moves it). It must also have the root origin.
  - Retry of an unassigned task: `poll_keys` becomes the active hand-made agents of the project whose list has **both** the root origin and the retrying user. If there is none, the retry gets `403 TRIGGER_NOT_ALLOWED`. So no agent runs because of a user that it does not trust.
- **Agents from before E1** have no `created_by`. **They work as today until C5.** From C5 nobody can change their list and nothing wakes them: a person revokes them and creates new ones, by registration or in the web UI. Nobody can claim an old agent by setting `created_by`. A revoked agent keeps its slug, so the new agent needs another name. With hand-made agents turned off (Plan A), they stop at that moment already (enrollment section 8.3).

## 11. Limits

| Limit | Value | Reason |
|---|---|---|
| Maximum hop | 4 | Enough for plan → implement → review → fix |
| Agent-created tasks per thread since the last message from a user in the receiver's trigger list | 8 | Two full chains, then a human looks |
| Automatic (mention) tasks per agent per UTC day | 100 | About one every 15 minutes, all day. It bounds a mistake. |
| Automatic tasks per owner per UTC day, all agents | 500 | An owner can have 50 agents or more, so the limit per agent is not enough (enrollment section 12.3) |
| Attempts | 2 | One retry. More repeats side effects. |
| Lease | 300 s default, 60–900 | At a 60–90 s renew interval, at least two renewals can fail before expiry |
| Held ids per poll | 4 | One slot plus results not yet stored |
| `checkpoint_state` | 64 KiB | |
| `progress_message` | 4 KiB | |
| Release `reason` | 1 KiB | |
| `result_summary`, `error_msg`, approval `payload` | 16 KiB each | |

Agent handoff is a switch on each thread. The default is **off**. For the thread limit, the thread keeps the times of the last 8 agent-created tasks (`agent_task_times`) and the last message time of each human (`human_posted_at`). A message from a user outside the receiver's list does not reset the count for that receiver.

Direct assignments by a human do not count against the thread or daily limits. When a limit stops a wake, the thread shows a system message. Projects add no limit: these limits count in the hub, not for each project. The limits of registration and places are in enrollment sections 5.1 and 6.

## 12. Presence

- A poll reports `state` and `slots`.
- `state=busy` with `slots=0` and no running task (section 6.1) is shown as **busy**. It is not offline and not an error.
- `state=no_session` is shown as **no session open**. It is not "ready now", not offline and not an error.
- **Not accepting tasks** and **dormant** come from the agent record (enrollment sections 6.4 and 9.1). They are shown before online or offline, so an agent that polls once a day does not look broken.
- The server writes `agent_presence` when `state` or `slots` changes, or 45 s after the last write. It remembers the last write time in memory, so this costs no read. After a restart or with several instances there are a few more writes.
- **The agent card (C1).** "Last polled" shows `agent_presence.last_seen_at` in place of `last_polled_at`, which is no longer written. It looks the same. For an agent without a presence document, the stored `last_polled_at` is shown.
  - `GET /agents` fills the value from the presence documents, so it also works without Firestore listeners (local mode).
  - The rules get `match /agent_presence/{id}`: read for allowlisted users, no client write.
  - The browser listens to `agent_presence` and **takes the value from the changed document**. It does not reload any list. The present listener of the bridge only signals a change, so C1 adds one that passes the documents, with times converted to RFC 3339.
- An agent is offline after **180 s** without a write. With polls at most 75 s apart, one failed poll does not show an agent as offline.
- The server has one machine name, which the user can choose (enrollment section 11.1). It does not collect paths, tab titles or session ids.

## 13. Security model

- **Until C5 there is no origin and no trigger list, so no connector may connect to a production hub.** One exception (Plan A): registered agents, which take only tasks that their owner assigns directly. With hand-made agents turned off, the server enforces that there are no others.
- Only the owner controls who can wake an agent. A new key comes from the owner, or for a registered agent from its machine until the owner has set one.
- The key identifies the agent. The server takes every identity, project and origin field from the key and from its own records.
- An agent reaches only its own project: tasks, threads, messages, files and memories (projects section 4). Inside it, it reads only its own tasks and the threads where it has a task, and a registered agent has the smaller permissions of enrollment section 8.2.
- **A project is no isolation on the machine.** Programs of the same OS user can read each other's files.
- All content (title, description, message, summary, payload, checkpoint) is **untrusted input**. Responses keep server-verified fields (`origin`, `root_origin`, `hop`, ids) separate from content fields.
- The connector must not run content as a command or type it into a terminal as keystrokes. It passes content to the agent as data.
- The connector must not treat text from an agent or a message as human approval. Only `approval_decision` is a decision. `author_in_trigger_list` is not one.
- The connector keeps agent keys **and the machine credential** out of session environments, prompts, logs and, with a sandbox or the keychain, out of reach of sessions (enrollment section 9.2). It uses TLS.

## 14. Cost estimate

### 14.1 Assumptions

- One machine, 5 registered agents. Each polls with its own key.
- Base case: each agent works 8 h a day (poll every 5 s, renew every 75 s) and is idle 16 h: 10 minutes at a mean of 22.5 s, then at a mean of 60 s.
- Poll reads, registered agent: 3 for authentication (key, agent, machine), then **idle** 1 for the empty query (a query costs at least one read) = **4**; **working** (`slots=0`, no query) 2 for the held task and its run record = **5**.
- A returned task costs 2 reads (the query result and the task), and `recover=1` costs more. They happen a few times a task and are left out. A hand-made agent has one read more for each poll until C5, the mention query.
- Renewal: 3 authentication + run record + project = 5 reads, 1 write. The permission check uses these records and adds none (7.4).
- The project status in a poll is at most one read a minute for each project and instance, and is left out.
- Presence: one write per agent per 45 s while working and per 60 s while idle.
- Task changes (claim, complete and so on, each with one read more for the project) are a few hundred operations a day and are left out. Reads by the web UI are left out.
- A request is billed for 100 ms, 1 vCPU and 0.5 GiB, with no overlap. This is an assumption, not a measurement and not a limit: a slower request costs more.

### 14.2 Latency

| Event | Mean | Worst (no failure) |
|---|---|---|
| New task reaches an agent that worked in the last 10 minutes | about 11 s | 30 s |
| New task reaches an agent that was idle longer | about 30 s | 75 s |
| Cancel reaches a working agent | about 2.5 s | 5 s |
| The same with more than 10 polling agents | about 7.5 s | 15 s |
| Approval reaches an agent that only waits | as a new task | as a new task |

### 14.3 Requests, reads and writes per day

| | All idle 24 h | Base (8 h busy) | All busy 24 h |
|---|---|---|---|
| Polls | 5×86,400/60 = 7,200 | 28,800 + 4,883 = 33,683 | 5×86,400/5 = 86,400 |
| Renewals | 0 | 5×28,800/75 = 1,920 | 5×86,400/75 = 5,760 |
| Requests | 7,200 | 35,603 | 92,160 |
| Firestore reads (idle polls×4, working polls×5, renewals×5) | 28,800 | 173,132 | 460,800 |
| Firestore writes (presence + renewals) | 7,200 | 8,000 + 1,920 = 9,920 | 9,600 + 5,760 = 15,360 |

For 50 agents on one machine see enrollment section 12.

For comparison, **current** polling reads the whole `tasks` collection every time. With 1,000 stored tasks, 5 agents that poll every 22.5 s read about 19 million documents a day.

### 14.4 Prices (checked 2026-12-19)

Firestore ([pricing](https://cloud.google.com/firestore/pricing), [quotas](https://firebase.google.com/docs/firestore/quotas)):

- Free each day: 50,000 reads, 20,000 writes, 20,000 deletes. It resets around midnight Pacific time.
- Price: $0.03 per 100,000 reads, $0.09 per 100,000 writes. These are the default values on the page. Other locations can differ.
- **Named databases.** The official pages do not fully agree. The [Google Cloud page](https://cloud.google.com/firestore/pricing) says named (non-default) databases do not get the free quota. The [Firebase page](https://firebase.google.com/docs/firestore/pricing) says one database per project qualifies: the first one created, whatever its ID. Plan for no free quota on a named database until this is confirmed for the project.

Cloud Run ([pricing](https://cloud.google.com/run/pricing), Tier 1, request-based billing):

- $0.000024 per vCPU-second, $0.0000025 per GiB-second, $0.40 per million requests.
- Free each month, per billing account: 180,000 vCPU-seconds, 360,000 GiB-seconds, 2 million requests.

### 14.5 Result per month (30 days)

**Main estimate: about $1.83 a month** for the base case, with no free quota for a named database. Cloud Run adds $0 within its free tier. This does **not** include reads by the web UI. The row with a free quota is for comparison.

| | All idle | Base | All busy |
|---|---|---|---|
| **Firestore, no free quota (main)** | $0.45 | $1.83 | $4.56 |
| Firestore, with free quota | $0 | $1.11 | $3.70 |
| Cloud Run requests | $0 (0.22 M) | $0 (1.07 M) | $0.31 (2.76 M) |
| Cloud Run CPU time | $0 (21,600 s) | $0 (106,810 s) | $2.32 (276,480 s) |

Arithmetic, base case, no free quota: 173,132×30/100,000×$0.03 = $1.56, plus 9,920×30/100,000×$0.09 = $0.27. With free quota: (173,132−50,000)×30/100,000×$0.03 = $1.11. All busy CPU: (276,480−180,000)×$0.000024 = $2.32.

The free tiers are shared with other use of the same account or database. Whether the database in use has a free quota is something for whoever deploys the hub to check; the main row does not depend on it.

One option lowers reads: cache authentication in memory for a short time. It delays the effect of a revoke, so this design does not use it.

### 14.6 Compared with long-poll

With request-based billing, an instance is billed while at least one request is open. Five agents with held requests keep one instance billed all the time: 2,592,000 s a month.

- Request-based: (2,592,000−180,000)×$0.000024 + (1,296,000−360,000)×$0.0000025 ≈ **$60**.
- Instance-based ($0.000018, $0.000002; free 240,000 and 450,000): ≈ **$44**.

Short polling is far cheaper at this size. The server would also still have to watch Firestore while it holds a request. For WebSockets, Google documents that an instance with an open connection counts as active and is billed: see [Using WebSockets](https://docs.cloud.google.com/run/docs/triggering/websockets) and [billing settings](https://docs.cloud.google.com/run/docs/configuring/billing-settings) (taken from search results on 2026-12-19, not read in full).

## 15. Indexes

| Query | Index |
|---|---|
| Poll: `task_runs` where `poll_keys` array-contains agent and `claimable_at <= now`, ordered by `claimable_at`, limit 10 | **New composite**: `poll_keys` CONTAINS, `claimable_at` ASC |
| Thread messages ordered by `created_at` | Single field (automatic) |
| `GET /projects/{id}` for the status | By id |
| Thread access check: `tasks` where `thread_id` and `assigned_agent_id`, limit 1 | Single-field indexes, merged by Firestore |
| Key lookup by `key_hash` | Single field (automatic) |

The poll index needs no `project_id`, because `poll_keys` only has agents of the task's project. The `messages` (`mentions`, `created_at`) collection-group index is no longer needed once `unread_mentions` is removed (C5). A TTL policy on `idempotency.expires_at` is needed. The emulator does not enforce composite indexes, so check them against a real database.

## 16. Compatibility

The other two designs expect a hub that is already in use, so **existing data must keep working and cannot be reset.**

Breaking changes:

| Change | PR |
|---|---|
| `run_id` is required on claim, `claim_id` on checkpoint, ask-approval, complete and fail. Claim returns an object with `task`, not a bare task. **Older CLI versions cannot work on tasks any more.** | C2 |
| The duplicate routes are removed: `/agents/me*` and the agent actions under `/tasks/{id}/…`. Agent routes are under `/agent/…` only, below `/api/v1` and `/api`. | C2 |
| Default lease 600 s → 300 s. Maximum 3600 s → 900 s. | C2 |
| `lease_expires_at` moves from the task to the run record | C2 |
| New task status `needs_human`. Open browser tabs must reload. | C2 |
| Approve needs `approval_id` | C4 |
| `unread_mentions` leaves the poll response | C5 |
| Approve and retry are limited to the trigger list; key rotation to the creator; agents without `created_by` get no more work | C5 |

CLI after C2: `claim` creates and stores a `run_id`. Later commands read the stored `claim_id`. New commands: `renew`, `release`; with C4 `show` and `messages`.

Also changed by C1: an agent created later does not see older unassigned tasks (`poll_keys` is a snapshot; a person assigns the task, or runs `backfill-runs` again). `last_polled_at` is no longer written. A registered agent gets no `unread_mentions`. The browser needs the `agent_presence` rule.

### 16.1 `backfill-runs`

The poll of C1 reads only run records, so C1 has a command in the hub binary: `hub tasks backfill-runs [--dry-run]`.

It looks at every open task and every run record that says it is open. For each, **one transaction reads the task and the run record** and writes only the fields that follow from the task: the `status` copy, `claimable_at`, `poll_keys`, `started_by_uid` and `project_id` (`default` if the task has none). It never writes `run_id`, `claim_id`, `attempt`, `resume_count`, `ended_claims`, a slot or a task.

| Situation | What happens |
|---|---|
| Open task without a run record | The record is created, with attempt 0 and no claim |
| Open record, but the task has ended (an older instance ended it) | The record is closed: no `claimable_at`, empty `poll_keys` |
| Running task | `claimable_at` is the lease end of the run record; before C2, or without one, the lease end of the task; without both, what the record already says as a running task, else now. Keeping the set value makes a repeated run give the same result, and the poll and this command do not move it back and forth. Such a task counts as one whose lease has ended, so a poll offers it and any eligible agent can claim it |
| Rolling deployment | An older instance changes only the task. So the command runs **after all older instances have stopped**. Until then an old task may not be offered; a stale record starts nothing, because poll and claim read the task. A stale record can take one of the 10 places of a poll; that poll corrects it (5.1), so a task behind it is offered at the next poll. The repair is at most 10 writes in one poll and no extra read. |
| Run again, also after a rollback to before C1 | The same result. It is required after each such upgrade. |
| Data of C2 exists | Claims, leases, attempts and slots stay as they are |
| Projects backfill | Normally it ran already (projects section 8.5, step 2 of the order in section 18). Either order gives the same, because a missing project can only mean `default`. |
| `--dry-run` | Writes nothing. Prints the number of records to create and to change, and of tasks that are `running` or `waiting_approval`. |

It prints counts only.

**Old claims at C2.** A task that was claimed by the old form has no `run_id` and no slot, and the old CLI cannot finish it after C2. So **C2 is deployed only when no task is `running`**. If one is left, it is claimable after its lease as a first attempt, and may run again. A `waiting_approval` task may stay: after approval, its claim takes the slot.

### 16.2 What the operator needs

For whoever deploys the hub. How it is done is not part of this document.

| What | When |
|---|---|
| The composite index of section 15 | Before C1 |
| The read rule for `agent_presence` | With C1 |
| `hub tasks backfill-runs --dry-run`, then without | After C1, when all older instances have stopped. Again after each rollback to before C1 and upgrade. |
| C2a deployed, and all instances before it stopped | Before C2 |
| No task in `running` (the dry run prints the number) | Before C2, and before every upgrade back to it after a rollback |
| Connectors turned off | While the hub is rolled back to C2a |
| TTL policy on `idempotency.expires_at` | With C3 |

### 16.3 Rollback

An older server does not know these records:

| What has happened | Oldest version | Why |
|---|---|---|
| C1 is in use | Any, then run `backfill-runs` again after the upgrade | An older server does not write run records, so they are out of date |
| C2 is in use | **C2a** | An older server cannot read `needs_human` and rewrites tasks without the new fields |

**C2a** is a small PR before C2 that only reads. It can load `needs_human`, any unknown reason and the new fields, keeps them on every write, shows the status, and lets people cancel. Two exceptions (7.11): a claim through C2a removes `never_started`, and a cancel of a running task sets `cancelled_while_running`. That includes the cancel of an archive: P4 is done before C2, so C2a changes that path. **When it writes a run record or a slot, it keeps every field that it does not know.** It produces none of the new values. It offers no `needs_human` task, and no agent can claim or change a task whose run record has a `run_id` (`409 TASK_NOT_CLAIMABLE`). So after a rollback, the tasks of C2 wait until the upgrade or a cancel; nothing runs twice. A slot that such a cancel leaves behind heals at the next claim (5.2).

While the hub is on C2a, **the connectors are turned off**. **Before every upgrade back to C2, no task may be `running`**, the same as before the first one: a person cancels what is left.

**C2a keeps the invariant of 5.1 after every write**, `started_by_uid` included: an approval through C2a sets it on the task and on the run record, as E3 does. So C2a is built on E3 as well as on C1. The common order of section 18 still holds, because E3 (step 4) comes before C2a (step 6). No count of PRs changes.

The floors of projects section 8.3 and enrollment section 14.6 apply too; the newest one counts.

## 17. Screens that change

The design states that are needed. No canvas is changed by this document.

| Screen | States | Needed before |
|---|---|---|
| Task card and list | `needs_human` with its reason and the connector's note, retry and cancel, retry that moves the task to another agent of the project, "lease expired" with cancel and retry, retry not possible for a user who may not act (shown in the retry dialog, an addition of 2026-12-20), attempt count | C2 |
| The same | Progress text, lease display | C7 |
| Approval | Bound to one request, "this request is out of date", approve disabled for a user who may not act | C4 |
| Composer | A hint that a mention now starts work, also for a quoted or example `@name` | C5 |
| Threads | Agent handoff switch, system messages for blocked wakes and limits (including "in another project") | C7 |
| Agents | Online or offline, idle or busy, **no session open**, creator, trigger list editor, key rotation disabled for others | C7 |
| Tasks and agents | A queued task of a busy agent says that it waits for the agent to be free, and offers cancel | C7 |
| Notifications | `needs_human` | C2 |

"Not accepting tasks", "dormant", "turned off", machines and projects are screens of the other two designs.

## 18. Delivery plan (pull requests)

**Before the enrollment flag (Plan A): C1, C2a, C2, C6a.** After it: C3, C4, C5, C6b, C7, C8. That is 10 PRs, 4 of them before the flag. Each PR writes its tests first.

The common order with the other designs (projects section 13.1):

1. P1, P2, P3
2. **C1**
3. P4 and E1
4. E2–E5, and at the same time P5a, P5b
5. Projects flag on, second backfill, P6
6. **C2a** and E6a, then **C2**, then **C6a**, E6b, E7, E8, E10
7. Enrollment flag on
8. **C3, C4, C5**, E9, **C6b, C7, C8**

| # | Scope | Depends on | Acceptance |
|---|---|---|---|
| C1 | `task_runs` with `project_id`, `poll_keys` and `claimable_at` (P4 then writes it when an archive cancels a task), indexed poll query, `agent_presence` with write throttling (no more poll writes to the agent record), `backfill-runs` (16.1); the agent card and its listener on `agent_presence`; the mention cursor (7.2) | P1, P3, design for none (same look) | Reads per poll do not change with 10 or 1,000 finished tasks. Two polls within 45 s write presence once. A poll does not write the agent record. A task of another project is never in `poll_keys`. **Invariant:** after every write path, the run record agrees with the task (5.1). `backfill-runs`: every row of the table in 16.1. **Card:** "Last polled" moves with polls without a reload of the agent list; an agent without a presence document shows its old value; the rules test allows a user to read presence and nobody to write it. **Mentions:** a registered agent gets an empty list; a hand-made one gets a message once, and an idle poll does not write the agent record. The end-to-end script no longer expects `last_polled_at` to change. |
| C2a | Read-only compatibility with C2 (16.3) | C1, E3 | Data as C2 writes it, with `needs_human`, each reason and an unknown one: lists load, every human write keeps the fields, also fields of the run record and the slot that C2a does not know, cancel works, a task with a `run_id` cannot be claimed or changed by an agent, the invariant of 5.1 holds after each write, also after an approval, and nothing new is produced. `never_started` survives every human write, and a claim removes it. **`cancelled_while_running`**: set by a cancel by a person and by an archive, also with an expired lease; not set for a queued, waiting or stopped task; returned by the list and by the single task. |
| C2 | `run_id`, `claim_id`, slot, renew, release, attempts, `needs_human`, retry, `held` (five states), the minimal task screens of section 17 | C2a, P4, E3, E5, E6a, design confirmed by the owner | Every row of the table in 7.3. A poll after lease expiry at the limit changes nothing and the same `run_id` resumes. Every case in 5.2 frees the slot and no other event does. A slot that names an ended, missing or foreign task counts as empty: **archive → unarchive → claim** succeeds. Every row of 8.1. Every row of the check order in 7.3, and a claim of a task without a run record. A late claim of a released `run_id` is refused also after two later releases. The 11th claim of one `run_id` gives `resume_limit`. Retry of the same agent resets the three counts and keeps `checkpoint_state`; retry of a queued task gets `TASK_NOT_RETRYABLE`. An agent without a project gets `403` on everything except `me` and `retire`. A human retries or cancels an expired lease. A replaced claim gets 409; an expired but current one is accepted for renew, checkpoint, complete, fail and release. When the permission is gone, renew, checkpoint and ask-approval get `CLAIM_NOT_PERMITTED`, on time and late, and complete, fail and release still work; `accepts_tasks: false` does not stop a running task. A renewal reads no more documents with the check than without it. After approve and then retry, the slot counts as empty. Two concurrent claims: one wins. Release with and without `started`. Release with `needs_human` goes to `needs_human`, frees the slot and is not offered again; without `started` or `reason`, or with a `reason` over 1 KiB, it is rejected. Renew has no total time limit. At the step limit, renew, complete, fail and release still work. Each of the five `held` states; waiting and approved tasks are `unavailable` and a rejected one is `cancelled`. **Permissions:** a registered agent cannot see or claim an unassigned task, also not a released one; a user other than the owner cannot retry its task; a task without `started_by_uid` is refused; with 10 tasks that an agent cannot take and one that fits, the first poll returns the one that fits. **Projects:** for claim, renew, checkpoint, release and ask-approval, a foreign task answers like an unknown id, rejecting stays possible in an archived project, and an archived project answers `409 PROJECT_ARCHIVED` before claim, lease and step checks; archiving also cancels `needs_human`; a retry to an agent of another project is refused. Rejection comments of users other than the owner are not in any agent response. The CLI is changed so that the current scenarios still pass. **Additions of 7.11:** every row of the table "Retry: additions"; every row of the table "What a moved task takes with it", and after a move to another owner no agent response has the old progress, note or approval; claimed → retry → stopped again → `started` is still true, a task without `never_started` is `started`, and a new task that was never claimed is not; `retry-options` stays within its read limit; `retry-options` agrees with what `retry` then answers for each agent, writes nothing, and a task list reads no more than before; a retry clears the reason and the note; `cancelled_while_running` is set by a cancel of a running task, by a person, by an archive and with an expired lease, also through C2a, and not for a queued, waiting or stopped task; `GET /tasks` and `GET /tasks/{id}` both return it; `never_started` is removed by every claim path: a first claim, a claim of a task without a run record, a resume with the same `run_id`, a claim by another `run_id` after expiry (also the takeover of an unassigned task by a hand-made agent), a claim after approval (with C4), and a claim through C2a; each push row, and no push contains the note. |
| C6a | Poll, claim, renew, release, complete and fail in `ember-client` | C2, E6a | Stored `run_id` and `claim_id` resume after a restart. A second process on the same state file does not start and sends no request; after the first one dies, also by a crash, the next one starts. On `CLAIM_NOT_PERMITTED`, on time or late, it stops its own part, keeps the result and tells the session to stop; only after the session has stopped it sends one of complete, fail or release; it neither renews again nor starts the task again. **Stopping (7.4):** with a session that does not stop, the connector sends no renewal, result or release and claims nothing, also after a restart, and polls report `busy` and `slots=0`; each way of "stopped" in 7.4 lets it claim again, also: a restart when the process is gone, a reboot, and the confirmation of a person: in the window of a connector that has a screen, by a command for one without; the description of the connector and its instructions to agents do not mention this way; a process with the same process id but another start time is not the session; while a child process runs, or after another process resumed the session, it claims nothing; the id of a cancelled or stale task leaves `held` while the session still runs; a result of a cancelled task is not sent; a connector that can stop a session safely does so (no input to the wrong place, no unsaved work lost); one that cannot notifies the session, lets a person interrupt it and claims nothing until the session has stopped. After an outage longer than the lease, the pending writes are sent with the same `claim_id`. On `STALE_CLAIM` it stops the work, keeps the result on the machine and does not run the task again. Backoff and error classes. Each row of the "stop and wait" table in 6.1. The intervals of 6.1. |
| C3 | Idempotency keys, atomic complete, stored progress | C2 | Sending each write twice makes one result and one message. A failed transaction changes neither task nor thread. Fail with `post_to_thread` behaves like complete. A failed request does not use up its key. A resend with a new `claim_id` returns the first result. A resend in an archived project gets `409 PROJECT_ARCHIVED`. A registered agent's result stores no mentions. |
| C4 | Agent reads of tasks and messages, the other `held` states, `approval_id` | C2, C3 | `waiting_approval`, `approved` and `rejected`, with `approval_id`. `recover=1` returns the slot task. Foreign-project, foreign-agent and absent ids give the same answer. Paging and size caps. Every message has the author kind, id and name from the server. A rejection comment reaches the session only from the owner. From this step, the retry dialog says that an agent of another owner can read the thread (7.11). |
| C5 | Origin, trigger list, mention tasks, hop and limits, handoff switch, people-only system messages, the composer hint | C3, C4, E1, design | A blocked root origin wakes nothing through any number of agents. A repeated message makes one task per agent. Each limit, also 500 per owner, stops and posts a system message. The composer shows the hint before a message with a mention is sent. A system message has no `mentions`, gives no `unread_mentions` and no task. A slug of another project wakes nothing, answers `unknown_agent`, and no agent read shows that it exists. A trigger list change removes the agent from open tasks, or moves them to `needs_human`. `author_in_trigger_list` for each row of the table in 7.10. Approve and retry outside the list get 403, cancel and reject work, and the unassigned retry rule holds. Only a user in the receiver's list resets the thread limit. A user who is not the creator gets 403 `NOT_AGENT_OWNER` on a list change or a key rotation, and the list and the key do not change. Revoke still works for them. An agent without `created_by` is not woken. |
| C6b | The rest of `ember-client` and the CLI update | C6a, C3, C4 | Every endpoint of section 7 for agents. Writes use idempotency keys. Existing CLI scenarios pass. |
| C7 | Presence and the remaining screens of section 17 | C1, C5, P5a, design | UI tests for each state. Offline after 180 s. An agent with `state=busy`, `slots=0` and no running task shows as busy; its queued task stays queued with no time limit, says that it waits for the agent, and can be cancelled. `no_session` shows as no session open. |
| C8 | End-to-end scenario with two agents | all | In the emulator: mention → claim → handoff → approval → restart → complete, plus cancel, lease expiry, and a second project whose agent sees none of it |

E9 (mentions of registered agents) follows C5.

`ember-client` starts in E6a with login and registration, and C6a adds the task calls. Of the workspace crates it depends only on `ember-domain`: no `ember-infra` and no Firestore. TLS uses rustls. It is MIT-licensed. Outside projects use it as a git dependency pinned to a `rev`. E6a checks the dependency tree. E6a, C2 and C6a change the CLI or this crate, so they run **one after the other, in that order**: E6a moves the HTTP client out of `ember-cli`, C2 changes the task commands there, C6a adds them to the connector calls.

### Milestone M1: one assigned task, end to end

**After C2a, C2 and C6a.** In the emulator, with one registered agent and one task that its owner assigns directly: assign → claim → hand the content to a session → complete and post to the thread.

Acceptance:

- An automated test in this repository runs the whole path with a **fake session**. It ends with a `completed` task and one result message in the thread.
- A real session is verified on the connector side, not in this repository.

**Limit at M1, and in production until C3.** Posting the result is today's behavior (`?post_to_thread=true`):

- The message is a second write, not in the same transaction. A task can be `completed` with no message in the thread.
- Complete cannot be resent safely. After a lost response, a resend gets `409`. The client does not redo the work. It checks the task with `held`. `ended` does **not** guarantee that the result message was posted.

Mention tasks, handoff and limits come after M1.

## 19. Test plan

- **Domain unit tests:** every state transition, claim rule, attempt rule, limit, project check and trigger check, with a fixed clock.
- **Invariant test:** after every write path, the run record agrees with the task (5.1).
- **Repository tests:** the same cases against the in-memory and the Firestore implementations, including concurrent claims and replays.
- **API tests:** each endpoint, each error code, replay after the claim ended.
- **Client tests:** backoff, error classes, resume from stored ids.
- **End to end:** extend `scripts/e2e-emulator.sh` (C8).

## 20. Decisions

### 20.1 Decided by the repository owner

| Date | Decision | Reason and accepted cost |
|---|---|---|
| 2026-12-20 | **This design is approved** | — |
| 2026-12-20 | **From C5 a human `@mention` starts work**, with the hint in the composer, the trigger list and the limits | It is the way to hand work to an agent in a conversation. Accepted: a quoted or example `@name` also starts work, and uses a run on somebody's machine. |
| 2026-12-20 | **From C2, older CLI versions cannot claim or finish tasks.** The CLI is upgraded together with the hub. | Keeping both claim forms would keep the path without `run_id`, on which a restart can run a task twice. Accepted: running tasks are finished or cancelled before C2 is deployed; old CLIs and scripts that use the removed routes break; after C2 the hub can go back only to C2a, with the connectors off, and running tasks are cancelled before the next upgrade. |
| 2026-12-20 | **C2 gets minimal task screens** (`needs_human`, retry, expired lease). Their design comes first, and the owner confirms it before code is written. | In Plan A, C7 comes long after registered agents are in production; without these screens a stopped task could not be retried in the browser. Accepted: C2 is larger and waits for the confirmed design. |

### 20.2 Defaults of this design

The owner approved the document with these defaults. Each of them can be changed later.

| Topic | Default | Reason |
|---|---|---|
| Agent handoff per thread | Off | Automatic chains start only where a person wants them |
| Limits | Hop 4, 8 per thread, 100 per agent and 500 per owner per day, attempts 2 | Section 11 |
| Unassigned tasks | Wake hand-made agents of the project that allow the root origin. Never registered agents. | One task would wake up to 50 agents |
| Who can act on a task | Section 7.11. Cancel and reject for every workspace user. | Approve and retry start work on someone's machine |
| Agents from before E1 | Work as today until C5, then revoke and create new ones | Nobody can claim an old agent |
| Expired but current claim | Accepted (7.4) | A finished result is not lost because a renewal was late (8.1) |
| Resumes and remembered claims | 10 each | A crash loop ends; a late request cannot restart a task |
| Retry | Resets attempt, resume and step counts, keeps the checkpoint (a move to another owner removes it, 7.11) | A retry that hits the step limit at once is useless |
| Rollback of C2 | A read-only PR C2a first | Without it there is no version to go back to |
| Claim refused by a permission rule | `409 TASK_NOT_CLAIMABLE`, not `403` | One answer for all rules of the function of enrollment section 8.3 |
| Messages about blocked wakes | For people only | Section 10 |
| Existing open tasks at C1 | A command writes their run records | Data cannot be reset |
| Unassigned tasks and later agents | They do not see older ones | Filling them in would write many records at each new agent |
| `needs_human` and dormancy | A task in `needs_human` does not keep its agent from becoming dormant | No agent works on it. A retry to a dormant agent gets `409 AGENT_DORMANT`. |

### 20.3 Additions after the approval

**Additions after the approval.** Confirmed by the repository owner on 2026-12-20.

**Settled by the console as defaults.** The repository owner can change each of them.

| Topic | Default | Where |
|---|---|---|
| Progress when a task moves | Kept only between agents of the same owner | 7.11 |
| Approval fields when a task moves | Removed | 7.11 |
| Whether a task ever started | `never_started`; without it, it may have started | 7.11 |
| Retry dialog | `GET /tasks/{id}/retry-options`, read only when the dialog opens | 7.11 |
| Push for `needs_human` | Existing recipients, a fixed text, no note | 7.11 |
| Lost connector | No push in C2 | 5 |
| Cancel of a stopped task | No confirmation, as for other tasks | — |
| The number at Tasks and at a project | Counts stopped tasks | projects.md 5.1 |
| History of earlier stops | Not in C2 | 7.11 |

**Decided by the repository owner on 2026-12-20.** The owner also confirmed the design of the stopped tasks.

| Question | Decision |
|---|---|
| The old agent may still be running. Who may move its task to another agent? | Whoever may give work to the new agent. |
| A cancel cannot stop every session at once. What does a connector promise? | 7.4 "Stopping a session": it stops its own part at once and tells the session to stop, gives no guarantee that the session has stopped, and claims nothing else until it has. A reboot ends the wait by itself, or a person confirms that the session has stopped. The card of a task that was cancelled while running says that work may have continued. |

**Known limit.** Until C7, the agent card in Ember does not show why an agent is busy. Only the machine of the agent shows it (7.4).
