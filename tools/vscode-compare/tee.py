#!/usr/bin/env python3
"""Run an LSP server and record every message. usage: tee.py LOG CMD ARGS..."""
import json, subprocess, sys, threading, time
log = open(sys.argv[1], "w", buffering=1)
child = subprocess.Popen(sys.argv[2:], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
lock = threading.Lock()
def pump(src, dst, direction):
    while True:
        length = None
        while True:
            line = src.readline()
            if not line:
                if direction == "client": child.stdin.close()
                return
            if line.strip() == b"": break
            k, _, v = line.partition(b":")
            if k.strip().lower() == b"content-length": length = int(v)
        body = src.read(length)
        dst.write(b"Content-Length: %d\r\n\r\n" % length + body); dst.flush()
        with lock:
            log.write(json.dumps({"t": round(time.time(), 3), "dir": direction, "msg": json.loads(body)}) + "\n")
threading.Thread(target=pump, args=(sys.stdin.buffer, child.stdin, "client"), daemon=True).start()
pump(child.stdout, sys.stdout.buffer, "server")
import os; os._exit(child.wait())
