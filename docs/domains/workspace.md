# Workspace

## 1. Purpose and ownership

A workspace is the currently open project directory plus Angular UI and
workspace-state caches. Rust owns the project root, task/run/project data, and
session history; Angular owns window/UI state and persists tabs, folders, and
diff state under the workspace. Rust is the reader/writer of project data
(`docs/CONTEXT.md:62-67`); the workspace row identifies the Rust and Angular
files (`docs/MAP.md:439`).

Session history is app data, not project data: Rust writes
`<app-data>/last-session.json`; Angular reads it through the API
(`src-tauri/src/services/session_history.rs:9-12`,
`src-tauri/src/services/session_history.rs:61-68`,
`src/app/core/services/project-history.service.ts:9-16`).
It is a device-local convenience record, not workspace data, git data, or a
cross-device sync mechanism. It is not a privacy boundary or an attempt to
redact paths from the local machine.

Project history contains the canonical folder path, folder name, and
last-opened timestamp for at most ten entries, plus the one last-project marker.
`launch_args` is process input only (`--folder`, `--new-window`) and is not
stored in history. It deliberately provides no privacy boundary, path
redaction, secret handling, cloud sync, or cross-device backup.
Project locks and their advisory holder sidecars live under
`<app-data>/locks/` and are scoped to the canonical project path.

## 2. Data shapes

| Rust | TypeScript | Difference |
|---|---|---|
| `LaunchArgs { folder: Option<String>, new_window: bool }` camelCased by serde | `LaunchArgs { folder?: string, newWindow: boolean }` | Missing Rust `folder` becomes absent; field names differ until JSON camelCase. |
| `ProjectEntry { path, name, last_opened_at }` | `ProjectHistoryEntry { path, name, lastOpenedAt, missing }` | Rust JSON camelCases `last_opened_at`; snapshot adds `missing`. |
| `SessionHistory { schema_version, last_project, projects }` | `ProjectHistorySnapshot { lastProject, projects }` | Angular sees only snapshot fields, not persisted schema version. |
| `WorkspaceStateFile { schemaVersion, expandedFolders, tabs, focus }` | same-name TypeScript model | Rust does not own this file; it is a cache/state file under `.praide/cache/workspace.json` (`src/app/core/services/workspace-state.service.ts:12-16`, `src/app/shared/models/workspace-state.model.ts:1-20`). |

Line and field claims are from
`src-tauri/src/commands/project.rs:9-36`,
`src-tauri/src/services/session_history.rs:13-38`,
and `src/app/core/services/tauri/work-api.service.ts:38-53`.

## 3. Rust

### Services

| Service/function | Does | Errors |
|---|---|---|
| `ProjectState::open` | Validate and canonicalize directory, install task/note/proposal services, recover interrupted work. | `Validation`, `Io` (`src-tauri/src/services/project.rs:133-180`). |
| `ProjectState::close` | Clear the held project state. | `Io` (`src-tauri/src/services/project.rs:228-234`). |
| `project_lock::acquire/read_holder` | Hold one OS file lock per canonical project path under app-data `locks/`; JSON holder metadata is advisory. Opening an already-held path returns `AlreadyOpen`. Lock and holder files are removed on release; startup sweeps crash leftovers. | `AlreadyOpen`, `Io` (`src-tauri/src/services/project_lock.rs:82-115`). |
| `project_lock::probe` / `project_focus::request_focus` | Probe shared project locks and signal an existing holder through an atomic `.focus` request acknowledged by its listener. | `FocusOutcome` (`src-tauri/src/services/project_lock.rs:34-52`, `src-tauri/src/services/project_focus.rs:30-78,102-126`). |
| `ProjectState::root_path/services` | Read current root or require an open project. | `Io`, `NoProject` (`src-tauri/src/services/project.rs:213-227`). |
| `session_history::record_open` | Record canonical path, timestamp, name, merge concurrent writes, and cap history. | `io::Result` (`src-tauri/src/services/session_history.rs:101-119`). |
| `session_history::snapshot/remove_project/clear_projects/clear_last_project` | Build missing-aware snapshot or mutate history. | `io::Result` (`src-tauri/src/services/session_history.rs:76-99`, `src-tauri/src/services/session_history.rs:121-139`). |
| History invariants | Deduplicate canonical paths, keep newest entries first, and cap at ten. Missing folders remain in history and are marked from the current filesystem state. | Rust history service. |

