# Projects

**Status: Approved by the repository owner on 2026-12-20, with the design. Implemented so far: P1, P2 and P3 (section 13). P4 is implemented.**
Issue: [#49](https://github.com/chrischeng-c4/ember/issues/49), epic [#48](https://github.com/chrischeng-c4/ember/issues/48).

*Connector protocol* means the approved design in [agent-connector-protocol.md](agent-connector-protocol.md) (epic [#23](https://github.com/chrischeng-c4/ember/issues/23)).
*Agent enrollment* means the approved design in [agent-enrollment.md](agent-enrollment.md) (epic [#42](https://github.com/chrischeng-c4/ember/issues/42)).
Section 14 lists what the connector protocol must change. Agent enrollment has no open changes (section 15).

## 1. Goals and decisions

Decided by the repository owner (2026-12-20):

- Threads, tasks, agents and shared memories belong to a project. The screens can switch between projects.
- An agent sees and handles only the content of its own project.
- People on the allowlist see every project. There are no members or permissions for each project.
- One Hangar workspace maps to one project by default. Agents that register there go to that project.

- All existing content and agents go to General. Nothing can be moved to another project in version 1.
- Only people can create projects.
- A project can be archived, not deleted. Archiving cancels its open tasks, and results that were not sent yet are not saved.

Section 17.1 has the reasons. The rest of this document is the approved design. Its defaults (section 17.2) can be changed later by the owner.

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
| `archived_at`, `archived_by`, `cleanup_pending`, `archive_seq` | Section 9 |
| `created_machines` | SHA-256 of the sorted, distinct `machine_ids` of the creation, only for recognizing a repeated request (section 12.2). With E2. |

**Names.** The server removes spaces at both ends, control characters and characters that change the text direction, and normalizes to NFC. Then 1–64 Unicode scalar values must be left, **and at least one of them must be visible**, else `400 INVALID_INPUT`. Not visible are spaces, the characters with the Unicode property `Default_Ignorable_Code_Point` (for example U+200B, U+2060 and U+3164), the interlinear annotation characters U+FFF9–U+FFFB and the empty Braille pattern U+2800. Such characters stay in a name that also has a visible one, so the zero width joiner and the variation selectors of an emoji are kept. Chinese, emoji and joined emoji are allowed. Agent enrollment needs the same cleaning for names; both use one function, which P1 adds.

**Two projects may have the same name.** Nothing finds a project by name. When two active projects have the same name, the screens show the slug after it. The create dialog warns, but does not refuse.

**Slugs** come from the name with the existing `slugify_agent_name`, cut to 40 characters. An empty result gives `project-` and 8 characters of the id. A taken slug gets `-` and 4 characters of the id, then 8. `project_slugs/{slug}` makes it unique: it is created in the same transaction. `default` and `all` are reserved for projects: a name that gives one of them is treated like a taken slug, so "All" gets `all-3f9a`. The reserved words for agents are another list (section 6).

| Name | Slug |
|---|---|
| Atlas website | `atlas-website` |
| Atlas website (a second one) | `atlas-website-3f9a` |
| 行銷網站 🚀 | `project-9c04d1ee` |

**Ids.** A client may send the `id` of a new project. It must be a UUID in the usual lower-case form with hyphens, else `400 INVALID_INPUT`. So it can never be `default`.

**Limits.** 100 active projects and 500 in total. Over the limit: `409 PROJECT_LIMIT`. The numbers are in one document, `project_counters/hub`, with `active` and `total`. Create, archive and unarchive read and write it in their transaction. So two creations at the same moment meet in one document, and one of them is repeated with the new number. A count by query would depend on how the store treats new documents during a transaction. The backfill creates the document once (section 8.2). Without it, create, archive and unarchive answer `409 BACKFILL_REQUIRED`, so no second project can exist, and new content without a project goes to General.

**`general` is taken too**: it is the slug of the default project, also before its document exists.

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
| Artifact | `project_id` in its metadata | Agent upload: the agent's project. Upload by a person: the header `x-ember-project`. The UI puts there the project of the thread that the draft belongs to, not the one in the switcher. Long messages stored as artifacts: the thread. |
| Devices, machines, presence, agent keys | No | They belong to a person, a machine or an agent |

Tasks, memories and artifacts keep a copy, because they are checked or listed without reading a thread first. A copy cannot become wrong, because a project never changes after creation.

**New content always names its project.** The code that creates a thread, task, agent, memory or file must pass a project. It has no default, so forgetting it does not compile. The default value exists only for reading what was stored before. A test for each kind, and for each way to create it, looks at the stored document and finds the field.

**A long message stored as a file** gets the project of its thread on every path: a message of a person, a message of an agent, and a completed task that posts its result. `maybe_offload_message` therefore takes the project as a required argument.

### 3.2 Rules that keep it consistent

The server checks these for people and for agents:

| Reference | Rule | Otherwise |
|---|---|---|
| Task → assigned agent | Same project, checked in the transaction that writes the task | `409 AGENT_NOT_IN_PROJECT` |
| Thread → `active_agent_id` | Same project | `409 AGENT_NOT_IN_PROJECT` |
| Message → attachment | Stored, and same project as the thread | `400 INVALID_INPUT` |
| Completed task → `artifact_ids` | Stored, and same project as the task | `400 INVALID_INPUT` |
| Memory → `source_thread_id` | A thread of the same project. The UI leaves it empty when the person chooses another project than that of the open thread. | `400 INVALID_INPUT` |

For the `400` cases, "does not exist" and "is in another project" have the same response. The attachment rule is for messages of people and of agents. P3 brings both.

The two `409` rows treat an agent that does not exist like one of another project: it is not in the project.

A completed task keeps each id of `artifact_ids` once. More than 100 ids get `400 INVALID_INPUT`: no file is looked up and nothing is written.

A person can change the scope of a memory to an agent of another project. The request is accepted and the memory keeps its project, so that agent does not see it. This is the same as writing a memory for an agent that does not exist.

**When a person names a project that does not exist**, in a path, a body, a header or a filter, the answer is `404 NOT_FOUND`. For new content in an archived project it is `409 PROJECT_ARCHIVED`.

### 3.3 No moving in version 1

`project_id` is set once. A `PATCH` that contains it gets `400 PROJECT_FIXED`.

`POST /memories` with the `id` of an existing memory is a change, not a creation. For a person: another project than the stored one gets `400 PROJECT_FIXED`; without a project, the memory keeps its own. The server decides this in the transaction that reads the memory. For an agent, section 4.2 applies.

- **Threads.** A move shows the whole history, with its files, to other agents and takes it away from the present ones, perhaps in the middle of a task. It must change the thread, its tasks, run records, files and memories together, which does not fit in one transaction. To continue elsewhere, a person starts a thread in the other project and pastes what is needed.
- **Agents.** Its own memories and its running session would carry content into the other project. Register a new agent there and revoke the old one.
- **Memories.** A person copies the text into a new memory.

A later version can add a move for threads without open tasks. The data does not prevent it.

## 4. Agents and other projects

### 4.1 One rule

**Each agent has exactly one project, `P`. The key decides it. An agent never names a project.**

1. Authentication finds the agent, and with it `P`. **An agent whose record has no project is refused as a whole**, before any object is read: `403 PROJECT_NOT_ALLOWED` for every request except `GET /agent/me` (with `project: null`) and, with agent enrollment, `POST /agent/retire`. Its record is damaged, and nothing that it asks for can be right.
2. Each object that a request names is read, and its project is compared with `P` **before any other check**. Then comes the status of the project (section 9), and only then everything else (status of the task, assignee, lease, owner). In a transaction, the checks are inside it.
3. Another project, or no such object: the same status, code and message.
4. A request of an agent that contains a `project_id` (body, query or header) other than `P` gets `400 INVALID_INPUT`. The server does not look whether that project exists.

**How rule 4 is done.** The JSON types ignore fields that they do not know, so a wrong `project_id` would pass without a word. Therefore all agent routes read their input through one shared step. It looks for `project_id` in the query and for the header `x-ember-project`. On a route with a JSON body, it also parses the body as plain JSON and looks at the top level. It compares each value with `P`, and only then builds the request type. **The body of `POST /artifacts` is the file itself.** There, only the header and the query are checked, and the body is never parsed, also not when the file is JSON and contains a `project_id`. `null` or a value that is not text counts as "other than `P`". Fields inside a checkpoint or an approval payload are the agent's own content and are not looked at. Other unknown fields are still ignored, so old and new CLIs keep working.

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
| `…/complete` with `artifact_ids` | Repeated ids count once. At most 100 ids, checked after the project of the task and before any file is looked up. Each file in `P` | `400 INVALID_INPUT` |
| `…/complete` with `post_to_thread=true` | This also posts a message: the thread is the one of the task, `mentions` follows section 4.3, and a long text is stored as a file of the thread's project | The client names no thread, so there is no such case |
| `POST /agent/threads/{id}/messages` | Thread in `P` | `404 NOT_FOUND` |
| The same, `task_id` | A task of this thread | `400 INVALID_INPUT` |
| The same, `attachments` | Each file in `P` | `400 INVALID_INPUT` |
| The same, mentions in the text | Section 6 | No effect |
| `POST /artifacts` | — | The server writes `P` |
| `GET /artifacts/{id}` | File in `P`. The server reads the metadata and compares first. It reads the content only after that. | `404 NOT_FOUND` |
| `GET /memories` | Shared memories of `P` together with its own. `limit` counts after both are filtered, put together and sorted. | Left out. `scope=agent:<other id>` gives an empty list. |
| `POST /memories` without `id` | — | The server writes `P` |
| `POST /memories` with `id` | Updates a memory that the agent can see. It no longer creates one. | `404 NOT_FOUND` |
| `DELETE /memories/{id}` | Memory in `P`, then today's rules | `404 NOT_FOUND` |

`GET /agent/poll` has the same `project` object, so that `ember poll` can show it (section 12.4).

The second paths of the same actions (`/agents/me…`, `/tasks/{id}/claim` and so on) use the same handlers. Every path exists below `/api/v1` and below `/api`. The route tests run with both.
`GET /projects`, `/threads`, `/tasks`, `/agents` stay closed to agents.

**Why an agent cannot choose the id of a new memory any more.** If it could, the answer for a used id would tell that something exists in another project. The CLI never sends an id. People can still choose one, because they see every project.

**This is an incompatible change**: an agent that creates a memory with an id of its own gets `404` in place of `201`. Section 8.4 lists all such changes.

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
  - It uses **one query** for all of them (`slug in […]`), and compares the project of each result itself. The cost is one read for each agent found, at least one. The reserved words (section 6) are taken out first, so a message with only those costs nothing. `dispatch_task` uses the same result.
  - We considered one read of all agents of the project for each message. It costs a read for every agent, also revoked and dormant ones, and is more expensive as soon as a project has more agents than the message has mentions.
- The poll reads the threads of the messages that it found and drops those outside `P`.

The query, its index and `messages` do not change. If dropped messages leave fewer than the limit, the server does not search further. With the first measure, this concerns only messages from before this change. The connector protocol removes `unread_mentions` later.

### 4.4 More than one project for an agent

**Not in version 1.** An agent has one project.

- A coordinating agent, such as a console, normally coordinates one project. Use one agent for each project. A session can hold several agent identities only if its connector supports that, and the connector keeps their content apart.
- An agent that reads two projects is a channel between them: text from one can steer it to write into the other.

Two later additions fit the data model. Neither is part of this plan:

1. **Hand over.** A person or an agent sends a task to another project. The server copies the chosen text and files into a new thread there. The receiver sees only the copy. No agent reads both sides. This should come first.
2. **A supervising agent.** A person opens extra projects for one agent, one by one. Read only by default, can be taken back at any time, shown clearly on the agent card. It is stored as a list in its own server-only document and never follows from a name or kind. `project_id` stays the home project, where the agent writes.

A workspace without a project registers no agent and takes no task.

## 5. People

### 5.1 Switching

- While there are fewer than two active projects, there is no switcher, and no screen or form shows anything about projects (decided by the repository owner on 2026-12-21). The one exception is the entry **Projects** in the account menu (section 5.7).
- The switcher is in the header of every screen. It lists **All projects**, then the active projects by name, then **New project** (only where projects can be created, section 5.7) and **Manage projects**.
- It filters all four screens. The browser remembers the last choice for each account. Without one, or when that project is archived or does not exist any more, it is All projects.
- A project shows the number of threads that are unread for this person plus tasks that wait for approval or have stopped (`needs_human`, or an expired lease that the page knows of). The badges at Threads and Tasks count the chosen project. (Counting stopped tasks is a default set on 2026-12-20, [connector protocol](agent-connector-protocol.md) section 20.3.) A dot on the switcher says that another project needs attention.
- With more than 8 projects, the list has a field that filters it by name or slug.

**The browser keeps loading all threads, tasks, agents and memories, as today, and filters them.** Every project's count needs this data anyway, switching is immediate, and there is no extra subscription. The API also filters with `?project_id=`. When the lists become too large, the UI uses that and the counts move to the server. That is later work.

### 5.2 All projects

- Threads, task cards, agent cards and memories show the project name. With one chosen project they do not.
- New thread, Register New Agent and Add Shared Memory need a project. With one chosen project, New thread has no project field: the thread gets the chosen project, as on the design's switcher boards (decided by the repository owner on 2026-12-21). The agent and memory forms show the field with the chosen project in it. In All projects, the field is empty at first. The person must choose, so that nothing goes to the wrong project by accident.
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

The design is on the project's design canvas. The repository owner confirmed it on 2026-12-20. It shows each state at 1440 and at 390.

| Screen | States |
|---|---|
| Switcher in the header. On a phone it takes the place of the app name and opens a sheet. | Closed, open, another project needs attention, long and Chinese names, equal names, many projects, loading, failed |
| All projects | Project tag on threads, agents, tasks and memories. On a phone the tag is above the approval. |
| New project, rename | Empty, name missing, name exists already, sending, limit reached |
| Archive | Confirmation with the number of open tasks and what is lost, in progress, failed before anything was changed, stopped part way, over because somebody else changed the project, not finished (no Unarchive until it is), done, unarchive, unarchive refused, a task that was cancelled by the archive |
| Manage projects | Active, archived, only General ("No projects yet"), creating turned off, could not load |
| Machines in the New project dialog | With machines; no block without them (section 5.7) |
| Account menu | With **Projects**, and without it (section 5.7) |
| Project without content | One text for each of the four screens |
| Links | Switched to another project, archived, no such thread |
| Old page | The server asks for a project and the page does not know projects: reload, the text stays |
| Assign to | Only agents of the thread's project, no agents, an agent of another project typed by hand |
| Content without a project | Tag "No project", for people only (section 8.3) |

The projects of a machine (approving, renewing, the machine card and "Change projects") are on the screens of agent enrollment.

### 5.7 How to reach Manage projects

Decided by the repository owner (2026-12-21):

- With fewer than two active projects, the switcher stays hidden. A person opens Manage projects with **Projects** in the account menu at the top right, and creates the first project there.
- With `EMBER_PROJECTS` off, the ways to create a project are hidden. `GET /projects` says whether a project can be created. With the flag off and only General, the screens look exactly as they did before.

**`can_create`.** Each entry of `GET /projects` has `can_create`, the same value on every entry. It is `true` when `EMBER_PROJECTS` is `on` and the backfill has run (`backfilled_at`), the two conditions of section 8.3 that the server can see. The limits of section 2 are not part of it: the create dialog says when one is reached. The answer stays a list, so old pages and the CLI ignore the field. General is always in the list, so there is always an entry to carry it. A page treats a missing field as `false`.

| State | Switcher | **Projects** in the account menu | **New project** |
|---|---|---|---|
| Only General, `can_create` false | No | No | No |
| Only General, `can_create` true | No | Yes | Yes |
| Another project exists, fewer than two active (the others are archived) | No | Yes | If `can_create` |
| Two or more active projects | Yes | Yes, it opens the same screen as **Manage projects** | If `can_create` |

- The entry stays while any project other than General exists, also with the flag off. Otherwise nobody could unarchive a project, or finish an archive, after the last other active project was archived.
- With `can_create` false, people can still rename, archive, unarchive and continue archiving. Only creating is missing.
- Until the list of projects has loaded, there is no entry.

**Machines in the New project dialog** (decided by the repository owner on 2026-12-25). The list of section 12.3 is shown only when the person has at least one machine that is not revoked. With none, or when the machines cannot be read, the whole block is left out: there is no "No machines yet" text, because the web UI has no screen to connect a machine yet.

## 6. Mentions and assignment

**Only agents of the thread's project can be mentioned or assigned.** The server checks it. The pickers only show them.

| Action | Agent of another project |
|---|---|
| A person picks or types `@` | Not in the list |
| A person types the whole slug | The message is posted. No mention and no task. The composer says under the field: "@reviewer-3f9a is in another project and will not see this." |
| A person assigns a task | `409 AGENT_NOT_IN_PROJECT` |
| `dispatch_task` without an assignee | The first mentioned agent **of this project**. If there is none, the task is unassigned, for the agents of this project only. |
| An agent writes the slug | Nothing happens, and the response does not tell it apart from an unknown slug |

**Slugs stay unique in the whole hub**, because:

- Stored mentions are only a slug. If two projects had `@reviewer`, every old mention would need a project to be clear.
- In All projects, `@reviewer` means one agent.
- Agent enrollment already reserves slugs in the hub and adds a part of the id to registered agents, so two projects can both have a "Reviewer".
- A later hand-over between projects needs a clear name.

The price: an agent that a person creates can have the plain name `reviewer` only once in the hub. That person sees `409` and chooses another name, for example "Atlas Reviewer". An agent never sees this conflict.

**Reserved words.** The complete list is `all`, `everyone`, `here`, `system` and `ember`. It is one constant in `ember-domain`, used for creating agents and for reading mentions.

- **A new agent cannot have one of these slugs.** From P3 on, `POST /agents` answers `400 INVALID_INPUT` with "This name is reserved. Choose another name." The comparison is with the finished slug, so "Here!" is refused and "Here Bot" is not. Registered agents always have a part of their id in the slug, so this cannot happen to them.
- **An agent that already has one** keeps its slug, key, tasks and memories, and people can still assign tasks to it. But from P3 on, the word in a text calls nobody, also not this agent. Nothing is renamed, because old messages contain the slug. To call it by name again, a person creates an agent with another name and revokes the old one. The backfill command prints how many active agents this concerns, and `--list` prints their ids, so that the operator knows before P3.

**This depends on E1 of agent enrollment.** Today's check for a free slug is a query before the write, so two creations at the same moment could both pass. E1 adds a reservation document for each slug, in the same transaction. Until then, the rules here do not need unique slugs to be safe: each lookup compares the project of every agent that it finds, so a slug can at most mean an agent of the own project. E1 comes before the projects flag (section 13.1).

## 7. Shared memories

- `scope: shared` now means shared **in its project**. The value in the API does not change.
- An agent reads the shared memories of its project **and** its own, as one list. The limit of the request is applied to that list, not to each half. Today's rules about who can change them stay.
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
hub projects backfill --check
```

`hub` is the server's executable (`ember-hub`). Without arguments it starts the server as before. Unknown arguments are an error.

- The exit code is `0` for success, `1` when something is left, a check fails or the store cannot be reached, and `2` for wrong arguments.
- It needs a real database. With the in-memory store it refuses to run, so a job without the database settings cannot report success. A Cloud Run job (`CLOUD_RUN_JOB`) uses Firestore, like a service (`K_SERVICE`).
- "Without the field" means: no `project_id`, or one that is `null` or empty.

- It creates `projects/default` and its slug if they are missing.
- **It creates `project_counters/hub` only if it does not exist**, before it ever writes `backfilled_at`. One transaction reads the counter and all projects, and creates the document from their number. An existing counter is never written, so a repeated run cannot overwrite the number of a creation or an archive at the same moment. While there is no counter, these are refused (section 2), so nothing can change between the count and the creation. Two runs at once: one creates it, the other finds it.
- It adds `project_id: default` to each thread, task, agent and memory without the field. It writes **only this field** (field mask), in groups, one document at a time: it reads the document again, and writes only if it still exists and is still without the field, with the condition that its `update_time` did not change since this read. A change at the same moment is not lost, a memory that was stored again under its id in another project keeps that project, and no lock makes a write of the server fail.
- It adds `project_id: default` to the metadata of each file without the field, see below.
- It can stop and run again. A second run changes nothing.
- At the end it counts what is still without the field: threads, tasks, agents, memories and files. At zero, or when only accepted files are left (see below), it writes `backfilled_at` to `projects/default` and removes `backfill_failed_at`. Otherwise it writes `backfill_failed_at`, **leaves `backfilled_at` as it is**, ends with an error and prints the number of each kind.
- It prints counts only, never content. `--list` also prints the ids of what is left.
- The first line names the file store, `file store: gcs` or `file store: local`. **The operator checks this line**: `local` where the server uses a bucket means that the bucket is not set, and no file of the hub was looked at.
- `--check` does the same scan and writes nothing. It ends with success only if nothing is left except accepted files, `backfilled_at` exists and there is no `backfill_failed_at`. It is the check before P6 is deployed (section 8.3).

**The backfill does not compare `update_time` with that of its listing.** The `update_time` condition above only covers the moment between the second read and the write. The command asks whether the field is missing, not when or why, and fills in `default`. That is right as long as everything without the field belongs to General: true while only P1 and P2 write, because nothing else than General exists. **Check this again from P3 on**, when other projects can exist. It still holds then, because every server from P3 on keeps and writes the field, and the command writes only where the field is still missing when it writes. It does not hold if an instance below the oldest allowed version (section 8.3) has run after a second project was created: that one removes the field from content of other projects, and a backfill would move it to General. So before the run of section 8.3, when other projects exist, run `--dry-run` first. After a complete run it should find nothing; if it finds something, find the cause before running the command.

**It may run only when no instance older than P1 gets requests any more.** It is safe next to P1 and newer, because these keep the field, always write it on new content, and `default` is the only value that something without it can have. Next to an older instance it is not: that one replaces whole documents in many places, for example the thread each time somebody opens it and the read mark is written. It would remove the field again just after the count said zero.

`backfilled_at` says that a run was complete **at that time**. It does not prove that this is still so. `backfill_failed_at` says that a later run found something that it could not fill in. Neither changes how a running server treats a request, except that `POST /projects` needs `backfilled_at`. A run that was stopped in the middle writes neither, and `--check` finds what it left.

**Files.** The metadata of a file is not in Firestore. It is an object of its own, `artifacts/{id}.json`, next to the content `artifacts/{id}.bin`. The server writes it once, at the upload, and never changes it. So it can be filled in safely:

1. List the `.json` objects below `artifacts/`.
2. Read each one with its generation number. If it has a `project_id`, go on.
3. Add the field to the JSON and keep all other fields, also unknown ones. Write it back with the condition that the generation is still the same (`ifGenerationMatch`). If it is not, read it again.

The content is neither read nor written, so ids, links and downloads do not change. The local store does the same with its files: it writes a new file and renames it. **For the local store this is best effort only**: a file system has no condition on a rename. The command checks that the metadata still exists just before it renames; a deletion between that check and the rename brings the metadata back. The local store is for development and for a single machine, where nothing deletes files by itself.

The bucket may delete old files by itself, so a file can disappear while the command runs:

- A file that is deleted after it was listed, and before it is read or replaced, is skipped and counted. It is not a failure and does not affect `backfilled_at`.
- The generation condition also means that a deleted metadata object is never created again.
- Metadata without content is filled in like any other. Its download still answers `404`.
- A replaced metadata object counts as new for an age-based deletion rule, so it can live longer than its content. That is harmless: the download answers `404`.
- The command and the server are the same executable with the same settings, so it can run as a one-time job.

- The command needs permission to list and to replace objects in the bucket. The server itself does not list, so the operator gives this permission to the identity that runs the command, not to the server.
- **A file that cannot be changed**, for example because of a retention rule of the bucket or broken JSON, stays without the field. The command reports it. The operator can accept such files **one by one**: `--accept-files <path>` reads a list of ids, one on each line, for example the `file <id>` lines of `--list`. Empty lines and lines that start with `#` are ignored; any other line that is not a file id is an error, and nothing is written. It cannot be used with `--check` or `--dry-run`.
  - The command stores the SHA-256 of each accepted id in `project_counters/backfill`, at most 1,000. Later runs and `--check` use that list, so it has to be given only once.
  - A file that is left and **not** in the list is an error, also if the number is the same as before. So a new broken file cannot take the place of an accepted one.
  - An accepted id whose file can be changed by now is filled in like any other.
  - After P6 only people can open the accepted files. No agent can, also not one that could before.
- Content without metadata, from an upload that stopped in the middle, cannot be downloaded today either. It is counted separately and is no reason to stop.

Open browsers reload their lists during the backfill. With little data this is not noticeable.

### 8.3 Why a rollback needs a floor

Many writes replace the whole document. The client library then removes fields that the program does not know. **An older server removes `project_id` from a thread when it adds a message, changes the title or only marks it as read**, and it would not check projects at all. So each step that people have used sets the oldest version that may still run:

| What has happened | Oldest version | Why |
|---|---|---|
| Only General ever existed | Any | A removed field means `default`, which is right |
| A second project was created | **P3** | It knows the field and checks it |
| A project was archived, also if it is active again now | **P4** | P3 does not know the status. It would start work in an archived project and lose the reason of a cancelled task. |
| A machine has a list of projects | **E2** | Older ones do not know machines and their list |
| An agent has registered itself | **E3** | Older ones do not know the rules for such an agent |

The newest one that applies counts. If an older version must run in spite of that, it is safer to stop the hub. The operator's notes must say so.

**Going back from P6 and forward again** is possible within these limits. P6 may return only after the backfill has run again and scanned everything.

Creating a second project is possible only when all of these are true:

1. `EMBER_PROJECTS` is `on`. The default is `off`. With `off`, `POST /projects` gets `403 PROJECTS_DISABLED`. Every other rule works with `off` too.
2. `backfilled_at` is set, else `409 BACKFILL_REQUIRED`. A `backfill_failed_at` next to it does not matter here: until P6, a missing field still means General.
3. No instance older than P4 is running. The operator checks this before setting the flag.

**P6 ends the exception for a missing field.** From then on, a thread, task, memory **or file** without the field belongs to no project:

| | Without the field, until P6 | Without the field, after P6 |
|---|---|---|
| Thread, task, memory, file: for people | In General | Visible in All projects, with the tag "No project". Files can be downloaded. |
| The same, for an agent | In General, for agents that a person created | `404`, as for another project |
| An agent | In General, if a person created it | Refused as a whole: `403 PROJECT_NOT_ALLOWED` (section 4.1) |

The server logs each case, without content. A mistake then closes access and does not open it.

**Effect on existing agents.** After a complete backfill there is none: the agents and everything that they can reach have `default`, files too. Only what the command reported as left over is out of reach for them.

**Before P6 gets requests, each time, the backfill runs again**, after the last instance older than P1 is gone. It scans everything from the start, whatever `backfilled_at` says, and must end with zero, or with only accepted files. This holds for the first deployment of P6 and for every return to it after a rollback.

**The check is a step of the deployment, not of the server's start.** Before P6 gets requests, `hub projects backfill --check` must end with success. If it does not, the deployment stops and the present version goes on serving.

**P6 itself always starts**, with or without `backfilled_at`. If it stopped, a version that is already serving could not start new instances when the load rises, only because a later run failed or a field is gone. A missing or failed backfill opens nothing: without the field there is no access for agents, whatever the two marks say. At its start the server logs a warning if `backfilled_at` is missing or `backfill_failed_at` is set.

### 8.4 Old CLI and old browser tabs

| Client | What happens |
|---|---|
| Old CLI | Works. It never names a project, and the key decides. It ignores new fields. |
| New CLI with an older server | Works. `project` is missing, so it is not shown. |
| Old browser tab, reading | Shows the content of all projects together, as today |
| Old tab, new thread, agent or memory, **one active project** | No project in the request: General. It is the only active one, because it cannot be archived. |
| Old tab, the same, **two or more active projects** | `409 PROJECT_NOT_CHOSEN`: "Reload this page to choose a project." Nothing is written. The text stays in the field. |
| Old tab, changes an existing memory | Works. The memory keeps its project. |
| Old tab, message in a thread of another project | Works. The thread decides. |
| Old tab, with an attachment | With one active project: General, as today. With two or more, the upload gets the same `409`. The file is marked as failed with the message, and the text stays in the field. |
| Old tab, assigns an agent of another project | `409`. Nothing is written. |

So a missing project means General only for people, and only while there is nothing to choose from. **The server does not guess where new content belongs.** The new UI always sends a project, and a test checks that. The number of active projects comes from `project_counters/hub`.

**Incompatible changes**, all from P3 on:

| Request | Before | After |
|---|---|---|
| Agent: `POST /memories` with an `id` that does not exist | `201`, a new memory with this id | `404 NOT_FOUND`. Leave the `id` out to create one. |
| Agent: any request with a `project_id` other than its own | The field was ignored | `400 INVALID_INPUT` |
| Person: `POST /agents` with a name that gives a reserved word | `201` | `400 INVALID_INPUT` (section 6) |
| A mention of an existing agent whose slug is a reserved word | Reached the agent | No effect (section 6) |
| Person: a message with an attachment that is not a stored file of the thread's project | Accepted | `400 INVALID_INPUT` (section 3.2) |
| Person or agent: a memory whose `source_thread_id` is not a thread of the memory's project | Accepted | `400 INVALID_INPUT` (section 3.2) |
| Person: a task or a thread for an agent that does not exist | Accepted | `409 AGENT_NOT_IN_PROJECT` (section 3.2) |
| Agent: `…/complete` with `artifact_ids` that are not stored files of its project, or more than 100 different ones | Accepted | `400 INVALID_INPUT` (sections 3.2 and 4.2) |

From P4 on, a script that acts as a person and creates content must send a project as soon as there are two active ones. The release notes of P3 and P4 list these points.

### 8.5 Order of deployment

This is the same order as in section 13.1, seen from production:

1. Rules for the new collections (section 10.2). No index is needed (section 10.3).
2. P1. Check that everything works and that no older instance gets requests. Then run the backfill (P2).
3. P3, then C1, then P4 and E1, then P5a and P5b, with the projects flag off.
4. Check that no instance older than P4 is running. Set `EMBER_PROJECTS=on`.
5. After some days without a warning, run the backfill again, then `--check` (section 8.3). Only if it succeeds, deploy P6.
6. Only then may agent enrollment be turned on.

There is no stop. Each step works with the data of the step before.

### 8.6 What the operator gets

Running the backfill, the rules and the flags in production belongs to whoever deploys the hub, not to the PRs of this plan. This is the list to hand over. How it is done there is not part of this document.

| Kind | What | With |
|---|---|---|
| New collections | `projects`, `project_slugs`, `project_counters` | P2, P4 |
| Firestore rules | `projects`: allowlisted people read, nobody writes. `project_slugs` and `project_counters`: no access for clients. | Before P2 |
| Indexes | None. One check against a real database that the `in` query on `agents.slug` and the archive query work without a new index. | Before P3 and P4 |
| Environment variable | `EMBER_PROJECTS` = `off` (default) or `on` | P4. On in step 4 above. |
| One-time command | `hub projects backfill --dry-run`, then `hub projects backfill`. Check that the output names the file store of the server (`file store: gcs` with a bucket). | After P1, when no older instance gets requests |
| The same command again, then `hub projects backfill --check` | Both must succeed: nothing left, or only files that were accepted by id. If not, do not deploy P6. | Before P6 gets requests, each time |
| To decide | Files that cannot be filled in: repair them, or accept them by id (section 8.2) | After the first backfill |
| To watch | The warning of P6 at its start about the backfill. The server runs, but agents may miss content. | From P6 on |
| Permission for the command | List, read and replace objects below `artifacts/` in the file bucket, and read and write Firestore. Not for the server. | Before the first backfill |
| To check | Does the bucket have a retention rule or a hold that forbids replacing metadata objects? A rule that deletes old objects is fine (section 8.2). | Before the first backfill |
| Rollback | The table of oldest versions in section 8.3 | From step 4 on |

## 9. Archive

Version 1 has archive and unarchive, no deletion. A deletion would have to remove messages below threads, files in the bucket, memories and agents, and cannot be undone. It needs its own design.

Every allowlisted user can create, rename, archive and unarchive, as for agents today.

`POST /projects/{id}/archive`:

1. If the project is active, one transaction sets `archived` and `cleanup_pending`, **raises `archive_seq` by 1**, and changes the counter. From then on, no task can become open. The request remembers this `archive_seq`. If the project is archived already, the request reads the present one and continues with step 2.
2. In the same request, the server looks for open tasks (queued, running, waiting for approval, and `needs_human` later) and cancels them, one transaction for each. Each of these transactions reads the project and goes on only if it is archived **with the same `archive_seq`**. It stops after 50 tasks or 10 seconds.
3. It repeats the search, for all of these states, until one whole round finds nothing. Only then one more transaction clears `cleanup_pending`, again only if the project is archived with the same `archive_seq`.
4. The answer has the project with `cleanup_pending` and `archive_seq`, `cancelled_tasks` (the number of this request) and `remaining_tasks` (open tasks that are left, counted at the end of this request). While `cleanup_pending` is `true`, the UI sends the request again, now with `{archive_seq}`, and shows the progress.

**Why `archive_seq`.** Without it, an old request could end a newer archive: A archives and finds no open task. B unarchives, and a new task starts. C archives again. Now the last transaction of A finds an archived project and would clear `cleanup_pending`, although the new task is still open. With the number, A sees that its archive is over and changes nothing.

- If a transaction finds another `archive_seq` or an active project, the request stops and answers `409 CONFLICT`. What it cancelled before that stays cancelled.
- **A request that contains `archive_seq` only continues that archive. It never starts one.** If the project is active by now or has another number, the answer is `409 CONFLICT` and nothing is written. Otherwise the repeated request of an open dialog would archive a project again that somebody has just unarchived. The UI then reloads the project and stops. "Continue archiving" sends the number too.
- The number never gets smaller. Unarchive leaves it as it is. A project without the field has 0.

**The progress** is "X of Y tasks cancelled". X is the sum of `cancelled_tasks` of all answers to this dialog. Y is X plus `remaining_tasks` of the last answer. Y can become smaller when a task ends by itself, but not larger, because no task can become open. "Continue archiving" in a new dialog starts again at 0 of what is left. Complete is only what has `cleanup_pending: false`. Before the first answer there are no numbers, only "Archiving…".

Rules for this:

- **Closing the dialog stops the repeating.** The person can close it after the first answer. The request that is on its way still finishes on the server; no further one is sent. Manage projects offers "Continue archiving".
- **No work after the answer, and no change by a `GET`.** If the browser closes in the middle, the project stays archived with `cleanup_pending: true`. No agent can work on the tasks that are left. Manage projects shows it with "Continue archiving", for every person.
- **A task that ended in the meantime counts as done.** The cancel code answers `Conflict` for it. The same kind of error can also mean that two transactions met, so the server reads the task again: closed means done, open means try again.
- If one task cannot be cancelled, the others still are. If a request makes no progress, the UI stops and shows the error with "Continue archiving".
- **Two kinds of failure, two texts.** Only when step 1 itself is refused or fails does the dialog say "Nothing was changed", with "Archive project" to try again. When anything fails after that, the project is archived. The dialog then says so, gives the number of tasks that are still open, and offers "Continue archiving". If the UI does not know which one it was, for example because the connection broke, it reads the project first.
- A repeated request for an archived project without `cleanup_pending` succeeds and changes nothing, if it has no `archive_seq` or the present one.

**No task can slip through.** Every transaction that leaves a task in `queued`, `running` or `waiting_approval` (and `needs_human` later) reads the project in the same transaction and refuses if it is archived. These are: create, also by `dispatch_task`; claim; checkpoint; ask for approval; approve; and later renew, release, retry, handoff and tasks from mentions. If it was first, the archive waits for it or comes after it, and the search finds the task. If the archive was first, it is refused. So an approval cannot move a task from "waiting" to "queued" between two searches and leave it there for the next unarchive.

**Running work is lost, and the confirmation says so.** The result that an agent has not sent yet cannot be saved. The dialog shows the number of open tasks and the sentence "Running work stops. Results that were not sent yet are not saved." A task cancelled this way stores `cancel_reason: "project_archived"`, and its card shows "Cancelled because the project was archived". A task that was running is also marked `cancelled_while_running`, and its card says that the work may have continued ([connector protocol](agent-connector-protocol.md) section 7.11, confirmed by the repository owner on 2026-12-20).

**The agent always gets `409 PROJECT_ARCHIVED`**, also when its task is cancelled already, its lease has ended or the step limit is reached. The project check comes before those (section 4.1). So the agent does not take it for a lost lease and try again. Complete and fail therefore also read the project in their transaction.

**Why cancel and not pause:** a paused task would start weeks later, when somebody unarchives, with a context that is out of date.

| In an archived project | Result |
|---|---|
| People read threads, tasks, memories, files | Yes. It is not in the switcher, but in Manage projects. Its content is not counted and not in All projects. |
| People create or change content | `409 PROJECT_ARCHIVED` |
| People take something away: cancel a task, **reject an approval**, revoke an agent, delete a memory | Yes. A reject is the same as a cancel here: the task ends as `cancelled`. |
| People approve | `409 PROJECT_ARCHIVED`, because the task would become open again |
| Agent `GET /agent/me`, own and shared memories, files | Yes |
| Agent poll | Empty, with `project.status: "archived"`. The client asks once every 15 minutes, so that an unarchive reaches it soon. A client that polls less often for another reason keeps that. |
| Any other agent write, also on a running or cancelled task | `409 PROJECT_ARCHIVED`. The client stops the work, as in [connector protocol](agent-connector-protocol.md) section 7.4. |
| A new agent, a resume from dormant, or a repeated registration of a dormant agent | `409 PROJECT_ARCHIVED` |
| Agent keys | Stay valid. They work again after unarchive. |
| Notifications | None |

An agent learns this only about its own project. For another project it gets `404`, archived or not.

**Unarchive** gets `409 PROJECT_CLEANUP_PENDING` while `cleanup_pending` is true. Otherwise a task that is still open would come back to life. The UI disables the button until then and says why. Unarchive also checks the limit of 100 active projects. Cancelled tasks stay cancelled. Its agents notice it at their next poll, after at most 15 minutes, and the UI says that. An agent that polls less often for another reason notices it later.

**A completed task with `post_to_thread`:** if the archive comes between the two writes, the task stays completed with its result, and the message is left out. The server logs it.

**Where the status is read.** Every write to a task except cancel and reject by a person, and registering an agent, read the project in their transaction: one read more. Other requests, for example messages and memories, may use a copy in memory that is at most 60 seconds old. Archive is for order, not for an emergency. To stop an agent at once, revoke it.

### 9.1 Details that P4 settles

- The rules of one archive (start, continue, "is it still the same one", unarchive) are functions in `ember-domain`, used by both stores.
- A request tries each open task once. A task whose cancel fails is left out for the rest of that request, the others are cancelled, and `remaining_tasks` counts it. Only cancelled tasks count against the limit of 50.
- The tasks are taken in random order, so that tasks that always fail are not in front in every request when the 10 seconds run out.
- Firestore reads only the ids of the open tasks, with one query for each status (two equalities, no composite index). A task that cannot be read is listed and does not stop the others.
- Every transaction that leaves a task open, and the registration of an agent, reads the project document in the same transaction.
- `POST /agents` takes `project_id`. Without it the rule of section 7 for new content applies.
- In an archived project, a repeated creation of a task with the same `idempotency_key` gets `409 PROJECT_ARCHIVED`, not the stored task. The status is checked first.
- The body of the archive request is read without looking at `Content-Type`. So a request with `archive_seq` is never taken for one without it.
- Unarchive of an active project succeeds and changes nothing.
- An archived project can be renamed. The name is not content.
- A memory that a person writes without a project keeps its own project; with another one it gets `400 PROJECT_FIXED`. A new memory of an agent gets the project of that agent; another one gets `400 INVALID_INPUT`.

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
| `project_slugs/{slug}`, `project_counters/{id}` (new; the documents `hub` and `backfill`) | No access, written explicitly |
| All others | No change |

The allowlist stays in the rules as it is. Every list in the UI is for people who can see every project, so no rule reads `project_id`. A rules test checks that a person outside the list cannot read `projects`, and that nobody can write it.

### 10.3 Queries and indexes

**Version 1 needs no new index.** Firestore serves queries that only have equality conditions, or one `in`, from the automatic single-field indexes.

**A query with `project_id ==` finds only documents that have the field.** It would silently leave out old content before the backfill, and content with "No project" after P6. So version 1 uses it in one place only. All other paths read what they read today, and the server compares the project in memory with the function of section 4.1:

| Path in version 1 | How |
|---|---|
| `GET /threads`, `/tasks`, `/agents`, `/memories` for people, with and without `?project_id=` | Reads the collection as today, filters in memory |
| `GET /agent/poll`, tasks | Reads the tasks as today, filters in memory |
| `GET /agent/poll`, mentions | Existing query and index. The threads of the results are read and compared. |
| `GET /memories` for agents | Reads the memories as today. Filters by project and owner, sorts, then applies `limit`. |
| Slugs in a message | `agents` with `slug in […]`, at most 20 values. The project is compared in memory. |
| Open tasks when archiving, and the count for `remaining_tasks` | **Query**, and a count with the same conditions: `project_id ==` and `status ==`, once for each open status. Safe, because General cannot be archived, and tasks of every other project were created with the field. |
| List of projects | Reads the collection, at most 500 |

**Later**, when the collections are too large for this, queries with `project_id ==` replace the filters, for agents and for one chosen project. They need P6 and a complete backfill. "No project" then needs its own list. For the memories of an agent these are two queries (`project_id ==` with `scope ==`, and its own), which are merged and sorted **before** the limit. How `scope` is stored decides whether `scope ==` finds anything. P3 has a test in the emulator for the stored form, so that this way stays open.

The poll of the connector protocol reads `task_runs` with `poll_keys` and `claimable_at`. The index of that design does not change, because `poll_keys` only contains agents of the project.

Pages sorted by time would need `threads (project_id ASC, updated_at DESC)` and `tasks (project_id ASC, created_at DESC)`. Add them with that feature, not now. The emulator does not check composite indexes, so each new query runs once against a real database before its PR is deployed.

### 10.4 Cost

| | Extra |
|---|---|
| Poll | 0 reads for the project check (the agent record is read anyway). At most one read a minute for each project and instance for the status. Mentions: one read for each different thread that was found, normally 0. Reading all tasks is today's cost, and the connector protocol removes it. |
| Each agent write to a task, task creation, approve, registration | 1 read |
| Message with mentions | One read for each agent found by its slug, at least 1, at most 20. Without mentions 0. |
| New content without a project in the request (old tabs) | 1 read of the counter |
| Download by an agent | 0. The metadata is read already. |
| Agent message with attachments | 0. The metadata is read already. |
| Browser | One more subscription with one document for each project |

## 11. API

All paths start with `/api/v1`. Errors have the current body.

| Endpoint | Caller | Notes |
|---|---|---|
| `GET /projects?include=archived` | human | Active projects without the parameter. Each with `is_default` and, from P5b, `can_create` (section 5.7). |
| `POST /projects` | human | `{id?, name, machine_ids?}` → `201`. The client can send a UUID as `id` (section 2). The same request again gives `200` and no second project; the same id with another name, creator **or set of `machine_ids`** gives `409 CONFLICT` and changes nothing. `machine_ids` comes with E2 (section 12.2). |
| `GET /projects/{id}` | human | |
| `PATCH /projects/{id}` | human | `{name}` |
| `POST /projects/{id}/archive` | human | `{archive_seq?}`. Answers with the project, `cleanup_pending`, `archive_seq`, `cancelled_tasks` and `remaining_tasks`. Repeat it with `archive_seq` while `cleanup_pending` is true. `409 CONFLICT` if that archive is over. Section 9. |
| `POST /projects/{id}/unarchive` | human | Section 9 |

No `GET` changes data.

Changes in existing endpoints:

| Endpoint | Change | PR |
|---|---|---|
| `GET /threads`, `/tasks`, `/agents`, `/memories` | `?project_id=`. Without it, people get all active projects and `?project_id=<archived>` gives an archived one. Each entry has `project_id`. | P4 |
| `GET /threads/{id}`, `/tasks/{id}`, messages | Response has `project_id`. Works for archived projects. | P1 |
| `POST /threads`, `/agents`, `/memories` (people) | `project_id`. Missing: `default` with one active project, else `409 PROJECT_NOT_CHOSEN`. An existing memory keeps its project (section 3.3). | P4 |
| `PATCH /threads/{id}` | `project_id` gets `400 PROJECT_FIXED` | P4 |
| `POST /artifacts` (people) | Header `x-ember-project`. Missing: as above. | P4 |
| `POST /threads/{id}/messages`, `POST /tasks` | No project field. The thread decides, and the task copies it. Attachments and assignment: section 3.2. | P1 the copy, P3 the checks |
| `POST /tasks/{id}/approve`, and `decide` with an approval | `409 PROJECT_ARCHIVED` in an archived project | P4 |
| `POST /tasks/{id}/reject`, and `decide` with a rejection | No change. Allowed in an archived project, like cancel (section 9). | — |
| `POST /tasks/{id}/cancel`, `/agents/{id}/revoke` | No change | — |
| `POST /agents` | A name that gives a reserved word: `400 INVALID_INPUT` (section 6) | P3 |
| `POST /agents` | Takes `project_id`. Without it and with two active projects: `409 PROJECT_NOT_CHOSEN`. In an archived project: `409 PROJECT_ARCHIVED`. | P4 |
| `POST /agents/{id}/rotate-key` | No change. The agent keeps its project. | — |
| `/me`, `/config`, `/devices`, `POST /threads/{id}/read` | No change. Read marks also work in an archived project. | — |
| Agent endpoints | Section 4.2 | P3 |

| HTTP | Code | Meaning | PR |
|---|---|---|---|
| 400 | `INVALID_INPUT` | A reference that does not fit (section 3.2), a foreign `project_id` from an agent, or a reserved word as the slug of a new agent | P3 |
| 400 | `INVALID_INPUT` | Bad name, or an `id` that is not a UUID | P4 |
| 400 | `PROJECT_FIXED` | An attempt to change the project | P4 |
| 400 | `PROJECT_REQUIRED` | A registration without a project, or a machine that would have none | E2, E3 |
| 403 | `PROJECTS_DISABLED` | The flag is off | P4 |
| 403 | `PROJECT_NOT_ALLOWED` | The record of the agent has no project (section 4.1) | P6 |
| 403 | `PROJECT_NOT_ALLOWED` | A machine may not register agents there, or there is no such project | E3 |
| 403 | `NOT_MACHINE_OWNER` | `machine_ids` names a machine of another person (defined in agent enrollment) | E2 |
| 404 | `NOT_FOUND` | For agents: no such object, or in another project | P3 |
| 404 | `NOT_FOUND` | For people: no such project | P4 |
| 409 | `CONFLICT` | The id of a project is used with other values, or an archive is over that a request wanted to continue | P4; E2 for `machine_ids` |
| 409 | `PROJECT_NOT_CHOSEN` | A person creates something without a project, and there are two or more active ones (section 8.4) | P4 |
| 409 | `PROJECT_ARCHIVED` | Section 9 | P4; E3 for registration |
| 409 | `PROJECT_CLEANUP_PENDING` | Unarchive while tasks are still being cancelled | P4 |
| 409 | `PROJECT_IS_DEFAULT` | General cannot be archived | P4 |
| 409 | `PROJECT_LIMIT` | Section 2 | P4 |
| 409 | `AGENT_NOT_IN_PROJECT` | For people only | P3 |
| 409 | `PROJECTS_CHANGED` | The projects of a machine were changed in the meantime (section 12.2, defined in agent enrollment) | E2 |
| 409 | `PROJECT_MISMATCH` | A registered installation asks for another project (section 12.2) | E3 |
| 409 | `BACKFILL_REQUIRED` | Sections 2 and 8.3 | P4 |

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
| Project archived | The connector shows it and stops taking work. It asks again every 15 minutes. |

### 12.2 Registration

**The owner chooses, when approving a machine, in which projects it can register agents.** At least one, at most 50. Nothing is selected at first, except when there is only one project. There is no choice "all projects", because that would also include projects that are created later.

- The list `project_ids` is on the machine record. `GET /machine` returns id, name, slug and status of exactly these projects. Apart from its own state, a machine credential can read nothing else.
- `POST /machine/agents` must have `project_id`, else `400 PROJECT_REQUIRED`. For a new installation id, the server checks in the registration transaction that the project is in the list (`403 PROJECT_NOT_ALLOWED`, the same when there is no such project) and is active (`409 PROJECT_ARCHIVED`). An agent that is already registered can repeat its registration without this check. One exception: a dormant agent in an archived project gets `409 PROJECT_ARCHIVED`, as for a resume.
- **The registration is sent by the connector or the CLI with the machine credential.** The agent itself has only its key and cannot choose or change the project.
- The same installation id with another project: `409 PROJECT_MISMATCH`, with the id of the present project.
- **Only the owner of the machine can change the list, also to remove a project.** `PATCH /machines/{id}` sends the whole list and the `projects_version` that the screen was loaded with. If the list was changed in the meantime, nothing is written, and the answer is `409 PROJECTS_CHANGED` with the present list and version. It needs no renewal and no new code. Agent enrollment section 5.4 has the details. Somebody else who must stop a machine at once revokes it, which every allowlisted user can do.
- Removing a project stops only new registrations there. Agents that are already registered continue.
- `machine_ids` in `POST /projects` adds the new project to the lists in the same transaction. Every machine must belong to the caller (`403 NOT_MACHINE_OWNER`) and must not be revoked (`409 MACHINE_REVOKED`), and no list may get longer than 50 (`400 INVALID_INPUT`). Otherwise nothing is written, also no project. Each change raises `projects_version` of the machine and writes the event "machine projects changed". So a "Change projects" dialog that was open before cannot remove the new project by accident. The request itself sends no version, because it only adds. A repeat that finds the project already created changes no machine again. **The repeat must have the same set of `machine_ids`**; the order and double entries do not matter, and a missing list is an empty one. The server compares it with `created_machines` of the project, not with the present lists of the machines, which can have changed since. Another set gets `409 CONFLICT` and changes nothing. So nobody believes that a machine was added when it was not. To add one later, the person uses "Change projects" of the machine.
- A renewal shows the list and keeps it, unless the owner changes it.

### 12.3 Who can create projects

**Only people, in the web UI** (decided, section 17.1). The dialog "New project" has the list of the owner's own machines: "Machines that can register agents here". So a new workspace needs one dialog, and then the connector finds the project in `GET /machine`.

The alternative was a permission for each machine, "can create up to 10 projects", set on the approval screen and off at first. It would save this dialog. But a stolen credential could then fill the list with projects that have misleading names. It can be added later without changing data (`POST /machine/projects` and a counter on the machine record), if the owner decides so.

### 12.4 CLI

- `ember whoami` and `ember poll` show the project.
- `ember register` gets `--project <id or slug>`. The CLI looks it up in `GET /machine`. With exactly one allowed project it can be left out. With more, the CLI lists them and stops.
- The task commands have no project option. The key decides.

## 13. Delivery plan

Each PR writes its tests first, works alone and can be deployed.

| # | Scope | Depends on | Acceptance |
|---|---|---|---|
| P1 | `project_id` on threads, tasks, agents, memories and artifact metadata, with the default value for reading. Every write keeps it, and everything new is stored with it: General, or the project of the thread for tasks and for long messages, or of the agent for its uploads. Project type and name rules. | — | Old documents without the field can be read. Each kind of write keeps a `project_id` that is not `default`, also the read mark. **Each way to create something stores the field** (section 3.1). Long messages from a person, from an agent and from a completed task get the project of the thread. Names: Chinese, joined emoji, control and direction characters, 0, 64 and 65 characters. Nothing else changes. |
| P2 | Backfill command with `--check`, for Firestore and for the metadata of files. Counter document. The repository function that stores a project with its slug. | P1 | A dry run writes nothing. A run during writes of P1 loses no change. Stopping after one batch and running again completes. A second run writes nothing. A field that was removed after a complete run is found by the next one, although `backfilled_at` is set. **Files:** the content, the id and unknown fields of the metadata stay. A changed generation causes a new read and loses nothing. A file that cannot be written is reported, and then `backfilled_at` is not set unless its id was accepted. One accepted file repaired and another one broken, so the number is the same: error. **Marks:** a failed run after a complete one sets `backfill_failed_at` and leaves `backfilled_at`; the next complete run removes it. `--check` writes nothing and fails for each of its three reasons. **Counter:** two first runs at once create it once. A second run at the same moment as a change of the counter leaves the changed number. Agents with a reserved slug are counted. |
| P3 | All checks of sections 3.2, 4 and 6, for people and for agents. This includes the attachments on messages of people, mentions, the reserved words, `complete` with `post_to_thread`, and the shared input step for `project_id`. Creating a task becomes a transaction. Project in `GET /agent/me` and in the CLI. | P1, P2 | The API for projects comes only with P4. So the tests create the second project and its agents with the repository functions, and no request can do that yet. For **every** row of 4.2, with two projects and **below both `/api` and `/api/v1`**: the response for a foreign object is equal to the one for an unknown id, except for the id itself, and nothing is written. A list test fails when a new agent route has no such test. A foreign `project_id` in body, query and header gets `400` on every agent route; its own is accepted. An uploaded JSON file that contains a foreign `project_id` is stored unchanged. A person's message with an unknown attachment, or one of another project, gets `400`, and no message and no task is written. A foreign file: its content is never read. A memory limit of 5 with 5 newer foreign memories still gives 5. The stored form of `scope` is found by an equality query. 21 slugs, only `@here`, and the same slug in two projects. Each of the five reserved words: refused for a new agent, also in capitals, and an existing agent with it keeps its key and tasks and is not called by a mention. The old CLI passes its scenarios. |
| P4 | Projects API, limits with the counter, archive, `project_id` and header when people create something, filters, flag, rules, notification title | P2, P3 | Each code of section 11 that has P4. Two creations with the same name at once give two slugs. Two creations at once with 99 active projects: one succeeds. A repeat gives one project. Without a project: General with one active project, `409` with two. A memory keeps its project. **Archive:** it stops in the middle and a second call completes. More than 50 open tasks. A task that ends during the cleanup. Archive at the same moment as create, claim, checkpoint, ask for approval and approve, in both orders: no task stays open, and none is open after the unarchive. Unarchive during the cleanup gets `409`. **An old request:** A archives and finds nothing, B unarchives, a task starts, C archives; then the last transaction of A, and also a cancel of A, change nothing, and `cleanup_pending` stays until C is complete. A request with `archive_seq` for a project that is active again does not archive it. `cancelled_tasks` and `remaining_tasks` add up over three requests. Reject in an archived project cancels the task, approve gets `409`, both also through `decide`. Every agent write gets `PROJECT_ARCHIVED` on a cancelled task, with an ended lease and at the step limit. No `GET` writes. The rules test of 10.2. |
| P5a | UI: switcher, All projects, project tags, forms with a project, only agents of the project, links | P4, design | Each artboard state at 390 and 1440. Switching while a reply is on its way does not show content of the wrong project. Every create request has a project. An upload in a draft uses the project of its thread, also after switching. A memory for another project has no source thread. A last choice that is archived or gone opens All projects. |
| P5b | UI: create, rename, archive, manage | P5a | Each dialog state, keyboard and focus. The UI repeats the archive request with `archive_seq` until it is complete, and stops when there is no progress or the archive is over. "Nothing was changed" appears only when the first transaction failed; a later failure offers "Continue archiving". |
| P6 | A missing field belongs to no project | Backfill run again in production and `--check` successful (done by the operator), P5b | A thread, task, memory and file without the field: `404` for every agent, visible for people with "No project". An agent without the field: `403 PROJECT_NOT_ALLOWED` for every endpoint of 4.2 except `/agent/me`. Two missing values are not equal. An old file works for an existing agent after the backfill. Without `backfilled_at`, and with `backfill_failed_at`, the server starts, logs a warning, and an agent still gets nothing without the field. |

There is no separate PR for machines: `project_ids`, `projects_version`, `machine_ids` and `created_machines` are part of E2, and the check is part of E3. The number of PRs is 7. Running the backfill, the rules and the flag in production is the operator's part (section 8.6).

### 13.1 Common order with the other two designs

C is a PR of the connector protocol, E one of agent enrollment.

| Step | PRs | Why here |
|---|---|---|
| 1 | **P1**, **P2** | The data structure first. P3 needs P2 only for its test data. Everything later writes the field from the start. |
| 2 | **P3** | The rule exists before there are more agents, and C1 and E3 are tested against it |
| 3 | **C1** | New run records with `project_id`; no migration of them later |
| 4 | **P4** and **E1** | E1 changes agent creation; P4 is mostly new files. E1 uses the name cleaning that P1 added, and makes agent slugs unique under concurrent creation (section 6). |
| 5 | **E2**, **E3**, **E4**, **E5** on the server, and at the same time **P5a**, **P5b** in the UI | Different crates. Approving needs a list of projects from P4, not the switcher. |
| 6 | **Projects flag on**, after P5b and E1. Then the second run of the backfill and **P6** | Projects are useful without enrollment. From here on, nothing without a project can be reached by an agent. |
| 7 | **C2a** and **E6a**, then **C2**, then **C6a**, **E6b**, **E7**, **E8**, **E10** | As in agent enrollment, Plan A. E6a, C2 and C6a change the CLI or its library, so they are one after the other. |
| 8 | **Enrollment flag on**, only after P6 and the complete backfill | Agents register themselves in their project |
| 9 | **C3**, **C4**, **C5**, **E9**, **C6b**, **C7**, **C8** | Mentions and handoff, inside a project |

- **All 7 PRs of this plan and the complete backfill are conditions for turning enrollment on**, in Plan A and in Plan B. Without P6, a missing field would still mean General, and a registered agent could meet content or a record without a project. Without P5a and P5b, people could not tell the projects apart or create one for a workspace.
- The code of E1 to E8 can be merged before P6, because the enrollment flag is off. E1 needs P1, E2 needs P4, E3 needs P3 and E7 needs P5a.
- In Plan A, 21 PRs come before the enrollment flag: 7 of this plan, 4 of the connector protocol and 10 of agent enrollment. In Plan B, 25.
- The result of steps 1 to 3 is useful alone. Changes that are in production now or on their way do not wait for this plan.
- If the owner chooses Plan B of agent enrollment, C3, C4, C5 and E9 move before step 8. The rest stays.

### 13.2 Test plan

- **Domain:** names, slugs, the one comparison function, default value, archive rules.
- **Repository:** the same cases against the in-memory and the Firestore implementation in the emulator. Concurrent: archive with each transaction of section 9 that leaves a task open, and with registration; two creations at the limit.
- **API:** a table with all agent routes, both prefixes and two projects. The bodies for "foreign" and "absent" are compared. All human endpoints with and without a project.
- **Files in the migration:** an object store in the test that refuses a write with an old generation. Files with, without and with a broken metadata object. After P6, an agent gets a file that was filled in and `404` for one that was not.
- **Migration:** start with data written by the last release before P1. Run P1, backfill, P3. Check each list, an old key, an old link. Then go back to the last release, open a thread, write, and go forward again with a new backfill, with only General. The same from P6.
- **Rollback floor:** with two projects, P3 reads and writes everything and the fields stay. After an archive, P4 does, and the status and the cancel reason stay.
- **End to end:** `scripts/e2e-emulator.sh` gets a second project with an agent of its own. Neither agent sees the other's task, thread, file or memory.
- **UI:** component tests, and headless screenshots at both widths.

## 14. Changes that the connector protocol needs

For the [connector protocol](agent-connector-protocol.md), which contains these rows now. One differs: the system message about an agent of another project is for people only (its section 10).

| Section there | Change |
|---|---|
| 2, 4 | An agent has one project for its whole life. A run belongs to the project of its task. |
| 3 | `GET /agent/me` shows the project |
| 5.1 | `task_runs` gets `project_id`. `poll_keys` of an unassigned task: active agents **of the same project** that the other rules allow. |
| 6.1 | `project.status: "archived"` in the poll: stop work, poll once every 15 minutes |
| 7.1 | New codes `PROJECT_ARCHIVED` and, for people, `AGENT_NOT_IN_PROJECT`. After `PROJECT_ARCHIVED` the connector stops and does not retry. |
| 7.2 | The poll has `project`. A held task of another project is `unavailable`. |
| 7.3–7.8 | The project check comes first, in the transaction, and answers `404`. It is before the trigger list check, which answers `403`. Then the status of the project: `409 PROJECT_ARCHIVED`, before `claim_id`, lease, step limit and repeated requests are looked at. Each of these transactions reads the project, also release. |
| 7.4 | Renew in an archived project answers `409 PROJECT_ARCHIVED`, not `cancelled`. The cancelled task has `cancel_reason: "project_archived"`. |
| 7.8 | `artifact_ids` must be files of the project. A result posted to the thread: section 4.2 here. |
| 7.9 | Mentions reach only agents of the thread's project. `wake` has one new reason, `unknown_agent`, for an unknown slug **and** for a slug in another project. |
| 7.10 | Both reads are limited to the project, in addition to their rules |
| 7.11 | Assignment, retry with another agent: same project, else `409 AGENT_NOT_IN_PROJECT`. Approve and retry in an archived project: `409 PROJECT_ARCHIVED`. Reject and cancel are allowed there. |
| 9, 10 | Handoff works only inside a project. For a person, the system message says that the agent is in another project. For an agent it says only "not found". |
| 11 | No new limit. The limits count in the hub, not for each project. |
| 13 | Access to files and memories is limited to the project. Add: a project is no isolation on the machine. |
| 14 | Claim, renew, checkpoint, release, complete, fail and ask for approval: one read more each. Poll: no change. |
| 18 | PR 1 depends on P1 and P3. PR 5 uses the project check for mentions. |

## 15. Changes that agent enrollment needs

Nothing is open. [agent-enrollment.md](agent-enrollment.md) contains every change that this document needs. The two documents agree on everything in section 12, on the permissions inside a project, on the refusal of an agent without a project, and on the common order with P6 before the enrollment flag.

The numbers that both documents quote: 7 PRs here, 21 before the enrollment flag in Plan A and 25 in Plan B.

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
| An older server removes or ignores the field | Flag, the oldest version allowed, a new scan before P6, and after P6 a missing field closes access, for files too, also if the backfill failed. An agent without a project can do nothing. Enrollment is turned on only after P6. | An operator who goes below the floor |
| Another person widens the projects of a machine, or an old screen overwrites them | Only its owner can change the list, and only from its present version | Every allowlisted user can revoke the machine |
| Misleading project names | Cleaned, shown as text. Slug for equal names. Only people create projects. | Names that look alike |
| Work goes on in an archived project | Every transaction that leaves a task open reads the project. No unarchive before the cleanup is complete, and only the requests of the present archive can complete it (`archive_seq`). | Messages and memories for at most 60 seconds |
| A person's old page puts content into the wrong project | The server refuses to guess with two or more projects | |
| A person wants to hide a project from another person | Not supported. Everyone on the allowlist sees everything. | By decision |
| Two projects on one computer | Not covered by Ember | Programs of the same OS user can read each other's files. Use separate OS users or a sandbox. |

**What works before the connector protocol is done:** everything in sections 3, 4 and 6, from P3 on. It needs no run records, trigger list or enrollment. What waits for other PRs: the choice of projects for machines (E2, E3), handoff inside a project (C5), and stopping a running session after an archive (C2; before that, the agent learns it at its next write).

## 17. Decisions

### 17.1 Decided by the repository owner

All on 2026-12-20.

| Decision | Reason | Price |
|---|---|---|
| Threads, tasks, agents and shared memories belong to a project. An agent reaches only its own. People on the allowlist see every project. One Hangar workspace maps to one project by default. | The content of different projects stays apart, also for agents | No private projects |
| **All existing content and agents go to General, and nothing can be moved in version 1** (sections 3.3 and 8.1) | There is little data, and a move is the most difficult part of this design | To sort an old thread into a project, a person starts a new thread there |
| **Only people can create projects**, not an approved machine (section 12.3) | A stolen machine credential cannot fill the list with misleading names | One dialog in the web UI for each new workspace |
| **A project can only be archived, not deleted** (section 9) | A deletion would have to remove messages, files, memories and agents, and cannot be undone | Old projects stay stored. At most 500 in total. |
| **Archiving cancels the open tasks. Results that were not sent yet are not saved** (section 9) | A paused task would start much later with a context that is out of date | Running work is lost. The dialog says so before. |

### 17.2 Defaults of this design

These were approved together with the document. The owner can change each of them later.

| Topic | Default | Reason |
|---|---|---|
| Projects for one agent | Exactly one. No exception in version 1. | Follows from the decision in section 1. Section 4.4 keeps the way open. |
| Projects of a machine | Chosen by the owner when approving. Only the owner changes them later, without a renewal. | An agent must not choose |
| Files from before projects | The backfill adds General to their metadata. What cannot be changed must be accepted by id, and is for people only after P6. | A file without a project must not be open to every agent |
| Slugs of agents | Unique in the hub | Section 6 |
| Memories for the whole hub | None | Section 7 |
| Open tasks when archiving | Cancelled, with the number in the confirmation. Results that were not sent yet are lost, and the dialog says so. | A paused task would start later with an old context |
| Archive with many tasks | In batches inside the request, repeated by the UI | No work after the answer, no change by a `GET` |
| A request of a person without a project | Refused as soon as there are two active projects | A wrong project cannot be corrected, because nothing moves in version 1 |
| Poll in an archived project | Every 15 minutes | An unarchive works soon, at little cost |
| Same project name twice | Allowed, with a warning and the slug | Nothing finds a project by name |
| Project name in notifications | Only with more than one active project | No noise for a hub with one |
