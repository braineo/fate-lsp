#!/usr/bin/env python3
"""The recordings of record.py as assets/clip.js.   usage: build.py SITE CLIENT=LABEL ...

Cuts the lines being typed in out of each screen, and refuses recordings whose
keys or final text differ.
"""
import json, os, sys
where = os.environ.get("DEMO_ROOT", os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
NAMES = {"lsp-mode": "lsp-mode + lsp-ui", "eglot": "Eglot", "lsp-proxy": "lsp-proxy", "lsp-bridge": "lsp-bridge", "fate": "fate-lsp", "words": "Emacs alone"}
LEFT, WIDTH, HEIGHT = 4, 66, 11
colors, clients, texts, due = [], [], {}, None
def color(c): 
    c = "" if c == "default" else c
    if c not in colors: colors.append(c)
    return colors.index(c)
def cut(runs):
    x, out = 0, []
    for text, fg, bg, style in runs:
        a, b = max(x, LEFT), min(x + len(text), LEFT + WIDTH)
        if a < b: out.append([text[a - x:b - x], color(fg), color(bg), style])
        x += len(text)
    while out and not out[-1][0].strip() and not colors[out[-1][2]]: out.pop()
    return out
for arg in sys.argv[2:]:
    client, label = arg.split("=")
    d = json.load(open(f"{where}/out/{client}-{label}.json"))
    texts[client] = open(f"{where}/out/{client}-{label}.buf").read()
    times = [round(k[0], 1) for k in d["keys"]]
    due = due or times
    assert times == due and d["sent"] == d["done"] == len(due), f"{client}: other keys"
    first = d["frames"][0][1]
    top = next(int(y) for y, r in first.items() if "function getTypeOfSymbol(symbol: Symbol)" in "".join(t[0] for t in r))
    shown, frames = [None] * HEIGHT, []
    for at, rows, (cy, cx) in d["frames"]:
        changed = []
        for y, r in rows.items():
            n = int(y) - top
            if 0 <= n < HEIGHT:
                c = cut(r)
                if c != shown[n]: shown[n] = c; changed.append([n, c])
        cur = [cy - top, cx - LEFT] if 0 <= cy - top < HEIGHT else None
        if changed or not frames or cur != frames[-1][2]: frames.append([at, changed, cur])
    frames[0][0] = 0
    clients.append({"id": client, "name": NAMES[client], "slow": sum(k[1] > 50 for k in d["keys"]), "cpu": d["cpu"], "keys": [[t, k[1]] for t, k in zip(due, d["keys"])], "frames": frames})
assert len(set(texts.values())) == 1, "texts differ"
dur = max(max(k[0] + k[1] / 1000 for k in c["keys"]) for c in clients) + 0.3
clip = {"dur": round(dur, 2), "cols": WIDTH, "rows": HEIGHT, "colors": colors, "clients": clients}
open(sys.argv[1] + "/assets/clip.js", "w").write("// Made by recording/build.py. Times in seconds from the first key; each key's delay in ms; the lines of each\n// screen that changed, as [row, [text, color, background, 1 bold | 2 italic | 4 underlined]], and the cursor.\nconst CLIP = " + json.dumps(clip, separators=(",", ":"), ensure_ascii=False) + ";\n")
for c in clients: print(c["name"], "slow", c["slow"], "cpu", c["cpu"], "frames", len(c["frames"]))
print("dur", dur, "bytes", os.path.getsize(sys.argv[1] + "/assets/clip.js"))
