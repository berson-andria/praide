# Tabs and editor

## 1. Purpose and ownership

Tabs and Monaco editor state are frontend-owned: the tab store owns open-tab metadata, focus, diff metadata, and dirty IDs, while `EditorService` owns live Monaco models and `EditorCommands` coordinates tabs, nodes, saves, and project switches. Workspace state is persisted by Angular's `WorkspaceStateService` to `.praide/cache/workspace.json`. [src/app/core/store/tab.store.ts:40] [src/app/feature/editor/services/editor.service.ts:50] [src/app/feature/editor/editor.commands.ts:20] [src/app/core/services/workspace-state.service.ts:15]

Rust has no tab/editor type, service, Tauri command, or event for this domain; tab and editor UI state is Angular-owned. [docs/MAP.md:472] [src/app/core/store/tab.store.ts:40]

## 2. Data shapes

| Rust | TypeScript | Notes |
|---|---|---|
| None found | `Tab<T>`: `id`, `type`, `title?`, `data?` | Angular-only tab record. [src/app/core/store/tab.store.ts:7] |
| None found | `TabContentType`: `CodeEditor \| DiffEditor \| Task \| Note \| Chat` | Exact wire/storage union. [src/app/core/store/tab.store.ts:5] |
| None found | `TabState`: `openedTabs`, `focusHistory`, `diffTabs`, `dirty`, `highlightDirty`, `previewTabId` | Angular signal-store state. [src/app/core/store/tab.store.ts:14] |
| None found | `DiffSide`: `empty`, `worktree`, `index`, `head`, or `commit` | Diff request metadata; only worktree side has `fileId`. [src/app/feature/editor/features/diff-tab.ts:1] |
| None found | `DiffRequest`: `original`, `modified` | Diff sides. [src/app/feature/editor/features/diff-tab.ts:10] |
| None found | `DiffTab`: `id`, `title`, `request` | Diff-specific metadata held in `TabStore.diffTabs`. [src/app/feature/editor/features/diff-tab.ts:15] |
| None found | `WorkspaceStateFile`: `schemaVersion`, `expandedFolders`, `tabs`, `focus` | Persisted cache shape, schema `1`. [src/app/shared/models/workspace-state.model.ts:1] |
| None found | `PersistedWorkspaceTab`: `type`, `ref` | Persistence reference: relative path, diff JSON, or task/note id. [src/app/shared/models/workspace-state.model.ts:4] |
| None found | `NavEntry`: `id`, `tabId`, `path`, `kind`, `line`, `column`, `at`, `superseded`; `NavigationStore` state also has `trail`, `index`, and `navigating` | In-memory navigation log and live back/forward trail, owned by `NavigationStore`, separate from tab focus history. The trail is capped at 50 entries. [src/app/core/store/navigation.store.ts:3] [src/app/core/services/navigation/navigation.service.ts:8-11] [src/app/core/services/navigation/navigation.service.ts:129-140] |

Differences: persisted tabs omit live `title`, `data`, and diff object fields and serialize a type-specific `ref`; restore reconstructs live objects through `TabStore` methods. [src/app/shared/models/workspace-state.model.ts:52] [src/app/core/services/workspace-state.service.ts:183]

## 3. Rust

### Services
No Rust service is present for tabs or editor state in the tabs row.

### Commands
No Rust/Tauri command is present for tabs or editor state.

### Events
No Rust event is emitted for tab/editor state. Persistence changes are local Angular state; external Rust filesystem changes affect nodes and editor cleanup separately. [src/app/core/store/tab.store.ts:40] [src/app/core/services/file-system/workspace-watcher.service.ts:181]

## 4. Angular

### API wrapper
There is no API wrapper for tab data. No Tauri call is made by `TabStore` or `EditorCommands` for opening, closing, activating, or persisting tabs.

### TabStore signals
`activeTab`, `activeTabId`, `activeTabType`, `openTabs`/`openTabIds`, `dirtyIds`, `dirtyCount`, `dirtyHighlightActive`, `persistableTabs`, and `persistableFocusHistory` are computed signals. `openedTabs`, `focusHistory`, `diffTabs`, `dirty`, `highlightDirty`, and `previewTabId` are state signals. [src/app/core/store/tab.store.ts:70]

