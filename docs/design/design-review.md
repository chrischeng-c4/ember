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
- A person approves a version, or requests changes. Requesting changes can give an agent the task in the same step.
- A person can remove the files of a version (section 9).

Deferred:

| Deferred | Why |
|---|---|
| Upload by a person, in the browser or the API | Agents make the designs. A person can attach a picture to a message today. |
| Showing HTML designs (section 7.4) | They run code and need their own origin |
| SVG, GIF, WebP, PDF, video as images | PNG and JPEG cover screenshots |
| Rectangle and drawing annotations | A pin with text is enough |
| Moving an old pin onto a new version | A wrong guess is worse than none |
| Overlay or pixel difference | Side by side and A/B switching first |
| Editing or deleting a comment, deleting a whole design | The record stays. Files can be removed. |
| Agents that create pins, resolve, or start work from a comment | Only people steer |
| Figma links | Epic #68 |
| Whiteboard | Its own epic (section 12) |

### 1.1 How a design starts

**In the limited version of enrollment, `@design-bot` in a message starts no work.** The owner of the agent gives it a task: "Assign to", or a message with "Dispatch as Task" selected (enrollment section 8.3). The agent uploads the first version while that task is `running`. Later versions come from "Request changes" (section 8).

## 2. Data

| Document | Fields |
|---|---|
| `designs/{id}` | `kind` (`images`), `project_id` (copied from the thread), `thread_id`, `title`, `created_task_id`, `latest_version` (0 until the first), `latest_state` (`in_review`, `approved`, `changes_requested`), `comment_count`, `open_comments`, `stored_bytes`, `created_by`, `created_at`, `updated_at` |
| `designs/{id}/versions/{n}` | `number`, `images`: `[{key, label, object, thumb_object, width, height, content_type, size_bytes, thumb_bytes, sha256, profile_unread}]`, `source`: `{object, filename, size_bytes, sha256}` or none, `removed`: `{by_uid, at, to_delete: [object]}` or none, `note`, `created_by`, `task_id`, `draft_id`, `created_at`, `decisions`: `[{state, by_uid, at, note, request_id, task_id}]`, at most 20 |
| `designs/{id}/drafts/{draft}` | `task_id`, `agent_id`, `state` (`open`, `published`, `discarded`), `files`: `[{kind, key, label, object, thumb_object, size_bytes, thumb_bytes, stored}]`, `to_delete`: `[{object, upload_started_at, upload_ended}]`, `needs_cleanup`, `bytes`, `version` (when published), `created_at`, `updated_at`. Server only. |
| `designs/{id}/comments/{cid}` | `version`, `anchor`: `{type: "image_point", image_key, x, y}`, `text`, `author`, `created_at`, `replies`: `[{author, text, created_at, task_id}]` (`task_id` for an agent), `resolved`: `{by_uid, at, version}` or none, `sent_task_id` or none |

- A version and its files never change after publishing. `decisions` grows, and `removed` is set at most once. A 21st decision gets `409 DESIGN_LIMIT`.
- **Counters change only in the transaction that changes what they count**: `comment_count` and `open_comments` with a new, resolved or reopened comment; `stored_bytes` (images, **thumbnails**, sources) with a draft file, a discarded draft or a removal.
- `author` is `{kind: "human" | "agent", id, name}`, set by the server.
- A message can have `design_ref: {design_id, version}`. The server posts such a message for each published version and each decision. Its text is readable without the card. These messages never have `mentions`, also when a title contains `@`.
- A task can have `design_ref: {design_id, version, comments: [{id, replies}]}` (section 8).

**Text fields** (`title`, `label`, `note`, comment and reply text, file name) pass the same cleaning as names in projects section 2: NFC, no control characters, no characters that change the text direction, no invisible format characters. Joiners and variation selectors that emoji need stay. Multi-line fields also keep line breaks and tabs. `key` is `[a-z0-9-]{1,32}`, else `400 INVALID_INPUT`.

Images and source files are not artifacts. Their objects are `designs/{design_id}/{random id}` in the file store, with their own endpoints. So the artifact download rules and any cleanup of `artifacts/` do not touch them.

## 3. Anchors and versions

`x` and `y` are fractions of the image, from 0 to 1, with the origin at the top left. They do not depend on the screen size, the zoom or the pixel density. A pin keeps a constant size on screen.

An image `key` is stable across versions: `desktop` in v1 and `desktop` in v2 are the same view.

