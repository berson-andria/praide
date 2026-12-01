# LSP

## 1. Purpose and ownership

The LSP bridge lets Monaco use external language servers. Rust owns the registry of known servers
(`servers.json`), the detection of what can run on this machine, installs into Praide's own folder,
and process and stdio transport: it spawns and kills servers and frames JSON-RPC. Angular owns server
selection (the user's choices are settings), the install prompt and its progress, JSON-RPC sessions,
Monaco providers, and UI-facing diagnostics and log state. Rust does not parse JSON-RPC; Angular does.
[Rust bridge](../../src-tauri/src/commands/lsp.rs),
[registry](../../src-tauri/src/services/lsp/registry.rs),
[detection](../../src-tauri/src/services/lsp/detect.rs),
[installer](../../src-tauri/src/services/lsp/install.rs),
[manager](../../src/app/core/services/lsp/lsp-manager.service.ts),
[client](../../src/app/core/services/lsp/lsp-client.ts)

## 2. Data shapes

| Rust | TypeScript | Difference |
|---|---|---|
| `LspEvent` enum: `{ event: "message", data: String }`, `{ event: "stderr", data: String }`, or `{ event: "exit", data: i32 \| null }` (`#[serde(rename_all = "camelCase")]`) | `LspEvent` union with the same three discriminated shapes | Names match; Rust `i32` maps to `number \| null`. [Rust](../../src-tauri/src/commands/lsp.rs), [TypeScript](../../src/app/core/services/lsp/lsp-client.ts) |
| `LspHandle`: `stdin: Arc<Mutex<ChildStdin>>`, optional oneshot kill sender. `LspState`: id -> `LspHandle` | internal to `LspClient`: `serverId`, send chain, pending requests, document and capability maps | Rust state is process handles; TypeScript state is an LSP session. |
| `ServerDef` (`registry.rs`): `id`, `name`, `languages` (Monaco ids), `priority`, `command`, `args`, optional `verifyArgs`, `installHint`, optional `homepage`, optional `install`. Read from `servers.json`; unknown fields are rejected. | No TypeScript type | Not sent as is: `verifyArgs` and the install details (URLs, checksums) stay in Rust. |
| `Install`, tagged by `method`: `download` (`version`, `platforms` keyed `<os>-<arch>` -> `url`, `sha256`, `archive: zip`, `bin`), `npm` (`packages`, `bin`, optional `minNode`), `uv` (`package`, `version`, optional `extras`, `bin`). Every version is pinned. | No TypeScript type | Same rule: not sent. |
| `LspServerInfo` (`commands/lsp.rs`): `id`, `name`, `languages`, `priority`, `command`, `args`, `installHint`, `homepage`, `install` (an `InstallSummary`: `method`, `requires` (`npm` or `uv`), `version`, `minNode`; absent when Praide cannot install it on this platform) | `LspServerInfo` and `LspInstallInfo` in [lsp.registry.service.ts](../../src/app/core/services/lsp/lsp.registry.service.ts) | Same shape; missing optional values arrive as `null`. |
| `detect::Availability`, tagged by `state`: `available { command, source }` (`source`: `path` or `managed`), `missing`, `broken { command, reason }` | `LspAvailability` union | Same shape. `command` is an absolute path. |
| `install::Progress`: `phase` (`preparing`, `downloading`, `verifying`, `extracting`, `installing`, `done`), `done` and `total` bytes (`total` optional), `message` | `InstallProgress`, and `InstallState`: `running` with a progress, or `failed` with an error | Same shape for progress; `InstallState` is Angular-only. |
| `census::Census`: `extensions` and `filenames` (name -> count), `files`, `truncated` | `WorkspaceCensus` ([language-census.ts](../../src/app/core/services/lsp/language-census.ts)) | Same shape. |
| No Rust struct | `LspServerConfig`: `id`, `languages`, `command`, `args` | What an `LspClient` runs. Built by `toConfig`; `command` is the absolute path when the server was found, otherwise the bare program name. [TypeScript](../../src/app/core/services/lsp/lsp-servers.ts) |
| No Rust struct | `LspPreferences`: `disabled`, `preferred` (server ids) | From the `lsp.disabledServers` and `lsp.preferredServers` settings. [TypeScript](../../src/app/core/services/lsp/lsp-selection.ts) |
| No Rust struct | `ServerStatus` and `ServerState`: monitor status, timestamps, capabilities, document count | UI-owned status, not persisted or returned by Rust. [TypeScript](../../src/app/core/services/lsp/lsp-monitor.service.ts) |
| No Rust diagnostic type | `FileDiagnostic` and `FileDiagnostics` with 1-based positions | Converted from `vscode-languageserver-types` in Angular. |

## 3. Rust

### Service functions

- `services/lsp/registry.rs`: `Registry::parse(json)` validates the schema version, unique ids
  (lowercase letters, digits, hyphens), non-empty lowercase language ids, and that `command` is a bare
  program name (no path separators or whitespace). Install sections are validated too: download URLs
  must be `https`, checksums 64 lowercase hex digits, the file inside an archive a relative path
  without `..`, and versions, package names and extras may not start with `-` (they become command
  arguments) or contain separators. Servers are ordered by `priority` (lower first), then id.
  `registry()` parses the embedded `servers.json` (`include_str!`) once; a test guards it.
  `platform_key()` is `<os>-<arch>`, for example `windows-x86_64`.
- `services/lsp/detect.rs`: `check(def, root, use_path)` returns an `Availability`. A working program on
  PATH wins; a PATH program whose `verifyArgs` fail quickly is `broken` and skipped; then Praide's own
  install under `root`; otherwise `missing`. `find_on_path` searches the absolute entries of this
  process's PATH (empty and relative entries are ignored, so a program planted in a project is never
  run); on Windows it tries `.exe`, `.com`, `.cmd`, `.bat` in that order. `verifyArgs` runs for at most
  three seconds, and a program still running after that counts as working.
