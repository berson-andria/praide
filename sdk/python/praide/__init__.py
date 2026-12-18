from __future__ import annotations

import json
import os
import sys
from dataclasses import dataclass
from typing import Any, TypedDict

__version__ = "0.5.0"
API_VERSION = 1


class PatchAttachment(TypedDict):
    path: str


class PatchInput(TypedDict):
    kind: str
    text: str
    attachments: list[PatchAttachment]
    taskRev: int
    taskHash: str


class ConversationSummary(TypedDict):
    text: str
    upToPatch: int
    updatedAt: int


class StepView(TypedDict, total=False):
    subtaskId: str
    result: dict[str, Any] | None
    files: list[dict[str, str]]


class PatchRecordView(TypedDict, total=False):
    index: int
    status: str
    attempt: int
    input: PatchInput | None
    result: dict[str, Any] | None
    files: list[dict[str, str]]
    steps: list[StepView]
    createdAt: int
    finishedAt: int | None


class PatchInfo(TypedDict):
    index: int
    input: PatchInput
    resumed: bool
    files: list[dict[str, str]]
    steps: list[StepView]


class RunContext(TypedDict):
    runId: str
    taskId: str | None
    workflow: str
    attempt: int
    patch: PatchInfo
    patchCount: int
    resume: dict[str, Any]
    summary: ConversationSummary | None

_is_praide_run = "PRAIDE_RUN_ID" in os.environ
if _is_praide_run:
    _rpc_stdout_fd = os.dup(1)
    _rpc_stdin_fd = os.dup(0)
    os.dup2(2, 1)
    _devnull_fd = os.open(os.devnull, os.O_RDONLY)
    os.dup2(_devnull_fd, 0)
    os.close(_devnull_fd)
    _rpc_stdout = os.fdopen(_rpc_stdout_fd, "w", encoding="utf-8", newline="\n")
    _rpc_stdin = os.fdopen(_rpc_stdin_fd, "r", encoding="utf-8", newline="\n")
    sys.stdout = sys.stderr
else:
    _rpc_stdout = None
    _rpc_stdin = None

_request_id = 0
_hello_complete = False
_host_closed = False
_pending_progress_notifications = []


def _truncate(value, limit):
    if value is None or len(value) <= limit:
        return value
    return value[: limit - 1] + "…"


class PraideError(Exception):
    def __init__(self, code, message, rpc_code=None):
        self.code = str(code)
        self.message = message
        self.rpc_code = rpc_code
        super().__init__(f"{code}: {message}")


def _send(method, params, on_progress=None):
    global _request_id, _host_closed
    _request_id += 1
    request_id = _request_id
    request = {
        "jsonrpc": "2.0",
        "id": request_id,
        "method": method,
        "params": params,
    }
    line = json.dumps(request, separators=(",", ":"), ensure_ascii=False) + "\n"
    encoded = line.encode("utf-8")
    if len(encoded) > 1_000_000:
        raise PraideError("RequestTooLarge", f"request too large: {len(encoded)} bytes, limit 1000000")
    try:
        _rpc_stdout.write(line)
        _rpc_stdout.flush()
    except (OSError, BrokenPipeError):
        _host_closed = True
        sys.exit(1)

    progress_error = None
    while True:
        pending = next(
            (
                index
                for index, item in enumerate(_pending_progress_notifications)
                if (item.get("params") or {}).get("requestId") == request_id
            ),
            None,
        )
        if pending is not None:
            response = _pending_progress_notifications.pop(pending)
        else:
            line = _rpc_stdin.readline()
            if not line:
                _host_closed = True
                sys.exit(1)
            try:
                response = json.loads(line)
            except json.JSONDecodeError as error:
                raise PraideError("ProtocolError", "The host returned invalid JSON") from error
        if response.get("method") == "models.progress":
            notification = response.get("params") or {}
            if notification.get("requestId") == request_id:
                text = notification.get("text")
                if on_progress is not None and isinstance(text, str):
                    try:
                        on_progress(text)
                    except Exception as error:
                        progress_error = error
            else:
                _pending_progress_notifications.append(response)
            continue
        break
    if response.get("id") != request_id and not (response.get("id") is None and "error" in response):
        raise PraideError("ProtocolError", "The host returned a mismatched request id")
    if "error" in response:
        error = response["error"]
        details = error.get("data")
        if not isinstance(details, dict):
            details = {}
        numeric_code = error.get("code")
        code = details.get("code")
        if code is None:
            code = {-32700: "ParseError", -32600: "InvalidRequest", -32601: "MethodNotFound", -32602: "InvalidParams"}.get(numeric_code, "RpcError")
        raise PraideError(
            code,
            details.get("message", error.get("message", "RPC error")),
            numeric_code if isinstance(numeric_code, int) else None,
        )
    if "result" not in response:
        raise PraideError("ProtocolError", "The host returned no result")
    if progress_error is not None:
        raise progress_error
    return response["result"]


