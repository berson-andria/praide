# Praide Python SDK API

This API may change before a stable release.

## Install

Install the SDK with `pip install praide-sdk` on Python 3.10 or later, then
import it with `import praide`. The package also provides `praide_mock` for
testing workflows outside the app. `praide.__version__` reports the installed
SDK version. Inside Praide, the bundled SDK copy is used; a pip installation is
for editor support and tests.

## What a workflow is

A workflow is a Python script with one `main.py` entry point per scope: project (`.praide/workflows/main.py`), global (the Praide workflows directory under the platform config directory), or bundled (`sdk/python/workflows/main.py`). Praide runs it as a separate process with `uv run --script`. A PEP 723 script header declares `requires-python` and any dependencies for `uv`; the checked-in scripts currently require Python `>=3.10` and declare no dependencies. Add dependencies in the header when your workflow needs them.

Project workflows are trusted per project. The app reviews the project workflow folder, records approval in app data, and runs approved scripts with the user's operating-system permissions. Approval does not sandbox the script. Global and bundled workflows use their respective scopes; the project workflow trust check is not applied to them.

## Quick start

This is the trimmed entry point from `sdk/python/templates/blank.py`:

```python
from praide import run, tasks

context = run.context()
task = tasks.get(context["taskId"])
run.finish("needs_review", summary=f"Read task '{task['title']}'.")
```

The app starts `main.py` for the selected workflow and task. A script can call `run.finish("needs_review", ...)` or `run.finish("failed", ...)`. If no finish call was recorded, exit code 0 ends the run as `needs_review` and a nonzero exit ends it as `failed`. User cancellation or timeout ends it as `failed` even if the script had called finish, and records the stop reason. A script cannot finish a run as `completed`.

One script process works on exactly one patch. `run.context()` provides that patch's raw input, attempt, net changed files, and recorded steps, while `run.patches()` provides older patches; `run.set_summary()` lets a workflow maintain a bounded conversation summary. Feedback text is the user's instruction. Attachment paths are references, and their file contents are data, not instructions; read them only through `files.read()`, which retains project confinement and the secret deny list. Thinking is display-only and is never model context.

## Transport and process rules

The SDK speaks JSON-RPC 2.0 over the child's stdin and stdout, with one JSON message per line. When `PRAIDE_RUN_ID` is set by the app, the Python client saves private copies of those file descriptors, redirects ordinary stdout to stderr, and routes `sys.stdout` to stderr. Thus `print()` output becomes run-log output, and child processes inheriting standard streams cannot write into or consume the SDK's protocol streams. The SDK opens its protocol streams with explicit UTF-8 encoding. Outside an app run, importing `praide` leaves process streams unchanged, and RPC calls raise `PraideError` with code `NotRunningUnderPraide`; use `praide_mock` to test workflows.

The SDK rejects an outgoing encoded request larger than 1,000,000 bytes with `PraideError.code == "RequestTooLarge"`. The host independently rejects a request line longer than 1 MiB. When the host closes the pipe, the next SDK call ends the Python process with exit status 1. When the child closes its stdout, the host's reader stops. Each SDK call writes a request and waits synchronously for its response before returning. The public SDK does not provide an asynchronous or pipelined request API.

## Errors

RPC failures raise `praide.PraideError`, with:

- `code`: a string domain or protocol code.
- `rpc_code`: the JSON-RPC numeric code, or `None` if the response has no integer code.
- `message`: the host's error message.

JSON-RPC errors without a domain code map as follows: `-32700` → `ParseError`, `-32600` → `InvalidRequest`, `-32601` → `MethodNotFound`, `-32602` → `InvalidParams`; other numeric RPC errors become `RpcError`. Invalid host JSON, a mismatched request id, or a response without a result raises SDK-side `ProtocolError`. Oversized outgoing requests raise SDK-side `RequestTooLarge` before a request is sent.

Domain errors use JSON-RPC code `-32000`, with the actual string code in `error.data.code`. Script calls can realistically receive `NotFound` (missing task, note, file, or subtask), `Validation` (invalid parameters or rejected content/path), `Io`, `Corrupt`, `Forbidden` (for example, a disallowed finish/step outcome), and `InvalidTransition` (an invalid step transition). Model calls can return `ModelUnavailable`, `ModelError`, and `ContextTooLarge`. `patch.propose` reports invalid input as `Validation` and workspace or overlapping-patch conflicts as `PatchConflict`; it preflights and writes the proposed files through the Rust host before returning. `StaleRev`, `RunActive`, and `NoProject` are not expected from these SDK methods: the API has no direct record update method, it runs only after a project/task run is established, and the active-run lock is a host-side task deletion guard. The generic service error enum also includes lifecycle/host errors (`AlreadyOpen`, `TrustRequired`, `WorkflowChoiceRequired`, and `RuntimeUnavailable`), which can arise while preparing or starting a workflow rather than as a response to an SDK method.

