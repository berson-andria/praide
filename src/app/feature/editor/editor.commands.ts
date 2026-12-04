// Imports: effect, inject, Injectable, InjectionToken, untracked; TabStore; EditorService, fileTabOwner;
// WrokspaceNodeStore; getMonacoLanguage; InlineCreationMode.

import { Injectable, inject, effect, untracked, signal } from '@angular/core';
import { InlineCreationMode } from '../../core/store/node.state';
import { NodeStore } from '../../core/store/node.store';
import { getMonacoLanguage } from '../../shared/utils/node.utils';
import { EditorService, fileTabOwner } from './services/editor.service';
import { MessageService } from '../../core/services/message.service';
import { TerminalService } from '../terminal/terminal.service';
import { TabStore } from '../../core/store/tab.store';
import { DiagnosticsService } from '../../core/services/diagnostics.service';
import { SettingsService } from '../../feature/setting/settings.service';
import { WorkspaceStateService } from '../../core/services/workspace-state.service';
import { samePath } from '../../core/services/file-system/external-watcher.utils';
import { ProjectHistoryService } from '../../core/services/project-history.service';
import { ProjectClaimService } from '../../core/services/project-claim.service';
import { runIfProjectFree } from '../../shared/models/project-claim.model';

export type SaveChoice = 'save' | 'discard' | 'cancel';

/**
 * The user actions that cross the node store, the tabs store and the editor: open, save, close.
 * UI -> EditorCommands -> { WrokspaceNodeStore, TabStore, EditorService }. The three never import each other.
 * It also keeps them in step with each other (see the effects). Inject it once at startup so they are running.
 */
@Injectable({ providedIn: 'root' })
export class EditorCommands {
  private readonly nodes = inject(NodeStore);
  private readonly tabs = inject(TabStore);
  private readonly editor = inject(EditorService);
  private readonly messageService = inject(MessageService);
  private readonly diagnostic = inject(DiagnosticsService);
  private readonly settings = inject(SettingsService);
  private readonly workspaceState = inject(WorkspaceStateService);
  private readonly projectHistory = inject(ProjectHistoryService);
  private readonly projectClaim = inject(ProjectClaimService);
  private readonly autoSaveTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private windowSaveTimer?: ReturnType<typeof setTimeout>;

  private skipFocusFor: string | null = null;
  readonly #focusRequest = signal(0);
  readonly focusRequest = this.#focusRequest.asReadonly();
  // private readonly terminalService = inject(TerminalService);

  constructor() {
    let previousActiveTab: string | null = null;
    // The explorer's current node follows the focused file tab.
    effect(() => {
      const id = this.tabs.activeTabId();
      untracked(() => {
        if (!id) this.nodes.setActiveNode(null);
        else if (!this.tabs.diffTabs()[id]) this.nodes.setActiveNode(id);
      });
    });
    effect(() => {
      const diagRevealRequest = this.diagnostic.revealRequest();

      if (diagRevealRequest) {
        const problem = diagRevealRequest.problem;

        this.openPathAtLine(
          this.nodes.rootPath() + '/' + problem.path,
          problem.line,
          undefined,
          problem.column,
        );
      }
    });

    // A tab whose backing state no longer exists can't stay open.
    effect(() => {
      const nodes = this.nodes.nodes();
      const diffTabs = this.tabs.diffTabs();

      const gone = this.tabs
        .openedTabs()
        .filter((t) => {
          switch (t.type) {
            case 'CodeEditor':
              return !nodes[t.id]; // file deleted or folder switched
            case 'DiffEditor':
              return !diffTabs[t.id]; // orphaned diff tab with no request metadata
            default:
              return false;
          }
        })
        .map((t) => t.id);

      if (!gone.length) return;
      untracked(() => {
        gone.forEach((id) => this.tabs.setDirty(id, false));
        this.tabs.closeMany(gone);
      });
    });

    effect(() => {
      const autoSave = this.settings.get<string>('editor.autoSave')();
      this.editor.contentVersion();
      const dirtyIds = this.tabs.dirtyIds();
      const activeTabId = this.tabs.activeTabId();
      untracked(() => {
        if (autoSave === 'afterDelay') {
          const dirty = new Set(dirtyIds);
          for (const [id, timer] of this.autoSaveTimers) {
            if (!dirty.has(id)) {
              clearTimeout(timer);
              this.autoSaveTimers.delete(id);
            }
          }
          for (const id of dirtyIds) {
            const previous = this.autoSaveTimers.get(id);
            if (previous) clearTimeout(previous);
            this.autoSaveTimers.set(
              id,
              setTimeout(() => {
                this.autoSaveTimers.delete(id);
                void this.saveFile(id);
              }, 1000),
            );
          }
        } else {
          this.autoSaveTimers.forEach((timer) => clearTimeout(timer));
          this.autoSaveTimers.clear();
        }

        if (
          autoSave === 'onFocusChange' &&
          previousActiveTab &&
          previousActiveTab !== activeTabId &&
          dirtyIds.includes(previousActiveTab)
        )
          void this.saveFile(previousActiveTab);
        previousActiveTab = activeTabId;
      });
    });

    const saveOnWindowChange = () => {
      if (this.settings.get<string>('editor.autoSave')() !== 'onWindowChange') return;
      if (this.windowSaveTimer) clearTimeout(this.windowSaveTimer);
      this.windowSaveTimer = setTimeout(() => {
        this.windowSaveTimer = undefined;
        void this.saveAll();
      }, 50);
    };
    window.addEventListener('blur', saveOnWindowChange);
    document.addEventListener('visibilitychange', saveOnWindowChange);
    // A renamed or moved file keeps its id, so its model has to follow it to the new path.
    effect(() => {
      const nodes = this.nodes.nodes();
      untracked(() => {
        for (const id of this.editor.modelIds()) {
          const node = nodes[id];
          if (node && 'content' in node) {
            this.editor.moveModel(id, node.path, getMonacoLanguage(node.name));
          }
        }
      });
    });
  }

