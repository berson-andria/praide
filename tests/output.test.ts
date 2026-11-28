import '@angular/compiler';
import { Injector, runInInjectionContext } from '@angular/core';
import assert from 'node:assert/strict';
import test from 'node:test';

import { formatEntry, formatTime } from '../src/app/feature/output/output.format';
import { OutputService } from '../src/app/feature/output/output.service';
import { OUTPUT_LEVELS, levelRank } from '../src/app/feature/output/output.model';

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function makeService(): OutputService {
  const injector = Injector.create({ providers: [] });
  return runInInjectionContext(injector, () => new OutputService());
}

// ---------------------------------------------------------------------------
// formatTime
// ---------------------------------------------------------------------------

test('formatTime produces HH:mm:ss.SSS format', () => {
  const d = new Date(2024, 0, 1, 9, 5, 7, 42);
  const result = formatTime(d.getTime());
  assert.match(result, /^\d{2}:\d{2}:\d{2}\.\d{3}$/);
  assert.equal(result.slice(6, 8), '07');
  assert.equal(result.slice(9), '042');
});

// ---------------------------------------------------------------------------
// formatEntry – single-line
// ---------------------------------------------------------------------------

test('formatEntry produces "HH:mm:ss.SSS [level] message" for a single line', () => {
  const e = { seq: 1, time: new Date(2024, 0, 1, 10, 0, 0, 0).getTime(), level: 'info' as const, message: 'hello' };
  const out = formatEntry(e);
  assert.match(out, /^\d{2}:\d{2}:\d{2}\.\d{3} \[info\] hello$/);
});

// ---------------------------------------------------------------------------
// formatEntry – multi-line indentation
// ---------------------------------------------------------------------------

test('formatEntry prefixes continuation lines with 4 spaces', () => {
  const e = { seq: 1, time: Date.now(), level: 'warn' as const, message: 'line1\nline2\nline3' };
  const lines = formatEntry(e).split('\n');
  assert.equal(lines.length, 3);
  assert.match(lines[0], /^\d{2}:\d{2}:\d{2}\.\d{3} \[warn\] line1$/);
  assert.equal(lines[1], '    line2');
  assert.equal(lines[2], '    line3');
});

test('formatEntry normalises \\r\\n to \\n', () => {
  const e = { seq: 1, time: Date.now(), level: 'info' as const, message: 'a\r\nb\r\nc' };
  const lines = formatEntry(e).split('\n');
  assert.equal(lines.length, 3);
  assert.equal(lines[1], '    b');
  assert.equal(lines[2], '    c');
});

// ---------------------------------------------------------------------------
// levelRank
// ---------------------------------------------------------------------------

test('levelRank returns strictly increasing values in OUTPUT_LEVELS order', () => {
  for (let i = 0; i < OUTPUT_LEVELS.length - 1; i++) {
    assert.ok(levelRank(OUTPUT_LEVELS[i]) < levelRank(OUTPUT_LEVELS[i + 1]));
  }
});

// ---------------------------------------------------------------------------
// OutputService – append / read / seq
// ---------------------------------------------------------------------------

test('append ignores empty messages', () => {
  const svc = makeService();
  svc.append('git', 'info', '');
  assert.equal(svc.read('git').length, 0);
});

test('seq is monotonically increasing per channel', () => {
  const svc = makeService();
  svc.append('git', 'info', 'a');
  svc.append('git', 'info', 'b');
  svc.append('git', 'info', 'c');
  const entries = svc.read('git');
  assert.equal(entries[0].seq, 1);
  assert.equal(entries[1].seq, 2);
  assert.equal(entries[2].seq, 3);
});

test('seq resets to 0 on clear then increments from 1', () => {
  const svc = makeService();
  svc.append('git', 'info', 'a');
  svc.clear('git');
  svc.append('git', 'info', 'b');
  const entries = svc.read('git');
  assert.equal(entries.length, 1);
  assert.equal(entries[0].seq, 1);
});

