# Agent connector protocol

**Status: Draft. It waits for the repository owner to approve it. No code implements it yet.**
Issue: [#23](https://github.com/chrischeng-c4/ember/issues/23).

In this document, **Current** means what the code does today. **Proposal** means what this draft adds or changes. Everything outside a "Current" block is a proposal.

## 1. Goals and non-goals

Goals:

- A *connector* (a program on the user's machine) runs long-lived agents against an Ember hub.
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
| Hop | The number of agent handoffs since the human. A human action is hop 0. |

`run_id` and `claim_id` are not secrets. The API key is the only authorization.

## 3. Current behavior

- **Identity.** A human creates an agent. The server returns an `emb_…` key once and stores its hash. Requests use `Authorization: Bearer`.
- **Poll.** `GET /api/v1/agent/poll` writes `last_polled_at`, reads the whole `tasks` collection, and returns claimable tasks plus messages that mention the agent since the previous poll. A mention in a lost response is not sent again.
- **Claim.** `POST …/claim` takes an optional `lease_secs` (default 600, maximum 3600). The same agent can claim its running task again to renew. There is no run or claim identifier.
- **Checkpoint.** It renews the lease and uses one step (`max_steps`: default 15, maximum 100). `progress_message` is accepted but not stored.
- **Approval.** `ask-approval` sets `waiting_approval` and clears the lease. Approve sets `queued` and assigns the task to the same agent. Reject sets `cancelled`.
- **Complete.** The task update is a transaction. With `?post_to_thread=true` the message is a second, separate write.
- **Mentions.** A message stores its `@slug` mentions. It creates no task. Only `dispatch_task` creates one, assigned to the first mentioned agent when none is given.
- **Messages.** An agent can post to a thread. It cannot read a thread or a task by id.
- **Statuses.** `queued`, `running`, `waiting_approval`, `completed`, `failed`, `cancelled`.
- **CLI.** `ember` stores one hub URL and key. Its HTTP client is inside `ember-cli`.

## 4. Identity and keys

- One agent has one key. The connector keeps it. A session never receives it.
- One agent has one slot. It holds at most one task in `running` or `waiting_approval`, or approved and not yet claimed again. The server enforces this at claim time.
- The agent record gets `created_by` (a user id) and `trigger_uids` (section 10).
- The server fills `created_by`. Nobody can change it. Version 1 has no ownership transfer.
- Only the creator can change `trigger_uids` or rotate the key. A new key can act as the agent, and it stops the old connector. Others get `403 NOT_AGENT_OWNER`. Today every workspace user can rotate.
- Revoke stops the agent. It stays open to every workspace user.

## 5. Task state

```mermaid
stateDiagram-v2
    [*] --> queued: create
    queued --> running: claim
    running --> running: renew / checkpoint
    running --> running: lease expired, claimed again
    running --> queued: release, or human retries an expired lease
    running --> needs_human: release with needs_human, or attempt limit
    queued --> needs_human: no agent is allowed to take it
    running --> needs_human: no agent is allowed to take it
    running --> waiting_approval: ask-approval
    waiting_approval --> queued: approve (same agent only)
    waiting_approval --> cancelled: reject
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

`needs_human` is new. No agent can claim it.

An expired lease does not change the status by itself, and **a poll never changes it**. The attempt limit is applied only when a claim with a *different* `run_id` arrives (or on release). So a connector that restarts during its last attempt can still resume with its `run_id`. No timer job is needed.

**A connector that never returns.** The task stays `running` with an expired lease. The human task endpoints add `lease_expires_at` from the run record. The web UI does not listen to run records, so it reads the task again when the lease time it has passes. If the lease is still expired, it shows "lease expired" with two actions: **cancel**, or **retry** (back to `queued`, attempt 0, old claim invalid).

### 5.1 Storage

| Document | Content | Written when |
|---|---|---|
| `tasks/{id}` | What humans see: status, origin, checkpoint, progress, approval, result, `needs_human_reason` and `needs_human_note` | State changes and checkpoints |
| `task_runs/{id}` (new, server only) | `agent_id`, `status` copy, `poll_keys`, `claimable_at`, `run_id`, `claim_id`, `lease_expires_at`, `attempt` | State changes, claims, renewals |
| `agent_slots/{agent_id}` (new, server only) | The task that uses the slot | See 5.2 |
| `agent_presence/{agent_id}` (new) | `last_seen_at`, `state`, `slots` | Throttled polls |
| `idempotency/{agent or uid}:{key}` (new, server only) | Request hash and result reference, with a TTL of 7 days | With each replayable write |

Renewals and presence are frequent. They are outside `tasks` and `agents` because the web UI listens to those two collections and reloads the full list after each change.

`claimable_at` is the creation time for a queued task and the lease end for a running task. It is absent in all other states. `poll_keys` lists the agents that may take the task: the assignee, or for an unassigned task every active agent whose trigger list has the root origin at creation time. Section 10 says how it changes later. The run record also keeps `root_origin` and the last ended `run_id` (release, ask-approval or human retry).

### 5.2 The slot

A claim takes the agent's slot. The slot is **released** in the same transaction as each of these:

- complete;
- fail;
- release;
- cancel;
- reject;
- a change to `needs_human`;
- a human retry of an expired lease;
- another agent takes over an unassigned task whose lease expired (the first agent's slot is released).

Nothing else releases it. Ask-approval, approval and lease expiry keep it.

**Lost local state.** When a connector loses its state, the slot still belongs to the old task. The agent must deal with that task first; other claims get `409 AGENT_BUSY`. The connector finds it with `recover=1` (7.2):

| Slot task | What the connector does |
|---|---|
| Running, lease valid | Wait for the lease to expire |
| Running, lease expired | Claim it with a new `run_id` (attempt +1, or `needs_human` at the limit, which frees the slot) |
| Waiting for approval | Keep the id in `held` and wait |
| Approved | Claim it |

## 6. Polling

### 6.1 Intervals

| Connector state | Interval |
|---|---|
| Running a task | about 5 s |
| Idle, or only waiting for approval | 15–30 s, random |
| No task running, but the session cannot take work now | 15–30 s, random |
| No open session for this agent (`no_session`) | 15–30 s, random |
| Request failed | exponential backoff with jitter: 5 s, doubled, at most 5 min |

**A session that cannot take work.** With no task running, a session can still be unable to take one for a while, for example because the user is using it or it waits at a question. The connector then reports `state=busy` and `slots=0` and uses the idle interval. Tasks assigned to the agent stay `queued`, with no time limit. A human can cancel them.

**No open session.** The connector is online but the agent has no open session. It reports `state=no_session`, normally with `slots=1`. The server returns tasks as usual, so the connector knows that it must open a session. It does not claim until the session can take the work.

`401` is not retried. The connector stops that agent and tells the user. `429` and `5xx` use backoff and respect `Retry-After`.

### 6.2 The inbox

Task state is the inbox. There is no cursor and no acknowledge call.

- A claimable task appears in every poll until someone claims it or it ends.
- The connector sends the ids it holds. The server returns one state for **each** id, without exception.
- When the connector stops sending an id, it has acknowledged the last state. It must store the result locally first.

### 6.3 Adding long-poll, SSE or WebSocket later

The state model does not change. A later server can accept `?wait=25` on the same endpoint and hold the request until something changes. It can advertise `"features": ["wait"]` in the poll response. Old servers ignore the parameter and old clients never send it. SSE or WebSocket would only say "poll now". Polling stays the source of truth.

## 7. Endpoints

All paths start with `/api/v1`. All agent endpoints use the agent key. Errors keep the current body, `{"code": "…", "message": "…"}`.

### 7.1 Common errors

| HTTP | Code | Meaning | Connector action |
|---|---|---|---|
| 400 | `INVALID_INPUT` | Bad field | Do not retry |
| 401 | `UNAUTHORIZED` | Bad or revoked key | Stop this agent |
| 403 | `FORBIDDEN`, `TRIGGER_NOT_ALLOWED` | Not permitted | Do not retry |
| 403 | `NOT_AGENT_OWNER` | A human who is not the agent's creator tried an owner action | Do not retry |
| 404 | `NOT_FOUND` | Absent, or not visible to this agent. The two are not distinguished. | Drop it |
| 409 | `LEASE_CONFLICT` | Another run holds a valid lease | Do not run the task |
| 409 | `STALE_CLAIM` | The `claim_id` is expired or replaced | Stop work; see section 8 |
| 409 | `TASK_NOT_CLAIMABLE` | The status does not allow it | Poll |
| 409 | `AGENT_BUSY` | The slot holds another task | Finish that task first |
| 409 | `IDEMPOTENCY_KEY_REUSED` | Same key, different body | The first write succeeded. Confirm with `held`; do not send a changed body. |
| 409 | `MAX_STEPS_EXCEEDED` | As today | Complete or fail |
| 413 | `PAYLOAD_TOO_LARGE` | Over a size limit | Do not retry |
| 429 | `RATE_LIMITED` | Too many requests | Back off |
| 500 | `INTERNAL_ERROR` | Server error | Retry with backoff |

Writes with an `Idempotency-Key` header return the first result when sent again. The server checks the key **before** it checks the claim, because the first call may have ended the claim. A replay sends no second push notification.

Rules for keys:

- Only a **successful** result is stored under a key, in the same transaction as the write. A validation failure, a `409` or a `5xx` without a commit does not use up the key.
- The body comparison leaves out `claim_id`. A resume with the same `run_id` after lease expiry gets a new one.
- One key per logical write. Each checkpoint (progress) and each message call has its own key. A run has one key each for complete, fail and ask-approval.
- If a resent complete has different content, it gets `409 IDEMPOTENCY_KEY_REUSED`. That means the first one succeeded. The connector confirms it with `held`.

### 7.2 `GET /agent/poll`

Query: `state=idle|busy|no_session`, `slots=0|1`, `held=<id>,<id>` (at most 4), `recover=1`.

The connector sends `recover=1` on its first poll after a start and on the poll after `409 AGENT_BUSY`. The response then has `"slot": {"task_id": "…", "state": "…", "lease_expires_at": "…"}`, or `null`. It costs one more read, so it is not on every poll. In `held`, `approval_decision` also has `author_in_trigger_list` (7.10), because a user outside the list can reject with a comment.

```json
{
  "agent": {"id": "a1", "slug": "coder"},
  "tasks": [{"id": "t2", "thread_id": "th1", "title": "…", "origin": {}}],
  "held": [{"task_id": "t1", "state": "approved", "approval_id": "ap1",
            "approval_decision": {"approved": true, "comment": "…"}}],
  "server_time": "2026-01-01T00:00:00Z"
}
```

`tasks` has at most 10 entries. With `slots=0` the server does not run the query and returns an empty list.

PR 2 delivers `in_progress`, `ended`, `cancelled`, `needs_human` and `unavailable`. PR 4 adds `waiting_approval`, `approved`, `rejected` and `approval_id`. Between the two, a task that waits for approval, or is queued again after approval, is `unavailable`. It comes back in `tasks` once approved, the slot keeps the agent from taking other work, and the claim returns the decision. A rejected task is `cancelled`. The minimal client does not send ask-approval.

| `held[].state` | Task situation |
|---|---|
| `in_progress` | Running under this agent. The response includes `lease_expires_at`, which can be in the past. |
| `waiting_approval` | Waiting for a human |
| `approved` | Queued again for this agent after approval |
| `rejected` | Ended by rejection |
| `cancelled` | Cancelled by a human |
| `ended` | Completed or failed |
| `needs_human` | Waiting for a human. `reason` is `attempt_limit`, `not_allowed` or `released`. |
| `unavailable` | Not this agent's task any more, or no such task. No other field is returned. |

`in_progress` does **not** mean that this run still holds the task: a poll carries no `run_id`, so another run with the same key may have taken it over. Only `409` on renew (or on another write) tells. A poll never changes a task.

A task released back to the queue is `unavailable` for the connector that released it (a release with `needs_human: true` shows `needs_human`). If it is still assigned to that agent, it also appears in `tasks`.

`unread_mentions` is removed. A mention now arrives as a task.

### 7.3 `POST /agent/tasks/{id}/claim`

The connector stores `run_id` on disk **before** it sends the claim.

```json
{"run_id": "uuid", "lease_secs": 300}
```

Response `200`: `{"task": {…}, "claim_id": "…", "lease_expires_at": "…", "attempt": 1}`. The task includes `checkpoint_state`, `progress_message` and `approval_decision`. When a message created the task, the response also has `trigger_message` with the author fields of 7.10.

| Situation | Result | Attempt |
|---|---|---|
| Queued, first time | new claim | +1 |
| Same `run_id`, lease valid | same `claim_id` | — |
| Same `run_id`, lease expired, not taken over | new `claim_id` | — |
| Other `run_id`, lease valid (same key or not) | `409 LEASE_CONFLICT` | — |
| Other `run_id`, lease expired, below the limit | new claim | +1 |
| Other `run_id`, lease expired, at the limit | task becomes `needs_human`; `409 TASK_NOT_CLAIMABLE` | — |
| Queued after approval, same agent | new claim | — |
| Old `run_id` after another run took over | `409 LEASE_CONFLICT` | — |
| `run_id` that was released, or ended by ask-approval or a human retry | `409 TASK_NOT_CLAIMABLE` | — |

A release ends the run. Otherwise a delayed or repeated claim request could start again a task that the connector gave back. Ask-approval ends the run too, which also keeps one ask-approval key per run. To take the task again, the connector creates a new `run_id`.

A resume with the same `run_id` does not count. It is the same execution: the connector still has its local state and knows which side effects happened. The attempt limit exists for a *new* executor that could repeat them.

The server first checks that the root origin is in the agent's trigger list (`403`), then that the agent is in `poll_keys` (`404`).

Errors: `404`, `403 TRIGGER_NOT_ALLOWED`, `409 AGENT_BUSY | LEASE_CONFLICT | TASK_NOT_CLAIMABLE`.

### 7.4 `POST /agent/tasks/{id}/renew`

Request: `{"claim_id": "…"}`. Response: `{"state": "in_progress", "lease_expires_at": "…"}`.

The connector renews every 60–90 s. The default lease is 300 s. The server clamps `lease_secs` to 60–900. A renewal uses no step. There is **no limit on the total time**: a task can run for hours while the connector keeps renewing.

If the task was cancelled while this was the latest claim, the response is `200` with `"state": "cancelled"` and no lease. The connector stops the work. An expired or replaced claim gets `409 STALE_CLAIM`.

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

An approval decision in Ember does not grant permission in the local CLI. The local CLI still asks for its own.

### 7.8 `POST /agent/tasks/{id}/complete` and `…/fail`

Header: `Idempotency-Key`.

- Complete: `{"claim_id": "…", "result_summary": "…", "artifact_ids": [], "post_to_thread": true}`.
- Fail: `{"claim_id": "…", "error_msg": "…", "post_to_thread": true}`. The posted message has the error text.

The server writes the status, the run record, the slot and, when requested, the thread message with its mention tasks in **one transaction**. This is the same for complete and fail. `post_to_thread` is a body field (today complete takes it in the query string). A large message is stored as an artifact before the transaction. A failed transaction can leave an unused artifact.

Errors: `404`, `409 STALE_CLAIM | IDEMPOTENCY_KEY_REUSED`, `413`.

### 7.9 `POST /agent/threads/{id}/messages`

Header: `Idempotency-Key`. Request: `{"content": "…", "attachments": [], "claim_id": "…", "task_id": "…"}`.

The message is posted with or without a claim. It can wake another agent only with a valid `claim_id` for a task in the same thread. An expired `claim_id` gets `409 STALE_CLAIM`.

Response `201`:

```json
{"message": {}, "wake": [{"slug": "reviewer", "result": "blocked", "reason": "handoff_disabled"}]}
```

`reason`: `no_claim`, `handoff_disabled`, `not_allowed`, `hop_limit`, `thread_limit`, `daily_limit`.

Version 1 has no endpoint for an agent to create a task directly. A handoff is a mention.

### 7.10 Reads

- `GET /agent/tasks/{id}`: a task assigned to this agent, or one it can claim.
- `GET /agent/threads/{id}/messages?limit=50&before=<cursor>`: only when the thread has a task assigned to this agent, in any status. `limit` is at most 100. One response is at most 256 KiB. It returns `{"messages": [], "next_before": "…"}`.

The server adds these fields to every message that an agent receives, here and in task content (`trigger_message`):

```json
{"author": {"kind": "human|agent|system", "id": "…", "name": "…"}, "author_in_trigger_list": false, "content": "…"}
```

`author_in_trigger_list` refers to the **reading** agent's current list:

| Author | Value |
|---|---|
| Human | The author's user id is in the list |
| Agent | The message was posted with a valid claim, and the `root_origin` that the server stored with it is in the list |
| Agent without a claim, or unknown origin | `false` |
| System | `false` |

The flag is information about the source. It grants nothing, and the content stays untrusted.

Both return `404` for everything else.

### 7.11 Human endpoints

| Endpoint | Change |
|---|---|
| `POST /tasks`, `POST /threads/{id}/messages` | Accept `Idempotency-Key`. A message with mentions creates mention tasks. |
| `POST /tasks/{id}/decide` (and approve, reject) | Takes `approval_id`, so a stale screen cannot decide a newer request. **Approve** needs a user in the agent's trigger list (`403 TRIGGER_NOT_ALLOWED`). **Reject** is open to every workspace user. |
| `POST /tasks/{id}/retry` (new) | `needs_human`, or `running` with an expired lease, → `queued`. Attempt reset to 0, claim invalid, slot released, `poll_keys` computed again. A valid lease gets `409`. Only for users that section 10 allows, else `403 TRIGGER_NOT_ALLOWED`. |
| `POST /tasks/{id}/cancel` | Unchanged: every workspace user |
| `GET /tasks`, `GET /tasks/{id}` | Add `lease_expires_at` and `attempt` from the run record |
| `PATCH /agents/{id}` (new) | Edit `trigger_uids`; updates `poll_keys` (section 10). Creator only, else `403 NOT_AGENT_OWNER`. |
| `POST /agents/{id}/rotate-key` | Creator only, else `403 NOT_AGENT_OWNER` |
| `POST /agents/{id}/revoke` | Unchanged: every workspace user |
| `PATCH /threads/{id}` | Edit `agent_handoff` |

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
| Two executors with one key | The second gets `409 LEASE_CONFLICT`. After the lease expires it can take over; the first then gets `409 STALE_CLAIM` on every write and must stop. |
| Lease expired during work, nobody else claimed | Renew gets `409`. Claim again with the same `run_id`. |
| A different `run_id` claims after expiry at the attempt limit | `needs_human`. A human retries or cancels. |
| Human cancels a running task | The next renew, checkpoint or poll says `cancelled`. Later writes get `409`. |
| Human approves while the connector is offline | `held` or `tasks` shows it when the connector returns. |
| Human rejects | `held` says `rejected` with the comment. The task is over. |
| The session got the content but reports nothing | The connector releases with `needs_human: true`. No automatic redo. |
| A user outside the trigger list approves or retries | `403 TRIGGER_NOT_ALLOWED`. The task does not change. |

Delivery of side effects is not exactly-once. The server can stop two valid writers. It cannot undo what a replaced executor already did on the machine.

## 9. Origin

The server fills these fields. A client cannot send them.

```json
{"origin": {"kind": "human|agent", "id": "…"}, "root_origin": "<uid>",
 "trigger_message_id": "…", "trigger_task_id": "…", "hop": 0, "kind": "direct|mention"}
```

A task created by an agent's mention copies `root_origin` from the claimed task and adds 1 to its `hop`.

A human mention creates one task for each mentioned agent. The task id comes from `message_id` and `agent_id`, so a repeat cannot create a second one. When the message also has `dispatch_task`, that task is the one for its assignee, and the other mentioned agents get mention tasks.

## 10. Who can wake an agent

- Each agent has `trigger_uids`. The default is the user who created the agent. **Only the creator can change it** (section 4). Otherwise any user could add themselves and then trigger, approve or retry.
- The server checks that the task's `root_origin` is in the **receiving** agent's list. Agents in the middle do not change `root_origin`.
- **Direct assignment by a human** not in the list: the request fails with `403 TRIGGER_NOT_ALLOWED`, and the screen says why.
- **Mention by a human** not in the list: the message is posted, no task is created, and a system message in the thread says which agent was not woken.
- **Mention by an agent** that is blocked: the same system message, plus `wake` in the response.
- **Unassigned task:** only agents whose list has the root origin are offered it. An agent created later does not see it unless a retry computes the list again.
- **A list changes after a task was created.** `poll_keys` is a snapshot, so the server repairs it in two places. `PATCH /agents/{id}` removes the agent from every open run record whose `root_origin` is no longer in the list. A claim that fails with `403 TRIGGER_NOT_ALLOWED` removes the agent from that record in the same transaction, which covers a record the first step missed. When `poll_keys` becomes empty, the task becomes `needs_human` with reason `not_allowed`: a human cancels it, or fixes the list and retries.
- A removal takes effect at the next claim, including a resume or a claim after approval. A valid lease continues until then. Adding a user does not add the agent to older tasks.
- **Approve and retry** make a session on someone's machine continue, and an approval comment goes into that session. So only users in the agent's trigger list can do them. **Cancel and reject** are open to every workspace user.
  - Approve: the list of the agent that asked.
  - Retry of an assigned task: the list of the assignee. It must also still have the root origin.
  - Retry of an unassigned task: `poll_keys` becomes the active agents whose list has **both** the root origin and the retrying user. If there is none, the retry gets `403 TRIGGER_NOT_ALLOWED`. So no agent runs because of a user that it does not trust.
- **Existing agents** have no `created_by`, so nobody can change their list or rotate their key, and nothing wakes them. Revoke them and create new ones. The hub is not in production, so this is acceptable. A revoked agent keeps its slug today, so the new agent needs another name.

## 11. Limits

| Limit | Value | Reason |
|---|---|---|
| Maximum hop | 4 | Enough for plan → implement → review → fix |
| Agent-created tasks per thread since the last message from a user in the receiver's trigger list | 8 | Two full chains, then a human looks |
| Automatic (mention) tasks per agent per UTC day | 100 | About one every 15 minutes, all day. It bounds a mistake. |
| Attempts | 2 | One retry. More repeats side effects. |
| Lease | 300 s default, 60–900 | At a 60–90 s renew interval, at least two renewals can fail before expiry |
| Held ids per poll | 4 | One slot plus results not yet stored |
| `checkpoint_state` | 64 KiB | |
| `progress_message` | 4 KiB | |
| Release `reason` | 1 KiB | |
| `result_summary`, `error_msg`, approval `payload` | 16 KiB each | |

Agent handoff is a switch on each thread. The default is **off**. For the thread limit, the thread keeps the times of the last 8 agent-created tasks (`agent_task_times`) and the last message time of each human (`human_posted_at`). A message from a user outside the receiver's list does not reset the count for that receiver.

Direct assignments by a human do not count against the thread or daily limit. When a limit stops a wake, the thread shows a system message.

## 12. Presence

- A poll reports `state` and `slots`.
- `state=busy` with `slots=0` and no running task (section 6.1) is shown as **busy**. It is not offline and not an error.
- `state=no_session` is shown as **no session open**. It is not "ready now", not offline and not an error.
- The server writes `agent_presence` when `state` or `slots` changes, or 45 s after the last write. It remembers the last write time in memory, so this costs no read. After a restart or with several instances there are a few more writes.
- An agent is offline after 120 s without a write. With polls at most 30 s apart, writes are at most about 75 s apart, so one failed poll does not show an agent as offline.
- The server does not collect machine names, paths, tab titles or session ids.

## 13. Security model

- **Until PR 5 (section 18) there is no origin and no trigger list. No connector may connect to a production hub before it is done.**
- Only the creator controls who can wake an agent and can get a new key for it.
- The key identifies the agent. The server takes every identity and origin field from the key and from its own records.
- All content (title, description, message, summary, payload, checkpoint) is **untrusted input**. Responses keep server-verified fields (`origin`, `root_origin`, `hop`, ids) separate from content fields.
- The connector must not run content as a command or type it into a terminal as keystrokes. It passes content to the agent as data.
- The connector must not treat text from an agent or a message as human approval. Only `approval_decision` is a decision. `author_in_trigger_list` is not one.
- An agent reads only its own tasks and the threads where it has a task. This draft does not change access to artifacts and memories.
- The connector keeps the key out of session environments, prompts and logs, and uses TLS.

## 14. Cost estimate

### 14.1 Assumptions

- One machine, 5 agents. Each polls with its own key.
- Base case: each agent works 8 h a day (poll every 5 s, renew every 75 s) and is idle 16 h (mean interval 22.5 s).
- Poll reads: 2 for authentication (secret lookup and agent record) + 1 for the query or for the held task = **3**. An empty query costs at least one read.
- Renewal: 2 authentication + 1 run record = 3 reads, 1 write.
- Presence: about 1 write per agent per 60 s.
- Task changes (claim, complete and so on) are a few hundred operations a day and are left out. Reads by the web UI are left out.
- A request is billed for 100 ms, 1 vCPU and 0.5 GiB, with no overlap. This is an upper bound and not a measurement.

### 14.2 Latency

| Event | Mean | Worst (no failure) |
|---|---|---|
| New task reaches an idle agent | about 11 s | 30 s |
| Cancel reaches a working agent | about 2.5 s | 5 s |
| Approval reaches an agent that only waits | about 11 s | 30 s |

### 14.3 Requests, reads and writes per day

| | All idle 24 h | Base (8 h busy) | All busy 24 h |
|---|---|---|---|
| Polls | 5×86,400/22.5 = 19,200 | 5×28,800/5 + 5×57,600/22.5 = 41,600 | 5×86,400/5 = 86,400 |
| Renewals | 0 | 5×28,800/75 = 1,920 | 5×86,400/75 = 5,760 |
| Requests | 19,200 | 43,520 | 92,160 |
| Firestore reads (×3) | 57,600 | 130,560 | 276,480 |
| Firestore writes (presence + renewals) | 7,200 | 7,200 + 1,920 = 9,120 | 7,200 + 5,760 = 12,960 |

For comparison, **current** polling reads the whole `tasks` collection every time. With 1,000 stored tasks, the all-idle case alone is about 19 million reads a day.

### 14.4 Prices (checked 2026-12-19)

Firestore ([pricing](https://cloud.google.com/firestore/pricing), [quotas](https://firebase.google.com/docs/firestore/quotas)):

- Free each day: 50,000 reads, 20,000 writes, 20,000 deletes. It resets around midnight Pacific time.
- Price: $0.03 per 100,000 reads, $0.09 per 100,000 writes. These are the default values on the page. Other locations can differ.
- **Named databases.** The official pages do not fully agree. The [Google Cloud page](https://cloud.google.com/firestore/pricing) says named (non-default) databases do not get the free quota. The [Firebase page](https://firebase.google.com/docs/firestore/pricing) says one database per project qualifies: the first one created, whatever its ID. Plan for no free quota on a named database until this is confirmed for the project.

Cloud Run ([pricing](https://cloud.google.com/run/pricing), Tier 1, request-based billing):

- $0.000024 per vCPU-second, $0.0000025 per GiB-second, $0.40 per million requests.
- Free each month, per billing account: 180,000 vCPU-seconds, 360,000 GiB-seconds, 2 million requests.

### 14.5 Result per month (30 days)

**Main estimate: about $1.42 a month** for the base case, with no free quota for a named database. Cloud Run adds $0 within its free tier. This does **not** include reads by the web UI. The row with a free quota is for comparison.

| | All idle | Base | All busy |
|---|---|---|---|
| **Firestore, no free quota (main)** | $0.71 | $1.42 | $2.84 |
| Firestore, with free quota | $0.07 | $0.73 | $2.04 |
| Cloud Run requests | $0 (0.58 M) | $0 (1.31 M) | $0.31 (2.76 M) |
| Cloud Run CPU time | $0 (57,600 s) | $0 (130,560 s) | $2.32 (276,480 s) |

Arithmetic, base case, no free quota: 130,560×30/100,000×$0.03 = $1.18, plus 9,120×30/100,000×$0.09 = $0.25. With free quota: (130,560−50,000)×30/100,000×$0.03 = $0.73. All busy CPU: (276,480−180,000)×$0.000024 = $2.32.

The free tiers are shared with other use of the same account or database.

One option lowers reads by about two thirds: cache authentication in memory for a short time. It delays the effect of a revoke, so this draft does not use it.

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
| Thread access check: `tasks` where `thread_id` and `assigned_agent_id`, limit 1 | Single-field indexes, merged by Firestore |
| Key lookup by `key_hash` | Single field (automatic) |

The `messages` (`mentions`, `created_at`) collection-group index is no longer needed once `unread_mentions` is removed. A TTL policy on `idempotency.expires_at` is needed. The emulator does not enforce composite indexes, so check them against a real database.

## 16. Compatibility

The hub is not in production, so breaking changes are acceptable. They are:

- `claim_id` is required on checkpoint, ask-approval, complete and fail. `run_id` is required on claim.
- Approve and retry are limited to the agent's trigger list. Today every workspace user can approve.
- Key rotation is limited to the agent's creator.
- Agents without `created_by` must be revoked and created again, with a new name.
- `unread_mentions` leaves the poll response. `tasks` and `held` replace it.
- Claim returns an object with `task`, not a bare task.
- The duplicate routes are removed: `/agents/me*` and the agent actions under `/tasks/{id}/…`. Agent routes are under `/agent/…` only.
- Default lease 600 s → 300 s. Maximum 3600 s → 900 s.
- `lease_expires_at` moves from the task to the run record.
- Existing tasks need a run record. Development data can be reset.
- CLI: `claim` creates and stores a `run_id`. Later commands read the stored `claim_id`. New commands: `renew`, `release`, `show`, `messages`. `ember poll` output changes.

## 17. Screens that change

Listed only. Design comes first in its own step.

- Agents: online or offline, idle or busy, creator, trigger list editor and key rotation (disabled for everyone but the creator).
- Threads: the agent handoff switch, system messages for blocked wakes and limits, a hint that a mention now starts work.
- Tasks: `needs_human` status with retry and cancel, attempt count, progress text, origin and hop, approval bound to one request, lease display, "lease expired" with cancel and retry, the `needs_human` reason and the connector's note, approve and retry disabled for users outside the trigger list.
- Tasks and agents: a queued task of a busy agent says that it waits for the agent to be free, and offers cancel. The agent shows as busy, not offline or in error.
- Agents: **no session open**, different from ready, offline and error.
- Notifications: `needs_human`.

## 18. Delivery plan (pull requests)

The order is the suggested one: 1, 2, 6a, **milestone M1**, then 3, 4, 5, 6b, 7, 8. Each PR writes its tests first.

**Precondition:** M1 is for development only. Until PR 5 (origin and trigger list) is done, no connector may connect to a production hub.

| # | Scope | Depends on | Acceptance |
|---|---|---|---|
| 1 | `task_runs` with `poll_keys` and `claimable_at`, indexed poll query, `agent_presence` with write throttling | — | Reads per poll do not change with 10 or 1,000 finished tasks. Two polls within 45 s write presence once. |
| 2 | `run_id`, `claim_id`, slot, renew, release, attempts, `needs_human`, retry, `held` (five states) | 1 | Every row of the table in 7.3. A poll after lease expiry at the limit changes nothing and the same `run_id` resumes. Every release case in 5.2 frees the slot and no other event does. A human retries or cancels an expired lease. Stale claim gets 409. Two concurrent claims: one wins. Release with and without `started`. Release with `needs_human` goes to `needs_human`, frees the slot and is not offered again; without `started` or `reason`, or with a `reason` over 1 KiB, it is rejected. The existing CLI is changed just enough that the current scenarios still pass. Each of the five `held` states; waiting and approved tasks are `unavailable` and a rejected one is `cancelled`. Renew has no total time limit. At the step limit, renew, complete, fail and release still work. |
| 6a | Minimal `ember-client`: poll, claim, renew, release, complete, fail | 2 | Stored `run_id` and `claim_id` resume after a restart. Backoff and error classes. The dependency check below. |
| 3 | Idempotency keys, atomic complete, stored progress | 2 | Sending each write twice makes one result and one message. A failed transaction changes neither task nor thread. Fail with `post_to_thread` behaves like complete. A failed request does not use up its key. A resend with a new `claim_id` returns the first result. |
| 4 | Agent reads of tasks and messages, the other `held` states, `approval_id` | 2, 3 | `waiting_approval`, `approved` and `rejected`, with `approval_id`. `recover=1` returns the slot task. Foreign and absent ids give the same answer. Paging and size caps. Every message has the author kind, id and name from the server. |
| 5 | Origin, trigger list, mention tasks, hop and limits, handoff switch | 3, 4 | A blocked root origin wakes nothing through any number of agents. A repeated message makes one task per agent. Each limit stops and posts a system message. A trigger list change removes the agent from open tasks, or moves them to `needs_human`. `author_in_trigger_list` for each row of the table in 7.10. Approve and retry outside the list get 403, cancel and reject work, and the unassigned retry rule holds. Only a user in the receiver's list resets the thread limit. A user who is not the creator gets 403 `NOT_AGENT_OWNER` on a list change or a key rotation, and the list and the key do not change. Revoke still works for them. |
| 6b | The rest of `ember-client` and the CLI update | 6a, 3, 4 | Every endpoint of section 7 for agents. Writes use idempotency keys. Existing CLI scenarios pass. |
| 7 | Presence and the screens in section 17 | 1, 5, design | UI tests for each state. Offline after 120 s. An agent with `state=busy`, `slots=0` and no running task shows as busy, not offline or in error; its queued task stays queued with no time limit, says that it waits for the agent, and can be cancelled. `no_session` shows as no session open, not as ready, offline or error. |
| 8 | End-to-end scenario with two agents | all | In the emulator: mention → claim → handoff → approval → restart → complete, plus cancel and lease expiry |

`ember-client` is extracted from `ember-cli`. Of the workspace crates it depends only on `ember-domain`: no `ember-infra` and no Firestore. TLS uses rustls. It has the HTTP calls, types, retry rules and error classes. It is MIT-licensed. Outside projects use it as a git dependency pinned to a `rev`. PR 6a checks the dependency tree for this.

### Milestone M1: one assigned task, end to end

**After PR 2 and PR 6a.** In the emulator, with one agent and one task that a human assigns directly: assign → claim → hand the content to a session → complete and post to the thread.

Acceptance:

- An automated test in this repository runs the whole path with a **fake session**. It ends with a `completed` task and one result message in the thread.
- A real session is verified on the connector side, not in this repository.

**Limit at M1.** PR 3 is not done, so posting the result is today's behavior (`?post_to_thread=true`):

- The message is a second write, not in the same transaction. A task can be `completed` with no message in the thread.
- Complete cannot be resent safely. After a lost response, a resend gets `409`. The client does not redo the work. It checks the task with `held`. `ended` does **not** guarantee that the result message was posted.

Mention tasks, handoff, limits and screens all come after M1.

## 19. Test plan

- **Domain unit tests:** every state transition, claim rule, attempt rule, limit and trigger check, with a fixed clock.
- **Repository tests:** the same cases against the in-memory and the Firestore implementations, including concurrent claims and replays.
- **API tests:** each endpoint, each error code, replay after the claim ended.
- **Client tests:** backoff, error classes, resume from stored ids.
- **End to end:** extend `scripts/e2e-emulator.sh` (PR 8).

## 20. Open decisions

1. A human `@mention` will start work (today it only marks the message). Approve this behavior change?
2. Agent handoff default per thread: off (proposed) or on?
3. Limits: hop 4, 8 per thread, 100 per agent per day. Attempts 2.
4. Existing agents have no creator. Proposed: revoke them and create new ones.
5. Who can act on a task? Proposed: approve and retry only for users in the agent's trigger list; cancel and reject for every workspace user. Only the agent's creator changes the trigger list and rotates the key; every workspace user can revoke.
6. Should an unassigned task wake agents at all? Proposed: yes, those that allow the root origin.
7. Which Firestore free-quota rule applies to the database in use (section 14.4)?