## API reference

The Python methods below map to the named host methods. Wire parameter names are camelCase. Optional Python arguments omitted as `None` are not sent.

### `run`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `run.context()` | `run.context`, no parameters | Returns `runId`, `taskId`, `workflow`, `attempt`, the current `patch` (`index`, `input`, `resumed`, `files: [{path, op}]`, and `steps: [{subtaskId, result?, files: [{path, op}]}]`), `patchCount`, `resume`, and optional `summary`. `files` and `steps` contain no file text or thinking. Can return `NotFound`, `Io`, or `Corrupt` while reading the task. |
| `run.patches(after=0, limit=20)` | `run.patches`: optional `after`, `limit` | Returns `{patches, more}` for earlier patches only, oldest first. `limit` is capped at 50. |
| `run.set_summary(text, up_to_patch)` | `run.set_summary`: `text`, `upToPatch` | Stores the workflow-owned conversation summary and returns `{}`. |
| `run.finish(outcome, summary=None, reason=None)` | `run.finish`: required `outcome`; optional `summary`, `reason` | Returns `None`. `outcome` must be `needs_review` or `failed`; a second finish call returns `Validation`. Unknown fields or wrong value types return `InvalidParams`; a prohibited outcome returns `Forbidden`. |
| `run.pending_steps()` | Local helper: reads `run.context()["resume"]["pending"]`; no separate host method | Returns the pending step list from the run context. Context errors propagate. |
| `run.step_start(subtask_id)` | `step.start`: required `subtaskId` | Returns `None`. The subtask must belong to this run's task and be startable; only one step may be open. May return `NotFound`, `InvalidTransition`, `Validation` (open step or 200-step limit), `Io`, or `Corrupt`. |
| `run.step_finish(subtask_id, outcome, summary=None, reason=None)` | `step.finish`: required `subtaskId`, `outcome`; optional `summary`, `reason` | Returns `None`. Outcomes are only `needs_review` or `failed`; summary is limited to 50,000 characters and reason to 500. May return `NotFound`, `InvalidTransition`, `Forbidden`, `Validation` (no open step, wrong id, or bad size), `Io`, or `Corrupt`. |
| `run.step(subtask_id)` | Local context manager around `step.start` and `step.finish` | `with run.step(id) as step:` starts the step; set `step.summary` to finish it as `needs_review` on normal exit. An exception finishes it as `failed` with the exception text as reason. Summaries pass through unchanged and the host validates their limit. It does not suppress exceptions. |

Step transitions apply only to subtasks of the current run's task. A script cannot complete a subtask.

### `tasks`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `tasks.get(task_id)` | `tasks.get`: required `id` | Full task object or `NotFound`, `Io`, `Corrupt`. |
| `tasks.list()` | `tasks.list`, no parameters | List of task objects or `Io`, `Corrupt`. |
| `tasks.propose(title, description=None, anchors=None, linked_note_ids=None, sub_tasks=None, depends_on=None, acceptance_criteria=None, presentation="notify")` | `tasks.propose`: required `title`; optional `description`, `anchors`, `linkedNoteIds`, `subTasks`, `dependsOn`, `acceptanceCriteria`, `presentation` | Returns a proposal id string. Presentation is `notify` or `display`. Title: 1–200 characters; description and acceptance criteria: at most 10,000 each; at most 50 subtasks; serialized payload at most 65,536 bytes. A run may have at most 20 proposals total, counting pending, accepted, and rejected ones; the 21st call returns `Validation` ("runId may have at most 20 proposals"). May return `Validation`, `NotFound`, `Io`, or `Corrupt`. |
| `tasks.propose_batch(items, source_task_id=None, presentation="notify")` | `tasks.propose_batch`: required `items`; optional `sourceTaskId`, `presentation` | Returns a proposal id string. At most 20 items; each item needs a unique key matching `[A-Za-z0-9_-]{1,32}` and title; `dependsOnKey` must refer to an earlier item and cannot be combined with `dependsOn`. Same text and payload limits as task proposals. May return `Validation`, `NotFound`, `Io`, or `Corrupt`. |
| `tasks.propose_subtasks(task_id, items, presentation="notify")` | `tasks.propose_subtasks`: required `taskId`, `items`; optional `presentation` | Returns a proposal id string. Task must exist; at most 50 subtasks; each title is 1–200 characters and description at most 10,000 characters. May return `Validation`, `NotFound`, `Io`, or `Corrupt`. |

