# Patches

## 1. Purpose and ownership

Scripts can propose patches, but the Rust host performs the workspace writes.
Only the user can Keep or discard patches through Tauri commands.

## 2. Data shapes

### Record

Patches are stored as
`.praide/runs/<runId>/patches/<n>.json`, with numbering starting at 1. Each
record uses camelCase and contains `id`, `runId`, `taskId`, `rev`,
`attempt` (default 1), `proposedEditCount` (default 0), optional `input`, `result`,
and `finishedAt`, `title`, optional `summary`, `status`, `createdAt`, optional
`appliedAt`, `files`, and default-empty `steps`. `input` contains `kind` (`task` or `feedback`),
`text`, `taskRev`, `taskHash`, and optional/default-empty `attachments`
entries containing a project-relative `path`. For task input, `text` is empty;
task content remains in `RunRecord.taskSnapshot`, identified by `taskHash`.
Feedback input stores the user's text verbatim, which may be empty when only
attachments are supplied. Input objects reject unknown fields; attachment
paths are validated when `run_start` receives feedback: paths must be unique,
project-relative existing files, confined to the project, and pass the
`files.read` deny list. Only paths are stored. `result` contains
`outcome` (`needs_review` or `failed`) and optional `summary` and `reason`.
Each step contains `subtaskId`, `startedAt`, optional `finishedAt`, optional
`result` with the same outcome, summary, and reason shape,
and `files` containing only `path` and `op`. Step text uses the same
1,000,000-byte validation ceiling as patch text. Legacy patch records with
`subtaskId` still load; it is ignored and is not written back. Legacy patch and
step `thinking` properties are ignored when loading and are never serialized.
`result.summary` is capped at 1,000,000 UTF-8 bytes; exceeding the cap returns
`Validation` without truncation.

Status serializes lowercase and is `running`, `pending`, `applied`,
`discarded`, or `failed`. Legacy records without `rev` load with revision 1,
and `"written"` records are read as `pending`. Missing legacy `attempt`
defaults to 1; missing `title` and `files` default to empty values. The existing
`run_start` record begins with an empty title and no files; the first
`patch.propose` supplies the title and summary. The
numbered filename `<n>.json` is the patch index; it is separate from the patch
UUID and there is no second index. Journals use `schemaVersion` 1; journals
written before that field was added are interpreted as version 1.
Each file entry contains `path`, `op` (`create` or `modify`), optional
`baseSha256`, optional `before`, and `after`.

Patches are capped at 100 per run, 50 edits, 20 distinct files, and 1 MiB of
resulting text per `patch.propose` call. A patch allows four calls in total:
200 edits, 80 distinct files, and 4 MiB of net resulting text. The persisted
`proposedEditCount` increments in the patch record write and enforces the
200-edit per-patch limit across processes. Retrying a failed patch without a
journal resets it; resuming a journaled failed patch preserves it.

Thinking is stored outside patch JSON in
`.praide/runs/<runId>/patches/<n>.thinking.jsonl`. Each append is one JSON line
containing `at`, `subtaskId` (null without an open step), and `text`. The
per-patch file ceiling is 4 MiB; each append is size-checked against the file
length without changing the patch rev or emitting an event. Thinking is
display-only and is excluded from `run.context`, `run.patches`, patch summaries,
events, `run.log`, `trace.jsonl`, and the RPC trace. Retry without a journal
deletes the thinking file; resume with a journal retains it.

## 3. Rust

### Services

#### RPC