- `services/lsp/install.rs`: `install(def, root, cancel, report)` installs into
  `<app data>/lsp/<id>/<version>/`. It is blocking, polls the cancel flag, and reports progress (downloads
  at most about ten times a second).
  - `download`: streams to a file while hashing, refuses it unless the SHA-256 matches, then extracts
    exactly one entry under a name chosen by Praide, so an archive cannot write anywhere else. Limits: 1 GiB
    downloaded, 1 GiB unpacked, 15 minutes. HTTPS trusts the operating system's certificates, so
    corporate proxies and antivirus tools that inspect HTTPS work.
  - `npm`: needs `node` and `npm` on PATH, and enforces `minNode` when set.
    Runs `npm install --prefix <folder> --ignore-scripts --no-audit --no-fund --no-package-lock`
    with the pinned packages.
  - `uv`: runs `uv tool install <package>[<extras>]==<version>` with `UV_TOOL_DIR` and `UV_TOOL_BIN_DIR`
    inside the folder (`uv` environments cannot be moved, so the folder is the final one).
  - An install is complete only when the folder holds `.praide-installed` (version and time), written
    last. A failure or cancel deletes the folder. Unmarked folders are ignored by detection and deleted by
    the next install of that server. A successful install removes the server's other versions.
    `managed_command` prefers the registry's pinned version, otherwise the newest install.
  - Cancel stops the package manager's whole process tree on Windows (`taskkill /T`); package managers
    have a 15 minute limit.
  - `uninstall(root, id)` deletes the server's folder.
