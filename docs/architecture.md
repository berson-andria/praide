# Architecture decisions

docs/CONTEXT.md wins when the two differ.

This document records rationale, not current implementation details. Current
contracts and status live in [CONTEXT.md](./CONTEXT.md) and
[MAP.md](./MAP.md).

## Coding-agent direction

Praide hosts programmable Python coding agents. A chat session or a task may
start an execution. Tasks remain optional, and both origins use the same tools.
Editing is an agent tool that may be called repeatedly during execution. Task
proposals are also a tool and remain subject to user acceptance.

The host enforces user permissions and execution boundaries. Tools can be
allowed, denied or require approval per execution; editing may default to allow.
Harnesses choose stages, context, optional validation and repair. Project checks
and task-specific checks can be configured by the user. A harness may narrow
permissions within user limits. Direct command access and sandbox isolation
need explicit host enforcement. Remote model hosting is independent of tool
execution. External documentation and web search should use host-managed tools.

The next slice is task-independent execution and patch ownership, preserving
existing task runs during migration. Follow with basic tools, a Python agent
loop, chat and change review. Extract reusable harness components from working
flows, then expand structured search, task integration and sandboxing.
API names, storage formats and sandbox mechanisms remain open until designed.
The BMAD/GSD pipeline is an optional future harness candidate.

## Ownership and boundaries

- Rust owns Praide's records (tasks, notes, proposals, runs, patches) and host
  services where speed matters or work must never run in the frontend: Git,
  LSP processes, PTY, search, watcher, codemap, and model broker. Angular owns
  UI state (tabs, editor state, nodes, notices, output), settings read and
  written through the Tauri fs plugin in the project or app data, and
  lightweight workspace file operations through that plugin. Project data
  does not include user source files.
- Rust retains missing folders in project history and the frontend hides them.
  This preserves recent-project history while keeping unavailable folders out
  of the frontend list.
- Same-project exclusion uses one OS lock per project in app data. Focus uses
  a request file and acknowledgment; there is no socket, listening port, or
  new crate. Delete-on-release is safe because acquisition verifies the lock
  path still identifies the file it locked. `ProjectState`, watchers, codemap
  state, and run state are process-local by decision.
- Git, askpass, and PTY logic live in their own Rust services; commands
  validate and delegate, keeping process logic with each host service.
- Navigation back/forward belongs to tab history, while editor navigation
  records cursor positions.
- Tauri commands and JSON-RPC methods call the same Rust services. This keeps
  authorization and validation at the service boundary rather than duplicating
  them in transports.
- Events are the synchronization mechanism for Angular caches. Components do
  not mutate cache state, keeping local UI state from becoming a second
  authoritative copy.
- Angular owns settings, read and written through the Tauri fs plugin at
  project level or in app data.
- The Python SDK communicates with Rust over JSON-RPC and never reads or writes
  project files. Keeping the on-disk representation private allows storage
  changes without breaking workflows.
- The SDK keeps private copies of the protocol file descriptors so workflow
  output and child processes cannot consume or write protocol streams.
- Rust owns the language-server registry and detection of what can run, because binary resolution
  and, later, installs are host operations and the list ships with a release. Angular owns the
  user's choices (disabled and preferred servers) because they are settings.
- Installs run in Rust, into app data, with pinned versions and checksums. A download is verified before
  anything is extracted, package managers run with scripts disabled, and an install counts only once its
  marker file is written, last, so a crash or a cancel never leaves something that looks installed.
- Progress of one long call travels on that call's channel, as for the code map index, not as broadcast events:
  the owner of the call owns its progress, and no event names or listeners are added.
- The languages a folder uses come from a small walk of the folder, not the code map: it answers in
  milliseconds, needs no open workspace, and is not limited to languages the code map can extract.
- Notices are Angular-owned UI state. Long work is a task notice the user cannot close, so it stays visible.
## Project data

- Rust owns Praide records: tasks, notes, proposals, runs, and patches.
  Settings are Angular-owned and read and written through the Tauri fs plugin.