### Store/facade methods
- `openTab(Tab)`, `openFile(id,title?)`, `openDiff(request,title?)`, `openTask(...)`, `openNote(...)`, `openChat(...)`: merge or add and focus a tab; no error handling. [src/app/core/store/tab.store.ts:136] [src/app/core/store/tab.store.ts:185]
- `openPreviewFile(id,title?)`: opens a file in the single preview slot (`previewTabId`). Replaces any existing clean preview tab in place (`openedTabs` preserves index, `focusHistory` replaces the old id, previous diff metadata is removed from `diffTabs`). If the old preview is dirty, it is retained as a normal tab and the new preview tab is appended. [src/app/core/store/tab.store.ts:34] [src/app/core/store/tab.store.ts:102]
- `openPreviewDiff(request,title?)`: opens a diff in the single preview slot, shared with file previews. Returns the diff tab id. Replaces a clean preview file or clean preview diff in place; retains a dirty previous preview. [src/app/core/store/tab.store.ts:108]
- `pin(id)`: if `id === previewTabId()`, clears `previewTabId` to `null`, promoting the preview tab to a permanent tab. [src/app/core/store/tab.store.ts:126]
- `isPreview(id)`: returns `previewTabId() === id`. [src/app/core/store/tab.store.ts:130]
- `setDirty(id,dirty)`: updates dirty status; if `dirty` is true and `s.previewTabId === id`, clears `previewTabId: null`, automatically promoting the tab to a permanent tab on first edit. [src/app/core/store/tab.store.ts:91]
- `closeTab(id)` / `closeMany(ids)`: closes the requested tabs and clears `previewTabId` when the closing IDs include the preview tab. [src/app/core/store/tab.store.ts:266] [src/app/core/store/tab.store.ts:271]
- `persistableTabs` and `persistableFocusHistory`: filter out `previewTabId()`. While in-memory state retains the preview tab (so it can be active and cycled), preview tabs and preview diff metadata are excluded from workspace state persistence. [src/app/core/store/tab.store.ts:85]
- `activate(id)`, `activateTab(Tab)`, `closeTab(id)`, `closeMany(ids)`, `closeAll()`, `closeOthers(id)`, `closeTabsToRight(id)`, `reorder(from,to)`, `cycleTab(direction)`, `nextTab()`, `previousTab()`: mutate tab/focus order and return active id where stated. [src/app/core/store/tab.store.ts:243] [src/app/core/store/tab.store.ts:271] [src/app/core/store/tab.store.ts:311] [src/app/core/store/tab.store.ts:346]
- `updateTab(id,updates)`, `getTab(id)`, `isOpen(id)`, `isDirty(id)`, `isDiffTab(id)`, `getTabsByType(type)`: state lookup/update helpers. [src/app/core/store/tab.store.ts:255] [src/app/core/store/tab.store.ts:323]
- `EditorCommands.openFile/openPath/openPathAtLine`, `saveFile/saveAll`, `closeTab/closeTabs`: coordinate NodeStore, TabStore, EditorService, dialogs, and workspace state; save and close return booleans or void; write failures are handled locally. [src/app/feature/editor/editor.commands.ts:161] [src/app/feature/editor/editor.commands.ts:247] [src/app/feature/editor/editor.commands.ts:284]
- `EditorService` mounts Monaco, acquires/releases/replaces models, tracks dirty state and exposes content/reveal/format operations. It has no tab persistence or Rust API; load failure is rethrown and the next call retries. [src/app/feature/editor/services/editor.service.ts:99] [src/app/feature/editor/services/editor.service.ts:132] [src/app/feature/editor/services/editor.service.ts:199]
- `ModelSourceService.acquire/acquireFile/release` resolves live working or git-side models and refreshes HEAD/index snapshots. Resolution methods return `null` for missing nodes/models; git read failures are not normalized here. [src/app/feature/editor/services/model-source.service.ts:26] [src/app/feature/editor/services/model-source.service.ts:43]
- `GitDiffService.open(openChange)` resolves side paths and calls `TabStore.openDiff` or `TabStore.openPreviewDiff`; returns a string error or `null`. [src/app/feature/git/services/git-diff.service.ts:34] [src/app/feature/git/services/git-diff.service.ts:63]
- `WorkspaceStateService.prepareProjectSwitch/restoreProject/flush` and the close handler serialize, restore, and flush Angular tab state as `.praide/cache/workspace.json`; read/restore errors are reported or logged. [src/app/core/services/workspace-state.service.ts:48] [src/app/core/services/workspace-state.service.ts:119]
- `NavigationStore` holds navigation entries, trail, current index, and a navigation guard in Angular signals. `NavigationService` records opened code tabs and cursor locations, moves through the trail, and updates recorded paths after node path changes. Navigation history is not included in `WorkspaceStateFile` and does not survive app restart. [src/app/core/store/navigation.store.ts:14-24] [src/app/core/services/navigation/navigation.service.ts:15-17] [src/app/core/services/navigation/navigation.service.ts:77-94] [src/app/core/services/navigation/navigation.service.ts:96-107] [src/app/core/services/navigation/navigation.service.ts:111-127] [src/app/shared/models/workspace-state.model.ts:1-10]
- Opening a code-editor tab records an `open` entry. Recording cursor movement accepts mouse and keyboard sources; keyboard entries are recorded only after movement exceeds 10 lines from the last recorded line. Nearby movement in the current cursor entry updates that entry after a 300 ms debounce. [src/app/core/services/navigation/navigation.service.ts:42-75] [src/app/core/services/navigation/navigation.service.ts:96-107]
- Back/forward scans in the requested direction, skipping missing or superseded entries, updates the trail index, then focuses an already-open tab or reopens its file as a preview without focus. Closing a tab does not remove its navigation entries; a deleted/unavailable file is skipped because `pathExists` fails. [src/app/core/services/navigation/navigation.service.ts:111-127] [src/app/core/services/navigation/navigation.service.ts:142-160]