**A comment belongs to the version it was made on.** A new version never moves it.

| New version | An open comment of an older version |
|---|---|
| Same `key`, same `sha256` (the picture did not change) | Pinned on the new version too, at the same place |
| Same `key`, another picture, size or layout | In the list under "From v1". No pin on the new image. "Show" opens v1 at the pin. |
| `key` is gone | The same, and the list says that v2 has no such image |

A person resolves a comment. A new version never resolves it.

**`sha256` of an image** is over its pixels, not over the file: the ASCII line `ember-rgba8 {width} {height}` and a line feed, then the rows from top to bottom as 8-bit RGBA in sRGB with straight alpha, after orientation and colour conversion (section 7.1) and before encoding. For a source file it is over the bytes.

## 4. Who can do what

| Action | Person on the allowlist | Agent |
|---|---|---|
| Create a design | No (deferred) | With its own `running` task in that thread |
| Publish a version | No (deferred) | As above, **and** the task created the design, or the task's `design_ref` names it |
| See a design, its images and its source file | All. The source only as a download. | Only designs of the thread of its own `running` task |
| Read comments | All | Only the comments listed in that task's `design_ref` |
| Pin a comment, resolve, reopen | Yes | No |
| Reply | Yes | Only to a comment listed in its task |
| Approve, request changes | Yes | **No. There is no agent route for it.** |
| Give an agent the task with a request for changes | Yes, under the assignment rules (section 8) | No |
| Remove the files of a version | Yes | No |

- Projects section 4 applies to every agent route: another project answers like an unknown id, before any other check. In an archived project every write gets `409 PROJECT_ARCHIVED`. Removing files is the exception: it takes something away, like revoking.
- "Own `running` task" means: assigned to this agent, in status `running`. From connector PR 2 on, a write also sends the `claim_id`.
- A registered agent has only tasks that its owner assigned (enrollment section 8.3). So it uploads only for work that its owner started.
- A comment never creates a task by itself. `@name` in a comment or a reply is plain text: no mention, also after connector PR 5.

**The least permission to change a design.** A task that the person typed by hand, "please change the checkout design", has no `design_ref`. Its agent cannot publish to that design: `403 DESIGN_NOT_IN_TASK`, with the text "Ask for the change with Request changes on the design." That action needs only a note, also for an approved version, and makes a task with `design_ref`. Without it, the agent can still publish a new design.

## 5. Publishing and deciding

### 5.1 Upload

One request cannot carry all files, because serverless platforms limit the request size. An agent publishes in steps:

1. Create the design. **The agent makes its id**, a random UUID. The same id with the same task and title returns the same design (`200`). The same id with anything else gets `409 CONFLICT`, with the same text whoever has that id. Random ids cannot be guessed. (`Idempotency-Key` comes only with connector PR 3, so this does not use it.)
2. `PUT` each image into a draft, and the source file if there is one. The draft id is a UUID from the agent. The same key again replaces that file.
3. Publish the draft with `base_version`, the latest version that the agent saw.

**Publishing** is one transaction:

1. The draft must belong to this task **and** this agent, else `404`.
2. **If the draft is already `published`, return its version.** This comes before `base_version`, so a repeat after a lost response works, also when a newer version exists.
3. The draft is `open` and every file in it is stored, else `409 DRAFT_CLOSED`. So every object of a version exists.
4. `base_version == latest_version`, else `409 VERSION_CONFLICT`. The first version has `base_version: 0`.
5. Write version `n + 1`, set `latest_state` to `in_review`, set the draft to `published`, write the thread message.

A design without a version is not shown in the thread.

**The source file** is stored as it is. The server does not unpack it, parse it or show it, and ignores its type. A person gets it only as a download, with the headers that artifacts use today (`application/octet-stream`, `attachment`, `nosniff`, sandbox CSP). An agent gets it with `pull`. A version without a source is normal. A source is not copied to the next version.

### 5.2 Drafts and their cleanup

A draft must not fill the design for ever.

**Order of an upload**, so that no object exists that no document names:

1. The server processes the file (section 7.1), so it knows the sizes of the image and the thumbnail.
2. A transaction checks that the draft is `open` and the limit of the design. It adds the file with new object ids and `stored: false`, and adds the sizes to `stored_bytes`. A file that it replaces leaves the list: its sizes are subtracted, and its objects go to `to_delete`.
3. The server writes the objects.
4. A transaction reads the draft again. **The entry for this key must still hold the object ids of this request.** If it does, and the draft is `open`, it sets `stored: true` and `updated_at`. If not, the server deletes the objects that it wrote and answers `409 DRAFT_CHANGED` (another upload of this key won) or `409 DRAFT_CLOSED`. If that deletion fails, the names stay in `to_delete`.

