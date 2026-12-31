#!/usr/bin/env python3
"""Ask VS Code and fate-lsp the same questions about one Rust file and compare.

usage: run.py /cargo/project/src/file.rs METHOD_NAME CALL_NEEDLE COMPLETE_TEXT
  METHOD_NAME    a method defined in the file ("fn METHOD_NAME(") with callers
  CALL_NEEDLE    text ending just inside a call's argument list, for signature help
  COMPLETE_TEXT  an unfinished expression to complete inside METHOD_NAME, e.g. "self.edi"

Both clients talk to the same rust-analyzer binary through tee.py, which
records the traffic. VS Code runs with a throwaway profile (out/data) and only
the rust-analyzer extension plus probe/, which calls VS Code's own
vscode.execute*Provider commands. A VS Code window opens for about a minute.
Nothing is saved to the project.
"""
import glob, json, os, shutil, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
W = HERE + "/out/"
FILE, method, call, complete = sys.argv[1:5]
FILE = os.path.abspath(FILE)
server = shutil.which("rust-analyzer")
os.makedirs(W + "data/User", exist_ok=True)
os.makedirs(W + "ext", exist_ok=True)
for ext in glob.glob(os.path.expanduser("~/.vscode/extensions/rust-lang.rust-analyzer-*"))[-1:]:
    link = W + "ext/" + os.path.basename(ext)
    if not os.path.exists(link): os.symlink(ext, link)
for who in ("vscode", "fate"):
    # The extension first runs the server with --version; only real sessions are recorded.
    open(W + "ra-%s.sh" % who, "w").write('#!/bin/sh\n[ $# -gt 0 ] && exec %s "$@"\nexec python3 %s/tee.py %s%s.jsonl %s\n' % (server, HERE, W, who, server))
    os.chmod(W + "ra-%s.sh" % who, 0o755)
    for old in (W + who + ".json", W + who + ".jsonl"):
        if os.path.exists(old): os.remove(old)
json.dump({"rust-analyzer.server.path": W + "ra-vscode.sh", "security.workspace.trust.enabled": False, "telemetry.telemetryLevel": "off",
           "update.mode": "none", "extensions.autoUpdate": False, "extensions.autoCheckUpdates": False, "workbench.startupEditor": "none",
           "git.enabled": False, "editor.formatOnSave": False, "files.hotExit": "off"}, open(W + "data/User/settings.json", "w"))
CONFIG = W + "fate.toml"
open(CONFIG, "w").write('[server.rust-analyzer]\ncommand = "%sra-fate.sh"\n' % W)

lines = open(FILE).read().split("\n")
def find(needle, offset=0):
    for i, l in enumerate(lines):
        if needle in l: return [i, l.index(needle) + offset]
    raise SystemExit("not found in file: " + needle)
line = find("fn %s(" % method)[0]
param = lines[line].index(": ", lines[line].index("(")) - 3  # a parameter name, for type definition
spec = {"file": FILE, "p0": find("fn %s(" % method, 5), "def": find("fn %s(" % method, 5), "typedef": [line, max(param, 0)],
        "sig": find(call, len(call)), "query": method, "line": line + 1, "insert": "        %s\n" % complete,
        "comp": [line + 1, 8 + len(complete)], "out": W + "vscode.json"}
json.dump(spec, open(W + "spec.json", "w"))

