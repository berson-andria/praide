# Terminal

## 1. Purpose and ownership

The integrated terminal owns live shell sessions and xterm display state. Rust
owns the PTY processes and session registry; Angular owns the visible Terminal
instances and session cache. [`PtyService`](../../src-tauri/src/services/pty.rs:52)
is managed by Tauri and [`TerminalService`](../../src/app/feature/terminal/terminal.service.ts:136)
is provided at the Angular root.

## 2. Data shapes

| Rust | Angular / TypeScript | Difference |
|---|---|---|
| `PtyEvent::Data(String)` / `PtyEvent::Exit(Option<u32>)` | `PtyEvent = { event: 'data'; data: string } \| { event: 'exit'; data: number \| null }` | Rust uses the enum tag `event` and shared `data` field; TypeScript mirrors the serialized shape. Rust exit code is `u32`, while serialized Angular code is `number \| null`. |
| `PtySession { master, writer, killer }`; private and not serialized | `TerminalSession { id, title, exited, term, fit, element, ptyId?, opened, queue }` | Rust has live PTY handles; Angular adds local display/DOM state. There is no Rust public session record corresponding one-to-one to `TerminalSession`. |
| `PtyService(Arc<Mutex<HashMap<String, PtySession>>>)` | `sessions = signal<TerminalSession[]>([])`, `activeId`, `activeSession` | Rust maps PTY id to live handles; Angular caches display sessions and does not persist them. |

The Rust enum and TypeScript union are at
[`pty.rs:24-29`](../../src-tauri/src/services/pty.rs:24) and
[`terminal.service.ts:7-8`](../../src/app/feature/terminal/terminal.service.ts:7).
The private Rust session and public Angular session are at
[`pty.rs:44-52`](../../src-tauri/src/services/pty.rs:44) and
[`terminal.service.ts:11-23`](../../src/app/feature/terminal/terminal.service.ts:11).

## 3. Rust

### Services

`services/pty.rs` defines managed `PtyService`, private `PtySession`, `SpawnOptions { cwd: Option<String>, shell: Option<String>, args: Option<Vec<String>>, cols: u16, rows: u16 }`, and serialized `PtyEvent`; `PtyEmit` is the callback type ([`pty.rs:24-52`](../../src-tauri/src/services/pty.rs:24)). `PtyService::spawn(options: SpawnOptions, emit: impl Fn(PtyEvent) -> bool + Send + Sync + 'static) -> Result<String, String>` opens a PTY, selects the requested shell or platform default, applies `TERM=xterm-256color` and `COLORTERM=truecolor`, registers a UUID-keyed session, and starts output and exit-wait threads ([`pty.rs:54-163`](../../src-tauri/src/services/pty.rs:54)). When the shell exits, the service removes its session and emits `Exit`; a disconnected event receiver stops the output pump.

`write(id: &str, data: &str) -> Result<(), String>` writes and flushes input; `resize(id: &str, cols: u16, rows: u16) -> Result<(), String>` resizes the live PTY; `kill(id: &str) -> Result<(), String>` removes and kills the session, ignoring unknown ids ([`pty.rs:165-195`](../../src-tauri/src/services/pty.rs:165)). Errors are plain strings: open/start/reader/writer failures, poisoned session state, unknown ids for write/resize, I/O write/flush failures, and resize failures. `kill` reports poisoned state but ignores a child-killer error.

### Commands

| Command | Arguments (camelCase) | Return |
|---|---|---|
| `pty_spawn` | `cwd`, `shell`, `args`, `cols`, `rows`, `onEvent` | `Result<String, String>`: PTY id |
| `pty_write` | `id`, `data` | `Result<(), String>` |
| `pty_resize` | `id`, `cols`, `rows` | `Result<(), String>` |
| `pty_kill` | `id` | `Result<(), String>` |

The command adapters are [`pty.rs:9-52`](../../src-tauri/src/commands/pty.rs:9). They accept the Tauri arguments and delegate to `PtyService`; `pty_spawn` wraps the frontend `Channel<PtyEvent>` as the service callback, returning whether `Channel::send` succeeded. They do not own PTY creation, session state, or lifecycle policy. All four commands are registered in [`lib.rs:72-75`](../../src-tauri/src/lib.rs:72); `PtyService` is managed at [`lib.rs:28`](../../src-tauri/src/lib.rs:28).

### Events

PTY output and exit use one Tauri `Channel<PtyEvent>` passed as `onEvent`, not
broadcast Tauri events ([`commands/pty.rs:16-23`](../../src-tauri/src/commands/pty.rs:16)).
The payload is `{ event: "data", data: string }` or
`{ event: "exit", data: number | null }`
([`services/pty.rs:24-29`](../../src-tauri/src/services/pty.rs:24),
[`services/pty.rs:122-163`](../../src-tauri/src/services/pty.rs:122)).

## 4. Angular

### API wrapper and facade

