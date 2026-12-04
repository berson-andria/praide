import { Injectable, computed, effect, inject, untracked } from '@angular/core';

import { NodeStore } from '../../store/node.store';
import { DiagnosticsService, ProblemInput, Severity } from '../diagnostics.service';
import { OutputService } from '../../../feature/output/output.service';
import {
  LifecycleEvent,
  LogLevel as LspLogLevel,
  LspMonitor,
  ServerLogLine,
  ServerStatus,
} from './lsp-monitor.service';
import type { OutputLevel } from '../../../feature/output/output.model';

/**
 * LSP positions: raw LSP is 0-based, the editor (Monaco) is 1-based.
 * Check one row of your console table against the editor. If the table says 4:10 and the cursor
 * is really at 5:11, set both to 1. If they already match, leave 0.
 */
const LINE_OFFSET = 0;
const COLUMN_OFFSET = 0;

const OWNER_PREFIX = 'lsp:';

export type Tone = 'ok' | 'busy' | 'error' | 'idle';

/**
 * Connects the LSP monitor to the tooling panel. It replaces the console.log effects:
 *   diagnosticsByFile -> Problems      (DiagnosticsService)
 *   events            -> Output        (channel 'lsp')
 *   serverList        -> status bar    (servers / tone / summaryTitle)
 * Inject it once at startup (IdeShell does).
 */
@Injectable({ providedIn: 'root' })
export class LspBridgeService {
  private readonly lsp = inject(LspMonitor);
  private readonly store = inject(NodeStore);
  private readonly diagnostics = inject(DiagnosticsService);
  private readonly output = inject(OutputService);

  readonly servers = computed(() =>
    this.lsp.serverList().map((s) => ({
      id: s.id,
      status: String(s.status),
      message: s.message,
      openDocuments: s.openDocuments,
      exitCode: s.exitCode,
      tone: toneOf(String(s.status)),
    })),
  );

  /** Worst state across servers: error > busy > ok > idle. */
  readonly tone = computed<Tone>(() => {
    const tones = this.servers().map((s) => s.tone);
    return (['error', 'busy', 'ok'] as const).find((t) => tones.includes(t)) ?? 'idle';
  });

  readonly summaryTitle = computed(() =>
    this.servers()
      .map((s) => `${s.id}: ${s.status}${s.message ? ` (${s.message})` : ''}`)
      .join('\n'),
  );

  private lastEvent?: LifecycleEvent;
  private readonly lastLog = new Map<string, ServerLogLine>();

  constructor() {
    // Channels are static; no output.show() call needed here.

    // 1. Diagnostics -> Problems. One bulk update per publishDiagnostics; files that were cleared disappear.
    effect(() => {
      const byFile = this.lsp.diagnosticsByFile();
      const root = this.store.rootPath();

      const entries: Record<string, ProblemInput[]> = {};
      for (const f of Object.values(byFile)) {
        if (f.items.length === 0) continue;
        entries[f.path] = f.items.map((i) => ({
          severity: toSeverity(i.severity),
          message: i.message,
          path: displayPath(f.path, root),
          file: f.path,
          line: i.line + LINE_OFFSET,
          column: i.column + COLUMN_OFFSET,
          source: i.source ?? i.serverId,
          code: toCode(i.code),
        }));
      }
      untracked(() => this.diagnostics.syncOwners(OWNER_PREFIX, entries));
    });

    // 2. Lifecycle events -> Output, stamped with the event's own time.
    effect(() => {
      const events = this.lsp.events();
      const fresh = takeNew(events, this.lastEvent);
      if (fresh.length === 0) return;
      this.lastEvent = events.at(-1);
      untracked(() => {
        for (const e of fresh) {
          const text = `${e.serverId} → ${e.status}${e.message ? `: ${e.message}` : ''}`;
          this.output.append('lsp', lifecycleLevel(e.status), text, e.time);
        }
      });
    });

    // 3. Server stderr and window/logMessage -> Output (the monitor already collects them).
    effect(() => {
      const logs = this.lsp.logs();
      untracked(() => {
        for (const [id, lines] of Object.entries(logs)) {
          const fresh = takeNew(lines, this.lastLog.get(id));
          const last = lines.at(-1);
          if (last) this.lastLog.set(id, last);
          for (const l of fresh)
            this.output.append('lsp', serverLogLevel(l.level), `${id}: ${l.text}`, l.time);
        }
      });
    });
  }

  /** Status bar click: show the Language Servers log. */
  openLog(): void {
    this.output.show('lsp');
  }
}

// ----------------------------------------------------------------------------- mapping helpers
/** Entries newer than `cursor`. A cursor that is gone means the buffer rotated or the server restarted: all of it is new. */
function takeNew<T>(list: readonly T[], cursor: T | undefined): T[] {
  const at = cursor === undefined ? -1 : list.lastIndexOf(cursor);
  return list.slice(at + 1);
}

function lifecycleLevel(status: ServerStatus): OutputLevel {
  return status === 'failed' || status === 'crashed' ? 'error' : 'info';
}

function serverLogLevel(level: LspLogLevel): OutputLevel {
  switch (level) {
    case 'error':
      return 'error';
    case 'warning':
      return 'warn';
    case 'log':
      return 'debug';
    default:
      return 'info'; // stderr and info: servers print routine output on stderr
  }
}

function toSeverity(raw: unknown): Severity {
  if (typeof raw === 'number') return raw === 1 ? 'error' : raw === 2 ? 'warning' : 'info'; // LSP numeric severities
  const s = String(raw ?? '').toLowerCase();
  if (s.startsWith('err')) return 'error';
  if (s.startsWith('warn')) return 'warning';
  return 'info'; // information / hint
}

function toCode(raw: unknown): string | number | undefined {
  if (typeof raw === 'string' || typeof raw === 'number') return raw;
  if (raw && typeof raw === 'object' && 'value' in raw)
    return toCode((raw as { value: unknown }).value);
  return undefined;
}

/** Heuristic on the status text. Replace with a switch over your real status values. */
function toneOf(status: string): Tone {
  const s = status.toLowerCase();
  if (/(error|crash|fail)/.test(s)) return 'error';
  if (/(start|init|load|index|connect|restart|busy)/.test(s)) return 'busy';
  if (/(ready|running|active|ok|idle)/.test(s)) return 'ok';
  return 'idle';
}

/** file:///C:/a/b.ts -> C:/a/b.ts, then relative to the workspace root when it is inside it. */
function displayPath(path: string, root: string | null): string {
  let p = path;
  if (p.startsWith('file://')) {
    try {
      p = decodeURIComponent(new URL(p).pathname).replace(/^\/([A-Za-z]:)/, '$1');
    } catch {
      /* keep the raw string */
    }
  }
  p = p.replace(/\\/g, '/');
  if (root) {
    const r = root.replace(/\\/g, '/').replace(/\/$/, '');
    if (p.toLowerCase().startsWith(r.toLowerCase() + '/')) p = p.slice(r.length + 1);
  }
  return p;
}