### Commands

| Command | JS args | Returns |
|---|---|---|
| `project_open` | `path` | canonical root string |
| `project_close` | — | `void` |
| `launch_args` | — | `{ folder?, newWindow }` |
| `window_new` | `folder?` | `void` |
| `project_history` | — | `ProjectHistorySnapshot` |
| `project_history_remove` | `path` | `void` |
| `project_history_clear` | — | `void` |
| `project_focus_existing` | `path` | `"focused" | "notHeld" | "unresponsive"` |
| `project_open_elsewhere` | `path` | `boolean` |

Registered in `src-tauri/src/lib.rs:120-128`; implementations and args are in
`src-tauri/src/commands/project.rs:17-207`.

At app setup, `ProjectState` uses `<app-data>/locks/`; it holds one OS lock for
the canonical project path while that project is open. A competing open returns
`AlreadyOpen` before installing services or recovering interrupted work
(`src-tauri/src/lib.rs:34-40`,
`src-tauri/src/services/project.rs:254-305`,
`src-tauri/src/services/project_lock.rs:82-108`). Focus coordination uses a
nonce-bearing `.focus` request file, not a socket; there is no listening port
or new crate. The holder removes the request after focusing its window
(`src-tauri/src/services/project_focus.rs:30-78,102-126`).

The app does not use `tauri-plugin-single-instance`. `window_new` starts the
current executable as a separate OS process with `--new-window` and the
optional `--folder` (`src-tauri/src/commands/project.rs:97-117`). Windows
spawning uses detached-process behavior; Unix spawning detaches the standard
streams. `ProjectState`, watchers, codemap state, and run state remain
process-local (`src-tauri/src/lib.rs:24-32,68-79`).

### Events

The project switch emits no dedicated `project:opened` event. Domain services
emit normal reload/update events; workspace close/open is coordinated through
the Angular event subscription and refresh (`src/app/core/services/tauri/work-sync.service.ts:50-68`,
`src/app/core/services/tauri/work-sync.service.ts:93-115`).

## 4. Angular

`AppShell` renders `Welcome` as the primary content when `NodeStore.rootPath()` is empty; its
folder, file, clone, recent-project, new-window, and remove-history actions call the existing
workspace and history services. `WindowLayoutService` sizes and centers the empty window to 90%
of the current monitor, and maximizes it when a workspace opens. Both states explicitly leave
fullscreen mode. The same root-path transition handles closing a folder. The old main-panel
`NoFolderOpen` content is removed; workspace panels render only while a root is open.
(`src/app/layout/app-shell/app-shell.ts`, `app-shell.html`,
`src/app/core/services/window-layout.service.ts`.)
Tauri file-drop events open the first dropped directory through
`EditorCommands.openProject`, preserving project-switch checks and unsaved-work handling.

`WorkApiService.projectOpen/projectOpenElsewhere/projectFocusExisting/projectClose/launchArgs/windowNew/projectHistory*`
wrap project commands and normalize object vs string rejections
(`src/app/core/services/tauri/work-api.service.ts:41-53`,
`src/app/core/services/tauri/work-api.service.ts:72-91`).

`EditorCommands.openProject` checks/focuses a holder before preparing a
workspace switch, closing tabs, or loading the requested folder;
`ProjectHistoryService.openInNewWindow` similarly checks the current folder and
holder before spawning (`src/app/feature/editor/editor.commands.ts:325-344`,
`src/app/core/services/project-claim.service.ts:15-19`,
`src/app/shared/models/project-claim.model.ts:20-35,50-59`,
`src/app/core/services/project-history.service.ts:50-59`).

Stores/signals:

