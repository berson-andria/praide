# Patches

## 1. Purpose and ownership

Scripts can propose patches, but the Rust host performs the workspace writes.
Only the user can Keep or discard patches through Tauri commands.

## 2. Data shapes

### Record

Patches are stored as
`.praide/runs/<runId>/patches/<n>.json`, with numbering starting at 1. Each
record uses camelCase and contains `id`, `runId`, `taskId`, `rev`,
`attempt` (default 1), optional `input`, `thinking`, `result`,
and `finishedAt`, `title`, optional `summary`, `status`, `createdAt`, optional
`appliedAt`, `files`, and default-empty `steps`. `input` contains `kind` (`task` or `feedback`),
`text`, `taskRev`, `taskHash`, and optional/default-empty `attachments`
entries containing a project-relative `path`. Input objects reject unknown
fields; attachment paths are not checked in this slice. `result` contains
`outcome` (`needs_review` or `failed`) and optional `summary` and `reason`.
Each step contains `subtaskId`, `startedAt`, optional `finishedAt` and
`thinking`, optional `result` with the same outcome, summary, and reason shape,
and `files` containing only `path` and `op`. Step text uses the same
1,000,000-byte validation ceiling as patch text. Legacy patch records with
`subtaskId` still load; it is ignored and is not written back.
The new text fields are capped at 1,000,000 UTF-8 bytes for `thinking` and
`result.summary`; exceeding the cap returns `Validation` without truncation.

Status serializes lowercase and is `running`, `pending`, `applied`,
`discarded`, or `failed`. Legacy records without `rev` load with revision 1,
and `"written"` records are read as `pending`. Missing legacy `attempt`
defaults to 1; missing `title` and `files` default to empty values. The existing
`patch.propose` write path still supplies a title and file entries. The
numbered filename `<n>.json` is the patch index; it is separate from the patch
UUID and there is no second index. Journals use `schemaVersion` 1; journals
written before that field was added are interpreted as version 1.
Each file entry contains `path`, `op` (`create` or `modify`), optional
`baseSha256`, optional `before`, and `after`.

Patches are capped at 20 per run, 50 edits, 20 distinct files, and 1 MB of resulting
after-text.

## 3. Rust

### Services

#### RPC

`patch.propose` accepts `title`, optional `summary`, and edits. Replace edits
require an existing file or a file created earlier in the same patch, a
non-empty search string, and exactly one match in the evolving text. Multiple
replace edits on one file are applied in order. A write followed by replace on
the same new path is valid and the replace searches the staged write content.
Write edits replace a whole file; a missing file is `create`, an existing file
is `modify` with `baseSha256` and `before`.

Before saving a new record, `patch.propose` rejects paths touched by another
pending patch in the same run, then preflights every operation. Modify entries
must match `baseSha256`; create entries may target an absent file or an empty
file, but non-empty files and directories conflict. Missing parent directories
for created files count as implicit directory creation. Paths are confined to
the project and use the same secret deny list as `files.read`.

After preflight, `write_patch_files` atomically writes snapshots for existing
edited files, then atomically writes a journal under
`.praide/runs/<runId>/patches/`. The journal records directories in creation
order, created files, overwritten empty files, hashes for resulting files, and
original hashes plus snapshots for edited files. The service then creates
directories and writes workspace targets in place with `fs::write`; after that
succeeds, it atomically stores the patch record. The order is preflight,
snapshots and journal, directories, workspace files, then patch record.
([files.rs](../../src-tauri/src/services/runs/files.rs):1550-1638,
[files.rs](../../src-tauri/src/services/runs/files.rs):704-709)

The journal, snapshots, and patch record remain atomic because they are
recovery metadata under `.praide/runs/<runId>/patches/`, not workspace files.
The watcher hides `.praide/runs` before building events, so these paths never
reach Angular ([files.rs](../../src-tauri/src/services/runs/files.rs):454-460,
[files.rs](../../src-tauri/src/services/runs/files.rs):905-958,
[watcher.rs](../../src-tauri/src/services/watcher.rs):292-325).

**Do not change back:** workspace targets must stay in-place writes. The watcher
drops the atomic temp path, while the paired rename is collapsed into a rename
event; Angular sees a lone destination path as an `any` rename. Created and
modified files then miss their live update ([watcher.rs](../../src-tauri/src/services/watcher.rs):56-61,
[watcher.rs](../../src-tauri/src/services/watcher.rs):263-273,
[workspace-watcher.service.ts](../../src/app/core/services/file-system/workspace-watcher.service.ts):67-80).