- One file per task or note limits the scope of writes and reduces conflicts
  when project data is shared intentionally. Atomic replacement prevents
  partially written records.
- `schemaVersion` and `rev` separate format evolution from optimistic
  concurrency. A mutation supplies the revision it observed; stale writes
  fail instead of silently overwriting another actor.
- Task dependencies and note links are resolved by the service. Reconciliation
  is idempotent because related records occupy separate files and cannot be
  changed in one filesystem transaction.

## Runs and trust

- Workflows run as a separate Python process so the IDE can bound and stop the
  process tree and keep Python runtime failures outside the Rust process.
- JSON-RPC over the child's standard streams identifies the run without a
  reusable session token. Redirecting workflow `print()` to stderr preserves
  stdout for protocol messages.
- Project workflow approval covers the whole workflow folder. Shared helper
  files can affect execution just as the selected script can, so trusting only
  one script would leave unapproved code in the execution path.
- Scripts propose tasks rather than creating or editing them directly. Human
  approval keeps automated suggestions from becoming project changes without
  review.

## Legacy task-run design (current implementation background)

The following records the rationale for the task-attached run design. Its
task-only ownership and patch-as-response model are candidates for replacement
in the coding-agent migration. Current contracts live in docs/CONTEXT.md and
the domain docs until each replacement slice lands.

Why: a rerun with identical input repeats the same outcome. A new agent
response needs either a failure to retry or a changed input.

| Chat | Praide |
|---|---|
| Conversation | Run (one per task) |
| First user message | Task (patch 1 input) |
| Next user message | Feedback: optional text, project-file references |
| AI reply | Patch: one agent response, one script process |
| Thinking | Field on the patch; display only, never context |
| Conversation summary | Run `conversationSummary`, written by the workflow, opaque to the host |

- The host creates the patch record at spawn (status `running`).
  `patch.propose` fills it in at most once per process. Statuses: `running`,
  `pending`, `applied`, `discarded`, `failed`.
- The system never classifies why a result was wrong. The user chooses:
  send feedback (input right, output wrong), retry (execution failed; replaces
  only a failed patch), or edit the task (input changed).
- Editing a task with an existing run offers cancel / save only / save and
  reset status / save and rerun. The run is kept: the next patch is appended
  with kind "task" and the new taskHash, so the workflow sees the conversation
  and the changed task. A run is deleted only by the user. A new patch is
  refused while the previous one is pending. Editing task content is refused
  while a run is running.
- "Output is from an earlier version" compares a hash of the task's input
  fields (`taskHash`) with the patch's, never `rev`, which changes on every
  status and step update.
- Feedback requires the previous patch to be decided. Retry is refused while
  the failed patch still has a journal.
- The host provides raw material (task, linked notes, patches, stored summary
  and `summaryUpTo`, pending input, attempt, model port) and never summarizes,
  filters or truncates. The workflow decides what the model sees.
- SDK changes in place, with no version label: `run.context` carries the
  conversation, `run.finish` ends one patch, plus `run.set_summary` and
  `patch.thinking`. `patch.propose` stays as the write method.
- Feedback attachments are project-file references, checked against the read
  deny list at attach time; content is untrusted data.
- Thinking is stored in the patch record only, never in run.log or
  trace.jsonl, shown as plain text, clearable.
- Automation (future) invokes the same discrete actions by policy and never
  widens what is allowed. Separate toggles: auto-run, auto-retry (capped),
  auto-keep, auto-accept proposals, auto-complete. Feedback records its
  source: user or automation.
- A response is one patch. Steps live inside it: step.start appends a
  PatchStep (subtask id, thinking, result, paths touched). Thinking goes to
  the open step, otherwise to the patch. patch.propose merges into the
  patch's net journal and records the touched path on the open step. Keep
  and discard stay whole-patch. A workflow that uses steps only as hints has
  no steps. patch.subtaskId is removed; the step list replaces it.