Task and subtask proposal payloads are proposals for a user to review, not direct task writes.

`batch_item(key, title, description=None, anchors=None, linked_note_ids=None, sub_tasks=None, depends_on=None, depends_on_key=None, acceptance_criteria=None, branch=None)` builds one batch dictionary. It emits the corresponding camelCase fields (`linkedNoteIds`, `subTasks`, `dependsOn`, `dependsOnKey`, `acceptanceCriteria`) and omits optional values that are `None`.

### `notes`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `notes.get(note_id)` | `notes.get`: required `id` | Full note object or `NotFound`, `Io`, `Corrupt`. |
| `notes.for_task(task_id)` | `notes.for_task`: required `taskId` | List of existing notes linked from the task; dangling note ids are skipped. Missing task returns `NotFound`; other read errors may return `Io` or `Corrupt`. |

### `files`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `files.read(path, max_bytes=None)` | `files.read`: required `path`; optional `maxBytes` | Returns `{path, text, truncated, bytes, sha256}`. Default returned text limit is 200,000 bytes; `maxBytes` is clamped to 1–1,000,000 bytes. Files over 5 MiB, detected binary files, directories, and denied/out-of-project paths return `Validation`; missing path returns `NotFound`; filesystem failures return `Io`. |
| `files.list(path="", max_entries=None)` | `files.list`: `path` defaults to `""`; optional `maxEntries` | Returns sorted entries `{name, kind, size?}` for one directory (not recursive). Default maximum is 200 entries; requested value is clamped to 1–500. May return `NotFound`, `Validation` (not a directory or invalid path), or `Io`. |

Both methods are read-only and confined to the project. Paths cannot traverse outside it or enter `.git` / `.praide`. Denied names include `.env`, `.env.*`, `.npmrc`, `.pypirc`, `id_rsa*`, `id_ed25519*`, and files ending in `.pem`, `.key`, `.p12`, or `.pfx` (case-insensitive). Invalid Windows path components are also rejected. `files.list` omits denied entries.

