# Output

## 1. Purpose and ownership

The Output panel shows named log channels (Git, Language Servers) in a read-only Monaco view.
Output is Angular-owned, in-memory UI state. It is not project data (CONTEXT rule 1 does not
apply) and it is **never persisted**: nothing is written to settings, workspace state, app data
or the project folder, and every channel starts empty on each launch.

## 2. Data shapes

### Model

Files in `src/app/feature/output/`:

- `output.model.ts`: `OutputLevel` (`trace`, `debug`, `info`, `warn`, `error`), the
  `OUTPUT_CHANNELS` registry (`git` = "Git", `lsp` = "Language Servers"), `OutputEntry`
  (`seq`, `time`, `level`, `message`) and `levelRank`.
- `output.format.ts`: pure formatting. A line is `HH:mm:ss.SSS [level] message`. Continuation
  lines of a multi-line message are indented four spaces so they stay with their entry.
- `output.service.ts`: `OutputService`.
- `output-view.ts`: the Monaco view. `output.ts`: the panel (toolbar and placeholder).

## 3. Rust

None.

## 4. Angular

### Store signals

- `active` (selected channel, default `git`) and `minLevel` (default `info`) are plain signals.
  Neither is persisted.
- `version(channel)` is a signal bumped at most once per animation frame when entries change.
  `epoch(channel)` is bumped immediately by `clear`; a view rebuilds when it changes.

### Store/facade methods

#### OutputService

- `append(channel, level, message, time?)` is the only write path. Empty messages are ignored.
  Each channel is a ring buffer of 5000 entries. `seq` restarts at 1 after `clear`.
- `read(channel, afterSeq?)` returns entries newer than `afterSeq`, oldest first, always current.
- `clear(channel)` empties that channel only. There is no clear-all.

## 5. Flows

#### View

- A standalone read-only Monaco editor on its own in-memory model (`inmemory://praide/output`).
  It is not a file: no tab, no dirty state, not managed by `ModelSourceService`.
- The `praide-log` language is registered in `monaco-languages.ts`; its colors are the `log.*`
  rules in `monaco-theme.ts`. Keep the tokenizer in step with `formatEntry`.
- New entries are appended with model edits, so a text selection survives streaming output.
  Changing channel, level or clearing rebuilds the text.
- Following the end of the log pauses when the user scrolls up and resumes at the bottom. The
  Lock button disables following. The view keeps at most 10,000 lines.
- The level filter applies to the displayed channel: entries below `minLevel` stay in the buffer
  but are not shown.

#### Producers

- **Git** (`GitService`, with helpers in `src/app/feature/git/services/git-output.ts`): every
  command run through `exec` is logged as `git <args> → ok|exit N (ms)`. Polling in `load` is
  `trace`, other reads are `debug`, and changes (`mutate`, clone) are `info`. Failed changes are
  `error`. Changes also show stdout and stderr (clipped to 2000 characters); failed reads show a
  short stderr. URL credentials are redacted, long arguments are clipped, and stdin is never
  logged because it can carry a password. Commands that call `runGitCommand` directly (for
  example `checkIgnored`) are not logged.
- **Language servers** (`LspBridgeService`): lifecycle events (`failed` and `crashed` are
  `error`, the rest `info`) and each server's log lines (`warning` is `warn`, `log` is `debug`,
  `stderr` and `info` are `info`, `error` is `error`, prefixed with the server id). Entries keep  the time the monitor recorded.`LspInstall` also writes install steps (each phase, every quarter of a download, and the result), and `LspPrompt` writes one `warn` line per language per session when no server is installed for it.

#### Adding a channel

Add one entry to `OUTPUT_CHANNELS` and call `append` from the producer. The panel lists
registry entries; nothing else needs to change.

The bottom panel also hosts Terminal, Git Graph, Problems, and Output toolkits; its channel, level, clear, and follow-lock controls are wired in `src/app/layout/panels/bottom-panel/bottom-panel.html:1-130` and `bottom-panel.ts:79-110`.

## 6. Gaps

None.

## 7. Logic in the wrong layer

None.