  // ───────────── open ─────────────

  async openFile(id: string, options: { preview?: boolean; focus?: boolean } = {}): Promise<void> {
    const { preview = false, focus = true } = options;
    if (!this.editor.hasModel(id)) {
      await this.nodes.fetchFileContent(id);
    }
    const alreadyActive = this.tabs.activeTabId() === id;
    // Only arm the skip if the tab will actually change; otherwise the flag would leak.
    if (!focus && !alreadyActive) this.skipFocusFor = id;
    if (preview) this.tabs.openPreviewFile(id);
    else {
      this.tabs.pin(id);
      this.tabs.openFile(id);
      this.focusActiveEditor();
    }
    this.nodes.setActiveNode(id);
    if (focus && alreadyActive) this.focusActiveEditor(); // the show() effect won't re-run
  }

  /** Read once by CodeEditor.show(): true means "don't steal focus for this tab switch". */
  consumeSkipFocus(tabId: string): boolean {
    const skip = this.skipFocusFor === tabId;
    this.skipFocusFor = null;
    return skip;
  }

  focusActiveEditor(): void {
    if (this.tabs.activeTabType() === 'CodeEditor' || this.tabs.activeTabType() === 'DiffEditor')
      this.#focusRequest.update((v) => v + 1);
  }

  /** Opens the file at `path` (loading the folders on the way). Returns its id, or null if it isn't in the workspace. */
  async openPath(
    path: string,
    options: { preview?: boolean; focus?: boolean } = {},
  ): Promise<string | null> {
    const id = await this.nodes.resolveFileId(path);
    if (!id) return null;
    this.nodes.revealInExplorer(id);
    await this.openFile(id, options);
    return id;
  }

  /** Opens a file and selects `text` on `lineNumber` (search results). */
  async openPathAtLine(
    path: string,
    lineNumber: number,
    text?: string,
    col?: number,
  ): Promise<void> {
    const id = await this.openPath(path);
    if (!id) return;
    // The editor shows the file a moment later (the tab is focused, then its model is built): retry for a while.
    for (let i = 0; i < 30; i++) {
      if (text && this.editor.revealText(id, lineNumber, text)) return;
      if (col && this.editor.revealLine(id, lineNumber, col)) return;
      await new Promise((resolve) => requestAnimationFrame(resolve));
    }
  }

  async openStandaloneFiles(): Promise<void> {
    for (const id of await this.nodes.addStandaloneFiles()) await this.openFile(id);
  }

  async submitInlineCreation(
    name: string,
    mode: InlineCreationMode,
    targetFolderId: string | null,
  ): Promise<void> {
    const fileId = await this.nodes.submitInlineCreation(name, mode, targetFolderId);
    if (fileId) this.tabs.openFile(fileId); // brand new and empty: nothing to load
  }

  /** Returns an error message, or null on success. */
  async createPathFromSearch(input: string): Promise<string | null> {
    const { error, fileId } = await this.nodes.createPathFromSearch(input);
    if (error) return error;
    if (fileId) {
      this.nodes.revealInExplorer(fileId);
      await this.openFile(fileId);
    }
    return null;
  }

  // ───────────── save ─────────────

