# Projects

**Status: Draft. It waits for the repository owner to approve it. No code implements it yet.**
Issue: [#49](https://github.com/chrischeng-c4/ember/issues/49), epic [#48](https://github.com/chrischeng-c4/ember/issues/48).

*Connector protocol* means the draft in PR [#24](https://github.com/chrischeng-c4/ember/pull/24) (epic [#23](https://github.com/chrischeng-c4/ember/issues/23)).
*Agent enrollment* means the draft in PR [#45](https://github.com/chrischeng-c4/ember/pull/45) (epic [#42](https://github.com/chrischeng-c4/ember/issues/42)).
Sections 14 and 15 list what those drafts must change.

## 1. Goals and decisions

Decided by the repository owner (2026-12-20):

- Threads, tasks, agents and shared memories belong to a project. The screens can switch between projects.
- An agent sees and handles only the content of its own project.
- People on the allowlist see every project. There are no members or permissions for each project.
- One Hangar workspace maps to one project by default. Agents that register there go to that project.

Everything else in this document is a proposal.

Not in version 1:

- Access to more than one project for one agent (section 4.4).
- Moving content or agents to another project (section 3.3).
- Deleting a project (section 9).
- Members, roles or private projects.

**What a project is not.** It limits what an agent can reach *in Ember*. It does not isolate programs on a computer. An agent that runs as some OS user can still read the files of that user, also those of another project. Ember cannot promise more than its own content.

## 2. The project record

`projects/{id}`:

| Field | Content |
|---|---|
| `id` | UUID. The default project has the fixed id `default`. It never changes and is the only value that any program compares. |
| `name` | 1–64 characters, for people |
| `slug` | ASCII, for the CLI and for telling two equal names apart. Unique. It does not change after a rename. |
| `status` | `active` or `archived` |
| `created_by`, `created_at`, `updated_at` | Set by the server |
| `archived_at`, `archived_by`, `cleanup_pending` | Section 9 |

**Names.** The server removes spaces at both ends, control characters and characters that change the text direction, and normalizes to NFC. Then 1–64 Unicode scalar values must be left, else `400 INVALID_INPUT`. Chinese, emoji and joined emoji are allowed. Agent enrollment needs the same cleaning for names; both use one function, which P1 adds.

**Two projects may have the same name.** Nothing finds a project by name. When two active projects have the same name, the screens show the slug after it. The create dialog warns, but does not refuse.

**Slugs** come from the name with the existing `slugify_agent_name`, cut to 40 characters. An empty result gives `project-` and 8 characters of the id. A taken slug gets `-` and 4 characters of the id, then 8. `project_slugs/{slug}` makes it unique: it is created in the same transaction. `default` and `all` are reserved.

| Name | Slug |
|---|---|
| Atlas website | `atlas-website` |
| Atlas website (a second one) | `atlas-website-3f9a` |
| 行銷網站 🚀 | `project-9c04d1ee` |

**Limits.** 100 active projects and 500 in total. The creation transaction counts them. Over the limit: `409 PROJECT_LIMIT`.

**The default project** has the id `default`, the name "General" and the slug `general`. It always exists. People can rename it. They cannot archive it, because older clients put new content there (section 8.4). Until its document exists, the server behaves as if it did, with these values.

## 3. Which project something belongs to

### 3.1 Where it is stored

| Thing | Stored on it? | Where the value comes from |
|---|---|---|
| Thread | `project_id` | Chosen by the person who creates it. **The thread decides for everything inside it.** |
| Message | No | Its thread |
| Task | `project_id` | Copied from its thread in the transaction that creates the task. A client cannot send it. |
| Run record `task_runs` (connector protocol) | `project_id` | Copied from the task |
| Agent | `project_id` | Chosen at creation or registration |
| Shared memory | `project_id` | Agent: its own project. Person: chosen. |
| An agent's own memory | `project_id` | The project of that agent |
| Artifact | `project_id` in its metadata | Agent upload: the agent's project. Upload by a person: the header `x-ember-project`. Long messages stored as artifacts: the thread. |
| Devices, machines, presence, agent keys | No | They belong to a person, a machine or an agent |

Tasks, memories and artifacts keep a copy, because they are checked or listed without reading a thread first. A copy cannot become wrong, because a project never changes after creation.

### 3.2 Rules that keep it consistent

The server checks these for people and for agents:

| Reference | Rule | Otherwise |
|---|---|---|
| Task → assigned agent | Same project, checked in the transaction that writes the task | `409 AGENT_NOT_IN_PROJECT` |
| Thread → `active_agent_id` | Same project | `409 AGENT_NOT_IN_PROJECT` |
| Message → attachment | Stored, and same project as the thread | `400 INVALID_INPUT` |
| Completed task → `artifact_ids` | Stored, and same project as the task | `400 INVALID_INPUT` |
| Memory → `source_thread_id` | A thread of the same project | `400 INVALID_INPUT` |

For the `400` cases, "does not exist" and "is in another project" have the same response.

### 3.3 No moving in version 1

`project_id` is set once. A `PATCH` that contains it gets `400 PROJECT_FIXED`.

- **Threads.** A move shows the whole history, with its files, to other agents and takes it away from the present ones, perhaps in the middle of a task. It must change the thread, its tasks, run records, files and memories together, which does not fit in one transaction. To continue elsewhere, a person starts a thread in the other project and pastes what is needed.
- **Agents.** Its own memories and its running session would carry content into the other project. Register a new agent there and revoke the old one.
- **Memories.** A person copies the text into a new memory.

A later version can add a move for threads without open tasks. The data does not prevent it.

## 4. Agents and other projects

### 4.1 One rule

**Each agent has exactly one project, `P`. The key decides it. An agent never names a project.**

1. Authentication finds the agent, and with it `P`. **An agent whose record has no project is refused as a whole**, before any object is read: `403 PROJECT_NOT_ALLOWED` for every request except `GET /agent/me` (with `project: null`) and, with agent enrollment, `POST /agent/retire`. Its record is damaged, and nothing that it asks for can be right.
2. Each object that a request names is read, and its project is compared with `P` **before any other check** (status, assignee, lease, owner). In a transaction, the check is inside it.
3. Another project, or no such object: the same status, code and message.
4. A request of an agent that contains a `project_id` (body, query or header) other than `P` gets `400 INVALID_INPUT`. The server does not look whether that project exists.

The comparison is one function in `ember-domain`, used by every endpoint. It gets the **stored** values, before any default is filled in. A missing or empty project is equal to nothing, also not to another missing one. Section 8.3 has the one exception, which ends with P6. A later wider access changes that one function.

The connector protocol and agent enrollment have more rules: trigger list, owner, only threads with an own task. **All rules must allow a request.** A project never adds a permission.

### 4.2 Every agent endpoint

| Endpoint | Check | Object of another project |
|---|---|---|
| `GET /agent/me` | — | The response has `project: {id, name, slug, status}` of `P` only. `null` for an agent without a project. |
| `GET /agent/poll`, tasks | Only tasks of `P`, also unassigned ones | Left out |
| `GET /agent/poll`, `unread_mentions` | Only messages in threads of `P`, see 4.3 | Left out |
| `POST /agent/tasks/{id}/claim` | Task in `P`, in the transaction | `404 NOT_FOUND` |
| `…/checkpoint`, `…/ask-approval`, `…/complete`, `…/fail` | Task in `P`, in the transaction | `404 NOT_FOUND` |
| `…/complete` with `artifact_ids` | Each file in `P` | `400 INVALID_INPUT` |
| `POST /agent/threads/{id}/messages` | Thread in `P` | `404 NOT_FOUND` |
| The same, `task_id` | A task of this thread | `400 INVALID_INPUT` |
| The same, `attachments` | Each file in `P` | `400 INVALID_INPUT` |
| The same, mentions in the text | Section 6 | No effect |
| `POST /artifacts` | — | The server writes `P` |
| `GET /artifacts/{id}` | File in `P` | `404 NOT_FOUND` |
| `GET /memories` | Shared memories of `P`, and its own | Left out. `scope=agent:<other id>` gives an empty list. |
| `POST /memories` without `id` | — | The server writes `P` |
| `POST /memories` with `id` | Updates a memory that the agent can see. It no longer creates one. | `404 NOT_FOUND` |
| `DELETE /memories/{id}` | Memory in `P`, then today's rules | `404 NOT_FOUND` |

The second paths of the same actions (`/agents/me…`, `/tasks/{id}/claim` and so on) use the same handlers.
`GET /projects`, `/threads`, `/tasks`, `/agents` stay closed to agents.

**Why an agent cannot choose the id of a new memory any more.** If it could, the answer for a used id would tell that something exists in another project. The CLI never sends an id. People can still choose one, because they see every project.

Endpoints that come later follow the same rule:

| Endpoint | Object of another project |
|---|---|
| `POST /agent/tasks/{id}/renew`, `…/release`, `GET /agent/tasks/{id}` | `404` |
| `GET /agent/threads/{id}/messages` | `404` |
| `held` in the poll | `unavailable`, as for a task that does not exist |
| `/agent/resume`, `/agent/retire`, `/agent/availability` | They name no object |

**Response time.** Both cases read one document, so they take about the same time. We do not promise equal times. Ids are random UUIDs, so guessing them is not practical.

### 4.3 Mentions in the poll

Slugs are unique in the hub (section 6), but an old message can contain a slug that a later agent of another project gets. So there are two measures:

- A message stores in `mentions` only slugs of agents in the thread's project. Other `@words` stay in the text and have no effect. The server looks up at most 20 different slugs for each message.
- The poll reads the threads of the messages that it found and drops those outside `P`.

The query, its index and `messages` do not change. If dropped messages leave fewer than the limit, the server does not search further. With the first measure, this concerns only messages from before this change. The connector protocol removes `unread_mentions` later.

### 4.4 More than one project for an agent

**Recommendation: not in version 1.** An agent has one project.

- A coordinating agent, such as a console, normally coordinates one project. Use one agent for each project. A session can hold several agent identities only if its connector supports that, and the connector keeps their content apart.
- An agent that reads two projects is a channel between them: text from one can steer it to write into the other.

Two later additions fit the data model. Neither is part of this plan:

1. **Hand over.** A person or an agent sends a task to another project. The server copies the chosen text and files into a new thread there. The receiver sees only the copy. No agent reads both sides. This should come first.
2. **A supervising agent.** A person opens extra projects for one agent, one by one. Read only by default, can be taken back at any time, shown clearly on the agent card. It is stored as a list in its own server-only document and never follows from a name or kind. `project_id` stays the home project, where the agent writes.

A workspace without a project registers no agent and takes no task.

## 5. People

### 5.1 Switching

- The switcher is in the header of every screen. It lists **All projects**, then the active projects by name, then **New project** and **Manage projects**.
- It filters all four screens. The browser remembers the last choice for each account. Without one, it is All projects.
- A project shows the number of threads that are unread for this person plus tasks that wait for approval. The badges at Threads and Tasks count the chosen project. A dot on the switcher says that another project needs attention.
- With more than 8 projects, the list has a field that filters it by name or slug.

**The browser keeps loading all threads, tasks, agents and memories, as today, and filters them.** Every project's count needs this data anyway, switching is immediate, and there is no extra subscription. The API also filters with `?project_id=`. When the lists become too large, the UI uses that and the counts move to the server. That is later work.

### 5.2 All projects

- Threads, task cards, agent cards and memories show the project name. With one chosen project they do not.
- New thread, Register New Agent and Add Shared Memory need a project. The field is empty at first. The person must choose, so that nothing goes to the wrong project by accident.
- The approval card shows the project before the approve button.

### 5.3 Search

Memory search works in the chosen project, or in all. Thread search does not exist today, and this design does not add it. Searching in the list of projects looks at name and slug.

### 5.4 Notifications

With more than one active project, the title starts with the project name: `Atlas website · Approval needed: Deploy`. The name is cut to 40 characters there. The data part gets `project_id`. Recipients do not change. A notification that is already on a device still works, because the link uses the thread id.

### 5.5 Links

`?thread=<id>` and `?task=<id>` stay as they are. **The thread or task decides the project.**

| Situation | Result |
|---|---|
| The chosen project is the same, or All projects | Opens it. The choice does not change. |
| Another project is chosen | The UI switches to the project of the thread and says so: "Switched to Atlas website." |
| The project is archived | Opens read-only, with the archive notice |
| No such thread | "This thread does not exist." The choice does not change. |

`?project=<id>` opens a project. If it does not fit the thread, the thread wins. An unknown id opens All projects.

### 5.6 Screens

The design is on the project's design canvas. The repository owner confirms it before P5a starts. It shows each state at 1440 and at 390.

| Screen | States |
|---|---|
| Switcher in the header. On a phone it takes the place of the app name and opens a sheet. | Closed, open, another project needs attention, long and Chinese names, equal names, many projects, loading, failed |
| All projects | Project tag on threads, agents, tasks and memories. On a phone the tag is above the approval. |
| New project, rename | Empty, name missing, name exists already, sending, limit reached |
| Archive | Confirmation with the number of open tasks, failed, not finished, done, unarchive |
| Manage projects | Active, archived, only General ("No projects yet"), could not load |
| Project without content | One text for each of the four screens |
| Links | Switched to another project, archived, no such thread |
| Assign to | Only agents of the thread's project, no agents, an agent of another project typed by hand |
| Content without a project | Tag "No project", for people only (section 8.3) |

The projects of a machine (approving, renewing, the machine card and "Change projects") are on the screens of agent enrollment.

## 6. Mentions and assignment

**Only agents of the thread's project can be mentioned or assigned.** The server checks it. The pickers only show them.

| Action | Agent of another project |
|---|---|
| A person picks or types `@` | Not in the list |
| A person types the whole slug | The message is posted. No mention and no task. The composer says under the field: "@reviewer-3f9a is in another project and will not see this." |
| A person assigns a task | `409 AGENT_NOT_IN_PROJECT` |
| `dispatch_task` without an assignee | The first mentioned agent **of this project**. If there is none, the task is unassigned, for the agents of this project only. |
| An agent writes the slug | Nothing happens, and the response does not tell it apart from an unknown slug |

**Slugs stay unique in the whole hub.** Recommended, because:

- Stored mentions are only a slug. If two projects had `@reviewer`, every old mention would need a project to be clear.
- In All projects, `@reviewer` means one agent.
- Agent enrollment already reserves slugs in the hub and adds a part of the id to registered agents, so two projects can both have a "Reviewer".
- A later hand-over between projects needs a clear name.

The price: an agent that a person creates can have the plain name `reviewer` only once in the hub. That person sees `409` and chooses another name, for example "Atlas Reviewer". An agent never sees this conflict.

## 7. Shared memories

- `scope: shared` now means shared **in its project**. The value in the API does not change.
- An agent reads the shared memories of its project and its own. Today's rules about who can change them stay.
- Agent enrollment section 8.2 gives registered agents no access to shared memories. That rule stays. If a later setting opens them, it opens only those of the agent's project.
- **There are no memories for the whole hub in version 1.** A text that an agent writes there would reach the agents of every project. If it is needed, a later version can add notes that only people write.
- Existing shared memories go to General. People can copy what other projects need.

## 8. Existing data

### 8.1 Everything goes to General

All existing threads, tasks, memories, files **and agents with their keys** belong to the project `default`. Old agent keys keep working and see what they see now: everything, because everything is in General. They see nothing of projects that are created later. If the operator turns off hand-made agents (agent enrollment section 8.3), these keys are refused for that reason, not because of projects.

**Until P6, a missing `project_id` means `default`**, for people and for agents that a person created. So the first release works with old data before anything is written. For an agent that registered itself, a missing field never means `default`. Such agents exist only after P6, because P6 is a condition for turning enrollment on (section 13.1).

### 8.2 Backfill

A command in the hub binary, with the same configuration as the server:

```text
hub projects backfill --dry-run
hub projects backfill
```

- It creates `projects/default` and its slug if they are missing.
- It adds `project_id: default` to each thread, task, agent and memory without the field. It writes **only this field** (field mask, and the document must exist), in batches. A change at the same moment is not lost.
- It adds `project_id: default` to the metadata of each file without the field, see below.
- It can stop and run again. A second run changes nothing.
- At the end it counts what is still without the field: threads, tasks, agents, memories and files. At zero, it writes `backfilled_at` to `projects/default`. Otherwise it removes `backfilled_at`, ends with an error and prints the number of each kind.
- It prints counts only, never content. `--list` also prints the ids of what is left.

It is safe while the server works, because `default` is the only value that something without the field can have.

**Files.** The metadata of a file is not in Firestore. It is an object of its own, `artifacts/{id}.json`, next to the content `artifacts/{id}.bin`. The server writes it once, at the upload, and never changes it. So it can be filled in safely:

1. List the `.json` objects below `artifacts/`.
2. Read each one with its generation number. If it has a `project_id`, go on.
3. Add the field to the JSON and keep all other fields, also unknown ones. Write it back with the condition that the generation is still the same (`ifGenerationMatch`). If it is not, read it again.

The content is neither read nor written, so ids, links and downloads do not change. The local store does the same with its files: it writes a new file and renames it.

- The command needs permission to list and to replace objects in the bucket. The server itself does not list, so the operator gives this permission to the identity that runs the command, not to the server.
- **A file that cannot be changed**, for example because of a retention rule of the bucket or broken JSON, stays without the field. The command reports it. With `--accept-unreadable-files <number>`, exactly this number of files may remain, and the operator decides that. After P6 only people can open them. No agent can, also not one that could before.
- Content without metadata, from an upload that stopped in the middle, cannot be downloaded today either. It is counted separately and is no reason to stop.

Open browsers reload their lists during the backfill. With little data this is not noticeable.

### 8.3 Why a rollback needs a floor

Several writes replace the whole document. The client library then removes fields that the program does not know. **An older server that adds a message would remove `project_id` from the thread**, and it would not check projects at all. So:

| State | Rollback |
|---|---|
| Only General exists, before P6 | To any version. A removed field means `default`, which is right. |
| Only General exists, after P6 | To any version. Run the backfill again before P6 returns. |
| A second project was created | **Only to P3 or newer** (section 13). P3 knows the field and checks it. |

Therefore, creating a second project is possible only when all of these are true:

1. `EMBER_PROJECTS` is `on`. The default is `off`. With `off`, `POST /projects` gets `403 PROJECTS_DISABLED`. Every other rule works with `off` too.
2. `backfilled_at` is set, else `409 BACKFILL_REQUIRED`.
3. No instance older than P3 is running. The operator checks this before setting the flag.

If an older version must run after that, it is safer to stop the hub. The deployment notes must say so.

**P6 ends the exception for a missing field.** From then on, a thread, task, memory **or file** without the field belongs to no project:

| | Without the field, until P6 | Without the field, after P6 |
|---|---|---|
| Thread, task, memory, file: for people | In General | Visible in All projects, with the tag "No project". Files can be downloaded. |
| The same, for an agent | In General, for agents that a person created | `404`, as for another project |
| An agent | In General, if a person created it | Refused as a whole: `403 PROJECT_NOT_ALLOWED` (section 4.1) |

The server logs each case, without content. A mistake then closes access and does not open it.

**Effect on existing agents.** After a complete backfill there is none: the agents and everything that they can reach have `default`, files too. Only what the command reported as left over is out of reach for them.

**Before P6 is deployed**, the backfill runs once more and must end with zero, or with the number of files that the operator accepted. An old instance that still ran during P1 may have written something without the field after the first run. P6 checks `backfilled_at` at its start and stops with a message if it is missing.

### 8.4 Old CLI and old browser tabs

| Client | What happens |
|---|---|
| Old CLI | Works. It never names a project, and the key decides. It ignores new fields. |
| New CLI with an older server | Works. `project` is missing, so it is not shown. |
| Old browser tab, reading | Shows the content of all projects together, as today |
| Old tab, new thread, agent or memory | No project in the request: General |
| Old tab, message in a thread of another project | Works. The thread decides. |
| Old tab, with an attachment there | The upload goes to General, so the message gets `400`: "Reload this page, then attach the file again." The text stays in the field. |
| Old tab, assigns an agent of another project | `409`. Nothing is written. |

A missing project means General for people only. The new UI always sends one, and a test checks that.

### 8.5 Order of deployment

1. Rules with `projects` and `project_slugs`. No index is needed (section 10.3).
2. P1. Check that everything works. Run the backfill (P2).
3. P3, then P4 and P5, with the flag off.
4. Check that no old instance is running. Set `EMBER_PROJECTS=on`.
5. After some days without a warning, run the backfill again (section 8.3). Then P6.
6. Only then may agent enrollment be turned on.

There is no stop. Each step works with the data of the step before.

## 9. Archive

Version 1 has archive and unarchive, no deletion. A deletion would have to remove messages below threads, files in the bucket, memories and agents, and cannot be undone. It needs its own design.

Every allowlisted user can create, rename, archive and unarchive, as for agents today.

`POST /projects/{id}/archive`:

1. One transaction sets `archived` and `cleanup_pending`. From then on, no new work can start.
2. The server cancels the open tasks (queued, running, waiting for approval, and `needs_human` later), one transaction for each, with the same code as a normal cancel. Then it clears `cleanup_pending`. If it stops in the middle, the same request or the next load of the project list continues.

The confirmation shows the number of open tasks. A repeated request succeeds and changes nothing.

**Why cancel and not pause:** a paused task would start weeks later, when somebody unarchives, with a context that is out of date.

| In an archived project | Result |
|---|---|
| People read threads, tasks, memories, files | Yes. It is not in the switcher, but in Manage projects. Its content is not counted and not in All projects. |
| People create or change content | `409 PROJECT_ARCHIVED` |
| People take something away: cancel a task, revoke an agent, delete a memory | Yes |
| Agent `GET /agent/me`, own and shared memories, files | Yes |
| Agent poll | Empty, with `project.status: "archived"`. The client asks once every 24 hours. |
| Any other agent write, also on a running task | `409 PROJECT_ARCHIVED`. The client stops the work. |
| A new agent, or a resume from dormant | `409 PROJECT_ARCHIVED` |
| Agent keys | Stay valid. They work again after unarchive. |
| Notifications | None |

An agent learns this only about its own project. For another project it gets `404`, archived or not.

Unarchive checks the limit of 100 active projects. Cancelled tasks stay cancelled.

**Where the status is read.** Creating a task, claiming a task and registering an agent read the project in their transaction: one read more. Other requests may use a copy in memory that is at most 60 seconds old. Archive is for order, not for an emergency. To stop an agent at once, revoke it.

## 10. Firestore

### 10.1 A field, not subcollections

| | **Field `project_id` (chosen)** | Subcollections `projects/{id}/threads/…` |
|---|---|---|
| Rules | No change for existing collections | Every match again below `projects/{id}`, and collection-group rules for All projects |
| Indexes | None new | All existing ones again with collection-group scope |
| Live updates | The four subscriptions stay | One set for each project, or collection-group listeners |
| Finding by id (`/tasks/{id}`, links) | One read, as today | The project must be in every URL, or a query |
| Read cost | As today | Less for one project. The same for All projects and the counts. |
| Migration | One field, with the server running, can be repeated | Copy every document, including messages, to a new path, with double writes. Old servers and tabs do not find the new path. |
| Protection against a missing check | Only the server's check | The path helps a little. Agents do not use Firestore directly, so the server still decides. |

The strongest reason for subcollections would be rules for each project. There are none, because all people see everything, and agents never read Firestore directly.

### 10.2 Rules

| Collection | Client |
|---|---|
| `projects/{id}` (new) | Read: `isAllowedHuman()`. Write: no. |
| `project_slugs/{slug}` (new) | No access, written explicitly |
| All others | No change |

The allowlist stays in the rules as it is. Every list in the UI is for people who can see every project, so no rule reads `project_id`. A rules test checks that a person outside the list cannot read `projects`, and that nobody can write it.

### 10.3 Queries and indexes

**Version 1 needs no new index.** Firestore serves queries that only have equality conditions from the automatic single-field indexes.

| Query | Index |
|---|---|
| Threads, agents, memories with `project_id ==` | Automatic. The server sorts, as today. |
| Tasks with `project_id ==`, optional `status ==` or `thread_id ==` | Automatic, merged |
| Open tasks of a project (archive): `project_id ==`, once for each open `status ==` | Automatic, merged |
| Shared memories for an agent: `project_id ==` and `scope ==` | Automatic, merged |
| Projects with `status ==` | Automatic |
| Mentions in the poll | Existing index, no change |
| Poll of the connector protocol: `task_runs` with `poll_keys`, `claimable_at` | The index of that draft, no change. `poll_keys` only contains agents of the project. |

Queries with `project_id ==` find only documents that have the field. Until `backfilled_at` is set, the server reads the list as today and filters it itself.

Pages sorted by time would need `threads (project_id ASC, updated_at DESC)` and `tasks (project_id ASC, created_at DESC)`. Add them with that feature, not now. The emulator does not check composite indexes, so each query runs once against a real database before P3 is deployed.

### 10.4 Cost

| | Extra |
|---|---|
| Poll | 0 reads for the project check (the agent record is read anyway). At most one read a minute for each project and instance for the status. Mentions: one read for each different thread that was found, normally 0. |
| Claim, task creation, registration | 1 read |
| Agent message with attachments | 0. The metadata is read already. |
| Browser | One more subscription with one document for each project |

## 11. API

All paths start with `/api/v1`. Errors have the current body.

| Endpoint | Caller | Notes |
|---|---|---|
| `GET /projects?include=archived` | human | Active projects without the parameter. Each with `is_default`. |
| `POST /projects` | human | `{id?, name, machine_ids?}` → `201`. The client can send a UUID as `id`. The same request again gives `200` and no second project; the same id with another name or creator gives `409 CONFLICT`. `machine_ids` comes with E2 (section 12.2). |
| `GET /projects/{id}` | human | |
| `PATCH /projects/{id}` | human | `{name}` |
| `POST /projects/{id}/archive`, `…/unarchive` | human | Section 9 |

Changes in existing endpoints:

| Endpoint | Change |
|---|---|
| `GET /threads`, `/tasks`, `/agents`, `/memories` | `?project_id=`. Without it, people get all active projects and `?project_id=<archived>` gives an archived one. Each entry has `project_id`. |
| `GET /threads/{id}`, `/tasks/{id}`, messages | Response has `project_id`. Works for archived projects. |
| `POST /threads`, `/agents`, `/memories` (people) | `project_id`. Missing: `default`. |
| `PATCH /threads/{id}` | `project_id` gets `400 PROJECT_FIXED` |
| `POST /artifacts` (people) | Header `x-ember-project`. Missing: `default`. |
| `POST /threads/{id}/messages`, `POST /tasks` | No project field. The thread decides. Section 3.2. |
| `POST /tasks/{id}/decide`, `approve`, `reject` | `409 PROJECT_ARCHIVED` in an archived project |
| `POST /tasks/{id}/cancel`, `/agents/{id}/revoke` | No change |
| `POST /agents/{id}/rotate-key` | No change. The agent keeps its project. |
| `/me`, `/config`, `/devices`, `POST /threads/{id}/read` | No change. Read marks also work in an archived project. |
| Agent endpoints | Section 4.2 |

| HTTP | Code | Meaning |
|---|---|---|
| 400 | `INVALID_INPUT` | Bad name, or a reference that does not fit (section 3.2) |
| 400 | `PROJECT_FIXED` | An attempt to change the project |
| 400 | `PROJECT_REQUIRED` | A registration without a project, or a machine that would have none |
| 403 | `PROJECTS_DISABLED` | The flag is off |
| 403 | `PROJECT_NOT_ALLOWED` | A machine may not register agents there, or there is no such project. Also: the record of the agent has no project (section 4.1). |
| 403 | `NOT_MACHINE_OWNER` | `machine_ids` names a machine of another person (defined in agent enrollment) |
| 404 | `NOT_FOUND` | No such object. For agents also: in another project. |
| 409 | `PROJECT_ARCHIVED` | Section 9 |
| 409 | `PROJECT_IS_DEFAULT` | General cannot be archived |
| 409 | `PROJECT_LIMIT` | Section 2 |
| 409 | `AGENT_NOT_IN_PROJECT` | For people only |
| 409 | `PROJECT_MISMATCH` | A registered installation asks for another project (section 12.2) |
| 409 | `BACKFILL_REQUIRED` | Section 8.3 |

## 12. Machines, connectors and workspaces

### 12.1 Who stores what

The related work in Hangar is `chrischeng-c4/hangar#88`. These rules hold for every connector.

- The connector gives each of its workspaces a random id that has no path in it and survives a rename. It stores **workspace id → Ember project id**.
- **The Ember project id is the only identifier that counts.** Names are never compared.
- Ember does not need the workspace id, so the connector does not send it. It never sends folder paths. A workspace name leaves the machine only when a person sees it as the proposed project name and confirms it.

| Event | Result |
|---|---|
| Workspace or project renamed | The mapping stays. The other name does not change by itself. |
| Two workspaces with the same name | Two ids, so no confusion |
| Two workspaces for one project | Allowed. Each tab is still its own agent. |
| Workspace closed | The connector stops its agents there (agent enrollment section 10). The project and its content stay. |
| Workspace created again with the same name | A new id. The person chooses: connect to the earlier project, or another one. Never automatic. |
| Mapping lost | The person chooses again. |
| Workspace without a project | It registers no agent and takes no task. |
| Workspace gets another project | New installation ids, so new agents in the new project. The connector retires the old ones. |
| Project archived | The connector shows it and stops taking work. |

### 12.2 Registration

**The owner chooses, when approving a machine, in which projects it can register agents.** At least one, at most 50. Nothing is selected at first, except when there is only one project. There is no choice "all projects", because that would also include projects that are created later.

- The list `project_ids` is on the machine record. `GET /machine` returns id, name, slug and status of exactly these projects. Apart from its own state, a machine credential can read nothing else.
- `POST /machine/agents` must have `project_id`, else `400 PROJECT_REQUIRED`. For a new installation id, the server checks in the registration transaction that the project is in the list (`403 PROJECT_NOT_ALLOWED`, the same when there is no such project) and is active (`409 PROJECT_ARCHIVED`). An agent that is already registered can repeat its registration without this check.
- **The registration is sent by the connector or the CLI with the machine credential.** The agent itself has only its key and cannot choose or change the project.
- The same installation id with another project: `409 PROJECT_MISMATCH`, with the id of the present project.
- **Only the owner of the machine can change the list, also to remove a project.** `PATCH /machines/{id}` sends the whole list. It needs no renewal and no new code. Agent enrollment section 5.4 has the details. Somebody else who must stop a machine at once revokes it, which every allowlisted user can do.
- Removing a project stops only new registrations there. Agents that are already registered continue.
- `machine_ids` in `POST /projects` adds the new project to the lists in the same transaction. Every machine must belong to the caller (`403 NOT_MACHINE_OWNER`) and must not be revoked (`409 MACHINE_REVOKED`), and no list may get longer than 50 (`400 INVALID_INPUT`). Otherwise nothing is written, also no project. Each change writes the event "machine projects changed".
- A renewal shows the list and keeps it, unless the owner changes it.

### 12.3 Who can create projects

**Recommendation: in version 1, only people, in the web UI.** The dialog "New project" has the list of the owner's own machines: "Machines that can register agents here". So a new workspace needs one dialog, and then the connector finds the project in `GET /machine`.

The alternative is a permission for each machine, "can create up to 10 projects", set on the approval screen and off at first. It saves this dialog. A stolen credential could then fill the list with projects that have misleading names. It can be added later without changing data (`POST /machine/projects` and a counter on the machine record). Section 17.1 asks the owner.

### 12.4 CLI

- `ember whoami` and `ember poll` show the project.
- `ember register` gets `--project <id or slug>`. The CLI looks it up in `GET /machine`. With exactly one allowed project it can be left out. With more, the CLI lists them and stops.
- The task commands have no project option. The key decides.

## 13. Delivery plan

Each PR writes its tests first, works alone and can be deployed.

| # | Scope | Depends on | Acceptance |
|---|---|---|---|
| P1 | `project_id` on threads, tasks, agents, memories and artifact metadata, with the default value. Every write keeps it. Project type and name rules. | — | Old documents without the field can be read. Each kind of write keeps a `project_id` that is not `default`. Names: Chinese, joined emoji, control and direction characters, 0, 64 and 65 characters. Nothing else changes. |
| P2 | Backfill command, for Firestore and for the metadata of files | P1 | A dry run writes nothing. A run during writes loses no change. Stopping after one batch and running again completes. A second run writes nothing. **Files:** the content, the id and unknown fields of the metadata stay. A changed generation causes a new read and loses nothing. A file that cannot be written is reported, and then `backfilled_at` is not set unless exactly this number was accepted. Content without metadata does not stop the run. |
| P3 | All checks of sections 3.2, 4 and 6. Project in `GET /agent/me` and in the CLI. | P1 | For **every** row of 4.2, with two projects: the response for a foreign object is equal to the one for an unknown id, except for the id itself, and nothing is written. A list test fails when a new agent route has no such test. The old CLI passes its scenarios. |
| P4 | Projects API, limits, archive, filters, flag, rules, notification title | P2, P3 | Each code of section 11. Two creations with the same name at once give two slugs. A repeat gives one project. Archive stops in the middle and a second call completes. A claim and an archive at the same moment, in both orders: no task stays open. The rules test of 10.2. |
| P5a | UI: switcher, All projects, project tags, forms with a project, only agents of the project, links | P4, design | Each artboard state at 390 and 1440. Switching while a reply is on its way does not show content of the wrong project. Every create request has a project. |
| P5b | UI: create, rename, archive, manage | P5a | Each dialog state, keyboard and focus |
| P6 | A missing field belongs to no project | Backfill run again in production and complete, P5b | A thread, task, memory and file without the field: `404` for every agent, visible for people with "No project". An agent without the field: `403 PROJECT_NOT_ALLOWED` for every endpoint of 4.2 except `/agent/me`. Two missing values are not equal. An old file works for an existing agent after the backfill. Without `backfilled_at`, the server does not start. |

There is no separate PR for machines: `project_ids` is part of E2, and the check is part of E3.

### 13.1 Common order with the other two drafts

C is a PR of the connector protocol, E one of agent enrollment.

| Step | PRs | Why here |
|---|---|---|
| 1 | **P1**, **P2** | The data structure first. Everything later writes the field from the start. |
| 2 | **P3** | The rule exists before there are more agents, and C1 and E3 are tested against it |
| 3 | **C1** | New run records with `project_id`; no migration of them later |
| 4 | **P4** and **E1** | E1 changes agent creation; P4 is mostly new files. E1 uses the name cleaning that P1 added. |
| 5 | **E2**, **E3**, **E4**, **E5** on the server, and at the same time **P5a**, **P5b** in the UI | Different crates. Approving needs a list of projects from P4, not the switcher. |
| 6 | **Projects flag on**, then the second run of the backfill and **P6** | Projects are useful without enrollment. From here on, nothing without a project can be reached by an agent. |
| 7 | **E6a** and **C2**, then **C6a**, **E6b**, **E7**, **E8**, **E10** | As in agent enrollment, Plan A |
| 8 | **Enrollment flag on**, only after P6 and the complete backfill | Agents register themselves in their project |
| 9 | **C3**, **C4**, **C5**, **E9**, **C6b**, **C7**, **C8** | Mentions and handoff, inside a project |

- **All 7 PRs of this plan and the complete backfill are conditions for turning enrollment on**, in Plan A and in Plan B. Without P6, a missing field would still mean General, and a registered agent could meet content or a record without a project. Without P5a and P5b, people could not tell the projects apart or create one for a workspace.
- The code of E1 to E8 can be merged before P6, because the enrollment flag is off. E1 needs P1, E2 needs P4, E3 needs P3 and E7 needs P5a.
- In Plan A, 20 PRs come before the enrollment flag: 7 of this plan, 3 of the connector protocol and 10 of agent enrollment. In Plan B, 24.
- The result of steps 1 to 3 is useful alone. Changes that are in production now or on their way do not wait for this plan.
- If the owner chooses Plan B of agent enrollment, C3, C4, C5 and E9 move before step 8. The rest stays.

### 13.2 Test plan

- **Domain:** names, slugs, the one comparison function, default value, archive rules.
- **Repository:** the same cases against the in-memory and the Firestore implementation in the emulator. Concurrent: archive with claim, with task creation, with registration.
- **API:** a table with all agent routes and two projects. The bodies for "foreign" and "absent" are compared. All human endpoints with and without a project.
- **Files in the migration:** an object store in the test that refuses a write with an old generation. Files with, without and with a broken metadata object. After P6, an agent gets a file that was filled in and `404` for one that was not.
- **Migration:** start with data written by the last release before P1. Run P1, backfill, P3. Check each list, an old key, an old link. Then go back to the last release, write, and go forward again, with only General.
- **Rollback floor:** with two projects, P3 reads and writes everything and the fields stay.
- **End to end:** `scripts/e2e-emulator.sh` gets a second project with an agent of its own. Neither agent sees the other's task, thread, file or memory.
- **UI:** component tests, and headless screenshots at both widths.

## 14. Changes that the connector protocol needs

For PR #24. This document does not change it. That draft does not mention projects yet, so every row is still open.

| Section there | Change |
|---|---|
| 2, 4 | An agent has one project for its whole life. A run belongs to the project of its task. |
| 3 | `GET /agent/me` shows the project |
| 5.1 | `task_runs` gets `project_id`. `poll_keys` of an unassigned task: active agents **of the same project** that the other rules allow. |
| 6.1 | `project.status: "archived"` in the poll: stop work, poll once every 24 hours |
| 7.1 | New codes `PROJECT_ARCHIVED` and, for people, `AGENT_NOT_IN_PROJECT` |
| 7.2 | The poll has `project`. A held task of another project is `unavailable`. |
| 7.3–7.8 | The project check comes first, in the transaction, and answers `404`. It is before the trigger list check, which answers `403`. |
| 7.4 | Archiving cancels the task, so renew answers `cancelled` |
| 7.8 | `artifact_ids` must be files of the project |
| 7.9 | Mentions reach only agents of the thread's project. `wake` has one new reason, `unknown_agent`, for an unknown slug **and** for a slug in another project. |
| 7.10 | Both reads are limited to the project, in addition to their rules |
| 7.11 | Assignment, retry with another agent: same project, else `409 AGENT_NOT_IN_PROJECT`. Approve and retry in an archived project: `409 PROJECT_ARCHIVED`. |
| 9, 10 | Handoff works only inside a project. For a person, the system message says that the agent is in another project. For an agent it says only "not found". |
| 11 | No new limit. The limits count in the hub, not for each project. |
| 13 | Access to files and memories is limited to the project. The draft says now that it does not change it. Add: a project is no isolation on the machine. |
| 14 | Claim: one read more. Poll: no change. |
| 18 | PR 1 depends on P1 and P3. PR 5 uses the project check for mentions. |

## 15. Changes that agent enrollment needs

For PR #45. This document does not change it. The two drafts agree on everything in section 12, on the permissions inside a project, on the refusal of an agent without a project, and on the common order with P6 before the enrollment flag.

**What is left is only text there that describes an earlier version of this document:**

| Section there | Change |
|---|---|
| 5.4 | The list "Where projects.md still says something else" can go. All four points are done here: the order (13.1), old files (8.2 and 8.3), only the owner changes the projects of a machine (12.2), and an agent without a project is refused as a whole (4.1). |
| 17, "Order" | "With one difference" can go. P6 comes before the enrollment flag here too. |

## 16. Security model

| Threat | Measure | What remains |
|---|---|---|
| An agent names an object of another project | One check before all others, in the transaction | An endpoint without the check. The route table test of P3 makes this visible. |
| An agent tests whether something exists | Same answer for absent and foreign. No ids of its own choice for memories. No different result for a foreign slug. | Small time differences. Ids are random. |
| An agent chooses another project | The key decides. The machine's list decides at registration. `project_id` never changes. | |
| Content moves between projects through a shared memory | Memories are shared in one project only | A person who copies text |
| Text steers an agent to reach other projects | It has no permission there | What the agent can do on its machine |
| Leaked agent key | One project | That project's content that the other rules allow, until the revoke |
| Leaked machine credential | Only the chosen projects. It cannot create projects. | New agents there, with the small permissions of agent enrollment 8.2 |
| An older server removes or ignores the field | Flag, floor, and after P6 a missing field closes access, for files too. An agent without a project can do nothing. Enrollment is turned on only after P6. | An operator who goes below the floor |
| Another person widens the projects of a machine | Only its owner can change the list | Every allowlisted user can revoke the machine |
| Misleading project names | Cleaned, shown as text. Slug for equal names. Only people create projects. | Names that look alike |
| A person wants to hide a project from another person | Not supported. Everyone on the allowlist sees everything. | By decision |
| Two projects on one computer | Not covered by Ember | Programs of the same OS user can read each other's files. Use separate OS users or a sandbox. |

**What works before the connector protocol is done:** everything in sections 3, 4 and 6, from P3 on. It needs no run records, trigger list or enrollment. What waits for other PRs: the choice of projects for machines (E2, E3), handoff inside a project (C5), and stopping a running session after an archive (C2; before that, the agent learns it at its next write).

## 17. Decisions

### 17.1 For the repository owner

1. **All existing content and agents go to General, and nothing can be moved in version 1.** Proposed: yes. There is little data, and a move is the most difficult part of this design. The price: to sort an old thread into a project, you start a new thread there.
2. **Can an approved machine create projects itself?** Proposed: no in version 1. You create a project in the web UI and select the machines in the same dialog, once for each workspace. The alternative saves this step: a limit for each machine that you set when approving, off at first.

### 17.2 Defaults of this design

These need no answer. The owner can change each of them.

| Topic | Default | Reason |
|---|---|---|
| Projects for one agent | Exactly one. No exception in version 1. | Follows from the decision in section 1. Section 4.4 keeps the way open. |
| Projects of a machine | Chosen by the owner when approving. Only the owner changes them later, without a renewal. | An agent must not choose |
| Files from before projects | The backfill adds General to their metadata. What cannot be changed is for people only after P6. | A file without a project must not be open to every agent |
| Slugs of agents | Unique in the hub | Section 6 |
| Memories for the whole hub | None | Section 7 |
| Open tasks when archiving | Cancelled, with the number in the confirmation | Section 9 |
| Same project name twice | Allowed, with a warning and the slug | Nothing finds a project by name |
| Project name in notifications | Only with more than one active project | No noise for a hub with one |
