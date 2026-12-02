# Git

## 1. Purpose and ownership

Git provides repository status, diffs, history, branches, remotes, stashes, blame, and askpass credential prompts. Rust services own Git and askpass process execution and policy; Angular owns repository presentation, UI prompts, parsed cache state, and the user-facing action orchestration. There is no Git store. Rust process calls are not project-data writes. Claims below come from the Git row in `docs/MAP.md:455`.

## 2. Data shapes

| Rust | TypeScript | Difference |
|---|---|---|
| `GitCommandOutput { stdout, stderr, exit_code, success }`, serialized camelCase as `stdout/stderr/exitCode/success` | `GitCommandOutput { stdout, stderr, exitCode, success }` | Match; Rust snake_case `exit_code` becomes `exitCode`. |
| No Rust Git record types for status/branches/history/stashes/blame | `GitStatus`, `GitFileStatus`, `GitBranch`, `GitCommit`, `GitStash`, `CommitDetails`, `GraphCommit`, `FileBlame` | Rust runs Git and returns text; Angular parsers own these shapes. |

The Rust output shape is in `src-tauri/src/services/git.rs:18-25`; the TypeScript equivalent is in `src/app/feature/git/services/git.service.ts:20-29`. Status shape: `src/app/feature/git/parser/status.parser.ts:3-16`. Branch shape: `src/app/feature/git/parser/branch.parser.ts:3-14`. History shape: `src/app/feature/git/parser/log.parser.ts:5-12`.

Git result/error handling is Angular-only:

| Rust | TypeScript |
|---|---|
| `git_run` returns `Result<GitCommandOutput, String>`; `askpass_answer` returns unit | `GitResult { ok, output, error, unavailable?, code? }` |
| `AskpassEvent { id, prompt, confirm }` is serialized for the event; protocol request/reply structs are private | `AskpassRequest { id, prompt, confirm }` |

The Angular result shape is in `src/app/feature/git/services/git.service.ts:31-47`; askpass payloads are in `src/app/feature/git/services/git-askpass.service.ts:5-13` and `src-tauri/src/services/askpass.rs:48-56`.

## 3. Rust

### Services

`services/git.rs` defines `GitCommandOutput` (`stdout`, `stderr`, optional `exit_code`, `success`; serialized camelCase) and `run(cwd: String, args: Vec<String>, timeout_secs: Option<u64>, stdin: Option<String>, askpass_env: Vec<(&'static str, String)>) -> Result<GitCommandOutput, String>` ([`git.rs:18-25,326-402`](../../src-tauri/src/services/git.rs:18)). `validate(args: &[String], stdin: Option<&str>) -> Result<(), String>` is the service's subcommand and argument policy ([`git.rs:91-247`](../../src-tauri/src/services/git.rs:91)). It enforces an allowlist and per-command argument restrictions, rejects unsupported stdin and oversized input, and reports validation, working-directory, spawn, wait, and timeout errors as strings. `run_with_timeout(command: Command, timeout: Duration, input: Option<String>) -> Result<Output, String>` handles child launch, pipe draining, and timeout termination ([`git.rs:253-317`](../../src-tauri/src/services/git.rs:253)). `run` defaults the timeout to 60 seconds and clamps it to 1–1800 seconds ([`git.rs:326-340`](../../src-tauri/src/services/git.rs:326)). It also sets the non-interactive Git environment, disables configured external diff/textconv and fsmonitor execution, applies literal pathspec handling where required, and adds askpass environment values ([`git.rs:352-390`](../../src-tauri/src/services/git.rs:352)).

`services/askpass.rs` defines managed `Askpass` state and the serialized `AskpassEvent { id: u64, prompt: String, confirm: bool }` ([`askpass.rs:48-66`](../../src-tauri/src/services/askpass.rs:48)). `Askpass::start(notify: impl Fn(AskpassEvent) + Send + Sync + 'static) -> Result<Askpass, String>` starts the loopback listener and can fail binding, obtaining its address, or generating a token ([`askpass.rs:68-98`](../../src-tauri/src/services/askpass.rs:68)). `env(&self) -> Vec<(&'static str, String)>` supplies the child-process askpass environment; `answer(&self, id: u64, answer: Option<String>) -> ()` delivers an answer and ignores unknown ids ([`askpass.rs:101-120`](../../src-tauri/src/services/askpass.rs:101)). The internal `serve(...) -> std::io::Result<()>` handles each helper connection; it rejects malformed or wrong-token requests and waits up to 280 seconds for an answer, then treats timeout as cancellation ([`askpass.rs:130-160`](../../src-tauri/src/services/askpass.rs:130)). Helper entry points `is_helper() -> bool` and `run_helper() -> ExitCode` support executable askpass mode; `run_helper` returns failure for missing connection data, connection/read/write or reply errors, cancellation, and timeout ([`askpass.rs:169-189`](../../src-tauri/src/services/askpass.rs:169)).

