"""Run workflow scripts against an in-memory approximation of Praide's host."""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
import uuid
from dataclasses import dataclass
from pathlib import Path

ALLOW = {
    "hello",
    "files.read",
    "files.list",
    "patch.propose",
    "models.list",
    "models.complete",
    "run.context",
    "run.patches",
    "run.set_summary",
    "patch.thinking",
    "step.start",
    "step.finish",
    "tasks.get",
    "tasks.list",
    "tasks.propose",
    "tasks.propose_batch",
    "tasks.propose_subtasks",
    "proposals.list",
    "notes.get",
    "notes.for_task",
    "run.finish",
}


def _apply_line_edit(text, op, line, start, end, expect, content):
    first_lf = text.find("\n")
    term = "\r\n" if first_lf > 0 and text[first_lf - 1] == "\r" else "\n"
    lines, rest = [], text
    while "\n" in rest:
        raw, rest = rest.split("\n", 1)
        if raw.endswith("\r"):
            lines.append((raw[:-1], "\r\n"))
        else:
            lines.append((raw, "\n"))
    if rest:
        lines.append((rest, ""))

    def additions(final_ending):
        if not content:
            return []
        normalized = content.replace("\r\n", "\n").replace("\r", "\n")
        if normalized.endswith("\n"):
            normalized = normalized[:-1]
        parts = normalized.split("\n")
        return [(value, term if i + 1 < len(parts) or final_ending else "") for i, value in enumerate(parts)]

    if op == "insert":
        if not content:
            raise ValueError("insert content must not be empty")
        if line < 1 or line > len(lines) + 1:
            raise ValueError(f"line {line} is out of range")
        if line <= len(lines) and expect is None:
            raise ValueError("expect is required unless inserting at end of file")
        if expect is not None:
            actual = lines[line - 1][0] if line <= len(lines) else ""
            expected = expect.replace("\r\n", "\n").removesuffix("\r")
            if actual != expected:
                raise ValueError(f"line guard mismatch: actual '{actual[:200]}{'...' if len(actual) > 200 else ''}'")
        at = line - 1
        added = additions(not text or text.endswith("\n"))
        if at and not lines[at - 1][1]:
            lines[at - 1] = (lines[at - 1][0], term)
        if added and not added[-1][1] and at < len(lines):
            added[-1] = (added[-1][0], term)
        lines[at:at] = added
    else:
        if start < 1 or start > end or end > len(lines):
            raise ValueError(f"line range {start}..={end} is out of range")
        actual = "\n".join(value for value, _ in lines[start - 1:end])
        expected = expect.replace("\r\n", "\n").removesuffix("\r")
        if actual != expected:
            raise ValueError(f"line guard mismatch: actual '{actual[:200]}{'...' if len(actual) > 200 else ''}'")
        ending = lines[end - 1][1]
        added = additions(bool(ending))
        if added and not added[-1][1]:
            added[-1] = (added[-1][0], ending)
        lines[start - 1:end] = added
    return "".join(value + ending for value, ending in lines)
# Dispatcher and unknown-method contract: src-tauri/src/services/runs/rpc.rs:195-389.
# Line framing, UTF-8 and 1 MiB limit: src-tauri/src/services/runs/rpc.rs:88-119.
# Strict serde parameter structs / empty_params: src-tauri/src/services/runs/rpc.rs:24-70, 687-722.
# Finish and step rules: src-tauri/src/services/runs/rpc.rs:445-590, 724-806.
# File confinement, denials and limits: src-tauri/src/services/runs/files.rs:130-340.
# Proposal rules: src-tauri/src/services/proposal_service.rs:20-25, 1198-1388.
# Model validation and context handling: src-tauri/src/services/models/mod.rs:430-610.
NO_PARAMS = {"models.list", "run.context", "tasks.list", "proposals.list"}


class RpcFault(Exception):
    def __init__(self, code, message, rpc=-32000):
        self.code, self.message, self.rpc = code, message, rpc
        super().__init__(message)


@dataclass
class MockResult:
    exit_code: int
    timed_out: bool
    outcome: str
    summary: str | None
    reason: str | None
    log: str
    proposals: list
    patches: list
    steps: list
    calls: list