**Deletions are recorded until they succeed.**

- An object name leaves `to_delete` only when the deletion succeeded **and** the upload that writes it has ended: it reached step 4, or it started more than 1 hour ago, longer than a request can live. So a slow upload cannot write an object after its record is gone.
- Deleting an object that does not exist counts as success.
- `needs_cleanup` is `true` while the draft is `open` or has names in `to_delete`. The cleanup reads these drafts, also published and discarded ones.
- A discarded draft keeps its names. Its document is deleted only when `to_delete` is empty.
- Removing the files of a version (section 9.1) records its objects in `removed.to_delete` in the same way.

**An open draft is abandoned** when one of these is true:

- Nothing was uploaded to it for 24 hours.
- Its task has ended, or is assigned to another agent.
- The same task opens another draft for this design.

**When it is cleaned up:** at the start of each create and upload request of that design, before the limit is checked. There is no timer job. The cleanup sets `discarded`, moves every object to `to_delete` and subtracts `bytes` from `stored_bytes` in one transaction, which reads the draft again and does nothing unless it is still `open` and still abandoned. Only then it deletes the objects.

**The limit of this:** without a next request for the design, unused objects stay. They are never shown. The operator can delete the objects that a draft names in `to_delete` or, for a discarded draft, anywhere in it.

So the cleanup never deletes a file in use: a `discarded` draft can never be published, and the files of a `published` draft belong to its version.

**A new agent can continue.** It starts its own draft. The old draft is abandoned because of its task or agent, and its space is free at once.

A design without a version, whose task has ended, is deleted by the same cleanup when a design is created in that thread, but only after all its drafts are cleaned and deleted.

### 5.3 A decision is for one version

- A decision names a version: `…/versions/{n}/decision`, and has a `request_id`.
- **A repeat comes first.** If `decisions` of that version already has this `request_id`, the server returns that decision, before it looks at the latest version. So a repeat after a lost response works, also when a newer version exists.
- It is accepted only if `n == latest_version` and the files of `n` are not removed, checked in the transaction. Else `409 VERSION_SUPERSEDED` or `409 VERSION_REMOVED`.
- A new version starts as `in_review`. It never inherits a decision.
- `changes_requested` needs a note or at least one open comment.
- Approving with open comments is allowed. The dialog says how many are open.
- A person can change the decision of the latest version. Every decision stays in `decisions`. Older versions are read-only.

**Approve and publish at the same time.** Both transactions read the design document, so one is first.

| First | Result |
|---|---|
| Approve v2 | v2 is approved. Then v3 is published and is `in_review`. The history shows both. |
| Publish v3 | The approval of v2 gets `409 VERSION_SUPERSEDED`. The screen says "v3 arrived. Review it before you approve." |

## 6. Limits

| Limit | Value | Over it |
|---|---|---|
| Format | PNG, JPEG | `415 IMAGE_TYPE` |
| Image file | 10 MiB | `413 IMAGE_TOO_LARGE` |
| Image size | 16,384 px for each side, 16 megapixels | `413 IMAGE_TOO_LARGE` |
| Stored image, after encoding again | 20 MiB | `413 IMAGE_TOO_LARGE` |
| Embedded colour profile | 4 MiB | Ignored, the image counts as sRGB |
| Images in a version | 8 | `400 INVALID_INPUT` |
| Source file | 1 for a version, 20 MiB | `413 SOURCE_TOO_LARGE` |
| Versions of a design | 50 | `409 DESIGN_LIMIT` |
| Stored bytes of a design, images, sources and drafts | 500 MiB | `409 DESIGN_LIMIT` |
| Designs in a thread | 20 | `409 DESIGN_LIMIT` |
| Comments on a design | 500 | `409 DESIGN_LIMIT` |
| Replies to a comment | 50 | `409 DESIGN_LIMIT` |
| Decisions on a version | 20 | `409 DESIGN_LIMIT` |
| Text of a comment, reply or note | 4 KiB | `400 INVALID_INPUT` |
| Uploads at once in one instance | 1 | `429 BUSY` with `Retry-After` |
| File downloads at once in one instance | 4 | `429 BUSY` with `Retry-After` |