- `ProjectHistoryService.history()` exposes the frontend snapshot. On refresh,
  it filters entries marked `missing` from `projects` and preserves
  `lastProject` (`src/app/core/services/project-history.service.ts:14-21`).
- `NodeStore` owns `rootPath`, folder nodes, loading state
  (`src/app/core/store/node.store.ts:161-184`).
- `TabStore` owns open tabs, preview state, and restore/focus state;
  `WorkspaceStateService` serializes only `persistableTabs()` and
  `persistableFocusHistory()`, explicitly excluding the active preview tab
  (`previewTabId`) and its `diffTabs` request entry from `.praide/cache/workspace.json`
  (`src/app/core/services/workspace-state.service.ts:53-66`,
  `src/app/core/services/workspace-state.service.ts:288-295`,
  `src/app/core/store/tab.store.ts:85-86`).
- `TaskStore` and `NoteStore` are caches cleared/refilled during workspace open
  (`src/app/core/services/tauri/work-sync.service.ts:85-115`).

| Facade | Signature | Calls/errors |
|---|---|---|
| `ProjectStartupService.initialize` | `Promise<void>` | Launch/history APIs, path existence, startup folder selection; handled by `handleApiError` (`src/app/core/services/project-startup.service.ts:23-48`). |
| `ProjectHistoryService.refresh/remove/clear/openInNewWindow` | `Promise<void>` | History commands; handled via `handleApiError` (`src/app/core/services/project-history.service.ts:14-44`). |
| `WorkspaceStateService.prepareProjectSwitch/restoreProject/close flush` | async methods | Angular Tauri FS APIs; reports save/restore errors and does not call Rust project commands itself (`src/app/core/services/workspace-state.service.ts:67-103`, `src/app/core/services/workspace-state.service.ts:226-238`). |
| `WorkSyncService.waitForProjectLoaded/open/refresh` | async methods | Closes/opens project and refreshes task/note/proposal/run/workflow caches (`src/app/core/services/tauri/work-sync.service.ts:71-115`). |

## 5. Flows

**Startup:** app calls `ProjectStartupService.initialize`; it fetches
`launch_args` and `project_history` together. For `--folder`, it probes
ownership and requests focus from an existing holder; successful focus exits
this process, while an unresponsive holder leaves startup empty with a notice.
Without `--folder`, an ordinary process quietly skips a saved folder held
elsewhere; `--new-window` starts empty. It checks existence, loads the node folder, then
waits/restores workspace state (`src/app/core/services/project-startup.service.ts:23-48`,
`src/app/shared/models/project-startup.model.ts:3-27`). The exact path is:
UI/init -> API -> Rust commands -> `ProjectState` -> refresh.
The startup rule is launch folder (focus holder and exit if held), then saved
last project unless held elsewhere, then empty for `--new-window` or a missing
folder. Missing folders start empty without an error.

**Subscribe/open/refresh:** `WorkSyncService` subscribes to work events in its
constructor, observes `NodeStore.rootPath`, then clears caches and awaits event
subscription. It calls `project_close` for no path or `project_open(path)` for a
folder, refreshes history, awaits task/note refresh, and starts proposal/run/
workflow refreshes concurrently (`src/app/core/services/tauri/work-sync.service.ts:50-68`,
`src/app/core/services/tauri/work-sync.service.ts:85-115`).

**Open via UI:** component/service calls `EditorCommands.openProject`; first it
probes ownership and asks a holder to focus. A focused or unresponsive holder
leaves current tabs and project untouched. For an unheld folder it saves current
state, closes tabs, loads folder, restores workspace state
(`src/app/feature/editor/editor.commands.ts:294-310`). Node root change triggers
`WorkSyncService` to subscribe/close/open/refresh. If Rust open loses a race and
returns `AlreadyOpen`, Angular closes tabs without saving the rejected
workspace state, closes the requested folder, clears project caches, shows a
notice, and does not retry. Workspace state writes and restores are guarded by
the currently open root. The prior workspace state was saved before its tabs
closed, so reopening that project can restore it; its visible tabs are closed
in this race path.

