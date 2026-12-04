/** Verbosity levels, ordered from lowest to highest. */
export type OutputLevel = 'trace' | 'debug' | 'info' | 'warn' | 'error';

/** All levels in ascending order (lowest first). */
export const OUTPUT_LEVELS: readonly OutputLevel[] = ['trace', 'debug', 'info', 'warn', 'error'];

/** Well-known channel identifiers. Adding a channel = one entry in OUTPUT_CHANNELS. */
export type OutputChannelId = 'git' | 'lsp' | 'updates';

/** Static channel registry. The UI iterates this; callers use the id directly. */
export const OUTPUT_CHANNELS: readonly { id: OutputChannelId; label: string }[] = [
  { id: 'git', label: 'Git' },
  { id: 'lsp', label: 'Language Servers' },
  { id: 'updates', label: 'Updates' },
];

/** A single log entry stored in an output channel. */
export interface OutputEntry {
  /** Monotonically increasing counter per channel; starts at 1. */
  seq: number;
  /** Unix epoch milliseconds (Date.now() at append time). */
  time: number;
  level: OutputLevel;
  message: string;
}

/** Returns a numeric rank for a level so levels can be compared (lower rank = less verbose). */
export function levelRank(l: OutputLevel): number {
  return OUTPUT_LEVELS.indexOf(l);
}