test('read(channel, afterSeq) returns only entries with seq > afterSeq', () => {
  const svc = makeService();
  svc.append('git', 'info', 'a'); // seq 1
  svc.append('git', 'info', 'b'); // seq 2
  svc.append('git', 'info', 'c'); // seq 3

  const after1 = svc.read('git', 1);
  assert.equal(after1.length, 2);
  assert.equal(after1[0].seq, 2);
  assert.equal(after1[1].seq, 3);

  const after2 = svc.read('git', 2);
  assert.equal(after2.length, 1);
  assert.equal(after2[0].seq, 3);

  const afterAll = svc.read('git', 3);
  assert.equal(afterAll.length, 0);
});

test('read returns entries oldest first', () => {
  const svc = makeService();
  svc.append('git', 'info', 'first');
  svc.append('git', 'info', 'second');
  const entries = svc.read('git');
  assert.equal(entries[0].message, 'first');
  assert.equal(entries[1].message, 'second');
});

// ---------------------------------------------------------------------------
// OutputService – ring buffer cap (5000)
// ---------------------------------------------------------------------------

test('ring buffer caps at 5000 entries', () => {
  const svc = makeService();
  for (let i = 0; i < 5100; i++) {
    svc.append('git', 'info', `msg-${i}`);
  }
  const entries = svc.read('git');
  assert.equal(entries.length, 5000);
  assert.equal(entries[0].message, 'msg-100');
  assert.equal(entries.at(-1)!.message, 'msg-5099');
});

// ---------------------------------------------------------------------------
// OutputService – clear isolates channels
// ---------------------------------------------------------------------------

test('clear(channel) affects only that channel and bumps its epoch', () => {
  const svc = makeService();
  svc.append('git', 'info', 'git-entry');
  svc.append('lsp', 'info', 'lsp-entry');

  const gitEpochBefore = svc.epoch('git')();
  const lspEpochBefore = svc.epoch('lsp')();

  svc.clear('git');

  assert.equal(svc.read('git').length, 0, 'git channel should be empty after clear');
  assert.equal(svc.read('lsp').length, 1, 'lsp channel should be unaffected');
  assert.ok(svc.epoch('git')() > gitEpochBefore, 'git epoch should be bumped');
  assert.equal(svc.epoch('lsp')(), lspEpochBefore, 'lsp epoch should not change');
});

test('clear does not affect the other channel seq counter', () => {
  const svc = makeService();
  svc.append('lsp', 'info', 'a');
  svc.append('lsp', 'info', 'b');
  svc.clear('git');
  const lspEntries = svc.read('lsp');
  assert.equal(lspEntries[0].seq, 1);
  assert.equal(lspEntries[1].seq, 2);
});

// ---------------------------------------------------------------------------
// OutputService – minLevel filtering in activeText
// ---------------------------------------------------------------------------

test('activeText filters by minLevel', () => {
  const svc = makeService();
  svc.active.set('git');
  svc.minLevel.set('warn');

  svc.append('git', 'debug', 'debug message');
  svc.append('git', 'info', 'info message');
  svc.append('git', 'warn', 'warn message');
  svc.append('git', 'error', 'error message');

  const text = svc.activeText();
  assert.ok(!text.includes('debug message'), 'debug should be filtered out');
  assert.ok(!text.includes('info message'), 'info should be filtered out');
  assert.ok(text.includes('warn message'), 'warn should appear');
  assert.ok(text.includes('error message'), 'error should appear');
});

test('activeText is empty when no entries pass the minLevel filter', () => {
  const svc = makeService();
  svc.active.set('git');
  svc.minLevel.set('error');
  svc.append('git', 'info', 'some info');
  assert.equal(svc.activeText(), '');
});

// ---------------------------------------------------------------------------
// OutputService – version signal
// ---------------------------------------------------------------------------

test('version signal is bumped synchronously in test environment (Node rAF fallback)', () => {
  const svc = makeService();
  const before = svc.version('git')();
  svc.append('git', 'info', 'hello');
  const after = svc.version('git')();
  assert.ok(after > before);
});

// ---------------------------------------------------------------------------
// OutputService – active / show
// ---------------------------------------------------------------------------

test('show sets the active channel', () => {
  const svc = makeService();
  svc.show('lsp');
  assert.equal(svc.active(), 'lsp');
});
