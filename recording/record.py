#!/usr/bin/env python3
"""Record bench/type-bench.el in a terminal, as screens with their times.

usage: record.py CLIENT WARMUP_SECS LABEL     (environment as for type_bench.py)
Writes OUT/CLIENT-LABEL.json: {"keys": [[due, ms late], ...], "frames": [[t, {row: runs}], ...], "text": ...};
times are in seconds from when the first key was due. Needs pyte.
"""
import fcntl, json, os, pty, select, signal, struct, sys, termios, time
import pyte

ROWS, COLS = 50, 160
client, delay, label = sys.argv[1:4]
repo, where = os.environ["FATE_DIR"], os.environ["DEMO_ROOT"]
out = f"{where}/out/{client}-{label}"
for end in ("", ".buf", ".msg", ".json"):
    if os.path.exists(out + end): os.remove(out + end)
# A terminal without "repeat this character", which pyte does not know.
env = dict(os.environ, CLIENT=client, TERM="screen-256color", COLORTERM="truecolor", BENCH_OUT=out, BENCH_DELAY=delay,
           KEY_INTERVAL="0.1", BENCH_LOAD=os.path.join(where, "demo/demo.el"))
pid, fd = pty.fork()
if pid == 0:
    os.chdir(os.path.dirname(env["BENCH_FILE"]))
    os.execvpe("emacs", ["emacs", "-nw", "-Q", "-l", repo + "/bench/type-bench.el"], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))

chunks, end = [], time.time() + float(delay) + 45
while time.time() < end and not os.path.exists(out + ".msg"):
    if select.select([fd], [], [], 0.05)[0]:
        try: chunks.append((time.time(), os.read(fd, 1 << 20)))
        except OSError: break
time.sleep(0.5)
try: os.killpg(pid, signal.SIGKILL)
except ProcessLookupError: pass
if not os.path.exists(out):
    screen = pyte.Screen(COLS, ROWS); stream = pyte.ByteStream(screen)
    for _, data in chunks: stream.feed(data)
    print("\n".join(l.rstrip() for l in screen.display[-6:] if l.strip()))
    sys.exit(f"{client} {label}: no result")

sent, done, cpu = [], [], None
for line in open(out):
    kind, _, value = line.rstrip("\n").partition(" ")
    if kind == "S": sent.append(float(value.split()[0]))
    if kind == "K": done.append(float(value.split()[0]))
    if kind == "C": cpu = int(value)
start = sent[0]

screen = pyte.Screen(COLS, ROWS)
stream = pyte.ByteStream(screen)
def row(y):
    runs = []
    for x in range(COLS):
        c = screen.buffer[y][x]
        fg, bg = (c.bg, c.fg) if c.reverse else (c.fg, c.bg)
        look = [fg, bg, int(c.bold) + 2 * int(c.italics) + 4 * int(c.underscore)]
        if runs and runs[-1][1:] == look: runs[-1][0] += c.data
        else: runs.append([c.data, *look])
    return runs
rows, frames, cursor = [None] * ROWS, [], None
for at, data in chunks:
    stream.feed(data)
    # What was there when the first key was due is the first frame.
    changed = {}
    for y in (range(ROWS) if at > start and not frames else screen.dirty):
        r = row(y)
        if r != rows[y]: rows[y] = r; changed[y] = r
    screen.dirty.clear()
    now = [screen.cursor.y, screen.cursor.x]
    if at < start: continue
    if not frames: changed = {y: r for y, r in enumerate(rows) if r}
    if changed or now != cursor: frames.append([round(at - start, 3), changed, now])
    cursor = now
json.dump({"client": client, "cpu": cpu, "sent": len(sent), "done": len(done), "start": start,
           "keys": [[round(s - start, 3), round((d - s) * 1000, 1)] for s, d in zip(sent, done)], "frames": frames}, open(out + ".json", "w"))
late = [(d - s) * 1000 for s, d in zip(sent, done)]
print(f"{client:10} {label} sent {len(sent)} done {len(done)} over50 {sum(x > 50 for x in late)} median {sorted(late)[len(late)//2]:.1f} worst {max(late):.0f} cpu {cpu}%")