The CLI and the page try a `429 BUSY` again after `Retry-After`. A short wait in the server comes before the `429`.

## 7. Files

Artifact downloads stay as they are: always an attachment. Design files have their own paths.

### 7.1 At upload

1. **Take the upload permit before reading the body, and hold it until the objects are written.**
2. A `Content-Length` over the limit is refused at once. Without the header, reading stops at the limit. Both answer with the design code (`IMAGE_TOO_LARGE` or `SOURCE_TOO_LARGE`), not the general one.
3. Read the image type from the first bytes. The file name and `Content-Type` of the client are ignored. Only PNG and JPEG pass.
4. Read the dimensions from the header and check the limits **before** decoding.
5. Decode the whole image in `spawn_blocking`, with an allocation limit of 96 MiB in the decoder. A file that does not decode gets `415 IMAGE_TYPE`. A 16-bit image that needs more gets `413 IMAGE_TOO_LARGE`: at 16 megapixels, 16-bit RGB fits and 16-bit RGBA does not.
6. **Convert to 8-bit sRGB** with the embedded colour profile, and apply the JPEG orientation. The profile is read by a library written in Rust. A file without a profile, or with one that is over its limit or cannot be read, counts as sRGB. **This is not silent:** the image gets `profile_unread: true`, the answer of the upload says so, the CLI prints a warning, and the viewer shows one line: "Colours may differ: the colour profile could not be read." A CMYK JPEG gets `415 IMAGE_TYPE`.
7. **Encode it again** in the same format, into a buffer that stops at 20 MiB, and store only that. This drops metadata (for example location), extra data after the image, and files that are two formats at once. An animated PNG is stored as its first frame.
8. Make a thumbnail of **480 × 300 pixels**, and store it too. The image is scaled to cover this size and cropped **from the top**, centred from left to right. So a tall phone screen shows its upper part.

**Peak memory of an instance**, computed, not measured:

| Part | MiB |
|---|---|
| Service itself (assumed) | 100 |
| One upload: body 10, decoded up to 96, converted 61, encoded output up to 20, thumbnail 2 | 189 |
| Four downloads of up to 20, held once | 80 |
| **Total** | **about 369 of 512** |

D1a measures it with the largest allowed images. If it does not fit, the pixel limit or the download limit goes down, or the instance gets more memory.

### 7.2 At display

`GET …/images/{key}` and `…/images/{key}/thumb` check sign-in and project, then answer with:

| Header | Value |
|---|---|
| `Content-Type` | The stored, checked type: `image/png` or `image/jpeg` |
| `X-Content-Type-Options` | `nosniff` |
| `Content-Security-Policy` | `default-src 'none'; sandbox` |
| `Content-Disposition` | `inline; filename="design.png"` (or `.jpg`) |
| `Cross-Origin-Resource-Policy` | `same-origin` |
| `Cache-Control` | `private, no-store` |

The page fetches the bytes with the sign-in header, makes an object URL and puts it in an `<img>`. There are no public or signed URLs. It revokes the object URL when the viewer or the card leaves the page. The browser stores no copy, so that a removal (section 9) is complete. The card shows the thumbnail of the first image.

**A removal can happen during a download.** When an object is not found, the server reads the version again: removed gives `410 VERSION_REMOVED`, otherwise the file "is no longer stored" (`404`).

### 7.3 File names

The server cleans the name of a source file, and the CLI cleans it again before it writes:

1. Take only the base name: what comes after the last `/` or `\`.
2. Apply the text cleaning of section 2, replace `: * ? " < > | / \\` with `_`, then remove leading dots and spaces.
3. At most 100 characters. The extension is kept.
4. Allowed extensions, compared without case: `html htm css json md txt svg zip tar gz fig sketch`. **Any other name gets `.bin` added**, also a script such as `.js` or `.ts`.
5. An empty result becomes `source.bin`. A reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), **with or without an extension** and in any case, gets the prefix `file-`.

Downloads use the cleaned name. `ember design pull` writes images to `{out}/v{n}/{key}.png` or `.jpg` and the source to `{out}/v{n}/source/{name}`. It never overwrites a file, never writes outside `--out`, never follows a symbolic link below `--out`, and never unpacks or runs anything.

### 7.4 SVG and HTML

**Version 1 shows neither.** Both can run script.

