import json
import os
import pathlib
import tempfile
import unittest
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from praide_mock import MockHost

ROOT = pathlib.Path(__file__).resolve().parents[1]

class MockHostTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        (self.root / "src").mkdir()
        (self.root / "src" / "hello.txt").write_text("é你好!" * 20, encoding="utf-8")
        (self.root / "README.md").write_text("Praide fixture", encoding="utf-8")
        self.fixture = {"project_dir": str(self.root), "task": {"id":"task-1","title":"Task é你好","linkedNoteIds":["n1","gone"],"subTasks":[{"id":"s1","title":"Step","status":"ready"}]}, "notes":[{"id":"n1","content":"note"}], "models":{"registry":[{"id":"m1","contextLimit":20}],"default":"m1"}, "model_responses":[{"text":"ok","finishReason":"stop","usage":{"promptTokens":2},"model":"m1","ms":7}]}
    def tearDown(self): self.tmp.cleanup()

    def script(self, text):
        p=self.root / "script.py"; p.write_text(text,encoding="utf-8"); return p

    def test_sdk_runs_example_scripts(self):
        # hello and propose_split do not call a model; steps has a step-free fixture.
        for name in (
            "hello.py",
            "edit_file.py",
            "propose.py",
            "propose_split.py",
            "steps.py",
            "conversation.py",
        ):
            with self.subTest(name=name):
                f=dict(self.fixture); f["task"]={**self.fixture["task"],"subTasks":[]}
                result=MockHost(f).run(ROOT/"examples"/name)
                self.assertEqual(result.outcome,"needs_review",result.log)
        ask=MockHost(self.fixture).run(ROOT/"examples"/"ask.py")
        self.assertEqual(ask.outcome,"needs_review",ask.log)
        self.assertTrue(any(c["method"]=="models.complete" for c in ask.calls))
        fixture=dict(self.fixture)
        fixture["models"]={"registry":[{"id":"m1","contextLimit":4096}],"default":"m1"}
        fixture["model_responses"]=[{"text":"{\"files\":[]}"},{"text":"{\"action\":\"edit\",\"summary\":\"mocked edit\",\"edits\":[{\"op\":\"write\",\"path\":\"created.txt\",\"content\":\"content\"}]}"}]
        bundled=MockHost(fixture).run(ROOT/"workflows"/"main.py")
        self.assertEqual(bundled.outcome,"needs_review",bundled.log)
        self.assertEqual(len(bundled.patches),1)

    def test_all_methods_and_unknown_method(self):
        host=MockHost(self.fixture)
        host.fixture["patches"]=[{"index":1,"status":"applied","attempt":1}]
        method_params={"hello":{"apiVersion":1},"run.context":{},"run.patches":{"after":0,"limit":20},"run.set_summary":{"text":"summary","upToPatch":1},"patch.thinking":{"text":"thinking"},"tasks.get":{"id":"task-1"},"tasks.list":{},"notes.get":{"id":"n1"},"notes.for_task":{"taskId":"task-1"},"models.list":{},"models.complete":{"messages":[{"role":"user","content":"x"}]},"files.read":{"path":"src/hello.txt"},"files.list":{},"tasks.propose":{"title":"proposed"},"tasks.propose_batch":{"items":[{"key":"a","title":"batch"}]},"tasks.propose_subtasks":{"taskId":"task-1","items":[{"title":"sub"}]},"proposals.list":{},"patch.propose":{"title":"edit","edits":[{"op":"write","path":"new.txt","content":"x"}]},"step.start":{"subtaskId":"s1"},"step.finish":{"subtaskId":"s1","outcome":"needs_review"},"run.finish":{"outcome":"needs_review"}}
        for method,params in method_params.items():
            if method!="hello":host.hello=True
            response=host.handle_line(json.dumps({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            with self.subTest(method=method):self.assertIn("result",response,response)
        self.assertEqual(len([x for x in host.calls]),21)
        e=host.handle_line('{"jsonrpc":"2.0","id":2,"method":"missing","params":{}}')["error"]
        self.assertEqual(e["code"],-32601)

    def test_strict_params_and_finish_rules(self):
        h=MockHost(self.fixture); h.hello=True
        for params in ({"id":"task-1","extra":1},{}):
            r=h.handle_line(json.dumps({"jsonrpc":"2.0","id":1,"method":"tasks.get","params":params}))
            self.assertEqual(r["error"]["code"],-32602)
        r=h.handle_line('{"jsonrpc":"2.0","id":1,"method":"tasks.list","params":{"extra":1}}')
        self.assertEqual(r["error"]["code"],-32602)
        r=h.handle_line('{"jsonrpc":"2.0","id":1,"method":"run.finish","params":{"outcome":"completed"}}')
        self.assertEqual(r["error"]["data"]["code"],"Forbidden")
        for _ in range(2):h.handle_line('{"jsonrpc":"2.0","id":1,"method":"run.finish","params":{"outcome":"failed"}}')
        self.assertEqual(h.calls[-1]["error"]["code"],"Validation")

    def test_step_flow_and_resume(self):
        h=MockHost(self.fixture);h.hello=True
        fresh= h._dispatch("run.context",{})
        self.assertEqual(fresh["patch"]["files"],[])
        self.assertEqual(fresh["patch"]["steps"],[])
        call=lambda m,p:h._dispatch(m,p)
        call("step.start",{"subtaskId":"s1"}); call("step.finish",{"subtaskId":"s1","outcome":"failed"})
        ctx=call("run.context",{});self.assertEqual(ctx["resume"]["pending"][0]["status"],"failed")
        call("step.start",{"subtaskId":"s1"});call("step.finish",{"subtaskId":"s1","outcome":"needs_review"})
        self.assertEqual(call("run.context",{})["resume"]["done"],1)
        h.fixture["patch"]={
            "files":[{"path":"src/a.py","op":"modify"}],
            "steps":[{
                "subtaskId":"s1",
                "result":{"outcome":"needs_review"},
                "files":[{"path":"src/a.py","op":"modify"}],
            }],
        }
        resumed=call("run.context",{})
        self.assertEqual(resumed["patch"]["files"],h.fixture["patch"]["files"])
        self.assertEqual(resumed["patch"]["steps"],h.fixture["patch"]["steps"])

    def test_files_and_patch_stay_in_memory(self):
        (self.root/".env").write_text("secret"); h=MockHost(self.fixture);h.hello=True
        for path in (".env",".git/config","../outside"):
            with self.subTest(path=path),self.assertRaises(Exception):h._dispatch("files.read",{"path":path})
        self.assertTrue(h._dispatch("files.read",{"path":"src/hello.txt","maxBytes":3})["truncated"])
        for i in range(510):(self.root/f"entry{i}").touch()
        self.assertEqual(len(h._dispatch("files.list",{"maxEntries":999})),500)
        h._dispatch("patch.propose",{"title":"write/replace","edits":[{"op":"write","path":"new.txt","content":"before"},{"op":"replace","path":"new.txt","search":"before","replace":"after"}]})
        self.assertEqual(h.patches[0]["files"][0]["after"],"after");self.assertFalse((self.root/"new.txt").exists())
        for search in ("missing","x"):
            with self.assertRaises(Exception):h._dispatch("patch.propose",{"title":"bad","edits":[{"op":"write","path":"x.txt","content":"xx"},{"op":"replace","path":"x.txt","search":search,"replace":"z"}]})
        with self.assertRaises(Exception):h._dispatch("patch.propose",{"title":"twice","edits":[{"op":"write","path":"two.txt","content":"xx"},{"op":"replace","path":"two.txt","search":"x","replace":"z"}]})
        for i in range(19):h._dispatch("patch.propose",{"title":"p","edits":[{"op":"write","path":f"p{i}","content":"x"}]})
        with self.assertRaises(Exception):h._dispatch("patch.propose",{"title":"p","edits":[{"op":"write","path":"last","content":"x"}]})

    def test_shared_line_edit_fixture(self):
        cases = json.loads((ROOT / "tests" / "fixtures" / "line_edits.json").read_text(encoding="utf-8"))
        for index, case in enumerate(cases):
            with self.subTest(name=case["name"]):
                host = MockHost(self.fixture)
                path = self.root / f"fixture-{index}.txt"
                path.write_bytes(case["input"].encode("utf-8"))
                edit = {"op": case["op"], "path": path.name, "content": case["content"]}
                if case["op"] == "insert":
                    edit.update(line=case["line"], expect=case["expect"])
                else:
                    edit.update(start=case["start"], end=case["end"], expect=case["expect"])
                params = {"title": case["name"], "edits": [edit]}
                if "expected" in case:
                    host._dispatch("patch.propose", params)
                    self.assertEqual(host.patches[0]["files"][0]["after"], case["expected"])
                else:
                    with self.assertRaises(Exception) as caught:
                        host._dispatch("patch.propose", params)
                    self.assertIn(case["error"], str(caught.exception))

    def test_proposals_and_canned_model(self):
        h=MockHost(self.fixture);h.hello=True
        for i in range(20):h._dispatch("tasks.propose",{"title":f"p{i}"})
        with self.assertRaises(Exception):h._dispatch("tasks.propose",{"title":"21"})
        h=MockHost(self.fixture);h.hello=True
        with self.assertRaises(Exception):h._dispatch("tasks.propose_batch",{"items":[{"key":"bad key","title":"x"}]})
        with self.assertRaises(Exception):h._dispatch("tasks.propose_batch",{"items":[{"key":"b","title":"x","dependsOnKey":"a"}]})
        r=h._dispatch("models.complete",{"messages":[{"role":"user","content":"x"}]})
        self.assertEqual(r["text"],"ok");self.assertEqual(r["ms"],7)
        with self.assertRaises(Exception):h._dispatch("models.complete",{"messages":[{"role":"user","content":"x"*90}]})

    def test_utf8_and_timeout(self):
        old=os.environ.pop("PYTHONUTF8",None)
        try:
            p=self.script("from praide import tasks, run\nt = tasks.get('task-1')\nassert 'é你好' in t['title']\nrun.finish('needs_review', summary=t['title'])\n")
            self.assertEqual(MockHost(self.fixture).run(p).summary,"Task é你好")
        finally:
            if old is not None:os.environ["PYTHONUTF8"]=old
        p=self.script("import time\ntime.sleep(3)\n")
        r=MockHost(self.fixture).run(p,timeout=.2);self.assertTrue(r.timed_out);self.assertEqual(r.outcome,"failed")

    def test_request_line_limits(self):
        sdk=self.script("from praide import call\ncall('x'*1000000)\n")
        result=MockHost(self.fixture).run(sdk)
        self.assertIn("RequestTooLarge",result.log)
        raw=self.script("import json,sys\nsys.stdout.write('x'*1048577+'\\n'); sys.stdout.flush()\nr=json.loads(sys.stdin.readline())\nassert r['error']['code']==-32600 and r['id'] is None\n")
        self.assertEqual(MockHost(self.fixture).run(raw).exit_code,0)

if __name__=="__main__":unittest.main()
