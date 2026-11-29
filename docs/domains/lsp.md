# LSP

## 1. Purpose and ownership

The LSP bridge lets Monaco use external language servers. Rust owns the registry of known
servers (`servers.json`), the detection of what can run on this machine, and process and stdio
transport: it spawns and kills servers and frames JSON-RPC. Angular owns server selection (the
user's choices are settings), JSON-RPC sessions, Monaco providers, and UI-facing diagnostics and
log state. Rust does not parse JSON-RPC; Angular does.
[Rust bridge](../../src-tauri/src/commands/lsp.rs),
[registry](../../src-tauri/src/services/lsp/registry.rs),
[detection](../../src-tauri/src/services/lsp/detect.rs),
[manager](../../src/app/core/services/lsp/lsp-manager.service.ts),
[client](../../src/app/core/services/lsp/lsp-client.ts)

## 2. Data shapes

| Rust | TypeScript | Difference |
|---|---|---|
| `LspEvent` enum: `{ event: "message", data: String }`, `{ event: "stderr", data: String }`, or `{ event: "exit", data: i32 \| null }` (`#[serde(rename_all = "camelCase")]`) | `LspEvent` union with the same three discriminated shapes | Names match; Rust `i32` maps to `number \| null`. [Rust](../../src-tauri/src/commands/lsp.rs), [TypeScript](../../src/app/core/services/lsp/lsp-client.ts) |
| `LspHandle`: `stdin: Arc<Mutex<ChildStdin>>`, optional oneshot kill sender | internal to `LspClient`: `serverId`, send chain, pending requests, document and capability maps | Rust state is process handles; TypeScript state is an LSP session. |
| `LspState`: ID -> `LspHandle` | No equivalent | Managed by Tauri. |
| `ServerDef` (`registry.rs`): `id`, `name`, `languages`, `priority`, `command`, `args`, optional `verifyArgs`, `installHint`, optional `homepage`. Read from `servers.json`; unknown fields are rejected. | No TypeScript type | Not sent as is; `verifyArgs` stays in Rust. |
| `LspServerInfo` (`commands/lsp.rs`): `id`, `name`, `languages`, `priority`, `command`, `args`, `installHint`, `homepage`, `availability` (camelCase) | `LspServerInfo` in [lsp.registry.service.ts](../../src/app/core/services/lsp/lsp.registry.service.ts) | Same shape; a missing `homepage` arrives as `null`. |
| `detect::Availability`: tagged by `state`: `available { command, source }`, `missing`, `broken { command, reason }`; `source` is `path` | `LspAvailability` union | Same shape. `command` is an absolute path. |
| No Rust struct | `LspServerConfig`: `id`, `languages`, `command`, `args` | What an `LspClient` runs. Built from a registry entry by `toConfig`; `command` is the absolute path when the server was found, otherwise the bare program name. [TypeScript](../../src/app/core/services/lsp/lsp-servers.ts) |
| No Rust struct | `LspPreferences`: `disabled`, `preferred` (server ids) | Read from the `lsp.disabledServers` and `lsp.preferredServers` settings. [TypeScript](../../src/app/core/services/lsp/lsp-selection.ts) |
| No Rust struct | `ServerStatus` and `ServerState`: monitor status, timestamps, capabilities, document count | UI-owned status, not persisted or returned by Rust. [TypeScript](../../src/app/core/services/lsp/lsp-monitor.service.ts) |
| No Rust diagnostic type | `FileDiagnostic` and `FileDiagnostics` with 1-based positions | Converted from `vscode-languageserver-types` in Angular. |

## 3. Rust

### Service functions

- `services/lsp/registry.rs`: `Registry::parse(json)` validates the schema version, unique ids
  (lowercase letters, digits and hyphens), non-empty lowercase language ids, and that `command` is a
  bare program name (no path separators or whitespace). Servers are ordered by `priority`
  (lower is tried first), then id. `servers()` and `for_language(language)` read them.
  `registry()` parses the embedded `servers.json` (`include_str!`) once; a test guards it.
- `services/lsp/detect.rs`: `check(def)` returns an `Availability`. `find_on_path(command)` searches
  the absolute entries of this process's PATH (empty and relative entries are ignored, so a
  program planted in a project is never run). On Windows it tries `.exe`, `.com`, `.cmd`, `.bat` in
  that order. `works(path, args)` runs a server's `verifyArgs` for at most three seconds: a quick
  non-zero exit is `broken`, a program still running after the timeout counts as working. Nothing
  is started for real and nothing is installed.
