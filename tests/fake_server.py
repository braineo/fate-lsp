#!/usr/bin/env python3
"""A scriptable language server for tests. usage: fake_server.py NAME ENCODING LOG

It tracks document text, so hover answers with the line as the server sees
it; that is how tests check synchronisation. Every message received is
appended to LOG as JSON. ENCODING is utf-8 or utf-16. While a file LOG.hold
exists completion and references are slow, and while LOG.incomplete does its list is partial.
A document whose first line is "MANY n" has n diagnostics after each change,
and n references, spread over all of it.
"""
import json, os, re, sys, time

name, encoding, log_path = sys.argv[1:4]
log = open(log_path, "a", buffering=1)
docs = {}
pushed = set()
tokens = {}  # uri -> (result id, numbers) last sent
next_id = [0]


def send(message):
    body = json.dumps(dict(message, jsonrpc="2.0")).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def request(method, params):
    next_id[0] += 1
    send({"id": "s%d" % next_id[0], "method": method, "params": params})


def offset(line, character):
    """Character index in `line` of a column in the negotiated encoding."""
    if encoding == "utf-8":
        return len(line.encode()[:character].decode(errors="ignore"))
    return len(line.encode("utf-16-le")[:character * 2].decode("utf-16-le", errors="ignore"))


def column(line, index):
    return len(line[:index].encode()) if encoding == "utf-8" else len(line[:index].encode("utf-16-le")) // 2


def apply(text, change):
    if "range" not in change:
        return change["text"]
    lines = text.split("\n")
    def index(p):
        return sum(len(l) + 1 for l in lines[:p["line"]]) + offset(lines[p["line"]], p["character"])
    return text[:index(change["range"]["start"])] + change["text"] + text[index(change["range"]["end"]):]


def word_at(uri, position):
    """(line text, start index, end index) of the word at `position`, or None."""
    line = docs[uri].split("\n")[position["line"]]
    at = offset(line, position["character"])
    for m in re.finditer(r"\w+", line):
        if m.start() <= at <= m.end():
            return line, m.start(), m.end()
    return None


def rng(line_no, line, start, end):
    return {"start": {"line": line_no, "character": column(line, start)}, "end": {"line": line_no, "character": column(line, end)}}


def diagnostic(line, message):
    return {"range": {"start": {"line": line, "character": 0}, "end": {"line": line, "character": 3}}, "severity": 2, "message": message}


