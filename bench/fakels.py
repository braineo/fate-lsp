#!/usr/bin/env python3
"""Fake chatty LSP server. After didOpen it floods one kind of notification.

Env: FAKE_KIND=log|progress|diag|idle  FAKE_RATE=msgs/sec  FAKE_DIAGS=n per publish
     FAKE_STATS=file that receives the number of messages actually written.
"""
import json, os, sys, threading, time

KIND = os.environ.get("FAKE_KIND", "log")
RATE = float(os.environ.get("FAKE_RATE", "1000"))
NDIAG = int(os.environ.get("FAKE_DIAGS", "300"))
STATS = os.environ.get("FAKE_STATS")
out = sys.stdout.buffer
lock = threading.Lock()
sent = 0


def send(obj):
    body = json.dumps(obj).encode()
    with lock:
        out.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        out.flush()


def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(length))


def payload(i, uri):
    if KIND == "log":
        return {"jsonrpc": "2.0", "method": "window/logMessage", "params": {
            "type": 3, "message": "[%d] indexing crate foo::bar::baz %s" % (i, "x" * 250)}}
    if KIND == "progress":
        return {"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "tok", "value": {
            "kind": "report", "message": "%d/100000 src/some/long/path/file_%d.rs" % (i, i),
            "percentage": i % 100}}}
    diags = [{"range": {"start": {"line": n % 400, "character": 0},
                        "end": {"line": n % 400, "character": 5}},
              "severity": 1 + n % 3, "source": "fakels", "code": "E%04d" % n,
              # message changes every publish so client-side dedup cannot drop it
              "message": "round %d: mismatched types, expected `Foo<Bar>` found `Baz` (%d)" % (i, n)}
             for n in range(NDIAG)]
    return {"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diags}}


def flood(uri):
    global sent
    if KIND == "idle":
        return
    if KIND == "progress":
        send({"jsonrpc": "2.0", "id": "c1", "method": "window/workDoneProgress/create",
              "params": {"token": "tok"}})
        send({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "tok", "value": {
            "kind": "begin", "title": "Indexing", "percentage": 0}}})
    start = time.monotonic()
    while True:
        send(payload(sent, uri))
        sent += 1
        if STATS and sent % 50 == 0:
            with open(STATS, "w") as f:
                f.write("%d %.3f\n" % (sent, time.monotonic() - start))
        delay = start + sent / RATE - time.monotonic()
        if delay > 0:
            time.sleep(delay)


started = False
while True:
    msg = read()
    if msg is None:
        break
    method = msg.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {
            "capabilities": {"textDocumentSync": 1}, "serverInfo": {"name": "fakels"}}})
    elif method == "textDocument/didOpen" and not started:
        started = True
        threading.Thread(target=flood, args=(msg["params"]["textDocument"]["uri"],),
                         daemon=True).start()
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif method == "exit":
        break
    elif "id" in msg and method:
        send({"jsonrpc": "2.0", "id": msg["id"], "result": None})