def call(method, params=None, on_progress=None):
    global _hello_complete
    if not _is_praide_run:
        raise PraideError(
            "NotRunningUnderPraide",
            "RPC calls require a Praide workflow; use praide_mock (python -m praide_mock) to test outside the app.",
        )
    if method != "hello" and not _hello_complete:
        _send("hello", {"apiVersion": API_VERSION})
        _hello_complete = True
    result = _send(method, {} if params is None else params, on_progress=on_progress)
    if method == "hello":
        _hello_complete = True
    return result


@dataclass(frozen=True)
class ModelResponse:
    text: str
    finish_reason: str | None
    usage: dict
    model: str
    ms: int


class _Tasks:
    @staticmethod
    def get(task_id):
        return call("tasks.get", {"id": task_id})

    @staticmethod
    def list():
        return call("tasks.list")

    @staticmethod
    def propose(
        title,
        description=None,
        anchors=None,
        linked_note_ids=None,
        sub_tasks=None,
        depends_on=None,
        acceptance_criteria=None,
        presentation="notify",
    ):
        params = {"title": title}
        optional = {
            "description": description,
            "anchors": anchors,
            "linkedNoteIds": linked_note_ids,
            "subTasks": sub_tasks,
            "dependsOn": depends_on,
            "acceptanceCriteria": acceptance_criteria,
            "presentation": presentation,
        }
        params.update(
            {key: value for key, value in optional.items() if value is not None}
        )
        return call("tasks.propose", params)["proposalId"]

    @staticmethod
    def propose_batch(items, source_task_id=None, presentation="notify"):
        params = {"items": items, "presentation": presentation}
        if source_task_id is not None:
            params["sourceTaskId"] = source_task_id
        return call("tasks.propose_batch", params)["proposalId"]

    @staticmethod
    def propose_subtasks(task_id, items, presentation="notify"):
        return call(
            "tasks.propose_subtasks",
            {"taskId": task_id, "items": items, "presentation": presentation},
        )["proposalId"]


class _Proposals:
    @staticmethod
    def list():
        return call("proposals.list")


class _Notes:
    @staticmethod
    def get(note_id):
        return call("notes.get", {"id": note_id})

    @staticmethod
    def for_task(task_id):
        return call("notes.for_task", {"taskId": task_id})


class _Files:
    @staticmethod
    def read(path, max_bytes=None):
        params = {"path": path}
        if max_bytes is not None:
            params["maxBytes"] = max_bytes
        return call("files.read", params)

    @staticmethod
    def list(path="", max_entries=None):
        params = {"path": path}
        if max_entries is not None:
            params["maxEntries"] = max_entries
        return call("files.list", params)


class _Patch:
    @staticmethod
    def propose(title, edits, summary=None):
        params = {"title": title, "edits": edits}
        if summary is not None:
            params["summary"] = summary
        return call("patch.propose", params)

    @staticmethod
    def thinking(text):
        return call("patch.thinking", {"text": text})


class _Run:
    @staticmethod
    def context():
        return call("run.context")

    @staticmethod
    def patches(after=0, limit=20):
        params = {}
        if after is not None:
            params["after"] = after
        if limit is not None:
            params["limit"] = limit
        return call("run.patches", params)

    @staticmethod
    def set_summary(text, up_to_patch):
        return call(
            "run.set_summary",
            {"text": text, "upToPatch": up_to_patch},
        )

    @staticmethod
    def pending_steps():
        return _Run.context()["resume"]["pending"]

    @staticmethod
    def step_start(subtask_id):
        return call("step.start", {"subtaskId": subtask_id})

    @staticmethod
    def step_finish(subtask_id, outcome, summary=None, reason=None):
        params = {"subtaskId": subtask_id, "outcome": outcome}
        if summary is not None:
            params["summary"] = summary
        if reason is not None:
            params["reason"] = reason
        return call("step.finish", params)

    @staticmethod
    def step(subtask_id):
        return _Step(subtask_id)

    @staticmethod
    def finish(outcome, summary=None, reason=None):
        params = {"outcome": outcome}
        if summary is not None:
            params["summary"] = summary
        if reason is not None:
            params["reason"] = reason
        return call("run.finish", params)


