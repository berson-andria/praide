# Tabs and editor

## 1. Purpose and ownership

Tabs and Monaco editor state belong to Angular, not Rust: the tab store owns open-tab metadata, focus, diff metadata, and dirty IDs, while `EditorService` owns live Monaco models and `EditorCommands` coordinates tabs, nodes, saves, and project switches. Persistence is also Angular-owned in `WorkspaceStateService`, writing `.praide/cache/workspace.json`. [src/app/core/store/tab.store.ts:40] [src/app/feature/editor/services/editor.service.ts:50] [src/app/feature/editor/editor.commands.ts:20] [src/app/core/services/workspace-state.service.ts:15]

No Rust tab/editor Rust type, service, Tauri command, or event is listed for this row in `docs/MAP.md:472`; the Rust side for these data shapes is therefore unverified by this domain review.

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
- `persistableTabs` and `persistableFocusHistory`: filter out `previewTabId()`. While in-memory state retains the preview tab (so it can be active and cycled), preview tabs and preview diff metadata are excluded from workspace state persistence. [src/app/core/store/tab.store.ts:85]
- `activate(id)`, `activateTab(Tab)`, `closeTab(id)`, `closeMany(ids)`, `closeAll()`, `closeOthers(id)`, `closeTabsToRight(id)`, `reorder(from,to)`, `cycleTab(direction)`, `nextTab()`, `previousTab()`: mutate tab/focus order and return active id where stated. [src/app/core/store/tab.store.ts:243] [src/app/core/store/tab.store.ts:271] [src/app/core/store/tab.store.ts:311] [src/app/core/store/tab.store.ts:346]
- `updateTab(id,updates)`, `getTab(id)`, `isOpen(id)`, `isDirty(id)`, `isDiffTab(id)`, `getTabsByType(type)`: state lookup/update helpers. [src/app/core/store/tab.store.ts:255] [src/app/core/store/tab.store.ts:323]
- `EditorCommands.openFile/openPath/openPathAtLine`, `saveFile/saveAll`, `closeTab/closeTabs`: coordinate NodeStore, TabStore, EditorService, dialogs, and workspace state; save and close return booleans or void; write failures are handled locally. [src/app/feature/editor/editor.commands.ts:161] [src/app/feature/editor/editor.commands.ts:247] [src/app/feature/editor/editor.commands.ts:284]
- `EditorService` mounts Monaco, acquires/releases/replaces models, tracks dirty state and exposes content/reveal/format operations. It has no tab persistence or Rust API; load failure is rethrown and the next call retries. [src/app/feature/editor/services/editor.service.ts:99] [src/app/feature/editor/services/editor.service.ts:132] [src/app/feature/editor/services/editor.service.ts:199]
- `ModelSourceService.acquire/acquireFile/release` resolves live working or git-side models and refreshes HEAD/index snapshots. Resolution methods return `null` for missing nodes/models; git read failures are not normalized here. [src/app/feature/editor/services/model-source.service.ts:26] [src/app/feature/editor/services/model-source.service.ts:43]
- `GitDiffService.open(openChange)` resolves side paths and calls `TabStore.openDiff` or `TabStore.openPreviewDiff`; returns a string error or `null`. [src/app/feature/git/services/git-diff.service.ts:34] [src/app/feature/git/services/git-diff.service.ts:63]
- `WorkspaceStateService.prepareProjectSwitch/restoreProject/flush` and the close handler serialize, restore, and flush Angular tab state as `.praide/cache/workspace.json`; read/restore errors are reported or logged. [src/app/core/services/workspace-state.service.ts:48] [src/app/core/services/workspace-state.service.ts:119]

### Tab strip presentation and pinning triggers
In `MainPanel` (`src/app/layout/panels/main/main.ts`, `main-panel.html`, `main-panel.scss`):
- Preview tabs are assigned `preview: this.tabStore.isPreview(id)` in `TabView` and styled with `.tab.is-preview span { font-style: italic; }`.
- Pinning removes the preview status (`previewTabId: null`). Triggers:
  - Double-clicking a tab header in the tab strip (`(dblclick)="pinTab(tab.id)"`).
  - Opening a file or diff non-preview (`EditorCommands.openFile` with `preview: false` or `GitDiffService.openResolved` with `preview: false`).
  - Saving a CodeEditor file (`file.save` app command calls `tabStore.pin(id)`).
  - Modifying a file (`setDirty(id, true)` clears `previewTabId` if dirty id matches).
  - Double-clicking a file in the explorer, Git changes panel, Git graph commit details, or Git stash file list.

