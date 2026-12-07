import importlib.util
import pathlib
import sys
import types
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / "workflows"


class FakeError(Exception):
    def __init__(self, code, message):
        self.code = code
        self.message = message
        super().__init__(f"{code}: {message}")


class WorkflowHarness:
    def __init__(
        self,
        replies=(),
        models_list=None,
        task=None,
        run_context=None,
        file_tree=None,
        patch_errors=(),
    ):
        self.replies = list(replies)
        self.models_list = (
            [{"id": "test-model", "default": True, "contextLimit": 4096}]
            if models_list is None
            else models_list
        )
        self.task = task or {
            "id": "task-1",
            "title": "Implement feature",
            "description": "Update feature.py",
            "subTasks": [],
        }
        self.run_context = run_context or {
            "taskId": "task-1",
            "resume": {"pending": []},
        }
        self.file_tree = dict(file_tree or {})
        self.patch_errors = list(patch_errors)
        self.calls = []
        self.finished = []
        self.step_events = []
        self.patches = []
        self.proposed_subtasks = []
        self.requested_paths = []
        self.requested_read_sizes = []
        self.completions = []
        self.thinking = []
        self.summaries = []

        harness = self

        class FakeFiles:
            @staticmethod
            def read(path, max_bytes=None):
                harness.requested_paths.append(path)
                harness.requested_read_sizes.append((path, max_bytes))
                if path in {".env", ".env.local", "secret.pem", "rejected.txt"}:
                    raise FakeError("Validation", f"Path denied: {path}")
                if path not in harness.file_tree:
                    raise FakeError("NotFound", f"missing {path}")
                value = harness.file_tree[path]
                text = value[:max_bytes] if max_bytes is not None else value
                return {
                    "path": path,
                    "text": text,
                    "truncated": len(text) < len(value),
                    "bytes": len(value.encode("utf-8")),
                    "sha256": "hash",
                }

            @staticmethod
            def list(path=""):
                harness.calls.append(("files.list", path))
                prefix = f"{path}/" if path else ""
                entries = []
                seen_dirs = set()
                for file_path in harness.file_tree:
                    if not file_path.startswith(prefix):
                        continue
                    rest = file_path[len(prefix) :]
                    if "/" in rest:
                        directory = rest.split("/", 1)[0]
                        if directory not in seen_dirs:
                            entries.append({"name": directory, "kind": "dir"})
                            seen_dirs.add(directory)
                    else:
                        entries.append({"name": rest, "kind": "file"})
                return entries[:200]

        class FakePatch:
            @staticmethod
            def propose(title, edits, summary=None):
                harness.calls.append(("patch.propose", title, edits, summary))
                if harness.patch_errors:
                    error = harness.patch_errors.pop(0)
                    if error:
                        raise error
                harness.patches.append((title, edits, summary))

            @staticmethod
            def thinking(text):
                harness.thinking.append(text)

        class FakeTasks:
            @staticmethod
            def get(task_id):
                harness.calls.append(("tasks.get", task_id))
                return harness.task

            @staticmethod
            def propose_subtasks(task_id, items, presentation="notify"):
                harness.proposed_subtasks.append((task_id, items, presentation))

        class FakeNotes:
            @staticmethod
            def for_task(task_id):
                harness.calls.append(("notes.for_task", task_id))
                return harness.task.get("notes", [])

        class FakeRun:
            @staticmethod
            def context():
                harness.calls.append(("run.context",))
                return harness.run_context

            @staticmethod
            def patches(after=0, limit=20):
                harness.calls.append(("run.patches", after, limit))
                prior = (
                    harness.run_context.get("prior_patches")
                    or harness.run_context.get("patches")
                    or []
                )
                current = (harness.run_context.get("patch") or {}).get(
                    "index", len(prior) + 1
                )
                candidates = [
                    item
                    for item in prior
                    if item.get("index", 0) > after
                    and item.get("index", 0) < current
                ]
                return {
                    "patches": candidates[:limit],
                    "more": len(candidates) > limit,
                }

            @staticmethod
            def set_summary(text, up_to_patch):
                harness.summaries.append((text, up_to_patch))
                harness.run_context["summary"] = {
                    "text": text,
                    "upToPatch": up_to_patch,
                    "updatedAt": 1,
                }

            @staticmethod
            def finish(outcome, summary=None, reason=None):
                harness.finished.append(
                    {"outcome": outcome, "summary": summary, "reason": reason}
                )

            @staticmethod
            def step(subtask_id):
                class Step:
                    summary = None

                    def __enter__(self):
                        harness.step_events.append(("start", subtask_id))
                        return self

                    def __exit__(self, exc_type, exc, traceback):
                        harness.step_events.append(
                            (
                                "finish",
                                subtask_id,
                                "failed" if exc is not None else "needs_review",
                                self.summary,
                            )
                        )
                        return False

                return Step()

        class FakeModels:
            @staticmethod
            def list():
                harness.calls.append(("models.list",))
                return harness.models_list

            @staticmethod
            def complete(messages, **kwargs):
                harness.completions.append((messages, kwargs))
                if not harness.replies:
                    raise AssertionError("no scripted model reply remains")
                reply = harness.replies.pop(0)
                if isinstance(reply, Exception):
                    raise reply
                return types.SimpleNamespace(text=reply)

        self.module = types.ModuleType("praide")
        self.module.PraideError = FakeError
        self.module.files = FakeFiles()
        self.module.patch = FakePatch()
        self.module.tasks = FakeTasks()
        self.module.notes = FakeNotes()
        self.module.run = FakeRun()
        self.module.models = FakeModels()

    def run_workflow(self):
        old_praide = sys.modules.get("praide")
        old_path = list(sys.path)
        try:
            sys.modules["praide"] = self.module
            sys.path.insert(0, str(WORKFLOW))
            for name in (
                "context",
                "history",
                "parse",
                "prompts",
                "default_workflow_main",
            ):
                sys.modules.pop(name, None)
            spec = importlib.util.spec_from_file_location(
                "default_workflow_main", WORKFLOW / "main.py"
            )
            module = importlib.util.module_from_spec(spec)
            sys.modules[spec.name] = module
            spec.loader.exec_module(module)
            module.main()
        finally:
            for name in (
                "context",
                "history",
                "parse",
                "prompts",
                "default_workflow_main",
            ):
                sys.modules.pop(name, None)
            sys.path[:] = old_path
            if old_praide is None:
                sys.modules.pop("praide", None)
            else:
                sys.modules["praide"] = old_praide