class _Models:
    @staticmethod
    def list():
        return call("models.list")

    @staticmethod
    def complete(
        messages,
        model=None,
        max_tokens=None,
        temperature=None,
        stop=None,
        json=False,
        on_progress=None,
    ):
        params = {"messages": messages}
        optional = {
            "model": model,
            "maxTokens": max_tokens,
            "temperature": temperature,
            "stop": stop,
        }
        params.update(
            {key: value for key, value in optional.items() if value is not None}
        )
        if json:
            params["json"] = True
        if on_progress is not None:
            params["streamProgress"] = True
        result = call("models.complete", params, on_progress=on_progress)
        usage = result.get("usage") or {}
        return ModelResponse(
            text=result["text"],
            finish_reason=result.get("finishReason"),
            usage=usage,
            model=result["model"],
            ms=result["ms"],
        )


class _Step:
    def __init__(self, subtask_id):
        self.subtask_id = subtask_id
        self.summary = None

    def __enter__(self):
        run.step_start(self.subtask_id)
        return self

    def __exit__(self, exception_type, exception, traceback):
        if _host_closed or exception_type is SystemExit:
            return False
        if exception is None:
            run.step_finish(self.subtask_id, "needs_review", summary=self.summary)
        else:
            run.step_finish(
                self.subtask_id,
                "failed",
                reason=_truncate(str(exception), 500),
            )
        return False


def batch_item(key, title, description=None, anchors=None, linked_note_ids=None,
               sub_tasks=None, depends_on=None, depends_on_key=None,
               acceptance_criteria=None, branch=None):
    """Build a batch item. key is required; anchors is a list of
    {kind, path, label?, lineNumber?} dictionaries."""
    values = {"key": key, "title": title, "description": description,
              "anchors": anchors, "linkedNoteIds": linked_note_ids,
              "subTasks": sub_tasks, "dependsOn": depends_on,
              "dependsOnKey": depends_on_key,
              "acceptanceCriteria": acceptance_criteria, "branch": branch}
    return {name: value for name, value in values.items() if value is not None}


def edit_replace(path: str, search: str, replace: str) -> dict[str, str]:
    return {"op": "replace", "path": path, "search": search, "replace": replace}


def edit_write(path: str, content: str) -> dict[str, str]:
    return {"op": "write", "path": path, "content": content}


def edit_insert(path: str, line: int, content: str, expect: str | None = None) -> dict[str, Any]:
    """Insert content before a 1-based line; expect guards that line when supplied."""
    if not isinstance(line, int) or isinstance(line, bool) or line < 1:
        raise ValueError("line must be a positive integer")
    if expect is not None and not isinstance(expect, str):
        raise TypeError("expect must be a string or None")
    if not isinstance(content, str) or not content:
        raise ValueError("content must be a non-empty string")
    edit: dict[str, Any] = {"op": "insert", "path": path, "line": line, "content": content}
    if expect is not None:
        edit["expect"] = expect
    return edit


def edit_replace_lines(path: str, start: int, end: int, expect: str, content: str) -> dict[str, Any]:
    """Replace the inclusive 1-based line range guarded by exact expected text."""
    if not isinstance(start, int) or isinstance(start, bool) or start < 1:
        raise ValueError("start must be a positive integer")
    if not isinstance(end, int) or isinstance(end, bool) or end < start:
        raise ValueError("end must be an integer greater than or equal to start")
    if not isinstance(expect, str) or not isinstance(content, str):
        raise TypeError("expect and content must be strings")
    return {"op": "replace_lines", "path": path, "start": start, "end": end,
            "expect": expect, "content": content}


tasks = _Tasks()
proposals = _Proposals()
notes = _Notes()
files = _Files()
patch = _Patch()
run = _Run()
models = _Models()