## 5. Main flows

1. **Open file (preview vs permanent):** UI/explorer single-click -> `EditorCommands.openFile(id, { preview: true, focus: false })` -> `TabStore.openPreviewFile` -> replaces clean preview in place -> Monaco shows model without stealing focus. Double-click -> `EditorCommands.openFile(id, { preview: false, focus: true })` -> `TabStore.pin` + `TabStore.openFile` -> permanent tab + editor focus. [src/app/feature/explorer/node/file-node/file-node.ts:52] [src/app/feature/editor/editor.commands.ts:161]
2. **Open diff (preview vs permanent):** Git changes/graph/stash single-click -> `GitDiffService.open/openChange` with `preview: true` -> `TabStore.openPreviewDiff` -> replaces clean preview in place. Double-click -> `preview: false` -> `TabStore.pin` + `TabStore.openDiff` -> permanent tab. [src/app/feature/git/services/git-diff.service.ts:34] [src/app/feature/editor/features/diff-editor.component.ts:157]
3. **Save:** Monaco Ctrl+S or command -> `EditorCommands.saveFile` -> format/model content -> NodeStore `writeFile` -> `EditorService.markSaved` -> dirty callbacks update `TabStore`; CodeEditor saves call `TabStore.pin`; save failure returns `false`. [src/app/core/services/command/app-commands.ts:23] [src/app/feature/editor/editor.commands.ts:247]
4. **Close:** tab UI/command -> `EditorCommands.closeTabs` -> prompt for dirty owned files -> save/discard or cancel -> `TabStore.closeMany` -> NodeStore/selection update; no Rust event. [src/app/feature/editor/editor.commands.ts:284] [src/app/layout/panels/main/main.ts:305]
5. **Persist/restore:** tab state changes -> `WorkspaceStateService` effect serializes workspace cache using `persistableTabs()` and `persistableFocusHistory()`, excluding the active preview tab; close/prepare flushes it -> project restore resolves tabs and calls `setRestoredTabs`; no Rust event. [src/app/core/services/workspace-state.service.ts:48] [src/app/core/services/workspace-state.service.ts:119]

## 6. Gaps

- The tab/domain row has no Rust implementation; this may mean tabs are intentionally frontend-only or the split is unverified.
- `closeTab` / `closeMany` does not clear `TabStore.previewTabId` if the closed tab was the preview tab; `previewTabId` remains non-null until another preview opens or workspace tabs are restored. [src/app/core/store/tab.store.ts:271]
- `file.save` in `app-commands.ts` explicitly pins `CodeEditor` tabs (`tabStore.pin(id)`), but does not pin `DiffEditor` tabs when saving working-tree diff edits. [src/app/core/services/command/app-commands.ts:29]
- `Review` and `Chat` tab types are skipped by workspace restore; restore reports them as skipped types. [src/app/shared/models/workspace-state.model.ts:93] [src/app/core/services/workspace-state.service.ts:220]
- There is no tab `*:changed` event and no Tauri persistence API; persistence is plugin-FS-only.
- `DiffEditor` is not mounted until at least one diff tab exists, while code/diff panes are selected by store type. [src/app/feature/editor/editor.html:10]
- `TabStore.closeTab` and `closeMany` remove tab data without clearing `previewTabId` when it names a removed tab (`src/app/core/store/tab.store.ts:271-307`).

## 7. Logic in the wrong layer

| File:line | What it does | Where it belongs |
|---|---|---|
| `src/app/feature/editor/features/diff-editor.component.ts:216` | Manages diff-model acquisition, stale-load races, missing-model errors, and held-side release in the component. | `ModelSourceService` should own source resolution/race-safe acquisition and held-model lifecycle; the component should mount/render only. |
| `src/app/core/services/command/app-commands.ts:79` | Reimplements tab wrapping/cycling instead of using the existing `TabStore.cycleTab`/`nextTab` methods. | `TabStore`; command registration should call store methods only. |

