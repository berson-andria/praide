# Patches

## 1. Purpose and ownership

Scripts can propose patches, but the Rust host performs the workspace writes.
Only the user can Keep or discard patches through Tauri commands.

## 2. Data shapes

### Record

Patches are stored as
`.praide/runs/<runId>/patches/<n>.json`, with numbering starting at 1. Each
record uses camelCase and contains `id`, `runId`, `taskId`, `rev`, optional
`subtaskId`, `title`, optional `summary`, `status`, `createdAt`, optional
`appliedAt`, and `files`. Status is `pending`, `applied`, or `discarded`.
Legacy records without `rev` load with revision 1. Legacy `"written"` records
are read as `pending`. Journals use `schemaVersion` 1; journals written before
that field was added are interpreted as version 1.
Each file entry contains `path`, `op` (`create` or `modify`), optional
`baseSha256`, optional `before`, and `after`.

The open running subtask is recorded as `subtaskId` when one exists. Patches
are capped at 20 per run, 50 edits, 20 distinct files, and 1 MB of resulting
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

Before writing workspace files, the service atomically records a journal under
`.praide/runs/<runId>/patches/`, including created directories in creation
order, created files, overwritten empty files, hashes for all resulting files,
and snapshots plus original hashes for edited files. Files are then written
atomically and the pending patch record is stored. Patch writes are not
registered as watcher own-writes: final workspace paths are reported as
ordinary filesystem events so the frontend can refresh. The atomic temp file
uses a watcher-filtered name and is not reported as a workspace entry. Reverts
are reported the same way. A mid-write I/O error leaves
the journal and any completed writes in place, stores no patch record, and
returns an `Io` error naming the files and directories already written.
Rollback is not implemented.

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