- Process transport (spawning, framing, stderr draining) has no service module: it lives in
  `commands/lsp.rs`.

### Commands

- `lsp_servers()` -> `Vec<LspServerInfo>`: every registered server, best first, with its
  availability. Detection runs on blocking threads, in parallel. Errors are plain strings: an
  invalid embedded registry (a bug in `servers.json`) or a failed detection task.
- `lsp_start(command, args, cwd, onEvent)` -> `Promise<string>`: spawns a process, stores
  stdin/kill state, starts stdout/stderr/exit tasks, and returns a UUID. `command` is whatever
  Angular passes (the absolute path from detection). Errors are plain strings (spawn failure,
  missing stdin/stdout/stderr).
- `lsp_send(id, message)` -> `Promise<void>`: looks up the server, writes a `Content-Length` frame
  to stdin, and flushes. An unknown id returns `"unknown language server"`; write errors are plain
  strings.
- `lsp_stop(id)` -> `Promise<void>`: removes the handle and sends its oneshot kill signal. Unknown
  or already stopped ids are successful no-ops.

All four commands are registered in `lib.rs`.

### Events emitted

These are Tauri `Channel` events, not broadcast Tauri events:

- `message`: one complete de-framed JSON-RPC body.
- `stderr`: one stderr line.
- `exit`: process exit code, or `null` after a kill or unknown status.

## 4. Angular

### API wrapper

`LspRegistry.refresh()` invokes `lsp_servers` and stores the result; concurrent calls share one
request. `LspClient` is the direct Tauri/JSON-RPC wrapper: `doStart()` invokes `lsp_start` with
`config.command` and `config.args`, `send()` chains invokes to `lsp_send`, and `stop()` invokes
`lsp_stop`. Start can reject with plain strings or `Error`; request failures are rejected or
suppressed by `requestSafe()`, and send failures are logged.

### Stores and signals

- `LspRegistry.servers` is a read-only signal of the registry with availability, best first.
  `forLanguage(languageId)` and `byId(id)` read it. It holds no server definitions of its own.
- `LspMonitor` is the LSP status store. It exposes `servers`, `serverList`, `diagnosticsByFile`,
  `filesWithProblems`, `events`, `logs`, `totals`, and `diagnosticsFor(uri)`. `track(config)` creates
  a run-scoped handle and updates server status, lifecycle events, diagnostics, and logs. Stale run
  handles are ignored.

### Services and facades

- `LspManager.init()` loads the registry (`refresh()`), records the initial picks, then registers
  Monaco listeners: a created model attaches, a disposed one detaches. `attach` calls
  `configForLanguage`, which calls `pickServer`.
- `lsp-selection.ts` holds the pure selection logic. `pickServer(language, servers, prefs)` skips ids
  in `lsp.disabledServers`, orders the rest by `lsp.preferredServers` and then registry order, and
  takes the first one that is available; if none is available it returns the first candidate, so
  the start fails visibly. `selectionMap` computes the pick for every language and `toConfig` builds
  the `LspServerConfig`.
- An effect on the registry and the two settings calls `applySelection`, which restarts only the
  servers whose picked id or resolved command changed. A workspace root change restarts all servers.
  An idle server stops after 60 seconds without open documents.
- `LspSettings` (Settings -> Languages & LSP) lists each language with its candidate servers, which
  one is in use, a radio choice (writes `lsp.preferredServers`), an Enabled checkbox (writes
  `lsp.disabledServers`) and a "Check again" action (`LspRegistry.refresh()`). It writes at user
  scope. [component](../../src/app/feature/setting/lsp-settings/lsp-settings.ts)
- `LspClient` owns JSON-RPC requests and notifications, the handshake, document sync, Monaco
  providers, cancellation, and server-request handling. `LspMonitor.track()` is the status facade
  it uses. `LspBridgeService` maps monitor signals into the Output and Problems surfaces; it has no
  error-recovery API.

