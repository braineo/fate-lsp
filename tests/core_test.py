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
                f.write('[server.%s]\nroots = ["%s.marker"]\nroot = "%s"\n' % (name, name, "nearest" if name == "one" else "outermost"))
                f.write('vscode-extension = "vendor.%s"\ncommand = "%s"\nargs = ["%s", "%s", "%s", "%s"]\n' % (name, sys.executable, fake, name, encoding, self.log))
                f.write('[server.%s.commands."fake.applyEdit"]\ntitle = "Insert a line"\narguments = "uri"\n' % name)
                f.write('[server.%s.settings]\n"py.base" = "default of %s"\n"py.mode" = "default"\nroot = "${root}"\n' % (name, name))
            f.write('[server.three]\ncommand = "%s"\nargs = ["%s", "three", "utf-8", "%s"]\nroots = ["three.config"]\nrequires-root = true\n' % (sys.executable, fake, self.log))
            f.write('[[language]]\nname = "fake"\nextensions = ["fake"]\nservers = ["one", "two"]\n')
            for name, adapter in (("lint", "eslint"), ("rusty", "rust-analyzer"), ("bad", "nope")):
                f.write('[server.%s]\nadapter = "%s"\ncommand = "%s"\nargs = ["%s", "%s", "utf-8", "%s"]\n' % (name, adapter, sys.executable, fake, name, self.log))
            f.write('[[language]]\nname = "adapted"\nextensions = ["adp"]\nservers = ["lint", "rusty", "bad"]\n')
            f.write('[server.broken]\ncommand = "%s"\nargs = ["%s", "broken", "utf-8", "%s"]\n' % (sys.executable, fake, self.log))
            f.write('[[language]]\nname = "unlucky"\nextensions = ["unlucky"]\nservers = ["broken", "one"]\n')
            f.write('[[language]]\nname = "needy"\nextensions = ["needy"]\nservers = ["three", "one"]\n')
        self.user_settings = os.path.join(self.dir, "xdg/fate-lsp/settings.json")
        os.makedirs(os.path.dirname(self.user_settings))
        self.core = subprocess.Popen([CORE, "--config", config], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
                                     env=dict(os.environ, XDG_CONFIG_HOME=os.path.join(self.dir, "xdg")))
        self.inbox, self.ids, self.version = [], 0, 0
        threading.Thread(target=lambda: [self.inbox.append(json.loads(line)) for line in self.core.stdout], daemon=True).start()
        self.open(self.path, TEXT)

    def open(self, path, text, servers=2, **extra):
        self.path, self.version = path, 0
        del self.inbox[:]  # a buffer message from an earlier open of this path is not news
        self.send(m="open", path=path, text=text, **extra)
        ready = self.wait(lambda m: m["m"] == "buffer" and m["path"] == path and [s["state"] for s in m["servers"]] == ["ready"] * servers and "hover" in m["features"])
        self.assertTrue(ready, "servers ready")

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

    def result(self, request_id, **options):
        answer = self.wait(lambda m: m["m"] == "result" and m["id"] == request_id, **options)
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

    def test_servers_are_told_what_is_used(self):
        document = self.logged("initialize", "one")[0]["params"]["capabilities"]["textDocument"]
        self.assertEqual(document["semanticTokens"]["requests"], {"full": True, "range": True})
        self.assertTrue(document["signatureHelp"]["contextSupport"])
        for kind in ("publishDiagnostics", "diagnostic"):
            self.assertEqual(document[kind]["tagSupport"], {"valueSet": [1, 2]})

    def test_a_request_a_busy_server_refuses_is_retried(self):
        busy = self.log + ".busy"
        write(busy)
        self.ask("document-highlight", [0, 5], wait=False)
        pending = self.ids
        time.sleep(0.8)
        self.assertGreater(len(self.logged("textDocument/documentHighlight", "one")), 1)
        stale = self.logged("initialize", "one")[0]["params"]["capabilities"]["general"]["staleRequestSupport"]
        self.assertTrue(stale["cancel"])
        self.assertIn("textDocument/documentHighlight", stale["retryOnContentModified"])
        self.assertNotIn("workspace/executeCommand", stale["retryOnContentModified"])
        # Of the kinds with a type of their own, what is asked second as well.
        for method in ("textDocument/hover", "textDocument/prepareRename", "callHierarchy/incomingCalls", "callHierarchy/outgoingCalls"):
            self.assertEqual(stale["retryOnContentModified"].count(method), 1, method)
        os.remove(busy)
        answer = self.result(pending)
        self.assertIsNone(answer.get("error"))
        self.assertTrue(answer["value"])
        # Not after an edit, as the question was about the text before.
        write(busy)
        self.ask("document-highlight", [0, 5], wait=False)
        pending = self.ids
        self.change([2, 0], [2, 0], "x")
        self.assertEqual(self.result(pending).get("error"), "superseded by an edit")
        time.sleep(0.3)
        asked = len(self.logged("textDocument/documentHighlight"))
        time.sleep(0.8)
        self.assertEqual(len(self.logged("textDocument/documentHighlight")), asked)

    def test_a_server_that_stays_busy_is_an_error_and_not_an_empty_answer(self):
        write(self.log + ".busy")
        self.ask("document-highlight", [0, 5], wait=False)
        self.assertEqual(self.result(self.ids, timeout=20).get("error"), "content modified")

    def test_references_start_in_the_file_asked_from(self):
        write(self.log + ".files")
        places = self.ask("references", [0, 0])["value"]
        self.assertEqual([(os.path.basename(p["path"]), p["line"]) for p in places],
                         [("a.fake", 0), ("a.fake", 1), ("0.fake", 0), ("0.fake", 1), ("z.fake", 0)])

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
        # A look at what is there leaves the actions on offer as they are.
        looked = self.ask("code-action", [0, 0], [0, 0], args={"automatic": True, "only": ["source.organizeImports"]})["value"]
        self.assertEqual([m["params"]["context"]["triggerKind"] for m in self.logged("textDocument/codeAction", "one")], [1, 2])
        self.assertEqual([a["kind"] for a in looked], ["source.organizeImports"] * 2)
        self.assertEqual([(a["server"], a["title"]) for a in actions][::2], [("one", "one: insert a line"), ("two", "two: insert a line")])
        self.ask("execute-action", args={"index": 2}, wait=False)
        edit = self.wait(lambda m: m["m"] == "apply-edit")
        self.assertEqual(edit["edit"]["changes"], [{"path": self.path, "edits": [{"start": [0, 0], "end": [0, 0], "text": "inserted by two\n"}]}])
        self.send(m="applied", id=edit["id"], ok=True)
        self.assertEqual(self.result(self.ids)["value"], True)
        time.sleep(0.2)
        answers = [e["msg"] for e in read_log(self.log) if e["server"] == "two" and e["msg"].get("id") == "s2"]
        self.assertEqual(answers[0]["result"], {"applied": True})

    def test_commands_are_listed_and_run(self):
        self.send(m="open", path=self.path, text=TEXT)
        buffer = self.wait(lambda m: m["m"] == "buffer" and [x["state"] for x in m["servers"]] == ["ready", "ready"])
        self.assertEqual(buffer["commands"], [
            {"id": "fake.applyEdit", "title": "Insert a line", "server": "one", "needs": "nothing"},
            {"id": "fake.crash", "title": "fake.crash", "server": "one", "needs": "nothing"},
            {"id": "fake.silent", "title": "fake.silent", "server": "one", "needs": "nothing"}])
        self.assertIn('--- commands of one   (M-x fate-lsp-run-command)\nfake.applyEdit   "Insert a line"   arguments: Uri\nfake.crash   arguments: None\nfake.silent   arguments: None', self.describe(self.path))
        # Running one sends it with the arguments its definition names.
        self.ask("execute-command", args={"command": "fake.applyEdit"}, wait=False)
        edit = self.wait(lambda m: m["m"] == "apply-edit")
        self.assertEqual(edit["edit"]["changes"][0]["edits"][0]["text"], "inserted by one\n")
        self.send(m="applied", id=edit["id"], ok=True)
        self.assertEqual(self.result(self.ids)["value"], True)
        # One that is not offered says so at once.
        self.assertEqual(self.ask("execute-command", args={"command": "nope"}).get("error"), "no server offers the command `nope` here")

    def test_completion_scores_edits_and_commit_characters(self):
        # After "pr" of "print(" on line 1: the word goes on for three more characters.
        self.send(m="complete", path=self.path, version=0, pos=[1, 2], id=7)
        done = self.wait(lambda m: m["m"] == "completion" and m["id"] == 7 and not m["incomplete"])
        items = {i["label"]: i for i in done["items"]}
        # "pop_item" has no "r"; a prefix in the server's order.
        self.assertEqual(list(items), ["println", "print"])
        self.assertEqual((items["print"]["after"], items["print"]["commit"]), (3, "("))
        # From the list's defaults, and no word to replace without an edit.
        self.assertEqual((items["println"].get("after"), items["println"]["commit"], items["println"]["insert"]), (None, ";", "println()"))
        # A subsequence that starts a word comes before one that does not.
        self.send(m="complete", path=self.path, version=0, pos=[1, 1], id=8)
        done = self.wait(lambda m: m["m"] == "completion" and m["id"] == 8 and not m["incomplete"])
        self.assertEqual([i["label"] for i in done["items"]], ["pop_item", "println", "print"])
        # A plain edit reaches to the end of the word: that is replaced whatever the user prefers.
        self.assertEqual((done["items"][0].get("tail"), done["items"][0].get("after")), (4, None))
        self.change([1, 1], [1, 2], "i")
        self.send(m="complete", path=self.path, version=1, pos=[1, 2], id=9)
        done = self.wait(lambda m: m["m"] == "completion" and m["id"] == 9 and not m["incomplete"])
        self.assertEqual([i["label"] for i in done["items"]], ["pop_item", "println", "print"])

    def type(self, text, line, column):
        """Type TEXT a character at a time as Emacs reports it; return the column after it."""
        for char in text:
            self.change([line, column], [line, column], char)
            column += len(char.encode())
            self.complete(line, column)
        return column

    def complete(self, line, column):
        self.ids += 1
        self.send(m="complete", path=self.path, version=self.version, pos=[line, column], id=self.ids)

    def completed(self, incomplete=False):
        """The candidates for the latest request, by label."""
        done = self.wait(lambda m: m["m"] == "completion" and m["id"] == self.ids and m["incomplete"] == incomplete)
        self.assertTrue(done, "candidates arrive")
        return {i["label"]: i for i in done["items"]}

    def asked(self):
        """The trigger kinds server two was asked for completion with, once it has read everything sent so far."""
        self.assertTrue(self.ask("hover", [0, 0]))
        return [m["params"]["context"]["triggerKind"] for m in self.logged("textDocument/completion", "two", timeout=0)]

    def test_typing_a_word_does_not_restart_completion(self):
        self.change([2, 0], [2, 0], "é ")  # its columns differ between the encodings
        write(self.log + ".hold")
        at = self.type("pri", 2, 3)
        os.remove(self.log + ".hold")
        items = self.completed()
        # Asked at "p", narrowed to "pri"; the word still ends where "last" does.
        self.assertEqual(list(items), ["println", "print"])
        self.assertEqual((items["print"]["after"], items["print"].get("from")), (4, None))
        self.assertEqual(self.asked(), [1])
        self.assertEqual(self.logged("$/cancelRequest", timeout=0), [])
        # The next characters need no server at all, and neither does deleting them.
        at = self.type("ntl", 2, at)
        self.assertEqual(list(self.completed()), ["println"])
        self.change([2, at - 2], [2, at], "")
        self.complete(2, at - 2)
        self.assertEqual(list(self.completed()), ["println", "print"])
        self.assertEqual(self.asked(), [1])
        # Accepting still finds the server's item.
        self.assertNotIn("error", self.ask("completion-item-resolve", args={"label": "print"}))
        # Back to where it was asked and before is another matter.
        self.change([2, 3], [2, at - 2], "")
        self.type("p", 2, 3)
        self.assertEqual(list(self.completed()), ["pop_item", "println", "print"])
        self.assertEqual(self.asked(), [1, 1])

    def test_completion_restarts_for_another_word_or_text(self):
        write(self.log + ".hold")
        self.type("p", 2, 0)
        self.change([0, 0], [0, 0], "x")  # the text the answer is about has changed
        self.type("r", 2, 1)
        self.type(" p", 2, 2)             # a new word
        os.remove(self.log + ".hold")
        self.assertEqual(list(self.completed()), ["pop_item", "println", "print"])
        self.assertEqual(self.asked(), [1, 1, 1])
        self.assertEqual(len(self.logged("$/cancelRequest", "two")), 2)

    def test_incomplete_completion_is_asked_again_without_cancelling(self):
        write(self.log + ".incomplete")
        write(self.log + ".hold")
        at = self.type("pri", 2, 0)
        os.remove(self.log + ".hold")
        self.assertEqual(list(self.completed(incomplete=True)), ["println", "print"])
        # Asked again once for all that was typed meanwhile, then for each character.
        self.assertEqual(self.asked(), [1, 3])
        os.remove(self.log + ".incomplete")
        at = self.type("n", 2, at)
        self.assertEqual(list(self.completed()), ["println", "print"])
        self.assertEqual(self.asked(), [1, 3, 3])
        self.type("t", 2, at)
        self.assertEqual(list(self.completed()), ["println", "print"])
        self.assertEqual(self.asked(), [1, 3, 3])
        self.assertEqual(self.logged("$/cancelRequest", timeout=0), [])

    def test_call_hierarchy(self):
        callers = self.ask("incoming-calls", [1, 8])["value"]
        self.assertEqual([(c["name"], c["line"], c["text"]) for c in callers],
                         [("caller", 1, "print(żółw) // żółw"), ("caller", 2, "last line")])
        self.assertEqual([c["def"] for c in callers], [[0, 0], [0, 0]])
        callees = self.ask("outgoing-calls", [1, 8])["value"]
        self.assertEqual([(c["name"], c["line"]) for c in callees], [("callee", 2)])
        self.assertEqual(len(self.logged("textDocument/prepareCallHierarchy")), 2)
        self.assertEqual(self.logged("callHierarchy/incomingCalls", "two", timeout=0.2), [])
        # Nothing here that calls: an answer all the same.
        self.assertIsNone(self.ask("incoming-calls", [0, 12])["value"])

    def test_signature_help_has_every_overload_and_its_triggers(self):
        # Inside "print(" on line 1.
        shown = self.ask("signature-help", [1, 6])["value"]
        self.assertEqual((shown["label"], shown["index"], shown["pdoc"], shown["doc"], shown["param"]), ("print(what: str)", 1, "the text", "Prints it.", [6, 15]))
        self.assertEqual([s["label"] for s in shown["all"]], ["print()", "print(what: str)"])
        self.send(m="open", path=self.path, text=TEXT)
        buffer = self.wait(lambda m: m["m"] == "buffer" and m["path"] == self.path and m.get("signature-triggers"))
        self.assertEqual(buffer["signature-triggers"], ["(", ","])

    def test_semantic_tokens_in_byte_columns_with_the_servers_names(self):
        tokens = self.ask("semantic-tokens")["value"]
        self.assertEqual((tokens["types"], tokens["modifiers"]), (["variable", "function"], ["deprecated", "readonly"]))
        # line, start, end, type, modifiers: "żółw" is seven bytes.
        self.assertEqual(tokens["data"], [0, 4, 11, 0, 2, 1, 0, 5, 1, 1, 1, 6, 13, 0, 0])

    def test_registration_for_a_glob(self):
        self.assertEqual(self.ask("implementation", [0, 4]).get("error"), "no server provides implementation here")
        special = os.path.join(self.dir, "special/b.fake")
        os.makedirs(os.path.dirname(special))
        write(special, TEXT)
        self.send(m="open", path=special, text=TEXT)
        self.assertTrue(self.wait(lambda m: m["m"] == "buffer" and m["path"] == special and "implementation" in m["features"]))

    def test_a_server_that_refuses_to_initialize_is_not_starting_for_ever(self):
        file = os.path.join(self.dir, "u.unlucky")
        write(file, TEXT)
        self.send(m="open", path=file, text=TEXT)
        self.assertTrue(self.wait(lambda m: m["m"] == "message" and "broken: initialize failed" in m["text"]))
        self.assertTrue(self.wait(lambda m: m["m"] == "buffer" and m["path"] == file and [s["state"] for s in m["servers"]] == ["exited", "ready"]))

    def test_pushed_and_pulled_diagnostics_of_one_server_are_both_shown(self):
        file = os.path.join(self.dir, "y.adp")
        write(file, "one\ntwo\n")
        self.send(m="open", path=file, text="one\ntwo\n")
        first = self.wait(lambda m: m["m"] == "diagnostics" and m["path"] == file)
        self.assertEqual([d["msg"] for d in first["changed"][0][1]], ["pushed"])
        self.assertEqual(first["changed"][0][1][0]["tags"], [1])  # unnecessary: for drawing it faded
        both = self.wait(lambda m: m["m"] == "diagnostics" and m["path"] == file and len(m["changed"][0][1]) == 2)
        self.assertEqual([d["msg"] for d in both["changed"][0][1]], ["pushed", "pulled"])
        # What was pushed is said once: it is still there when the file is opened again.
        self.send(m="close", path=file)
        self.send(m="open", path=file, text="one\ntwo\n")
        again = self.wait(lambda m: m["m"] == "diagnostics" and m["path"] == file and len(m["changed"][0][1]) == 2)
        self.assertEqual([d["msg"] for d in again["changed"][0][1]], ["pushed", "pulled"])

    def diagnostics(self, timeout=5):
        """The next message about diagnostics: {server: [message of each]}."""
        found = self.wait(lambda m: m["m"] == "diagnostics" and m["path"] == self.path, timeout)
        return found and {name: [d["msg"] for d in items] for name, items in found["changed"]}

    def test_diagnostics_wait_for_the_typing_to_pause(self):
        text = "MANY 2\na\nb\nc\n"
        self.open(self.path, text, hold=400)
        for _ in range(8):  # each edit brings others, and nobody would see them
            self.change([1, 0], [1, 0], "x\n")
            self.assertIsNone(self.diagnostics(timeout=0.1))
        start = time.time()
        found = self.diagnostics()
        self.assertEqual(found, {"one": ["line 1", "line 6"], "two": ["line 1", "line 6"]})
        self.assertGreater(time.time() - start, 0.2)
        # Once, not again with every server's answer.
        self.assertIsNone(self.diagnostics(timeout=0.7))

    def test_only_servers_with_other_diagnostics_are_sent(self):
        write(self.log + ".quiet", "two")
        self.open(self.path, "MANY 1\na\nb\n")
        self.change([0, 5], [0, 6], "2")
        self.assertEqual(self.diagnostics(), {"one": ["line 1", "line 2"]})
        write(self.log + ".quiet", "one")
        self.change([0, 5], [0, 6], "1")
        self.assertEqual(self.diagnostics(), {"two": ["line 1"]})
        # As before: nothing is said.
        self.change([2, 0], [2, 0], "b")
        self.assertIsNone(self.diagnostics(timeout=0.9))

    def test_many_diagnostics_are_sent_in_parts_from_the_one_in_view(self):
        write(self.log + ".quiet", "two")
        self.open(self.path, "MANY 2000\n" + "a\n" * 4000)
        self.send(m="view", path=self.path, line=1800)
        self.change([1, 0], [1, 0], "b")  # the line of an edit is in view
        self.send(m="view", path=self.path, line=1800)

        def part(timeout=3):
            found = self.wait(lambda m: m["m"] == "diagnostics" and m["path"] == self.path, timeout)
            return found and (found["lines"], [d["start"][0] for _, items in found["changed"] for d in items])
        parts = [part() for _ in range(3)]
        self.assertIsNone(part(timeout=0.8))
        self.assertTrue(parts[0][0][0] <= 1800 < parts[0][0][1], parts[0][0])
        ends = sorted(lines for lines, _ in parts)
        self.assertEqual([a[1] for a in ends[:-1]], [b[0] for b in ends[1:]], "no line is left out")
        self.assertEqual(sorted(n for _, found in parts for n in found), [1 + 2 * n for n in range(2000)])
        for (first, end), found in parts:
            self.assertTrue(all(first <= n < end for n in found) and len(found) <= 900)
        # A line more: what is below has moved, what is above has not.
        self.change([3000, 0], [3000, 0], "x\n")
        first = part()
        self.assertGreater(first[0][1], 3000)
        rest = [p for p in iter(lambda: part(timeout=0.8), None)]
        self.assertTrue(all(lines[1] > 3000 for lines, _ in rest), rest and rest[0][0])

    def test_progress_of_all_servers_is_one_message(self):
        del self.inbox[:]
        self.change([2, 0], [2, 0], "WORK ")
        self.ask("hover", [2, 1])  # each server says it is at work twenty times
        found = self.wait(lambda m: m["m"] == "progress")
        self.assertEqual(found["servers"], [["one", "Working 19 95%"], ["two", "Working 19 95%"]])
        self.assertIsNone(self.wait(lambda m: m["m"] == "progress", timeout=0.8))
        # The same once more is not news.
        self.ask("hover", [2, 1])
        self.assertIsNone(self.wait(lambda m: m["m"] == "progress", timeout=0.8))

    def test_semantic_tokens_of_the_lines_in_view(self):
        text = "MANY 100\n" + "abc\n" * 100
        full, part = "textDocument/semanticTokens/full", "textDocument/semanticTokens/range"
        lines = lambda first, last: [n for n in self.ask("semantic-tokens", [first, 0], [last, 3])["value"]["data"][::5]]
        # A server without ranges is asked once for all, until the text changes.
        self.open(self.path, text)
        self.assertEqual((lines(10, 12), lines(99, 200), lines(0, 1)), ([10, 11, 12], [99, 100], [1]))
        self.assertEqual(len(self.logged(full)), 1)
        self.change([1, 0], [1, 0], "x\n")
        self.assertEqual(lines(3, 4), [3, 4])
        self.assertEqual((len(self.logged(full)), self.logged(part, timeout=0)), (2, []))
        # One with ranges is asked for the lines and no more.
        file = os.path.join(self.dir, "a.adp")
        write(file, text)
        self.send(m="open", path=file, text=text)
        self.assertTrue(self.wait(lambda m: m["m"] == "buffer" and m["path"] == file and [s["state"] for s in m["servers"]][:2] == ["ready"] * 2))
        self.path, self.version = file, 0
        self.assertEqual((lines(10, 12), lines(50, 51)), ([10, 11, 12], [50, 51]))
        asked = [(m["params"]["range"]["start"]["line"], m["params"]["range"]["end"]["line"]) for m in self.logged(part, "lint")]
        self.assertEqual((asked, self.logged(full, "lint", timeout=0)), ([(10, 12), (50, 51)], []))

    def test_adapters(self):
        file = os.path.join(self.dir, "pkg/x.adp")
        os.makedirs(os.path.dirname(file))
        write(file, "one\ntwo\n")
        self.send(m="open", path=file, text="one\ntwo\n")
        self.path, self.version = file, 0
        buffer = self.wait(lambda m: m["m"] == "buffer" and m["path"] == file and [x["state"] for x in m["servers"]] == ["ready", "ready"])
        # The rust-analyzer adapter offers its requests as commands; the ESLint
        # one hides what only code actions can call.
        self.assertEqual([(c["id"], c["server"], c["needs"]) for c in buffer["commands"]][1:4], [
            ("rust-analyzer.expandMacro", "rusty", "position"), ("rust-analyzer.openDocs", "rusty", "position"), ("rust-analyzer.parentModule", "rusty", "position")])
        self.assertEqual([c["id"] for c in buffer["commands"] if c["server"] == "lint"], [])
        # A user command is a request of the server's own, at point.
        self.ask("execute-command", start=[1, 2], args={"command": "rust-analyzer.expandMacro"})
        shown = self.wait(lambda m: m["m"] == "show-text")
        self.assertEqual((shown["title"], shown["text"], shown["language"]), ("m expanded", "fn expanded_at_1_2() {}", "rust"))
        self.ask("execute-command", start=[0, 0], args={"command": "rust-analyzer.openDocs"})
        self.assertEqual(self.wait(lambda m: m["m"] == "open-url")["url"], "https://example.invalid/doc")
        self.ask("execute-command", args={"command": "rust-analyzer.openCargoToml"})
        place = self.wait(lambda m: m["m"] == "goto")["places"][0]
        self.assertEqual((place["path"], place["line"]), (file, 1))
        self.assertEqual(self.ask("execute-command", args={"command": "rust-analyzer.reloadWorkspace"})["value"], True)
        # Running: the user is asked which, and only the chosen one is run.
        self.ask("execute-command", start=[1, 0], args={"command": "rust-analyzer.run"})
        question = self.wait(lambda m: m["m"] == "ask")
        self.assertEqual((question["question"], question["choices"]), ("Run", ["test at line 1", "cargo check"]))
        self.send(m="answer", id=question["id"], choice=0)
        run = self.wait(lambda m: m["m"] == "run")
        self.assertEqual((run["command"], run["cwd"], run["env"]), (["cargo", "test", "--package", "p", "--", "it works", "--exact"], "/tmp", [["A", "b"]]))
        self.ask("execute-command", start=[0, 0], args={"command": "rust-analyzer.run"})
        self.send(m="answer", id=self.wait(lambda m: m["m"] == "ask")["id"], choice=None)
        self.send(m="answer", id=question["id"], choice=1)  # answered twice: nothing more
        self.assertIsNone(self.wait(lambda m: m["m"] == "run", timeout=0.3))
        # What the servers say outside the protocol.
        self.change([0, 0], [0, 0], "TALK\n")
        self.ask("hover", [0, 1])
        status = self.wait(lambda m: m["m"] == "status")
        self.assertEqual((status["server"], status["level"], status["text"]), ("lint", 2, "warning"))
        self.assertEqual(self.wait(lambda m: m["m"] == "open-url")["url"], "https://example.invalid/rule")
        self.ask("hover", [0, 1])  # the same status again is not news
        self.assertIsNone(self.wait(lambda m: m["m"] == "status", timeout=0.3))
        self.change([0, 0], [1, 0], "")
        report = self.describe(file)
        self.assertIn("    adapter: eslint\n    says: warning, warning\n    offered, not supported: linkedEditingRangeProvider\n    not handled (an adapter would have to): custom/ask (request), custom/note\n", report)
        self.assertIn("rust-analyzer.expandMacro   \"Expand macro recursively\"   from the adapter, needs: position", report)
        self.assertIn("server bad   NOT STARTED: no adapter named `nope` (there are: rust-analyzer, eslint)", report)
        # ESLint's settings: built from the user's `eslint.*` keys the way the
        # VS Code extension builds them, for this file.
        sent = self.config("")[0]
        self.assertEqual((sent["format"], sent["validate"], sent["run"], sent["nodePath"], sent["experimental"]), (False, "on", "onType", None, {"useFlatConfig": False}))
        self.assertEqual(sent["workspaceFolder"], {"uri": "file://" + self.dir, "name": os.path.basename(self.dir)})
        self.assertNotIn("workingDirectory", sent)
        os.makedirs(os.path.join(self.dir, ".vscode"))
        write(os.path.join(self.dir, ".vscode/settings.json"), '{"eslint.format.enable": true, "eslint.run": "onSave", "eslint.workingDirectories": ["pkg", "other"]}')
        sent = self.config("")[0]
        self.assertEqual((sent["format"], sent["run"]), (True, "onSave"))
        self.assertEqual(sent["workingDirectory"], {"directory": os.path.join(self.dir, "pkg") + "/", "!cwd": False})
        self.assertNotIn("eslint", sent)

    def test_rename_with_file_operation(self):
        edit = self.ask("rename", [1, 8], args={"name": "movefile"})["value"]
        self.assertEqual(edit["changes"], [
            {"path": self.path, "edits": [{"start": [1, 6], "end": [1, 13], "text": "movefile"}]},
            {"op": "rename", "from": self.path, "path": self.path + ".moved", "overwrite": False, "lenient": False}])

    def test_rename_needs_a_name(self):
        self.assertEqual(self.ask("rename", [1, 8], args={}).get("error"), "rename: missing field `name`")

    def test_offers_nobody_takes_are_reported(self):
        self.assertIn("    offered, not supported: linkedEditingRangeProvider\n", self.describe(self.path))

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

    def format(self, **more):
        return self.ask("formatting", args=dict({"tabSize": 4, "insertSpaces": True}, **more))

    def formatted_by(self, **more):
        return self.format(**more)["value"]["changes"][0]["edits"][0]["text"].strip().removeprefix("// formatted by ")

    def test_question_from_a_server(self):
        self.change([0, 0], [0, 0], "QUESTION\n")
        def asked(choice):
            self.ask("hover", [0, 1], wait=False)
            questions = [self.wait(lambda m: m["m"] == "ask") for _ in range(2)]
            self.assertEqual(sorted(q["question"] for q in questions), ["one: Restart?", "two: Restart?"])
            for q in questions:
                self.assertEqual((q["choices"], q["unprompted"]), (["Yes", "No"], True))
                self.send(m="answer", id=q["id"], choice=choice)
            return [json.loads(part) for part in self.result(self.ids)["value"].split("\n\n---\n\n")]
        # The action goes back with everything the server put in it.
        self.assertEqual(asked(0), [{"title": "Yes", "data": {"n": 1}}] * 2)
        self.assertEqual(asked(1), [{"title": "No"}] * 2)
        # Dismissed, or no such choice: no action, and the server goes on.
        self.assertEqual(asked(None), [None] * 2)
        self.assertEqual(asked(7), [None] * 2)
        # Nothing to choose from is only a message.
        self.change([0, 0], [0, 8], "QUESTION MUTE")
        self.assertEqual(self.ask("hover", [0, 1])["value"], "null\n\n---\n\nnull")
        self.assertTrue(self.wait(lambda m: m["m"] == "message" and m["text"] == "one: Restart?"))
        self.assertIsNone(self.wait(lambda m: m["m"] == "ask", timeout=0.3))

    def test_question_of_a_server_that_died(self):
        self.change([0, 0], [0, 0], "QUESTION\n")
        self.ask("hover", [0, 1], wait=False)
        questions = [self.wait(lambda m: m["m"] == "ask") for _ in range(2)]
        self.ask("execute-command", args={"command": "fake.crash"}, wait=False)  # server one's
        self.assertTrue(self.wait(lambda m: m["m"] == "buffer" and [s["state"] for s in m["servers"]] != ["ready"] * 2))
        self.assertTrue(self.wait(lambda m: m["m"] == "buffer" and [s["state"] for s in m["servers"]] == ["ready"] * 2))
        for q in questions:
            self.send(m="answer", id=q["id"], choice=0)
        self.change([0, 0], [0, 0], "x")
        self.ask("hover", [1, 0])
        # Only the one that still waits for it hears the answer.
        answered = [e["server"] for e in read_log(self.log) if (e["msg"].get("result") or {}) == {"title": "Yes", "data": {"n": 1}}]
        self.assertEqual(answered, ["two"])

    def test_formatter_is_asked_for_or_named_by_emacs(self):
        # Two servers can format and none is named: neither is asked, the user is.
        choice = {"choose": {"options": ["one", "two"], "current": None, "language": "fake"}}
        self.assertEqual(self.format()["value"], choice)
        self.assertEqual(self.logged("textDocument/formatting", timeout=0.2), [])
        # Emacs names the server it is configured with; only that one formats,
        # and it is not told about the choice.
        self.assertEqual(self.formatted_by(server="two"), "two")
        self.assertEqual(self.logged("textDocument/formatting", "one", timeout=0.2), [])
        self.assertEqual(self.logged("textDocument/formatting", "two")[-1]["params"]["options"], {"tabSize": 4, "insertSpaces": True})
        # The chooser can be reopened and knows the current one.
        self.assertEqual(self.format(server="two", choose=True)["value"]["choose"]["current"], "two")
        # Naming a server that cannot format here is an error, not a fallback.
        self.assertIn("which does not offer formatting here", self.format(server="gone")["error"])
        self.send(m="describe", path=self.path, formatter="one")
        self.assertIn("\nformatter: one\n", self.wait(lambda m: m["m"] == "describe")["text"])

    def test_vscode_default_formatter(self):
        os.makedirs(os.path.join(self.dir, ".vscode"))
        vscode = os.path.join(self.dir, ".vscode/settings.json")
        # The project's VS Code setting names server two's extension.
        write(vscode, '{"editor.defaultFormatter": "vendor.one", "[fake]": {"editor.defaultFormatter": "vendor.two"}}')
        self.assertEqual(self.formatted_by(), "two")
        # Emacs's own choice wins over the project's VS Code setting.
        self.assertEqual(self.formatted_by(server="one"), "one")
        # A formatter that is not a language server here is ignored: the user is asked.
        write(vscode, '{"editor.defaultFormatter": "esbenp.prettier-vscode"}')
        self.assertIn("choose", self.format()["value"])

    def test_crashed_server_is_restarted(self):
        self.ask("code-action", [0, 0], [0, 0])
        self.assertEqual(self.ask("execute-action", args={"index": 1}).get("error"), "the server exited")
        self.assertTrue(self.wait(lambda m: m["m"] == "message" and "restarting" in m["text"]))
        deadline = time.time() + 5
        while "one sees: let" not in (self.ask("hover", [0, 3]).get("value") or "") and time.time() < deadline:
            time.sleep(0.05)
        self.assertLess(time.time(), deadline, "the restarted server answers again")

    def config(self, sections):
        """What server one is given for `sections` of the current file."""
        self.change([0, 0], [0, 0], "CONFIG %s\n" % sections)
        answer = self.ask("hover", [0, 1])["value"].split("\n\n---\n\n")[0]
        self.change([0, 0], [1, 0], "")
        return json.loads(answer)

    def describe(self, path):
        self.send(m="describe", path=path)
        return self.wait(lambda m: m["m"] == "describe" and m["path"] == path)["text"]

    def test_each_server_has_its_own_root(self):
        deep = os.path.join(self.dir, "pkg/deep")
        os.makedirs(deep)
        for marker in ("pkg/one.marker", "pkg/deep/one.marker", "pkg/two.marker", "pkg/deep/two.marker"):
            write(os.path.join(self.dir, marker))
        # Markers above the repository are never looked at.
        for marker in ("one.marker", "two.marker"):
            write(os.path.join(os.path.dirname(self.dir), marker))
        self.addCleanup(lambda: [os.remove(os.path.join(os.path.dirname(self.dir), m)) for m in ("one.marker", "two.marker")])
        file = os.path.join(deep, "x.fake")
        write(file, "x\n")
        self.open(file, "x\n")
        report = self.describe(file)
        self.assertIn("server one   state: ready   root: %s " % deep, report)
        self.assertIn("root chosen by: nearest one.marker", report)
        self.assertIn("server two   state: ready   root: %s " % os.path.join(self.dir, "pkg"), report)
        self.assertIn("root chosen by: outermost two.marker", report)
        # Settings are read from the repository down, whatever the server's root.
        os.makedirs(os.path.join(self.dir, ".vscode"))
        write(os.path.join(self.dir, ".vscode/settings.json"), '{"py.mode": "repo"}')
        self.assertEqual(self.config("py.mode root"), ["repo", deep])
        # A change to that file, above the servers' roots, reaches them unasked.
        before = len(self.logged("workspace/didChangeConfiguration", "one"))
        write(os.path.join(self.dir, ".vscode/settings.json"), '{"py.mode": "changed outside"}')
        deadline = time.time() + 3
        while len(self.logged("workspace/didChangeConfiguration", "one")) == before and time.time() < deadline:
            time.sleep(0.05)
        self.assertGreater(len(self.logged("workspace/didChangeConfiguration", "one")), before)
        # The first buffer, at the top, has no marker: the repository root.
        report = self.describe(os.path.join(self.dir, "a.fake"))
        self.assertIn("root chosen by: repository root, no one.marker found", report)
        # Roots pinned in Emacs win; a server's own pin first.
        pkg = os.path.join(self.dir, "pkg")
        self.open(file, "x\n", **{"roots": [pkg], "server-roots": {"two": deep}})
        report = self.describe(file)
        self.assertIn("server one   state: ready   root: %s " % pkg, report)
        self.assertIn("root chosen by: pinned in .dir-locals.el", report)
        self.assertIn("server two   state: ready   root: %s " % deep, report)
        self.assertIn("root chosen by: pinned for two in .dir-locals.el", report)

    def test_server_that_needs_its_config_file(self):
        file = os.path.join(self.dir, "pkg/n.needy")
        os.makedirs(os.path.dirname(file))
        write(file, "x\n")
        self.open(file, "x\n", servers=1)
        report = self.describe(file)
        self.assertIn("server three   NOT STARTED: needs one of three.config", report)
        self.assertIn("server one   state: ready", report)
        self.assertEqual(self.logged("initialize", "three", timeout=0.3), [])
        # With the file it starts, rooted where the file is.
        write(os.path.join(self.dir, "pkg/three.config"))
        self.open(file, "x\n")
        self.assertIn("server three   state: ready   root: %s " % os.path.dirname(file), self.describe(file))

    def test_settings_layers_per_file(self):
        sub = os.path.join(self.dir, "pkg", "b.fake")
        os.makedirs(os.path.join(self.dir, ".vscode"))
        os.makedirs(os.path.join(self.dir, "pkg/.vscode"))
        write(self.user_settings, '{"py.mode": "user", "py.user": 1}')
        write(os.path.join(self.dir, ".vscode/settings.json"), '{\n  // VS Code allows comments\n  "py.mode": "vscode",\n  "[fake]": {"editor.tabSize": 2},\n}')
        write(os.path.join(self.dir, "pkg/.vscode/settings.json"), '{"py.mode": "package", "py.where": "${workspaceFolder}"}')
        # A file at the root: server definition < user file < .vscode/settings.json.
        self.assertEqual(self.config("py.mode py.base py.user root nothing.here"), ["vscode", "default of one", 1, self.dir, None])
        # A file in a package also gets that package's settings.
        write(sub, "x\n")
        self.open(sub, "x\n")
        self.assertEqual(self.config("py"), [{"base": "default of one", "mode": "package", "user": 1, "where": self.dir}])
        # The report names the layer each value came from.
        self.send(m="describe", path=sub)
        report = self.wait(lambda m: m["m"] == "describe")["text"]
        self.assertIn('py.mode = "package"   [%s]' % os.path.join(self.dir, "pkg/.vscode/settings.json"), report)
        self.assertIn('py.user = 1   [%s]' % self.user_settings, report)
        self.assertIn('py.base = "default of one"   [server definition of one]', report)
        # fate-lsp's own project file is no longer a layer.
        write(os.path.join(self.dir, "pkg/.fate-lsp.json"), '{"py.mode": "ignored"}')
        self.send(m="settings-changed")
        self.assertEqual(self.config("py.mode"), ["package"])

    def test_settings_are_reread_and_servers_told(self):
        self.assertEqual(self.config("py.mode"), ["default"])
        # Nothing set: a namespace is an empty object, one setting is null.
        self.assertEqual(self.config("unset unset.key"), [{}, None])
        before = len(self.logged("workspace/didChangeConfiguration", "one"))
        write(self.user_settings, '{"py.mode": "edited"}')
        self.assertEqual(self.config("py.mode"), ["edited"])
        self.send(m="settings-changed")
        deadline = time.time() + 3
        while len(self.logged("workspace/didChangeConfiguration", "one")) == before and time.time() < deadline:
            time.sleep(0.05)
        sent = self.logged("workspace/didChangeConfiguration", "one")
        self.assertEqual(sent[-1]["params"]["settings"]["py"], {"base": "default of one", "mode": "edited"})
        # A server that reads its settings may show something else now.
        self.assertTrue(self.wait(lambda m: m["m"] == "refresh"))
        # A broken file is reported and ignored, not fatal.
        write(self.user_settings, '{"py.mode": ')
        self.assertEqual(self.config("py.mode"), ["default"])
        self.assertTrue(self.wait(lambda m: m["m"] == "message" and "settings ignored" in m["text"]))

    def test_code_lenses_get_their_commands_in_view(self):
        lenses = self.ask("code-lens", [0, 0], [1, 0])["value"]
        # Two servers; both lenses of line 0 have their own command, and icons are left out.
        self.assertEqual([(l["line"], l["title"]) for l in lenses], [(0, "1 reference"), (0, "Insert")] * 2 + [(2, "says only")] * 2)
        self.assertEqual(len(self.logged("codeLens/resolve")), 4)
        # Nothing is asked again for the same text.
        self.assertEqual(self.ask("code-lens", [0, 0], [3, 0])["value"], lenses)
        self.assertEqual((len(self.logged("textDocument/codeLens")), len(self.logged("codeLens/resolve"))), (2, 4))
        # A command the client runs, one the server runs, and one that is none.
        run = lambda lens: self.ask("run-code-lens", args={"index": lens["index"], "title": lens["title"]})
        self.assertIsNone(run(lenses[0]).get("error"))
        places = self.wait(lambda m: m["m"] == "goto")
        self.assertEqual(([(p["line"], p["path"]) for p in places["places"]], places["focus"]), ([(1, self.path)], True))
        self.assertIsNone(run(lenses[4]).get("error"))
        self.assertEqual(self.logged("workspace/executeCommand", timeout=0.1), [])
        self.assertIsNone(run(lenses[3]).get("error"))
        self.assertEqual(self.wait(lambda m: m["m"] == "apply-edit")["label"], "fake")
        self.assertEqual(run(dict(lenses[0], title="2 references")).get("error"), "the code lenses have changed")
        self.change([2, 0], [2, 0], "x")
        self.assertEqual(run(lenses[0]).get("error"), "the code lenses have changed")

    def test_each_of_several_questions_to_a_server_is_retried(self):
        write(self.log + ".busy")
        self.ask("code-lens", [0, 0], [1, 0], wait=False)
        self.assertTrue(self.logged("codeLens/resolve", "two"))
        os.remove(self.log + ".busy")
        lenses = self.result(self.ids)["value"]
        self.assertEqual([l["title"] for l in lenses if l["line"] == 0], ["1 reference", "Insert"] * 2)

    def test_rust_lens_commands_are_advertised(self):
        file = os.path.join(self.dir, "a.adp")
        write(file, TEXT)
        self.open(file, TEXT)
        commands = self.logged("initialize", "rusty")[0]["params"]["capabilities"]["experimental"]["commands"]["commands"]
        self.assertEqual(commands, ["rust-analyzer.runSingle", "rust-analyzer.showReferences"])

    def test_type_hierarchy(self):
        names = lambda kind, at: [(p["name"], p["line"], p["def"], p["text"]) for p in self.ask(kind, at)["value"] or []]
        self.assertEqual(names("supertypes", [1, 2]), [("Above", 0, [0, 0], "let żółw = 1;")])
        self.assertEqual([n[0] for n in names("subtypes", [1, 2])], ["Below", "Beside"])
        self.assertEqual(names("subtypes", [0, 12]), [])  # on "=": not a type

    def test_folding_and_selection(self):
        self.assertEqual(self.ask("folding-range")["value"], [[0, 2], [1, 2]])
        # The word, once, then its line, in byte columns.
        self.assertEqual(self.ask("selection-range", [1, 8])["value"], [[[1, 6], [1, 13]], [[1, 0], [1, 25]]])

    def test_links_are_followed(self):
        other = os.path.join(self.dir, "other.fake")
        write(other, "one\ntwo\n")
        self.change([0, 0], [0, 0], "żó https://example.invalid/x file://%s#L2,3 odd://y\n" % other)
        self.assertIs(self.ask("document-link", [0, 10])["value"], True)
        self.assertEqual(self.wait(lambda m: m["m"] == "open-url")["url"], "https://example.invalid/x")
        self.assertIs(self.ask("document-link", [0, 40])["value"], True)
        place = self.wait(lambda m: m["m"] == "goto")["places"][0]
        self.assertEqual((place["path"], place["line"], place["col"]), (other, 1, 2))
        end = len("żó https://example.invalid/x file://%s#L2,3 odd://y" % other) + 2
        self.assertEqual(self.ask("document-link", [0, end])["error"], "no way to open odd://y")
        self.assertIsNone(self.ask("document-link", [0, 1])["value"])

    def test_a_server_shows_a_document(self):
        for params, success in (({"uri": "https://example.invalid/", "external": True}, True), ({"uri": "odd://x"}, False),
                                ({"uri": "file://" + self.path, "selection": {"start": {"line": 2, "character": 1}, "end": {"line": 2, "character": 3}}}, True)):
            self.change([0, 0], [1, 0], "SHOW %s\n" % json.dumps(params))
            self.assertIn('{"success": %s}' % json.dumps(success), self.ask("hover", [0, 1])["value"])
        self.assertEqual(self.wait(lambda m: m["m"] == "open-url")["url"], "https://example.invalid/")
        shown = self.wait(lambda m: m["m"] == "goto")
        self.assertEqual((shown["places"][0]["line"], shown["places"][0]["col"], shown["focus"]), (2, 1, False))

    def test_formatting_while_typing_and_edits_before_a_save(self):
        self.send(m="open", path=self.path, text=TEXT)
        self.assertEqual(self.wait(lambda m: m["m"] == "buffer" and m["on-type-triggers"])["on-type-triggers"], ["}", "\n"])
        edit = self.ask("on-type-formatting", [1, 13], args={"character": "}", "tabSize": 2, "insertSpaces": True})["value"]
        self.assertEqual(edit["changes"], [{"path": self.path, "edits": [{"start": [1, 0], "end": [1, 0], "text": "  "}]}])
        sent = self.logged("textDocument/onTypeFormatting")
        self.assertEqual([(m["params"]["ch"], m["params"]["options"]) for m in sent], [("}", {"tabSize": 2, "insertSpaces": True})])
        self.assertIsNone(self.ask("will-save-wait-until")["value"])
        self.change([2, 0], [2, 0], "żTRIM")
        # The same edit of both servers is made once.
        self.assertEqual(self.ask("will-save-wait-until")["value"]["changes"], [{"path": self.path, "edits": [{"start": [2, 2], "end": [2, 6], "text": ""}]}])
        self.assertEqual(self.logged("textDocument/willSaveWaitUntil")[0]["params"]["reason"], 1)

    def test_servers_are_told_of_a_renamed_file(self):
        new = os.path.join(self.dir, "b.fake")
        edit = self.ask("will-rename-files", args={"to": new})["value"]
        self.assertEqual(edit["changes"], [{"path": self.path, "edits": [{"start": [0, 0], "end": [0, 0], "text": "// now b.fake\n"}]}])
        self.send(**{"m": "renamed", "from": self.path, "to": new})
        self.assertEqual(self.logged("workspace/didRenameFiles", "two")[0]["params"]["files"], [{"oldUri": "file://" + self.path, "newUri": "file://" + new}])
        # Of a file no filter names, nobody is asked.
        file = os.path.join(self.dir, "a.adp")
        write(file)
        self.open(file, "")
        self.assertIsNone(self.ask("will-rename-files", args={"to": file + "x"})["value"])

    def test_shutdown_then_exit(self):
        self.core.stdin.close()
        self.core.wait(5)
        for server in ("one", "two"):
            self.assertTrue(self.logged("shutdown", server))
            self.assertTrue(self.logged("exit", server))


if __name__ == "__main__":
    unittest.main()