The first `run_start` creates patch 1 with status `running`, task input, and
attempt 1 before spawning the workflow. Later starts reuse the latest run for
the task: failed patches reopen in place without a journal, or resume in place
with a journal; feedback or a changed task appends a patch after an applied or
discarded response. Pending patches conflict, running patches are active, and
identical input after a decided patch is rejected. Spawn failures mark only
the patch being started as `failed`. `patch.propose` accepts `title`, optional
`summary`, and edits, and merges each call into the current patch rather than
creating another record. The first call sets the title and summary. Replace edits
require an existing file or a file created earlier in the same patch, a
non-empty search string, and exactly one match in the evolving text. Multiple
replace edits on one file are applied in order. A write followed by replace on
the same new path is valid and the replace searches the staged write content.
Write edits replace a whole file. `insert` inserts content before a 1-based
staged line and requires `expect` to match that line exactly, except at `N + 1`.
`replace_lines` replaces an inclusive 1-based range guarded by `expect`, the old
lines joined with `\n`; empty content deletes the range. Both line operations
require an existing file or one staged by an earlier edit and use the staged
text at that point in the edit sequence. Guard matching ignores a trailing `\r`.
Inserted/replacement content uses the file's first line terminator (CRLF when
the first terminator is CRLF, otherwise LF); untouched line endings remain as-is.
Write edits replace a whole file. A path's first touch determines its net
`op`, `before`, and `baseSha256`; later touches use the current resulting hash
as their base and replace only `after`. A path first created remains a create.

Before each write, `patch.propose` rejects paths touched by a different
pending patch in the same run, then preflights every operation against the
current workspace state. Modify entries must match the current resulting hash;
create entries may target an absent file or an empty file, but non-empty files
and directories conflict. Missing parent directories for created files count
as implicit directory creation. Paths are confined to the project and use the
same secret deny list as `files.read`.

After preflight, snapshots are written only for first-touched existing files.
The journal is atomically replaced with the original snapshots and latest
resulting hashes, preserving created directories in creation order without
duplicates. The service then creates directories and writes workspace targets
in place with `fs::write`; after that succeeds, it atomically stores the
updated patch record. Each call follows: preflight, snapshots and journal,
directories, workspace files, then patch record.
([files.rs](../../src-tauri/src/services/runs/files.rs))

The journal, snapshots, and patch record remain atomic because they are
recovery metadata under `.praide/runs/<runId>/patches/`, not workspace files.
The watcher hides `.praide/runs` before building events, so these paths never
reach Angular ([files.rs](../../src-tauri/src/services/runs/files.rs):454-460,
[files.rs](../../src-tauri/src/services/runs/files.rs):905-958,
[watcher.rs](../../src-tauri/src/services/watcher.rs):292-325).

**Do not change back:** all workspace-target writes, including `patch.propose`
and Discard restoration of edited and overwritten-empty files, must stay
in-place writes. The watcher drops the atomic temp path, while the paired rename
is collapsed into a rename event; Angular sees a lone destination path as an
`any` rename. Created and modified files then miss their live update
([watcher.rs](../../src-tauri/src/services/watcher.rs):56-61,
[watcher.rs](../../src-tauri/src/services/watcher.rs):263-273,
[workspace-watcher.service.ts](../../src/app/core/services/file-system/workspace-watcher.service.ts):67-80).

The cost is that a crash during an in-place write can leave a partly written
target. If a partial write matches neither the journal's resulting hash nor
the original hash, Discard without force reports the path as a `PatchConflict`;
force restores the first-touch original state (from the snapshot for edited
files). A conflict leaves the journal and snapshots available for force or
retry. Snapshots let Discard restore edited existing files, but there are no
snapshots for created files. Discard restores edited and overwritten-empty
files in place, then removes created files and directories. A mid-write I/O
error leaves the journal, the previous patch record, and file effects already
made in place, then returns `Io`.

Final status follows the host run outcome: `needs_review` yields `pending`
when the patch has files and `applied` otherwise; failure yields `failed`.
Status changes increment `rev` and emit `patch:updated`. `patch_apply` (Keep)
accepts `pending` patches and `failed` patches with a valid journal; it marks
the patch `applied`, sets `appliedAt`, and removes the journal and snapshots.
For a failed patch, `result.outcome` remains `failed`. A missing, unreadable,
or invalid journal returns `Corrupt` without changing the patch.

`patch_discard(runId, patchId, force=false)` accepts `pending` patches and
`failed` patches with a journal. A pending legacy patch without a journal
retains status-only discard behavior; a failed patch without a journal cannot
be kept or discarded. With a journal, it verifies `schemaVersion` and
snapshots, then preflights every written path against its recorded hash.
Missing or changed files return `PatchConflict` listing the paths without
changing anything; a created file already removed by the user is skipped.
`force=true` bypasses hash conflicts and reverts anyway.

