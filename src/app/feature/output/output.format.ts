import type { OutputEntry } from './output.model';

/**
 * Formats a Unix-epoch millisecond timestamp as a local-time string.
 * Output: 'HH:mm:ss.SSS' (24-hour, zero-padded).
 * Pure function; no Angular imports.
 */
export function formatTime(ms: number): string {
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  const sss = String(d.getMilliseconds()).padStart(3, '0');
  return `${hh}:${mm}:${ss}.${sss}`;
}

/**
 * Formats an OutputEntry as a human-readable log line.
 *
 * Format: `${time} [${level}] ${firstLine}`
 * Additional lines of a multi-line message are prefixed with four spaces so
 * they stay visually attached to their entry. `\r\n` is normalised to `\n`.
 */
export function formatEntry(e: OutputEntry): string {
  const time = formatTime(e.time);
  const normalised = e.message.replace(/\r\n/g, '\n');
  const lines = normalised.split('\n');
  const first = `${time} [${e.level}] ${lines[0]}`;
  if (lines.length === 1) return first;
  const rest = lines
    .slice(1)
    .map((l) => `    ${l}`)
    .join('\n');
  return `${first}\n${rest}`;
}
