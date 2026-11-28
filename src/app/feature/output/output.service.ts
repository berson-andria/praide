import { Injectable, Signal, WritableSignal, computed, signal } from '@angular/core';
import { formatEntry } from './output.format';
import { OUTPUT_CHANNELS, OutputChannelId, OutputEntry, OutputLevel, levelRank } from './output.model';

const MAX_ENTRIES = 5000;

interface Channel {
  entries: OutputEntry[];
  seq: number;
  /** Bumped at most once per animation frame when entries change. */
  version: WritableSignal<number>;
  /** Bumped immediately on clear(). */
  epoch: WritableSignal<number>;
  scheduled: boolean;
}

function makeChannel(): Channel {
  return { entries: [], seq: 0, version: signal(0), epoch: signal(0), scheduled: false };
}

/**
 * Output channels for in-IDE log display. Angular-owned, in-memory only.
 * NEVER persisted: no localStorage, no PersistenceService, no Tauri store, no file writes.
 *
 * Channels are static (defined in output.model.ts). Adding a channel = one entry in OUTPUT_CHANNELS.
 * The only write path is append(); reads are synchronous via read().
 * version(channel) is bumped at most once per animation frame; epoch(channel) is bumped immediately on clear().
 */
@Injectable({ providedIn: 'root' })
export class OutputService {
  private readonly channels = new Map<OutputChannelId, Channel>(
    OUTPUT_CHANNELS.map(({ id }) => [id, makeChannel()]),
  );

  /** Currently selected channel. */
  readonly active: WritableSignal<OutputChannelId> = signal<OutputChannelId>('git');

  /** Minimum level shown in the active panel. */
  readonly minLevel: WritableSignal<OutputLevel> = signal<OutputLevel>('info');

  /**
   * Temporary compat signal for the existing OutputPanel template.
   * Slice 2 removes this.
   */
  readonly activeText = computed(() => {
    const ch = this.channelOf(this.active());
    ch.version(); // reactive dependency
    const minRank = levelRank(this.minLevel());
    return ch.entries
      .filter((e) => levelRank(e.level) >= minRank)
      .map((e) => formatEntry(e))
      .join('\n');
  });

  /**
   * The ONLY write path. Appends a new entry.
   * Empty messages are ignored. seq is monotonically increasing per channel.
   * @param time defaults to Date.now()
   */
  append(channel: OutputChannelId, level: OutputLevel, message: string, time = Date.now()): void {
    if (!message) return;
    const ch = this.channelOf(channel);
    ch.seq += 1;
    const entry: OutputEntry = { seq: ch.seq, time, level, message };
    ch.entries.push(entry);
    if (ch.entries.length > MAX_ENTRIES) {
      ch.entries.splice(0, ch.entries.length - MAX_ENTRIES);
    }
    this.scheduleVersionBump(ch);
  }

  /**
   * Returns entries with seq > afterSeq, oldest first.
   * Synchronous and always current.
   */
  read(channel: OutputChannelId, afterSeq = 0): readonly OutputEntry[] {
    const ch = this.channelOf(channel);
    if (afterSeq === 0) return ch.entries.slice();
    // entries are stored in seq order; binary search for the cutoff
    const start = ch.entries.findIndex((e) => e.seq > afterSeq);
    return start < 0 ? [] : ch.entries.slice(start);
  }

  /**
   * Signal bumped at most once per animation frame when entries are added.
   * Use to react to new content without re-rendering on every append.
   */
  version(channel: OutputChannelId): Signal<number> {
    return this.channelOf(channel).version.asReadonly();
  }

  /**
   * Signal bumped immediately when clear() is called on this channel.
   * A view should rebuild when this changes.
   */
  epoch(channel: OutputChannelId): Signal<number> {
    return this.channelOf(channel).epoch.asReadonly();
  }

  /** Clears ONLY the specified channel; bumps epoch immediately. */
  clear(channel: OutputChannelId): void {
    const ch = this.channelOf(channel);
    ch.entries.length = 0;
    ch.seq = 0;
    ch.epoch.update((v) => v + 1);
    ch.version.update((v) => v + 1);
  }

  /** Switches the active channel. */
  show(channel: OutputChannelId): void {
    this.active.set(channel);
  }

  // -------------------------------------------------------------------------

  private channelOf(id: OutputChannelId): Channel {
    // All valid ids are pre-populated; this should never be missing.
    return this.channels.get(id)!;
  }

  private scheduleVersionBump(ch: Channel): void {
    if (ch.scheduled) return;
    ch.scheduled = true;
    // Guard against Node.js test environments where requestAnimationFrame is absent.
    if (typeof requestAnimationFrame === 'function') {
      requestAnimationFrame(() => {
        ch.scheduled = false;
        ch.version.update((v) => v + 1);
      });
    } else {
      // Synchronous fallback for test environments (Node.js / jsdom without rAF).
      ch.scheduled = false;
      ch.version.update((v) => v + 1);
    }
  }
}