**New window:** `ProjectHistoryService.openInNewWindow` does not spawn when the
folder is already this window's project or an existing holder is focused or
unresponsive. A permitted spawn receives the folder; startup repeats the
ownership check to cover the race (`src/app/core/services/project-history.service.ts:50-59`,
`src-tauri/src/commands/project.rs:97-117`,
`src/app/core/services/project-startup.service.ts:25-60`).

Rust locks the canonical project path for the lifetime of `ProjectState`.
Opening the same path in another process returns `AlreadyOpen` before service
installation or interrupted-work recovery. A refused project switch preserves
the currently open project and its lock. Holder JSON is best-effort advisory
metadata. On release, the holder JSON and OS lock file are removed while the
lock is held; startup sweeps crash leftovers. Run cancellation and history
recording occur only after the requested project opens successfully
(`src-tauri/src/services/project.rs:254-343`,
`src-tauri/src/commands/project.rs:120-148`).

### Focus request

An existing window can be asked to focus through `<app-data>/locks/<key>.focus`.
The requester first probes the OS lock; a free project produces no request.
When held, it briefly grants foreground permission on Windows when holder PID
metadata is available, then atomically writes a nonce-bearing request. The
holder polls only its current project's request, focuses its recorded window,
and deletes the request as acknowledgment. Requests older than ten seconds or
with invalid content are discarded
(`src-tauri/src/commands/project.rs:17-34,57-65`,
`src-tauri/src/services/project_focus.rs:30-78,102-126`,
`src-tauri/src/lib.rs:41-68`). If a project switch kills a script, X's lock
is released at the swap while that killed script may still be exiting.

**Close:** UI saves/restores state first, closes tabs, then `NodeStore.closeFolder`;
root change calls `project_close`, which cancels active runs and clears the last
project marker (`src/app/feature/editor/editor.commands.ts:312-320`,
`src-tauri/src/commands/project.rs:95-121`).

**History:** open success calls `session_history::record_open`, history refresh
reads the app-data snapshot; `ProjectHistoryService.refresh` filters missing
entries from the frontend `projects` list while retaining `lastProject`;
remove/clear mutate and refresh
(`src-tauri/src/commands/project.rs:63-72`,
`src-tauri/src/commands/project.rs:124-142`,
`src/app/core/services/project-history.service.ts:14-35`).
Each open re-reads app data immediately before writing and merges rather than
overwriting stale in-memory state. Explicit folder close clears `lastProject`
only when it equals that window's folder; it never removes history entries.
Window close and process quit mutate no history.

## 6. Gaps

- `project_open`/close history behavior and run cancellation are in command
  implementations rather than a separate project service
  (`src-tauri/src/commands/project.rs:63-121`).
- Foreground restrictions around focus remain unverified.
- Two-process lock, focus, and refusal behavior remain unverified.
- A brief visible-window flash while a focused `--folder` launch exits remains
  unverified.
- Lock and holder files are removed on release; startup sweeps crash leftovers.
- Project history and launch arguments have no encryption, privacy/redaction
  guarantee, opt-out/retention UI beyond clearing, or sync/backup behavior.

## 7. Logic in the wrong layer

| Path:line | Finding |
|---|---|
| `src-tauri/src/commands/project.rs:63` | `project_open` performs run cancellation and session-history I/O instead of delegating project, run, and history services. |
| `src-tauri/src/commands/project.rs:95` | `project_close` performs run cancellation and app-data history mutation instead of delegating project, run, and history services. |

## 8. Rules for future changes

Do not move session history into workspace files or git-tracked project data.
Do not merge stale in-memory copies; every history write must re-read app data
and merge under the history lock. Do not silently delete missing records from
Rust history or change history during window close/quit. The frontend may filter
missing entries from its history list while preserving `lastProject`. Preserve launch-folder precedence,
new-window empty startup, canonical-path deduplication, the ten-entry cap,
atomic writes, and the conditional close-folder rule.
