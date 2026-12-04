import json
import os
import pathlib
import subprocess
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]


class ProtocolTests(unittest.TestCase):
    def setUp(self):
        self.processes = []

    def tearDown(self):
        for proc in self.processes:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                if stream is not None and not stream.closed:
                    stream.close()

    def start(self, code, extra_env=None, *, run_id="test-run"):
        env = os.environ.copy()
        env["PYTHONPATH"] = str(ROOT)
        env.pop("PYTHONUTF8", None)
        env.pop("PYTHONIOENCODING", None)
        if run_id is None:
            env.pop("PRAIDE_RUN_ID", None)
        else:
            env["PRAIDE_RUN_ID"] = run_id
        env.update(extra_env or {})
        proc = subprocess.Popen([sys.executable, "-c", code], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.processes.append(proc)
        return proc

    def exchange(self, proc, reply):
        line = proc.stdout.readline()
        request = json.loads(line.decode("utf-8"))
        proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": reply}, ensure_ascii=False) + "\n").encode("utf-8"))
        proc.stdin.flush()
        return request

    def test_import_without_run_id_preserves_standard_streams_and_blocks_rpc(self):
        code = """import sys
stdout = sys.stdout
stdin = sys.stdin
import praide
assert sys.stdout is stdout
assert sys.stdin is stdin
assert sys.stdin.read() == "stdin untouched"
try:
    praide.call("echo")
except praide.PraideError as error:
    assert error.code == "NotRunningUnderPraide"
    assert "praide_mock" in error.message
else:
    raise AssertionError("RPC call unexpectedly succeeded")
print("stdout untouched")
"""
        proc = self.start(code, run_id=None)
        stdout, stderr = proc.communicate(b"stdin untouched", timeout=5)
        self.assertEqual(proc.returncode, 0, stderr.decode("utf-8", "replace"))
        self.assertEqual(stdout.decode("utf-8").splitlines(), ["stdout untouched"])

    def test_hello_and_utf8_round_trip_under_locale_settings(self):
        for env in ({}, {"PYTHONIOENCODING": "cp1252"}):
            proc = self.start("import praide; result = praide.call('echo', {'text':'é日本'}); assert result == {'ok': 'é日本'}; print('roundtrip ok')", env)
            self.assertEqual(self.exchange(proc, {"apiVersion": 1})["method"], "hello")
            request = self.exchange(proc, {"ok": "é日本"})
            self.assertEqual(request["params"]["text"], "é日本")
            proc.stdin.close()
            proc.wait(timeout=5)
            self.assertIn("roundtrip ok", proc.stderr.read().decode("ascii"))

    def test_child_stdout_and_stdin_are_isolated(self):
        code = """import praide, subprocess, sys, os
subprocess.run([sys.executable, '-c', "print('stray')"])
os.system('"' + sys.executable + '" -c "print(chr(115)+chr(116)+chr(114)+chr(97)+chr(121))"')
subprocess.run([sys.executable, '-c', 'import sys; sys.stdin.read()'], timeout=2)
print(praide.call('echo'))
"""
        proc = self.start(code)
        self.assertEqual(self.exchange(proc, {"apiVersion": 1})["method"], "hello")
        self.exchange(proc, "received")
        proc.stdin.close()
        proc.wait(timeout=8)
        err = proc.stderr.read().decode("utf-8", "replace")
        self.assertIn("stray", err)

    def test_request_too_large_sends_nothing_after_hello(self):
        proc = self.start("import praide; praide.call('patch.propose', {'edits':[{'content':'x'*2000000}]})")
        self.exchange(proc, {"apiVersion": 1})
        proc.wait(timeout=5)
        self.assertNotEqual(proc.returncode, 0)
        self.assertEqual(proc.stdout.read(), b"")
        self.assertIn("RequestTooLarge", proc.stderr.read().decode("utf-8", "replace"))

    def test_null_id_host_error_maps_and_codes_are_strings(self):
        proc = self.start("import praide\ntry: praide.call('x')\nexcept praide.PraideError as e: print(type(e.code).__name__, e.code, e.rpc_code, e.message)")
        self.exchange(proc, {"apiVersion": 1})
        req = json.loads(proc.stdout.readline())
        proc.stdin.write((json.dumps({"id": None, "error": {"code": -32602, "message": "bad"}})+"\n").encode()); proc.stdin.flush()
        proc.stdin.close()
        proc.wait(timeout=5)
        stderr = proc.stderr.read().decode("utf-8")
        self.assertIn("str InvalidParams -32602 bad", stderr)

    def test_domain_error_code_is_a_string(self):
        proc = self.start("import praide\ntry: praide.call('x')\nexcept praide.PraideError as e: print(type(e.code).__name__, e.code)")
        self.exchange(proc, {"apiVersion": 1})
        req = json.loads(proc.stdout.readline())
        proc.stdin.write((json.dumps({"id": req["id"], "error": {"code": -32000, "message": "Forbidden: blocked", "data": {"code": "Forbidden", "message": "blocked"}}})+"\n").encode()); proc.stdin.flush()
        proc.stdin.close(); proc.wait(timeout=5)
        self.assertIn("str Forbidden", proc.stderr.read().decode("utf-8"))

    def test_step_truncation_uses_host_character_limit(self):
        proc = self.start("import praide\nwith praide.run.step('sub') as step: step.summary = 'é' * 3000")
        self.exchange(proc, {"apiVersion": 1})
        start = json.loads(proc.stdout.readline())
        proc.stdin.write((json.dumps({"id": start["id"], "result": None})+"\n").encode()); proc.stdin.flush()
        finish = json.loads(proc.stdout.readline())
        self.assertEqual(finish["method"], "step.finish")
        self.assertEqual(len(finish["params"]["summary"]), 2000)
        proc.stdin.write((json.dumps({"id": finish["id"], "result": None})+"\n").encode()); proc.stdin.flush()
        proc.stdin.close(); proc.wait(timeout=5)

    def test_closed_host_skips_context_finish_after_rpc_eof(self):
        proc = self.start("import praide\nwith praide.run.step('sub'):\n    praide.run.context()")
        self.exchange(proc, {"apiVersion": 1})
        start = json.loads(proc.stdout.readline())
        proc.stdin.write((json.dumps({"id": start["id"], "result": None})+"\n").encode()); proc.stdin.flush()
        context = json.loads(proc.stdout.readline())
        proc.stdin.close(); proc.wait(timeout=5)
        self.assertEqual(proc.returncode, 1)
        self.assertEqual(proc.stdout.read(), b"")

    def test_public_helpers_serialize_expected_fields(self):
        code = "import praide,json; praide.files.list('src', 7); print(json.dumps(praide.batch_item('k','t',anchors=[{'kind':'file','path':'x'}])))"
        proc = self.start(code)
        first = self.exchange(proc, {"apiVersion": 1})
        second = self.exchange(proc, [])
        self.assertEqual(second["params"], {"path": "src", "maxEntries": 7})
        proc.stdin.close(); proc.wait(timeout=5)
        output = json.loads(proc.stderr.read().decode("utf-8").splitlines()[-1])
        self.assertEqual(output, {"key": "k", "title": "t", "anchors": [{"kind": "file", "path": "x"}]})

    def test_script_headers_declare_supported_python(self):
        for folder in ("workflows", "templates", "examples"):
            for path in (ROOT / folder).rglob("*.py"):
                text = path.read_text(encoding="utf-8")
                if "# /// script" in text:
                    self.assertIn('# requires-python = ">=3.10"', text, str(path))


if __name__ == "__main__":
    unittest.main()