### Commands

| Name | Args (camelCase) | Return |
|---|---|---|
| `git_run` | `cwd`, `args`, `timeoutSecs`, `stdin`, plus managed `askpass` state | `GitCommandOutput` or `String` error |
| `askpass_answer` | `id`, `answer` | unit |

`git_run` obtains the askpass environment and calls `services::git::run` on Tauri's blocking pool; its arguments are individual argv entries, not shell text ([`commands/git.rs:9-22`](../../src-tauri/src/commands/git.rs:9)). `askpass_answer` delegates to `Askpass::answer` ([`commands/askpass.rs:20-21`](../../src-tauri/src/commands/askpass.rs:20)). `commands/askpass.rs::start` adapts the service notification callback to the `askpass-request` Tauri event ([`commands/askpass.rs:12-16`](../../src-tauri/src/commands/askpass.rs:12)). These wrappers do not implement Git policy or askpass protocol/session handling.

Commands are registered in `src-tauri/src/lib.rs:61-64`. The normal app starts and manages askpass state in `src-tauri/src/lib.rs:78`; helper mode is checked before Tauri startup in `src-tauri/src/lib.rs:13-18`.

### Events

| Event | Payload |
|---|---|
| `askpass-request` | `{ id, prompt, confirm }` |

The service calls its notification callback for each authenticated helper request (`src-tauri/src/services/askpass.rs:130-154`); the command adapter emits `askpass-request` (`src-tauri/src/commands/askpass.rs:12-16`). Git itself emits no Tauri mutation events; Angular refreshes status from filesystem events and workspace changes.

## 4. Angular

### API wrapper

`GitService.runGitCommand(path, args, timeoutSecs?, stdin?)` invokes `git_run` with `cwd`, `args`, `timeoutSecs`, `stdin`; `GitAskpassService.init()` listens for `askpass-request` and invokes `askpass_answer`. `src/app/feature/git/services/git.service.ts:175-180`; `src/app/feature/git/services/git-askpass.service.ts:30-42`.

`GitService.exec(...)` converts invocation success/error into `GitResult` and catches invocation exceptions as `unavailable`. Its `error` field is populated from stderr or stdout even on a successful command; callers use `ok` for success. `mutate(...)` serializes mutations, sets `busy`, executes, and refreshes status. `src/app/feature/git/services/git.service.ts:188-228,260-276`.

### Signals and caches

`GitService` owns `repoRoot`, `status`, `error`, `busy`, `branchList`, and `statusVersion`, plus computed `isRepo`, `staged`, `unstaged`, `conflicts`, `byPath`, and `changedFolders`. It rebuilds status through `refresh`/`load` and clears all state for a plain folder or Git failure. `src/app/feature/git/services/git.service.ts:96-156`; `src/app/feature/git/services/git.service.ts:231-265`.

There is no Git store in `src/app/core/store`; Git state is a service-level signal cache.

### Facade and supporting services

`GitClient.commit(...)`, `stash(...)`, branch, remote, working-tree, and repository actions delegate to plain pipeline functions in `src/app/feature/git/client/*.ts`. `src/app/feature/git/services/git-client.service.ts:50-135`.

`GitDialogService` opens Git forms/pickers and returns canceled values; it deliberately does not call Git. `src/app/feature/git/services/git-dialog.service.ts:15-30`.

`GitAskpassService` queues askpass dialogs and sends the result back through `askpass_answer`. `src/app/feature/git/services/git-askpass.service.ts:24-49`.

`GitDiffService.open(request, options?: { preview?: boolean })`/`openChange(change, mode, options?: { preview?: boolean; focus?: boolean })` constructs diff sides for the editor and uses `GitService.absolutePathOf`; it does not read file text directly. `open` defaults to `preview: false`; when `preview` is true it calls `TabStore.openPreviewDiff`, and when false it calls `TabStore.pin` and `TabStore.openDiff`. `openChange` forwards both `preview` and `focus` to `EditorCommands.openPath` for untracked and conflicted files; for all other changes it constructs the diff request and passes `preview` to `openResolved`, ignoring `focus`. `src/app/feature/git/services/git-diff.service.ts:34-90`.