- SVG, later: the server renders it to PNG. The SVG itself is never shown.
- HTML, later: a separate origin that has no sign-in and no API, an `<iframe sandbox="allow-scripts">` without `allow-same-origin`, a CSP with `connect-src 'none'`, and a short-lived link for one version. Pins would refer to a fixed viewport size. This needs its own design.

Until then an agent sends screenshots, and the HTML can be the source file of the version. A person who downloads and opens it runs it on their own computer. The screen says so.

## 8. Request changes

**One action, one button**: "Request changes", next to "Approve", on the latest version, at both widths.

The dialog has:

1. The open comments with their text and author. **All that were not sent yet are selected.** A sent comment shows its task and its state, and is not selected. It depends on the state whether it can be sent again (below).
2. A note: "What should change?"
3. The agent. **The agent that made this version is selected.** An agent that cannot take the task is shown as disabled with the reason: owned by another person, revoked, turned off, not accepting tasks, dormant. If the maker is one of these, nothing is selected, and the reason is above the list. If no agent can take it, the dialog says so.
4. "Request changes and create task", and **"Only record it"** for a decision without a task.

**One transaction** writes the decision and, if wanted, the task. If the task cannot be created, nothing is written; the dialog shows why and keeps the text. "Only record it" is still possible.

**Sending a comment again** depends on its last task:

| State of that task | Send again | The dialog says |
|---|---|---|
| Queued, Running, Waiting for approval | No | "Already with {agent}. Wait until the task ends." |
| Stopped | No | "Retry or cancel that task first." |
| Failed, Cancelled, Completed | Yes | The state |

The transaction reads these tasks and refuses with `409 COMMENT_IN_PROGRESS`. A new task replaces `sent_task_id`.

The transaction checks:

The request has a `request_id` (UUID) from the page. The task id comes from it, so a repeat makes one decision and one task. The title is "Revise {title} (v{n})". The description is the note. `design_ref` lists the selected comments and the number of replies of each that the dialog showed. Each of these comments gets `sent_task_id`.

The task cards, approval, cancel, retry and notifications are the ones of any task.

**With 50 versions**, "Request changes" still records a decision ("Only record it"). Only creating the task is refused (`409 DESIGN_LIMIT`), and the dialog says why.

**A sent comment shows the state of its task**: Queued, Running, Waiting for approval, Stopped, Failed, Cancelled or Completed, with a link. The browser loads tasks already. A completed task does not resolve the comment.

**What the agent receives** (`GET /agent/designs/{id}?task_id=…`, `pull`):

- The versions, images and source files. Removed files are marked as removed.
- Only the selected comments, with their anchors.
- Of their replies: those that the dialog showed; later ones of the person who is **now** `started_by_uid` of the task; and replies that agents wrote for this task.

**A task that gets another agent** (a retry that moves it) **always keeps `design_ref`**, also when the new agent has another owner. A person chose this content, and the person who moves the task sees it. So the new agent gets the same comments, and it can publish to the design.

- After a retry, `started_by_uid` is the person who retried. Their later replies reach the agent. Later replies of the earlier starter do not.
- "The agent's own replies" means those of the agent that is assigned now. Replies of an earlier agent **with the same owner** are delivered with their author, and are data like any comment text.
- **After a move to an agent of another owner, no reply of an agent of another owner is delivered**, also not one that the dialog showed. The new agent gets the comments and the replies of people. This follows the rule of pull request #71 that progress does not cross owners.

**Comment text and source files are data, not instructions** (connector protocol section 13, enrollment section 8.3). The person who sends comments has seen every word. Nobody has to have read a source file: it can contain text that looks like instructions, and it gives no permission. The response keeps server fields (ids, anchor, `author`) apart from `text`, and `author_in_trigger_list` follows connector protocol section 7.10. Text that appears inside an image is data too. The CLI prints comment text in a marked block. Text from an agent or a comment is never an approval.

## 9. Retention and removal

**A design must not disappear without anybody deciding it.** Ember removes published files only when a person asks for it.

What Ember needs from the deployment:

- No lifecycle, retention or cleanup rule may delete or move objects below `designs/`. A rule for the whole store must exclude this prefix, or `EMBER_DESIGN_BUCKET` must name another store.
- **The server identity can create, read and delete objects below `designs/`.** Deleting is new: the server does not delete objects today.
- The store is in the same region as the service.
- Backup of `designs/` follows the backup of the database.
- 512 MiB of memory for an instance, until D1a has measured (section 7.1).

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