Revert restores edited files from snapshots and overwritten empty files with
the same in-place workspace write as `patch.propose`, removes created files,
then removes created directories in reverse order when empty. Non-empty
directories are left in place and reported in the host log. Already-restored
files and already-removed created files are no-ops, so a retry can resume after
a partial revert. If a revert step fails, the service returns `Io` naming what
was already reverted, leaves the status unchanged, and retains the journal and
snapshots. After the whole revert succeeds, it marks the patch `discarded`,
bumps `rev`, emits `patch:updated`, and deletes the journal and snapshots.

Run deletion and task deletion refuse to remove any run containing a patch
journal, regardless of patch status. They return `PatchConflict` and name the
blocking patches. Keep or Discard removes that guard.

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
| `patch_view` | `runId`, `patchId` | patch metadata and changed paths without file contents |
| `patch_thinking` | `runId`, `patchId`, `offset` | one page of thinking entries, next byte offset, and reset state |
| `patch_discard` | `runId`, `patchId`, `force?` | revert and discard a pending or journaled failed patch; `force` defaults to false |
| `patch_apply` | `runId`, `patchId` | Keep a pending patch or a failed patch with a valid journal |

Run and patch ids must match `[A-Za-z0-9-]{1,64}`.

Patch summaries returned by `patch_list`, `patch_apply`, and `patch_discard`,
the flattened summary fields in `patch_get`, and `patch:created`/`patch:updated`
events contain `id`, `runId`, `taskId`, `rev`, `title`, optional `summary`,
`status`, `createdAt`, optional `appliedAt`, and `journaled`. `journaled` is
true exactly when the patch's journal exists as the summary is built; it is not
stored in the patch record. Old summary payloads without `journaled`
deserialize as false. `patch_list` ignores file contents and accepts create
entries without `before`/`baseSha256`, modify entries with them, legacy records
without a `files` field, and records with an empty `files` array; each returns
the same summary as the full record.

### Events

`patch:created` and `patch:updated` carry patch summaries only: no file text
or search/replace content. This includes `journaled`; Keep and Discard events
carry false after their journal is removed. Every status change increments the
patch `rev` and emits `patch:updated` with the new revision.

## 4. Angular

### API wrapper

`WorkApiService` provides typed workflow-choice and patch commands.

### Store signals

`PatchStore` caches summaries by `runId/patchId`, merges refresh results and
events only when an incoming summary has a higher `rev` than the cached
summary. Equal or lower revisions are ignored; legacy summaries without `rev`
load as revision 1. Refresh and event updates use the same per-patch rule, and
the store clears when the workspace changes.

### Store/facade methods

`PatchService` exposes `all`, `pending`,
`forTask(taskId)`, and `forRun(runId)` signals, plus `refresh()`,
`load(runId, patchId)`, `view(runId, patchId)`, `thinking(runId, patchId, offset)`,
`apply(runId, patchId)`, and `discard(runId, patchId)`. Thinking reads return one
page and its `nextOffset`; callers pass that offset back to continue. Full patch
records are cached up to 20 entries and reloaded when the summary status changes.
The task timeline starts reading thinking when a patch appears, polls for appended
entries while it is running, and displays the thinking block before its result.
For patches with steps, each step displays its own result summary; the combined
run summary is not repeated as a patch summary.

## 5. Flows

### Frontend

Review recipe: list pending patches for a task, load a patch, and display its
`before` and `after` values as plain text. `patch.propose` has already written
pending files; Keep applies the patch record, while Discard reverts journaled
writes and may require force when files changed externally. In a run item, show
patch summaries in every status, including discarded, with the status label and
changed paths. The host also accepts Keep and Discard for failed patches when
`journaled` is true; the current run-item controls remain limited to pending
patches. Keep and Discard errors, and discard conflict messages, are plain text;
a discard conflict offers Revert anyway (force) and Cancel without opening a
modal. Patch handling does not mutate node or tab stores.

## 6. Gaps

The run item exposes Keep/Discard only for pending patches and does not yet show
full `before`/`after` patch content.

## 7. Logic in the wrong layer

None.