## 5. Main flows

**Model open**

Monaco model created -> `LspManager.attach(model)` -> `configForLanguage` -> `pickServer` over
`LspRegistry.servers()` and the user's preferences -> `ensureClient` -> `new LspClient` + `track` ->
`LspClient.start` -> `invoke("lsp_start", ...)` with the absolute path -> Rust spawn and Channel ->
initialize JSON-RPC via `lsp_send` -> `LspMonitor.ready` -> Monaco providers -> `openDocument` sends
didOpen. A server that cannot start is reported as an `error` entry in the Output panel's Language
Servers channel.

**Choose, disable, or re-check a server**

Settings radio, checkbox or "Check again" -> `settings.set(...)` or `LspRegistry.refresh()` ->
`lsp_servers` -> registry signal changes -> manager effect -> `applySelection` -> `restartServer` for
the servers whose pick changed -> `attach` for the open models of those languages.

**Edit**

Monaco content change -> `LspClient.onChange` -> conversion to LSP range and text -> didChange
JSON-RPC -> chained `invoke("lsp_send")` -> Rust `Content-Length` frame -> the server's reply later
arrives as a Channel `message`.

**Diagnostics**

Server notification -> Rust Channel `message` -> `LspClient.handleMessage` ->
`handleNotification("textDocument/publishDiagnostics")` -> `LspMonitor.diagnostics` -> signal update
-> Monaco markers and `LspBridgeService` Problems sync.

**Idle stop and restart**

Last document closed -> manager timer (60 s) -> `stopClient` -> `LspClient.stop` -> shutdown and
exit notifications -> `invoke("lsp_stop")` -> Rust removes the handle and sends kill -> Channel
`exit` -> Rust state removal. Setting, availability or workspace changes call
`restartServer` or `restartAll` instead.

## 6. Gaps

- There is no installer. A missing server is only reported in the Output panel; `installHint` is
  shown in Settings. An install prompt, installs into app data, and uninstall are planned.
- Detection reads this process's PATH once at app start. "Check again" re-reads the disk with that
  PATH; a PATH change needs an app restart.
- Per-server command path and argument overrides were removed (arguments come from the registry).
  Old `lsp.<id>.enabled|commandPath|args` values in saved settings are ignored.
- Server selection (`pickServer`) lives in Angular. When managed installs exist, deciding which
  binary runs belongs in Rust.
- Providers are registered for every language a server lists, so two servers sharing only some of
  their languages could register duplicates. No registry entry does this today (unverified).
- No Rust LSP service for process transport: spawning, framing, and state live in commands.
- `LspClient.stop()` calls `mon.stopping()` but never `mon.stopped()`; the monitor can remain at
  `stopping`.
- `lsp_stop` on an unknown id is unverified to behave consistently across races; the code returns
  `Ok(())` for every missing handle.
- Verified manually on Windows only (detection, preferred and disabled servers, a missing server's
  failure in the Output channel). Linux (coming soon) and macOS (planned) are unverified.
- No structured LSP error type: Rust returns plain strings and Angular normalizes some failures ad
  hoc.
- The line and column offset constants in the bridge are hard-coded to zero; the comments mark their
  real behavior as something needing visual verification.
- `LspMonitor.exited()` always records `crashed` even if exit happens after a stop, but
  `LspClient.handleExit` ignores exit when `stopped`.

## 7. Logic in the wrong layer

| File | What it does | Where it belongs |
|---|---|---|
| `src-tauri/src/commands/lsp.rs` (`lsp_start`) | Owns process spawning, Windows flags, stdin/stdout/stderr extraction, process registry insertion, async read/exit tasks, and kill waiting. | A Rust LSP process/service module; the command should only validate arguments and delegate. |
| `src-tauri/src/commands/lsp.rs` (`lsp_send`, `lsp_stop`) | Transport lookup, Content-Length framing, pipe writes, and kill-signal lifecycle policy. | A Rust LSP service/module with commands reduced to argument and result plumbing. |
| `src-tauri/src/commands/lsp.rs` (`read_loop`, `stderr_loop`) | Stdout framing and stderr draining in the command module. | A Rust LSP transport service/module used through a service handle. |