### Tab strip presentation and pinning triggers
In `MainPanel` (`src/app/layout/panels/main/main.ts`, `main-panel.html`, `main-panel.scss`):
- Preview tabs are assigned `preview: this.tabStore.isPreview(id)` in `TabView` and styled with `.tab.is-preview span { font-style: italic; }`.
- Pinning removes the preview status (`previewTabId: null`). Triggers:
  - Double-clicking a tab header in the tab strip (`(dblclick)="pinTab(tab.id)"`).
  - Opening a file or diff non-preview (`EditorCommands.openFile` with `preview: false` or `GitDiffService.openResolved` with `preview: false`).
  - Saving an active CodeEditor or DiffEditor tab (`file.save` calls `tabStore.pin(id)` before saving; DiffEditor saves its dirty worktree side when applicable). [src/app/core/services/command/app-commands.ts:25]
  - Modifying a file (`setDirty(id, true)` clears `previewTabId` if dirty id matches).
  - Double-clicking a file in the explorer, Git changes panel, Git graph commit details, or Git stash file list.

## 5. Main flows

1. **Open file (preview vs permanent):** UI/explorer single-click -> `EditorCommands.openFile(id, { preview: true, focus: false })` -> `TabStore.openPreviewFile` -> replaces clean preview in place -> Monaco shows model without stealing focus. Double-click -> `EditorCommands.openFile(id, { preview: false, focus: true })` -> `TabStore.pin` + `TabStore.openFile` -> permanent tab + editor focus. [src/app/feature/explorer/node/file-node/file-node.ts:52] [src/app/feature/editor/editor.commands.ts:161]
2. **Open diff (preview vs permanent):** Git changes/graph/stash single-click -> `GitDiffService.open/openChange` with `preview: true` -> `TabStore.openPreviewDiff` -> replaces clean preview in place. Double-click -> `preview: false` -> `TabStore.pin` + `TabStore.openDiff` -> permanent tab. [src/app/feature/git/services/git-diff.service.ts:34] [src/app/feature/editor/features/diff-editor.component.ts:157]
3. **Save:** Monaco Ctrl+S or command -> `file.save` pins the active CodeEditor or DiffEditor tab; for a dirty worktree diff it saves the modified file side, while a CodeEditor saves its own id -> format/model content -> NodeStore `writeFile` -> `EditorService.markSaved` -> dirty callbacks update `TabStore`; save failure returns `false`. [src/app/core/services/command/app-commands.ts:25] [src/app/core/services/command/app-commands.ts:31] [src/app/feature/editor/editor.commands.ts:247]
4. **Close:** tab UI/command -> `EditorCommands.closeTabs` -> prompt for dirty owned files -> save/discard or cancel -> `TabStore.closeMany` -> NodeStore/selection update; no Rust event. [src/app/feature/editor/editor.commands.ts:284] [src/app/layout/panels/main/main.ts:305]
5. **Persist/restore:** tab state changes -> `WorkspaceStateService` effect serializes workspace cache using `persistableTabs()` and `persistableFocusHistory()`, excluding the active preview tab; close/prepare flushes it -> project restore resolves tabs and calls `setRestoredTabs`; no Rust event. [src/app/core/services/workspace-state.service.ts:48] [src/app/core/services/workspace-state.service.ts:119]
6. **Navigation history:** activating a code tab appends an `open` entry; sufficiently distant cursor movement appends a `cursor` entry or updates the current cursor entry after debounce. Back/forward moves through the bounded trail and shows the tab, restoring cursor entries to their stored line and column. If that file path no longer exists, navigation skips the entry. [src/app/core/services/navigation/navigation.service.ts:42-75] [src/app/core/services/navigation/navigation.service.ts:96-107] [src/app/core/services/navigation/navigation.service.ts:111-127] [src/app/core/services/navigation/navigation.service.ts:142-170]

## 6. Gaps

- Chat tabs are not persisted in workspace state; `serializeTab` returns `null` for `Chat`, so open chats are not restored after workspace reload. [src/app/shared/models/workspace-state.model.ts:226] [src/app/shared/models/workspace-state.model.ts:248]

## 7. Logic in the wrong layer

| File:line | What it does | Where it belongs |
|---|---|---|
| `src/app/core/services/command/app-commands.ts:83-88` | Reimplements tab wrapping/cycling instead of using the existing `TabStore.cycleTab`/`nextTab` methods. | `TabStore`; command registration should call store methods only. |

