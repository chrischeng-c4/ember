# Agent enrollment

**Status: Draft. It waits for the repository owner to approve it. No code implements it yet.**
Issue: [#43](https://github.com/chrischeng-c4/ember/issues/43), epic [#42](https://github.com/chrischeng-c4/ember/issues/42).

In this document, **Current** means what the code does today. Everything else is a proposal.
*Connector protocol* means the draft in PR [#24](https://github.com/chrischeng-c4/ember/pull/24) (epic [#23](https://github.com/chrischeng-c4/ember/issues/23)). Both designs use the same agents and the same agent keys. Section 16 lists what that draft must change.

## 1. Goals and non-goals

Goals:

- An owner approves a machine once. After that, the agents on it register themselves, and each gets its own key.
- The machine credential can only register agents and manage the agents it registered. It cannot read or write any conversation, task or memory.
- Every request is safe to send again after a lost response or a crash.
- An agent that restarts keeps its identity.
- A revoke or an expiry works from the next request.

Non-goals for version 1:

- Machines without a person who can approve, for example CI runners.
- Machines without a disk that survives a restart.
- Moving an agent or its key to another machine.

Decided by the repository owner (2026-12-20): one approval per machine with a short code. The default approval lasts 30 days and allows 50 usable agents at the same time. The owner can change both when approving. Expiry stops new registrations and does not affect registered agents.

## 2. Terms and overview

| Term | Meaning |
|---|---|
| Owner | The allowlisted human who approved the machine. The agents it registers belong to this person (`created_by`). |
| Machine | One installation of the CLI or a connector for one OS user. It is a record in Ember, not proof of a physical computer. |
| Machine credential | The secret (`emm_…`) with which a machine registers agents |
| Agent key | The secret (`emb_…`) with which one agent works. Unchanged. |
| Installation id | A random UUID that the machine makes for each agent and keeps. It makes the identity stable. |
| Place | One of the agents that a machine may have in use at the same time |

```mermaid
sequenceDiagram
    participant M as Machine (CLI)
    participant E as Ember
    participant O as Owner (browser)
    M->>M: make the credential and store it (0600)
    M->>E: POST /machine-requests (name, hash)
    E-->>M: short code, valid 10 minutes
    M-->>O: terminal shows the code and the page address
    O->>E: signs in, types the code
    E-->>O: machine name, permissions, days, number of agents
    O->>E: approve
    M->>E: POST /machine-requests/status (every 5 s)
    E-->>M: approved
    M->>M: make an agent key and store it (0600)
    M->>E: POST /machine/agents (installation id, name, key hash)
    E-->>M: agent
```

**The client makes every secret.** It stores the secret on disk first and sends only the SHA-256 hash. The server never sends a secret back. So a lost response loses nothing, the same request can be sent again, and no secret is in a response or a proxy log. The server cannot see how random a secret is. Clients must use 256 bits for the credential and 128 bits for an agent key, from the random generator of the operating system.

## 3. Approving a machine

This is like the OAuth device flow ([RFC 8628](https://www.rfc-editor.org/rfc/rfc8628)), with two differences. The credential itself proves who polls, so there is no separate device code. And there is no link that contains the code.

### 3.1 Values

| Item | Value | Reason |
|---|---|---|
| Code | 8 characters from `BCDFGHJKLMNPQRSTVWXZ`, shown as `WDJB-MJHT` | 20⁸ ≈ 2.6 × 10¹⁰ codes. No vowels and no digits, so no words and no 0/O or 1/I. Case, spaces and `-` are ignored. |
| Lifetime | 10 minutes, one use | Enough to open a browser and sign in |
| Wrong codes | 10 per signed-in user in 10 minutes, then `429` | Counted in Firestore |
| Polling | Every 5 s. After `429`, wait for `Retry-After` and add 5 s to the interval. | Same as RFC 8628, section 3.5 |
| New requests | 30 per 10 minutes for the whole hub | Counted in Firestore, see 3.3 |
| Approval | 1–90 days, default 30. 1–100 agents, default 50. | Defaults: owner decision. Maximum: proposal. |

Ten guesses against 60 live codes succeed with a chance of about 2 × 10⁻⁸. Only an allowlisted user can guess at all.

### 3.2 Approval screen

The owner opens `/connect` (also reachable from the Agents screen), signs in and types the code. The server then shows:

- The name that the machine sent, in quotation marks, with the label "Name sent by the machine. Not verified."
- When the request was made.
- What the machine can do, and what it cannot do.
- Days and number of agents. The owner sets them. The machine cannot ask for values.
- How many agents and machines this owner already has.
- For a renewal (3.5): which machine is renewed.

**Phishing.** Someone can run `ember login`, send the code to the owner and say "please approve". The measures are:

- The owner must type the code. No link or QR code fills it in, and the CLI does not print one.
- The screen says: "Approve only if you just ran `ember login` yourself. If someone sent you this code, deny it."
- Approve is not the default button, and Enter in the code field only looks up the code.
- After an approval, the owner gets a push notification on all devices and the machine is in the list.
- What an approved machine can do is small (sections 4 and 8).

### 3.3 Protecting the public endpoints

Cloud Run can run several instances, so a count in memory is not a reliable limit.

- **The limit that counts is in Firestore.** One document holds the count for the current 10-minute window. A transaction reads it, adds one and creates the request. At 30 the server answers `429 RATE_LIMITED` with `Retry-After`.
- **Memory only saves cost.** An instance that saw the limit answers `429` from memory until the window ends. It also slows down a single source address. Both are best effort.
- Request bodies are at most 4 KiB. Status requests with a malformed credential are refused without a database read. A well-formed wrong one costs one read.
- The number of instances has a maximum. That is a deployment setting.

**Remaining risk:** an attacker can fill the window, so that nobody can connect a new machine for that time. Registered agents and approved machines are not affected. The flag in section 14.4 turns the endpoints off.

### 3.4 Request states

```mermaid
stateDiagram-v2
    [*] --> pending
    pending --> approved: owner approves
    pending --> denied: owner denies
    pending --> expired: 10 minutes
```

The decision is a transaction on the request document. A second decision gets `409 CODE_USED`. The same owner repeating the same decision gets the first result. The server compares the time itself. It does not depend on the TTL deletion.

### 3.5 Renewal

`ember login` on a machine that still has its credential, valid or expired, renews the **same** machine. The request carries the old credential in the `Authorization` header. The approval sets a new hash, a new expiry and a new limit. The old credential works until then, if it has not expired.

- Only the same owner can approve a renewal (`403 NOT_MACHINE_OWNER`).
- A revoked machine cannot be renewed. It must connect as a new machine.
- A lower limit stops no agent. New agents must wait until the number is below the limit.
- A machine that lost its credential connects as a new machine. Its old agents stay with the old record. The owner should revoke that record.

## 4. The machine credential

Format: `emm_<32 hex machine id>_<64 hex secret>`. The machine id is a UUID that the client makes. It is not secret, and it lets the server find the record with one read and no query. The `emm_` prefix differs from `emb_`, so no agent endpoint accepts it.

The server stores the SHA-256 hash of the whole string and compares it in constant time. The credential has 256 random bits, so a slow hash is not needed.

| It can | It cannot |
|---|---|
| See its own state: expiry, limit, number of agents in use | Read threads, tasks, memories, artifacts or the agent list |
| Register an agent | Create tasks, post messages or make another credential |
| Replace the key of an agent **that it registered** and that is not revoked | Act for an agent of another machine or of a human |
| Revoke an agent that it registered | Extend its time, raise its limit or undo a revoke |
| Revoke itself | |

Each request checks, in this order: the hash, not revoked, not expired, and the owner is on the allowlist.

| Event | Effect |
|---|---|
| Owner revokes the machine | Next request gets `401 MACHINE_REVOKED` |
| Expiry | Next request gets `401 MACHINE_EXPIRED`. Agents continue. |
| Owner leaves the allowlist | The credential **and the agents of that owner** get `403 OWNER_NOT_ALLOWED` |
| Owner is added to the allowlist again | Both work again, unless revoked or expired meanwhile |

The agents must stop too. Otherwise a removed person would keep access through their agents.

**Why they work again.** The allowlist is configuration. The server compares, but sees no "removed" event that it could store, and a wrong configuration would otherwise destroy every machine. Device records follow the same rule ([notifications](notifications.md)). To end access for good, revoke the machine before you remove the person. The server reads the allowlist when it starts, so a removal works when the new configuration is deployed and the old instances have stopped.

In emulator mode with an empty allowlist, every user is allowed, as for sign-in.

**Storage on the machine.** A file with mode `0600` in a directory with mode `0700`. See section 11.3. This protects it from other OS users. **It does not protect it from programs of the same OS user**, which includes agent sessions. Section 9 says what a connector must do.

## 5. Registering an agent

`POST /api/v1/machine/agents` with the machine credential:

```json
{"installation_id": "uuid", "name": "Coder", "description": "", "capabilities": [],
 "key_prefix": "emb_1a2b3c4d", "key_hash": "<64 hex>",
 "accepts_tasks": false, "replace_key": null}
```

Response `201` (new) or `200` (exists): `{"agent": {…}, "places": {"used": 12, "max": 50}}`. No key is in the response.

The agent id is computed from the machine id and the installation id. So the server finds an existing registration with one read, and two requests for the same installation meet at the same document.

| Situation | Result | New place |
|---|---|---|
| New installation id, a place is free | `201` | yes |
| New installation id, no place is free | `409 AGENT_LIMIT` with `used` and `max` (see section 6) | — |
| Same installation id, same key hash (a retry or a restart) | `200`, nothing changes | no |
| Same id, other key hash, no `replace_key` | `409 KEY_MISMATCH` with the current key prefix | — |
| Same id, `replace_key` is the current prefix | `200`, the new key replaces the old one | no |
| Same id, `replace_key` is not the current prefix | `409 KEY_MISMATCH` | — |
| Same id, agent is dormant (section 6) | As above, and it takes a place again, or `409 AGENT_LIMIT` | yes |
| Same id, agent is revoked | `409 AGENT_REVOKED`, always | — |
| The key hash belongs to another agent | `409 KEY_IN_USE` | — |

- **Restart.** The agent uses its stored key. It does not need to register again and does not need the credential.
- **Lost key.** The client makes a new key and sends `replace_key`. The old key stops at once. `replace_key` names the key that is replaced, so of two concurrent replacements only one wins.
- **Two processes, same installation.** The client takes a file lock, so they use the same key file. Without the lock, the first request wins and the second gets `KEY_MISMATCH`. A client must not answer that with `replace_key` by itself, because that would stop the first process. It reads its key file again. Only if there is no usable key does it replace the key.
- **Lost response.** Send the same request again.
- **Revoked is final.** Neither the credential nor the owner can give a revoked agent a new key. A new installation id makes a new agent.
- **Name and slug do not change** when an agent registers again.

Fields:

- `name`: 1–64 characters after cleaning. The server removes control characters and characters that change the text direction. The same rule applies to the machine name.
- `slug`: made from the name, as today, at most 40 characters. **If it is taken, the server adds `-` and 4 characters of the agent id**, for example `coder-3f9a` (8 characters if that is taken too). It does not refuse: 50 sessions with the name "Coder" are normal. The human form still answers `409`, because a person can choose another name.
- A slug is never given to another agent, also after a revoke. Otherwise an old `@coder` would name someone else.
- The slugs `all`, `everyone`, `here`, `system` and `ember` are reserved.
- `description`: at most 500 characters. `capabilities`: at most 20, with 40 characters each. All of these are untrusted text.

## 6. Places and idle agents

An agent uses a place when it was registered by this machine, is not revoked and is not dormant. Agents that a human created in the web UI use none. Sessions, tasks and "accepts tasks" do not matter.

**Never over the limit.** The machine record has the number of places in use. Registration, resume, revoke and release change the agent and this number **in one transaction**. Concurrent registrations therefore run one after the other. The server retries a conflict as in [Firestore contention](firestore-contention.md) and then answers `503 BUSY`. A client registers one agent at a time and waits a random time before a retry. `holds_place` on the agent makes sure that a place is given back only once.

**Idle agents.** An agent becomes **dormant** when:

- the machine has no free place and another agent needs one, **and**
- the agent sent no request for **7 days** (proposal), **and**
- it has no open task.

The server releases the agent that was idle for the longest time. There is no timer job. Nothing happens while places are free. The search reads up to 100 agents with their presence, so it runs at most once in 5 minutes for a machine.

**A dormant agent that comes back** gets `403 AGENT_DORMANT`. It calls `POST /agent/resume` with its own key. If a place is free, it continues with the same id, slug and key. If not, it gets `409 AGENT_LIMIT` and the connector tells the user. Resume works after the machine expired, because it is not a new registration. It does not work when the machine was revoked together with its agents.

| Limit | Proposal |
|---|---|
| Idle time before a place can be released | 7 days: longer than a holiday weekend, and short enough to clean up after forgotten sessions |
| Places per approval | Default 50 (decided), maximum 100 |
| Machines per owner | No limit. The approval screen shows the totals. |

The limit is per machine. An owner with two machines can have 100 agents.

## 7. Stopping access

### 7.1 Revoking a machine

`POST /machines/{id}/revoke` with `{"disable_agents": true}`. Every allowlisted user can do this, as for agents today.

1. **One transaction writes the machine record:** revoked, and `agents_disabled` if chosen. From the next request on, the credential is refused. With `agents_disabled`, so is every agent of the machine, because **agent authentication also reads the machine record**. This does not depend on the number of agents.
2. Then the server marks the agents as revoked, gives back places and handles their tasks (section 10), one transaction for each agent. `cleanup_pending` stays on the machine record until all are done.

If step 2 stops in the middle, access is already closed. Only the display and the tasks are late. The same request continues the work, and so does the next load of the machine list. `GET /agents` shows an agent of such a machine as revoked even before its record changes.

- The dialog selects "also disable its agents" at first, because the usual reason for a revoke is a lost machine or a leak. The owner can clear it.
- Without `disable_agents`, the registered agents continue and keep their keys. No one can replace those keys from the machine any more.
- The owner can disable the agents later by sending the request again with `true`. `false` does not undo it.
- A registration at the same moment uses the same record, so it is either before the revoke (and is disabled with the others) or refused.
- A request that passed authentication before the revoke can still finish.

The cost is one more read for each agent request. Section 12 has the numbers. A cache in memory would delay a revoke, so there is none.

### 7.2 One agent

| Action | Agent (own key) | Machine credential | Owner | Other allowlisted user |
|---|---|---|---|---|
| Revoke (final) | itself | agents it registered | yes | yes |
| Replace the key | no | agents it registered | yes | no |
| Resume from dormant | itself | by registering again | no | no |
| Undo a revoke | no | no | no | no |
| Say "I accept tasks" | itself | at registration | no | no |
| Change who can wake it | no | no | yes | no |

An agent cannot replace its own key. Otherwise someone with a stolen key could lock out the real agent.

A revoke of an agent that is already revoked succeeds and changes nothing.

### 7.3 When a secret leaks

| Leaked | What an attacker can do | What they cannot do | How to stop it |
|---|---|---|---|
| Short code (before approval) | Nothing without an allowlisted account. The credential is needed to use the approval. | | It ends after 10 minutes |
| Machine credential | Register agents up to the limit. With an installation id: take over or revoke that agent. | Read or write workspace content with it, or last longer than the approval | Revoke the machine with its agents |
| Agent key | Act as this one agent: its tasks and the threads of those tasks (section 8) | Register agents, change its key or its permissions | Revoke the agent, or replace the key |
| The whole config directory | Both of the above for the agents on this machine | Affect other machines | Revoke the machine with its agents |

## 8. What a new agent may do

### 8.1 Current

An agent key is accepted for polling, claiming and changing tasks, posting messages, shared and own memories, and artifacts.

- Poll returns every unassigned task, and messages from any thread that mention the agent.
- An agent can post to any thread whose id it knows.
- It can read and write shared memories. It can download any artifact whose id it knows.
- `created_by` and `trigger_uids` do not exist, so nothing limits who can give it work.

This is acceptable for a few agents that a person created one by one. It is too much for agents that register themselves.

### 8.2 Permissions of a registered agent

| Area | Default for an agent that registered itself | Available with |
|---|---|---|
| Who can give it work | Only the owner (`trigger_uids` = the owner) | This epic for direct assignment. Connector PR 5 for mentions and handoffs. |
| Unassigned tasks | Not offered | This epic |
| Mentions in poll | Not returned | This epic. Connector PR 5 makes them tasks. |
| Post a message | Only in threads with a task assigned to it | This epic |
| Read a thread | Only threads with a task assigned to it | Connector PR 4 (no such endpoint exists before) |
| Own memories | Read and write | Exists |
| Shared memories | No access | This epic |
| Upload artifacts | Yes | Exists |
| Download artifacts | Its own, and those in threads with a task assigned to it | Connector PR 4. Until then the artifact id, a random UUID, is the only protection. |

The server applies the rules of "this epic" to agents that have a `machine_id`. Agents that a human created keep today's rules until the connector protocol changes them.

### 8.3 Order

If registration opened with today's permissions, one wrong approval would give up to 50 agents access to all shared memories and all unassigned tasks. So:

1. Build enrollment behind a flag that is **off** by default. Use it with the emulator.
2. The permission rules above are in the code before an agent can register (PR E3 in section 15).
3. Turn the flag on in production only after connector PR 5 (origin and trigger list). This is the same condition that the connector protocol has for production.

## 9. Agents that do not take tasks, and connectors

### 9.1 Registered is not the same as accepting tasks

An approved machine may register agents. That does not mean that they take work. The connector decides that, for example Hangar for each workspace, with its own limits for parallel and daily work.

- `accepts_tasks` is on the agent record. For an agent that registers itself, the default is `false`. A record without the field (every agent that exists today, and agents created in the web UI) counts as `true`.
- The connector sets it at registration, and later with `PUT /agent/availability` and `{"accepts_tasks": true}`, with the agent key.
- **It can only reduce.** A task reaches an agent when the owner's rules allow it **and** the agent accepts tasks. `true` never widens `trigger_uids` or any other permission.

| Event | `accepts_tasks` is `false` |
|---|---|
| A human assigns a task | `409 AGENT_NOT_ACCEPTING`. The agent is disabled in the picker, with the reason. |
| A human or an agent mentions it | The message is posted, no task is created, and a system message says so. For agents, `wake` has the reason `not_accepting`. |
| Tasks that were queued before | They stay queued and are not offered. The task says that the agent does not accept tasks. A human can cancel it. |
| A running task | It continues |
| Polling | `tasks` is empty. Without a held task, the connector does not need to poll this agent. |

A **temporary** stop is different: the agent is busy, or the connector reached its own daily limit. Then `accepts_tasks` stays `true`, the poll says `state=busy`, and new tasks wait in the queue. The screens show "Not accepting tasks" and "Busy" as two different states. "Not accepting tasks" comes before online or offline.

### 9.2 A connector can use the same machine credential

Yes. Hangar can register an agent for each tab with the credential of the machine. The related work is `chrischeng-c4/hangar#88`. The person does not create agents and copy keys one by one any more.

1. The person connects the machine once, in the connector or with `ember login`.
2. The connector makes an installation id for each of its bindings and stores it with the binding. The id is random. It does not contain a path, a tab title or a session id.
3. When the binding is used for the first time, the connector registers it, with `accepts_tasks` from its own setting.
4. After a restart it uses the stored key. No registration is needed.
5. When the tab is closed for good, it revokes the agent (section 10). When the tab is only closed for now, it does nothing.

**Who keeps the secrets.** Only the connector process reads the credential and the agent keys. A session never gets them: not in its environment, prompt, arguments or logs. A session that runs as the same OS user could still read the files. So the connector must also deny its sessions access to the Ember config directory, with the sandbox of the session, or store the secrets in the keychain of the OS. **Where neither is possible, a session can read them, and the limits in sections 4 and 8 are the protection.** The same is true when a session itself runs `ember register`.

CLI and connector share one machine record if they use the same config directory. They use the same library (`ember-client`) and the same file lock. A connector that stores its secrets elsewhere connects as its own machine, and the owner can then revoke it alone.

## 10. Tasks of an agent that is gone

An agent is revoked when its tab is closed for good, or by a person, or with its machine. `POST /agent/retire` is how an agent revokes itself.

The first transaction revokes the agent and gives back its place. From then on it cannot write. Then its open tasks are handled:

| Task | What happens |
|---|---|
| Queued | `needs_human`, reason `agent_gone` |
| Running | `needs_human`, reason `agent_gone`. The claim becomes invalid and the slot is released. Progress stays visible. |
| Waiting for approval | `needs_human`, reason `agent_gone`. The approval request ends. |
| Completed, failed, cancelled | No change |

- Nothing starts again on its own, because the old agent may have done part of the work.
- A person can cancel the task or give it to another agent. That needs a new option in the retry endpoint (section 16).
- **Notification:** a system message in each affected thread, and **one** push notification for each revoke, for example "Coder was closed. 3 tasks need you." No push when it had no open task. When a person revokes it, the dialog shows the number of open tasks before.
- If the work stops in the middle, `cleanup_pending` on the agent stays. The same request, or the next load of the agent list, continues it.

`needs_human` comes with connector PR 2. Before that, tasks of a revoked agent stay as they are today, and a human cancels them.

## 11. CLI

### 11.1 Commands

| Command | What it does |
|---|---|
| `ember login --url <hub> [--machine-name <name>]` | Connects or renews this machine. Shows the code and the address `<hub>/connect`, then waits. |
| `ember register --name <name> [--profile <profile>] [--accept-tasks]` | Registers an agent, or finds the existing one. Prints slug and profile. |
| `ember unregister [--profile <profile>]` | Revokes the agent and deletes its file. Asks first. |
| `ember machine` | Shows name, expiry and places in use |
| `ember agents` | Lists the profiles on this machine. Local only. |
| `ember logout [--disable-agents]` | Revokes the machine and deletes its credential. Says what happens to the agents. |
| `ember --profile <profile> <command>` | Runs an existing command as this agent. Also `EMBER_PROFILE`. |

```text
$ ember login --url https://hub.example.com
Open https://hub.example.com/connect and enter this code:

    WDJB-MJHT

The code is valid for 10 minutes. Do not send it to anyone.
Waiting for approval...
Approved by Alex. This machine can register up to 50 agents until 2027-01-19.
```

- The default machine name is the host name. The CLI shows it before it sends it, because a host name can contain a person's name.
- `register` without a valid credential does not start a login by itself. It ends with exit code 3 and says which command to run. Every state of the machine (none, expired, revoked, no place) has its own message.

### 11.2 Secrets stay out of sight

- No new command takes a secret as an argument or an environment variable, and none prints one, also not with `--json`, `--verbose` or in an error. Prefixes (`emm_1a2b3c4d`, `emb_1a2b3c4d`) are allowed.
- HTTP logs leave out the `Authorization` header and the request body.
- The client sends secrets only over `https`, or over `http` to a loopback address. It does not send them after a redirect to another host.
- `--api-key` and `EMBER_API_KEY` stay for compatibility. `ember init` gets `--api-key-stdin`, which is the recommended way for a key from the web UI.

### 11.3 Files

```text
~/.config/ember/
  config.json                    today's file, unchanged
  hubs/<hub>/machine.json        url, machine id, credential, expiry
  hubs/<hub>/agents/<profile>.json   url, api_key, agent id, installation id, slug, state
  hubs/<hub>/lock
```

`<hub>` is made from a hash of the normalized URL. An agent file has `url` and `api_key` like `config.json`, so `--config <file>` works with it too.

- Files are created with mode `0600` from the start, written to a temporary file in the same directory and then renamed. Directories are `0700`. The client refuses a credential file that other users can read.
- Order for `register`: lock, write the new key with `state: pending`, send, write `state: active`. After a crash, the next run finds the pending file and sends the same request.
- Order for `login`: the new credential goes to a separate pending file and replaces the old one after the approval. A second `ember login` continues a pending request that is still valid.

Which agent a command uses, first match wins: `--api-key` or `EMBER_API_KEY`; `--config`; `--profile` or `EMBER_PROFILE`; `config.json`. If only profiles exist and none is chosen, the CLI lists them and stops. It does not guess.

The default profile is the slug of the name. So `ember register --name Coder` twice on a machine gives the **same** agent. Two agents with the same name need two profiles.

### 11.4 Without a terminal

`ember login` needs no keyboard input. It prints the code and waits, so it works over SSH or in a log. With `--json` it prints one object for each state. `--no-wait` prints the code and exits, and the next `ember login` continues.

`EMBER_CONFIG_DIR` sets another directory, for example a mounted volume in a container. An environment without a lasting directory is not supported in version 1, because each start would need an approval.

## 12. Cost with 50 agents

### 12.1 Assumptions

Same method as section 14 of the connector protocol, with 50 agents on one machine. Each request reads **4** documents: key, agent, machine record (new), and one for the request itself. A request is billed for 100 ms with 1 vCPU and 0.5 GiB and no overlap, so Cloud Run is an upper bound, not a measurement. No free Firestore quota, because the pricing page gives none to named databases. Reads by the web UI are not included.

Prices (checked 2026-12-20): Firestore $0.03 per 100,000 reads and $0.09 per 100,000 writes ([pricing](https://cloud.google.com/firestore/pricing)). Cloud Run $0.000024 per vCPU-second, $0.0000025 per GiB-second, $0.40 per million requests. Free each month: 180,000 vCPU-seconds, 360,000 GiB-seconds, 2 million requests ([pricing](https://cloud.google.com/run/pricing)). Other locations can differ.

### 12.2 Result

"Draft" uses the intervals of the connector protocol: 5 s while working, 22.5 s idle. "Proposal" uses 15 s and 60 s.

| 50 agents | Requests a day | Reads a day | Writes a day | Firestore a month | Cloud Run a month | Total a month |
|---|---|---|---|---|---|---|
| Draft, all idle | 192,000 | 768,000 | 72,000 | $8.86 | $11.01 | **$19.86** |
| Draft, 8 h work | 435,200 | 1,740,800 | 91,200 | $18.13 | $32.17 | **$50.30** |
| Draft, all work 24 h | 921,600 | 3,686,400 | 129,600 | $36.68 | $74.85 | **$111.53** |
| Proposal, all idle | 72,000 | 288,000 | 72,000 | $4.54 | $0.93 | **$5.46** |
| Proposal, 8 h work | 163,200 | 652,800 | 91,200 | $8.34 | $8.59 | **$16.93** |
| Proposal, all work 24 h | 345,600 | 1,382,400 | 129,600 | $15.94 | $24.31 | **$40.25** |

Arithmetic for "Draft, 8 h work": polls 50×28,800/5 + 50×57,600/22.5 = 416,000; renewals 50×28,800/75 = 19,200; writes 50×1,440 presence + 19,200. Reads: 1,740,800×30/100,000×$0.03 = $15.67. Writes: 91,200×30/100,000×$0.09 = $2.46. The machine read is 435,200 of the daily reads, about $3.92 a month.

Registration is cheap: 50 agents are a few hundred reads and writes.

**A condition.** Today each poll writes to the agent record, and each open browser then reads the whole agent list again. With 50 idle agents, that is 192,000 × 50 = 9.6 million reads a day for each open browser, about $86 a month. Connector PR 1 moves this to `agent_presence`. It must be done before many agents register.

### 12.3 Proposed values

| Value | Draft | Proposal | Reason |
|---|---|---|---|
| Interval while working | 5 s | 5 s up to 10 polling agents on a machine, 15 s above | Saves about two thirds. A cancel arrives after 7.5 s on average instead of 2.5 s. |
| Interval while idle | 15–30 s | The same for 10 minutes after the last work, then 45–75 s | A new task waits about 30 s on average, at most 75 s |
| Offline after | 120 s | 180 s | With 75 s between polls, one failed poll must not show "offline" |
| Agent that does not accept tasks | polls | Does not poll without a held task | No cost |
| Automatic tasks per agent and day | 100 | 100 | It stops a mistake of one agent |
| Automatic tasks per owner and day, all agents | none | **500** | 50 × 100 = 5,000 runs a day is not a useful limit. 500 is what 5 agents could reach in the draft. |

The connector's own daily limit can be lower. It protects the machine and the model cost. The server limit protects against a connector that has none.

One poll for all agents of a machine would save more requests. It would need either all agent keys in one request or a machine credential that can read tasks. Version 1 does neither.

## 13. API

All paths start with `/api/v1`. Errors have the current body, `{"code": "…", "message": "…"}`. Codes and credentials are in the body or the header, never in the path or query.

| Endpoint | Caller | Notes |
|---|---|---|
| `POST /machine-requests` | none, or the old credential | `{machine_name, machine_id, credential_hash}` → `201 {user_code, expires_at, interval_secs}` |
| `POST /machine-requests/status` | new credential | `{user_code}` → `200 {state, machine?, approved_by_name?}`. `state`: `pending`, `approved`, `denied`, `expired` |
| `POST /machine-requests/lookup` | human | `{user_code}` → the data of 3.2 |
| `POST /machine-requests/decide` | human | `{user_code, approve, days, max_agents}` |
| `GET /machines` | human | Every machine, without hashes |
| `POST /machines/{id}/revoke` | human | `{disable_agents}` |
| `GET /machines/{id}/events` | human | The last 50 events |
| `GET /machine` | machine | Own state |
| `POST /machine/agents` | machine | Section 5 |
| `POST /machine/agents/{installation_id}/revoke` | machine | Own agents only, else `404` |
| `POST /machine/revoke` | machine | `{disable_agents}` |
| `PUT /agent/availability` | agent | `{accepts_tasks}` |
| `POST /agent/resume` | agent | Section 6 |
| `POST /agent/retire` | agent | Section 10 |

A new request with a `machine_id` that exists needs the credential of that machine, else `409 MACHINE_EXISTS`. The approval checks this again in its transaction. So nobody can take over a machine by using its id.

| HTTP | Code | Meaning | Client action |
|---|---|---|---|
| 400 | `INVALID_INPUT` | Bad field | Do not retry |
| 401 | `UNAUTHORIZED` | Unknown or wrong credential or key, or a revoked agent | Stop |
| 401 | `MACHINE_REVOKED`, `MACHINE_EXPIRED` | Section 4. Only for the correct credential. | `ember login` |
| 403 | `OWNER_NOT_ALLOWED` | The owner is not on the allowlist | Stop, tell the user, try again at most every 5 minutes |
| 403 | `NOT_MACHINE_OWNER` | Another user approves a renewal | Do not retry |
| 403 | `AGENT_DORMANT` | The place was released | `POST /agent/resume` |
| 403 | `ENROLLMENT_DISABLED` | The flag is off | Do not retry |
| 404 | `CODE_NOT_FOUND` | No such code | Check the code |
| 409 | `CODE_USED` | Already decided | New `ember login` |
| 410 | `CODE_EXPIRED` | Older than 10 minutes | New `ember login` |
| 409 | `MACHINE_EXISTS`, `KEY_MISMATCH`, `KEY_IN_USE`, `AGENT_REVOKED` | Sections 5 and 13 | Section 5 |
| 409 | `AGENT_LIMIT` | No free place | Tell the user. Do not repeat in a loop. |
| 409 | `AGENT_NOT_ACCEPTING` | Section 9.1 | Choose another agent |
| 429 | `RATE_LIMITED` | With `Retry-After` | Wait |
| 503 | `BUSY` | Contention, nothing was written | Retry after a random time |

With the flag off, requests, approvals and registrations get `ENROLLMENT_DISABLED`. Listing and revoking still work. Registered agents still work.

The machine endpoints are not behind App Check, because a CLI has no App Check token. The human endpoints are, like today.

## 14. Data and deployment

### 14.1 Collections

| Collection | Content | Client reads |
|---|---|---|
| `machine_requests/{code}` (new) | Name, machine id, credential hash, state, times. Deleted by TTL one day after it ends. | No |
| `machines/{id}` (new) | Name, owner, credential hash, approved, expiry, limit, places in use, revoked, `agents_disabled`, `cleanup_pending` | No |
| `enrollment_limits/{key}` (new) | Counters for 3.1. TTL. | No |
| `agent_slugs/{slug}` (new) | The agent id that has the slug. Both ways to create an agent use it, so two creations at the same time cannot get the same slug. | No |
| `audit_events/{id}` (new) | Section 14.5. TTL. | No |
| `agents/{id}` | New optional fields: `created_by`, `machine_id`, `accepts_tasks`, `holds_place`, `dormant_at`, `cleanup_pending`, `revoked_by`. Later `trigger_uids`. | Yes, as today |
| `agent_secrets/{id}` | New optional field `machine_id`, so that agent and machine can be read at the same time | No |

The web UI gets machines from the API, because the record has the hash. The type that the API returns has no hash field.

`dormant_at` is a field and not a new `status` value, because an older server or browser cannot read an unknown status.

**The agent list grows.** With one agent for each tab, revoked agents collect quickly, and the UI loads the whole list. `GET /agents` returns active and dormant agents, and those revoked in the last 7 days. `?include=all` returns everything. The UI subscription gets the same filter.

### 14.2 Rules

The new collections get an explicit deny, as `agent_secrets` has. The default rule already denies them. No other rule changes.

### 14.3 Indexes and TTL

| Use | Index |
|---|---|
| Agents of a machine: `machine_id ==` and `holds_place ==` | Single fields, merged by Firestore |
| Agent list: `status ==`, or `revoked_at >=` | Single fields |
| Open tasks of an agent: `status in` and `assigned_agent_id ==` | Existing composite index on `tasks` |
| Events of a machine, newest first | **New composite**: `audit_events` `machine_id` ASC, `at` DESC |

TTL policies on `delete_at` of `machine_requests`, `enrollment_limits` and `audit_events`. Firestore deletes usually within 24 hours after the time, and returns expired documents until then ([TTL](https://firebase.google.com/docs/firestore/ttl)). So the code always compares the time itself. A code that is still stored but expired is not used again; the server makes another one.

### 14.4 Configuration

| Variable | Config file | Default |
|---|---|---|
| `EMBER_ENROLLMENT` (`on` or `off`) | `enrollment` | `off` |

Limits and times are constants in `ember-domain`, so that tests and documents agree. The server needs no public URL. The CLI adds `/connect` to the URL that it already has.

### 14.5 Audit

Each of these writes one event in the same transaction as the change: machine approved, denied, renewed, revoked; agent registered, key replaced, dormant, resumed, revoked. An event has the time, the actor (user, machine or agent), the machine, the agent and the credential prefix. It has no secret and no IP address. Events stay for 365 days.

- The machine list shows name, owner, approval, expiry, places and last registration. Its details show the events.
- The agent card shows the machine, the owner and the registration time.

All allowlisted users can see this. The agent list is already visible to all of them.

### 14.6 Compatibility and order

- Existing agents have no `machine_id`. They need no machine record and use no place. They keep working until the connector protocol changes that (its section 10).
- Old CLI versions and `ember init` keep working.
- Creating an agent in the web UI stays. It now stores `created_by`.
- Existing agents have no `agent_slugs` document. Creation therefore also checks `agents` by slug.

Deployment: first rules, indexes and TTL. Then the server with the flag off. Then the conditions in 8.3. Then the flag.

**Rollback:** an older server does not read the machine record. Agents of a machine that was revoked with its agents would work again if the cleanup was not complete. Before a rollback, check that no machine has `cleanup_pending`.

## 15. Security model

| Threat | Measure | What remains |
|---|---|---|
| Owner is tricked into approving a foreign machine | Section 3.2 | A person who ignores the warning. The effect is limited by section 8, and the machine is visible and can be revoked. |
| Guessing a code | 3.1. Only allowlisted users can try. | None that matters |
| Flooding the public endpoints | 3.3 | Nobody can connect a new machine for some time. Some cost. |
| Leaked machine credential | Register only, expiry, revoke, hash in the database | Agents up to the limit, with minimal permission |
| Leaked agent key | One agent, only its tasks | Content of its tasks until the revoke |
| A session reads the files of its OS user | Section 9.2 | Possible where there is no sandbox or keychain |
| Misleading names ("Alex's laptop", `@admin`) | Cleaned, in quotation marks, "not verified". Slugs are unique. The machine is on the agent card. | Names that look alike |
| Text in names used as HTML or as instructions | The UI shows text only. Names are data for agents, as all content in the connector protocol. | |
| Owner is removed from the allowlist | Checked on each request, for the credential and the agents | Until the new configuration is deployed |
| Replay of a request | TLS. Registration and revoke give the same result when repeated. `replace_key` works once. | |
| Concurrent registration, replacement or revoke | Transactions on the machine and agent records | `503 BUSY` under load |
| Takeover of a machine by its id | `MACHINE_EXISTS` check, twice | |
| Leaked database copy | Only hashes of random secrets | Metadata, such as names |
| Connector says `accepts_tasks: true` to get more work | It can only reduce | |

## 16. Changes that the connector protocol needs

These are for PR #24. This document does not change it.

| Section there | Change |
|---|---|
| 4 Identity and keys | An agent can also be created by registration with a machine credential. `created_by` is then the owner. |
| 4 | The machine that registered an agent can also replace its key and revoke it. The agent can revoke itself. |
| 4, 10 | If `created_by` is not on the allowlist, the agent is refused (`403 OWNER_NOT_ALLOWED`). This applies to every agent with a `created_by`. |
| 4, 13 | Authentication also reads the machine record of a registered agent. |
| 5 | Reason `agent_gone` for `needs_human`, from `queued`, `running` and `waiting_approval` (new transition). The slot is released. |
| 6.1 | The intervals of section 12.3. `403 AGENT_DORMANT` → resume. `403 OWNER_NOT_ALLOWED` → wait 5 minutes. |
| 7.1 | The new error codes. `401` stays "stop this agent". |
| 7.2, 12 | An agent with `accepts_tasks: false` gets no tasks and does not need to poll. New display state "not accepting tasks". |
| 7.9 | `wake` reason `not_accepting`, and `owner_daily_limit` for the new limit |
| 7.11 | `POST /tasks/{id}/retry` accepts `assigned_agent_id`, so that a task can move to another agent. The trigger list of the new agent applies. |
| 7.11 | `POST /tasks` can answer `409 AGENT_NOT_ACCEPTING` |
| 10 | `trigger_uids` of a registered agent starts with the owner. Registered agents are not in `poll_keys` of unassigned tasks, unless the owner allows it later. With 50 agents, each unassigned task would otherwise wake all of them. |
| 11 | Automatic tasks per owner and day: 500 for all agents. Offline after 180 s. |
| 12 | "The server does not collect machine names" becomes: it has one machine name, which the user can choose, and still no paths, tab titles or session ids. |
| 13 | The connector also keeps the machine credential from its sessions, with a sandbox or the keychain. |
| 14 | 4 reads for each request of a registered agent, and the numbers for 50 agents |
| 16, 20.4 | Agents without `created_by` can be replaced by registration. |
| 17 | Agent card: machine and "not accepting tasks" |
| 18 | PR 1 must be done before many agents register. PR 5 uses `created_by` from E1. `ember-client` (6a) also has login and registration. |

## 17. Delivery plan

Each PR writes its tests first, works alone and can be deployed with the flag off.

| # | Scope | Depends on | Acceptance |
|---|---|---|---|
| E1 | `created_by`, slug reservation, credential and code format, name cleaning, flag | — | Two creations with the same slug at the same time: one wins. Every `emm_` credential is refused by every existing endpoint. Old agent records still load. |
| E2 | Requests, lookup, decision, status, renewal, `GET /machines`, `GET /machine`, limits, events | E1 | Each state and each code error. The 11th wrong code and the 31st request get `429`, also with two server instances. Two decisions at once: one wins. A renewal by another user, or with a foreign machine id, is refused. |
| E3 | Registration, key replacement, places, machine and allowlist check in agent authentication, **permissions of 8.2** | E2 | Every row of the table in section 5. 60 registrations at once with limit 50 give exactly 50. An owner outside the allowlist stops credential and agents. Each permission of "this epic" has a test that is refused. |
| E4 | Revoke machine, retire, dormant and resume, shorter agent list | E3 | With 60 agents and a cleanup that fails after 10, all 60 keys are refused at once, and a second call completes. A place is given back only once. |
| E5 | `accepts_tasks` in assignment | E3 | Section 9.1 for direct assignment. `true` widens nothing. |
| E6 | CLI and `ember-client` | E4, E5, connector 6a | Crash after each step of 11.3. Two processes at once. No secret in stdout, stderr, logs, arguments or `--json`. File modes. Existing CLI tests pass. |
| E7 | Web UI | E4, E5, design | Each artboard state, 390 and 1440 wide, keyboard and screen reader labels |
| E8 | Tasks of a revoked agent (section 10), reassign | E4, connector 2 | Each row of the table, the notification, and a repeat after a failure |
| E9 | Mentions and daily limit | E5, connector 5 | `not_accepting` and `owner_daily_limit` |
| E10 | End-to-end scenario in the emulator, operations notes | all | login → approve → register → task → restart → revoke |

Suggested order: connector 1, E1, E2, E3, E4, E5, connector 2, connector 6a, E6, E7, E8, connector 3–5, E9, E10, then the flag in production.

If connector 6a is late, E6 can build the client library with login and registration first, and 6a adds to it. The two must not be written at the same time.

### Screens

The design is on the project's design canvas. The repository owner confirms it before E7.

| Screen | Place |
|---|---|
| Connect a machine: type the code, then check and approve | Own page, `/connect`. Opened from the Agents screen. |
| Authorized machines, with activity and revoke | In the Agents screen, between "Register New Agent" and the agent list. On a phone, after the two buttons at the top. |
| Agent card: machine, owner, "Accepts tasks" or "Not accepting tasks", dormant, closed | Agent list |
| Revoke a machine, with or without its agents | Dialog |
| Task of a closed agent, and agents that cannot be chosen | Threads and Tasks |

Each error code that a person can meet has a state: wrong, expired or used code, too many attempts, renewal, another owner, turned off, no machines, limit reached, expires soon, expired, clean-up not finished, and owner without access.

### Test plan

- **Domain:** formats, code alphabet, name cleaning (control and direction characters), state rules, with a fixed clock.
- **Repository:** the same cases against the in-memory and the Firestore implementation in the emulator, including the concurrent cases. The emulator does not check composite indexes, so check the new index against a real database.
- **API:** each endpoint with each kind of caller (none, human, agent, machine), and each error code.
- **CLI:** against a test server that drops responses, with temporary config directories.
- **UI:** component tests, and headless screenshots at both widths.

## 18. Open decisions

1. **Idle time before a place can be released: 7 days?** Proposed: yes, and only when a place is needed. The agent keeps its identity.
2. **An owner who returns to the allowlist: do the machine and its agents work again?** Proposed: yes, if not revoked or expired. A configuration mistake then destroys nothing.
3. **Shared memories: no access for registered agents?** Proposed: no access in version 1. One wrong approval would otherwise expose all of them, and an agent could write text that influences the others. The cost is that these agents do not know the shared knowledge, until a setting for each agent exists.
4. **Unassigned tasks: not offered to registered agents?** Proposed: not offered. Otherwise each one wakes up to 50 agents.
5. **Limits: at most 90 days and 100 agents per approval, and 500 automatic tasks per owner and day?** Proposed: yes.
6. **Slower polling with more than 10 agents?** Proposed: yes. About $17 instead of $50 a month in the 8-hour case. A cancel takes up to 15 s.
7. **When can production use it?** Proposed: after connector PR 5.