UI preview vs permanent diff actions:
- **Git Changes panel** (`src/app/feature/git/features/changes/git-changes.html:504`, `606`): single-clicking a staged or unstaged row calls `openDiff(file)` (`preview: true, focus: false`), opening in the single preview slot. Double-clicking calls `openDiff(file, false, true)` (`preview: false, focus: true`), pinning the tab as a normal diff. Conflict rows have only a single-click handler opening a preview file. The "Stage file" icon button calls `EditorCommands.openPath` (permanent tab).
- **Git Graph** (`src/app/feature/git/features/graph/graph.html:107`): in commit details, single-clicking a file calls `openDiff(hash, file, true)` (preview diff), and double-clicking calls `openDiff(hash, file, false)` (normal pinned diff).
- **Git Stash** (`src/app/feature/git/features/stash/stash.ts:73`): in stash files, single-clicking calls `openDiff(file)` (`preview: true` default), and double-clicking calls `openDiff(file, false)` (normal pinned diff).

`GitBlameService.isEligible(...)` and `blame(...)` enforce editor limits and call `GitService.blame(...)`; `repoVersion` follows `statusVersion`. `src/app/feature/git/services/git-blame.service.ts:20-52`.

Errors handled in Angular: every `GitResult` reports `ok/error/code`; `exec` catches invocation failure and marks `unavailable`; network methods classify authentication/SSH text; commit identity uses `withRecovery`. `src/app/feature/git/services/git.service.ts:188-198`; `src/app/feature/git/services/git.service.ts:646-651`; `src/app/feature/git/client/recovery.ts:10-38`.

## 5. Flows

### Status refresh

UI/workspace/file event -> `GitService.effect` or `fsEvents$` -> `refresh()` -> `load()` -> `git_run("rev-parse")`, then `git_run("status"...")` -> Rust -> output -> parser `parseStatusV2` -> `repoRoot/status/error/statusVersion` signals.

The exact sequence is in `src/app/feature/git/services/git.service.ts:157-163`, `231-265`, and `src/app/feature/git/parser/status.parser.ts:55`.

### Stage/discard/commit

UI action -> component or `GitClient` -> pipeline -> `GitService.mutate`/`GitService.commit` -> `git_run` -> Rust allowlist/process -> `GitResult` -> `refresh()` -> signal update -> notice/UI refresh.

Commit prompts and unsaved-file handling occur in `src/app/feature/git/client/commit.pipeline.ts:10-74`; mutation serialization and refresh are in `src/app/feature/git/services/git.service.ts:211-228`.
The Changes menu's “Commit & Push” handler calls `commitAndClear('staged')`,
then `gitClient.commit('all')`, then `gitClient.push()` when the first commit
returns true (`src/app/feature/git/features/changes/git-changes.ts:169-174`).

### Branch action

UI -> `GitClient` -> `branch.pipeline` -> `GitDialogService` if needed -> `GitService.switchTo/createBranch/deleteBranch/merge/rebase/renameBranch` -> `GitService.mutate` -> `git_run` -> Rust -> `GitResult` -> refresh. `src/app/feature/git/services/git-client.service.ts:105-126`; `src/app/feature/git/client/branch.pipeline.ts:10-77`.

### Remote action

UI -> `GitClient` -> `remote.pipeline` -> `GitService.fetch/pull/push/pullFrom/pushTo` -> `GitService.network/mutate` -> `git_run` -> Rust -> `GitResult` -> refresh. `src/app/feature/git/services/git-client.service.ts:127-135`; `src/app/feature/git/services/git.service.ts:646-700`.

### Askpass

Git subprocess -> ssh/credential prompt -> helper executable -> `run_helper` TCP line -> Rust server `serve` -> `askpass-request` event -> `GitAskpassService.init` queues `handle` -> Git dialog -> `askpass_answer` -> pending sender -> helper stdout/exit -> Git.

The helper and server are in `src-tauri/src/services/askpass.rs:68-189`; the Tauri event/answer adapters are in `src-tauri/src/commands/askpass.rs:12-21`; Angular is in `src/app/feature/git/services/git-askpass.service.ts:30-49`.

## 6. Gaps

- `saveCredentials` has no call site in `src/app/feature/git/`; if invoked, it calls `git credential reject/approve`, which the service rejects because `credential` is not in `ALLOWED_SUBCOMMANDS`. It is dormant in the current application (`src/app/feature/git/services/git.service.ts:886-898`, `src-tauri/src/services/git.rs:28-59`).
## 7. Logic in the wrong layer

- `src/app/feature/git/features/changes/git-changes.ts:169-176` - commit-and-push/sync sequencing belongs in `GitClient` pipelines rather than the changes component.
- `src/app/feature/git/client/branch.pipeline.ts:43-77` - stash-switch-restore/migrate sequencing belongs in a Git operation service/facade rather than a pipeline workflow.
- `src/app/feature/git/client/commit.pipeline.ts:18-74` - commit preflight, staged/unstaged decisions, and recovery sequencing belong in `GitService` or `GitClient` orchestration rather than split UI pipeline logic.
