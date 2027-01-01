#!/usr/bin/env python3
"""Play a realistic editing session into a real project and report latency.

usage: BENCH_FILE=/project/src/file.rs BENCH_ANCHOR='fn some_function(' \\
       type_bench.py CLIENT WARMUP_SECS LABEL

CLIENT is fate, eglot, eglot-booster, lsp-mode, lsp-mode-booster, lsp-proxy,
lsp-bridge, vowls, or words: Corfu filled from the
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
  longest stall how late a 10 ms timer was at worst: what keeps Emacs busy
                when no key is there to notice
  typed text    whether the typed line is there at the end, and what came of
                the request (an edit takes it back in fate-lsp, as in VS Code)
  GCs           garbage collections, and their time in all
  LOST          keys no command ran for, as the client discarded them
  wrong         TABs that inserted something else (repaired, then counted)

BENCH_SCENE plays another scene in its place, two of them from the benchmark
of vowls.el (github.com/conao3/vowls.el), best in a file of thousands of lines:
  references  M-? on the character before the end of BENCH_ANCHOR, then typing
              on the next line without waiting for the answer
  format      format the file, then the same
  scroll      pages down, to the end, to the start, and line by line

Environment:
  BENCH_GUI=1        real GUI Emacs with your init; default is `emacs -nw -Q`
  KEY_INTERVAL       seconds between keys (default 0.1)
  BENCH_SCRIPT=fate  the session written for this repository's src/session/lifecycle.rs
  BENCH_ELPA         directories, colon separated, whose subdirectories hold
                     Corfu and whatever the client needs (all but lsp-bridge)
  LSP_PROXY_DIR, LSP_BRIDGE_DIR, LSP_BRIDGE_PYTHON   the other clients
"""
import difflib, fcntl, os, pty, select, struct, subprocess, sys, termios, time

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
cpu, gcs, stall, typed = "?", "?", "?", ""
sent, done, waits, missed, wrong, names = [], [], [], [], [], []
for line in open(out):
    kind, _, value = line.rstrip("\n").partition(" ")
    if kind == "C": cpu = value
    elif kind == "G": gcs = "%s in %s ms" % tuple(value.split())
    elif kind == "L": stall = value
    elif kind == "T": typed = " | typed text " + value.upper().replace("KEPT", "kept")
    elif kind == "R": typed += ", " + value
    elif kind in "SK":
        at, key = value.split(" ", 1)
        (sent if kind == "S" else done).append((float(at), key))
    elif kind == "N": names.append(value)
    elif kind == "W": waits.append(float(value) * 1000)
    elif kind == "M": missed.append(value)
    elif kind == "X": wrong.append(value)
# Each command belongs to the next key of its kind: a client that discards
# input while it waits has keys that no command ever ran for.
if len(sent) == len(done):
    pairs = list(zip(range(len(sent)), range(len(done))))
else:
    blocks = difflib.SequenceMatcher(None, [k for _, k in sent], [k for _, k in done], False).get_matching_blocks()
    pairs = [(b.a + n, b.b + n) for b in blocks for n in range(b.size)]
lat = [((done[d][0] - sent[s][0]) * 1000, names[d]) for s, d in pairs]
lost = len(sent) - len(lat)
slow = [(ms, name) for ms, name in lat if ms > 50]
lat = sorted(ms for ms, _ in lat)
if not lat:
    print("%-10s %-10s | NO KEY CAME THROUGH" % (client, label))
    sys.exit(1)
waits.sort()
pct = lambda xs, p: xs[min(len(xs) - 1, int(len(xs) * p))] if xs else float("nan")
messages = open(out + ".msg").read() if os.path.exists(out + ".msg") else ""
sync = " | core text: " + ("OUT OF SYNC" if "OUT OF SYNC" in messages else "in sync" if "in sync" in messages else "not checked") if client == "fate" else ""
tabs = " | TAB %2d/%d, wait ms p50 %4.0f max %4.0f" % (
    len(waits), len(waits) + len(missed), pct(waits, .5), waits[-1] if waits else float("nan")) if waits or missed else ""
print("%-10s %-10s | key->screen ms p50 %5.1f p90 %5.1f p99 %5.1f max %5.1f, >50ms %2d/%d%s%s | longest stall %s ms, %s GCs%s%s | emacs cpu %s%%%s"
      % (client, label, pct(lat, .5), pct(lat, .9), pct(lat, .99), lat[-1], len(slow), len(sent),
         ", LOST %d" % lost if lost else "", tabs, stall, gcs, typed,
         " | WRONG INSERT %s" % wrong if wrong else "", cpu, sync))
for ms, name in slow[:8]:
    print("%-10s %-10s | %.0f ms: %s" % ("", "", ms, name))
if missed:
    print("%-10s %-10s | typed by hand after waiting 500 ms: %s" % ("", "", " ".join(missed)))