  /** Reads the text from the editor, writes it through the node store, then tells the editor it is on disk. */
  async saveFile(id: string): Promise<boolean> {
    if (this.settings.get<boolean>('editor.formatOnSave')()) {
      try {
        await this.editor.formatModel(id);
      } catch (error) {
        console.warn('Could not format file before saving:', error);
      }
    }
    const content = this.editor.getContent(id);
    if (content === undefined) return true; // never opened in an editor: nothing to save
    try {
      await this.nodes.writeFile(id, content);
    } catch {
      return false; // writeFile reports the error itself
    }
    this.editor.markSaved(id, content); // stays dirty if the user typed during the write
    return true;
  }

  async saveAll(): Promise<boolean> {
    for (const id of this.tabs.dirtyIds()) {
      if (!(await this.saveFile(id))) return false;
    }
    return true;
  }

  // ───────────── close ─────────────

  closeTab(id: string) {
    return this.closeTabs([id]);
  }

  closeAll() {
    return this.closeTabs(this.tabs.openTabs());
  }

  prepareForAppClose(): Promise<boolean> {
    return this.resolveUnsaved([...new Set(this.tabs.dirtyIds())]);
  }

  /** Asks about unsaved changes once for the whole group. Returns false if the user cancelled or a save failed. */
  async closeTabs(tabIds: string[]): Promise<boolean> {
    const closing = new Set(tabIds.map((id) => this.ownerOf(id)));

    // Dirty files that nothing outside the closing tabs would still keep open.
    const atRisk = [...new Set(tabIds.flatMap((id) => this.fileIdsOf(id)))].filter(
      (fileId) =>
        this.tabs.isDirty(fileId) && this.editor.ownersOf(fileId).every((o) => closing.has(o)),
    );

    if (!(await this.resolveUnsaved(atRisk))) return false;

    const activeTab = this.tabs.closeMany(tabIds);
    if (!activeTab) return true;
    this.nodes.setActiveNode(activeTab);
    this.nodes.selectNode(activeTab, 'single');
    return true;
  }

  private async resolveUnsaved(fileIds: string[]): Promise<boolean> {
    if (!fileIds.length) return true;
    const choice =
      fileIds.length === 1
        ? await this.messageService.askSaveDirtyFile(this.nodes.nameOf(fileIds[0]))
        : await this.messageService.askSaveDirtyFiles(fileIds.length);
    if (choice === 'Cancel') return false;
    if (choice === 'Don`t save') {
      fileIds.forEach((id) => this.editor.discardChanges(id));
      return true;
    }
    for (const id of fileIds) if (!(await this.saveFile(id))) return false;
    return true;
  }

  // ───────────── workspace ─────────────

  /** Picks a folder first, so cancelling the picker doesn't close anything. */
  async openFolder(): Promise<void> {
    const path = await this.nodes.pickFolder();
    if (!path) return;
    await this.openProject(path);
  }

  async openProject(path: string): Promise<void> {
    const previousRoot = this.nodes.rootPath();
    if (previousRoot && samePath(previousRoot, path)) return;
    await runIfProjectFree(path, (folder) => this.projectClaim.tryFocusHolder(folder), async () => {
      if (!(await this.workspaceState.prepareProjectSwitch())) return;
      if (!(await this.closeAll())) {
        this.workspaceState.cancelProjectSwitch();
        return;
      }
      await this.nodes.loadFolder(path);
      const openedRoot = this.nodes.rootPath();
      if (!openedRoot || !samePath(openedRoot, path)) {
        if (previousRoot)
          await this.workspaceState.restoreProject(previousRoot, (id) => this.openFile(id));
        else this.workspaceState.cancelProjectSwitch();
        return;
      }
      await this.workspaceState.restoreProject(openedRoot, (id) => this.openFile(id));
    });
  }

  async closeFolder(): Promise<void> {
    if (!this.nodes.rootPath()) return;
    if (!(await this.workspaceState.prepareProjectSwitch())) return;
    if (!(await this.closeAll())) {
      this.workspaceState.cancelProjectSwitch();
      return;
    }
    this.nodes.closeFolder();
  }

  async newWindow(path?: string): Promise<void> {
    await this.projectHistory.openInNewWindow(path);
  }

  /** Refreshing gives every node a new id, so the open tabs would be lost: ask about them first. */
  async refreshExplorer(): Promise<void> {
    if (!(await this.closeAll())) return;
    await this.nodes.refreshExplorer();
  }

  // ───────────── helpers ─────────────

  /** The file ids a tab shows: itself, or the working-file sides of a diff. */
  private fileIdsOf(tabId: string): string[] {
    const diff = this.tabs.diffTabs()[tabId];
    if (!diff) return [tabId];
    return [diff.request.original, diff.request.modified].flatMap((side) =>
      side.kind === 'worktree' ? [side.fileId] : [],
    );
  }

  /** What the editor components register as the model owner for a tab. */
  private ownerOf(tabId: string): string {
    return this.tabs.diffTabs()[tabId] ? tabId : fileTabOwner(tabId);
  }
}
