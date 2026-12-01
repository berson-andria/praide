import { effect, inject, Injectable, untracked } from '@angular/core';
import { FileSystemService } from '../file-system/file-system.service';
import { NavigationStore, NavEntry } from '../../store/navigation.store';
import { NodeStore } from '../../store/node.store';
import { TabContentType, TabStore } from '../../store/tab.store';
import { EditorService } from '../../../feature/editor/services/editor.service';
import { EditorCommands } from '../../../feature/editor/editor.commands';

const NEAR_LINES = 10;
const TRAIL_CAP = 50;
const CURSOR_DEBOUNCE_MS = 300;
const REVEAL_TIMEOUT_MS = 2000;

@Injectable({ providedIn: 'root' })
export class NavigationService {
  private readonly store = inject(NavigationStore);
  private readonly tabs = inject(TabStore);
  private readonly nodes = inject(NodeStore);
  private readonly editor = inject(EditorService);
  private readonly commands = inject(EditorCommands);
  private readonly fs = inject(FileSystemService);
  private cursorTimer?: ReturnType<typeof setTimeout>;
  private cursorPatch: { id: string; line: number; column: number } | null = null;
  private readonly lastCursor = new Map<string, number>();
  private lastActiveId: string | null = null;

  /** True when there is an earlier entry to go back to. */
  readonly canBack = this.store.canBack;
  /** True when there is a later entry to go forward to. */
  readonly canForward = this.store.canForward;

  constructor() {
    // Effects run later, during change detection. Track only what should re-run them and do
    // the reads and writes of everything else untracked.
    effect(() => {
      const id = this.tabs.activeTabId();
      const type = this.tabs.activeTab()?.type ?? null;
      untracked(() => this.onActiveTab(id, type));
    });

    effect(() => {
      this.nodes.nodes(); // tracked: re-run when nodes change
      untracked(() => this.syncPaths());
    });

    // Mouse side buttons: 3 = back, 4 = forward. Capture phase, so Monaco cannot swallow them, and
    // preventDefault on every phase so the webview does not run its own (empty) page history.
    const onSideButton = (event: MouseEvent) => {
      if (event.button !== 3 && event.button !== 4) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.type !== 'mouseup') return;
      void (event.button === 3 ? this.back() : this.forward());
    };
    for (const type of ['mousedown', 'mouseup', 'auxclick'] as const) {
      window.addEventListener(type, onSideButton, { capture: true });
    }
  }

  recordCursor(tabId: string, line: number, column: number, source?: string): void {
    if (!source || this.store.navigating() || (source !== 'mouse' && source !== 'keyboard')) return;
    if (source === 'keyboard') {
      const last = this.lastCursor.get(tabId);
      if (last === undefined || Math.abs(line - last) <= NEAR_LINES) return;
    }
    this.lastCursor.set(tabId, line);
    const path = this.nodes.nodes()[tabId]?.path;
    if (!path) return;

    const current = this.store.current();
    if (current?.kind === 'cursor' && current.tabId === tabId && current.line !== null) {
      // Compare with the position still waiting in the debounce, not the stale stored one.
      const pending = this.cursorPatch?.id === current.id ? this.cursorPatch : null;
      if (Math.abs(line - (pending?.line ?? current.line)) <= NEAR_LINES) {
        this.cursorPatch = { id: current.id, line, column };
        if (this.cursorTimer) clearTimeout(this.cursorTimer);
        this.cursorTimer = setTimeout(() => this.flushCursor(), CURSOR_DEBOUNCE_MS);
        return;
      }
    }
    this.flushCursor();
    this.append({
      id: crypto.randomUUID(),
      tabId,
      path,
      kind: 'cursor',
      line,
      column,
      at: Date.now(),
      superseded: false,
    });
  }

  async back(): Promise<void> {
    await this.travel(-1);
  }

  async forward(): Promise<void> {
    await this.travel(1);
  }

  private onActiveTab(id: string | null, type: TabContentType | null): void {
    if (id === this.lastActiveId) return;
    this.lastActiveId = id;
    if (!id || type !== 'CodeEditor' || this.store.navigating()) return;
    const node = this.nodes.nodes()[id];
    if (!node || !('content' in node)) return;
    this.flushCursor();
    this.append({
      id: crypto.randomUUID(),
      tabId: id,
      path: node.path,
      kind: 'open',
      line: null,
      column: null,
      at: Date.now(),
      superseded: false,
    });
  }

  private syncPaths(): void {
    const nodes = this.nodes.nodes();
    for (const entry of this.store.entries()) {
      const node = nodes[entry.tabId];
      if (node && 'content' in node && node.path !== entry.path) {
        this.store.update(entry.id, { path: node.path });
      }
    }
  }

  private append(entry: NavEntry): void {
    const trail = [...this.store.trail()];
    // Navigating after going back drops the forward part of the trail (the entries stay in the log).
    for (const id of trail.splice(this.store.index() + 1)) {
      this.store.update(id, { superseded: true });
    }
    this.store.append(entry);
    trail.push(entry.id);
    if (trail.length > TRAIL_CAP) trail.splice(0, trail.length - TRAIL_CAP);
    this.store.setTrail(trail);
    this.store.setIndex(trail.length - 1);
  }

  private async travel(direction: -1 | 1): Promise<void> {
    if (this.store.navigating()) return;
    this.flushCursor();
    this.store.setNavigating(true);
    try {
      const trail = this.store.trail();
      for (
        let target = this.store.index() + direction;
        target >= 0 && target < trail.length;
        target += direction
      ) {
        const entry = this.store.entries().find((item) => item.id === trail[target]);
        if (!entry || entry.superseded || !(await this.fs.pathExists(entry.path))) continue;
        this.store.setIndex(target);
        await this.show(entry);
        return;
      }
    } finally {
      this.store.setNavigating(false);
    }
  }

  private async show(entry: NavEntry): Promise<void> {
    const tab = this.tabs.openedTabs().find((item) => item.id === entry.tabId);
    if (tab) this.tabs.openTab(tab);
    else await this.commands.openFile(entry.tabId, { preview: true, focus: false });
    // The active-tab effect runs later, after navigating is false again. Record the active id now
    // so that effect sees no change and does not log this jump as a new entry.
    this.lastActiveId = this.tabs.activeTabId();

    if (entry.kind !== 'cursor' || entry.line === null || entry.column === null) return;
    this.lastCursor.set(entry.tabId, entry.line);
    const until = Date.now() + REVEAL_TIMEOUT_MS;
    while (Date.now() < until) {
      if (this.editor.revealPosition(entry.tabId, entry.line, entry.column)) return;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
  }

  /** Applies the waiting cursor update now, so the last click is never lost. */
  private flushCursor(): void {
    if (this.cursorTimer) clearTimeout(this.cursorTimer);
    this.cursorTimer = undefined;
    const patch = this.cursorPatch;
    this.cursorPatch = null;
    if (patch) {
      this.store.update(patch.id, { line: patch.line, column: patch.column, at: Date.now() });
    }
  }
}