root = os.path.dirname(FILE)
while root != "/" and not os.path.exists(root + "/Cargo.toml"): root = os.path.dirname(root)
subprocess.run(["code", "--user-data-dir", W + "data", "--extensions-dir", W + "ext", "--extensionDevelopmentPath=" + HERE + "/probe",
                "--disable-workspace-trust", "--new-window", root], env=dict(os.environ, PROBE_SPEC=W + "spec.json"),
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
for _ in range(150):
    if os.path.exists(W + "vscode.json"): break
    time.sleep(2)
else:
    raise SystemExit("VS Code produced no result; see %sdata/logs" % W)
time.sleep(4)  # let it quit and release the project

exec(open(HERE + "/drive.py").read())
wait(lambda m: m["m"] == "buffer" and "hover" in m["features"], 90)
while wait(lambda m: m["m"] == "progress", 6): pass
out = {}
def t(name, f):
    s = time.time(); out[name] = f(); out[name + "_ms"] = round((time.time() - s) * 1000)
q = lambda *a, **k: req(*a, quiet=True, **k)
loc = lambda r: [[x["path"], x["line"], x["col"]] for x in r or []]
t("hover", lambda: [q("hover", spec["p0"])])
t("definition", lambda: loc(q("definition", spec["def"])))
t("type-definition", lambda: loc(q("type-definition", spec["typedef"])))
t("implementation", lambda: loc(q("implementation", spec["p0"])))
t("references", lambda: loc(q("references", spec["p0"])))
def flat(xs, acc):
    for x in xs: acc.append([x["name"], x["pos"][0]]); flat(x["children"], acc)
    return acc
t("document-symbol", lambda: flat(q("document-symbol"), []))
t("workspace-symbol", lambda: [[x["name"], x["path"], x["line"]] for x in q("workspace-symbol", args={"query": spec["query"]}) or []])
def sig():
    s = q("signature-help", spec["sig"]); return {"label": s["label"], "param": s["param"]}
t("signature-help", sig)
t("inlay-hint", lambda: [[h["pos"][0], h["pos"][1], h["text"]] for h in q("inlay-hint", [0, 0], [80, 0]) or []])
t("rename", lambda: [[f["path"], [e["start"] + e["end"] + [e["text"]] for e in f["edits"]]] for f in q("rename", spec["p0"], args={"name": "on_note"})["changes"]])
t("code-action", lambda: [[a["title"], a["kind"]] for a in q("code-action", spec["p0"], spec["p0"]) or []])
def fmt():
    r = q("formatting", args={"tabSize": 4, "insertSpaces": True}); return len(r["changes"][0]["edits"]) if r else 0
t("formatting", fmt)
change([spec["line"], 0], [spec["line"], 0], spec["insert"]); time.sleep(1.5)
def comp():
    send(m="complete", path=path, version=1, pos=spec["comp"], id=1)
    c = wait(lambda m: m["m"] == "completion" and not m["incomplete"] or m["m"] == "completion" and m["items"], 20)
    return [[i["label"], "", ""] for i in c["items"]]
t("completion", comp)
json.dump(out, open(W + "fate.json", "w"))
p.stdin.close(); p.wait(5)


# ---- compare
import collections
a, b = json.load(open(W + "vscode.json")), json.load(open(W + "fate.json"))
norm = lambda x: sorted(map(json.dumps, x)) if isinstance(x, list) else x
print("%-17s %-9s %7s %7s  %s" % ("feature", "same?", "vscode", "fate", "note"))
for k in [k for k in a if not k.endswith("_ms")]:
    x, y = a[k], b.get(k); note = ""
    if k == "hover": x = [x[0].split("\nGo to ")[0]]; note = "vscode adds rust-analyzer command links" if "Go to" in a[k][0] else ""
    if k == "signature-help":
        lab = y["label"]; y = {"label": lab, "param": lab[y["param"][0]:y["param"][1]] if y["param"] else None}
        if isinstance(x.get("param"), list): x["param"] = x["label"][x["param"][0]:x["param"][1]]
    if k == "completion":
        pre = spec["insert"].strip().split(".")[-1]; xs = sorted({i[0] for i in x if (i[2] or i[0]).lower().startswith(pre)}); ys = sorted({i[0] for i in y})
        note = "vscode got %d unfiltered items; matching prefix: %s; fate shows: %s" % (len(x), xs, ys); x, y = xs, ys
    if k == "code-action": x, y = [i[0] for i in x], [i[0] for i in y]
    same = norm(x) == norm(y)
    n = lambda v: len(v) if isinstance(v, list) else "-"
    if not same and not note:
        if isinstance(x, list): note = "only vscode: %s | only fate: %s" % ([i for i in x if i not in y][:4], [i for i in y if i not in x][:4])
        else: note = "vscode %r fate %r" % (x, y)
    print("%-17s %-9s %7s %7s  %s" % (k, "same" if same else "DIFFERENT", n(x), n(y), note[:300]))
def traffic(name):
    msgs = [json.loads(l) for l in open(W + name + ".jsonl")]
    init = next(m["msg"]["params"] for m in msgs if m["msg"].get("method") == "initialize")
    sent = collections.Counter(m["msg"]["method"] for m in msgs if m["dir"] == "client" and "method" in m["msg"])
    asked = collections.Counter(m["msg"]["method"] for m in msgs if m["dir"] == "server" and "method" in m["msg"] and "id" in m["msg"])
    return init, sent, asked
(ia, sa, qa), (ib, sb, qb) = traffic("vscode"), traffic("fate")
caps = lambda i: {s + "." + k for s in ("textDocument", "workspace", "window", "general", "experimental") for k in i["capabilities"].get(s, {})}
print("\nclient capabilities only vscode declares:\n ", sorted(caps(ia) - caps(ib)))
print("client capabilities only fate declares:\n ", sorted(caps(ib) - caps(ia)))
print("\n%-42s %7s %7s" % ("method sent by client", "vscode", "fate"))
for m in sorted(set(sa) | set(sb)): print("%-42s %7s %7s" % (m, sa.get(m, "-"), sb.get(m, "-")))
print("\n%-42s %7s %7s" % ("request from server", "vscode", "fate"))
for m in sorted(set(qa) | set(qb)): print("%-42s %7s %7s" % (m, qa.get(m, "-"), qb.get(m, "-")))
json.dump({"vscode": ia["capabilities"], "fate": ib["capabilities"]}, open(W + "caps.json", "w"), indent=1)
