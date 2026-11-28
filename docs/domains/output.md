# Output

Covers `src/app/feature/output/`.

## Overview

The Output panel provides an in-IDE log view for tooling channels (Git operations,
Language Server lifecycle events, and future producers). Logs are **ephemeral
Angular-owned UI state** — they are never persisted to disk, localStorage,
sessionStorage, PersistenceService, workspace-state, or any Tauri store.

## Channels

Channels are defined once in `output.model.ts`:

```ts
export const OUTPUT_CHANNELS: readonly { id: OutputChannelId; label: string }[] = [
  { id: 'git', label: 'Git' },
  { id: 'lsp', label: 'Language Servers' },
];
```

**To add a channel:** add one entry to `OUTPUT_CHANNELS` and add the new id to
the `OutputChannelId` union. That is the only required change.

> [!IMPORTANT]
> Do NOT persist channel data. Output logs are transient process state.

## Level model

```
trace < debug < info < warn < error
```

Defined in `OUTPUT_LEVELS` (ordered array). `levelRank(l)` returns the numeric
index for comparison. `LogLevel` from `lsp-monitor.service.ts` is a separate
type for LSP-protocol log levels and must not be confused with `OutputLevel`.

## Line format

```
HH:mm:ss.SSS [level] first line of message
    second line
    third line
```

- Local time, 24-hour, millisecond precision.
- Continuation lines (multi-line messages) are prefixed with 4 spaces.
- `\r\n` is normalised to `\n` before formatting.

Implemented in `output.format.ts` as pure functions with no Angular imports.

## API

### `OutputService` (`output.service.ts`)

| Member | Description |
|---|---|
| `append(channel, level, message, time?)` | The ONLY write path. Empty messages ignored. `time` defaults to `Date.now()`. |
| `read(channel, afterSeq = 0)` | Returns entries with `seq > afterSeq`, oldest first. Synchronous. |
| `version(channel)` | Signal bumped at most once per animation frame when entries are added. |
| `epoch(channel)` | Signal bumped immediately on `clear()`. Views rebuild when this changes. |
| `clear(channel)` | Clears ONLY the named channel. No clear-all exists anywhere. |
| `active` | `WritableSignal<OutputChannelId>` — currently selected channel (default `'git'`). |
| `minLevel` | `WritableSignal<OutputLevel>` — minimum level shown (default `'info'`). |
| `show(channel)` | Sets `active`. |
| `activeText` | Computed compat string for the current panel (removed in slice 2). |

### Ring buffer

Each channel holds at most **5 000** entries. Older entries are evicted when the
cap is exceeded. `seq` is monotonically increasing per channel and resets to 0
on `clear()`.

### No persistence

> [!CAUTION]
> Never add `localStorage`, `sessionStorage`, `PersistenceService`, workspace-state,
> or any Tauri store writes to this module. Output logs are transient.

## Producers

| Producer | Channel | Status |
|---|---|---|
| `LspBridgeService` | `lsp` | Active |
| Git service | `git` | Slice 2–4, in progress |

## Consumers / views

| Consumer | Status |
|---|---|
| `OutputPanel` (`output.ts`) | Active (uses `activeText` compat signal — slice 2 replaces it) |
| Channel selector, level filter | Slice 2, in progress |
| Virtual-scroll log view | Slice 3–4, in progress |

## How to add a channel

1. Add `{ id: 'myChannel', label: 'My Channel' }` to `OUTPUT_CHANNELS` in `output.model.ts`.
2. Add `'myChannel'` to the `OutputChannelId` union.
3. Inject `OutputService` in the producer and call `append('myChannel', level, message)`.
4. Update this document.