There is no separate Angular API wrapper for this row. `TerminalService`
calls Tauri `invoke` and `Channel` directly
([`terminal.service.ts:136-181`](../../src/app/feature/terminal/terminal.service.ts:136)).

- `create(cwd: string | null, shell?: string): Promise<TerminalSession>`: builds
  xterm state, invokes `pty_spawn`, adds the session, and makes it active
  ([`terminal.service.ts:173-193`](../../src/app/feature/terminal/terminal.service.ts:173)).
- `activate(id: string): void`: sets `activeId`
  ([`terminal.service.ts:201-203`](../../src/app/feature/terminal/terminal.service.ts:201)).
- `close(id: string): Promise<void>`: removes local state and invokes
  `pty_kill`; kill errors are ignored
  ([`terminal.service.ts:205-217`](../../src/app/feature/terminal/terminal.service.ts:205)).
- `clearSessions(): void`: replaces the session list
  ([`terminal.service.ts:219-221`](../../src/app/feature/terminal/terminal.service.ts:219)).
- `attach`, `detach`, `fit`: DOM/xterm presentation operations
  ([`terminal.service.ts:223-244`](../../src/app/feature/terminal/terminal.service.ts:223)).
- Private `enqueue` chains `pty_write` and `pty_resize` calls and suppresses
  their errors ([`terminal.service.ts:311-313`](../../src/app/feature/terminal/terminal.service.ts:311)).

### Store and component

There is no Angular store for the terminal. `sessions`, `activeId`, and
`activeSession` are signals in `TerminalService`
([`terminal.service.ts:142-146`](../../src/app/feature/terminal/terminal.service.ts:142)).
The `Terminal` component renders sessions, activates and closes them
([`terminal.ts:207-260`](../../src/app/feature/terminal/terminal.ts:207)).
`BottomPanel.createNewSession()` calls `TerminalService.create`
([`bottom-panel.ts:99-101`](../../src/app/layout/panels/bottom-panel/bottom-panel.ts:99)).

## 5. Main flows

### Open or create a session

UI New Session button -> `BottomPanel.createNewSession()` ->
`TerminalService.create(rootPath)` -> `invoke('pty_spawn', { cwd, shell,
args, cols, rows, onEvent })` -> `commands::pty::pty_spawn` delegates to
`PtyService::spawn`, which opens PTY and stores `PtySession` ->
Tauri Channel sends `PtyEvent::Data/Exit` -> `TerminalService` writes xterm or
sets `exited` -> `sessions`/`activeId` signals update.
Verified call sites:
[`bottom-panel.html:51`](../../src/app/layout/panels/bottom-panel/bottom-panel.html:51),
[`bottom-panel.ts:99-101`](../../src/app/layout/panels/bottom-panel/bottom-panel.ts:99),
[`terminal.service.ts:173-193`](../../src/app/feature/terminal/terminal.service.ts:173),
[`commands/pty.rs:9-27`](../../src-tauri/src/commands/pty.rs:9),
[`services/pty.rs:77-163`](../../src-tauri/src/services/pty.rs:77).

### Type, resize, and exit

UI keystroke/resize -> xterm callback -> `TerminalService.enqueue` ->
`invoke('pty_write')` / `invoke('pty_resize')` -> command adapters delegate
to `PtyService`, which mutates the live PTY -> shell output returns through
the Channel -> `TerminalService` writes
it to xterm.
Resize and data callbacks are
[`terminal.service.ts:279-287`](../../src/app/feature/terminal/terminal.service.ts:279);
Rust writes/resizes are
[`commands/pty.rs:29-46`](../../src-tauri/src/commands/pty.rs:29),
[`services/pty.rs:165-182`](../../src-tauri/src/services/pty.rs:165).

### Close

UI close button -> `Terminal.close` -> `TerminalService.close` -> remove
Angular session first -> `invoke('pty_kill')` -> command delegates to
`PtyService::kill`, which removes and kills the PTY session.
The UI call is [`terminal.ts:256-260`](../../src/app/feature/terminal/terminal.ts:256),
the command is [`commands/pty.rs:48-50`](../../src-tauri/src/commands/pty.rs:48),
and the service is [`services/pty.rs:185-195`](../../src-tauri/src/services/pty.rs:185).

## 6. Gaps

- Create and write/resize errors are not normalized to structured service
  errors; they remain plain Tauri strings or are swallowed
  ([`pty.rs:77-116,165-182`](../../src-tauri/src/services/pty.rs:77),
  [`terminal.service.ts:311-313`](../../src/app/feature/terminal/terminal.service.ts:311)).
- Shell availability and default-shell behavior vary by platform; Unix
  `SHELL` fallback and Windows `powershell.exe` are implemented, but end-to-end
  coverage outside the current Windows environment is unverified
  ([`pty.rs:54-67`](../../src-tauri/src/services/pty.rs:54)).
## 7. Logic in the wrong layer

No PTY lifecycle or session-state logic remains in the Tauri command module; the commands delegate to `PtyService`.
