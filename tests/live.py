#!/usr/bin/env python3
"""Settings and the formatter choice in a real Emacs frame with real servers.

A GUI Emacs is started and driven from outside through emacsclient: commands
are run by queueing their keys (M-x ... RET), prompts are answered with keys,
and Emacs is idle between steps as it is for a person. Nothing is stubbed.

usage: tests/live.py CONFIG TWO_FORMATTERS_FILE FIRST SECOND RUST_FILE
  CONFIG                a languages.toml
  TWO_FORMATTERS_FILE   a file that servers FIRST and SECOND can both format
  RUST_FILE             a file in a cargo project that may be written to
Environment: XDG_CONFIG_HOME must point at a scratch directory; the formatter
choice is saved there. TWO_FORMATTERS_FILE's project is not written to and no
buffer of it is saved. RUST_FILE's project gets a .fate-lsp.json, removed at the end.
"""
import json, os, subprocess, sys, time

config, two, first, second, rust = (sys.argv[1:] + [""])[:5]
here = os.path.dirname(os.path.abspath(__file__))
name = "fate-live-%d" % os.getpid()
user = os.path.join(os.environ["XDG_CONFIG_HOME"], "fate-lsp/settings.json")
failures = 0


def ev(expr):
    out = subprocess.run(["emacsclient", "-s", name, "-e", expr], capture_output=True, text=True, timeout=30)
    return out.stdout.strip()


def string(expr):
    """The value of an Emacs expression that returns a string, or None."""
    out = ev("(json-encode %s)" % expr)
    return json.loads(json.loads(out)) if out.startswith('"') else None


def keys(text):
    ev('(live-keys "%s")' % text)


def spell(word):
    return " ".join("SPC" if c == " " else c for c in word)


def wait(what, check, seconds=20):
    global failures
    end = time.time() + seconds
    while True:
        value = check()
        if value or time.time() > end:
            break
        time.sleep(0.1)
    print("%-5s %s" % ("ok" if value else "FAIL", what), flush=True)
    failures += not value
    if not value:
        show("last messages to the core:\n" + (string("(live-sent)") or ""), [""])
    return value


def true(expr):
    return lambda: ev(expr) not in ("nil", "")


def show(text, needle):
    for line in (text or "").split("\n"):
        if any(n in line for n in needle):
            print("      | " + line)


def messages(since=0):
    return (string('(live-text "*Messages*")') or "")[since:]


def report():
    ev('(when (get-buffer "*fate-lsp*") (kill-buffer "*fate-lsp*"))')
    keys("M-x fate-lsp-describe RET")
    end = time.time() + 10
    while time.time() < end:
        text = string('(live-text "*fate-lsp*")')
        if text:
            return text
        time.sleep(0.1)
    return ""


def command(name):
    mark = len(messages())
    keys("M-x %s RET" % name)
    return mark


def answer(prompt, reply):
    wait("prompt: %s" % prompt, lambda: prompt in (string("(live-prompt)") or ""))
    keys(reply + " RET")


emacs = subprocess.Popen(["emacs", "-Q", "-L", os.path.dirname(here), "-l", os.path.join(here, "live.el")],
                         env=dict(os.environ, LIVE_CONFIG=config, LIVE_SERVER=name), cwd=os.path.dirname(here))
try:
    wait("Emacs frame is up", true("t"), 30)
    print("      | Emacs %s, %s frame" % (ev("emacs-version"), ev("(framep (selected-frame))")))

    # ---- two servers can format
    keys("C-x C-f C-a C-k %s RET" % spell(two))
    keys("M-x fate-lsp-mode RET")
    wait("both servers ready", true("(live-ready)"), 120)
    # A server may register formatting a moment after it is ready.
    wait("report says no formatter is chosen", lambda: "formatter: not chosen yet" in report(), 30)
    show(report(), ["formatter:", ".vscode/settings.json]"])

    mark = command("fate-lsp-format-buffer")
    answer("Format ", spell(first))
    answer("Use %s for" % first, "a l l TAB")
    wait("choice saved in the user file", lambda: os.path.exists(user) and '"%s"' % first in open(user).read())
    wait("first format ran after the prompts", lambda: "fate-lsp: format" in messages(mark))
    wait("and it was not dropped", lambda: "superseded" not in messages(mark), 0)
    show(messages(mark), ["fate-lsp"])
    show(open(user).read(), ["formatter"])

    once = string("(live-in (buffer-string))")
    mark = command("fate-lsp-format-buffer")
    wait("second format asks nothing and answers", lambda: "fate-lsp: format" in messages(mark))
    wait("formatting twice with one server changes nothing the second time", lambda: once == string("(live-in (buffer-string))"), 0)
    wait("no prompt is open", lambda: string("(live-prompt)") is None, 0)
    show(messages(mark), ["fate-lsp"])
    show(report(), ["formatter:"])

    command("fate-lsp-choose-formatter")
    answer("Format ", spell(second))
    answer("Use %s for" % second, "a l l TAB")
    wait("formatter changed to %s" % second, lambda: "\nformatter: %s\n" % second in report())
    mark = command("fate-lsp-format-buffer")
    wait("format with the new choice", lambda: "fate-lsp: format" in messages(mark))
    show(messages(mark), ["fate-lsp"])
    ev("(live-in (set-buffer-modified-p nil))")
    keys("C-x k RET")

    # ---- settings change what a real server does
    if not rust:
        raise SystemExit
    project = rust
    while not os.path.exists(os.path.join(project, "Cargo.toml")):
        project = os.path.dirname(project)
    project = os.path.join(project, ".fate-lsp.json")
    try:
        keys("C-x C-f C-a C-k %s RET" % spell(rust))
        keys("M-x fate-lsp-mode RET")
        wait("rust-analyzer ready", true("(live-ready)"), 120)
        wait("indexing starts", true("(live-busy)"), 60)
        wait("indexing ends", lambda: not true("(live-busy)")(), 180)
        keys("M-g g 2 0 0 RET M-x fate-lsp-inlay-hints-mode RET")
        wait("inlay hints shown", lambda: int(ev("(live-hints)") or 0) > 0)
        before = int(ev("(live-hints)"))
        # Write a project settings file in Emacs and save it.
        keys("C-x C-f C-a C-k %s RET" % spell(project))
        wait("settings file is open", true('(live-in (string-suffix-p ".fate-lsp.json" (or buffer-file-name "")))'))
        ev("(live-in (insert %s))" % json.dumps('{"rust-analyzer.inlayHints.typeHints.enable": false, "rust-analyzer.inlayHints.parameterHints.enable": false, "rust-analyzer.inlayHints.chainingHints.enable": false}\n'))
        keys("C-x C-s")
        wait("settings file saved", lambda: os.path.exists(project))
        keys("C-x k RET")
        wait("saving .fate-lsp.json removes hints with no other command (%d before)" % before,
             lambda: int(ev("(live-hints)") or before) < before, 15)
        print("      | hints now: " + ev("(live-hints)"))
        show(report(), ["fate-lsp.json]", "formatter:"])
        keys("M-> RET f n SPC SPC SPC l i v e _ u g l y ( SPC ) { } RET")
        command("fate-lsp-format-buffer")
        wait("one formatter: formats without asking", true('(live-in (save-excursion (goto-char (point-min)) (re-search-forward "^fn live_ugly() {}$" nil t)))'))
        ev("(live-in (set-buffer-modified-p nil))")
    finally:
        if os.path.exists(project):
            os.remove(project)
finally:
    ev("(kill-emacs)") if emacs.poll() is None else None
    emacs.wait(timeout=10)
print("%d failed" % failures)
sys.exit(min(failures, 1))