- `services/census.rs`: `scan(root)` counts files per extension (lowercase, no dot) and per exact name
  for files with no extension and for names like `Dockerfile.dev`. See [Workspace languages](#workspace-languages).
- Process transport (spawning, framing, stderr draining) has no service module: it lives in
  `commands/lsp.rs`.

### Commands

- `lsp_registry()` -> `Vec<LspServerInfo>`: every registered server, best first. Static: nothing is looked
  up on this machine. Errors are plain strings: an invalid embedded registry (a bug in `servers.json`).
- `lsp_availability(ids, usePath)` -> `Vec<{ id, availability }>`: detection for the servers asked about,
  on blocking threads in parallel. `usePath` false ignores programs on PATH (Angular always sends true).
  An unknown id returns `"unknown language server: <id>"`.
- `lsp_install(serverId, onProgress)` -> `Promise<void>`: installs one server and returns when it is done;
  progress streams on the `onProgress` channel. A cancelled install returns the error `"cancelled"`. One
  install per server at a time (`"<name> is already being installed"`). Other errors are plain strings
  with a hint: the tool that is missing (`npm`, `uv`, Node.js and the version needed), a checksum
  mismatch, a network failure.
- `lsp_install_cancel(serverId)` -> `Promise<void>`: asks a running install to stop. No effect if none runs.
- `lsp_uninstall(serverId)` -> `Promise<void>`: removes what Praide installed. Refused while that server
  is being installed. On Windows a running program cannot be deleted; the error says to close its files.
- `workspace_census(root)` -> `Census`. See [Workspace languages](#workspace-languages).
- `lsp_start(command, args, cwd, onEvent)` -> `Promise<string>`: spawns a process, stores stdin and kill
  state, starts stdout, stderr and exit tasks, and returns a UUID. `command` is whatever Angular passes (the
  absolute path from detection). Errors are plain strings (spawn failure, missing pipes).
- `lsp_send(id, message)` -> `Promise<void>`: writes a `Content-Length` frame to stdin and flushes. An
  unknown id returns `"unknown language server"`.
- `lsp_stop(id)` -> `Promise<void>`: removes the handle and sends its kill signal. Unknown or already
  stopped ids are successful no-ops.

All of them are registered in `lib.rs`; `LspInstallState` (install id -> cancel flag) is managed there too.

### Events emitted

This domain adds no Tauri events. Install progress travels on the `Channel` of `lsp_install`. Process
events are Channel events of `lsp_start`, not broadcast events:

- `message`: one complete de-framed JSON-RPC body.
- `stderr`: one stderr line.
- `exit`: process exit code, or `null` after a kill or unknown status.

## 4. Angular

### API wrapper

- `LspRegistry.load()` invokes `lsp_registry` once. `check(ids, force?)` invokes `lsp_availability` for the
  servers not checked yet (all of them when `force`); concurrent calls share one request.
  `checkLanguage(id)` and `checkAll()` build on it.
- `LspClient` is the direct Tauri/JSON-RPC wrapper: `doStart()` invokes `lsp_start` with `config.command`
  and `config.args`, `send()` chains invokes to `lsp_send`, and `stop()` invokes `lsp_stop`. Start can
  reject with plain strings or `Error`; request failures are rejected or suppressed by `requestSafe()`,
  and send failures are logged.
- `LspInstall` wraps `lsp_install`, `lsp_install_cancel` and `lsp_uninstall`.
- `WorkspaceLanguages` wraps `workspace_census`.

### Stores and signals

- `LspRegistry.servers` is the static registry; `LspRegistry.availability` is a record by server id. A server
  that is not in it has not been checked yet. Availability is looked up on demand, for the servers asked
  about: a registry of forty servers costs nothing until a file of that language opens or its language
  is shown in Settings.
- `LspInstall.state` is a record by server id: `running` with a progress, or `failed` with the error.
- `WorkspaceLanguages` exposes `counts` (Monaco language id -> files, or null), `scanning` and `truncated`.
- `LspMonitor` is the LSP status store. It exposes `servers`, `serverList`, `diagnosticsByFile`,
  `filesWithProblems`, `events`, `logs`, `totals`, and `diagnosticsFor(uri)`. `track(config)` creates a
  run-scoped handle and updates server status, lifecycle events, diagnostics, and logs. Stale run handles
  are ignored.

### Services and facades

- `LspManager.init()` loads the registry, then registers Monaco listeners: a created model attaches, a
  disposed one detaches. `attach` checks the candidates of the model's language, picks one
  (`configForLanguage`), and, if the pick cannot run, hands the language to `LspPrompt` instead of
  starting anything. `init()` also sets the `LspInstall` uninstall hooks and the dev helpers
  `window.__lspInstall(id)` and `window.__lspUninstall(id)`.
- `lsp-selection.ts` holds the pure selection logic. `pickServer` skips ids in `lsp.disabledServers`,
  orders the rest by `lsp.preferredServers` then registry order, and takes the first that is available;
  if none is, it returns the first candidate. A server not checked yet counts as not runnable.
  `selectionMap` computes the pick for every language whose candidates were all checked. `toConfig` builds
  the `LspServerConfig`. `candidatesToOffer` says whether to ask the user: only when every candidate was
  checked, none can run, and the user has not turned them all off.
- An effect on the registry, the availability and the two settings calls `applySelection`, which restarts only
  the servers whose picked id or resolved command changed. A language seen for the first time does not
  restart anything. A workspace root change restarts all servers. An idle server stops after 60 seconds
  without open documents.
- `LspPrompt.offer(language)` opens the install dialog at most once per language per session, one dialog at
  a time, unless the language is in `lsp.dontAskLanguages`. Every time it declines or defers, it writes one
  `warn` line to the Language Servers Output channel. `suppress(languages)` marks languages as handled
  (used when the user uninstalls on purpose).
- `MissingServerDialog` ([missing-server-dialog.ts](../../src/app/core/services/lsp/missing-server-dialog.ts))
  only decides. It lists the candidates (preferred first) with their status and what an install needs
  (`needs npm and Node.js 22.13.0 or newer`); a server Praide cannot install shows its install command and
  a "Check again" link. "Install" starts the install and closes the dialog at once; "Not now" and "Don't ask
  again" are the other outcomes. It also closes by itself if a candidate becomes available.
- `LspInstall.install(id)` starts a task notice (see [notifications](./notifications.md)): "Installing
  <name>", live progress, Cancel. It ends in "<name> installed" (auto-closing), nothing (cancelled), or an
  error that stays, with "Try again". Phase changes and each quarter of a download are logged to the Output
  panel. When the install finishes, `LspRegistry.check` refreshes the server, the manager's effect sees
  the new pick, and the server starts by itself. `uninstall(id)` first suppresses the prompt for the
  server's languages, then asks the manager to stop the server (`hooks.stop`), then removes the files; if
  that fails it asks the manager to start it again (`hooks.resume`).
- `LspSettings` (Settings -> Languages & LSP) shows the languages found in the open folder, plus any the
  user already changed; "Show all languages" lists the rest, and only the servers of the languages shown
  are looked up. Per language it shows the candidates with a radio choice (writes `lsp.preferredServers`),
  an Enabled checkbox (`lsp.disabledServers`), Install, Cancel and Uninstall, and an "Offer to install"
  checkbox (`lsp.dontAskLanguages`). It writes at user scope. [component](../../src/app/feature/setting/lsp-settings/lsp-settings.ts)
- `LspClient` owns JSON-RPC requests and notifications, the handshake, document sync, Monaco providers,
  cancellation, and server-request handling. `stop()` sends `shutdown` and `exit`, waits for the `exit`
  message to be delivered, then kills the process; a server that exits in answer to `exit` is not reported as
  a crash. `LspBridgeService` maps monitor signals into the Output and Problems surfaces.

## Workspace languages

`workspace_census(root)` walks the folder with the `ignore` crate and returns counts per file extension and
per special file name. It honors `.gitignore` and `.ignore` (also outside a git repository), reads hidden
folders such as `.github`, skips `.git`, `node_modules`, `target`, `dist`, `build`, `.venv`, `venv`,
`__pycache__`, `.tox`, `.angular`, `.next` and `.cache`, does not follow symbolic links, and stops after
100,000 files or three seconds (`truncated`). A walk of 60,000 files took about 80 ms in a release build and
about 135 ms in a debug build. It does not use the code map: the code map is slower, needs a workspace to be
open in it, and keeps only languages it can extract.

`WorkspaceLanguages.scan(root)` maps the result to Monaco language ids with `buildResolver` (built from
`monaco.languages.getLanguages()`: the first language to claim an extension or a file name wins, and
`Dockerfile.*` counts as a Dockerfile) and `countLanguages`. A newer scan replaces an older one still
running. Nothing is cached; the Settings page scans when it opens and when the folder changes.

## 5. Main flows

**Model open**

Monaco model created -> `LspManager.attach(model)` -> `LspRegistry.checkLanguage` (only this language's
candidates) -> `configForLanguage` -> `pickServer` -> if the pick is available: `ensureClient` -> `new
LspClient` + `track` -> `LspClient.start` -> `invoke("lsp_start", ...)` with the absolute path -> Rust spawn
and Channel -> initialize JSON-RPC via `lsp_send` -> `LspMonitor.ready` -> Monaco providers -> `openDocument`
sends didOpen. If the pick is not available, nothing starts: `LspPrompt.offer(language)` -> dialog.

**Install from the prompt**

Dialog "Install" -> `LspInstall.install(id)` (not awaited) and the dialog closes -> task notice -> `invoke
("lsp_install")` -> Rust worker thread: download or package manager -> progress on the Channel -> notice
and Output update -> `invoke` resolves -> `LspRegistry.check([id], true)` -> availability changes -> manager
effect -> `applySelection` -> `restartServer` -> open models attach -> the server starts.

**Choose, disable, or re-check a server**

Settings radio, checkbox or "Check again" -> `settings.set(...)` or `LspRegistry.check(..., true)` ->
availability or preference changes -> manager effect -> `applySelection` -> `restartServer` for the
servers whose pick changed -> `attach` for the open models of those languages.

**Uninstall**

Settings "Uninstall" -> `LspInstall.uninstall(id)` -> prompt suppressed for its languages -> `hooks.stop`
(client stopped, documents forgotten) -> `lsp_uninstall` -> availability re-checked -> manager effect
restarts what is left for those languages, and the dialog does not open again this session.

**Edit**

Monaco content change -> `LspClient.onChange` -> conversion to LSP range and text -> didChange JSON-RPC ->
chained `invoke("lsp_send")` -> Rust `Content-Length` frame -> the server's reply arrives as a Channel
`message`.

**Diagnostics**

Server notification -> Rust Channel `message` -> `LspClient.handleMessage` ->
`handleNotification("textDocument/publishDiagnostics")` -> `LspMonitor.diagnostics` -> signal update ->
Monaco markers and `LspBridgeService` Problems sync.

**Idle stop and restart**

Last document closed -> manager timer (60 s) -> `stopClient` -> `LspClient.stop` -> shutdown and exit
notifications, delivered -> `invoke("lsp_stop")` -> Rust removes the handle and kills -> Channel `exit` is
ignored by the client.

## 6. Gaps

- The only `download`-archive installer is for `rust-analyzer` on Windows
  x86_64 and aarch64. The other five registry entries use `uv` or `npm`; servers
  can also be detected from PATH on any supported host
  (`src-tauri/src/services/lsp/servers.json:5-114`,
  `src-tauri/src/services/lsp/install.rs:162-207`).
- npm installs require Node.js and npm on PATH; the installer rejects a Node
  version below `minNode` when the registry supplies one. The Python server
  requires `uv`; Praide reports when a required tool is missing
  (`src-tauri/src/services/lsp/install.rs:420-477`).
- Cancel kills only the package manager's own process outside Windows, not the processes it started.
- Install completion writes `.praide-installed` after the package or archive is
  ready. Detection ignores folders without that marker; a later install removes
  incomplete folders (`src-tauri/src/services/lsp/install.rs:162-252`,
  `src-tauri/src/services/lsp/install.rs:109-140`). No automated test covers
  application exit during an install.
- Angular always sends `usePath: true`. There is no setting to ignore the user's PATH, which would make
  testing installs easier.
- Detection reads the PATH this process started with. A PATH change needs an app restart; "Check again"
  re-reads the disk with that PATH. Only three registry entries have `verifyArgs`.
- The census maps files to languages with Monaco's language registry; LSP
  attachment uses the model's language id. The code has separate mapping
  paths (`src/app/core/services/lsp/workspace-languages.service.ts:12-45`;
  `src/app/core/services/lsp/lsp-manager.service.ts:104-124`).
- The registry contains six servers. If a future registry entry has no `install`
  definition, the installer returns a manual-install message
  (`src-tauri/src/services/lsp/servers.json:1-115`,
  `src-tauri/src/services/lsp/install.rs:162-170`).
- Server selection (`pickServer`) lives in Angular, while which binary runs
  (PATH or an install) is decided in Rust. Angular selects one server per model
  language before opening a document (`src/app/core/services/lsp/lsp-manager.service.ts:104-124`).
- `lsp_start` still receives the command, arguments and folder from Angular. The terminal command already
  gives the webview a shell, so this is not a security boundary.
- There is no Rust LSP service for process transport: spawning, framing, and state live in commands.
- Server stderr is sent by `LspClient` to `LspMonitor.log`; `LspBridgeService`
  writes monitor logs to the `lsp` Output channel
  (`src/app/core/services/lsp/lsp-client.ts:111-112`,
  `src/app/core/services/lsp/lsp-bridge.service.ts:106-117`).
- `lsp_stop` removes the handle if present and returns `Ok(())` if it is absent
  (`src-tauri/src/commands/lsp.rs:311-319`).
- No structured LSP error type: Rust returns plain strings and Angular normalizes some failures ad hoc.
- `LspMonitor` converts LSP's zero-based diagnostic positions to one-based
  positions; the bridge adds zero before publishing them to the Problems view
  (`src/app/core/services/lsp/lsp-monitor.service.ts:218-237`,
  `src/app/core/services/lsp/lsp-bridge.service.ts:20-21,80-85`).
- `LspMonitor.exited()` always records `crashed` even if exit happens after a stop, but `LspClient.handleExit`
  ignores exit when stopping or stopped.
- No LSP-specific Angular tests are present in `tests/`; the Rust side has unit tests for the registry,
  detection, installer (against a local server) and census; real installs are `#[ignore]` tests:
  `LSP_REAL_ID=<server id> cargo test -- --ignored real_install_of_the_server --nocapture` (optionally
  `LSP_REAL_ROOT=<folder>`), `real_rust_analyzer_download`, `real_uv_install_of_pylsp` and
  `real_npm_install_of_docker_langserver`.

## 7. Logic in the wrong layer

| File | What it does | Where it belongs |
|---|---|---|
| `src-tauri/src/commands/lsp.rs` (`lsp_start`) | Owns process spawning, Windows flags, stdin/stdout/stderr extraction, process registry insertion, async read/exit tasks, and kill waiting. | A Rust LSP process/service module; the command should only validate arguments and delegate. |
| `src-tauri/src/commands/lsp.rs` (`lsp_send`, `lsp_stop`) | Transport lookup, Content-Length framing, pipe writes, and kill-signal lifecycle policy. | A Rust LSP service/module with commands reduced to argument and result plumbing. |
| `src-tauri/src/commands/lsp.rs` (`read_loop`, `stderr_loop`) | Stdout framing and stderr draining in the command module. | A Rust LSP transport service/module used through a service handle. |
| `src-tauri/src/commands/lsp.rs` (`lsp_install`) | Install bookkeeping (running ids, cancel flags) lives in the command module. | A Rust install service that owns running installs; the command should only delegate. |