def many(uri):
    """The lines that have something in a document that asks for many."""
    first, _, rest = docs[uri].partition("\n")
    count = int(first.split()[1]) if re.match(r"MANY \d+\b", first) else 0
    lines = rest.count("\n")
    return [1 + i * lines // count for i in range(count)]


def handle(method, params):
    uri = params.get("textDocument", {}).get("uri") if isinstance(params, dict) else None
    position = params.get("position") if isinstance(params, dict) else None
    if method == "initialize":
        return {"capabilities": {
            "positionEncoding": encoding, "textDocumentSync": {"openClose": True, "change": 2, "save": {"includeText": True}},
            "hoverProvider": True,
            "semanticTokensProvider": {"legend": {"tokenTypes": ["variable", "function"], "tokenModifiers": ["deprecated", "readonly"]}, "full": {"delta": True} if name != "lint" else True},
            "signatureHelpProvider": {"triggerCharacters": ["("], "retriggerCharacters": [","]}, "documentHighlightProvider": True, "documentSymbolProvider": True,
            "completionProvider": {"triggerCharacters": ["."], "allCommitCharacters": ["!"]}, "callHierarchyProvider": "callHierarchy" in params["capabilities"]["textDocument"],  # as typescript-language-server does
            **({"diagnosticProvider": {"interFileDependencies": False, "workspaceDiagnostics": False}} if name == "rusty" else {}), "documentFormattingProvider": True,
            "renameProvider": {"prepareProvider": True}, "referencesProvider": True, "codeActionProvider": True,
            "executeCommandProvider": {"commands": ["fake.applyEdit", "fake.crash", "fake.silent"]}}}
    if method == "textDocument/semanticTokens/full":
        units = lambda s: len(s.encode()) if encoding == "utf-8" else len(s.encode("utf-16-le")) // 2
        # In fake-text: the variable (readonly), print (deprecated), its argument.
        data = [0, units("let "), units("żółw"), 0, 2, 1, 0, 5, 1, 1, 0, 6, units("żółw"), 0, 0]
        # And the first three columns of each line after those that starts with "fn".
        last = 1
        for n, line in enumerate(docs[uri].split("\n")):
            if n > 1 and line.startswith("fn "):
                data += [n - last, 0, 2, 1, 0]
                last = n
        next_id[0] += 1
        tokens[uri] = ("t%d" % next_id[0], data)
        return {"resultId": tokens[uri][0], "data": data}
    if method == "textDocument/semanticTokens/full/delta":
        # While LOG.tokens exists it holds what goes wrong: edits that do not fit, or an error.
        wrong = os.path.exists(log_path + ".tokens") and open(log_path + ".tokens").read()
        if wrong == "error":
            raise ValueError("these tokens are gone")
        if wrong or params["previousResultId"] != tokens[uri][0]:
            return {"resultId": "x", "edits": [{"start": 9999, "deleteCount": 5}]}
        old = tokens[uri][1]
        full = handle("textDocument/semanticTokens/full", params)
        new, same = full["data"], 0
        while same < min(len(old), len(new)) and old[same] == new[same]:
            same += 1
        return {"resultId": full["resultId"], "edits": [{"start": same, "deleteCount": len(old) - same, "data": new[same:]}] if old != new else []}
    if method == "textDocument/signatureHelp":
        before = docs[uri].split("\n")[position["line"]][:offset(docs[uri].split("\n")[position["line"]], position["character"])]
        if before.count("(") <= before.count(")"):
            return None  # not in a call
        return {"activeSignature": 1, "activeParameter": 0, "signatures": [
            {"label": "print()"},
            {"label": "print(what: str)", "documentation": "Prints it.", "parameters": [{"label": "what: str", "documentation": "the text"}]}]}
    if method == "textDocument/hover":
        line = docs[uri].split("\n")[position["line"]]
        if "SLOW" in line:
            time.sleep(0.4)
        if line.startswith("TALK"):
            # What an ESLint server says outside the protocol, and two things nobody knows.
            send({"method": "eslint/status", "params": {"uri": uri, "state": 2}})
            request("eslint/openDoc", {"url": "https://example.invalid/rule"})
            send({"method": "custom/note", "params": {}})
            request("custom/ask", {})
            return {"contents": "%s talked" % name}
        if line.startswith("CONFIG"):
            # "CONFIG a.b c" answers with what the client configures for those sections of this file.
            items = [{"scopeUri": uri, "section": section} for section in line.split()[1:]] or [{"scopeUri": uri}]
            return {"contents": json.dumps(ask_client("workspace/configuration", {"items": items}), sort_keys=True)}
        return {"contents": "%s sees: %s|%s" % (name, line[:offset(line, position["character"])], line[offset(line, position["character"]):])}
    # rust-analyzer's own requests.
    if method == "rust-analyzer/expandMacro":
        return {"name": "m", "expansion": "fn expanded_at_%d_%d() {}" % (position["line"], position["character"])}
    if method == "experimental/runnables":
        return [{"label": "test at line %d" % position["line"], "kind": "cargo", "args": {
                    "cwd": "/tmp", "cargoArgs": ["test", "--package", "p"], "executableArgs": ["it works", "--exact"], "environment": {"A": "b"}}},
                {"label": "cargo check", "kind": "cargo", "args": {"workspaceRoot": "/tmp", "cargoArgs": ["check"], "executableArgs": []}}]
    if method == "experimental/externalDocs":
        return {"web": "https://example.invalid/doc"}
    if method == "experimental/openCargoToml":
        return {"uri": uri, "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}}}
    if method == "textDocument/prepareRename":
        word = word_at(uri, position)
        return word and {"range": rng(position["line"], *word), "placeholder": word[0][word[1]:word[2]]}
    if method == "textDocument/rename":
        line, start, end = word_at(uri, position)
        changes = [{"textDocument": {"uri": uri, "version": None}, "edits": [{"range": rng(position["line"], line, start, end), "newText": params["newName"]}]}]
        if params["newName"] == "movefile":
            changes.append({"kind": "rename", "oldUri": uri, "newUri": uri + ".moved"})
        return {"documentChanges": changes}
    if method in ("textDocument/completion", "textDocument/references"):
        while os.path.exists(log_path + ".hold"):
            time.sleep(0.005)
    if method == "textDocument/references":
        return [{"uri": uri, "range": {"start": {"line": n, "character": 0}, "end": {"line": n, "character": 1}}} for n in many(uri) or (0, 1)]
    if method == "textDocument/completion":
        # The word around the cursor: an insert/replace edit says where it ends.
        line = docs[uri].split("\n")[position["line"]]
        at = start = end = offset(line, position["character"])
        while start > 0 and (line[start - 1].isalnum() or line[start - 1] == "_"):
            start -= 1
        while end < len(line) and (line[end].isalnum() or line[end] == "_"):
            end += 1
        n = position["line"]
        return {"isIncomplete": os.path.exists(log_path + ".incomplete"), "itemDefaults": {"commitCharacters": [";"]}, "items": [
            {"label": "pop_item", "sortText": "a", "textEdit": {"newText": "pop_item", "range": rng(n, line, start, end)}},  # a plain edit of the whole word
            {"label": "println", "sortText": "b", "insertText": "println()"},
            {"label": "print", "sortText": "c", "commitCharacters": ["("], "kind": 3,
             "textEdit": {"newText": "print", "insert": rng(n, line, start, at), "replace": rng(n, line, start, end)}}]}
    if method in ("textDocument/prepareCallHierarchy", "callHierarchy/incomingCalls", "callHierarchy/outgoingCalls"):
        at = lambda l0, c0, l1, c1: {"start": {"line": l0, "character": c0}, "end": {"line": l1, "character": c1}}
        item = lambda label, line: {"name": label, "kind": 12, "uri": uri or params["item"]["uri"], "range": at(line, 0, line, 4), "selectionRange": at(line, 0, line, 4)}
        if method.endswith("prepareCallHierarchy"):
            return [item("here", position["line"])]
        if method.endswith("incomingCalls"):  # called twice from one caller
            return [{"from": item("caller", 0), "fromRanges": [at(1, 0, 1, 5), at(2, 0, 2, 4)]}]
        return [{"to": item("callee", 2), "fromRanges": [at(1, 0, 1, 5)]}]
    if method == "textDocument/diagnostic":
        return {"kind": "full", "items": [diagnostic(1, "pulled")]}
    if method == "textDocument/documentSymbol":
        # The whole first two lines are a class, and the second a method in it.
        at = lambda l0, c0, l1, c1: {"start": {"line": l0, "character": c0}, "end": {"line": l1, "character": c1}}
        return [{"name": "Outer", "kind": 5, "range": at(0, 0, 2, 0), "selectionRange": at(0, 4, 0, 8),
                 "children": [{"name": "inner", "kind": 6, "range": at(1, 0, 1, 19), "selectionRange": at(1, 0, 1, 5)}]}]
    if method == "textDocument/documentHighlight":
        word = word_at(uri, position)
        if not word:
            return []
        text = word[0][word[1]:word[2]]
        return [{"range": rng(n, l, m.start(), m.end()), "kind": 1}
                for n, l in enumerate(docs[uri].split("\n")) for m in re.finditer(r"\b%s\b" % re.escape(text), l)]
    if method == "textDocument/formatting":
        if docs[uri].startswith("// formatted by"):
            return []
        return [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "// formatted by %s\n" % name}]
    if method == "textDocument/codeAction":
        only = params["context"].get("only")
        if only == ["source.organizeImports"]:
            if docs[uri].startswith("// organized"):
                return []
            return [{"title": "%s: organize" % name, "kind": "source.organizeImports", "edit": {"changes": {uri: [
                {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "// organized by %s\n" % name}]}}}]
        return [{"title": "%s: insert a line" % name, "command": {"title": "x", "command": "fake.applyEdit", "arguments": [uri]}},
                {"title": "%s: crash" % name, "command": {"title": "x", "command": "fake.crash"}}]
    if method == "workspace/executeCommand":
        if params["command"] == "fake.crash":
            sys.exit(1)
        target = params["arguments"][0]
        request("workspace/applyEdit", {"label": "fake", "edit": {"changes": {target: [
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "inserted by %s\n" % name}]}}})
        return None
    return None


