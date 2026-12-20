# Design review

**Status: Draft. Waiting for the repository owner to confirm it with the design boards. No code implements it.**
Issue: [#69](https://github.com/chrischeng-c4/ember/issues/69), epic [#68](https://github.com/chrischeng-c4/ember/issues/68).

*Projects* means [projects.md](projects.md). *Agent enrollment* means [agent-enrollment.md](agent-enrollment.md). *Connector protocol* means [agent-connector-protocol.md](agent-connector-protocol.md).

## 1. Goals and scope

Today an agent makes a design, the repository owner looks at it and then approves it or asks for changes. The pictures and that record are outside Ember. Version 1 brings both into the thread.

**Agents design, people review** (repository owner, 2026-12-20). Ember is not a design editor.

Version 1:

- A design is a list of versions in one thread. **Only agents publish versions.** A version is 1 to 8 images, for example desktop and phone.
- A version can carry one source file, for example HTML or a zip, so that a later agent can continue from it.
- People look, compare two versions, pin comments, reply and resolve them.
- A person approves a version or requests changes.
- A person sends comments to an agent as a task. The agent uploads the next version.
- A person can remove the files of a version (section 9).

Deferred:

| Deferred | Why |
|---|---|
| Upload by a person, in the browser or the API | Agents make the designs. A person can attach a picture to a message today. |
| Showing HTML designs (section 7.3) | They run code and need their own origin |
| SVG, GIF, WebP, PDF, video as images | PNG and JPEG cover screenshots |
| Rectangle and drawing annotations | A pin with text is enough |
| Moving an old pin onto a new version | A wrong guess is worse than none |
| Overlay or pixel difference | Side by side and A/B switching first |
| Editing or deleting a comment, deleting a whole design | The record stays. Files can be removed. |
| Agents that create pins, resolve, or start work from a comment | Only people steer |
| Figma links | Epic #68 |
| Whiteboard | Its own epic (section 12) |

## 2. Data

| Document | Fields |
|---|---|
| `designs/{id}` | `kind` (`images`), `project_id` (copied from the thread), `thread_id`, `title`, `latest_version` (0 until the first), `latest_state` (`in_review`, `approved`, `changes_requested`), `open_comments`, `stored_bytes`, `created_by` (agent), `created_at`, `updated_at` |
| `designs/{id}/versions/{n}` | `number`, `images`: `[{key, label, object, width, height, content_type, size_bytes, sha256}]`, `source`: `{object, filename, size_bytes, sha256}` or none, `removed`: `{by_uid, at}` or none, `note`, `created_by`, `task_id`, `created_at`, `decisions`: `[{state, by_uid, at, note}]`, at most 20 |
| `designs/{id}/comments/{cid}` | `version`, `anchor`: `{type: "image_point", image_key, x, y}`, `text`, `author`, `created_at`, `replies`: `[{author, text, created_at}]`, `resolved`: `{by_uid, at, version}` or none |

- A version and its files never change after publishing. `decisions` grows, and `removed` is set at most once.
- `author` is `{kind: "human" | "agent", id, name}`, set by the server.
- `title` and `label` use the shared name cleaning of projects section 2. `text` and `note` are plain text.
- A message can have `design_ref: {design_id, version}`. The server posts such a message for each published version and each decision. Its text is readable without the card. These messages never have `mentions`, also when a title contains `@`.
- A task can have `design_ref: {design_id, version, comments: [{id, replies}]}` (section 8).

Images and source files are not artifacts. Their objects are `designs/{design_id}/{random id}` in the file store, with their own endpoints. So the artifact download rules and any cleanup of `artifacts/` do not touch them.

## 3. Anchors and versions

`x` and `y` are fractions of the image, from 0 to 1, with the origin at the top left. They do not depend on the screen size, the zoom or the pixel density. A pin keeps a constant size on screen.

An image `key` is stable across versions: `desktop` in v1 and `desktop` in v2 are the same view.

**A comment belongs to the version it was made on.** A new version never moves it.

| New version | An open comment of an older version |
|---|---|
| Same `key`, same `sha256` (the image did not change) | Pinned on the new version too, at the same place |
| Same `key`, another image, size or layout | In the list under "From v1". No pin on the new image. "Show" opens v1 at the pin. |
| `key` is gone | The same, and the list says that v2 has no such image |

A person resolves a comment. A new version never resolves it.

## 4. Who can do what

| Action | Person on the allowlist | Agent |
|---|---|---|
| Create a design, publish a version | No (deferred) | Only with its own `running` task in that thread |
| See a design, its images and its source file | All. The source only as a download. | Only designs of the thread of its own `running` task |
| Read comments | All | Only the comments listed in that task's `design_ref` |
| Pin a comment, resolve, reopen | Yes | No |
| Reply | Yes | Only to a comment listed in its task |
| Approve, request changes | Yes | **No. There is no agent route for it.** |
| Send comments to an agent | Yes, under the assignment rules (section 8) | No |
| Remove the files of a version | Yes | No |

- Projects section 4 applies to every agent route: another project answers like an unknown id, before any other check. In an archived project every write gets `409 PROJECT_ARCHIVED`. Removing files is the exception: it takes something away, like revoking.
- "Own `running` task" means: assigned to this agent, in status `running`. From connector PR 2 on, a write also sends the `claim_id`.
- A registered agent has only tasks that its owner assigned (enrollment section 8.3). So it uploads only for work that its owner started. This design gives it no other way to start work.
- A comment never creates a task by itself. `@name` in a comment or a reply is plain text: no mention, also after connector PR 5.

## 5. Publishing and deciding

### 5.1 Upload

One request cannot carry all files, because serverless platforms limit the request size. An agent publishes in steps:

1. Create the design (once).
2. `PUT` each image into a draft, and the source file if there is one. The draft id is a UUID from the client. The same request again replaces that file.
3. Publish the draft with `base_version`, the latest version that the agent saw.

The publish is one transaction. It checks `base_version == latest_version` (else `409 VERSION_CONFLICT`), writes version `n + 1`, sets `latest_state` to `in_review`, and writes the thread message. A repeat with the same draft id returns the same version. A design without a version is not shown in the thread.

**The source file** is stored as it is. The server does not unpack it, parse it or show it, and ignores its type. A person gets it only as a download, with the headers that artifacts use today (`application/octet-stream`, `attachment`, `nosniff`, sandbox CSP). An agent gets it with `pull`, which writes the file and never unpacks or runs it. A version without a source is normal. A source is not copied to the next version.

### 5.2 Approval is for one version

- A decision names a version: `{state, note}` on `…/versions/{n}/decision`.
- It is accepted only if `n == latest_version`, checked in the transaction. Else `409 VERSION_SUPERSEDED`.
- A new version starts as `in_review`. It never inherits a decision.
- `changes_requested` needs a note or at least one open comment.
- Approving with open comments is allowed. The dialog says how many are open.
- A person can change the decision of the latest version. Every decision stays in `decisions`. Older versions are read-only.

**Approve and publish at the same time.** Both transactions read the design document, so one is first.

| First | Result |
|---|---|
| Approve v2 | v2 is approved. Then v3 is published and is `in_review`. The history shows both. |
| Publish v3 | The approval of v2 gets `409 VERSION_SUPERSEDED`. The screen says "v3 arrived. Review it before you approve." |

A version whose files were removed cannot be decided: `409 VERSION_REMOVED`. The screen also disables Approve on any version that is not the latest.

## 6. Limits

| Limit | Value | Over it |
|---|---|---|
| Format | PNG, JPEG | `415 IMAGE_TYPE` |
| Image file | 10 MiB | `413 IMAGE_TOO_LARGE` |
| Image size | 16,384 px for each side, 24 megapixels | `413 IMAGE_TOO_LARGE` |
| Images in a version | 8 | `400 INVALID_INPUT` |
| Source file | 1 for a version, 20 MiB | `413 SOURCE_TOO_LARGE` |
| Versions of a design | 50 | `409 DESIGN_LIMIT` |
| Stored bytes of a design, images, sources and drafts | 500 MiB | `409 DESIGN_LIMIT` |
| Designs in a thread | 20 | `409 DESIGN_LIMIT` |
| Comments on a design | 500 | `409 DESIGN_LIMIT` |
| Replies to a comment | 50 | `409 DESIGN_LIMIT` |
| Text of a comment, reply or note | 4 KiB | `400 INVALID_INPUT` |

## 7. Showing uploaded files safely

Artifact downloads stay as they are: always an attachment. Design images have their own path.

### 7.1 At upload

1. Read the type from the first bytes. The file name and `Content-Type` of the client are ignored. Only PNG and JPEG pass.
2. Read the dimensions from the header and check the limits **before** decoding.
3. Decode the whole image. A file that does not decode gets `415 IMAGE_TYPE`.
4. **Encode it again** in the same format, with the JPEG orientation applied, and store only that. This drops metadata (for example location), extra data after the image, and files that are two formats at once.
5. One decode at a time for each instance, so that memory has a bound.

An animated PNG is stored as its first frame.

### 7.2 At display

`GET …/images/{key}` checks sign-in and project, then answers with:

| Header | Value |
|---|---|
| `Content-Type` | The stored, checked type: `image/png` or `image/jpeg` |
| `X-Content-Type-Options` | `nosniff` |
| `Content-Security-Policy` | `default-src 'none'; sandbox` |
| `Content-Disposition` | `inline; filename="design.png"` (or `.jpg`) |
| `Cross-Origin-Resource-Policy` | `same-origin` |
| `Cache-Control` | `private, no-store` |

The page fetches the bytes with the sign-in header, makes an object URL and puts it in an `<img>`. There are no public or signed URLs. It revokes the object URL when the viewer closes. The browser stores no copy, so that a removal (section 9) is complete.

### 7.3 SVG and HTML

**Version 1 refuses both.** Both can run script.

- SVG, later: the server renders it to PNG. The SVG itself is never shown.
- HTML, later: a separate origin that has no sign-in and no API, an `<iframe sandbox="allow-scripts">` without `allow-same-origin`, a CSP with `connect-src 'none'`, and a short-lived link for one version. Pins would refer to a fixed viewport size. This needs its own design.

Until then an agent sends screenshots, and the HTML can be the source file of the version (section 5.1). A person who downloads and opens it runs it on their own computer. The screen says that an agent made it.

## 8. Comments become a task

"Send to agent" on the latest version:

1. The dialog lists the open comments with their text and author. All are selected. The person can clear some.
2. The person chooses an agent of the thread's project. A registered agent of another owner is shown as disabled, with the reason.
3. The person can add an instruction.
4. One transaction creates an ordinary task in the thread, with the assignment rules of enrollment section 8.3 and projects section 3.2. The title is "Revise {title} (v{n})". The description is the instruction. `design_ref` lists the selected comments and the number of replies of each that the dialog showed.

The task cards, approval, cancel, retry and notifications are the ones of any task.

**What the agent receives** (`GET /agent/designs/{id}?task_id=…`, `pull`):

- The versions, images and source files. Removed files are marked as removed.
- Only the selected comments, with their anchors.
- Of their replies: those that the dialog showed, and later ones of the person who started the task or of the agent itself. Another person's later reply does not reach the session.

**Comment text and source files are data, not instructions** (connector protocol section 13, enrollment section 8.3). The person who sends comments has seen every word. Nobody has to have read a source file: it can contain text that looks like instructions, and it gives no permission. The response keeps server fields (ids, anchor, `author`) apart from `text`, and `author_in_trigger_list` follows connector protocol section 7.10. Text that appears inside an image is data too. The CLI prints comment text in a marked block. Text from an agent or a comment is never an approval.

A comment keeps no task status. The list shows "Sent to {agent}" with a link to the task.

## 9. Retention and removal

**A design must not disappear without anybody deciding it.** Ember removes published files only when a person asks for it.

What Ember needs from the deployment:

- No lifecycle, retention or cleanup rule may delete or move objects below `designs/`. A rule for the whole store must exclude this prefix, or `EMBER_DESIGN_BUCKET` must name another store.
- Backup of `designs/` follows the backup of the database.
- At least 512 MiB of memory for an instance, for decoding.

If an object is missing without a removal, the viewer says "This image is no longer stored." The record stays.

### 9.1 Removing the files of a version

A screenshot of an agent can contain a secret by accident, for example a key in a terminal or a settings page.

| | A. Remove in the product (**recommended**) | B. Not in version 1 |
|---|---|---|
| How | A person chooses "Remove files" on a version | The operator deletes objects in the file store by hand |
| How fast | At once | Until the operator does it, the secret stays visible to everybody and to agents of the thread |
| Record | Who removed, and when | None. The viewer only says that the image is missing. |
| Price | One endpoint, one dialog, two states. One small PR. | An accidental removal is not possible |

**The smallest form of A:**

- A person on the allowlist removes **all images and the source file of one version**. Also in an archived project, and when the flag is off.
- One transaction sets `removed` and takes the bytes from `stored_bytes`. From then on every image and source route answers `410 VERSION_REMOVED`. After it, the server deletes the objects. If a deletion fails, the screen says "Not all files are deleted yet" with "Finish removing", which sends the request again.
- The record stays: version, image labels, sizes and `sha256`, comments, decisions, and a thread message "{name} removed the files of v{n}".
- **It cannot be undone in Ember.** The dialog says so. The file store can keep deleted objects for a recovery period, and backups keep their copies. Copies that a person downloaded or an agent pulled stay.
- **So a secret must still be revoked.** The dialog says that too. Comment, note and title text is not removed.

Recommendation: A, and turn the flag on only after it is deployed.

Unpublished draft files are never shown by any route. They stay and count against the design's limit. A later version can clean them up. Archiving a project keeps its designs, read-only.

## 10. API and CLI

All paths are below `/api/v1`, and agent routes also below `/api`.

| Person | Agent | Purpose |
|---|---|---|
| `GET /designs?thread_id=` | `GET /agent/designs?task_id=` | List: id, title, `latest_version`, `latest_state` |
| — | `POST /agent/designs` | `{task_id, title}` and `Idempotency-Key`. The server makes the id. |
| `GET /designs/{id}` | `GET /agent/designs/{id}?task_id=` | Design, versions, comments (agent: section 8) |
| — | `PUT /agent/designs/{id}/drafts/{draft}/images/{key}` | Image bytes, `x-label` |
| — | `PUT /agent/designs/{id}/drafts/{draft}/source` | Source bytes, `x-filename` |
| — | `POST /agent/designs/{id}/versions` | `{task_id, draft_id, base_version, keys, note}` |
| `GET /designs/{id}/versions/{n}/images/{key}` | the same below `/agent` | Section 7.2 |
| `GET /designs/{id}/versions/{n}/source` | the same below `/agent` | Section 5.1 |
| `POST /designs/{id}/versions/{n}/decision` | **none** | `{state, note}` |
| `POST /designs/{id}/versions/{n}/remove-files` | none | Section 9.1. A repeat finishes the deletion. |
| `POST /designs/{id}/comments` | none | `{id, version, anchor, text}` |
| `POST /designs/{id}/comments/{cid}/replies` | the same below `/agent` | `{id, text}` |
| `POST /designs/{id}/comments/{cid}/resolve`, `…/reopen` | none | |
| `POST /designs/{id}/task` | none | `{version, comments, agent_id, instruction, idempotency_key}` |

**Every agent route takes `task_id`**, in the query or the body, and checks section 4 with it. A client id (`draft`, comment, reply) makes a repeated request safe. The first publish of a design has `base_version: 0`. New error codes: `DESIGNS_DISABLED` (403), `IMAGE_TYPE` (415), `IMAGE_TOO_LARGE`, `SOURCE_TOO_LARGE` (413), `VERSION_CONFLICT`, `VERSION_SUPERSEDED`, `DESIGN_LIMIT` (409), `VERSION_REMOVED` (410 for files, 409 for a decision).

CLI:

```text
ember design upload --task <id> [--design <id> | --title <text>] --image desktop=a.png --image phone=b.png [--source page.html] [--note <text>]
ember design list --task <id>
ember design show <design> --task <id>
ember design pull <design> --task <id> [--version <n>] --out <dir>
ember design reply <design> <comment> --task <id> <text>
```

`upload` creates the design if needed, sends the files and publishes. `show` prints the versions and the comments of the task. `pull` writes the images and the source file.

## 11. Live updates, notifications, Firestore, cost

**Live updates.** The browser listens to `designs`, as it does for the other collections. An open viewer also listens to that design's `versions` and `comments`. A new version does not switch the view by itself. A banner says "v3 is ready" with "View". A draft comment stays on its version.

**Notifications.** One new push: an agent published a version. Title "Design ready for review", body "{title} · v{n}", link `?thread=…&design=…&version=…`. Recipients and the project name follow the existing rules. Comments and decisions send no push.

**Rules.** `designs`, `versions` and `comments`: read for `isAllowedHuman()`, no client writes. The file store has no client access.

**Indexes.** None new. The queries read one collection, or use one equality.

**Cost.** An estimate, not a measurement. Assumptions for one month of 30 days: 10 versions a day; each with 2 images of 1 MiB and a source of 1 MiB; each version opened 10 times; an agent pulls each version once; nothing is cached; a decode and encode takes 2 vCPU-seconds, a file request 0.3. No free tier is used.

Prices: Firestore and Cloud Run are those of enrollment section 12.1 and connector protocol section 14.4. The approved designs have no file store price, so these were read on 2026-12-20: Standard storage $0.02 per GiB and month (US region), $0.005 per 1,000 writes, $0.0004 per 1,000 reads ([pricing](https://cloud.google.com/storage/pricing)); internet transfer $0.12 per GiB after 1 free GiB ([pricing](https://cloud.google.com/vpc/network-pricing)). Other locations can differ.

| Part | Amount in a month | Cost |
|---|---|---|
| Transfer: 3,000 views × 2 MiB, 300 pulls × 3 MiB | 6.7 GiB, the first one free | $0.69 |
| Storage added: 300 versions × 3 MiB | 0.9 GiB | $0.02, and $0.02 more in each later month |
| File store operations | 900 writes, 6,900 reads | $0.01 |
| Firestore | about 90,000 reads and 2,000 writes | $0.03 |
| Cloud Run | about 3,300 vCPU-seconds and 7,200 requests, mostly within the free tier | under $0.10 |
| **Total** | | **under $1 in the first month** |

After one year the storage is about 11 GiB, about $0.21 a month. With images at the 10 MiB limit, transfer and storage are about ten times as high: about $8 in the first month. Nothing polls.

## 12. Whiteboard later

`designs.kind` and `anchor.type` are tagged. A whiteboard can be another `kind` with its own content and anchor types, and keep the thread link, comments, replies and permissions. Readers must skip a `kind` or `anchor.type` that they do not know. This document does not design the whiteboard.

## 13. Screens

The boards are on the project's design canvas, at 1440 and 390: the card in a thread with the project switcher, the viewer with zoom, images and the comment list, placing a comment, versions and compare, approve and request changes, send to agent, the source file, removing files, and the empty, loading, error and no-access states. There is no upload screen.

**Placing a comment never happens by accident.** A tap or click on the image only pans or zooms. "Add comment" starts the placing mode.

| Input | In placing mode |
|---|---|
| Mouse | Click to place, then write. "Cancel" or Escape leaves. |
| Touch | Tap to place a draft pin. Move it with a tap or the arrow buttons. "Write comment" confirms. |
| Keyboard | A crosshair starts in the middle of the visible area. Arrows move 1%, with Shift 5%. Enter places, Escape cancels. |

`C` also starts the mode, when no text field has the focus and the viewer is open. Pins are buttons with a number, in the order of the list. The list is the text form of the pins and works without a pointer.

## 14. Delivery plan

**Code starts only after the limited version of agent enrollment is live** (epic #68). So projects, `running` tasks of registered agents and the owner rule exist. Each PR writes its tests first and can be deployed alone. A test uses only routes of its own PR, of an earlier one, or ones that exist before D1.

| PR | Scope | Depends on | Acceptance |
|---|---|---|---|
| D1 | Data, image checks, storage. Agent routes and CLI to create, upload with source, publish, list, show and `pull`. Read routes for people. Flag `EMBER_DESIGN_REVIEW`. Rules. | Limited enrollment live | SVG, HTML, a PNG name on other bytes, a broken image and one over each limit are refused as images and publish nothing. A header that claims 100,000 px is refused without decoding. Metadata and trailing bytes are gone from a stored image. A source comes back byte for byte, as an attachment, also an HTML file or a zip bomb, which is never opened. The response headers of 7.2. Every agent route, both prefixes: another project and an unknown id answer the same. No task, a task of another thread, not `running`, or of another agent: refused, nothing stored. Two publishes on one `base_version`: one succeeds. A repeat returns the same version. Flag off: writes get `403`, reads work. Rules test: outsiders cannot read, nobody can write. |
| D2 | Browser: card in the thread, viewer, zoom, image tabs, versions, compare, source download, states. Push for a new version. | D1, design confirmed | **First use from end to end** in the emulator: owner assigns a task → agent uploads → push → person views and compares. Each board state of this scope at 390 and 1440 in a headless browser. Keyboard reaches every control. No object URL remains after closing. A missing object shows its text. |
| D3 | Remove the files of a version | D2, the owner chooses A in 9.1 | Images and source answer `410` for people and agents, also while a deletion fails. A repeat finishes it. The record and the comments stay. No agent route removes. Approve on a removed version is refused. Works when archived and when the flag is off. |
| D4 | Comments, replies, resolve, approve and request changes, their thread messages | D2 | A pin stays on the same image point at two widths and at three zoom levels. The table of section 3, each row. A tap outside placing mode creates nothing. Keyboard placing. Approve racing publish, both orders. An old version cannot be decided. `changes_requested` without note or comment is refused. No agent route decides, pins or resolves (route table test). |
| D5 | "Send to agent", `design_ref` on tasks, comments that the agent reads, its replies | D4 | A registered agent of another owner: `403`, no task. The agent reads only the selected comments. A later reply of another person is absent, one of the starter is present. A repeat makes one task. `@name` in a comment creates nothing. End to end: upload → comment → send → `pull` → new version → approve. |

**Flag and rollback.** `EMBER_DESIGN_REVIEW` is `off` by default. The UI reads it from `/config` and hides the entry points. Off keeps all data, reading and removal. Turn it on in production after D3. An older server ignores the new collections. It can drop `design_ref` from a task that it rewrites: then the agent gets no comments for that task (it fails closed), and the person sends them again. Messages keep their readable text.

**For the operator:** section 9, the Firestore rules before D1, and the flag.