class MockHost:
    """Approximate the app host for local workflow tests; the real host is authoritative."""

    def __init__(self, fixture):
        if isinstance(fixture, (str, os.PathLike)):
            with open(fixture, encoding="utf-8") as f:
                fixture = json.load(f)
        self.fixture = fixture
        self.task = fixture.get("task", {})
        self.tasks = fixture.get("tasks", [])
        if isinstance(self.task, dict) and self.task:
            self.tasks = [self.task] + [
                x for x in self.tasks if x.get("id") != self.task.get("id")
            ]
        self.notes = fixture.get("notes", [])
        self.models = fixture.get("models", {})
        self.responses = fixture.get("model_responses", [])
        self.proposals, self.patches, self.steps, self.calls = [], [], [], []
        self.finish = None
        self.hello = False
        self.version_mismatch = False
        self.open_step = None
        self.project = Path(fixture.get("project_dir", ".")).resolve()
        self.run_id = str(uuid.uuid4())
        self.conversation_summary = (
            fixture.get("conversationSummary")
            or fixture.get("conversation_summary")
        )
        self.thinking_lines = []

    def _error(self, code, message, rpc=-32000):
        raise RpcFault(code, message, rpc)

    def _file(self, rel):
        if not isinstance(rel, str) or not rel or "\0" in rel:
            self._error("Validation", f"Path denied: {rel}")
        p = rel.replace("\\", "/")
        if p.startswith("/") or ":" in p or any(x == ".." for x in p.split("/")):
            self._error("Validation", f"Path denied: {rel}")
        parts = [x for x in p.split("/") if x]

        def denied(x):
            lo = x.lower()
            stem = x.split(".")[0].lower()
            return (
                lo in (".git", ".praide", ".env", ".npmrc", ".pypirc")
                or lo.startswith(".env.")
                or lo.startswith(("id_rsa", "id_ed25519"))
                or lo.endswith((".pem", ".key", ".p12", ".pfx"))
                or ":" in x
                or x.endswith((".", " "))
                or stem in ("con", "prn", "aux", "nul")
                or bool(re.fullmatch(r"(?:com|lpt)[0-9]", stem))
            )

        if any(denied(x) for x in parts):
            self._error("Validation", f"Path denied: {rel}")
        target = (self.project / Path(*parts)).resolve()
        try:
            target.relative_to(self.project)
        except ValueError:
            self._error("Validation", f"Path denied: {rel}")
        if any(denied(x) for x in target.relative_to(self.project).parts):
            self._error("Validation", f"Path denied: {rel}")
        return target, "/".join(parts)

    def _dispatch(self, m, p):
        if m not in ALLOW:
            self._error("MethodNotFound", "Method not found", -32601)
        if not isinstance(p, dict):
            self._error("InvalidRequest", "Invalid Request", -32600)
        if m in NO_PARAMS and p:
            self._error("InvalidParams", "expected value", -32602)

        def fields(allowed, required=()):
            if set(p) - set(allowed) or any(k not in p for k in required):
                self._error("InvalidParams", "invalid parameters", -32602)

        if m == "hello":
            fields(["apiVersion"], ["apiVersion"])
            if p["apiVersion"] != 1:
                self.version_mismatch = True
                self._error("InvalidParams", "SDK API version mismatch", -32602)
            self.hello = True
            return {"apiVersion": 1}
        if m == "run.context":
            subs = self.task.get("subTasks", []) or []
            done = [s for s in subs if s.get("status") in ("needs_review", "completed")]
            prior = (
                self.fixture.get("prior_patches")
                or self.fixture.get("priorPatches")
                or self.fixture.get("patches")
                or []
            )
            feedback = (
                self.fixture.get("feedback_patch")
                or self.fixture.get("feedbackPatch")
                or self.fixture.get("feedback")
            )
            patch_fixture = (
                self.fixture.get("patch")
                or self.fixture.get("currentPatch")
                or {}
            )
            current_patch = {}
            if feedback is not None:
                if isinstance(feedback, dict):
                    current_patch = feedback
                    input_value = feedback.get("input") or {
                        "kind": "feedback",
                        "text": feedback.get("text", ""),
                        "attachments": feedback.get("attachments", []),
                        "taskRev": feedback.get("taskRev", self.task.get("rev", 1)),
                        "taskHash": feedback.get("taskHash", ""),
                    }
                    attempt = feedback.get("attempt", 1)
                    resumed = feedback.get("resumed", False)
                    patch_index = feedback.get("index", len(prior) + 1)
                else:
                    input_value = {
                        "kind": "feedback",
                        "text": str(feedback),
                        "attachments": [],
                        "taskRev": self.task.get("rev", 1),
                        "taskHash": "",
                    }
                    attempt = self.fixture.get("attempt", 1)
                    resumed = bool(self.fixture.get("resumed", False))
                    patch_index = len(prior) + 1
            else:
                current_patch = patch_fixture
                input_value = patch_fixture.get("input") or {
                    "kind": "task",
                    "text": "",
                    "attachments": [],
                    "taskRev": self.task.get("rev", 1),
                    "taskHash": "",
                }
                attempt = patch_fixture.get(
                    "attempt", self.fixture.get("attempt", 1)
                )
                resumed = patch_fixture.get(
                    "resumed", bool(self.fixture.get("reopened", False))
                )
                patch_index = patch_fixture.get(
                    "index",
                    self.fixture.get("patchIndex", len(prior) + 1),
                )
            result = {
                "runId": self.run_id,
                "taskId": self.task.get("id", ""),
                "workflow": "mock",
                "attempt": attempt,
                "patch": {
                    "index": patch_index,
                    "input": input_value,
                    "resumed": resumed,
                    "files": current_patch.get("files", []),
                    "steps": current_patch.get("steps", []),
                },
                "patchCount": len(prior) + 1,
                "resume": {
                    "total": len(subs),
                    "done": len(done),
                    "pending": [
                        {
                            "id": s["id"],
                            "title": s["title"],
                            "status": s.get("status", "ready"),
                        }
                        for s in subs
                        if s not in done
                    ],
                },
            }
            if self.conversation_summary is not None:
                result["summary"] = self.conversation_summary
            return result
        if m == "run.patches":
            fields(["after", "limit"])
            after = p.get("after", 0)
            limit = p.get("limit", 20)
            if (
                not isinstance(after, int)
                or isinstance(after, bool)
                or after < 0
            ):
                self._error("InvalidParams", "after must be a non-negative integer", -32602)
            if (
                not isinstance(limit, int)
                or isinstance(limit, bool)
                or not 1 <= limit <= 50
            ):
                self._error("Validation", "limit must be between 1 and 50")
            prior = (
                self.fixture.get("prior_patches")
                or self.fixture.get("priorPatches")
                or self.fixture.get("patches")
                or []
            )
            current = (
                self.fixture.get("patchIndex")
                or self.fixture.get("patch", {}).get("index")
                or len(prior) + 1
            )
            candidates = [
                patch for patch in prior
                if isinstance(patch, dict)
                and patch.get("index", 0) > after
                and patch.get("index", 0) < current
            ]
            selected = candidates[:limit]
            return {"patches": selected, "more": len(candidates) > len(selected)}
        if m == "run.set_summary":
            fields(["text", "upToPatch"], ["text", "upToPatch"])
            if not isinstance(p["text"], str):
                self._error("InvalidParams", "text must be a string", -32602)
            if len(p["text"].encode("utf-8")) > 100000:
                self._error("Validation", "Conversation summary text exceeds 100,000 bytes")
            if (
                not isinstance(p["upToPatch"], int)
                or isinstance(p["upToPatch"], bool)
            ):
                self._error("InvalidParams", "upToPatch must be an integer", -32602)
            prior = (
                self.fixture.get("prior_patches")
                or self.fixture.get("priorPatches")
                or self.fixture.get("patches")
                or []
            )
            current = (
                self.fixture.get("patchIndex")
                or self.fixture.get("patch", {}).get("index")
                or len(prior) + 1
            )
            indexes = {
                patch.get("index")
                for patch in prior
                if isinstance(patch, dict)
            }
            if (
                p["upToPatch"] <= 0
                or p["upToPatch"] >= current
                or p["upToPatch"] not in indexes
            ):
                self._error(
                    "Validation",
                    "upToPatch must name an existing patch strictly below the current patch",
                )
            self.conversation_summary = {
                "text": p["text"],
                "upToPatch": p["upToPatch"],
                "updatedAt": int(time.time() * 1000),
            }
            return {}
        if m == "patch.thinking":
            fields(["text"], ["text"])
            if not isinstance(p["text"], str) or not p["text"]:
                self._error("Validation", "patch.thinking text must be non-empty")
            import json as _json
            subtask_id = None
            if self.open_step:
                subtask_id = self.open_step["subtaskId"]
            line = _json.dumps(
                {"at": int(time.time() * 1000), "subtaskId": subtask_id, "text": p["text"]},
                ensure_ascii=False,
                separators=(",", ":"),
            ).encode("utf-8") + b"\n"
            existing_len = sum(len(_json.dumps(x, ensure_ascii=False, separators=(",", ":")).encode("utf-8")) + 1 for x in self.thinking_lines)
            if existing_len + len(line) > 4 * 1000000:
                self._error("Validation", "Patch thinking exceeds 4,000,000 bytes")
            self.thinking_lines.append(
                {"at": int(time.time() * 1000), "subtaskId": subtask_id, "text": p["text"]}
            )
            return {}
        if m == "tasks.get":
            fields(["id"], ["id"])
            x = next((x for x in self.tasks if x.get("id") == p["id"]), None)
            if x is None:
                self._error("NotFound", f"Task {p['id']} not found")
            return x
        if m == "tasks.list":
            return self.tasks
        if m == "notes.get":
            fields(["id"], ["id"])
            x = next((x for x in self.notes if x.get("id") == p["id"]), None)
            if x is None:
                self._error("NotFound", f"Note {p['id']} not found")
            return x
        if m == "notes.for_task":
            fields(["taskId"], ["taskId"])
            t = next((x for x in self.tasks if x.get("id") == p["taskId"]), None)
            if t is None:
                self._error("NotFound", f"Task {p['taskId']} not found")
            ids = t.get("linkedNoteIds", []) or []
            return [n for n in self.notes if n.get("id") in ids]
        if m == "models.list":
            registry = self.models.get("registry", self.models.get("models", []))
            default = self.models.get("default", self.models.get("defaultModel"))
            return [
                {
                    k: v
                    for k, v in {
                        "id": x["id"],
                        "default": x["id"] == default,
                        "contextLimit": x.get("contextLimit"),
                    }.items()
                    if v is not None
                }
                for x in registry
            ]
        if m == "files.read":
            fields(["path", "maxBytes"], ["path"])
            path, name = self._file(p["path"])
            if not path.exists():
                self._error("NotFound", "No such file or directory (os error 2)")
            if not path.is_file():
                self._error("Validation", "Path is not a file")
            b = path.read_bytes()
            if len(b) > 5 * 1024 * 1024 or b[:8192].find(b"\0") >= 0:
                self._error("Validation", "binary or too large")
            limit = max(1, min(int(p.get("maxBytes", 200000)), 1000000))
            return {
                "path": name,
                "text": b[:limit].decode("utf-8", "replace"),
                "truncated": len(b) > limit,
                "bytes": len(b),
                "sha256": hashlib.sha256(b).hexdigest(),
            }
        if m == "files.list":
            fields(["path", "maxEntries"])
            rel = p.get("path", "")
            path = self.project if not rel else self._file(rel)[0]
            if not path.is_dir():
                self._error("Validation", "Path is not a directory")
            limit = max(1, min(int(p.get("maxEntries", 200)), 500))
            out = []
            for x in path.iterdir():
                try:
                    _, n = self._file(
                        str(x.relative_to(self.project)).replace("\\", "/")
                    )
                except RpcFault:
                    continue
                out.append(
                    {
                        "name": x.name,
                        "kind": "dir" if x.is_dir() else "file",
                        **({"size": x.stat().st_size} if x.is_file() else {}),
                    }
                )
            return out[:limit]
        if m == "models.complete":
            fields(
                ["model", "messages", "maxTokens", "temperature", "stop", "json", "streamProgress"],
                ["messages"],
            )
            if not isinstance(p["messages"], list) or any(
                not isinstance(x, dict)
                or set(x) != {"role", "content"}
                or x.get("role") not in ("system", "user", "assistant")
                or not isinstance(x.get("content"), str)
                for x in p["messages"]
            ):
                self._error("InvalidParams", "invalid messages", -32602)
            default = self.models.get("default", self.models.get("defaultModel"))
            mid = p.get("model") or default
            reg = self.models.get("registry", self.models.get("models", []))
            model = next((x for x in reg if x.get("id") == mid), None)
            if model is None:
                self._error(
                    "ModelUnavailable",
                    "No model is configured"
                    if not mid
                    else f"Model {mid} is not configured",
                )
            if len(p["messages"]) > 100:
                self._error("Validation", "messages must contain at most 100 items")
            if sum(len(x["content"]) for x in p["messages"]) > 1000000:
                self._error(
                    "Validation", "messages must contain at most 1,000,000 characters"
                )
            max_tokens = p.get("maxTokens", 0)
            if max_tokens is not None and (
                not isinstance(max_tokens, int) or isinstance(max_tokens, bool)
            ):
                self._error("InvalidParams", "invalid maxTokens", -32602)
            if (
                "temperature" in p
                and p["temperature"] is not None
                and (
                    not isinstance(p["temperature"], (int, float))
                    or isinstance(p["temperature"], bool)
                )
            ):
                self._error("InvalidParams", "invalid temperature", -32602)
            if "json" in p and not isinstance(p["json"], bool):
                self._error("InvalidParams", "invalid json", -32602)
            estimated = (sum(len(x["content"]) for x in p["messages"]) // 3) + (
                max_tokens or 0
            )
            if model.get("contextLimit") and estimated > model["contextLimit"]:
                self._error(
                    "ContextTooLarge",
                    f"The request needs approximately {estimated} tokens, exceeding the model context limit of {model['contextLimit']}",
                )
            if "stop" in p and not (
                isinstance(p["stop"], str)
                or isinstance(p["stop"], list)
                and all(isinstance(x, str) for x in p["stop"])
            ):
                self._error(
                    "InvalidParams",
                    "'stop' must be a string or an array of strings",
                    -32602,
                )
            response = (
                self.responses.pop(0)
                if isinstance(self.responses, list) and self.responses
                else (
                    self.responses(p)
                    if callable(self.responses)
                    else {
                        "text": "",
                        "finishReason": "stop",
                        "usage": {},
                        "model": mid,
                        "ms": 0,
                    }
                )
            )
            return {
                "text": response.get("text", ""),
                "finishReason": response.get("finishReason"),
                "usage": response.get("usage", {}),
                "model": response.get("model", mid),
                "ms": response.get("ms", 0),
            }
        if m.startswith("tasks.propose"):
            if m == "tasks.propose":
                fields(
                    [
                        "title",
                        "description",
                        "anchors",
                        "linkedNoteIds",
                        "subTasks",
                        "dependsOn",
                        "acceptanceCriteria",
                        "presentation",
                    ],
                    ["title"],
                )
                title = p["title"]
            elif m == "tasks.propose_batch":
                fields(["items", "sourceTaskId", "presentation"], ["items"])
                title = (p["items"] or [{}])[0].get("title", "")
            else:
                fields(["taskId", "items", "presentation"], ["taskId", "items"])
                title = "Subtasks for " + p["taskId"]
            if len(self.proposals) >= 20:
                self._error("Validation", "runId may have at most 20 proposals")
            payload = json.dumps(p, ensure_ascii=False, separators=(",", ":")).encode()
            if len(payload) > 65536:
                self._error("Validation", "proposal payload exceeds 64 KiB")
            if m == "tasks.propose_batch":
                seen = set()
                for i in p["items"]:
                    title = i.get("title", "")
                    if not 1 <= len(title) <= 200:
                        self._error(
                            "Validation", "title must contain 1 to 200 characters"
                        )
                    k = i.get("key", "")
                    if not re.fullmatch(r"[A-Za-z0-9_-]{1,32}", k):
                        self._error(
                            "Validation", "items.key must match [A-Za-z0-9_-]{1,32}"
                        )
                    if len(seen) >= 20:
                        self._error("Validation", "items must contain at most 20 tasks")
                    if (
                        i.get("description") is not None
                        and len(i["description"]) > 10000
                    ):
                        self._error(
                            "Validation",
                            "description must contain at most 10000 characters",
                        )
                    if k in seen:
                        self._error("Validation", "batch keys must be unique")
                    if (
                        i.get("dependsOnKey") is not None
                        and i.get("dependsOn") is not None
                    ):
                        self._error(
                            "Validation", "cannot set both dependsOn and dependsOnKey"
                        )
                    if (
                        i.get("dependsOnKey") is not None
                        and i["dependsOnKey"] not in seen
                    ):
                        self._error(
                            "Validation", "dependsOnKey must name an earlier item"
                        )
                    seen.add(k)
            else:
                if not 1 <= len(title) <= 200:
                    self._error("Validation", "title must contain 1 to 200 characters")
                for key in ("description", "acceptanceCriteria"):
                    if p.get(key) is not None and len(p[key]) > 10000:
                        self._error(
                            "Validation", f"{key} must contain at most 10000 characters"
                        )
            items = (
                p.get("items", [])
                if m in ("tasks.propose_batch", "tasks.propose_subtasks")
                else p.get("subTasks", [])
            ) or []
            if len(items) > (20 if m == "tasks.propose_batch" else 50):
                self._error("Validation", "proposal contains too many items")
            for item in items:
                stitle = item.get("title", "")
                if not 1 <= len(stitle) <= 200:
                    self._error(
                        "Validation", "subtask title must contain 1 to 200 characters"
                    )
                if (
                    item.get("description") is not None
                    and len(item["description"]) > 10000
                ):
                    self._error(
                        "Validation",
                        "subtask description must contain at most 10000 characters",
                    )
            prop = {
                "id": str(uuid.uuid4()),
                "title": title,
                "status": "pending",
                "payload": p,
            }
            self.proposals.append(prop)
            return {"proposalId": prop["id"]}
        if m == "proposals.list":
            return [
                {k: x[k] for k in ("id", "title", "status")} for x in self.proposals
            ]
        if m == "patch.propose":
            fields(["title", "summary", "edits"], ["title", "edits"])
            edits = p["edits"]
            if not 1 <= len(edits) <= 50:
                self._error("Validation", "patch must contain 1 to 50 edits")
            if len(self.patches) >= 20:
                self._error("Validation", "runId may have at most 20 patches")
            staged = {}
            ops = {}
            for operation, e in enumerate(edits, 1):
                if not isinstance(e, dict):
                    self._error("InvalidParams", "invalid patch edit", -32602)
                path, name = self._file(e.get("path"))
                op = e.get("op")
                allowed = {
                    "write": {"op", "path", "content"},
                    "replace": {"op", "path", "search", "replace"},
                    "insert": {"op", "path", "line", "expect", "content"},
                    "replace_lines": {"op", "path", "start", "end", "expect", "content"},
                }
                if op not in allowed or set(e) - allowed[op]:
                    self._error("InvalidParams", "invalid patch edit", -32602)
                if op == "write":
                    if not isinstance(e.get("content"), str):
                        self._error("InvalidParams", "invalid patch edit", -32602)
                    if name not in staged and path.exists():
                        old = path.read_bytes()
                        staged[name] = old.decode("utf-8", "replace")
                    staged[name] = e["content"]
                    ops[name] = "modify" if path.exists() else "create"
                elif op == "replace":
                    if name not in staged:
                        if not path.exists():
                            self._error("NotFound", f"Path not found: {name}")
                        staged[name] = path.read_bytes().decode("utf-8", "replace")
                    search = e.get("search", "")
                    count = staged[name].count(search) if search else 0
                    if count != 1:
                        self._error(
                            "Validation",
                            f"replace search must match exactly once (matched {count})",
                        )
                    staged[name] = staged[name].replace(search, e.get("replace", ""), 1)
                    ops.setdefault(name, "modify")
                elif op in ("insert", "replace_lines"):
                    if name not in staged:
                        if not path.is_file():
                            self._error("Validation", f"Patch operation {operation} ({'Insert' if op == 'insert' else 'ReplaceLines'} {name}): Line edit file must exist: {name}")
                        staged[name] = path.read_bytes().decode("utf-8", "replace")
                    required = ("line", "content") if op == "insert" else ("start", "end", "expect", "content")
                    if any(k not in e for k in required) or any(not isinstance(e[k], int) or isinstance(e[k], bool) for k in required if k in ("line", "start", "end")) or any(not isinstance(e[k], str) for k in required if k in ("expect", "content")):
                        self._error("InvalidParams", "invalid patch edit", -32602)
                    if op == "insert" and "expect" in e and e["expect"] is not None and not isinstance(e["expect"], str):
                        self._error("InvalidParams", "invalid patch edit", -32602)
                    try:
                        staged[name] = _apply_line_edit(
                            staged[name], op, e.get("line"), e.get("start"), e.get("end"), e.get("expect"), e["content"]
                        )
                    except ValueError as error:
                        opname = "Insert" if op == "insert" else "ReplaceLines"
                        self._error("Validation", f"Patch operation {operation} ({opname} {name}): {error}")
                    ops.setdefault(name, "modify")
                else:
                    self._error("InvalidParams", "invalid patch edit", -32602)
            if len(staged) > 20:
                self._error("Validation", "patch may touch at most 20 files")
            if (
                any(len(x.encode()) > 5 * 1024 * 1024 for x in staged.values())
                or sum(len(x.encode()) for x in staged.values()) > 1024 * 1024
            ):
                self._error("Validation", "patch after-text exceeds size limit")
            patch = {
                "id": str(uuid.uuid4()),
                "title": p["title"],
                "summary": p.get("summary"),
                "files": [
                    {"path": n, "op": ops[n], "after": v} for n, v in staged.items()
                ],
            }
            self.patches.append(patch)
            return {
                "patchId": patch["id"],
                "files": [{"path": n, "op": ops[n]} for n in staged],
            }
        if m == "step.start":
            fields(["subtaskId"], ["subtaskId"])
            if self.open_step:
                self._error("Validation", "finish the current step first")
            sub = next(
                (
                    s
                    for s in self.task.get("subTasks", [])
                    if s.get("id") == p["subtaskId"]
                ),
                None,
            )
            if sub is None:
                self._error(
                    "NotFound",
                    f"subtaskId: subtask {p['subtaskId']} not found in this run's task",
                )
            if len(self.steps) >= 200:
                self._error("Validation", "steps may contain at most 200 entries")
            if sub.get("status") == "completed":
                self._error(
                    "InvalidTransition", "A completed subtask cannot be restarted"
                )
            if sub.get("status", "ready") not in ("ready", "failed", "needs_review"):
                self._error("InvalidTransition", "Subtask is not startable")
            self.open_step = {
                "subtaskId": p["subtaskId"],
                "outcome": None,
                "summary": None,
                "reason": None,
            }
            sub["status"] = "running"
            self.steps.append(self.open_step)
            return None
        if m == "step.finish":
            fields(
                ["subtaskId", "outcome", "summary", "reason"], ["subtaskId", "outcome"]
            )
            if p["outcome"] not in ("needs_review", "failed"):
                self._error(
                    "Forbidden",
                    "Scripts may finish steps only as needs_review or failed",
                )
            if len(p.get("summary") or "") > 2000:
                self._error("Validation", "summary must be at most 2000 characters")
            if len(p.get("reason") or "") > 500:
                self._error("Validation", "reason must be at most 500 characters")
            if not self.open_step:
                self._error("Validation", "there is no open step to finish")
            if self.open_step["subtaskId"] != p["subtaskId"]:
                self._error("Validation", "subtaskId does not match the open step")
            sub = next(
                s
                for s in self.task.get("subTasks", [])
                if s.get("id") == p["subtaskId"]
            )
            sub["status"] = p["outcome"]
            self.open_step.update(
                {
                    "outcome": p["outcome"],
                    "summary": p.get("summary"),
                    "reason": p.get("reason"),
                }
            )
            self.open_step = None
            return None
        if m == "run.finish":
            fields(["outcome", "summary", "reason"], ["outcome"])
            if p["outcome"] not in ("needs_review", "failed"):
                self._error(
                    "Forbidden", "Scripts may finish only as needs_review or failed"
                )
            if self.finish is not None:
                self._error("Validation", "run.finish has already been called")
            self.finish = p
            return None
        self._error("MethodNotFound", "Method not found", -32601)

    def handle_line(self, line):
        try:
            req = json.loads(line)
            if (
                not isinstance(req, dict)
                or req.get("jsonrpc") != "2.0"
                or not isinstance(req.get("method"), str)
                or (
                    "id" in req
                    and req["id"] is not None
                    and not isinstance(req["id"], (int, str))
                )
                or not isinstance(req.get("params", {}), dict)
            ):
                raise RpcFault("InvalidRequest", "Invalid Request", -32600)
        except (json.JSONDecodeError, UnicodeDecodeError):
            return {
                "jsonrpc": "2.0",
                "id": None,
                "error": {"code": -32700, "message": "Parse error"},
            }
        id = req.get("id")
        method = req["method"]
        params = req.get("params", {})
        try:
            result = self._dispatch(method, params)
            self.calls.append({"method": method, "params": params, "result": result})
            return {"jsonrpc": "2.0", "id": id, "result": result}
        except RpcFault as e:
            err = {
                "code": e.rpc,
                "message": {
                    "-32601": "Method not found",
                    "-32602": "Invalid params",
                    "-32600": "Invalid Request",
                    "-32700": "Parse error",
                }.get(str(e.rpc), e.message),
            }
            if e.rpc == -32000:
                err["data"] = {"code": e.code, "message": e.message}
            self.calls.append(
                {
                    "method": method,
                    "params": params,
                    "error": {"code": e.code, "message": e.message, "rpcCode": e.rpc},
                }
            )
            return {"jsonrpc": "2.0", "id": id, "error": err}

    def run(self, script_path, *, use_uv=False, timeout=60):
        script = Path(script_path).resolve()
        env = os.environ.copy()
        env.update(
            {
                "PYTHONUTF8": "1",
                "PYTHONPATH": str(Path(__file__).resolve().parents[1]),
                "PRAIDE_RUN_ID": self.run_id,
                "PRAIDE_API_VERSION": "1",
            }
        )
        command = (
            ["uv", "run", "--script", str(script)]
            if use_uv
            else [sys.executable, str(script)]
        )
        if use_uv and shutil.which("uv") is None:
            raise RuntimeError("uv was requested but is not installed")
        try:
            child = subprocess.Popen(
                command,
                cwd=self.project,
                env=env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
        except FileNotFoundError as e:
            raise RuntimeError("uv was requested but is not installed") from e
        timed = False
        start = time.monotonic()
        logs = []
        import queue
        import threading

        q = queue.Queue()
        lines = queue.Queue()

        def readout():
            while True:
                b = child.stdout.readline()
                lines.put(b)
                if not b:
                    break

        out_thread = threading.Thread(target=readout, daemon=True)
        out_thread.start()

        def readerr():
            try:
                q.put(child.stderr.read())
            except Exception:
                q.put(b"")

        err_thread = threading.Thread(target=readerr, daemon=True)
        err_thread.start()
        try:
            while child.poll() is None:
                if time.monotonic() - start > timeout:
                    timed = True
                    child.kill()
                    break
                try:
                    line = lines.get(timeout=0.05)
                except queue.Empty:
                    continue
                if not line:
                    break
                if len(line) > 1048577:
                    resp = {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {
                            "code": -32600,
                            "message": "Request line exceeds 1 MB",
                        },
                    }
                else:
                    try:
                        resp = self.handle_line(line.decode("utf-8").rstrip("\r\n"))
                    except UnicodeDecodeError:
                        resp = {
                            "jsonrpc": "2.0",
                            "id": None,
                            "error": {
                                "code": -32600,
                                "message": "Invalid UTF-8 request",
                            },
                        }
                child.stdin.write(
                    (
                        json.dumps(resp, ensure_ascii=False, separators=(",", ":"))
                        + "\n"
                    ).encode()
                )
                child.stdin.flush()
                if self.version_mismatch:
                    child.kill()
                    break
            child.wait(timeout=2)
        except (BrokenPipeError, OSError):
            child.wait()
        except subprocess.TimeoutExpired:
            timed = True
            child.kill()
            child.wait()
        out_thread.join(timeout=1)
        err_thread.join(timeout=1)
        for stream in (child.stdin, child.stdout, child.stderr):
            try:
                stream.close()
            except Exception:
                pass
        if not q.empty():
            logs.append(q.get().decode("utf-8", "replace"))
        code = child.returncode if child.returncode is not None else 1
        outcome = (
            "failed"
            if timed
            else (
                self.finish["outcome"]
                if self.finish
                else ("needs_review" if code == 0 else "failed")
            )
        )
        return MockResult(
            code,
            timed,
            outcome,
            self.finish.get("summary") if self.finish else None,
            ("timed out" if timed else self.finish.get("reason"))
            if self.finish
            else ("timed out" if timed else None),
            "".join(logs),
            self.proposals,
            self.patches,
            self.steps,
            self.calls,
        )
