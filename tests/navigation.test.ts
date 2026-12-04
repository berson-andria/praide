import '@angular/compiler';
import assert from 'node:assert/strict';
import test from 'node:test';
import { NavigationStore, type NavEntry } from '../src/app/core/store/navigation.store';
import { NavigationService } from '../src/app/core/services/navigation/navigation.service';

const entry = (id: string, kind: NavEntry['kind'] = 'open', overrides: Partial<NavEntry> = {}): NavEntry => ({
  id, tabId: 'tab', path: '/file.ts', kind,
  line: kind === 'cursor' ? 12 : null,
  column: kind === 'cursor' ? 3 : null,
  at: 1, superseded: false, ...overrides,
});

test('navigation store appends and updates without a delete method', () => {
  const store = new NavigationStore();
  store.append(entry('a'));
  store.update('a', { path: '/renamed.ts' });
  assert.equal(store.entries()[0].path, '/renamed.ts');
  assert.equal('delete' in store, false);
});

test('navigation store exposes current and trail bounds', () => {
  const store = new NavigationStore();
  store.append(entry('a'));
  store.append(entry('b'));
  store.setTrail(['a', 'b']);
  store.setIndex(1);
  assert.equal(store.current()?.id, 'b');
  assert.equal(store.canBack(), true);
  assert.equal(store.canForward(), false);
});

test('appending after back supersedes dropped entries and trail cap is 50', () => {
  const store = new NavigationStore();
  const nav = Object.create(NavigationService.prototype) as any;
  nav.store = store;
  for (let i = 0; i < 3; i++) {
    store.append(entry(String(i)));
    store.setTrail([...store.trail(), String(i)]);
    store.setIndex(i);
  }
  store.setIndex(0);
  nav.append(entry('new'));
  assert.equal(store.entries().find((x) => x.id === '1')?.superseded, true);
  assert.deepEqual(store.trail(), ['0', 'new']);
  for (let i = 0; i < 60; i++) nav.append(entry(`cap-${i}`));
  assert.equal(store.trail().length, 50);
  assert.equal(store.entries().length, 64);
});

test('cursor record policy distinguishes sources, keyboard jumps and coalescing', async () => {
  const store = new NavigationStore();
  const nav = Object.create(NavigationService.prototype) as any;
  nav.store = store;
  nav.nodes = { nodes: () => ({ tab: { path: '/file.ts', content: '' } }) };
  nav.cursorTimer = undefined;
  nav.cursorPatch = null;
  nav.lastCursor = new Map();
  nav.recordCursor('tab', 12, 2, undefined);
  nav.recordCursor('tab', 12, 2, 'api');
  nav.recordCursor('tab', 12, 2, 'typing');
  assert.equal(store.entries().length, 0);
  nav.recordCursor('tab', 12, 2, 'keyboard');
  assert.equal(store.entries().length, 0);
  nav.recordCursor('tab', 12, 2, 'mouse');
  nav.recordCursor('tab', 13, 4, 'mouse');
  await new Promise((resolve) => setTimeout(resolve, 320));
  assert.equal(store.entries().length, 1);
  assert.equal(store.entries()[0].line, 13);
  nav.recordCursor('tab', 24, 1, 'keyboard');
  assert.equal(store.entries().length, 2);
  nav.recordCursor('tab', 36, 1, 'keyboard');
  assert.equal(store.entries().length, 3);
});

test('cursor coalescing never updates an open entry and navigation suppresses recording', () => {
  const store = new NavigationStore();
  const nav = Object.create(NavigationService.prototype) as any;
  nav.store = store;
  nav.nodes = { nodes: () => ({ tab: { path: '/file.ts', content: '' } }) };
  nav.cursorTimer = undefined;
  nav.cursorPatch = null;
  nav.lastCursor = new Map();
  store.append(entry('open'));
  store.setTrail(['open']);
  store.setIndex(0);
  nav.recordCursor('tab', 20, 2, 'mouse');
  assert.equal(store.entries()[0].kind, 'open');
  assert.equal(store.entries().length, 2);
  store.setNavigating(true);
  nav.recordCursor('tab', 40, 2, 'mouse');
  assert.equal(store.entries().length, 2);
});

function travelHarness(entries: NavEntry[], paths: Set<string>) {
  const store = new NavigationStore();
  entries.forEach((item) => store.append(item));
  store.setTrail(entries.map((item) => item.id));
  store.setIndex(entries.length - 1);
  const calls: string[] = [];
  const nav = Object.create(NavigationService.prototype) as any;
  nav.store = store;
  nav.fs = { pathExists: async (path: string) => paths.has(path) };
  nav.tabs = {
    openedTabs: () => entries.map((item) => ({ id: item.tabId })),
    activate: (id: string) => calls.push(`activate:${id}`),
  };
  nav.editor = { revealPosition: (id: string, line: number, column: number) => {
    calls.push(`reveal:${id}:${line}:${column}`);
    return true;
  } };
  nav.cancelCursorDebounce = () => {};
  nav.commands = { openFile: async (id: string) => calls.push(`open:${id}`) };
  return { nav, store, calls };
}

test('back to an open entry does not reveal; a cursor entry does', async () => {
  const open = entry('open', 'open', { tabId: 'open-tab' });
  const cursor = entry('cursor', 'cursor', { tabId: 'cursor-tab', line: 7, column: 4 });
  const first = travelHarness([open, cursor], new Set([open.path, cursor.path]));
  await first.nav.back();
  assert.equal(first.calls.some((call: string) => call.startsWith('reveal:')), false);

  const later = entry('later', 'open', { tabId: 'later-tab' });
  const second = travelHarness([open, cursor, later], new Set([open.path, cursor.path, later.path]));
  await second.nav.back();
  assert.equal(second.calls.includes('reveal:cursor-tab:7:4'), true);
});

test('back skips entries whose files no longer exist', async () => {
  const valid = entry('valid', 'open', { tabId: 'valid-tab', path: '/valid.ts' });
  const missing = entry('missing', 'open', { tabId: 'missing-tab', path: '/missing.ts' });
  const current = entry('current', 'open', { tabId: 'current-tab', path: '/current.ts' });
  const { nav, store, calls } = travelHarness([valid, missing, current], new Set([valid.path, current.path]));
  await nav.back();
  assert.equal(store.current()?.id, 'valid');
  assert.deepEqual(calls, ['activate:valid-tab']);
});