The cost is that a crash during an in-place write can leave a partly written
target. The journal records paths and resulting hashes; snapshots let Discard
restore edited existing files, but there are no snapshots for created files.
Discard removes created files from the journal and restores edited files from
snapshots. The revert path still uses `atomic_write_file` to restore edited
files and overwritten empty files; it removes created files
([files.rs](../../src-tauri/src/services/runs/files.rs):1239-1298). A mid-write
I/O error leaves the journal and any file effects already made in place, stores
no patch record, and returns an `Io` error. Rollback is not implemented.

`pending` means the patch has been written to the workspace and awaits Keep or
Discard; nothing is permanent until Keep. `patch_apply` (Keep) requires a
pending patch with a readable, valid journal. It marks the patch `applied`,
bumps `rev`, sets `appliedAt`, removes the journal and snapshots, and emits
`patch:updated`; it does not write workspace files. A missing, unreadable, or
invalid journal returns `Corrupt` without changing the patch.

`patch_discard(runId, patchId, force=false)` accepts only `pending` patches.
Without a journal it retains the legacy status-only discard behavior. With a
journal, it verifies `schemaVersion` and snapshots, then preflights every
written path against its recorded hash. Missing or changed files return
`PatchConflict` listing the paths, without changing anything; a created file
already removed by the user is skipped. `force=true` bypasses hash conflicts
and reverts anyway.

Revert restores edited files from snapshots, restores overwritten empty files,
removes created files, then removes created directories in reverse order when
empty. Non-empty directories are left in place and reported in the host log.
Already-restored files and already-removed created files are no-ops, so a retry
can resume after a partial revert. If a revert step fails, the service returns
`Io` naming what was already reverted, leaves the patch pending, and retains
the journal. After a successful revert, it marks the patch `discarded`, bumps
`rev`, emits `patch:updated`, and deletes the journal and snapshots.

Run deletion and task deletion refuse to remove any run containing a pending
patch with a journal. They return `PatchConflict` and name the blocking
patches. Keep or Discard removes that guard. Pending legacy records without a
journal remain discardable, but Keep returns `Corrupt`; they do not need to be
deleted.

#### Secret deny list

Read, list, and patch paths deny `.git` and `.praide` components and these
case-insensitive file patterns: `.env`, `.env.*`, `.npmrc`, `.pypirc`,
`id_rsa*`, `id_ed25519*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`. Paths must be
relative and stay under the project root. This protects credentials and private
keys from script reads and patch proposals.

### Commands

| Command | Args | Result |
|---|---|---|
| `patch_list` | `runId?` | patch summaries newest first, without file texts |
| `patch_get` | `runId`, `patchId` | full patch record |
| `patch_discard` | `runId`, `patchId`, `force?` | revert and discard a pending patch; `force` defaults to false |
| `patch_apply` | `runId`, `patchId` | Keep a pending patch that was written by `patch.propose` |

Run and patch ids must match `[A-Za-z0-9-]{1,64}`.

### Events

`patch:created` and `patch:updated` carry patch summaries only: no file text
or search/replace content.

## 4. Angular

### API wrapper

`WorkApiService` provides typed workflow-choice and patch commands.

### Store signals

`PatchStore` caches summaries by `runId/patchId`, merges refresh results and
events by `createdAt` and status, and clears when the workspace changes.

### Store/facade methods

`PatchService` exposes `all`, `pending`,
`forTask(taskId)`, and `forRun(runId)` signals, plus `refresh()`,
`load(runId, patchId)`, `apply(runId, patchId)`, and
`discard(runId, patchId)`. Full patch records are cached up to 20 entries and
reloaded when the summary status changes.

## 5. Flows

### Frontend

Review recipe: list pending patches for a task, load a patch, and display its
`before` and `after` values as plain text. `patch.propose` has already written
pending files; Keep applies the patch record, while Discard reverts journaled
writes and may require force when files changed externally. In a run item, show
patch summaries in every status, including discarded, with the status label and
changed paths. Show Keep and Discard only for pending patches. Keep and Discard
errors, and discard conflict messages, are plain text; a discard conflict offers
Revert anyway (force) and Cancel without opening a modal. Patch handling does
not mutate node or tab stores.

## 6. Gaps

The run item exposes Keep/Discard but does not yet show full `before`/`after`
patch content.

## 7. Logic in the wrong layer

None.
