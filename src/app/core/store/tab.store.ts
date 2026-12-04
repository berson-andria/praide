import { computed } from '@angular/core';
import { patchState, signalStore, withComputed, withMethods, withState } from '@ngrx/signals';
import { DiffTab, DiffRequest, diffTabId, diffTitle } from '../../feature/editor/features/diff-tab';

export type TabContentType = 'CodeEditor' | 'DiffEditor' | 'Task' | 'Note' | 'Chat';

export interface Tab<T = unknown> {
  id: string;
  type: TabContentType;
  title?: string;
  data?: T;
}

export interface TabState {
  openedTabs: Tab[];
  focusHistory: Tab[];
  diffTabs: Record<string, DiffTab>;
  dirty: Record<string, true>;
  highlightDirty: boolean;
  previewTabId: string | null;
}

const focused = (history: Tab[], tab: Tab): Tab[] => [
  tab,
  ...history.filter((h) => h.id !== tab.id),
];

const without = <T>(record: Record<string, T>, keys: string[]): Record<string, T> => {
  const next = { ...record };
  keys.forEach((key) => delete next[key]);
  return next;
};

const previewSlot = (s: TabState, tab: Tab): Partial<TabState> => {
  const existing = s.openedTabs.find((t) => t.id === tab.id);
  if (existing) return { focusHistory: focused(s.focusHistory, existing) };

  const oldId = s.previewTabId;
  const oldIndex = oldId ? s.openedTabs.findIndex((t) => t.id === oldId) : -1;
  const replace = oldIndex >= 0 && !s.dirty[oldId!];
  return {
    openedTabs: replace
      ? s.openedTabs.map((t, i) => (i === oldIndex ? tab : t))
      : [...s.openedTabs, tab],
    focusHistory: focused(
      replace ? s.focusHistory.filter((h) => h.id !== oldId) : s.focusHistory,
      tab,
    ),
    diffTabs: replace && s.diffTabs[oldId!] ? without(s.diffTabs, [oldId!]) : s.diffTabs,
    previewTabId: tab.id,
  };
};

export const initialTabState: TabState = {
  openedTabs: [],
  focusHistory: [],
  diffTabs: {},
  dirty: {},
  highlightDirty: false,
  previewTabId: null,
};

/**
 * TabStore manages all tabs opened in the main IDE panel (CodeEditor, DiffEditor, Task, Note, Chat).
 * Tracks tab ordering, focus history, active tab, diff metadata, and dirty state synchronously.
 */
