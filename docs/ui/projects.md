# Projects in the web UI

The rules are in [Projects](../design/projects.md), section 5. This page says how the web UI keeps them and where it differs from the design.

## When projects show

With fewer than two active projects, nothing on any screen says anything about projects: no switcher, no tag, no field. The one exception is **Projects** in the account menu (below). Hiding the switcher, tags and fields does not depend on `EMBER_PROJECTS`. A hub with two or more active projects shows them also when the flag is off, because a new thread, agent or memory needs one.

## Manage projects

The rules for when each entry appears are in [Projects](../design/projects.md), section 5.7.

- **Phone:** **Projects** is an item of the ⋮ menu, between Enable Push and Sign Out.
- **Desktop:** the header has no account menu today. When the entry is to be shown, the name and email become a button that opens a menu with them and **Projects**. Enable Push and Sign Out stay where they are. Without the entry, the header is as before.
- **Manage projects** in the switcher and **Projects** in the account menu open the same screen. It is not one of the four tabs, so none of them is selected there.
- A screen reader hears the progress of an archive: the message stays in place and its text changes.
- The buttons of a row are named with their project, for example "Archive Atlas website".
- After Unarchive the focus goes to the screen's title, but not away from another field that has it.
- A dialog that closes gives the focus back to the button that opened it, or to the screen's title when that button is gone.
- With creating turned off, the screen has no New project button and says "Creating projects is turned off."
- The New project dialog shows "Machines that can register agents here" only when the person has a machine that is not revoked. With none, or when `GET /machines` fails, the block is not there, and no text speaks of machines.

## The choice

- The browser keeps it for each account, in `localStorage` as `ember.project.<uid>`.
- A last choice that is archived opens All projects and says so. One that is gone opens All projects without a word.
- While the list is loading, the screens already show the last choice. If the list does not load, they show everything, and the switcher offers Retry.
- An empty stored value counts as no choice.

## Creating

- Until the list has loaded, a new thread, agent or memory is not sent, because the page cannot name its project. The last choice is not used before the list confirms it. The message is "Projects are not loaded yet. Try again.", or after a failed load "Could not load projects. Use Retry in the project switcher, then try again."
- With fewer than two active projects, the content goes to that project, without a field.
- With two or more, a new memory names the open thread as its source only if the page knows that the thread is in the memory's project.

## No wrong content after a switch

The browser loads the content of all projects and filters it when it draws. A reply that arrives after a switch can therefore add only what the new choice shows. Besides that:

- A switch closes a conversation that the new choice does not show, including one of an archived project opened from a link, and a new thread that is not yet in the list.
- A thread that is created while another project is chosen is not opened. A notice says where it went.
- An upload names the project of the thread of its draft.
- A switch counts as leaving the Agents screen: a new API key is not shown in the other project, and a notice says to rotate it.

## Links

`?thread=` and `?task=` choose the project of the item and say "Switched to …". `?project=` alone chooses that project. A thread or task of an archived project opens read only, and the stored choice does not change. A link to nothing says so and changes nothing.

## Keyboard and screen readers

The switcher is a button that opens a popover: Enter or Space opens it, Escape closes it, and after a choice the focus goes back to the button. The button's name is "Project: …". The chosen entry has `aria-current`. Counts read "N need attention", and the dot "Another project needs attention".

## Differences from the design

| Design | Built | Reason |
|---|---|---|
| Projects in the order General, then others | By name, then slug | The order of the API. |
| Phone: "Assign to" opens a sheet "Agents in …" | The select as before | The list has only agents of the project. A sheet would need a component of its own. |
| "Accepts tasks", "Not accepting tasks" | Left out | Agent enrollment. |
| "No project" tag | Not reachable | Content without a project counts as General until P6. |
| "No projects yet" in the switcher | Not shown | The switcher is hidden with fewer than two active projects. The first project is made from the account menu. |
| Archive dialogs: an icon of a box with a line | The Material "archive" symbol, a box with an arrow | The dialog component takes a Material symbol. |
| Rows of Manage projects: an archived one has no Rename | As designed | The API allows it; the design does not offer it. |
| "Unarchive refused" with a button "Continue archiving" in the message | A banner without a button | The list is read again, and the row then has the button. |
| Notices and "Changed by somebody else" | The banners that the other screens use | One kind of banner in the app. |
| "1 task is not cancelled yet." on the row | "Not all tasks are cancelled yet." until the number is read | The task list of the screens leaves out archived projects, so the number is asked for separately. |
| — | "All tasks are cancelled, but archiving is not finished." | The last step of an archive can fail when no task is left. |
| — | "Could not check whether the project was archived." with "Try again" | The answer was lost and the project cannot be read, so neither of the two texts may be shown. |
| — | "This project was created already. Close this dialog and check Manage projects." | A repeat with another name or other machines than the first try that got through. |
| — | On Rename with a name that exists: "… This one will show as `<slug>`." | The design shows the warning for a new project; the slug of a renamed one does not change. |

The design gives an empty text only for Threads. The other three screens say "… has no tasks yet.", "… has no agents yet. Register one for this project." and "… has no memories yet."