stdin = sys.stdin.buffer


def read_message():
    length = None
    while True:
        header = stdin.readline()
        if not header:
            sys.exit(0)
        if header.strip() == b"":
            break
        if header.lower().startswith(b"content-length"):
            length = int(header.split(b":")[1])
    message = json.loads(stdin.read(length))
    log.write(json.dumps({"server": name, "msg": message}) + "\n")
    return message


def ask_client(method, params):
    """Send a request to the client and return its result, serving what arrives meanwhile."""
    next_id[0] += 1
    wanted = "s%d" % next_id[0]
    send({"id": wanted, "method": method, "params": params})
    while True:
        message = read_message()
        if message.get("id") == wanted and "method" not in message:
            return message.get("result")
        dispatch(message)


def dispatch(message):
    method, params = message.get("method"), message.get("params") or {}
    if method == "textDocument/didOpen":
        docs[params["textDocument"]["uri"]] = params["textDocument"]["text"]
        if name == "rusty" and params["textDocument"]["uri"] not in pushed:  # as rust-analyzer: cargo's are pushed once, its own are pulled
            pushed.add(params["textDocument"]["uri"])
            for _ in range(2):  # saying the same again takes nothing back
                send({"method": "textDocument/publishDiagnostics", "params": {"uri": params["textDocument"]["uri"], "diagnostics": [dict(diagnostic(0, "pushed"), tags=[1])]}})
    elif method == "textDocument/didChange":
        uri = params["textDocument"]["uri"]
        for change in params["contentChanges"]:
            docs[uri] = apply(docs[uri], change)
        lines = many(uri)
        if lines:
            send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": [diagnostic(n, "line %d" % n) for n in lines]}})
    elif method == "initialized":
        request("client/registerCapability", {"registrations": [
            {"id": "w", "method": "workspace/didChangeWatchedFiles", "registerOptions": {"watchers": [{"globPattern": "**/*.fake"}]}},
            # Offered only for the files a glob names.
            {"id": "g", "method": "textDocument/implementation", "registerOptions": {"documentSelector": [{"pattern": "**/special/*.fake"}]}}]})
    elif method == "exit":
        sys.exit(0)
    elif method == "workspace/executeCommand" and params["command"] == "fake.silent":
        pass  # like a server that drops a command it cannot parse
    elif method and "id" in message:
        if name == "broken" and method == "initialize":  # as typescript-language-server without TypeScript: refuses, and stays
            send({"id": message["id"], "error": {"code": -32603, "message": "nothing to work with"}})
        else:
            try:
                send({"id": message["id"], "result": handle(method, params)})
            except ValueError as error:
                send({"id": message["id"], "error": {"code": -32603, "message": str(error)}})


while True:
    dispatch(read_message())
