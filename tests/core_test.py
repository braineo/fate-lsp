#!/usr/bin/env python3
"""Tests of the core against tests/fake_server.py; no real language server needed.

usage: cargo build --release && python3 -m unittest -v tests/core_test.py

Two fake servers serve one language, one speaking UTF-8 positions and one
UTF-16, so every test also exercises routing to several servers.
"""
import json, os, shutil, subprocess, sys, tempfile, threading, time, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
CORE = os.path.join(os.path.dirname(HERE), "target/release/fate-lsp")
TEXT = "let żółw = 1;\nprint(żółw) // żółw\nlast line\n"


def write(path, text=""):
    with open(path, "w") as f:
        f.write(text)


def read_log(path):
    with open(path) as f:
        return [json.loads(line) for line in f]


class Core(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="fate-lsp-test")
        self.path = os.path.join(self.dir, "a.fake")
        self.log = os.path.join(self.dir, "server.log")
        write(self.path, TEXT)
        write(os.path.join(self.dir, ".git"))  # marks the project root
        config = os.path.join(self.dir, "config.toml")
        fake = os.path.join(HERE, "fake_server.py")
        with open(config, "w") as f:
            for name, encoding in (("one", "utf-8"), ("two", "utf-16")):
                f.write('[server.%s]\ncommand = "%s"\nargs = ["%s", "%s", "%s", "%s"]\n' % (name, sys.executable, fake, name, encoding, self.log))
            f.write('[[language]]\nname = "fake"\nextensions = ["fake"]\nservers = ["one", "two"]\n')
        self.core = subprocess.Popen([CORE, "--config", config], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        self.inbox, self.ids, self.version = [], 0, 0
        threading.Thread(target=lambda: [self.inbox.append(json.loads(line)) for line in self.core.stdout], daemon=True).start()
        self.send(m="open", path=self.path, text=TEXT)
        ready = self.wait(lambda m: m["m"] == "buffer" and [s["state"] for s in m["servers"]] == ["ready", "ready"] and "hover" in m["features"])
        self.assertTrue(ready, "both servers ready")

    def tearDown(self):
        if self.core.poll() is None:
            self.core.stdin.close()
            self.core.wait(5)
        self.core.stdout.close()
        shutil.rmtree(self.dir, ignore_errors=True)

    def send(self, **message):
        self.core.stdin.write(json.dumps(message) + "\n")
        self.core.stdin.flush()

    def wait(self, predicate, timeout=5):
        end = time.time() + timeout
        while time.time() < end:
            for message in self.inbox:
                if predicate(message):
                    self.inbox.remove(message)
                    return message
            time.sleep(0.005)

    def ask(self, kind, start=None, end=None, args=None, wait=True):
        self.ids += 1
        message = dict(m="request", id=self.ids, path=self.path, version=self.version, kind=kind)
        for key, value in (("start", start), ("end", end), ("args", args)):
            if value is not None:
                message[key] = value
        self.send(**message)
        if wait:
            return self.result(self.ids)

    def result(self, request_id):
        answer = self.wait(lambda m: m["m"] == "result" and m["id"] == request_id)
        self.assertTrue(answer, "an answer arrives")
        return answer

    def change(self, start, end, text):
        self.version += 1
        self.send(m="change", path=self.path, version=self.version, start=start, end=end, text=text)

    def logged(self, method, server=None, timeout=3):
        """Messages with `method` that the fake servers received."""
        end = time.time() + timeout
        while True:
            entries = read_log(self.log)
            found = [e["msg"] for e in entries if e["msg"].get("method") == method and server in (None, e["server"])]
            if found or time.time() > end:
                return found
            time.sleep(0.02)

    # ---- tests

    def test_sync_and_positions_in_both_encodings(self):
        # Byte column 11 on line 1 is just after "print(żółw": 6 + 5 bytes.
        hover = self.ask("hover", [1, 13])["value"]
        self.assertEqual(hover, "one sees: print(żółw|) // żółw\n\n---\n\ntwo sees: print(żółw|) // żółw")
        # Replace the first "żółw" (line 0, bytes 4..11) and check both servers followed.
        self.change([0, 4], [0, 11], "x")
        self.assertEqual(self.ask("hover", [0, 5])["value"], "one sees: let x| = 1;\n\n---\n\ntwo sees: let x| = 1;")

    def test_edit_cancels_requests_for_old_text(self):
        self.change([2, 0], [2, 0], "SLOW ")
        self.ask("hover", [2, 1], wait=False)
        pending = self.ids
        self.change([2, 0], [2, 0], "x")
        self.assertEqual(self.result(pending).get("error"), "superseded by an edit")
        self.assertTrue(self.logged("$/cancelRequest"))

    def test_stale_version_is_refused(self):
        self.version = 7
        self.assertEqual(self.ask("hover", [0, 0]).get("error"), "superseded by an edit")

    def test_watched_files(self):
        self.assertTrue(self.logged("workspace/didChangeWatchedFiles") == [])
        time.sleep(0.3)  # the watcher starts when the servers register
        write(os.path.join(self.dir, "new.fake"), "x")
        write(os.path.join(self.dir, "ignored.txt"), "x")
        for server in ("one", "two"):
            sent = self.logged("workspace/didChangeWatchedFiles", server)
            self.assertEqual([(os.path.basename(c["uri"]), c["type"]) for m in sent for c in m["params"]["changes"]], [("new.fake", 1)])

    def test_code_action_command_and_apply_edit_round_trip(self):
        actions = self.ask("code-action", [0, 0], [0, 0])["value"]
        self.assertEqual([(a["server"], a["title"]) for a in actions][::2], [("one", "one: insert a line"), ("two", "two: insert a line")])
        self.ask("execute-action", args={"index": 2}, wait=False)
        edit = self.wait(lambda m: m["m"] == "apply-edit")
        self.assertEqual(edit["edit"]["changes"], [{"path": self.path, "edits": [{"start": [0, 0], "end": [0, 0], "text": "inserted by two\n"}]}])
        self.send(m="applied", id=edit["id"], ok=True)
        self.assertEqual(self.result(self.ids)["value"], True)
        time.sleep(0.2)
        answers = [e["msg"] for e in read_log(self.log) if e["server"] == "two" and e["msg"].get("id") == "s2"]
        self.assertEqual(answers[0]["result"], {"applied": True})

    def test_rename_with_file_operation(self):
        edit = self.ask("rename", [1, 8], args={"name": "movefile"})["value"]
        self.assertEqual(edit["changes"], [
            {"path": self.path, "edits": [{"start": [1, 6], "end": [1, 13], "text": "movefile"}]},
            {"op": "rename", "from": self.path, "path": self.path + ".moved", "overwrite": False, "lenient": False}])

    def test_prepare_rename(self):
        # On the second "żółw" of line 1: its range and text come back in byte columns.
        self.assertEqual(self.ask("prepare-rename", [1, 8])["value"], {"start": [1, 6], "end": [1, 13], "placeholder": "żółw"})
        # On "=" there is nothing to rename.
        self.assertEqual(self.ask("prepare-rename", [0, 12]).get("error"), "this cannot be renamed")
        self.assertEqual(self.logged("textDocument/prepareRename", "two", timeout=0.2), [])

    def test_document_highlight_merges_and_dedups(self):
        marks = self.ask("document-highlight", [1, 8])["value"]
        self.assertEqual([(m["start"], m["end"]) for m in marks], [([0, 4], [0, 11]), ([1, 6], [1, 13]), ([1, 18], [1, 25])])
        self.assertEqual(len(self.logged("textDocument/documentHighlight")), 2)

    def test_formatting_uses_first_server_only(self):
        edit = self.ask("formatting", args={"tabSize": 4, "insertSpaces": True})["value"]
        self.assertEqual(edit["changes"][0]["edits"], [{"start": [0, 0], "end": [0, 0], "text": "// formatted by one\n"}])
        self.assertEqual(self.logged("textDocument/formatting", "two", timeout=0.2), [])

    def test_crashed_server_is_restarted(self):
        self.ask("code-action", [0, 0], [0, 0])
        self.assertEqual(self.ask("execute-action", args={"index": 1}).get("error"), "the server exited")
        self.assertTrue(self.wait(lambda m: m["m"] == "message" and "restarting" in m["text"]))
        deadline = time.time() + 5
        while "one sees: let" not in (self.ask("hover", [0, 3]).get("value") or "") and time.time() < deadline:
            time.sleep(0.05)
        self.assertLess(time.time(), deadline, "the restarted server answers again")

    def test_shutdown_then_exit(self):
        self.core.stdin.close()
        self.core.wait(5)
        for server in ("one", "two"):
            self.assertTrue(self.logged("shutdown", server))
            self.assertTrue(self.logged("exit", server))


if __name__ == "__main__":
    unittest.main()