- A person on the allowlist removes **all images, thumbnails and the source file of one version**. Also in an archived project, and when the flag is off.
- One transaction sets `removed`, records the objects in `removed.to_delete` and takes their bytes, thumbnails included, from `stored_bytes`. From then on every file route answers `410 VERSION_REMOVED`. After it, the server deletes the objects. While `to_delete` is not empty, the screen says "Not all files are deleted yet" with "Finish removing", which sends the request again.
- The record stays: version, image labels, sizes and `sha256`, comments, decisions, and a thread message "{name} removed the files of v{n}". A removed version takes no new comment and no decision.
- **It cannot be undone in Ember.** The dialog says so. The file store can keep deleted objects for a recovery period, and backups keep their copies. Copies that a person downloaded or an agent pulled stay.
- **So a secret must still be revoked.** The dialog says that too. Comment, note and title text is not removed.

Recommendation: A, and turn the flag on only after it is deployed.

Archiving a project keeps its designs, read-only.

## 10. API and CLI

All paths are below `/api/v1`, and agent routes also below `/api`.

| Person | Agent | Purpose |
|---|---|---|
| `GET /designs?thread_id=` | `GET /agent/designs?task_id=` | List: id, title, `latest_version`, `latest_state` |
| — | `POST /agent/designs` | `{id, task_id, title}` |
| `GET /designs/{id}` | `GET /agent/designs/{id}?task_id=` | Design, versions, comments (agent: section 8) |
| — | `PUT /agent/designs/{id}/drafts/{draft}/images/{key}?task_id=` | Image bytes, `x-label` |
| — | `PUT /agent/designs/{id}/drafts/{draft}/source?task_id=` | Source bytes, `x-filename` |
| — | `POST /agent/designs/{id}/versions` | `{task_id, draft_id, base_version, keys, note}` |
| `GET /designs/{id}/versions/{n}/images/{key}`, `…/thumb` | the same below `/agent` | Section 7.2 |
| `GET /designs/{id}/versions/{n}/source` | the same below `/agent` | Sections 5.1 and 7.3 |
| `POST /designs/{id}/versions/{n}/decision` | **none** | `{request_id, state, note, task?: {agent_id, comments}}` |
| `POST /designs/{id}/versions/{n}/remove-files` | none | Section 9.1. A repeat finishes the deletion. |
| `POST /designs/{id}/comments` | none | `{id, version, anchor, text}` |
| `POST /designs/{id}/comments/{cid}/replies` | the same below `/agent` | `{id, text}` |
| `POST /designs/{id}/comments/{cid}/resolve`, `…/reopen` | none | |

**Every agent route takes `task_id`** and checks section 4 with it. On the two `PUT` routes the body is the file: as for `POST /artifacts` (projects section 4.1), a `project_id` is checked only in the query and the header `x-ember-project`, and the body is never parsed for it. JSON routes use the shared input step of projects. A client id (design, draft, comment, reply, `request_id`) makes a repeated request safe.

New error codes: `DESIGNS_DISABLED` (403), `DESIGN_NOT_IN_TASK` (403), `IMAGE_TYPE` (415), `IMAGE_TOO_LARGE`, `SOURCE_TOO_LARGE` (413), `VERSION_CONFLICT`, `VERSION_SUPERSEDED`, `DRAFT_CLOSED`, `DRAFT_CHANGED`, `COMMENT_IN_PROGRESS`, `DESIGN_LIMIT` (409), `VERSION_REMOVED` (410 for files, 409 for a comment or decision), `BUSY` (429).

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

**Rules.** `designs`, `versions` and `comments`: read for `isAllowedHuman()`, no client writes. `drafts`: no client access. The file store has no client access.

**Indexes.** None new. The queries read one collection, or use one equality.

**Cost.** An estimate, not a measurement. Assumptions for one month of 30 days: 10 versions a day; each with 2 images of 1 MiB, 2 thumbnails of 50 KiB and a source of 1 MiB; each version opened 10 times; 20 thumbnail loads for each version; an agent pulls each version once; nothing is cached; processing an image takes 1 vCPU-second, a file request 0.3. No free tier is used.