export const TabStore = signalStore(
  { providedIn: 'root' },
  withState<TabState>(initialTabState),
  withComputed(({ openedTabs, focusHistory, dirty, highlightDirty, previewTabId }) => ({
    /** Currently active tab object, or null if no tabs are open. */
    activeTab: computed(() => focusHistory()[0] ?? null),
    /** Currently active tab ID, or null if no tabs are open. */
    activeTabId: computed(() => focusHistory()[0]?.id ?? null),
    /** Currently active tab content type, or null if no tabs are open. */
    activeTabType: computed(() => focusHistory()[0]?.type ?? null),
    /** Array of open tab IDs in order */
    openTabs: computed(() => openedTabs().map((t) => t.id)),
    openTabIds: computed(() => openedTabs().map((t) => t.id)),

    dirtyIds: computed(() => Object.keys(dirty())),

    dirtyCount: computed(() => Object.keys(dirty()).length),
    dirtyHighlightActive: computed(() => highlightDirty() && Object.keys(dirty()).length > 0),
    persistableTabs: computed(() => openedTabs().filter((t) => t.id !== previewTabId())),
    persistableFocusHistory: computed(() => focusHistory().filter((t) => t.id !== previewTabId())),
  })),
  withMethods((store) => ({
    isDirty: (id: string) => !!store.dirty()[id],

    setDirty(id: string, dirty: boolean) {
      patchState(store, (s) => {
        if (!!s.dirty[id] === dirty) return {};
        return {
          dirty: dirty ? { ...s.dirty, [id]: true as const } : without(s.dirty, [id]),
          ...(dirty && s.previewTabId === id ? { previewTabId: null } : {}),
        };
      });
    },

    /** Opens a file in the single preview slot, replacing the previous preview in place. */
    openPreviewFile(id: string, title?: string) {
      const tab: Tab = { id, type: 'CodeEditor', ...(title ? { title } : {}) };
      patchState(store, (s) => previewSlot(s, tab));
    },

    /** Opens a diff in the single preview slot (shared with file previews). Returns the diff tab id. */
    openPreviewDiff(request: DiffRequest, title?: string): string {
      const id = diffTabId(request);
      const resolvedTitle = title ?? diffTitle(request);
      const diffTab: DiffTab = { id, title: resolvedTitle, request };
      const tab: Tab = {
        id,
        type: 'DiffEditor',
        title: resolvedTitle,
        data: request.original.path,
      };

      patchState(store, (s) => {
        const slot = previewSlot(s, tab);
        return { ...slot, diffTabs: { ...(slot.diffTabs ?? s.diffTabs), [id]: diffTab } };
      });
      return id;
    },

    pin(id: string) {
      if (store.previewTabId() === id) patchState(store, { previewTabId: null });
    },

    isPreview: (id: string) => store.previewTabId() === id,

    /**
     * Opens a tab or focuses it if already open.
     * Merges updates into existing tab if already present.
     */
    openTab(tab: Tab) {
      patchState(store, (s) => {
        const existingIndex = s.openedTabs.findIndex((t) => t.id === tab.id);
        const resolvedTab = existingIndex >= 0 ? { ...s.openedTabs[existingIndex], ...tab } : tab;
        const openedTabs =
          existingIndex >= 0
            ? s.openedTabs.map((t) => (t.id === tab.id ? resolvedTab : t))
            : [...s.openedTabs, tab];

        return {
          openedTabs,
          focusHistory: focused(s.focusHistory, resolvedTab),
        };
      });
    },

    /** Replaces restored tabs and focus together so opening order cannot select the wrong active tab. */
    setRestoredTabs(openedTabs: Tab[], focusHistory: Tab[], diffTabs: Record<string, DiffTab>) {
      const uniqueTabs: Tab[] = [];
      const tabsById = new Map<string, Tab>();
      for (const tab of openedTabs) {
        if (tabsById.has(tab.id)) continue;
        tabsById.set(tab.id, tab);
        uniqueTabs.push(tab);
      }
      const seen = new Set<string>();
      const history = focusHistory.flatMap((tab) => {
        const restored = tabsById.get(tab.id);
        if (!restored || seen.has(restored.id)) return [];
        seen.add(restored.id);
        return [restored];
      });
      for (const tab of openedTabs) {
        if (!seen.has(tab.id)) history.push(tab);
      }
      patchState(store, { openedTabs: uniqueTabs, focusHistory: history, diffTabs, dirty: {} });
    },

    /** Opens or focuses a file in Monaco CodeEditor. */
    openCodeEditor(id: string, title?: string) {
      this.openTab({ id, type: 'CodeEditor', ...(title ? { title } : {}) });
    },

    /** Alias for openCodeEditor. */
    openFile(id: string, title?: string) {
      this.openCodeEditor(id, title);
    },

    /** Opens (or focuses, if already open) a diff editor tab. Returns the diff tab id. */
    openDiff(request: DiffRequest, title?: string): string {
      const id = diffTabId(request);
      const resolvedTitle = title ?? diffTitle(request);
      const diffTab: DiffTab = { id, title: resolvedTitle, request };
      const tab: Tab = {
        id,
        type: 'DiffEditor',
        title: resolvedTitle,
        data: request.original.path,
      };

      patchState(store, (s) => {
        const existingIndex = s.openedTabs.findIndex((t) => t.id === id);
        const resolvedTab = existingIndex >= 0 ? { ...s.openedTabs[existingIndex], ...tab } : tab;
        const openedTabs =
          existingIndex >= 0
            ? s.openedTabs.map((t) => (t.id === id ? resolvedTab : t))
            : [...s.openedTabs, tab];

        return {
          diffTabs: { ...s.diffTabs, [id]: diffTab },
          openedTabs,
          focusHistory: focused(s.focusHistory, resolvedTab),
        };
      });

      return id;
    },

    /** Alias for openDiff. */
    openDiffEditor(request: DiffRequest, title?: string): string {
      return this.openDiff(request, title);
    },

    /** Opens or focuses a Task view tab. Returns the task tab id. */
    openTask(id: string, title: string, data?: unknown): string {
      this.openTab({ id, type: 'Task', title, ...(data !== undefined ? { data } : {}) });
      return id;
    },

    /** Opens or focuses a Note view tab. Returns the note tab id. */
    openNote(id: string, title: string, data?: unknown): string {
      this.openTab({ id, type: 'Note', title, ...(data !== undefined ? { data } : {}) });
      return id;
    },

    /** Opens or focuses a Chat view tab. Returns the chat tab id. */
    openChat(id: string, title: string, data?: unknown): string {
      this.openTab({
        id,
        type: 'Chat',
        title,
        ...(data !== undefined ? { data } : {}),
      });
      return id;
    },

    /** Focuses an already opened tab by ID. */
    activate(id: string) {
      const tab = store.openedTabs().find((t) => t.id === id);
      if (!tab) return;
      patchState(store, (s) => ({ focusHistory: focused(s.focusHistory, tab) }));
    },

    /** Focuses an already opened tab. */
    activateTab(tab: Tab) {
      this.activate(tab.id);
    },

    /** Updates properties of an existing open tab (e.g. title or data). */
    updateTab(id: string, updates: Partial<Omit<Tab, 'id'>>) {
      patchState(store, (s) => {
        const updateFn = (t: Tab) => (t.id === id ? { ...t, ...updates } : t);
        return {
          openedTabs: s.openedTabs.map(updateFn),
          focusHistory: s.focusHistory.map(updateFn),
        };
      });
    },

    /** Closes a single tab by ID. Returns the newly active tab ID or null. */
    closeTab(id: string): string | null {
      return this.closeMany([id]);
    },

    /** Closes multiple tabs by ID. Returns the newly active tab ID or null. */
    closeMany(ids: string[]): string | null {
      if (!ids.length) return store.activeTabId();
      const gone = new Set(ids);
      const newTabs = store.openedTabs().filter((t) => !gone.has(t.id));
      const newHistory = store.focusHistory().filter((t) => !gone.has(t.id));
      const diffTabs = without({ ...store.diffTabs() }, ids);

      patchState(store, {
        openedTabs: newTabs,
        focusHistory: newHistory,
        diffTabs,
        ...(gone.has(store.previewTabId() ?? '') ? { previewTabId: null } : {}),
      });

      return newHistory[0]?.id ?? null;
    },

    /** Closes all open tabs except the specified one. Returns the active tab ID. */
    closeOthers(id: string): string | null {
      const toClose = store
        .openedTabs()
        .filter((t) => t.id !== id)
        .map((t) => t.id);
      return this.closeMany(toClose);
    },

    /** Closes all tabs to the right of the given tab ID. Returns the active tab ID. */
    closeTabsToRight(id: string): string | null {
      const tabs = store.openedTabs();
      const index = tabs.findIndex((t) => t.id === id);
      if (index === -1 || index === tabs.length - 1) return store.activeTabId();
      const toClose = tabs.slice(index + 1).map((t) => t.id);
      return this.closeMany(toClose);
    },

    /** Closes all open tabs. */
    closeAll() {
      patchState(store, { openedTabs: [], diffTabs: {}, focusHistory: [] });
    },

    /** Reorders tabs in the tab strip by index. */
    reorder(from: number, to: number) {
      patchState(store, (s) => {
        const last = s.openedTabs.length - 1;
        if (from === to || from < 0 || to < 0 || from > last || to > last) return {};
        const tabs = [...s.openedTabs];
        const [moved] = tabs.splice(from, 1);
        tabs.splice(to, 0, moved);
        return { openedTabs: tabs };
      });
    },

    /** Returns whether a given tab ID is a diff tab. */
    isDiffTab(id: string): boolean {
      return (
        store.openedTabs().some((t) => t.id === id && t.type === 'DiffEditor') ||
        !!store.diffTabs()[id]
      );
    },

    /** Look up a tab by its ID. */
    getTab(id: string): Tab | undefined {
      return store.openedTabs().find((t) => t.id === id);
    },

    /** Checks whether a tab with the specified ID is currently open. */
    isOpen(id: string): boolean {
      return store.openedTabs().some((t) => t.id === id);
    },

    /** Returns all open tabs matching the specified type. */
    getTabsByType(type: TabContentType): Tab[] {
      return store.openedTabs().filter((t) => t.type === type);
    },

    /** Cycles the active tab forward (+1) or backward (-1). */
    cycleTab(direction: 1 | -1) {
      const tabs = store.openedTabs();
      if (tabs.length < 2) return;
      const currentId = store.activeTabId();
      const current = tabs.findIndex((t) => t.id === currentId);
      const nextIndex = (current + direction + tabs.length) % tabs.length;
      this.activate(tabs[nextIndex].id);
    },

    /** Switches to the next tab in the tab-bar. */
    nextTab() {
      this.cycleTab(1);
    },

    previousTab() {
      this.cycleTab(-1);
    },
    // withMethods
    setHighlightDirty(value: boolean) {
      patchState(store, { highlightDirty: value });
    },
    toggleHighlightDirty() {
      patchState(store, (s) => ({ highlightDirty: !s.highlightDirty }));
    },
  })),
);
