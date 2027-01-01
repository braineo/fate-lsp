#!/usr/bin/env python3
"""Play a realistic editing session into a real project and report latency.

usage: BENCH_FILE=/project/src/file.rs BENCH_ANCHOR='fn some_function(' \\
       type_bench.py CLIENT WARMUP_SECS LABEL

CLIENT is fate, eglot, eglot-booster, lsp-mode, lsp-mode-booster, lsp-proxy,
lsp-bridge, or words: Corfu filled from the
buffer's words and no server, the baseline for what the popup itself costs. The session (see `b-script' in
type-bench.el) is typed on a new line after the first line containing
BENCH_ANCHOR: prefixes completed with TAB, typos, word and line deletes.
Before each TAB the driver waits, as a person would, until the wanted
candidate is on top; after half a second it gives up and types the word.
Nothing is saved.

Reported:
  key->screen   time from a key being due until its command ran and the
                screen was redrawn
  TAB           completions accepted / attempted, and how long the wanted
                candidate took to appear after the prefix was typed
  wrong         TABs that inserted something else (repaired, then counted)

Environment:
  BENCH_GUI=1        real GUI Emacs with your init; default is `emacs -nw -Q`
  KEY_INTERVAL       seconds between keys (default 0.1)
  BENCH_SCRIPT=fate  the session written for this repository's src/session/lifecycle.rs
  BENCH_ELPA         directories, colon separated, whose subdirectories hold
                     Corfu and whatever the client needs (all but lsp-bridge)
  LSP_PROXY_DIR, LSP_BRIDGE_DIR, LSP_BRIDGE_PYTHON   the other clients
"""
import fcntl, os, pty, select, struct, subprocess, sys, termios, time

B = os.path.dirname(os.path.abspath(__file__))
client, delay, label = sys.argv[1:4]
FILE = os.environ["BENCH_FILE"]
os.makedirs(B + "/out", exist_ok=True)
out = "%s/out/%s-%s" % (B, client, label)
env = dict(os.environ, CLIENT=client, TERM="xterm-256color", BENCH_OUT=out, BENCH_DELAY=delay,
           KEY_INTERVAL=os.environ.get("KEY_INTERVAL", "0.1"), FATE_DIR=os.path.dirname(B))
for path in (out, out + ".buf", out + ".msg"):
    if os.path.exists(path):
        os.remove(path)

if os.environ.get("BENCH_GUI"):
    proc = subprocess.Popen(["emacs", "-l", B + "/type-bench.el"], env=env, cwd=os.path.dirname(FILE),
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    pid, fd = proc.pid, None
else:
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(os.path.dirname(FILE))
        os.execvpe("emacs", ["emacs", "-nw", "-Q", "-l", B + "/type-bench.el"], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 160, 0, 0))


def descendants(root):
    kids = {}
    for line in subprocess.run(["ps", "-eo", "pid=,ppid="], capture_output=True, text=True).stdout.splitlines():
        p, pp = map(int, line.split())
        kids.setdefault(pp, []).append(p)
    found, todo = [], [root]
    while todo:
        p = todo.pop()
        found.append(p)
        todo += kids.get(p, [])
    return found


deadline = time.time() + float(delay) + 150
procs = [pid]
while time.time() < deadline and not os.path.exists(out):
    if fd is None:
        time.sleep(0.1)
    elif select.select([fd], [], [], 0.1)[0]:
        try:
            os.read(fd, 65536)
        except OSError:
            break
    if int(time.time() * 10) % 20 == 0:
        procs = descendants(pid) or procs
time.sleep(0.5)
for p in procs:
    try:
        os.kill(p, 9)
    except ProcessLookupError:
        pass

if not os.path.exists(out):
    print("%-10s %-10s | NO RESULT" % (client, label))
    sys.exit(1)
cpu, sent, done, waits, missed, wrong, names = "?", [], [], [], [], [], []
for line in open(out):
    kind, _, value = line.rstrip("\n").partition(" ")
    if kind == "C": cpu = value
    elif kind == "S": sent.append(float(value))
    elif kind == "K": done.append(float(value))
    elif kind == "N": names.append(value)
    elif kind == "W": waits.append(float(value) * 1000)
    elif kind == "M": missed.append(value)
    elif kind == "X": wrong.append(value)
if len(sent) != len(done):
    print("%-10s %-10s | MISMATCH %d keys injected, %d commands ran" % (client, label, len(sent), len(done)))
    sys.exit(1)
lat = sorted((d - s) * 1000 for s, d in zip(sent, done))
waits.sort()
pct = lambda xs, p: xs[min(len(xs) - 1, int(len(xs) * p))] if xs else float("nan")
messages = open(out + ".msg").read() if os.path.exists(out + ".msg") else ""
sync = " | core text: " + ("OUT OF SYNC" if "OUT OF SYNC" in messages else "in sync" if "in sync" in messages else "not checked") if client == "fate" else ""
print("%-10s %-10s | key->screen ms p50 %5.1f p90 %5.1f max %5.1f, >50ms %2d/%d | TAB %2d/%d, wait ms p50 %4.0f max %4.0f%s | emacs cpu %s%%%s"
      % (client, label, pct(lat, .5), pct(lat, .9), lat[-1], sum(x > 50 for x in lat), len(lat),
         len(waits), len(waits) + len(missed), pct(waits, .5), waits[-1] if waits else float("nan"),
         " | WRONG INSERT %s" % wrong if wrong else "", cpu, sync))
for s, d, name in zip(sent, done, names):
    if (d - s) * 1000 > 50:
        print("%-10s %-10s | %.0f ms: %s" % ("", "", (d - s) * 1000, name))
if missed:
    print("%-10s %-10s | typed by hand after waiting 500 ms: %s" % ("", "", " ".join(missed)))