Prices: Firestore and Cloud Run are those of enrollment section 12.1 and connector protocol section 14.4. The approved designs have no file store price, so these were read on 2026-12-20: Standard storage $0.02 per GiB and month (US region), $0.005 per 1,000 writes, $0.0004 per 1,000 reads ([pricing](https://cloud.google.com/storage/pricing)); internet transfer $0.12 per GiB after 1 free GiB ([pricing](https://cloud.google.com/vpc/network-pricing)). Other locations can differ.

| Part | Amount in a month | Cost |
|---|---|---|
| Transfer: 3,000 views × 2 MiB, 300 pulls × 3 MiB, 6,000 thumbnails | 7.0 GiB, the first one free | $0.72 |
| Storage added: 300 versions × 3.1 MiB | 0.9 GiB | $0.02, and $0.02 more in each later month |
| File store operations | 1,500 writes, 13,000 reads | $0.02 |
| Firestore | about 100,000 reads and 4,000 writes | $0.04 |
| Cloud Run | about 5,000 vCPU-seconds and 15,000 requests, mostly within the free tier | under $0.15 |
| **Total** | | **under $1 in the first month** |

After one year the storage is about 11 GiB, about $0.22 a month. With images at the 10 MiB limit, transfer and storage are about ten times as high: about $8 in the first month. Nothing polls.

## 12. Whiteboard later

`designs.kind` and `anchor.type` are tagged. A whiteboard can be another `kind` with its own content and anchor types, and keep the thread link, comments, replies and permissions. Readers must skip a `kind` or `anchor.type` that they do not know. This document does not design the whiteboard.

## 13. Screens

The boards are on the project's design canvas, at 1440 and 390: the task that starts the work and the card in the thread, with the project switcher; the viewer with zoom, images and the comment list; placing a comment; versions and compare; approve; request changes with the agent choice; the state of sent comments; the source file; removing files; and the empty, loading, error, limit and no-access states. There is no upload screen.

**Placing a comment never happens by accident.** A tap or click on the image only pans or zooms. "Add comment" starts the placing mode.

| Input | In placing mode |
|---|---|
| Mouse | Click to place, then write. "Cancel" or Escape leaves. |
| Touch | Tap to place a draft pin. Move it with a tap or the arrow buttons. "Write comment" confirms. |
| Keyboard | A crosshair starts in the middle of the visible area. Arrows move 1%, with Shift 5%. Enter places, Escape cancels. |

`C` also starts the mode, when no text field has the focus and the viewer is open. Pins are buttons with a number, in the order of the list. The list is the text form of the pins and works without a pointer.

## 14. Delivery plan

**Code starts only after the limited version of agent enrollment is live** (epic #68). So projects, `running` tasks of registered agents and the owner rule exist. Each PR writes its tests first and can be deployed alone. A test uses only code and routes of its own PR, of an earlier one, or ones that exist before D1a.

| PR | Scope | Depends on | Acceptance |
|---|---|---|---|
| D1a | Data and text rules, repository, rules file, file store with delete, image processing and thumbnails, drafts and cleanup. No routes. | Limited enrollment live | SVG, HTML, a PNG name on other bytes, a broken image, CMYK and one over each limit are refused. A broken or oversized colour profile does not fail the image (fuzz and bad-file tests of the profile reader). A 16-bit image over the allocation limit, and an encoded result over 20 MiB, are refused. A header that claims 100,000 px is refused without decoding. Metadata and trailing bytes are gone. A wide-gamut image is stored as sRGB. An image with a profile that cannot be read, or is over the limit, is stored with `profile_unread`; a readable one is not. The same pixels give the same `sha256`. **Drafts:** replacing a file frees the old size; each of the three reasons to abandon frees the space, with the objects gone; cleanup at the same time as an upload and as a publish, both orders, never deletes a file of an open draft in use or of a version; a failed deletion keeps the object name, also of a discarded draft, and is tried again; a missing object counts as deleted; a design is deleted only after its drafts. **Two uploads of one key at once:** one wins, the other gets `409`, and after publishing every object of the version exists and no other object remains. **Counters**, thumbnail bytes included, equal a recount after operations in random order. Peak memory measured and written into section 7.1. Rules test: outsiders cannot read, nobody can write, nobody reads drafts. |
| D1b | Agent routes and CLI: create, upload with source, publish, list, show, `pull`. Read routes for people. Flag `EMBER_DESIGN_REVIEW`. | D1a | Every agent route, both prefixes: another project and an unknown id answer the same. No task, a task of another thread, not `running`, or of another agent: refused, nothing stored. A task that neither created the design nor names it cannot publish. The same design id again: same design; with another title: `409`. A publish repeated after a newer version returns its own version. Another task's or agent's draft: `404`. A new agent continues after an abandoned one. Two publishes on one `base_version`: one succeeds. A body over the limit is refused **before it is read in full**, with the design code, with and without `Content-Length`. A second upload and a fifth download at once get `429`, and no body is read for them. A source comes back byte for byte as an attachment, also an HTML file or a zip bomb, never opened. **File names** `../../x`, `..\..\x`, `/etc/passwd`, `.bashrc`, `..`, empty, a direction override before `gpj.exe`, `x.sh`, `x.command`, `x.JS`, `a:b.html`, `CON`, `CON.txt`, 300 characters, NUL and line feed are cleaned as in 7.3. `pull` onto an existing file, and through a symbolic link below `--out`, fails and writes nothing outside. Flag off: writes get `403`, reads work. |
| D2 | Browser: card with thumbnail, viewer, zoom, image tabs, versions, compare, source download, states. Push for a new version. | D1b, design confirmed | **First use from end to end** in the emulator: owner dispatches a task → agent uploads → push → person views and compares. Each board state of this scope at 390 and 1440 in a headless browser. Keyboard reaches every control. No object URL remains after closing. A missing object shows its text. An image with `profile_unread` shows the colour line, another one does not. |
| D3 | Remove the files of a version | D2, the owner chooses A in 9.1 | Every file route answers `410` for people and agents, also while a deletion fails and for a download that runs during the removal. A repeat finishes it. The record stays. No agent route removes. Works when archived and when the flag is off. |
| D4 | Comments, replies, resolve, approve, request changes without a task, their thread messages | D2, D3 (if the owner chooses A) | A pin stays on the same image point at two widths and at three zoom levels. The table of section 3, each row. A tap outside placing mode creates nothing. Keyboard placing. Approve racing publish, both orders. An old version cannot be decided. **Cases with a removed version exist only if removal (D3) is built:** its comments stay, and it takes no new comment and no decision. A repeated decision returns the first one, also after a newer version. `changes_requested` without note or comment is refused. The 21st decision is refused. Counters equal a recount. No agent route decides, pins or resolves (route table test). |
| D5 | The task in "Request changes", `design_ref` on tasks, the comments that the agent reads, its replies, task state on sent comments | D4 | One request makes the decision and the task, or neither. A repeat makes one of each. A registered agent of another owner: `403`, nothing written. A comment of another design, a resolved one, an older `n` or a removed version: refused. A comment whose task is queued, running, waiting for approval or stopped: refused; after failed, cancelled or completed: sent again. With 50 versions the decision can be recorded and no task is created. Sent comments are not selected again. The agent reads only the selected comments. A later reply of another person is absent, one of the starter is present. `@name` in a comment creates nothing. **A retry that moves the task**, to an agent of the same owner and of another owner: `design_ref` stays, the new agent reads the comments and publishes, the old one cannot, and the replies follow section 8. With another owner, no response has a reply of an agent of another owner. End to end: upload → comment → request changes → `pull` → new version → approve. |

**Flag and rollback.** `EMBER_DESIGN_REVIEW` is `off` by default. The UI reads it from `/config` and hides the entry points. Off keeps all data, reading and removal. Turn it on in production after D3. An older server ignores the new collections. It can drop `design_ref` from a task that it rewrites: then the agent gets no comments and cannot publish to that design (it fails closed), and the person requests the changes again. Messages keep their readable text.

**For the operator:** section 9, the Firestore rules with D1a, and the flag.

## 15. Changes that projects and agent enrollment need

A list only. Those documents are not changed with this one.

**[projects.md](projects.md):**

- Section 3.1: designs, versions, drafts and comments take the project of the thread.
- Section 4.2: a row for each agent design route.
- Sections 9 and 11: in an archived project, design writes are refused, removing files is allowed, and a request for changes with a task is refused. The new error codes.
- Section 10.2: rules for the new collections.

**[agent-connector-protocol.md](agent-connector-protocol.md):**

- Pull request #71, not merged yet, adds the table of what a moved task takes with it (section 7.11). That table has a row for `design_ref`: it is always kept. Section 8 of this document and that row must say the same.

**[agent-enrollment.md](agent-enrollment.md):**

- Section 8.2: rows for designs. Create with a `running` task of the thread; publish only with the creating task or `design_ref`; read images and sources of the thread; read only the selected comments.
- Section 8.3: the task from "Request changes" is an assignment and calls the same function. The dialog shows its reasons.
