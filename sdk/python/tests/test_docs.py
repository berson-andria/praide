import ast
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
SDK = ROOT / "praide" / "__init__.py"
README = ROOT / "README.md"


class DocumentationTests(unittest.TestCase):
    def test_all_allowlisted_rpc_methods_are_documented(self):
        source = SDK.read_text(encoding="utf-8")
        called = set(re.findall(r'(?:call|_send)\(\s*"([a-z][a-z_.]+)"', source))
        expected = {
            "hello",
            "run.context",
            "run.finish",
            "run.patches",
            "run.set_summary",
            "patch.thinking",
            "tasks.get",
            "tasks.list",
            "tasks.propose",
            "tasks.propose_batch",
            "tasks.propose_subtasks",
            "notes.get",
            "notes.for_task",
            "files.read",
            "files.list",
            "patch.propose",
            "models.list",
            "models.complete",
            "step.start",
            "step.finish",
            "proposals.list",
        }
        self.assertEqual(called, expected)
        doc = README.read_text(encoding="utf-8")
        for method in expected:
            with self.subTest(method=method):
                self.assertIn(method, doc)

    def test_public_sdk_names_are_documented(self):
        doc = README.read_text(encoding="utf-8")
        for name in (
            "tasks",
            "notes",
            "files",
            "patch",
            "run",
            "models",
            "proposals",
            "PraideError",
            "edit_replace",
            "edit_write",
            "edit_insert",
            "edit_replace_lines",
            "batch_item",
            "ModelResponse",
            "MockHost",
            "__version__",
            "praide-sdk",
            "`python -m praide_mock`",
        ):
            with self.subTest(name=name):
                self.assertIn(name, doc)

    def test_python_fences_parse(self):
        doc = README.read_text(encoding="utf-8")
        blocks = re.findall(r"```python\s*\n(.*?)\n```", doc, re.DOTALL)
        for index, block in enumerate(blocks, start=1):
            with self.subTest(block=index):
                ast.parse(block)


if __name__ == "__main__":
    unittest.main()