def edit(summary="updated", path="feature.py"):
    return (
        '{"action":"edit","summary":"'
        + summary
        + '","edits":[{"op":"replace","path":"'
        + path
        + '","search":"old","replace":"new"}]}'
    )


def replies_for_one_edit(summary="updated", path="feature.py"):
    return ['{"files":[]}', edit(summary, path)]


class DefaultWorkflowTests(unittest.TestCase):
    def test_no_default_model_fails_before_task_reads(self):
        harness = WorkflowHarness(models_list=[{"id": "unused", "default": False}])
        harness.run_workflow()
        self.assertEqual(harness.finished[0]["outcome"], "failed")
        self.assertEqual(
            harness.finished[0]["reason"],
            "No default model is set. Add a model in Settings, then run again.",
        )
        self.assertNotIn(("tasks.get", "task-1"), harness.calls)

    def test_single_unit_proposes_one_patch(self):
        harness = WorkflowHarness(
            replies_for_one_edit(),
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(len(harness.patches), 1)
        self.assertEqual(harness.finished[0]["outcome"], "needs_review")
        self.assertEqual(harness.finished[0]["summary"], "updated")
        explore_prompt = harness.completions[0][0][1]["content"]
        edit_prompt = harness.completions[1][0][1]["content"]
        self.assertIn("Task and unit:", explore_prompt)
        self.assertIn("Project root and one-level listing", explore_prompt)
        self.assertIn("Task and unit:", edit_prompt)
        self.assertIn("Files read:", edit_prompt)
        self.assertNotIn("Earlier conversation", explore_prompt)
        self.assertNotIn("Earlier conversation", edit_prompt)

    def test_fails_second_pending_step_and_never_starts_third(self):
        pending = [
            {"id": "s1", "title": "first"},
            {"id": "s2", "title": "second"},
            {"id": "s3", "title": "third"},
        ]
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                edit(),
                '{"files":[]}',
                '{"action":"cannot","summary":"blocked","reason":"cannot continue"}',
            ],
            task={
                "id": "task-1",
                "title": "Task",
                "subTasks": [{"id": item["id"]} for item in pending],
            },
            run_context={"taskId": "task-1", "resume": {"pending": pending}},
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(
            [event for event in harness.step_events if event[0] == "start"],
            [("start", "s1"), ("start", "s2")],
        )
        self.assertEqual(
            [event for event in harness.step_events if event[0] == "finish"],
            [
                ("finish", "s1", "needs_review", "updated"),
                ("finish", "s2", "failed", None),
            ],
        )
        self.assertEqual(harness.finished[0]["outcome"], "failed")
        self.assertEqual(harness.finished[0]["reason"], "cannot continue")

    def test_resume_context_skips_done_steps(self):
        pending = [{"id": "remaining", "title": "remaining"}]
        harness = WorkflowHarness(
            replies_for_one_edit(),
            task={
                "id": "task-1",
                "title": "Task",
                "subTasks": [{"id": "done"}, {"id": "remaining"}],
            },
            run_context={"taskId": "task-1", "resume": {"pending": pending}},
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(
            [event[1] for event in harness.step_events if event[0] == "start"],
            ["remaining"],
        )

    def test_resumed_patch_reports_finished_steps_but_runs_only_pending(self):
        pending = [{"id": "remaining", "title": "Remaining step"}]
        harness = WorkflowHarness(
            replies_for_one_edit(path="feature.py"),
            task={
                "id": "task-1",
                "title": "Task",
                "subTasks": [
                    {"id": "finished", "title": "Finished step"},
                    {"id": "remaining", "title": "Remaining step"},
                ],
            },
            run_context={
                "taskId": "task-1",
                "resume": {"pending": pending},
                "patch": {
                    "index": 2,
                    "input": {"kind": "task", "text": ""},
                    "resumed": True,
                    "files": [{"path": "kept.py", "op": "modify"}],
                    "steps": [
                        {
                            "subtaskId": "finished",
                            "result": {
                                "outcome": "needs_review",
                                "summary": "done",
                            },
                            "files": [{"path": "kept.py", "op": "modify"}],
                        }
                    ],
                },
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn("Finished step: needs_review", prompt)
        self.assertIn("kept.py (modify)", prompt)
        self.assertIn("workspace already contains their changes", prompt)
        self.assertEqual(
            [event[1] for event in harness.step_events if event[0] == "start"],
            ["remaining"],
        )

    def test_split_proposes_notify_and_finishes_needs_review(self):
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                '{"action":"split","summary":"split it","subtasks":[{"title":"one","description":"first"},{"title":"two","description":"second"}]}',
            ]
        )
        harness.run_workflow()
        self.assertEqual(harness.proposed_subtasks[0][2], "notify")
        self.assertEqual(harness.finished[0]["outcome"], "needs_review")
        self.assertEqual(
            harness.finished[0]["summary"],
            "Proposed 2 subtasks; accept them and run again",
        )
        self.assertEqual(harness.step_events, [])

    def test_split_is_rejected_inside_a_step(self):
        pending = [{"id": "s1", "title": "step"}]
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                '{"action":"split","summary":"split","subtasks":[{"title":"one"},{"title":"two"}]}',
                '{"files":[]}',
                '{"action":"cannot","summary":"no","reason":"no more"}',
            ],
            task={"id": "task-1", "title": "Task", "subTasks": [{"id": "s1"}]},
            run_context={"taskId": "task-1", "resume": {"pending": pending}},
        )
        harness.run_workflow()
        self.assertEqual(harness.proposed_subtasks, [])
        self.assertEqual(harness.finished[0]["outcome"], "failed")

    def test_fenced_and_surrounded_json_are_extracted(self):
        harness = WorkflowHarness(
            [
                '```json\n{"files":[]}\n```',
                'Here is the result: {"action":"edit","summary":"ok","edits":[{"op":"write","path":"out.txt","content":"done"}]} Thanks.',
            ]
        )
        harness.run_workflow()
        self.assertEqual(len(harness.patches), 1)

    def test_invalid_json_is_repaired(self):
        harness = WorkflowHarness(
            ['{"files":[]}', "not json", edit("repaired")],
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(len(harness.patches), 1)
        self.assertEqual(len(harness.completions), 3)
        self.assertTrue(any("Validation repair:" in text for text in harness.thinking))

    def test_patch_validation_is_repaired_with_error(self):
        harness = WorkflowHarness(
            ['{"files":[]}', edit("first"), edit("repaired")],
            file_tree={"feature.py": "old"},
            patch_errors=[FakeError("Validation", "search matched 2 times")],
        )
        harness.run_workflow()
        self.assertEqual(len(harness.patches), 1)
        self.assertIn("search matched 2 times", harness.completions[2][0][1]["content"])
        self.assertTrue(any("Validation repair:" in text for text in harness.thinking))

    def test_edit_prompt_runs_with_new_context_shape(self):
        harness = WorkflowHarness(
            replies_for_one_edit(),
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "attempt": 2,
                "patch": {
                    "index": 2,
                    "input": {
                        "kind": "feedback",
                        "text": "Fix it",
                        "attachments": [],
                        "taskRev": 1,
                        "taskHash": "hash",
                    },
                    "resumed": False,
                },
                "patchCount": 2,
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn("feature.py", prompt)

    def test_model_errors_have_clear_failure_reasons(self):
        for code, expected in (
            ("ModelUnavailable", "Model unavailable"),
            ("ModelError", "Model error"),
        ):
            with self.subTest(code=code):
                harness = WorkflowHarness(
                    ['{"files":[]}', FakeError(code, "provider is not ready")],
                    file_tree={"feature.py": "old"},
                )
                harness.run_workflow()
                self.assertEqual(harness.finished[0]["outcome"], "failed")
                self.assertIn(expected, harness.finished[0]["reason"])

    def test_context_budget_small_and_missing_limit(self):
        harness = WorkflowHarness()
        old_praide = sys.modules.get("praide")
        sys.modules["praide"] = harness.module
        sys.path.insert(0, str(WORKFLOW))
        try:
            import context as workflow_context

            small = workflow_context.budget_for_context(1000)
            self.assertEqual(small["max_tokens"], 125)
            self.assertEqual(small["file_chars"], int((1000 - 125) * 3 * 0.60))
            missing = workflow_context.budget_for_context(None)
            self.assertEqual(missing["context_limit"], 16000)
            self.assertLessEqual(
                missing["file_chars"],
                int((16000 - missing["max_tokens"]) * 3 * 0.60),
            )
        finally:
            sys.path.remove(str(WORKFLOW))
            sys.modules.pop("context", None)
            if old_praide is None:
                sys.modules.pop("praide", None)
            else:
                sys.modules["praide"] = old_praide

    def test_truncated_file_is_marked_in_prompt(self):
        harness = WorkflowHarness(
            ['{"files":[]}', edit()],
            file_tree={"feature.py": "old" + "x" * 100},
            models_list=[{"id": "test-model", "default": True, "contextLimit": 64}],
        )
        harness.run_workflow()
        edit_prompt = harness.completions[1][0][1]["content"]
        self.assertIn("[TRUNCATED:", edit_prompt)
        self.assertIn("do not use replace edits on unseen text", edit_prompt)

    def test_context_too_large_retries_with_smaller_file_budget(self):
        harness = WorkflowHarness(
            [
                '{"files":["other.py"]}',
                FakeError("ContextTooLarge", "too much"),
                edit("retry"),
            ],
            file_tree={
                "feature.py": "old" + "x" * 5000,
                "other.py": "other" + "y" * 5000,
            },
        )
        harness.run_workflow()
        sizes_by_path = {}
        for path, size in harness.requested_read_sizes:
            sizes_by_path.setdefault(path, []).append(size)
        self.assertEqual(len(harness.completions), 3)
        for sizes in sizes_by_path.values():
            self.assertEqual(len(sizes), 1)
        first_prompt = harness.completions[1][0][1]["content"]
        retry_prompt = harness.completions[2][0][1]["content"]
        self.assertGreater(len(first_prompt), len(retry_prompt))
        self.assertEqual(len(harness.patches), 1)

    def test_feedback_seeds_last_two_patch_files_once(self):
        patches = [
            {
                "index": 1,
                "status": "applied",
                "input": {"kind": "task", "text": ""},
                "result": {"outcome": "needs_review", "summary": "older response"},
                "files": [{"path": "older.py", "op": "modify"}],
            },
            {
                "index": 2,
                "status": "applied",
                "input": {"kind": "feedback", "text": "previous feedback"},
                "result": {
                    "outcome": "needs_review",
                    "summary": "earlier response",
                },
                "files": [
                    {"path": "attached.py", "op": "modify"},
                    {"path": "changed-two.py", "op": "modify"},
                ],
            },
            {
                "index": 3,
                "status": "applied",
                "input": {"kind": "task", "text": ""},
                "result": {"outcome": "needs_review", "summary": "latest response"},
                "files": [{"path": "changed-three.py", "op": "create"}],
            },
        ]
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                edit("addressed feedback", path="changed-two.py"),
            ],
            models_list=[
                {"id": "test-model", "default": True, "contextLimit": 64000}
            ],
            task={
                "id": "task-1",
                "title": "Implement feature",
                "description": "Update feature.py",
                "anchors": [{"path": "changed-two.py"}],
                "subTasks": [],
            },
            run_context={
                "taskId": "task-1",
                "patchCount": 4,
                "patch": {
                    "index": 4,
                    "input": {
                        "kind": "feedback",
                        "text": "Please update these files",
                        "attachments": [{"path": "attached.py"}],
                    },
                    "resumed": False,
                },
                "prior_patches": patches,
                "resume": {"pending": []},
            },
            file_tree={
                "attached.py": "attachment data",
                "changed-two.py": "old",
                "changed-three.py": "three",
            },
        )
        harness.run_workflow()
        for path in ("attached.py", "changed-two.py", "changed-three.py"):
            self.assertEqual(harness.requested_paths.count(path), 1)
        self.assertIn(
            "attached.py",
            harness.completions[0][0][1]["content"],
        )
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn("Please update these files", prompt)
        self.assertIn("earlier response", prompt)
        self.assertIn("attachment data", prompt)
        self.assertIn("attached.py", prompt)
        self.assertIn("changed-three.py", prompt)
        self.assertTrue(harness.finished[0]["summary"].startswith("Feedback addressed:"))

    def test_denied_missing_and_oversized_attachments_are_one_line_notes(self):
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                edit("done"),
            ],
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 2,
                    "input": {
                        "kind": "feedback",
                        "text": "Please make this change",
                        "attachments": [
                            {"path": "secret.pem"},
                            {"path": "missing.txt"},
                            {"path": "large.txt"},
                        ],
                    },
                    "resumed": False,
                },
            },
            file_tree={"feature.py": "old", "large.txt": "x" * 5000},
        )
        harness.run_workflow()
        self.assertEqual(harness.finished[0]["outcome"], "needs_review")
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn("Attachment unavailable: secret.pem", prompt)
        self.assertIn("Attachment unavailable (NotFound): missing.txt", prompt)
        self.assertIn("Attachment omitted (too large): large.txt", prompt)
        notes = prompt.split("Feedback attachments:\n", 1)[1].split(
            "\n\nFiles read:", 1
        )[0]
        self.assertEqual(
            notes.split("\n\n"),
            [
                "Attachment unavailable: secret.pem",
                "Attachment unavailable (NotFound): missing.txt",
                "Attachment omitted (too large): large.txt",
            ],
        )

    def test_task_changed_patch_is_explained(self):
        harness = WorkflowHarness(
            replies_for_one_edit(),
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 2,
                    "input": {"kind": "task", "text": ""},
                    "resumed": False,
                },
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn("task changed since the previous response", prompt)

    def test_task_changed_seeds_last_two_patch_files_once(self):
        patches = [
            {
                "index": index,
                "status": "applied",
                "input": {"kind": "task", "text": ""},
                "result": {"outcome": "needs_review", "summary": f"response {index}"},
                "files": [{"path": path, "op": "modify"}],
            }
            for index, path in enumerate(
                ("old.py", "changed-two.py", "changed-three.py"), start=1
            )
        ]
        harness = WorkflowHarness(
            replies_for_one_edit(),
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 4,
                    "input": {"kind": "task", "text": ""},
                    "resumed": False,
                },
                "prior_patches": patches,
            },
            file_tree={
                "feature.py": "old",
                "changed-two.py": "two",
                "changed-three.py": "three",
            },
        )
        harness.run_workflow()
        self.assertEqual(harness.requested_paths.count("changed-two.py"), 1)
        self.assertEqual(harness.requested_paths.count("changed-three.py"), 1)
        self.assertNotIn("old.py", harness.requested_paths)

    def test_digest_explains_discarded_and_failed_prior_patches(self):
        patches = [
            {
                "index": 1,
                "status": "applied",
                "input": {"kind": "task", "text": ""},
                "result": {
                    "outcome": "needs_review",
                    "summary": "A reply without file changes",
                },
                "files": [],
            },
            {
                "index": 2,
                "status": "failed",
                "input": {"kind": "feedback", "text": "Retry the API edit"},
                "result": {
                    "outcome": "failed",
                    "reason": "The requested symbol was not found",
                },
                "files": [{"path": "failed.py", "op": "modify"}],
            },
            {
                "index": 3,
                "status": "discarded",
                "input": {"kind": "task", "text": ""},
                "result": {
                    "outcome": "needs_review",
                    "summary": "The user rejected this implementation",
                },
                "files": [{"path": "discarded.py", "op": "modify"}],
            },
        ]
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                edit("retry after feedback"),
            ],
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 4,
                    "input": {
                        "kind": "feedback",
                        "text": "The discarded approach was wrong; change the API only.",
                        "attachments": [],
                    },
                    "resumed": False,
                },
                "prior_patches": patches,
            },
            file_tree={
                "feature.py": "current feature",
                "discarded.py": "current discarded file",
                "failed.py": "current failed file",
            },
        )
        harness.run_workflow()
        self.assertEqual(harness.requested_paths.count("discarded.py"), 1)
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn(
            "user decision: discarded (the user discarded it: its file changes "
            "were reverted and are no longer in the workspace)",
            prompt,
        )
        self.assertIn(
            "user decision: failed (The requested symbol was not found)",
            prompt,
        )
        system_prompt = harness.completions[1][0][0]["content"]
        self.assertIn("Discarded changes are not in the workspace", system_prompt)
        self.assertIn(
            "the user's reason for discarding, if any, is in the next feedback",
            system_prompt,
        )
        self.assertIn(
            "The discarded approach was wrong; change the API only.",
            prompt,
        )
        digest = prompt.split("Earlier conversation:\n", 1)[1].split(
            "\n\nFeedback (the user's instruction, verbatim):", 1
        )[0]
        reply_only_line = next(
            line for line in digest.splitlines() if line.startswith("Patch 1 ")
        )
        self.assertNotIn("user decision:", reply_only_line)
        task_block, rest = prompt.split("\n\n", 1)
        self.assertTrue(task_block.startswith("Task and unit:\n"))
        print("[task]\n\n" + rest)

    def test_feedback_is_never_clipped(self):
        feedback = "x" * 100_000
        harness = WorkflowHarness(
            replies_for_one_edit(),
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 2,
                    "input": {
                        "kind": "feedback",
                        "text": feedback,
                        "attachments": [],
                    },
                    "resumed": False,
                },
            },
        )
        harness.run_workflow()
        prompt = harness.completions[1][0][1]["content"]
        self.assertIn(
            "Feedback (the user's instruction, verbatim):\n" + feedback,
            prompt,
        )

    def test_thinking_is_bounded_and_excludes_file_text(self):
        harness = WorkflowHarness(
            [
                "not json",
                '{"files":[]} ',
                '{"action":"edit","summary":"updated","plan":"Change the selected file","edits":[{"op":"replace","path":"feature.py","search":"old","replace":"new"}]}',
            ],
            task={
                "id": "task-1",
                "title": "Task",
                "description": "Update feature.py",
                "subTasks": [{"id": "s1", "title": "Implement the step"}],
            },
            run_context={
                "taskId": "task-1",
                "resume": {
                    "pending": [{"id": "s1", "title": "Implement the step"}]
                },
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertTrue(any("Starting step: Implement the step" in item for item in harness.thinking))
        self.assertTrue(any("Selected files: feature.py" in item for item in harness.thinking))
        self.assertTrue(any("Plan: Change the selected file" in item for item in harness.thinking))
        self.assertTrue(any("Validation repair:" in item for item in harness.thinking))
        self.assertTrue(any("Preparing final reply" in item for item in harness.thinking))
        self.assertTrue(all(len(item) <= 500 for item in harness.thinking))
        self.assertFalse(any("old" in item for item in harness.thinking))

    def test_large_digest_summarizes_deterministically_and_pages_after_summary(self):
        patches = [
            {
                "index": index,
                "status": "applied",
                "input": {
                    "kind": "feedback",
                    "text": f"feedback {index} " + ("x" * 450),
                },
                "result": {
                    "outcome": "needs_review",
                    "summary": f"response {index} " + ("x" * 100),
                },
                "files": [{"path": f"src/file-{index}.py", "op": "modify"}],
                "steps": [],
            }
            for index in range(1, 21)
        ]
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                edit(),
                '{"files":[]}',
                edit("again"),
            ],
            models_list=[
                {"id": "test-model", "default": True, "contextLimit": 64000}
            ],
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 21,
                    "input": {
                        "kind": "feedback",
                        "text": "latest feedback",
                        "attachments": [],
                    },
                    "resumed": False,
                },
                "prior_patches": patches,
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(len(harness.summaries), 1)
        summary_text, summary_through = harness.summaries[0]
        self.assertEqual(summary_through, 20)
        self.assertLessEqual(len(summary_text), 6000)
        first_digest = harness.completions[1][0][1]["content"]
        history_digest = first_digest.split("Earlier conversation:\n", 1)[1].split(
            "\n\nFeedback (the user's instruction, verbatim):", 1
        )[0]
        self.assertLessEqual(len(history_digest), 6000)
        self.assertIn("Patch 20 | input: feedback", first_digest)
        self.assertIn("feedback 20 " + ("x" * 450), first_digest)
        self.assertIn("user decision: applied (kept)", first_digest)

        harness.run_workflow()
        self.assertIn(("run.patches", 20, 50), harness.calls)
        self.assertIn(
            "Earlier summary lines omitted:",
            harness.completions[3][0][1]["content"],
        )

    def test_sixty_patch_summary_drops_oldest_lines_and_keeps_newest(self):
        patches = [
            {
                "index": index,
                "status": "applied",
                "input": {"kind": "task", "text": ""},
                "result": {
                    "outcome": "needs_review",
                    "summary": f"response {index} " + ("x" * 100),
                },
                "files": [{"path": f"src/file-{index}.py", "op": "modify"}],
            }
            for index in range(1, 61)
        ]
        harness = WorkflowHarness(
            ['{"files":[]}', edit()],
            models_list=[
                {"id": "test-model", "default": True, "contextLimit": 64000}
            ],
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 61,
                    "input": {"kind": "feedback", "text": "latest", "attachments": []},
                    "resumed": False,
                },
                "prior_patches": patches,
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        summary_text, up_to_patch = harness.summaries[0]
        self.assertEqual(up_to_patch, 60)
        self.assertLessEqual(len(summary_text), 6000)
        self.assertIn("Earlier summary lines omitted:", summary_text)
        self.assertNotIn("Patch 1", summary_text)
        self.assertIn("Patch 60: applied (kept)", summary_text)

    def test_context_too_large_retry_shrinks_history_digest(self):
        history = "old patch record " * 300
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                FakeError("ContextTooLarge", "first request too large"),
                edit("retry"),
            ],
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 2,
                    "input": {"kind": "task", "text": ""},
                    "resumed": False,
                },
                "summary": {"text": history, "upToPatch": 1},
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        first_prompt = harness.completions[1][0][1]["content"]
        retry_prompt = harness.completions[2][0][1]["content"]
        first_digest = first_prompt.split("Earlier conversation:\n", 1)[1].split(
            "\n\nFiles read:", 1
        )[0]
        retry_digest = retry_prompt.split("Earlier conversation:\n", 1)[1].split(
            "\n\nFiles read:", 1
        )[0]
        self.assertGreater(len(first_digest), len(retry_digest))
        self.assertLessEqual(len(retry_digest), 3000)

    def test_context_too_large_retry_reduces_attachment_limit(self):
        attachment = "attachment" * 300
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                FakeError("ContextTooLarge", "first request too large"),
                edit("retry"),
            ],
            models_list=[
                {"id": "test-model", "default": True, "contextLimit": 64000}
            ],
            run_context={
                "taskId": "task-1",
                "resume": {"pending": []},
                "patch": {
                    "index": 2,
                    "input": {
                        "kind": "feedback",
                        "text": "Please update the attached file",
                        "attachments": [{"path": "attached.py"}],
                    },
                    "resumed": False,
                },
            },
            file_tree={"attached.py": attachment},
        )
        harness.run_workflow()
        first_prompt = harness.completions[1][0][1]["content"]
        retry_prompt = harness.completions[2][0][1]["content"]
        self.assertIn(attachment, first_prompt)
        self.assertNotIn(attachment, retry_prompt)
        self.assertIn("Attachment omitted (too large for current context)", retry_prompt)
        self.assertEqual(harness.requested_paths.count("attached.py"), 1)

    def test_second_context_too_large_fails_with_clear_reason(self):
        harness = WorkflowHarness(
            [
                '{"files":[]}',
                FakeError("ContextTooLarge", "first request too large"),
                FakeError("ContextTooLarge", "reduced request too large"),
            ],
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(harness.finished[0]["outcome"], "failed")
        self.assertIn("Model context is too large", harness.finished[0]["reason"])

    def test_seed_paths_skip_missing_and_never_repeat_rejected_paths(self):
        harness = WorkflowHarness(
            replies_for_one_edit(),
            task={
                "id": "task-1",
                "title": "Read missing.py, rejected.txt and .env.local, then update feature.py",
                "description": "missing.py rejected.txt .env.local feature.py",
                "anchors": [{"path": ".env.local"}],
                "subTasks": [],
                "notes": [
                    {
                        "content": "See missing.py, rejected.txt and feature.py",
                        "anchors": [{"path": ".env.local"}],
                    }
                ],
            },
            file_tree={"feature.py": "old"},
        )
        harness.run_workflow()
        self.assertEqual(harness.requested_paths.count(".env.local"), 0)
        self.assertEqual(harness.requested_paths.count("env.local"), 0)
        self.assertEqual(harness.requested_paths.count("missing.py"), 1)
        self.assertEqual(harness.requested_paths.count("rejected.txt"), 1)
        self.assertEqual(harness.requested_paths.count("feature.py"), 1)

    def test_log_never_prints_unbounded_model_text(self):
        harness = WorkflowHarness(
            replies_for_one_edit("s" * 500),
            file_tree={"feature.py": "old"},
        )
        old_stdout = sys.stdout
        import io

        capture = io.StringIO()
        try:
            sys.stdout = capture
            harness.run_workflow()
        finally:
            sys.stdout = old_stdout
        self.assertTrue(
            all(len(line) <= 200 for line in capture.getvalue().splitlines())
        )


if __name__ == "__main__":
    unittest.main()