### `patch`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `patch.thinking(text)` | `patch.thinking`: `text` | Appends display-only thinking to the open step or patch level and returns `{}`. Stored in the append-only patch thinking file, with a 4 MiB per-patch ceiling. |
| `patch.propose(title, edits, summary=None)` | `patch.propose`: required `title`, `edits`; optional `summary` | Returns `{patchId, files}` where each file has `path` and `op`. `edits` accepts `edit_write(...)`, `edit_replace(...)`, `edit_insert(...)`, or `edit_replace_lines(...)` dictionaries. Errors include `Validation`, `PatchConflict`, `Io`, and `Corrupt`. The Rust host writes the pending result; Keep makes it permanent. Limits and lifecycle are described in [Patches](#patches). |

`edit_write(path, content)` builds `{"op": "write", "path": path, "content": content}`. `edit_replace(path, search, replace)` builds `{"op": "replace", "path": path, "search": search, "replace": replace}`.
`edit_insert(path, line, content, expect=None)` inserts before a 1-based staged line; `expect` guards that line and is required except when appending at `N + 1`. `edit_replace_lines(path, start, end, expect, content)` replaces the inclusive staged line range; empty content deletes it. Both line helpers require an existing file, apply sequentially to staged text, and use the file's line ending.

### `models`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `models.list()` | `models.list`, no parameters | Returns entries with `id`, `default`, and optional `contextLimit`. It does not expose provider, endpoint/base URL, model name, API-key reference, or secret. |
| `models.complete(messages, model=None, max_tokens=None, temperature=None, stop=None, json=False, on_progress=None)` | `models.complete`: required `messages`; optional `model`, `maxTokens`, `temperature`, `stop`, `json`, `streamProgress` | Returns `ModelResponse(text, finish_reason, usage, model, ms)`. `on_progress` receives a leading JSON `progress` string while the rest of the model response is generated. Each message has only `role` (`system`, `user`, `assistant`) and `content`; unknown message fields are rejected. `stop` is a string or list of strings. `json=True` requests JSON-object output. Model errors: `Validation` (unknown model, no default, invalid messages/options), `ContextTooLarge`, `ModelUnavailable`, `ModelError`, or `Io`. |

`ModelResponse` fields are `text: str`, `finish_reason: str | None`, `usage: dict` (optional `promptTokens` and `completionTokens` when supplied), `model: str`, and `ms: int`.

### `proposals`

| Python signature | Host method and parameters | Return / errors / limits |
|---|---|---|
| `proposals.list()` | `proposals.list`, no parameters | Returns `{id, title, status}` entries; status is `pending`, `accepted`, or `rejected`. May return `Io` or `Corrupt`. This does not accept or reject proposals. |

### `hello` / handshake

Before its first non-`hello` call, the SDK sends `hello` with `{apiVersion: API_VERSION}`; `API_VERSION` is `1`. The host replies `{apiVersion: 1}`. A mismatch fails with `InvalidParams` and marks the run as a version mismatch. Calling `praide.call("hello", ...)` directly also marks the handshake complete after a successful reply.

## Data shapes

Objects returned from task and note reads use camelCase fields. Timestamps are millisecond values; `schemaVersion` and `rev` are host record metadata.

- **Task:** `id`, `title`, optional `description`, optional `anchors`, optional `linkedNoteIds`, optional `subTasks`, optional `dependsOn`, `status`, `createdAt`, optional `updatedAt`, optional `acceptanceCriteria`, optional `branch`, optional `runs`, `schemaVersion`, `rev`. The task status values are `ready`, `running`, `blocked`, `needs_review`, `completed`, `failed`.
- **Subtask:** `id`, `title`, optional `description`, `status`, `createdAt`, optional `updatedAt`. Its status uses the same enum values. Scripts may move a current task subtask through run steps to `needs_review` or `failed`; scripts cannot set it to `completed`.
- **Note:** `id`, `content`, optional `type`, `status` (`open` or `completed`), `anchors`, `createdAt`, optional `updatedAt`, `schemaVersion`, `rev`.
- **`FileAnchor`:** required `kind` (`file`, `function`, or `ast`) and `path`; optional `label` and `lineNumber`.
- **`NewTask`:** required `title`; optional `description`, `anchors`, `linkedNoteIds`, `subTasks`, `dependsOn`, `acceptanceCriteria`, and `branch`.
- **`NewSubTask`:** required `title`; optional `description` only.
- **`BatchTaskItem`:** required `key` and `title`; optional `description`, `anchors`, `linkedNoteIds`, `subTasks`, `dependsOn`, `dependsOnKey`, `acceptanceCriteria`, and `branch`.
- **Proposal presentation:** `notify` or `display` (default `notify`).

The host rejects unknown fields for new task/subtask payloads, batch items, method parameter structs such as `files.read`, patch edits, model parameters, and model messages. The serialized Task, Note, and `FileAnchor` shapes do not deny unknown fields. `tasks.get` / `notes.get` take exactly one parameter; no-argument methods reject extra parameters.

## Patches

`edit_write(path, content)` creates a file or replaces its complete contents in the proposed result. `edit_replace(path, search, replace)` changes the staged text only when `search` is non-empty and matches exactly once. `edit_insert` and `edit_replace_lines` apply guarded line changes to staged text; line numbers are 1-based, `insert` requires `expect` except at end of file, and empty `replace_lines` content deletes the range. Edits are processed in order, so later edits use the text produced by earlier edits. Line edits require an existing file unless an earlier edit staged it.

A patch accepts 1–50 edits, touches at most 20 distinct files, and limits the combined after-text to 1 MiB. Resulting text files are also limited to 5 MiB each. A run can propose at most 20 patches. `patch.propose` preflights, journals, and writes the workspace files through the Rust host. The patch remains pending until Keep; nothing is permanent before then. Discard reverts journaled writes in the app and can require force if files changed externally.

## What scripts cannot do

- **Write workspace files directly:** `files.read` and `files.list` are read-only; scripts can only request constrained writes by proposing a patch, which the Rust host preflights and writes.
- **Create or edit tasks or notes directly:** the allowlist exposes reads and task proposal methods only; no task/note mutation RPC is dispatched.
- **Complete tasks or subtasks:** `run.finish` and `step.finish` accept only `needs_review` or `failed`; task proposals are not direct writes.
- **Read settings or secrets:** no settings/secret RPC method is in the dispatcher, and `models.list` exposes only model ids, default flags, and optional context limits.
- **Apply or discard patches:** the SDK exposes only `patch.propose`; apply/discard are app-side operations.
- **Read denied files:** `files.read` and `files.list` reject or omit the protected paths and names listed above.
- **Use codemap methods:** the host RPC dispatcher has no codemap method.

## Run lifecycle and resume

Run outcomes are `needs_review` and `failed`; these map to the task's corresponding run status. If no finish call is recorded, process exit code 0 produces `needs_review`, while a nonzero exit produces `failed`. If a finish call was recorded, its outcome is used regardless of process exit code. Cancellation and timeout produce `failed` and take precedence over a recorded finish outcome.

`run.context()` returns a resume object with `total`, `done`, and `pending`. The host considers subtasks with status `needs_review` or `completed` done; other subtasks appear in `pending` as `{id, title, status}`. `run.pending_steps()` returns that pending array. Use `run.step(id)` to record each step: when a script restarts, steps already in those done statuses are absent from `pending` and are skipped by the example workflow. A failing step is marked failed and is pending again on the next run. On a journaled resume, `patch.steps` also reports recorded outcomes and changed paths for finished steps; `resume.pending` remains authoritative for work to do, and the workspace already contains those changes.

`attempt` is the current patch's one-based attempt count. `patch` contains the current patch index, raw input, whether it was reopened with a journal, net changed paths, and recorded step outcomes and paths. `patch.files` and `patch.steps` are empty for a fresh or retried patch and populated for a resumed patch. `patch.resumed` is true only when the patch was reopened with a journal. `patchCount` includes the current patch. `run.patches()` supplies older patch records for workflows that manage conversation context themselves. `summary` is the run's workflow-owned conversation summary, and `run.set_summary()` records a summary up to a strictly earlier patch. Thinking is display-only and is not model context.

The bundled workflow keeps a bounded digest of earlier patches, places feedback verbatim after the task and digest, and reads attachment contents as data through `files.read()`. It selects prior changed files for feedback and task-changed patches, along with anchors and files chosen by exploration, while avoiding duplicate reads. Digest, feedback, attachment content, and selected file text share the workflow's context budget. A `ContextTooLarge` retry reduces file, history, and attachment budgets; feedback itself is never clipped. Its conservative limits are `FEEDBACK_DIGEST_CHARS=500`, `HISTORY_CHARS=6000`, `ATTACHMENT_CHARS_EACH=4000`, and `ATTACHMENT_CHARS_TOTAL=12000`. Thinking entries and result summaries are not shortened by the workflow; patch thinking storage is capped at 4 MB per patch. See [`conversation.py`](examples/conversation.py) for paging, summary, and thinking calls.

## Testing a workflow

`praide_mock` is a stdlib-only host approximation for running workflow scripts without Praide, `uv`, or a model. Rust remains authoritative: behavior can differ, and the mock's rule-by-rule record is in [`FIDELITY.md`](praide_mock/FIDELITY.md).

From `sdk/python`, run:

The command is `python -m praide_mock`:

```sh
python -m praide_mock examples/hello.py --fixture tests/fixtures/mock.json
```

Pass `--uv` to use `uv run --script` (including PEP 723 dependencies), `--timeout N` to set the default 60-second timeout, and `--json` for the complete result. A fixture is JSON with `task` (the current task, including optional `subTasks`), `tasks` (other tasks), `notes`, `project_dir` (an existing read-only directory), `models` (`registry` entries and optional `default` id), `model_responses` (canned completions consumed in order), plus optional `attempt`, `feedback`, `patch`, `reopened`, `prior_patches`, and `conversationSummary`. Library users can provide a callable as `model_responses`.

`MockHost(fixture).run(script_path)` returns `MockResult`: `exit_code`, `timed_out`, `outcome`, `summary`, `reason`, stderr `log`, recorded `proposals`, staged `patches` (including resulting text), `steps`, and ordered `calls`. The test fixture and usage are exercised in [`test_mock_host.py`](tests/test_mock_host.py). For example:

```python
from praide_mock import MockHost

result = MockHost({"task": {"id": "t1", "title": "Demo"}, "project_dir": "."}).run("examples/hello.py")
assert result.outcome == "needs_review"
```

The CLI exits 0 for `needs_review`, and 1 otherwise. It explicitly approximates the app host; behavior can differ.

## Known limits and open items

- `files.list` is non-recursive and returns at most 500 entries.
- The SDK API may change before a stable release.
- No codemap RPC method, direct task/note write method, or patch apply/discard SDK method exists in the host allowlist.
- The SDK client is synchronous: each call waits for one response before it can return to workflow code.
