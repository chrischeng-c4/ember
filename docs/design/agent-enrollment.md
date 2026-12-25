# Agent enrollment

**Status: Approved by the repository owner on 2026-12-20, with the design boards. Of the delivery plan in section 17, E1 and E2 are built: a machine can be connected and renewed, but cannot register agents yet.** Section 18.1 has the decisions.
Issue: [#43](https://github.com/chrischeng-c4/ember/issues/43), epic [#42](https://github.com/chrischeng-c4/ember/issues/42).

In this document, **Current** means what the code does today. Apart from E1 and E2 (section 17), everything else is the approved design, which is not built yet.
*Connector protocol* means the approved design in [agent-connector-protocol.md](agent-connector-protocol.md) (epic [#23](https://github.com/chrischeng-c4/ember/issues/23)). Both designs use the same agents and the same agent keys. Section 16 lists what it had to change; it contains these changes now.
*Projects* means the approved design in [projects.md](projects.md) (epic [#48](https://github.com/chrischeng-c4/ember/issues/48)). It defines what a project is, its fields and its error codes. This document only says how registration uses it, in section 5.4.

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

Also decided (2026-12-20, epic #48): an agent can only access the content of its own project, and a Hangar workspace belongs to one project by default.

## 2. Terms and overview

| Term | Meaning |
|---|---|
| Owner | The allowlisted human who approved the machine. The agents it registers belong to this person (`created_by`). |
| Machine | One installation of the CLI or a connector for one OS user. It is a record in Ember, not proof of a physical computer. A copy of its files on another computer is the same machine (section 15). |
| Machine credential | The secret (`emm_…`) with which a machine registers agents |
| Agent key | The secret (`emb_…`) with which one agent works. Unchanged. |
| Installation id | A random UUID that the machine makes for each agent and keeps. It makes the identity stable. |
| Place | One of the agents that a machine may have in use at the same time |
| Allowed projects | The projects in which a machine may register agents. The owner selects them. |
| Hand-made agent | An agent that a person created in the web UI. It has no machine. |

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

This is like the OAuth device flow ([RFC 8628](https://www.rfc-editor.org/rfc/rfc8628)), with two differences. The credential itself proves who polls, so there is no separate device code, and the status request does not contain the short code. And there is no link that contains the code.

### 3.1 Values

| Item | Value | Reason |
|---|---|---|
| Code | 8 characters from `BCDFGHJKLMNPQRSTVWXZ`, shown as `WDJB-MJHT` | 20⁸ ≈ 2.6 × 10¹⁰ codes. No vowels and no digits, so no words and no 0/O or 1/I. Case, spaces and `-` are ignored. |
| Lifetime | 10 minutes, one use | Enough to open a browser and sign in |
| Wrong codes | 10 per signed-in user in 10 minutes, then `429` | Counted in Firestore |
| Polling | Every 5 s. After `429`, wait for `Retry-After` and add 5 s to the interval. | Same as RFC 8628, section 3.5 |
| New requests | 5 per source address and 60 for the whole hub in 10 minutes. Renewals: 5 per machine, counted separately. | Counted in Firestore, see 3.3 |
| Approval | 1–90 days, default 30. 1–100 agents, default 50. | Defaults: owner decision. Maximum: this design. |

Ten guesses against 60 live codes succeed with a chance of about 2 × 10⁻⁸. Only an allowlisted user can guess at all.

### 3.2 Approval screen

The owner opens `/connect` (also reachable from the Agents screen), signs in and types the code. The server then shows:

- The name that the machine sent, in quotation marks, with the label "Name sent by the machine. Not verified."
- When the request was made.
- What the machine can do, and what it cannot do.
- Days, number of agents and the projects in which it may register agents (section 5.4). The owner sets them. The machine cannot ask for values.
- How many agents and machines this owner already has.
- The warning and the list "It cannot" come before every choice, and the buttons come last. On a phone the buttons are not fixed at the bottom. So nobody can reach them without passing the warning.
- For a renewal (3.5): which machine is renewed.

**Phishing.** Someone can start a connection on their own machine, send the code to the owner and say "please approve". The measures are:

- The owner must type the code. No link or QR code fills it in, and the CLI does not print one.
- The screen says: "Did you just start this connection yourself? Approve only if you started it on this machine, with `ember login` or in an app such as Hangar. If someone sent you this code, deny it."
- The screen shows no IP address and no region. The server cannot always know them, and a wrong hint is worse than none.
- Approve is not the default button, and Enter in the code field only looks up the code.
- After an approval, the owner gets a push notification on all devices and the machine is in the list.
- What an approved machine can do is small (sections 4 and 8).

### 3.3 Protecting the public endpoints

Two endpoints work without a sign-in: creating a request and asking for its status. Cloud Run can run several instances, so a count in memory is not a reliable limit.

**Creating a request.** Each limit is one document in Firestore for the current 10-minute window. A transaction checks them in this order and creates the request:

1. **Source address: 5.** A source that reached its limit does not use up the limit of the hub.
2. **Whole hub: 60.**

A renewal with a correct old credential counts for its machine only (5). So a flood of new requests does not stop renewals. An instance that saw a limit answers `429 RATE_LIMITED` with `Retry-After` from memory until the window ends. That saves reads.

**Taking turns.** Every new request reads and writes the count of the hub in one transaction, so many at once would abort each other until they give up, and write nothing. Each instance therefore has two queues, one for new requests and one for renewals, and runs one request of each at a time: **at most 2 requests for a connection run at once on one instance.** A queue holds 32 requests, the running one included; one more gets `429` at once. A known source may have as many new requests in the queue as it has left of its 5 in this window, as far as the instance knows, and always one. A machine may have as many renewals in the queue as it has left of its 5 in the same way. The store keeps the real limits. A new request with `off` or an unknown source has only the length of the queue. Instances share no queue; between them the retries of the transaction apply.

**Requests that need no turn.** Before the queue, the server reads the request of the credential hash once, outside a transaction. A stored request is answered from that read, once in 5 seconds for each credential and instance (the same request sent several times at the same moment can get an answer each time), and takes no place in a queue. A request for a known machine id without a credential is refused there too (`409 MACHINE_EXISTS`). The same credential has at most one request in a queue at a time. The other requests get `429`. The transaction makes its checks again.

**A renewal is checked before it waits.** After the stored request, the server reads the machine and checks the old credential, also outside a transaction. Only a renewal that passes takes a place in the queue. A refused one gets the same answer that the transaction would give, and counts as a refused credential. The transaction checks the credential again, so one that is revoked or replaced during the wait is still refused.

**The source address.** A client can send any `X-Forwarded-For` header. Google's external Application Load Balancer appends the client address and its own address to it, and ["does not verify any IP addresses that precede"](https://docs.cloud.google.com/load-balancing/docs/https) them. So only a fixed position, counted **from the right**, can be trusted. The [Cloud Run container contract](https://docs.cloud.google.com/run/docs/container-contract) does not say which header a container gets for a direct `run.app` request, or how many entries Cloud Run adds behind a load balancer. Therefore:

- `EMBER_CLIENT_IP_FROM_RIGHT` names the position: a number (1 is the last entry), or `off`. **With enrollment `on` and without this setting, the server does not start.** It never guesses, and `off` is then a decision that somebody made.
- With `off`, there is no limit per source, only the limit of the hub and of each machine. Tests and the local scripts (`dev-local.sh`, `e2e-emulator.sh`) set `off` when they turn enrollment on.
- **If a request has fewer entries than the position,** its source is unknown. Such requests do not share one "unknown" counter, because one client could then block all others. Only the limits of the hub and of the machine apply, and the server logs a warning, at most once a minute for each instance. Behind a correct setting this does not happen, so the warning means that the setting or the path is wrong.
- **A wrong position is worse than `off`.** If the number points to an entry that the client wrote, an attacker can invent a new source for each request and avoid the limit, or use the address of somebody else and block that person.
- So the operation notes require a test on the real deployment before enrollment is turned on, and after each change of the path to the hub: send requests with no, one and several false `X-Forwarded-For` entries, and check that the server counts the real address each time. If the hub can also be reached around the load balancer, close that path first, or use `off`.
- IPv6 addresses are grouped by /64. The document name is a hash of the window and the address. The address itself is not stored. A hash of an IPv4 address can be reversed by trying all of them, so the document is deleted by TTL after a day and is never shown.

**Asking for the status.** The request is found by the hash of the credential, not by the short code. One read finds it or does not.

- An unknown request, a wrong credential and a deleted request are the same case: `404 REQUEST_NOT_FOUND`, same body. The short code plays no part, so this endpoint says nothing about codes.
- A credential with a wrong format is refused without a read.
- One answer every 5 seconds for each credential, and 120 a minute for each known source address. These two are in memory and best effort, because a Firestore counter would cost more than the one read that it protects.

**Registration.** `POST /machine/agents` reads the machine and checks the credential before anything else, under the limits for refused credentials below. Only then does the request wait: the registrations of one machine take turns in each instance, at most 64 with the running one, and one more gets `429`. The transaction checks the credential again.

**Refused credentials.** `GET /machine`, a renewal and a registration read the store for a credential that may be wrong, so each instance limits the refused ones before it reads: after a refusal the same credential is answered `429 RATE_LIMITED` for 5 seconds (`GET /machine`, renewals and registrations apart), and a known source address has 120 refused credentials a minute. Only refused ones add to that count. A request for a connection without a credential that is refused before the queue (`409`) counts there too, and both it and a renewal are asked about the count before the store is read. But a source that has reached it gets `429` for every credential, also a good one, and for a new connection, for up to a minute. With `off` or an unknown source there is no count per source: each such request costs its reads, and nobody can block the renewal of somebody else. A `GET /machine`, a renewal and a registration of a source that the table has no room for is treated the same way: it is read as with `off`, at the same cost, and is not refused for the table. A new connection request without a place in the table gets `429`. Machines behind the same NAT, or in the same IPv6 /64, are one source and affect each other.

Each of these tables in memory holds at most 10,000 entries. While a table of status requests or of sources is full of entries that have not ended, a status request with a credential or source that it does not have, and a new connection request of a source that it does not have, get `429`. That can delay new logins on that instance until the entries end, at most a minute. A request with a credential (`GET /machine`, a renewal, a registration) is not refused for a full table: a source that is in it keeps its limit, and one that is not is treated as unknown. The table of refused credentials only stops remembering when it is full: the request then reads the store, and the count of its source still applies.

Request bodies are at most 4 KiB. The number of instances has a maximum. That is a deployment setting.

**Remaining risk:** with many addresses, or without a trusted source address, an attacker can still fill the limit of the hub. Then nobody can connect a **new** machine for that time. Renewals, approved machines and registered agents are not affected, and a full table of sources does not refuse them. `EMBER_ENROLLMENT=paused` closes the endpoint for new requests (section 14.4).

### 3.4 Request states

```mermaid
stateDiagram-v2
    [*] --> pending
    pending --> approved: owner approves
    pending --> denied: owner denies
    pending --> expired: 10 minutes
```

**A repeat does not make a second request.** The client stores the new machine id and credential before it sends them. The request document has the credential hash as its id. If the response is lost or the CLI crashes, the next run sends the same credential and gets the same code with the time that is left. If the owner approved in the meantime, the status says `approved`, and the CLI finishes saving. When the request document is already deleted, the status answers `404`, and the CLI asks `GET /machine` with the pending credential: an answer means that it was approved. It makes a new credential only after `denied` or `expired`, or when the status answered `404` and `GET /machine` answered `401`.

A short code finds only the request that it was made for. The code of a deleted request is `404 CODE_NOT_FOUND`, also when the same credential has a new request.

The decision is a transaction on the request document. A second decision gets `409 CODE_USED`. The same owner repeating the same decision gets the first result. The server compares the time itself. It does not depend on the TTL deletion.

### 3.5 Renewal

`ember login` on a machine that still has its credential renews the **same** machine. The request carries the old credential in the `Authorization` header and a new hash. The owner approves with a short code, as the first time. Then the new hash, the new expiry and the new limit replace the old ones. The screen shows the allowed projects and keeps them, unless the owner changes them. **To change only the projects, no renewal is needed** (section 5.4).

| Situation | Result |
|---|---|
| Valid, or expired for at most 30 days | Renewal of the same machine |
| Expired for more than 30 days | `409 RENEWAL_TOO_LATE`. The CLI connects as a new machine. Registered agents keep working. |
| Revoked | `401 MACHINE_REVOKED`. It must connect as a new machine. |
| Another user wants to approve | `403 NOT_MACHINE_OWNER` |
| Lower limit than agents in use | Allowed. It stops no agent. New agents wait. |
| Enrollment is paused | `403 ENROLLMENT_PAUSED`. The machine keeps its credential and its expiry. The 30 days go on during the pause (see below). |

**Days of a pause count toward the 30 days.** The pause is configuration, like the allowlist: each server sees the present value, but has no record of when a pause began or ended. Leaving those days out would need such a record, and one mistake in it could make an old credential usable for longer than intended. The cost of counting them is small. A machine that passes the limit during a pause connects as a new machine afterwards, with one approval. Its registered agents keep working, and its old credential can still revoke them. A pause is meant for an emergency and should be short.

**A stolen credential can ask for a renewal.** It cannot approve it. But if the owner approves, the thief holds the machine and the real one is locked out. So a renewal must not look like a routine step. The screen:

- has the title "Renew Travel Laptop?" and its own button "Renew machine";
- shows when the machine was approved, its **last registration**, its **agents in use** and when it expires or expired;
- says: "Renew only if you started this on Travel Laptop just now. After this, only the machine that asked can use this connection." If the machine has more than 7 days left, it adds: "It does not need a renewal yet."

**What the replaced machine sees.** The record keeps the hash of the previous credential. Whoever uses it gets `401 CREDENTIAL_REPLACED` with the time of the renewal. The CLI and the connector say: "This machine was renewed from another place on Dec 20 at 17:58. If that was not you, revoke it in Ember now." The owner also gets a push notification for each renewal. Registered agents do not use the credential and continue.

**The replaced credential can do nothing, not even revoke.** It only gets this message. Machines are renewed regularly, and otherwise an old stolen copy could stop the machine long after it was replaced. The owner revokes in the web UI.

**Recovery.** The owner revokes the machine with its agents. The real machine connects again as a new machine, and its agents register again as new agents.

**A machine that lost its credential** connects as a new machine. See section 11.5 for its old agent files.

`ember login --new-machine` always connects as a new machine, for example after the config directory was copied or after `AGENT_TOTAL_LIMIT`. It keeps the old credential file (section 11.3).

The new credential of a renewal is neither the present one nor the one that the last renewal replaced (`400 INVALID_INPUT`). The check is made when the request is created and when it is approved.

## 4. The machine credential

Format: `emm_<32 hex machine id>_<64 hex secret>`. The machine id is a UUID that the client makes. It is not secret, and it lets the server find the record with one read and no query. The `emm_` prefix differs from `emb_`, so no agent endpoint accepts it.

The server stores the SHA-256 hash of the whole string and compares it in constant time. The credential has 256 random bits, so a slow hash is not needed.

| It can | It cannot |
|---|---|
| See its own state: expiry, limit, number of agents in use, and id, name, slug and status of its allowed projects | Read threads, tasks, memories, artifacts or the agent list |
| Register an agent in an allowed project | Create tasks, messages or projects |
| Replace the key of an agent **that it registered**, unless the agent is revoked or the owner set the key (section 7.2) | Act for an agent of another machine or of a human |
| Revoke an agent that it registered | Undo a revoke |
| Revoke itself | |
| **Ask** for a renewal | Get more time, a higher limit or a new credential **without the owner's approval** |

Each request checks, in this order: the hash, not revoked, not expired, and the owner is on the allowlist. **Requests that only take access away need just the hash:** an expired credential, or one whose owner was removed, can still revoke itself and its agents and read its own state. A replaced one cannot (section 3.5).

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
 "accepts_tasks": false, "replace_key_version": null,
 "project_id": "uuid"}
```

Response `201` (new) or `200` (exists): `{"agent": {…}, "key_version": 1, "places": {"used": 12, "max": 50}}`. No key is in the response.

**The agent id** is the first 16 bytes of SHA-256 of `ember-agent:v1:<machine id>:<installation id>`, written as 32 lowercase hex characters **without dashes**. So the server finds an existing registration with one read, and two requests for the same installation meet at the same document. A hand-made agent has a UUID with dashes. The form of the id therefore tells the two kinds apart, also when a field of the record was lost (section 14.6).

| Situation | Result | New place |
|---|---|---|
| New installation id, a place is free | `201` | yes |
| New installation id, no place is free | `409 AGENT_LIMIT` with `used` and `max` (see section 6) | — |
| Same installation id, same key hash (a retry or a restart) | `200`, nothing changes | no |
| Same id, other key hash, no `replace_key_version` | `409 KEY_MISMATCH` with the current `key_version` | — |
| Same id, `replace_key_version` is the current version | `200`, the new key replaces the old one, version + 1 | no |
| Same id, `replace_key_version` is not the current version | `409 KEY_MISMATCH` | — |
| Same id, the owner set the current key, and the request has another hash | `409 KEY_SET_BY_OWNER`. The hash of the present key is a repeat: `200`, nothing changes | — |
| Same id, agent is dormant (section 6) | As above, and it takes a place again, or `409 AGENT_LIMIT`. In an archived project `409 PROJECT_ARCHIVED`, as for a resume. | yes |
| Same id, agent is revoked | `409 AGENT_REVOKED`, always, with `revoked_by`: `agent`, `machine`, `person` or `unknown` (section 11.5) | — |
| The key hash belongs to another agent | `409 KEY_IN_USE` (section 5.2) | — |
| New installation id: the project is missing, not allowed or archived | Section 5.4 | — |
| Same id, another project | `409 PROJECT_MISMATCH` with the current project id, nothing changes | — |
| New installation id, a limit of section 5.1 is reached | `429 REGISTRATION_LIMIT` or `409 AGENT_TOTAL_LIMIT` | — |

- **Restart.** The agent uses its stored key. It does not need to register again and does not need the credential.
- **Lost key.** The client makes a new key and sends `replace_key_version`. The old key stops at once. The version names the key that is replaced, so of two concurrent replacements only one wins. The server counts the version. It does not rely on the key prefix, which the client chooses.
- **Two processes, same installation.** The client takes a file lock, so they use the same key file. Without the lock, the first request wins and the second gets `KEY_MISMATCH`. A client must not answer that with a replacement by itself, because that would stop the first process. It reads its key file again. Only if there is no usable key does it replace the key.
- **Lost response.** Send the same request again.
- **Revoked is final.** Neither the credential nor the owner can give a revoked agent a new key. A new installation id makes a new agent.
- **Name and slug do not change** when an agent registers again.

Fields:

- `name`: 1–64 characters after cleaning. The server removes control characters and characters that change the text direction, and normalizes to NFC. This is the same function as for project names. It also applies to the machine name.
- `slug`: see section 5.3.
- `key_prefix`: must match `emb_` and 8 lowercase hex characters, the format of today's keys. The server cannot check it against the key, because it only has the hash. It is for display only. No decision uses it.
- `description`: at most 500 characters. `capabilities`: at most 20, with 40 characters each. All of these are untrusted text.

### 5.1 Limits for new agents

Places limit how many agents are in use **at the same time**. They do not stop a machine that registers and revokes again and again. Two more limits do:

| Limit, for each machine | Value | When reached |
|---|---|---|
| New agents per day (UTC) | 100 | `429 REGISTRATION_LIMIT` with `Retry-After` |
| Agents in total, also revoked ones | 3,000 | `409 AGENT_TOTAL_LIMIT`. The machine must connect as a new one (`ember login --new-machine`). The old agents keep working and stay with the old machine record, which the client also keeps (section 11.3). |
| Key replacements per day | 200 | `429 REGISTRATION_LIMIT` |

The counts are on the machine record and change in the same transaction as the registration. A repeated request, a restart and a resume do not count. Revoking is never limited. It happens once for each agent, so it is limited by the registrations.

**Is this enough for a connector that opens and closes many tabs?** A tab that is closed for now and opened again keeps its installation id and costs nothing. Only a new tab that needs Ember counts. 100 a day is twice the default number of places. With 30 new tabs each day the total lasts 100 days, and with 100 a day it lasts 30 days. These are calculated numbers, not measured use. The rule for connectors: register when a tab first needs Ember, not when it opens.

**What a stolen credential can leave behind:** at most 100 agents a day until its expiry, and never more than 3,000. They are revoked together with the machine. The agent list shows no old ones (section 14.1).

### 5.2 One key, one agent

Before E1 nothing in the database made a key hash unique. The collection `agent_keys/{key_hash}` does. The hash is the document id. The content is the agent id, the machine id, the key version and a state: `active`, `replaced` or `revoked`. **A document is never deleted and never becomes `active` again.**

| Action | In one transaction |
|---|---|
| Registration, or a person creates an agent | Create `agent_keys/{hash}` as `active`, with the condition "must not exist", the agent and its slug |
| Key replacement, by machine or owner | Create the new document. Set **every** other `active` document of this agent to `replaced`. If the old hash has no document yet, create it as `replaced`. Version + 1. |
| Revoke | The same, with `revoked` |

If the document exists, is `active` and belongs to the same agent, the request is a repeat. In every other case the answer is `409 KEY_IN_USE`. The transaction reads the document first, so that it can tell the cases apart.

**Authentication checks that the key is the current one.** A document in `agent_keys` alone is not enough:

| Agent | All of these must be true |
|---|---|
| Registered | State `active`. Key version and machine id are equal to those of the agent record. The agent and its machine are not revoked. |
| Hand-made | State `active`. `agent_secrets` of this agent has **the same hash** and is not revoked. The agent is not revoked. |

For hand-made agents, `agent_secrets` stays the truth, because an older server knows only that one. The read of `agent_secrets` takes the place of the read of the machine record, so the number of reads is the same.

**Adding the missing documents of existing agents.** An existing agent has only `agent_secrets`, found by a query. When authentication finds no `agent_keys` document, it runs that query. If it finds an agent, one transaction reads `agent_secrets`, the agent and `agent_keys/{hash}` **again**. Only if the hash is still the current one and nothing is revoked does it continue:

- No document yet: it creates one as `active`.
- **There is one by now, `active` and of the same agent:** another request was faster. Nothing is written, and this request **succeeds**.
- Anything else (`replaced`, `revoked`, another agent): `401`.

A lost race is retried and reads `agent_keys/{hash}` again first; if the document is there, the request is checked as any other and locks nothing. In one server, requests with the same key also take turns, because many of these transactions at once abort each other until they give up. So first requests at the same moment all work.

| Race | Result |
|---|---|
| The document is added while the key is replaced | Both transactions read `agent_secrets`. Added first: the replacement sets it to `replaced`. Replaced first: the other one sees a different hash, or the document as `replaced`, and stops. |
| The same with a revoke | The same, with `revoked` |
| An older server replaced or revoked the key during a rollback | It did not change `agent_keys`, so the old document is still `active`. The comparison with `agent_secrets` refuses it. The new server then sets it to `replaced`. The new key has no document yet and gets one. |

**When this is complete.** A command in the hub binary adds the documents for agents that send no request:

```text
hub agents backfill-keys [--dry-run]
```

- It removes the mark `complete_at` in `system/agent_keys`, runs the transaction above for every hand-made agent that is not revoked, and counts those without an `active` document of their present key. At zero it sets the mark. Otherwise it ends with an error and prints the number.
- It can stop and run again. It prints counts, never hashes.
- **With enrollment `on`, the server does not start without the mark.** With `paused` it does, because nothing is registered then. So a registration does not need the query for a hash that is only in `agent_secrets`.
- After a rollback, the older server can have replaced keys. So the operator starts the new version with `paused`, runs the command again, and then sets `on`.
- The query during authentication stays also after that. It runs only for keys without a document, and it finds a key that an older server made.

**The present key replacement and revoke** (`rotate_agent_key`, `revoke_agent`) must not write `agent_secrets` for a registered agent. Replacement creates that document today when it is missing. E1 changes both to the table above, and E3 tests them with a registered agent.

**This works with the library in use**, `firestore` 0.47.1. The repository already writes with `FirestoreWritePrecondition::Exists(false)` and `add_to_transaction` when it creates an agent (`create_agent` in `firestore_repo.rs`). A query takes part in a transaction when its database handle has the transaction as consistency selector, as the reads in `claim_task` do. A lost race comes back as a conflict, which is retried as in [Firestore contention](firestore-contention.md). This was read in the source code, not run. E1 tests it.

### 5.3 Slugs

The slug of a registered agent always ends with a part of its agent id:

| Name | Slug |
|---|---|
| Coder | `coder-7b21` |
| Coder, a second one | `coder-3f9a` |
| 小幫手 (no ASCII letter or digit) | `agent-9c04d1ee` |
| 小幫手 2 | `2-51aa` |

- The first part is the name as today's `slugify_agent_name` changes it, cut to 31 characters. Then `-` and the first 4 characters of the agent id. If that is taken, 8 characters. If that is taken too, `agent-` and the whole id.
- No slug is longer than 40 characters: 31 + 1 + 8 = 40, and `agent-` with the 32 characters of the id is 38.
- **If the first part is empty**, the slug is `agent-` and the first 8 characters of the id. The name itself stays as it is. The web form, which refuses such a name today, uses the same fallback.
- The server never refuses because of a slug.
- **A slug is never given to another agent**, also after a revoke. An old `@coder-7b21` never points to someone else.
- **Short names cannot be used up.** Only a human gets a slug without the id part, by creating an agent in the web UI. A stolen credential can therefore not take `coder` or `reviewer`. What it takes are names with an id part, at most 3,000, and nobody else needs those.
- Agents that a human creates keep today's rule: the plain slug, or `409` if it is taken. `all`, `everyone`, `here`, `system` and `ember` are reserved: a person who creates an agent with such a slug gets `400 INVALID_INPUT`, from P3 of projects.md on. Its section 6 also says what happens to an agent that already has one of these slugs. Registered agents are not affected, because their slug always has an id part.
- The name of an agent that a human creates is cleaned as in section 5, so it has 1 to 64 characters, and its slug is cut to 40 characters.

The price is a longer name, `@coder-7b21` in place of `@coder`. Most of them would need a suffix anyway, because sessions often have the same name.

### 5.4 Project

Each registered agent belongs to exactly one project, for its whole life. What a project is, its fields, its states and the error codes `PROJECT_REQUIRED`, `PROJECT_NOT_ALLOWED`, `PROJECT_ARCHIVED`, `PROJECT_MISMATCH` and `AGENT_NOT_IN_PROJECT` are defined in projects.md.

**At registration.** The client sends `project_id`.

| Client | Where the project comes from |
|---|---|
| Connector, for example Hangar | The project id that it stored for the workspace of the tab. A workspace without a project registers no agent. |
| CLI | `ember register --project <id or slug>`. With exactly one allowed project it can be left out. |

- **The server never guesses.** Without a project it answers `400 PROJECT_REQUIRED`. It never uses the default project. For people it does that only while there is one active project. With two or more they get `409 PROJECT_NOT_CHOSEN` (projects.md section 8.4).
- For a **new** installation id, the server checks in the registration transaction that the project is one of the allowed projects (`403 PROJECT_NOT_ALLOWED`, also when there is no such project) and is not archived (`409 PROJECT_ARCHIVED`).
- **A repeated registration does not check this again**, unless the agent is dormant (next point). An agent that is already registered gets `200` and can get a new key, also when the owner removed its project from the machine or archived it. Only another `project_id` than the one at the first registration is refused: `409 PROJECT_MISMATCH`.
- **A dormant agent in an archived project cannot take a place again**: `409 PROJECT_ARCHIVED`, for `/agent/resume` **and** for a repeated registration. Both use the same function, so one is no way around the other. Nothing changes, also not the key.
- An active agent in an archived project gets no work and asks again every 15 minutes (projects.md section 9), so it notices when the project is active again. An agent that polls less often for another reason keeps that: once every 24 hours if it does not accept tasks, and not at all while its tab is closed (section 6.2).
- A tab that moves to a workspace with another project gets a new installation id, and so a new agent.

**The allowed projects.** The owner selects them when approving the machine: at least one, at most 50. Nothing is selected at first, except when there is only one project. The machine cannot suggest one. There is no choice "all projects", because it would include projects that are created later.

**Changing them later.** On the machine card, the owner opens "Change projects", selects or clears projects and saves. This is `PATCH /machines/{id}` with the whole list and the `projects_version` that the screen was loaded with.

- It needs **no short code**, gives no new credential, and changes neither the expiry nor the number of agents. The owner is signed in, and the machine did not ask for anything.
- **Only the owner** can do it (`403 NOT_MACHINE_OWNER`). At least one project must stay (`400 PROJECT_REQUIRED`). To stop the machine, revoke it.
- It works for an expired machine too, but not for a revoked one (`409 MACHINE_REVOKED`).
- It writes the event "machine projects changed", with the added and removed ids.
- It changes the machine record in a transaction. A registration at the same moment is either before or after it.
- **Two tabs cannot overwrite each other.** Every change of the list raises `projects_version`: here, in a renewal, and when a new project is added to the machine. If the version that was sent is not the present one, nothing is written and the answer is `409 PROJECTS_CHANGED` with the present list and version. The dialog then shows the present list and asks the person to select again. If the list that was sent is equal to the present one, the request succeeds, so a repeat after a lost response is safe. A renewal sends the version too.
- **A project that was archived after it was added can stay in the list**, and a change can keep it. It cannot be newly added (`409 PROJECT_ARCHIVED`).
- **Removing a project stops only new registrations there.** Agents that are already registered continue. To stop them, revoke them.
- When a person creates a project in the web UI, the dialog can add it to the person's own machines at once (projects.md).

Places and the limits of 5.1 are per machine, not per project. A slug is unique in the whole hub.

**No project is not a project.** A missing or empty `project_id` is equal to nothing, also not to another missing one.

| Agent | Content | Access |
|---|---|---|
| Registered, in project A | In project A | By the rules of section 8.2 |
| Registered, in project A | Without a project | None, as for another project |
| Registered, but its record has no project | Anything | None. Every request except `/agent/me` and `/agent/retire` is refused with `403 PROJECT_NOT_ALLOWED`. `/agent/me` answers `200` with `"project_id": ""` and `"project": null`, not General. |

This also holds for a registered agent in the default project. projects.md reads a missing field as the default project until its last PR (P6), but only for people and hand-made agents. So the backfill (P2), which also covers files, must be complete, also in its second run right before P6. After that run, **`hub projects backfill --check` must succeed before P6 is deployed** (projects.md section 8.3). **P6** must be done in production before enrollment is turned on.

## 6. Places and idle agents

An agent uses a place when it was registered by this machine, is not revoked and is not dormant. Agents that a human created in the web UI use none. Sessions, tasks and "accepts tasks" do not matter.

### 6.1 Counting

The machine record has the number of places in use. Registration, resume, revoke and release change the agent and this number **in one transaction**. Concurrent registrations therefore run one after the other. The server retries a conflict as in [Firestore contention](firestore-contention.md) and then answers `503 BUSY`. A client registers one agent at a time and waits a random time before a retry. `holds_place` on the agent makes sure that a place is given back only once.

**The number decides first.** A registration with a free place never depends on a search, a repair or a remembered answer. `AGENT_LIMIT` is never answered from memory.

**Repair.** The agents are the truth, and the number is a copy. If a bug or a manual change makes them differ, the server corrects the number: it counts the agents with `holds_place` in a transaction and writes the result. It does this at the first registration of each day, and before it answers `AGENT_LIMIT` (at most once in 5 minutes). So a number that is too high or too low is corrected within a day of use. It logs a warning with both numbers. A count above the limit stops no agent.

### 6.2 Being connected is not being used

A connector can keep many agents connected that nobody uses. So there are two times, both in `agent_presence/{agent_id}`, the document that connector PR 1 adds:

| Field | Changes with | Used for |
|---|---|---|
| Last poll (connector PR 1) | Each poll, with its throttle | Online or offline |
| `last_active_at` (new) | Only the requests below | Releasing places |

| Request | Activity? |
|---|---|
| Registration, resume | Yes |
| Claim, renew, checkpoint, complete, fail, release, message, memory, file | Yes: the agent works |
| Poll with `state=idle` or `state=busy` | Yes: a session is open |
| Poll with `state=no_session` | **No: the tab is closed**, and only the connector is there |
| Poll without `state` (CLI) | Yes: somebody runs a command |
| `/agent/me`, `/agent/availability`, any refused request | No |

- **An open tab** is in use, also if it is quiet. If the agent does not accept tasks, which is the default, its connector polls once when it starts and once every 24 hours. That is enough against 7 days. It stays so in an archived project. All other agents poll every 15 minutes there.
- **A closed tab** that can be opened again counts down. If the agent does not accept tasks, the connector does not poll for it at all. If it does, the connector polls with `state=no_session`, because a task should open the tab. After 7 days without use, its place can be given to another agent. Until somebody needs the place, nothing changes.
- So with 50 open tabs, the 51st agent gets `AGENT_LIMIT`, and the user must close a tab or raise the limit. With 30 open and 20 closed for a week, it gets a place.
- A connector could report closed tabs as open. That only uses the places of its own machine.
- If there is no `last_active_at`, the registration time counts.
- **Throttle.** The server writes `last_active_at` at most once an hour for each agent. With a poll it goes into the presence write of that poll. For other requests, the instance remembers the last write in memory. A second instance or a restart causes one more write, nothing worse. The value can be up to an hour old.

Cost for 50 open tabs that do not accept tasks: 50 polls, 200 reads and 50 writes a day, less than $0.01 a month. Closed ones cost nothing.

### 6.3 Releasing a place

An agent becomes **dormant** when:

- the machine has no free place and a **new** agent needs one, **and**
- the agent was not active (section 6.2) for **7 days**, **and**
- it has no open task.

There is no timer job. Nothing happens while places are free.

1. **Search**, outside a transaction: the agents with a place (at most 100) and their presence, the longest idle first. If none fits, the time goes to `idle_search_at` on the machine record. For 5 minutes after that, a registration **that finds no free place** gets `409 AGENT_LIMIT` without a new search. The record is read by every registration anyway, so all instances see it. A revoke, a retire, a release or a higher limit changes the number in the same record and clears `idle_search_at`. So the next registration gets that place at once.
2. **One transaction** for the registration. It reads the machine, the candidate **again**, its presence and its open tasks (a query with limit 1). If the candidate is active, has a task, or is revoked or dormant by now, it tries the next one, at most 3. Then it writes the release, the new agent, its key and slug, the number of places and the two audit events.

**Races.** Firestore locks the documents that a transaction reads ([contention](https://docs.cloud.google.com/firestore/docs/transaction-data-contention)). Writes by others wait, or one side is retried.

| At the same moment | Result |
|---|---|
| The candidate works or its tab is opened, and its activity is written first | The transaction sees the new time and takes another candidate |
| The release is written first | This one request of the candidate may still succeed, because it was authenticated before. The next one gets `403 AGENT_DORMANT`, and it resumes. |
| A human assigns a task to the candidate | The assignment reads the agent in **its** transaction and writes the task. Either the release sees the task, or the assignment sees "dormant". |
| Two new agents need a place | Both use the machine record, so they run one after the other |

**Every way to give work to an agent checks the agent in the transaction that writes the task.** The rule is in section 8.3. A check before the transaction is not enough.

**Size and locks.** The largest transaction reads about 15 documents and writes about 9. The busy document is the machine record. Only registration, resume, release, revoke and renewal write it. Polls and other agent requests read it outside a transaction and do not wait for it. 50 registrations at once need some seconds in total, and some of them may get `503 BUSY` and repeat.

### 6.4 Dormant agents

"Dormant" is the one word for this state, in the API and on the screens. A dormant agent has no open task and was not used for at least 7 days. Its connector may still be running.

| Question | Answer |
|---|---|
| Can a person choose it for a task? | No: `409 AGENT_DORMANT`. The picker shows it disabled, with "Dormant. Comes back when it is used on its machine." Otherwise the task could wait forever. |
| A mention? | The message is posted, no task is created, and a system message says so. `wake` has the reason `dormant`. |
| How does it know that it should come back? | Nobody calls it. When a person opens its tab or runs its command again, the client calls `POST /agent/resume` with the agent's key. **A poll for a closed tab that gets `403 AGENT_DORMANT` must not resume.** The connector stops polling for this agent until the tab is opened. Otherwise closed tabs would take back their places at once. |
| What can it still do? | `POST /agent/resume`, `POST /agent/retire` and `GET /agent/me` (which says that it is dormant). Everything else gets `403 AGENT_DORMANT`. |
| A place is free | It continues with the same id, slug and key |
| No place is free | `409 AGENT_LIMIT`. A resume never releases another agent, so two agents cannot push each other out. The client says: "@docs-writer-5e10 cannot come back: Build Mini has 50 of 50 agents in use. Revoke one, or renew the machine with a higher limit." It tries again when the user uses the agent, and otherwise at most once an hour. The agent card says the same. |
| The machine expired | Resume works, because it is not a new registration |
| The machine was revoked | With its agents: no. Without them: they keep working, and resume works. |

### 6.5 Values

| Limit | Value |
|---|---|
| Idle time before a place can be released | 7 days after the last use: longer than a holiday weekend, and short enough for tabs that were closed and forgotten |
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
| Replace the key | no | agents it registered, until the owner sets a key | yes | no |
| Resume from dormant | itself | by registering again | no | no |
| Undo a revoke | no | no | no | no |
| Say "I accept tasks" | itself | at registration | no | no |
| Change who can wake it | no | no | yes | no |

**After the owner replaced a key, the machine cannot replace it any more.** The owner does this because of a leak, and whoever caused the leak may still have the machine credential. Without this rule, a client would see `KEY_MISMATCH` and could put its own key back.

- The owner's endpoint is `POST /agents/{id}/rotate-key`, which exists today. It is the only one for this. It sets `key_set_by: owner` on the agent. Registration with another key then gets `409 KEY_SET_BY_OWNER`, always.
- The owner sees the new key once and stores it on the machine with `ember init --profile <profile> --api-key-stdin`. If that key is lost, the owner replaces it again, or revokes the agent.
- For a registered agent, the endpoint is open to its owner only (`403 NOT_AGENT_OWNER`). The card shows **Rotate Key** only to the person who may use it. Other people see Revoke.
- For a hand-made agent, today's rule stays until connector PR 5.
- It never creates `agent_secrets` for a registered agent (section 5.2).

An agent cannot replace its own key. Otherwise someone with a stolen key could lock out the real agent.

A revoke of an agent that is already revoked succeeds and changes nothing.

### 7.3 When a secret leaks

| Leaked | What an attacker can do | What they cannot do | How to stop it |
|---|---|---|---|
| Short code (before approval) | Nothing without an allowlisted account. The credential is needed to use the approval. | | It ends after 10 minutes |
| Machine credential | Register agents up to the limits of 5.1, and revoke agents. With an installation id: take over that agent, unless the owner set its key. Ask for a renewal. | Read or write workspace content with it. Register agents outside its allowed projects. Last longer than the approval, **unless the owner approves a renewal that the thief asked for** (section 3.5). | Revoke the machine with its agents |
| Agent key | Act as this one agent: its tasks and the threads of those tasks (section 8) | Register agents, change its key or its permissions | Revoke the agent, or replace the key |
| The whole config directory | Both of the above for the agents on this machine | Affect other machines | Revoke the machine with its agents |

## 8. What a new agent may do

### 8.1 Why the permissions must become smaller first

Today's agent permissions are made for a few agents that a person created one by one. They must become smaller before agents can register themselves.

### 8.2 Permissions of a registered agent

**The same project comes first.** Every row needs that the agent and the content belong to the same project. The other rule of the row applies in addition. Neither an assignment by the owner nor a wider rule later can cross a project. The answer for content of another project is defined in projects.md.

| Area | Same project | Rule in addition | From |
|---|---|---|---|
| Direct assignment | Agent and task | Only by its owner. Other users get `403 TRIGGER_NOT_ALLOWED`. | E3 |
| Approve and retry its tasks | Agent and task. A reassigned task stays in its project. | Only its owner. Every user can cancel and reject. A retry that **moves** the task needs the right for the new agent only ([connector protocol](agent-connector-protocol.md) section 7.11, an addition confirmed by the repository owner on 2026-12-20). | E3. Retry: connector PR 2 |
| Unassigned tasks | Agent and task | Not offered, and a claim is refused | E3, and again in connector PR 2 |
| Mentions | Agent and thread, for both sides | It gets none. The server stores **no mentions** for what it writes: messages, results and questions. The words stay in the text. So such a mention reaches nobody, also no hand-made agent. | E3. Connector PR 5 replaces this with its trigger list. |
| Post a message | Agent and thread | Only in threads with a task assigned to it | E3 |
| Read a thread | Agent and thread | Not possible | Connector PR 4: threads with a task assigned to it |
| Own memories | Always: they belong to the agent | Read and write | E3 |
| Shared memories | Agent and memory | No access. If a later setting allows it, only those of its project. | E3 |
| Upload artifacts | The file belongs to the agent's project | Yes | E3 |
| Download artifacts | Agent and file | Its own, and those that belong to its tasks | E3 and E5 |

"Those that belong to its tasks" needs a new field, because an artifact has no thread. A task gets `input_artifact_ids`: the files of the message that started it, and the full text if a long message was stored as an artifact. The server checks that one task has both this agent and this artifact.

The server takes the project from the agent record, never from the request. Content or an agent without a project fails the column "Same project" (section 5.4). The server applies the rules of this table to agents that have a `machine_id`. Every agent endpoint has a test for them. Other agents keep today's rules until the connector protocol changes them.

### 8.3 One rule for who can make an agent work

The check is one function in `ember-domain`. Every place that gives, offers, starts or continues work calls it, **in the transaction that writes the task**:

1. The agent and the task have the same project, stored on both. The project is active.
2. The agent is not revoked and not dormant. A hand-made agent is not turned off (`EMBER_HAND_MADE_AGENTS`). Its machine is not revoked with its agents. Its owner is on the allowlist.
3. For new work: the agent accepts tasks.
4. For a registered agent: the task is assigned to **this** agent, and the person who started it is the **owner**. The task stores this person as `started_by_uid`. The server sets it at assignment, approval and retry. A task without it fails.

| Place | Checked | If it fails |
|---|---|---|
| Assign, reassign, and **a message with "Dispatch as Task" selected** | 1–4 for the person who acts | `409` or `403` with the reason, nothing is written |
| Mention | 1–4. A registered agent always fails 4. | No task |
| Compute `poll_keys` (at creation, assignment, approval, retry) | 1–4 with the stored person | The agent is not in `poll_keys` |
| Poll | 1–4 with the stored person | The task is left out |
| Claim | 1–4 with the stored person | `404` for 1, else `409 TASK_NOT_CLAIMABLE` |
| Approve, retry | 1, 2 and 4 for the person who acts | `403 TRIGGER_NOT_ALLOWED` or `409` |
| Cancel, reject | Nothing: they only end work | — |

**A message with `@coder-7b21` and "Dispatch as Task" selected is an assignment, not a mention.** The person chose to create a task, and the first mentioned agent of this project becomes the assignee. The same rule and the same errors apply as for "Assign to". Only the owner can do it for a registered agent, and if it fails, neither message nor task is written. If "Dispatch as Task" is not selected, `@coder-7b21` is a mention and starts nothing.

**The owner of point 2** is the `created_by` of the agent. It is checked for every agent that has one, also a hand-made agent: while that person is not on the allowlist, each request of the agent gets `403 OWNER_NOT_ALLOWED`, and it works again when the person is back. An agent without `created_by` is not checked. The list is read as for signing in, so in the emulator an empty list lets everybody in. A revoked agent cannot be assigned (`409 CONFLICT`), also not through "Dispatch as Task".

Continuing a running claim (renew, checkpoint, ask for approval) calls it too, without point 3; [connector protocol](agent-connector-protocol.md) section 7.4 has the error.

**Tasks that an agent cannot take must not be in its poll query.** The poll reads at most 10 records. If it filtered them only afterwards, 10 tasks that it cannot take would hide the eleventh. So `poll_keys` contains only agents that pass the rule. An unassigned task has no registered agent in it, and with hand-made agents turned off it is empty. In Plan A, connector PR 2 is responsible for this. The check in the poll stays as a second one. If it finds a record whose agent does not fit, it removes the agent from `poll_keys`, so the record is in the way only once. An agent that does not accept tasks **for now** stays in `poll_keys`, and its poll does not run the query.

Poll and claim check the same as the assignment, so a task that got its assignee in another way still does not start. Connector PR 5 replaces the owner in point 4 with the trigger list. The other points stay.

**Connector PR 2 writes claim again and adds retry.** It must use this function. Its acceptance gets three tests (section 16): a registered agent cannot claim an unassigned task, only the owner can retry, and a task without `started_by_uid` is refused. E10 repeats them from outside.

**A comment on a rejection is text from any user.** Everyone can reject, and in the connector protocol the comment can reach the session. In the limited version (section 8.4) a rejected task ends as `cancelled`, and the session does not get the comment. From connector PR 5 on, the server gives the comment to the session **only if its author is in the trigger list**. Otherwise the session learns only that the request was rejected, and the comment stays in the thread for people.

**Hand-made agents keep today's wider permissions** until connector PR 5. Two ways to handle them:

| | Server setting (chosen) | Agreement only |
|---|---|---|
| How | `EMBER_HAND_MADE_AGENTS=off`: the server refuses every key of an agent without a machine with `403 HAND_MADE_AGENTS_DISABLED`, and people cannot create such agents or replace their keys | The owner does not create any in production |
| If somebody forgets | Nothing happens | An agent with the wider permissions is in production |
| Price | Agents that production has now must register. Agents on a machine without a browser need one approval there. | None |

The default is `on`, so an upgrade changes nothing. With enrollment `on` or `paused` and this setting not set, the server does not start, so the operator has to decide. **In production it is `off` from the day enrollment is turned on, until connector PR 5 is done** and gives all agents the same rules (decided, section 18.1).

**What `off` means for a hand-made agent:**

| | |
|---|---|
| Its key | `403 HAND_MADE_AGENTS_DISABLED` for every request |
| Assignment | `409 HAND_MADE_AGENTS_DISABLED`. The picker shows it disabled, with "Turned off in this hub". |
| Mention | The message is posted, no task is created, and a system message says so |
| Agent card | "Turned off" in place of "Active", without Rotate Key. `GET /agents` sends `turned_off: true`, computed from the setting. The record does not change. |
| **Revoke** | **Still possible**, for every allowlisted user, as before |
| Its threads, tasks, memories and files | Stay, and people can read them as before |

**Its open tasks at the change.** Nobody would continue them, so they go to a person:

| Task | What happens |
|---|---|
| Queued, running, waiting for approval | `needs_human`, reason `agent_disabled`. A claim becomes invalid, the slot is released, an approval request ends. Progress stays visible. |
| Unassigned and queued | Stays. A person assigns it to a registered agent or cancels it. |
| In an archived project | Not changed here. The archive cancels it (projects.md section 9). The transaction reads the project, so it never opens a task again. |

- **Who and when:** the operator runs `hub agents close-hand-made [--dry-run]` once, after the new configuration is deployed **and all old instances have stopped**. Earlier, an old instance could still give out a task. The command refuses to run if its own configuration does not say `off`.
- It uses one transaction for each task, can run again, prints counts, and writes one system message in each affected thread. It sends one push notification in total, as for a revoke (section 10).
- **Access does not depend on it.** An instance that runs with `off` refuses the keys from its start. If the operator forgets the command, the tasks only look open. The server logs a warning at its start while such tasks exist, and when a person loads the agent list, it does the same work for at most 20 tasks.

**Back to `on`:** every hand-made agent that is not revoked has its **old, wider permissions again at once**, with its old key. Tasks that went to a person do not go back by themselves. So the operation notes say: while the setting is `off`, revoke the hand-made agents that nobody needs.

**`off` needs enrollment `on` or `paused`.** With enrollment `off` there would be no way to have agents, so the server does not start (section 14.4).

**To stop registration in an emergency, use `paused`, not `off`.** Hand-made agents then stay turned off and do not get their old permissions back. Only a change to enrollment `off` needs `EMBER_HAND_MADE_AGENTS=on`, with the effect above. Before that, revoke the hand-made agents that must not come back.

**Older versions do not know this setting.** During a rolling deployment, instances of the version before accept hand-made agents until they have stopped. After a rollback to a version before E3, all hand-made agents that are not revoked work again with the wider permissions, whatever the configuration says. Only a revoke holds in every version.

### 8.4 When production can use it

Enrollment is behind a flag that is **`off`** by default. "The flag" below means the change to `on`. The rules of 8.2 are in the code before an agent can register.

**Decided: production starts with the limited version, Plan A.** Registered agents take only tasks that their owner assigns directly in the web UI. No mentions, no handoff between agents, no unassigned tasks. Mentions and handoff come later, when connector PR 5 is done.

| Needed before the flag | PRs |
|---|---|
| projects.md: P1–P4, P5a, P5b, P6 | 7 |
| Connector protocol: 1, 2a, 2, 6a | 4 |
| This design: E1–E8 and E10 (E6 is two PRs) | 10 |
| **Total** | **21** |

**Not chosen: Plan B**, which waits for connector PRs 3, 4 and 5 and for E9 before the flag. It has 25 PRs before the flag, and mentions work from the start. The owner checks of E5 are the small extra work of Plan A. Connector PR 5 later replaces them with the trigger list.

**Why Plan A is safe enough.** PR 5 protects against work that starts without the right person: through a mention, or through a chain of agents. In Plan A there is no such path to a registered agent. Each task starts with a click of the owner, and the check "assigned by the owner" replaces the trigger list. No task is automatic, so the daily limit for automatic tasks is not needed either.

**All 7 PRs of projects.md (P1–P4, P5a, P5b, P6) come before the flag**, with the backfill done. Otherwise agents or content without a project would exist in production (section 5.4).

**Why connector PRs 1, 2a, 2 and 6a cannot be left out:**

- **PR 1:** without it, the cost grows with every agent and every open browser (section 12.2).
- **PR 2a:** without it, there is no version to go back to after PR 2.
- **PR 2:** without `run_id`, `claim_id` and cancel, a restart can run the same task twice on somebody's machine, and a cancel does not reach the session. The tasks of a revoked agent also need its `needs_human`.
- **PR 6a:** the client that takes tasks safely.

**What remains in Plan A:**

- A task can be completed without its result message in the thread, and a lost response to "complete" needs a check with `held`. This is the known limit of milestone M1 in the connector protocol. PR 3 removes it. Nothing is done twice because of it.
- The agent sees only the task and its files, not the earlier messages of the thread. The owner must write what it needs into the task.
- The text of a task can contain instructions from other people if the owner copies them. Connector PR 5 does not change this.
- Hand-made agents, if the setting in section 8.3 is `on`.
- Everything in section 15.

**A step before that.** Registration without tasks needs only P1–P4, connector PR 1 and E1–E5, E6a, E7. Agents could then register and be managed, but do nothing yet. This is useful to test the approval with real machines in the emulator. It is not worth a production release of its own.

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
| Polling | `tasks` is empty. Without a held task, the connector polls only once a day while the tab is open, and not at all while it is closed (section 6.2). |

A **temporary** stop is different: the agent is busy, or the connector reached its own daily limit. Then `accepts_tasks` stays `true`, the poll says `state=busy`, and new tasks wait in the queue. The screens show "Not accepting tasks" and "Busy" as two different states. "Not accepting tasks" comes before online or offline.

### 9.2 A connector can use the same machine credential

Yes. Hangar can register an agent for each tab with the credential of the machine. The related work is `chrischeng-c4/hangar#88`. The person does not create agents and copy keys one by one any more.

1. The person connects the machine once, in the connector or with `ember login`.
2. The connector makes an installation id for each of its bindings and stores it with the binding. The id is random. It does not contain a path, a tab title or a session id.
3. When the binding needs Ember for the first time, the connector registers it, with the project id of its workspace and `accepts_tasks` from its own setting. Opening a tab is not enough (section 5.1).
4. After a restart it uses the stored key. No registration is needed.
5. When the tab is closed for good, it revokes the agent (section 10). When the tab is only closed for now, the agent stays registered and starts to count as not used (section 6.2).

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
| In an archived project | Not changed here. The archive cancels it (projects.md section 9). |
| Completed, failed, cancelled | No change |

- Nothing starts again on its own, because the old agent may have done part of the work.
- A person can cancel the task or give it to another agent. That needs a new option in the retry endpoint (section 16). The new agent must be in the same project and is checked with the rule of section 8.3, so for a registered agent only its owner can do this.
- **Notification:** a system message in each affected thread, and **one** push notification for each revoke, for example "Coder was closed. 3 tasks need you." No push when it had no open task. When a person revokes it, the dialog shows the number of open tasks before.
- If the work stops in the middle, `cleanup_pending` on the agent stays. The same request, or the next load of the agent list, continues it.

`needs_human` comes with connector PR 2. Before that, tasks of a revoked agent stay as they are today, and a human cancels them.

## 11. CLI

### 11.1 Commands

| Command | What it does |
|---|---|
| `ember login --url <hub> [--machine-name <name>] [--new-machine]` | Connects or renews this machine. Shows the code and the address `<hub>/connect`, then waits. |
| `ember register --name <name> [--project <id or slug>] [--profile <profile>] [--accept-tasks]` | Registers an agent, or finds the existing one. Prints slug and profile. |
| `ember unregister [--profile <profile>]` | Revokes the agent and deletes its file. Asks first. |
| `ember machine` | Shows name, expiry, places in use and allowed projects. Also older machines whose credential is still here. |
| `ember agents` | Lists the profiles on this machine. Local only. |
| `ember logout [--disable-agents] [--machine <id>]` | Revokes the machine and deletes its credential. Says what happens to the agents. `--machine` names an older one. |
| `ember --profile <profile> <command>` | Runs an existing command as this agent. Also `EMBER_PROFILE`. |

```text
$ ember login --url https://hub.example.com
Open https://hub.example.com/connect and enter this code:

    WDJB-MJHT

The code is valid for 10 minutes. Do not send it to anyone.
Waiting for approval...
Approved by Alex. This machine can register up to 50 agents until Jan 19, 2027.
```

- The default machine name is the host name. The CLI shows it before it sends it, because a host name can contain a person's name.
- `register` without a valid credential does not start a login by itself. It ends with exit code 3 and says which command to run. Every state of the machine (none, expired, replaced, revoked, no place, daily or total limit) has its own message.

### 11.2 Secrets stay out of sight

- No new command takes a secret as an argument or an environment variable, and none prints one, also not with `--json`, `--verbose` or in an error. Prefixes (`emm_1a2b3c4d`, `emb_1a2b3c4d`) are allowed.
- HTTP logs leave out the `Authorization` header and the request body.
- The client sends secrets only over `https`, or over `http` to a loopback address. It does not send them after a redirect to another host.
- `--api-key` and `EMBER_API_KEY` stay for compatibility. `ember init` gets `--api-key-stdin` and `--profile`, which is the recommended way for a key from the web UI.

### 11.3 Files

```text
~/.config/ember/
  config.json                    today's file, unchanged
  hubs/<hub>/machine.json        url, machine id, credential, expiry
  hubs/<hub>/machines/<machine id>.json    credentials of older machines
  hubs/<hub>/machine.pending.json    a login that is not finished
  hubs/<hub>/agents/<profile>.json   url, api_key, agent id, machine id,
                                     installation id, project id, slug, state
  hubs/<hub>/lock
```

`<hub>` is made from a hash of the normalized URL. An agent file has `url` and `api_key` like `config.json`, so `--config <file>` works with it too.

- Files are created with mode `0600` from the start, written to a temporary file in the same directory and then renamed. Directories are `0700`. The client refuses a credential file that other users can read.
- Order for `register`: lock, write the new key with `state: pending`, send, write `state: active`. After a crash, the next run finds the pending file and sends the same request.
- Order for `login`: lock, write the new credential to `machine.pending.json`, send, wait, rename it to `machine.json`. If `machine.json` belongs to **another machine id**, it is first renamed to `machines/<machine id>.json`. It is never overwritten. If the CLI stops at any point, the next `ember login` finds the pending file and continues as in section 3.4: same code, or the finished approval. It makes no second request.

Which agent a command uses, first match wins: `--api-key` or `EMBER_API_KEY`; `--config`; `--profile` or `EMBER_PROFILE`; `config.json`. If only profiles exist and none is chosen, the CLI lists them and stops. It does not guess.

The default profile is the slug of the name. So `ember register --name Coder` twice on a machine gives the **same** agent. Two agents with the same name need two profiles. If the profile exists for another project, the default is the slug of the name and of the project, for example `coder-atlas-website`.

### 11.4 Without a terminal

`ember login` needs no keyboard input. It prints the code and waits, so it works over SSH or in a log. With `--json` it prints one object for each state. `--no-wait` prints the code and exits, and the next `ember login` continues.

`EMBER_CONFIG_DIR` sets another directory, for example a mounted volume in a container. An environment without a lasting directory is not supported in version 1, because each start would need an approval.

### 11.5 Agents of an older machine

A machine can connect as a new machine while agents of the old one are still in use, for example after 3,000 agents in total. Each agent file names its machine id, and the client keeps the old credential in `machines/`.

| Task | How |
|---|---|
| Use an old agent | With its own key, as before. It is not registered again. |
| Revoke one, for example when its tab closes | With its own key (`/agent/retire`), or with the credential of **its** machine. An expired credential can do this too. |
| Replace its key | With the credential of its machine, while that is valid. After that, the owner does it in the web UI. |
| New agents | Always with the current machine |
| End the old machine | `ember logout --machine <id>`, or in the web UI |

The two machines have separate places, limits and allowed projects. The owner selects the projects for the new one again. In the web UI both are in the list, with the same name and different approval dates.

**When an agent gets `401`,** the client deletes nothing, because a `401` can have other causes. It sends the registration again, with the credential of the machine in the agent file. What follows depends on who ended the agent:

| Answer | Client |
|---|---|
| `409 AGENT_REVOKED` with `revoked_by: agent` or `machine` | This computer closed the agent itself. The client registers a new one when the user uses the tab or command again. |
| `409 AGENT_REVOKED` with `person` or `unknown` | **It does not register again by itself.** A person stopped this agent, perhaps for a reason. It says: "@coder-7b21 was revoked in Ember. Register a new agent?" Without a terminal, the CLI stops with exit code 3. A connector shows it at the tab and waits for the user. |
| That machine can no longer register: revoked, replaced, expired, or its credential is gone | The reason is unknown, so the same question |
| Any other answer, also `404` and no connection | Nothing. It tries again later. |

A revoke of the machine with its agents counts as `person`, unless the machine revoked itself. A new agent is registered on the **current** machine, with a new installation id. Only after that succeeded does the client rename the old file to `<profile>.revoked.json`. The new agent has a new slug and not the memories of the old one.

**When an old credential file in `machines/` is deleted:**

- After `ember logout --machine <id>` succeeded.
- When the server answers `MACHINE_REVOKED` or `CREDENTIAL_REPLACED` for it. It can do nothing any more.
- When the machine is expired and no agent file names it.

If it is still valid and no agent file names it, `ember login` and `ember machine` suggest `ember logout --machine <id>`. The client does not revoke it by itself. No other answer deletes a file. A connector follows the same rules.

`ember login` says: "3 agents on this machine belong to an earlier connection, Build Mini from Dec 1. They keep working."

## 12. Cost with 50 agents

### 12.1 Assumptions

Same method as section 14 of the connector protocol, with 50 agents on one machine. Each request reads key (`agent_keys`), agent and machine record (new), then: **1** document for an idle poll (the empty query), and **2** for a working poll (held task and run record) or a renewal (run record and project). So 4 or 5 reads. The project adds at most one read a minute for each project and instance, which is left out here. A request is billed for 100 ms with 1 vCPU and 0.5 GiB and no overlap. This is an assumption, not a measurement and not a limit. No free Firestore quota, because the pricing page gives none to named databases. Reads by the web UI are not included.

Prices (checked 2026-12-20): Firestore $0.03 per 100,000 reads and $0.09 per 100,000 writes ([pricing](https://cloud.google.com/firestore/pricing)). Cloud Run $0.000024 per vCPU-second, $0.0000025 per GiB-second, $0.40 per million requests. Free each month: 180,000 vCPU-seconds, 360,000 GiB-seconds, 2 million requests ([pricing](https://cloud.google.com/run/pricing)). Other locations can differ.

### 12.2 Result

"Draft" uses the intervals of an earlier draft of the connector protocol: 5 s while working, 22.5 s idle. "This design" uses 15 s and 60 s.

| 50 agents | Requests a day | Reads a day | Writes a day | Firestore a month | Cloud Run a month | Total a month |
|---|---|---|---|---|---|---|
| Draft, all idle | 192,000 | 768,000 | 72,000 | $8.86 | $11.01 | **$19.86** |
| Draft, 8 h work | 435,200 | 2,048,000 | 91,200 | $20.89 | $32.17 | **$53.06** |
| Draft, all work 24 h | 921,600 | 4,608,000 | 129,600 | $44.97 | $74.85 | **$119.82** |
| This design, all idle | 72,000 | 288,000 | 72,000 | $4.54 | $0.93 | **$5.46** |
| This design, 8 h work | 163,200 | 768,000 | 91,200 | $9.37 | $8.59 | **$17.96** |
| This design, all work 24 h | 345,600 | 1,728,000 | 129,600 | $19.05 | $24.31 | **$43.36** |

Arithmetic for "Draft, 8 h work": polls 50×28,800/5 + 50×57,600/22.5 = 416,000; renewals 50×28,800/75 = 19,200; writes 50×1,440 presence + 19,200. Reads: (288,000 working polls×5) + (128,000 idle polls×4) + (19,200 renewals×5) = 2,048,000; ×30/100,000×$0.03 = $18.43. Writes: 91,200×30/100,000×$0.09 = $2.46. The machine read is 435,200 of the daily reads, about $3.92 a month.

Registration is cheap: 50 agents are a few hundred reads and writes.

**A condition.** Today each poll writes to the agent record, and each open browser then reads the whole agent list again. With 50 idle agents, that is 192,000 × 50 = 9.6 million reads a day for each open browser, about $86 a month. Connector PR 1 moves this to `agent_presence`. It must be done before many agents register.

### 12.3 Values

| Value | Draft | This design | Reason |
|---|---|---|---|
| Interval while working | 5 s | 5 s up to 10 polling agents on a machine, 15 s above | Saves about two thirds. A cancel arrives after 7.5 s on average instead of 2.5 s. |
| Interval while idle | 15–30 s | The same for 10 minutes after the last work, then 45–75 s | A new task waits about 30 s on average, at most 75 s |
| Offline after | 120 s | 180 s | With 75 s between polls, one failed poll must not show "offline" |
| Agent that does not accept tasks | polls | Without a held task: once a day with an open tab, never with a closed one | Section 6.2. Less than $0.01 a month for 50 agents. |
| Agent in an archived project | — | 15 minutes. An agent that does not accept tasks keeps its 24 hours. | projects.md section 9. It notices an unarchive soon enough. |
| Automatic tasks per agent and day | 100 | 100 | It stops a mistake of one agent |
| Automatic tasks per owner and day, all agents | none | **500** | 50 × 100 = 5,000 runs a day is not a useful limit. 500 is what 5 agents can reach. |

The connector's own daily limit can be lower. It protects the machine and the model cost. The server limit protects against a connector that has none.

One poll for all agents of a machine would save more requests. It would need either all agent keys in one request or a machine credential that can read tasks. Version 1 does neither.

## 13. API

All paths start with `/api/v1`. Errors have the current body, `{"code": "…", "message": "…"}`. Codes and credentials are in the body or the header, never in the path or query.

| Endpoint | Caller | Notes |
|---|---|---|
| `POST /machine-requests` | none, or the old credential | `{machine_name, machine_id, credential_hash}` → `201 {user_code, expires_at, interval_secs}`, or `200` with the same code for a repeat |
| `POST /machine-requests/status` | new credential | No body → `200 {state, machine?, approved_by_name?}`. `state`: `pending`, `approved`, `denied`, `expired` |
| `POST /machine-requests/lookup` | human | `{user_code}` → the data of 3.2 |
| `POST /machine-requests/decide` | human | `{user_code, approve, days, max_agents, project_ids}`, for a renewal also `projects_version`. An approval needs at least one project, else `400 PROJECT_REQUIRED`. |
| `GET /machines` | human | Every machine, without hashes |
| `PATCH /machines/{id}` | human, owner only | `{project_ids, projects_version}`, the whole list. Section 5.4. |
| `POST /machines/{id}/revoke` | human | `{disable_agents}` |
| `GET /machines/{id}/events` | human | The last 50 events |
| `GET /machine` | machine | Own state, and the projects it may use |
| `POST /machine/agents` | machine | Section 5 |
| `POST /machine/agents/{installation_id}/revoke` | machine | Own agents only, else `404` |
| `POST /machine/revoke` | machine | `{disable_agents}` |
| `PUT /agent/availability` | agent | `{accepts_tasks}`. The same value again writes nothing. |
| `POST /agents/{id}/rotate-key` | human | Exists. Section 7.2 for registered agents. |
| `POST /agent/resume` | agent | Section 6 |
| `POST /agent/retire` | agent | Section 10 |

A new request with a `machine_id` that exists needs the credential of that machine, else `409 MACHINE_EXISTS`. The approval checks this again in its transaction. So nobody can take over a machine by using its id.

| HTTP | Code | Meaning | Client action |
|---|---|---|---|
| 400 | `INVALID_INPUT` | Bad field, or a reserved word as the slug of an agent that a person creates (section 5.3) | Do not retry |
| 401 | `UNAUTHORIZED` | Unknown or wrong credential or key, or a revoked agent | Stop |
| 401 | `MACHINE_REVOKED`, `MACHINE_EXPIRED` | Section 4. Only for the correct credential. | `ember login` |
| 401 | `CREDENTIAL_REPLACED` | Only for the correct previous credential, with the time. For every request, also a revoke. | Section 3.5. Warn the user. |
| 403 | `OWNER_NOT_ALLOWED` | The owner is not on the allowlist | Stop, tell the user, try again at most every 5 minutes |
| 403 | `NOT_MACHINE_OWNER`, `NOT_AGENT_OWNER` | Another user approves a renewal, changes the projects or replaces a key | Do not retry |
| 403, for an assignment 409 | `HAND_MADE_AGENTS_DISABLED` | Section 8.3 | Register the agent, or choose another one |
| 403 | `TRIGGER_NOT_ALLOWED` | Another user assigns, approves or retries | Do not retry |
| 403 | `AGENT_DORMANT` | The place was released | `POST /agent/resume` |
| 403 | `ENROLLMENT_DISABLED` | Enrollment is `off` | Do not retry |
| 403 | `ENROLLMENT_PAUSED` | Enrollment is `paused` | Delete nothing. Tell the user. Try again when the user asks for it, and otherwise at most once an hour. |
| 400 | `PROJECT_REQUIRED` | No project in a registration, an approval or a change of the projects | Ask the user |
| 403 | `PROJECT_NOT_ALLOWED` | The owner did not select this project for the machine, or there is no such project | The owner adds it on the machine card. No new login. |
| 409 | `PROJECTS_CHANGED` | Somebody changed the projects of the machine meanwhile | Show the present list |
| 409 | `PROJECT_ARCHIVED` | A new agent, or a dormant one that wants a place again, in an archived project | Stop, tell the user |
| 409 | `PROJECT_MISMATCH` | Section 5 | Do not retry. Use a new installation id for another project. |
| 404 | `CODE_NOT_FOUND` | No such code (for a signed-in user) | Check the code |
| 404 | `REQUEST_NOT_FOUND` | Unknown credential in a status request | Section 3.4 |
| 409 | `CODE_USED` | Already decided | New `ember login` |
| 410 | `CODE_EXPIRED` | Older than 10 minutes | New `ember login` |
| 409 | `MACHINE_EXISTS`, `KEY_MISMATCH`, `KEY_IN_USE`, `KEY_SET_BY_OWNER`, `AGENT_REVOKED` | Sections 5, 7.2 and 13 | Section 5 |
| 409 | `MACHINE_REVOKED` | A person changes the projects of a revoked machine | Do not retry |
| 409 | `RENEWAL_TOO_LATE` | Expired for more than 30 days | Connect as a new machine |
| 409 | `AGENT_TOTAL_LIMIT` | 3,000 agents registered | `ember login --new-machine` |
| 409 | `AGENT_LIMIT` | No free place | Tell the user. Do not repeat in a loop. |
| 409 | `AGENT_NOT_ACCEPTING`, `AGENT_DORMANT` | An assignment. Sections 9.1 and 6.4 | Choose another agent |
| 429 | `REGISTRATION_LIMIT` | Daily limit of section 5.1 | Wait until `Retry-After`. Tell the user. |
| 429 | `RATE_LIMITED` | With `Retry-After` | Wait |
| 503 | `BUSY` | Contention, nothing was written | Retry after a random time |

**What `paused` and `off` stop:**

| | `paused` | `off` |
|---|---|---|
| New machine request and renewal | `403 ENROLLMENT_PAUSED` | `403 ENROLLMENT_DISABLED` |
| Look up, approve or deny a code | The same. An open request ends by itself after 10 minutes. | The same |
| `POST /machine/agents`, **also a repeat, a key replacement and a dormant agent that wants a place** | The same | The same |
| Status of a request, `GET /machine` | Works. A machine that was approved just before the pause can finish `ember login`. | Works |
| Registered agents: poll, tasks, messages, availability, `/agent/me`, `/agent/resume`, `/agent/retire` | Work | Work |
| List machines and events, change the projects of a machine, replace a key as the owner | Work | Work |
| Revoke a machine or an agent, by a person, the machine or the agent | Works | Works |

A repeated registration is stopped too, because the reason for the pause can be a stolen machine credential, and a repeat can replace the key of an agent. A client whose registration was interrupted keeps its pending file and sends the same request after the pause. A dormant agent comes back with `/agent/resume`.

**The difference.** `paused` means: this hub uses enrollment, and it is closed for now. The settings stay as they are, the screens keep their machines section and say that it is paused, and clients try again later. `off` means: this hub does not use enrollment. Then hand-made agents must be `on`, and the screens offer no way to connect a machine.

`GET /machines` also returns `enrollment` and `hand_made_agents` with the present values, so that the screens know them before a request fails. `GET /config` does not have them, because it needs no sign-in.

The machine endpoints are not behind App Check, because a CLI has no App Check token. The human endpoints are, like today.

## 14. Data and deployment

### 14.1 Collections

| Collection | Content | Client reads |
|---|---|---|
| `machine_requests/{credential hash}` (new) | Name, machine id, short code, state, times. Deleted by TTL one day after it ends. | No |
| `machine_codes/{code}` (new) | The request that has this short code. Created with it. TTL. | No |
| `machines/{id}` (new) | Name, owner, credential hash, previous hash and time of the renewal, approved, expiry, limit, places in use, counts of 5.1, `project_ids` (at most 50; missing: none), `projects_version`, `idle_search_at`, revoked, `agents_disabled`, `cleanup_pending` | No |
| `enrollment_limits/{key}` (new) | Counters for 3.1. TTL. | No |
| `agent_slugs/{slug}` (new) | The agent id that has the slug. Both ways to create an agent use it, so two creations at the same time cannot get the same slug. | No |
| `agent_keys/{key hash}` (new) | Agent id, machine id, key version, state. Makes a key unique and finds the agent (section 5.2). Never deleted. | No |
| `agent_presence/{id}` | From connector PR 1. Gets `last_active_at`. | As that PR says |
| `audit_events/{id}` (new) | Section 14.5. TTL. | No |
| `system/agent_keys` (new) | The mark that `agent_keys` is complete (section 5.2) | No |
| `agents/{id}` | New optional fields: `created_by`, `machine_id`, `project_id` (from P1 of projects.md), `accepts_tasks`, `holds_place`, `dormant_at`, `key_version`, `key_set_by`, `cleanup_pending`, `revoked_by`. Later `trigger_uids`. | Yes, as today |
| `tasks/{id}` | New optional fields `input_artifact_ids` (section 8.2) and `started_by_uid` (section 8.3) | Yes, as today |
| `agent_secrets/{id}` | No change, and still the truth for hand-made agents. Never written for registered agents (sections 5.2 and 14.6). | No |

The web UI gets machines from the API, because the record has the hash. The type that the API returns has no hash field.

`dormant_at` is a field and not a new `status` value, because an older server or browser cannot read an unknown status.

**The agent list grows.** With one agent for each tab, revoked agents collect quickly, and the UI loads the whole list. `GET /agents` returns active and dormant agents, and those revoked in the last 7 days, at most the newest 200 of these. `?include=all` returns everything. The UI subscription gets the same filter.

### 14.2 Rules

The new collections get an explicit deny, as `agent_secrets` has. The default rule already denies them. No other rule changes.

### 14.3 Indexes and TTL

| Use | Index |
|---|---|
| Agents of a machine: `machine_id ==` and `holds_place ==` | Single fields, merged by Firestore |
| Other keys of an agent: `agent_keys` with `agent_id ==` and `state ==` | Single fields, merged by Firestore |
| Agent list: `status ==`, or `revoked_at >=` | Single fields |
| Artifact check: `tasks` with `assigned_agent_id ==` and `input_artifact_ids` array-contains, limit 1 | Single fields, merged by Firestore. Check it against a real database. |
| Open tasks of an agent: `status in` and `assigned_agent_id ==` | Existing composite index on `tasks` |
| Events of a machine, newest first | **New composite**: `audit_events` `machine_id` ASC, `at` DESC |

TTL policies on `delete_at` of `machine_requests`, `machine_codes`, `enrollment_limits` and `audit_events`. Firestore deletes usually within 24 hours after the time, and returns expired documents until then ([TTL](https://firebase.google.com/docs/firestore/ttl)). So the code always compares the time itself. A code that is still stored but expired is not used again; the server makes another one.

### 14.4 Configuration

| Variable | Config file | Default |
|---|---|---|
| `EMBER_ENROLLMENT` (`on`, `paused` or `off`) | `enrollment` | `off` |
| `EMBER_CLIENT_IP_FROM_RIGHT` (number or `off`) | `client_ip_from_right` | None. Required with enrollment `on` (section 3.3). |
| `EMBER_HAND_MADE_AGENTS` (`on` or `off`) | `hand_made_agents` | `on`. Must be set with enrollment `on` or `paused` (section 8.3). |

The server checks them at start. If a combination is not allowed, it ends with a message that names the variable:

| Enrollment | Hand-made agents | Source position | Start |
|---|---|---|---|
| `off` | not set or `on` | any | Yes |
| `off` | `off` | any | **No** (section 8.3) |
| `paused` | not set | any | **No** |
| `paused` | `on` or `off` | any | Yes. `agent_keys` does not have to be complete. |
| `on` | not set | any | **No** |
| `on` | `on` or `off` | not set | **No** |
| `on` | `on` or `off` | number or `off` | Yes, if `agent_keys` is complete (section 5.2) |

An unknown value is an error at start too. A change works for each instance from its start, so registration is closed only when all instances with the old setting have stopped. To close the access of one stolen machine credential at once, revoke the machine.

Two commands of the hub binary use the same configuration: `hub agents backfill-keys` (section 5.2) and `hub agents close-hand-made` (section 8.3).

Limits and times are constants in `ember-domain`, so that tests and documents agree. The server needs no public URL. The CLI adds `/connect` to the URL that it already has.

### 14.5 Audit

Each of these writes one event in the same transaction as the change: machine approved, denied, renewed, revoked, **projects changed** (with the added and removed ids); agent registered, key replaced, dormant, resumed, revoked. An event has the time, the actor (user, machine or agent), the machine, the agent, the project and the credential prefix. It has no secret and no IP address. Events stay for 365 days.

- The machine list shows name, owner, approval, expiry, places, allowed projects and last registration. Its details show the events.
- The agent card shows the machine, the owner and the registration time.
- `GET /machines/{id}/events` answers for a machine that exists. A denied request for a new machine creates none, so its event is stored but there is no list for it (`404 NOT_FOUND`).
- A stored machine, agent count or event that this version cannot read is passed over in the machine list, the lookup and the event list, with a warning that has nothing of its content.

All allowlisted users can see this. The agent list is already visible to all of them.

### 14.6 Compatibility and order

- Existing agents have no `machine_id` and no `created_by`. They need no machine record and use no place. **With `EMBER_HAND_MADE_AGENTS=on`, this design changes nothing for them.** They are in the default project (projects.md). From connector PR 5 on, its section 10 applies: they get no more work, and a person revokes them and creates new ones, by registration or in the web UI. Nobody can claim an old agent afterwards by setting `created_by`.
- Old CLI versions and `ember init` keep working.
- Creating an agent in the web UI stays, unless hand-made agents are turned off. It now stores `created_by` and the project that the person chose. Without one, the rule of projects.md section 8.4 applies.
- Existing agents have no `agent_slugs` document. Creation therefore also checks `agents` by slug.

Deployment: first rules, indexes and TTL. Then the server with the flag off. As soon as all old instances have stopped: `hub agents backfill-keys`, without waiting for enrollment. Then the conditions in 8.4, `hub agents backfill-keys` again, the test of the source address in 3.3, and a test on the real database in which several machines register agents at the same time, because the emulator locks differently from the production database. Then the flag together with the two other settings of 14.4. With hand-made agents `off`, when all old instances have stopped: `hub agents close-hand-made`.

**Emergency stop of registration.** The operation notes have these steps:

1. If one machine is the reason, revoke it first. That works at once, on every instance.
2. Set `EMBER_ENROLLMENT=paused` and deploy. Leave `EMBER_HAND_MADE_AGENTS` as it is.
3. **Check that every instance has restarted with the new setting** and that none with the old one still gets requests. Until then, registration is not closed. One refused request is not enough as a check, because it shows only one instance.
4. Then look at the events of the machines for approvals, renewals and registrations since the problem began, also those made during step 3. Revoke what should not be there.
5. To open again: set `on`, and check the instances in the same way.

**Rollback.** An older server does not know machines, projects or the rules of section 8. So it must not accept registered agents at all. That is why their keys are only in `agent_keys` and not in `agent_secrets`: an older server does not find them and answers `401`. Hand-made agents keep working, **also if they were turned off** (section 8.3).

**The oldest version that may run** depends on what has happened:

| What has happened | Oldest version |
|---|---|
| A machine was approved, so it has a list of projects | **E2** |
| An agent has registered itself | **E3** |
| Hand-made agents were turned off | **E3**. An older one accepts them again. |
| A second project was created, or a project was archived | P3 or P4 (projects.md section 8.3) |

The newest one counts. If an older version must run in spite of that, it is safer to stop the hub. The rest of this section says what happens if somebody goes below the limit.

An older server can also change data that the new one depends on. So after such a rollback, the new version starts with `paused`, the operator runs `hub agents backfill-keys`, and only then sets `on`:

| The older server | After the next upgrade |
|---|---|
| Replaces or revokes the key of a hand-made agent, and does not touch `agent_keys` | The old key is refused, because `agent_secrets` has another hash or is revoked (section 5.2). The new key works. |
| Writes the record of a registered agent again, for example at a revoke, and so removes `machine_id`, `project_id` and the key version | The id still shows that it is a registered agent. Without its machine id and key version it is refused and counts as revoked, with `revoked_by: unknown`. The client asks the user and then registers a new one. |
| Replaces the key of a registered agent when a person presses "Rotate Key", and so creates `agent_secrets` | The new server never looks up a registered agent through `agent_secrets`, so this key is refused. **But the older server accepts it, with its wider permissions.** The operation notes say: do not press "Rotate Key" for a registered agent during a rollback. |

Registered agents that the older server did not touch work again without a new registration, because a client does not delete its files after a `401` (section 11.5).

## 15. Security model

| Threat | Measure | What remains |
|---|---|---|
| Owner is tricked into approving a foreign machine | Section 3.2 | A person who ignores the warning. The effect is limited by section 8, and the machine is visible and can be revoked. |
| Guessing a code | 3.1. Only allowlisted users can try. | None that matters |
| A stopped agent comes back by itself | 11.5: after a revoke by a person, the client asks first | A client that does not follow this. The new agent is visible and limited by 5.1. |
| A false source address avoids the limit or blocks somebody else | 3.3: the position must be set and tested | A wrong setting. The limit of the hub still holds. |
| An old key comes back after a replacement or a rollback | 5.2: the key must be the current one, and old hashes stay as `replaced` | None known. The races are tests of E1. |
| An agent with wider permissions gives work to a registered one, or gets it | 8.3: only the owner starts work. Messages of registered agents have no mentions. | Hand-made agents among themselves, if the setting is `on`, or after a rollback. Only a revoke holds in every version. |
| A rejection comment from any user steers a session | 8.3: no comment in the limited version, only from the trigger list after connector PR 5 | |
| Registration must be stopped at once | `paused` (13, 14.4). Hand-made agents stay turned off. | It works when all instances have the new setting |
| Flooding the public endpoints | 3.3 | Nobody can connect a new machine for some time. Renewals still work. Some cost. |
| A stolen credential asks for a renewal | 3.5: own screen with last registration and agents, push, warning on the replaced machine | An owner who approves it anyway |
| A stolen credential registers and revokes again and again | 5.1 | At most 100 agents a day and 3,000 in total |
| A machine puts agents into a project where they do not belong | The owner selects the projects, at approval and later on the machine card, and the server checks each registration. An agent gets only tasks of its owner. | A stolen credential can register agents in the selected projects. They see no content until the owner gives them a task. |
| Taking good names | 5.3 | None: short names need a human |
| **The config directory was copied** to another computer | The first renewal shuts out the other copy, and it sees `CREDENTIAL_REPLACED`. One claim and one slot for each agent in the connector protocol. | Until then, Ember sees one machine and cannot tell the copies apart. Both act as the same agents. Use `ember login --new-machine` on the copy. |
| Leaked machine credential | Register only, expiry, revoke, hash in the database | Agents up to the limit, with minimal permission |
| Leaked agent key | One agent, only its tasks | Content of its tasks until the revoke |
| A session reads the files of its OS user | Section 9.2 | Possible where there is no sandbox or keychain |
| Misleading names ("Alex's laptop", `@admin`) | Cleaned, in quotation marks, "not verified". Slugs are unique. The machine is on the agent card. | Names that look alike |
| Text in names used as HTML or as instructions | The UI shows text only. Names are data for agents, as all content in the connector protocol. | |
| Owner is removed from the allowlist | Checked on each request, for the credential and the agents | Until the new configuration is deployed |
| Replay of a request | TLS. Registration and revoke give the same result when repeated. A key version can be replaced once. | |
| Concurrent registration, replacement or revoke | Transactions on the machine and agent records | `503 BUSY` under load |
| Takeover of a machine by its id | `MACHINE_EXISTS` check, twice | |
| Leaked database copy | Only hashes of random secrets | Metadata, such as names |
| Connector says `accepts_tasks: true` to get more work | It can only reduce | |

## 16. Changes that the connector protocol needs

These were for PR #24, which contains them now.

| Section there | Change |
|---|---|
| 4 Identity and keys | An agent can also be created by registration with a machine credential. `created_by` is then the owner. |
| 4 | The machine that registered an agent can also replace its key, until the owner sets one, and revoke it. The agent can revoke itself. |
| 4, 10 | If `created_by` is not on the allowlist, the agent is refused (`403 OWNER_NOT_ALLOWED`). This applies to every agent with a `created_by`. |
| 4, 7, 10 | Every row of section 8.2 here needs the same project. projects.md section 14 lists the changes. |
| 4, 13 | Authentication finds the key in `agent_keys` and also reads the machine record of a registered agent. |
| 5 | Reason `agent_disabled` for `needs_human`, from the same states as `agent_gone`, when hand-made agents are turned off (section 8.3) |
| 5.1, 7.2, 10 | **PR 2:** `poll_keys` is computed with the function of section 8.3, so a task that an agent cannot take is never among the 10 records of its poll. Acceptance: with 10 such tasks and one that fits, the first poll returns the one that fits. |
| 5 | Reason `agent_gone` for `needs_human`, from `queued`, `running` and `waiting_approval` (new transition). The slot is released. |
| 6.1 | The intervals of section 12.3. `403 AGENT_DORMANT` → resume, but after a poll with `state=no_session` stop polling until the tab is opened. `403 OWNER_NOT_ALLOWED` → wait 5 minutes. An agent that does not accept tasks: poll at start and once every 24 h while the tab is open, not at all while it is closed. Archived project: every 15 minutes, except for an agent that polls less often anyway. |
| 7.1 | The new error codes. `401` stays "stop this agent". |
| 7.2, 12 | An agent with `accepts_tasks: false` gets no tasks and polls once a day. New display states "not accepting tasks" and "dormant". |
| 7.2 | `last_active_at` in `agent_presence`, separate from the last poll. A poll with `state=no_session` does not change it (section 6.2). |
| 7.2, 7.3, 7.11, 18 | Claim, poll, approve and retry call the one function of section 8.3. **Acceptance of PR 2** gets: a registered agent cannot claim or see an unassigned task, also not a released one; another user than the owner cannot retry its task; a task without `started_by_uid` is refused. |
| 6, 7.2, 7.10 | `approval_decision.comment` of a rejection goes to the session only if its author is in the trigger list. In place of the flag `author_in_trigger_list`, the server leaves the comment out. |
| 7.8, 7.9 | Until PR 5, the server stores no mentions for messages, results and questions of a registered agent |
| 7.2, 7.11, 10 | Assignment, mention, retry and a new `poll_keys` check the agent in the transaction that writes the task (section 8.3). |
| 7.9 | `wake` reasons `not_accepting` and `dormant`, and `owner_daily_limit` for the new limit |
| 7.11 | `POST /tasks/{id}/retry` accepts `assigned_agent_id`, so that a task can move to another agent. The trigger list of the new agent applies. |
| 7.11 | `POST /tasks` can answer `409 AGENT_NOT_ACCEPTING` and `409 AGENT_DORMANT` |
| 10 | `trigger_uids` of a registered agent starts with the owner. Registered agents are not in `poll_keys` of unassigned tasks, unless the owner allows it later. With 50 agents, each unassigned task would otherwise wake all of them. |
| 11 | Automatic tasks per owner and day: 500 for all agents. Offline after 180 s. |
| 12 | "The server does not collect machine names" becomes: it has one machine name, which the user can choose, and still no paths, tab titles or session ids. |
| 13 | The connector also keeps the machine credential from its sessions, with a sandbox or the keychain. |
| 14 | 4 or 5 reads for each request of a registered agent (section 12.1), and the numbers for 50 agents |
| 10, 16, 20.4 | Say the same in all three places: existing agents work as today until PR 5. From then on they get no work and are revoked and replaced, by registration or in the web UI. Section 14.6 here says the same. |
| 17 | Agent card: machine and "not accepting tasks" |
| 18 | PR 1 must be done before many agents register. PR 5 uses `created_by` from E1 and replaces the owner in the function of section 8.3. |
| 18 | `ember-client` starts with E6a (login and registration). PR 6a adds poll and claim to it. The dependency check moves to E6a. |
| 18 | For the limited version (section 8.4): the precondition "until PR 5 is done, no connector may connect to a production hub" gets one exception: agents with a `machine_id`, which take only tasks that their owner assigns directly. With `EMBER_HAND_MADE_AGENTS=off` the server enforces that there are no others. |

## 17. Delivery plan

Each PR writes its tests first, works alone and can be deployed with the flag off.

| # | Scope | Depends on | Acceptance |
|---|---|---|---|
| E1 | `created_by`, `agent_keys` with the fallback for existing agents, **the present key replacement and revoke changed to section 5.2**, slug reservation and fallback slug, credential and code format, name cleaning (from P1), flag with `on`, `paused` and `off` | P1 | Two creations with the same slug or the same key hash at the same time: one wins. An existing agent still works, and its first request adds its `agent_keys` document. **The old key never works again**, in each of these cases: adding the document and a replacement at the same moment, in both orders; the same with a revoke; the last release before E1 replaces or revokes the key, then E1 runs again. 小幫手 gets `agent-` and 8 characters. Two first requests of an existing agent at the same moment both succeed. `backfill-keys` stops and runs again, sets the mark only at zero, and works after the last release replaced a key. No slug is longer than 40 characters. Every `emm_` credential is refused by every existing endpoint. |
| E2 | Requests, lookup, decision with the allowed projects, status, renewal, `GET /machines`, `GET /machine`, `PATCH /machines/{id}` with `projects_version`, `machine_ids` in `POST /projects` (projects.md section 12.2), limits, events | E1, P4 | Each state and each code error. Each limit, also with two server instances. The server does not start with enrollment `on` and without the source address setting. **`paused`:** each row of the table in 13 for machines. A request from before the pause cannot be approved during it, and an approval from before can be finished. A false `X-Forwarded-For` changes nothing. Too few entries: no shared counter, a warning, and the hub limit still holds. A repeated request gives the same code. Two decisions at once: one wins. Each row of 3.5. The replaced credential gets `CREDENTIAL_REPLACED`, also for a revoke. A change of the projects: only the owner, at least one, no change of expiry, limit or credential, one event. Two changes with the same version: the second gets `PROJECTS_CHANGED` and writes nothing. A dialog that was open when a new project was added to the machine gets the same. A repeated `POST /projects` with another set of `machine_ids` gets `409 CONFLICT` and writes nothing: no project, no list and no `projects_version` changes (projects.md section 12.2). |
| E3 | Registration with `project_id`, key replacement, places, limits of 5.1, machine and allowlist check in agent authentication, **permissions of 8.2 and the function of 8.3** with owner-only assignment and approval, `EMBER_HAND_MADE_AGENTS` | E2, P3 | Every row of the table in section 5 and of section 5.4. 60 registrations at once with limit 50 give exactly 50. The 101st new agent of a day and the 3,001st in total are refused. After the owner replaced a key, the machine cannot. **Replacing and revoking a registered agent through the present human endpoints creates no `agent_secrets`.** An owner outside the allowlist stops credential and agents. Each rule of 8.2 has a test that is refused, also an unassigned task, and a mention of a hand-made agent that a registered one writes. **No project:** an agent without one reads and writes nothing, and one with a project does not reach content without one, also when both have none. A repeated registration works after its project was removed from the machine. **Hand-made agents off:** each row of the first table about `off` in 8.3, each row of the start table in 14.4, also with `paused`, and the old permissions after `on`. **`paused`:** a new registration, a repeat, a key replacement and a dormant agent through registration are all refused and change nothing. A registered agent works, and a hand-made one stays refused with `off`. |
| E4 | Revoke machine, retire, activity, dormant and resume, repair of the count, shorter agent list | E3, connector 1 | With 60 agents and a cleanup that fails after 10, all 60 keys are refused at once, and a second call completes. A place is given back only once. Each race of 6.3 in both orders. **An agent that only polls with `state=no_session` loses its place after 7 days, one with an open tab does not.** A dormant agent can only resume, retire and ask for `me`, also during `paused`. It gets no place in an archived project, neither by resume nor by registration. Right after `AGENT_LIMIT`, a revoke frees a place and the next registration gets it. A count that is too high and one that is too low are both corrected. An expired credential can revoke. |
| E5 | `accepts_tasks` and dormant in the function of 8.3. `input_artifact_ids`. | E4 | Section 9.1 for direct assignment. A task for a revoked, dormant or not accepting agent is never written, also when both happen at once. `true` widens nothing. |
| E6a | `ember-client` crate with HTTP, files, login, registration, resume, retire. The CLI commands of section 11, with `--project`. | E4 | Crash after each step of 11.3 for login and register. Two processes at once. No secret in stdout, stderr, logs, arguments or `--json`. File modes. Each row of 11.5: an agent that a person revoked is not registered again without a question, and a new machine does not overwrite the old credential, and an old agent can still be revoked. Existing CLI tests pass. |
| E6b | `--accept-tasks`, daily poll, profiles with the task commands | E5, E6a, connector 6a | An agent of a profile takes and completes a task. `false` polls once a day, and not at all with a closed tab. |
| E7 | Web UI, with the projects of a machine | E4, E5, P5a, design | Each artboard state, also `paused` and `off`, 390 and 1440 wide, keyboard and screen reader labels |
| E8 | Tasks of a revoked agent (section 10), reassign, `close-hand-made` (section 8.3) | E5, connector 2 | Each row of both tables, the notification, and a repeat after a failure. The command refuses to run with `on`, and a second run changes nothing. |
| E9 | Mentions and daily limit. Trigger list in place of the owner checks. | E5, connector 5 | `not_accepting`, `dormant` and `owner_daily_limit` |
| E10 | End-to-end scenario in the emulator, operations notes: the test of the source address (3.3), the settings and commands (14.4), hand-made agents off and on again (8.3), the emergency stop with `paused` (14.6), the rollback (14.6) | E1–E8, connector 2 and 6a | login → approve → register → assigned task → restart → revoke. **Must fail:** a registered agent claims an unassigned task; another user assigns, approves or retries its task; it reaches a task, thread or file of another project or without a project; its mention of any agent has an effect; with the setting `off`, a hand-made key works, also while enrollment is `paused`; during `paused`, a machine is approved or an agent registered. |

**The CLI does not have to wait for connector PR 6a.** Login and registration use none of the task endpoints. So E6a creates the `ember-client` crate, and connector PR 6a later adds poll and claim to it. E6a can start after E4. E6a, connector 2 and 6a change `ember-cli` or this crate, so they run one after the other, in that order.

P1–P6 are the PRs of projects.md. There is no separate PR for projects here: the selection is in E2, the check in E3, `--project` in E6a and the screens in E7.

**Order.** It is the common order in section 13.1 of projects.md:

1. P1, P2 (with the backfill), P3
2. Connector 1
3. P4 and E1
4. E2, E3, E4, E5, and at the same time P5a, P5b
5. Projects flag on, **after E1**, because only its slug reservation makes agent slugs unique (projects.md section 6), and after P5b. Then the second run of the backfill, `hub projects backfill --check`, and only if it succeeds **P6**
6. Connector 2a and E6a, then connector 2, then connector 6a, E6b, E7, E8, E10
7. **Enrollment flag on**
8. Connector 3, 4, 5 and E9

**P6 must be done before step 7** (section 5.4).

### Screens

The design is on the project's design canvas. The repository owner confirmed it on 2026-12-20. A later change that people can see needs a new confirmation.

| Screen | Place |
|---|---|
| Connect a machine: type the code, then check and approve. Renewal has its own text. | Own page, `/connect`. Opened from the Agents screen. |
| Authorized machines, with projects, activity and revoke | In the Agents screen, between "Register New Agent" and the agent list. On a phone, after the two buttons at the top. |
| Agent card: machine, owner, "Accepts tasks" or "Not accepting tasks", dormant, closed. Rotate Key only for the person who may use it. | Agent list |
| Change the projects of a machine. Revoke a machine, with or without its agents. Replace the key of a registered agent. | Dialog |
| Task of a closed agent, and agents that cannot be chosen | Threads and Tasks |

The approval and renewal screens have the project selection, and the machine card has the action "Change projects". The project on the agent card and the project switcher belong to the project screens (projects.md section 5.6).

Times are shown as in issue [#44](https://github.com/chrischeng-c4/ember/issues/44): in the time zone of the browser, `17:58` today, `Dec 16 22:30` in the same year, with the year otherwise. The full time is in the title and for assistive technology.

Each error code that a person can meet has a state: wrong, expired or used code, too many attempts, server busy, renewal, renewal of an expired, revoked or foreign machine, turned off, paused (on the page, while approving, in the machine list and on the machine), no machines, place limit, daily limit and total limit reached, expires soon, expired, clean-up not finished, owner without access, dormant, dormant with no free place, creating agents by hand turned off, an agent that is turned off, and projects that somebody else changed meanwhile.

### Test plan

- **Domain:** formats, code alphabet, name cleaning (control and direction characters), slugs for non-ASCII, empty and very long names, key prefix format, state rules, with a fixed clock.
- **Repository:** the same cases against the in-memory and the Firestore implementation in the emulator, including the concurrent cases. The emulator does not check composite indexes and can lock differently, so check the new index and the races of 6.3 against a real database once.
- **API:** each endpoint with each kind of caller (none, human, other human, agent, machine), and each error code. The two causes of `REQUEST_NOT_FOUND` give the same response.
- **Repair:** set the number of places too high and too low by hand, then register.
- **Rollback:** the last release before E1 refuses the key of a registered agent. Each row of the table in 14.6.
- **CLI:** against a test server that drops responses, with temporary config directories.
- **UI:** component tests, and headless screenshots at both widths.

## 18. Decisions

### 18.1 Decided by the repository owner

| Date | Decision | Reason |
|---|---|---|
| 2026-12-20 | **Production starts with the limited version, Plan A**: registered agents take only tasks that their owner assigns directly | Usable after 21 PRs in place of 25 (20 and 24 when decided; connector PR 2a was added later). No task can start through a mention or another agent, so it does not need the trigger list of connector PR 5. Section 8.4. |
| 2026-12-20 | **Registered agents always have a name with an identifier**, like `@coder-7b21` | Many agents can have the same display name without a conflict, and short names such as `@coder` stay free for agents that a person creates. Section 5.3. |
| 2026-12-20 | **When enrollment is turned on, hand-made agents are turned off in production, until connector PR 5 is done** | They have wider permissions than registered agents. The accepted price: the agents that production has now must register, and people cannot create agents by hand for that time. Section 8.3. |

Section 1 has the earlier decisions: one approval per machine, 30 days and 50 agents by default, and one project for each agent.

### 18.2 Defaults of this design

These need no answer. The owner can change each of them.

| Topic | Default | Reason |
|---|---|---|
| Idle time before a place can be released | 7 days after the last use. A closed tab counts as not used. | Only when a place is needed. The agent keeps its identity. |
| Projects of a machine | The owner selects them when approving, and can change them on the machine card without a code | A new project needs no renewal |
| Owner comes back to the allowlist | Machine and agents work again, if not revoked or expired | A configuration mistake destroys nothing |
| Shared memories | No access for registered agents | An agent could write text that influences the others. A setting for each agent can come later. |
| Unassigned tasks | Not offered | One task would wake up to 50 agents |
| Limits | 90 days and 100 agents per approval. 100 new agents a day and 3,000 in total per machine. After connector PR 5, 500 automatic tasks per owner and day. | Sections 5.1 and 12.3 |
| Polling with more than 10 agents on a machine | Slower, 15 s and 45–75 s | About $17 in place of $50 a month in the 8-hour case. A cancel takes up to 15 s. |
| Renewal after expiry | At most 30 days | Section 3.5 |