- The host answers what the user can do: run_plan reports, for a task, what
  a plain run would do, whether feedback is allowed, whether the output is
  stale, and why not. run_start and run_plan share one decision function.
  run_start puts needs_review, completed and failed tasks back to ready
  itself, in the same call, and every refusal leaves the task untouched.

Decided: each process has fresh log, trace, and model-call byte allowances
while retaining earlier output and continuing call numbering; a conversation
allows 100 patches. Open: fate of task.runs. A patch that wrote no files
finishes as applied.

## Output logs

- Output logs (Git, LSP lifecycle events, future producers) are ephemeral Angular-owned
  UI state, not project data. They are never persisted so there is no sync concern and
  no risk of stale data surviving a restart. The ring buffer cap (5 000 entries per channel)
  keeps memory bounded without coordination with Rust.

## Superseded decisions

- Rust owns all project data -> Rust owns Praide records and heavy host work;
  Angular owns UI state, settings and lightweight workspace file operations
  via the Tauri fs plugin.
- Missing folders marked missing in the UI -> Rust keeps them, the frontend
  hides them.
- Git/PTY/askpass logic in commands -> own Rust services.
- Task records in Git -> ignored by default: branch switches removed them.
- Note anchor for task links -> link stored on the task only: one authoritative
  link avoids duplicated state that could drift.
- Plugin-fs watcher -> Rust notify watcher: the plugin walked the whole tree.
- Revision-based own-write detection -> content hash: revisions can change
  independently of the bytes written.
- Single-file trust -> whole workflows folder: helper files can change run
  behavior too.
- Workflow selection by title -> one `main.py` entry per scope: resolution is
  deterministic across project, global, and bundled sources.
- No-entry never falls through -> ask once, remember per project: the user
  explicitly chooses the fallback source for that project.
- Trust asked at each run -> trust reviewed per project in Settings: approval
  covers the project workflow folder until its contents change.
- Scripts write files -> scripts propose patches the user applies: workspace
  changes remain an explicit user action.
- Per-task workflow field -> rejected: routing belongs in `main.py`, not task
  metadata.
- Branch per task -> patches apply to the working tree: task branch
  metadata does not change the patch target.
- Full-record create inputs -> dedicated input types: clients must not choose
  identity, status, timestamps, schema version, or revision.
- Single task anchor -> `anchors` list: tasks can reference multiple files
  (capped at 20), with legacy single `anchor` files migrated on load.
- Hardcoded LSP list in Angular -> embedded `servers.json` in Rust: adding a server or an
  alternative for a language is data, and detection and installs are host operations.
- Per-server `lsp.<id>.*` settings -> `lsp.disabledServers` and `lsp.preferredServers`: setting keys
  are declared statically, and servers are now data.
- Start the first candidate and let it fail when nothing is installed -> ask once with an install dialog: a failed start of a program that is not there is noise, not information.
- Install dialog that shows progress -> a dialog that only decides, plus a task notice: a modal that waits for an install blocks the view.
- Detect every registered server at startup -> detect on demand, per language shown or opened: forty entries must cost nothing until used.
- `lsp_servers` -> `lsp_registry` (static list) and `lsp_availability` (detection for the ids asked about).
- Install progress as events with an install id -> a channel on the `lsp_install` call.
- Scripts propose patches the user applies -> scripts write through a journaled
  `patch.propose`, the user keeps or discards: undo without git or a virtual
  filesystem.
- One disposable run per attempt -> run as a conversation of patches: feedback
  is a new patch; only a failed patch is replaced.
- Host-assembled history -> workflow-owned context: the host supplies raw
  material and does no summarization.
- Task `rev` as staleness signal -> `taskHash` of the input fields: `rev`
  changes on every status and step update.
- Hierarchy decides the active workflow, a choice only for no-entry projects -> an explicit per-project choice always overrides the hierarchy: the user controls which workflow runs, and an unusable choice is an error, never a silent fallback.
