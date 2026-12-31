"""Drive the fate-lsp core over its stdio protocol; exec'd by run.py with FILE and CONFIG set."""
import json, subprocess, sys, time, threading, os
path = os.path.abspath(FILE)
cmd = [os.path.join(REPO, "target/release/fate-lsp"), "--snippets", "--config", CONFIG]
p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
inbox = []
threading.Thread(target=lambda: [inbox.append(json.loads(l)) for l in p.stdout], daemon=True).start()
def send(**m): p.stdin.write(json.dumps(m) + "\n"); p.stdin.flush()
def wait(pred, timeout=60):
    end = time.time() + timeout
    while time.time() < end:
        for m in inbox:
            if pred(m): inbox.remove(m); return m
        time.sleep(0.01)
    return None
text = open(path).read(); lines = text.split("\n")
def pos(needle, offset=0, nth=0):
    """Position of the nth occurrence of needle, plus offset bytes."""
    seen = 0
    for i, l in enumerate(lines):
        j = l.find(needle)
        if j >= 0:
            if seen == nth: return [i, len(l[:j].encode()) + offset]
            seen += 1
    raise SystemExit("not found: " + needle)
rid = [0]; version = [0]
def req(kind, start=None, end=None, args=None, timeout=30, quiet=False):
    rid[0] += 1; t = time.time()
    send(m="request", id=rid[0], path=path, version=version[0], kind=kind, start=start, end=end, args=args)
    r = wait(lambda m: m["m"] == "result" and m["id"] == rid[0], timeout)
    if not quiet:
        out = json.dumps(r.get("error") or r["value"]) if r else "TIMEOUT"
        print("%-16s %4.0f ms  %s" % (kind, (time.time() - t) * 1000, out[:int(os.environ.get("W", 260))]))
    return r and r.get("value")
def change(start, end, new):
    version[0] += 1; send(m="change", path=path, version=version[0], start=start, end=end, text=new)
send(m="open", path=path, text=text)
