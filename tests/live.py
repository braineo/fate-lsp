#!/usr/bin/env python3
"""Every user-visible feature in a real Emacs frame with real servers.

A GUI Emacs is started and driven from outside through emacsclient: commands
are run by queueing their keys (M-x ... RET, M-., C-x C-s), text is typed key
by key, prompts are answered with keys, and Emacs is idle between steps as it
is for a person. Nothing is stubbed. Needs rust-analyzer and cargo.

usage: tests/live.py [SECTION...]       sections: rust (default), structure, web
Environment:
  LIVE_LOAD_PATH   directories of Corfu and Flycheck, colon separated; without
                   them the popup checks fail and diagnostics use Flymake
  LIVE_STOP_AFTER=TEXT  end the run after the first check whose name has TEXT

Emacs is never left open: it is closed when the run ends for any reason,
and it closes itself after LIVE_LIFETIME seconds (default 420) even if
this script is killed. A failed check prints what Emacs was showing.

`web` needs LIVE_WEB (see its docstring) and LIVE_CONFIG, a languages.toml.
For `rust` and `structure`, a small cargo project is created in a temporary directory, with its own
XDG_CONFIG_HOME, so nothing of yours is read or written.
"""
import json, os, shutil, subprocess, sys, tempfile, time

here = os.path.dirname(os.path.abspath(__file__))
name = "fate-live-%d" % os.getpid()
failures = 0


def ev(expr):
    out = subprocess.run(["emacsclient", "-s", name, "-e", expr], capture_output=True, text=True, timeout=30)
    return out.stdout.strip()


def string(expr):
    """The value of an Emacs expression that returns a string, or None."""
    out = ev("(json-encode %s)" % expr)
    return json.loads(json.loads(out)) if out.startswith('"') else None


def number(expr):
    out = ev(expr)
    return int(out) if out.lstrip("-").isdigit() else 0


def keys(text):
    ev("(live-keys %s)" % json.dumps(text))


def spell(text):
    """TEXT as separate keys."""
    return " ".join({" ": "SPC", "\n": "RET"}.get(c, c) for c in text)


def type_(text):
    keys(spell(text))


def wait(what, check, seconds=5):
    """An editor feature that takes longer than five seconds has failed;
    only starting a server and indexing a project get more."""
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
        show("last messages to the core:\n" + (string("(live-sent)") or ""))
        # Everything needed to see why, now: nothing is kept open to look at later.
        show("prompt: %s\nat: %s\nstate: %s\nbuffers: %s\nmessages:\n%s" % (
            string("(live-prompt)"), string("(live-where)"),
            ev('(list :echo (current-message) :minibuffers (minibuffer-depth) :recursion (recursion-depth) :unread (length unread-command-events) :keys (key-description (last (append (recent-keys) nil) 60)))'),
            ev("(mapcar #'buffer-name (buffer-list))"),
            string('(with-current-buffer "*Messages*" (buffer-substring (max 1 (- (point-max) 600)) (point-max)))')))
        if os.environ.get("FATE_LSP_TRACE"):
            # Commands and errors, then the latest lines.
            show("server traffic:\n" + (string(r"""(with-current-buffer " *fate-lsp stderr*" (save-excursion (let (lines) (goto-char (point-min)) (while (re-search-forward "executeCommand\\|\"error\"" nil t) (push (buffer-substring (line-beginning-position) (min (line-end-position) (+ (line-beginning-position) 400))) lines) (forward-line 1)) (concat (mapconcat #'identity (last (nreverse lines) 40) "\n") "\n...\n" (buffer-substring (max 1 (- (point-max) 1200)) (point-max))))))""") or ""))
    if os.environ.get("LIVE_STOP_AFTER", "\0") in what:
        raise SystemExit("stopped after: " + what)
    return value


def note(text):
    print("      | " + text, flush=True)


def true(expr):
    return lambda: ev(expr) not in ("nil", "")


def show(text, needles=("",)):
    for line in (text or "").split("\n"):
        if any(n in line for n in needles):
            note(line)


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


def prompt(text, seconds=5):
    return wait("prompt: %s" % text, lambda: text in (string("(live-prompt)") or ""), seconds)


def answer(text, reply):
    prompt(text)
    keys(reply + " RET")


def goto(text, back=0):
    """Put point `back` characters before the end of the first TEXT in the buffer."""
    keys("M-< C-s %s RET%s" % (spell(text), " C-b" * back))


def where():
    return string("(live-where)") or ""


def buffer():
    return string("(live-in (buffer-string))") or ""


def errors():
    return string("(live-errors)") or ""


def eldoc():
    return string('(live-text " *eldoc*")') or ""


def visit(path):
    keys("C-x C-f C-a C-k %s RET" % spell(path))
    wait("visiting %s" % os.path.basename(path), lambda: where().startswith(os.path.basename(path) + ":"), 15)


def choose_action(needle):
    """Run the code action whose title contains NEEDLE; return all titles."""
    command("fate-lsp-code-actions")
    if not prompt("Code action"):
        return ""
    titles = string("(live-choices)") or ""
    wanted = [t for t in titles.split("\n") if needle in t]
    if not wanted:
        keys("C-g")
        return titles
    keys(spell(wanted[0]) + " RET")
    return titles


MAIN = """mod shapes;

use shapes::{Shape, Square};

fn total(a: &dyn Shape, b: &dyn Shape) -> u32 {
    a.area() + b.area()
}

fn main() {
    let first = Square::new(3);
    let second = Square::new(4);
    let sum = total(&first, &second);
    println!("{}", sum);
}

mod inline {
    pub fn helper() -> u32 {
        1
    }
}
"""
SHAPES = """pub trait Shape {
    fn area(&self) -> u32;
}

pub struct Square {
    side: u32,
}

impl Square {
    pub fn new(side: u32) -> Square {
        Square { side }
    }
}

impl Shape for Square {
    fn area(&self) -> u32 {
        self.side * self.side
    }
}
"""


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


def read(path):
    with open(path) as f:
        return f.read()


def loaded():
    """Wait for a server that was just started to finish loading the project."""
    end = time.time() + 30
    while time.time() < end and not true("(live-busy)")():
        time.sleep(0.1)
    wait("the server finishes loading", lambda: not true("(live-busy)")(), 180)
    time.sleep(1)


def rust(work):
    # A repository whose crate is in a subfolder.
    repo = os.path.join(work, "repo")
    project = os.path.join(repo, "liveproject")
    os.makedirs(os.path.join(repo, ".git"))
    main, shapes = os.path.join(project, "src/main.rs"), os.path.join(project, "src/shapes.rs")
    write(os.path.join(project, "Cargo.toml"), '[package]\nname = "liveproject"\nversion = "0.1.0"\nedition = "2021"\n')
    write(main, MAIN)
    write(shapes, SHAPES)

    visit(main)
    keys("M-x fate-lsp-mode RET")
    wait("rust-analyzer ready", true("(live-ready)"), 120)
    wait("indexing starts", true("(live-busy)"), 60)
    wait("indexing ends", lambda: not true("(live-busy)")(), 180)
    wait("the root is the crate's folder, found from the repository down", lambda: "root: %s " % project in report() and "root chosen by: outermost Cargo.toml" in report(), 0)
    show(report(), ["server rust-analyzer", "root chosen by"])
    note("diagnostics shown by: " + ("Flycheck" if true("(live-in (bound-and-true-p flycheck-mode))")() else "Flymake"))

    # ---- hover and signature help, through ElDoc on idle
    goto("= total(", 3)
    # The first answers after loading may be dropped as "content modified".
    time.sleep(2)
    keys("C-b")
    wait("hover in ElDoc", lambda: "fn total(a: &dyn Shape" in eldoc())
    if true("(require 'posframe nil t)")():
        ev("(setq fate-lsp-eldoc-hover nil)")
        command("fate-lsp-hover")
        popup = '(and (frame-live-p (buffer-local-value (quote posframe--frame) (get-buffer " *fate-lsp-hover*"))) (frame-visible-p (buffer-local-value (quote posframe--frame) (get-buffer " *fate-lsp-hover*"))))'
        wait("documentation in a popup at point", lambda: "fn total(a: &dyn Shape" in (string('(live-text " *fate-lsp-hover*")') or "") and true(popup)())
        echo = string("(or (current-message) \"\")") or ""
        wait("and nothing of it in the echo area", lambda: "Shape" not in echo, 0)
        keys("C-f")
        wait("the popup goes away with the next command", lambda: not true(popup)())
        keys("C-b")
        ev("(setq fate-lsp-eldoc-hover t fate-lsp-signature-popup t)")
        goto("let sum", 0)
        keys("C-e RET")
        type_("total(")
        signature = lambda: string('(live-text " *fate-lsp-signature*")') or ""
        shown = '(and (live-in fate-lsp--signature) (frame-visible-p (buffer-local-value (quote posframe--frame) (get-buffer " *fate-lsp-signature*"))))'
        wait("the signature in a popup after an opening parenthesis", lambda: "fn total(a: &" in signature() and true(shown)())
        type_("&first, ")
        wait("the popup follows to the second parameter", lambda: true("(live-in (equal (plist-get fate-lsp--signature :param) (quote (%d %d))))" % (signature().find("b: &"), signature().find(") ->")))(), 5)
        keys("C-a C-k C-k")
        wait("and goes away when point leaves the call", lambda: not true("(live-in fate-lsp--signature)")())
        ev("(setq fate-lsp-signature-popup nil)")
    else:
        note("documentation popup: posframe is not on LIVE_LOAD_PATH, not tried")
    goto("= total(")
    if not wait("signature help in ElDoc, above the hover", lambda: eldoc().lstrip().startswith("fn total(a: &") and eldoc().count("u32") >= 2):
        show("ElDoc has: " + eldoc()[:300])
    note("ElDoc shows: " + eldoc()[:160].replace("\n", " "))

    # ---- navigation
    goto("a.area", 2)
    keys("M-.")
    wait("M-. goes to the definition in another file", lambda: where().startswith("shapes.rs:2:"))
    keys("M-,")
    wait("M-, comes back", lambda: where().startswith("main.rs:6:"))
    goto("Square::new(3", 9)
    keys("M-?")
    if string("(live-prompt)") or prompt("Find references", 3):
        keys("RET")
    if true("(require 'posframe nil t)")():
        panel = '(and fate-lsp--peek (frame-visible-p (buffer-local-value (quote posframe--frame) (get-buffer " *fate-lsp-peek*"))) (with-current-buffer " *fate-lsp-peek*" (buffer-string)))'
        wait("references open in a panel under the line", lambda: all(n in (string(panel) or "") for n in (" references", "shapes.rs", "Square::new(4)")))
        before = string(panel) or ""
        keys("M-n")
        wait("M-n chooses the next place", lambda: "2 of " in (string(panel) or "") and string(panel) != before)
        keys("C-o")
        wait("C-o closes the panel", lambda: not true("fate-lsp--peek")())
    wait("M-? lists references in both files", lambda: all(n in (string('(live-text "*xref*")') or "") for n in ("main.rs", "shapes.rs", "Square::new(4)")))
    ev('(kill-buffer "*xref*")')
    visit(main)
    keys("C-x 1 C-M-.")
    answer("pattern", spell("Squar"))
    wait("C-M-. finds workspace symbols", lambda: "Square" in (string('(live-text "*xref*")') or "") or where().startswith("shapes.rs:5:"))
    show(string('(live-text "*xref*")') or "")
    ev('(when (get-buffer "*xref*") (kill-buffer "*xref*"))')
    visit(main)
    goto("a: &dyn Shape", 2)
    command("fate-lsp-find-implementation")
    wait("find implementation", lambda: where().startswith("shapes.rs:15:"))
    visit(main)
    goto("total(&first", 2)
    command("fate-lsp-find-type-definition")
    wait("find type definition", lambda: where().startswith("shapes.rs:5:"))
    visit(main)
    for feature, cmd in (("declaration", "fate-lsp-find-declaration"),):
        if true('(live-in (fate-lsp--feature-p "%s"))' % feature)():
            goto("a.area", 2)
            command(cmd)
            wait("find declaration", lambda: where().startswith("shapes.rs:2:"))
            visit(main)
        else:
            note("declaration: rust-analyzer does not offer it here, not tried")
    command("imenu")
    if prompt("Index item"):
        show("imenu offers: " + (string("(live-choices)") or "").replace("\n", ", "))
        keys(spell("total") + " RET")
        wait("Imenu jumps to a function", lambda: where().startswith("main.rs:5:"))

    # ---- who calls a function and what it calls; what point is in
    tree = lambda: string('(live-text "*fate-lsp calls*")') or ""
    goto("fn total", 2)
    command("fate-lsp-incoming-calls")
    wait("incoming calls: the caller by name, over the line that calls", lambda: "main" in tree() and "let sum = total(&first, &second);" in tree())
    keys("TAB")
    wait("TAB unfolds a caller: nothing calls main", lambda: "Nothing further for main" in (string("(current-message)") or ""))
    keys("n RET")
    wait("RET on a call goes to it", lambda: where().startswith("main.rs:") and "let sum = total" in where())
    goto("fn total", 2)
    command("fate-lsp-outgoing-calls")
    wait("outgoing calls: what is called, where it is defined", lambda: "area" in tree() and "shapes.rs" in tree() and "fn area(&self) -> u32;" in tree())
    keys("q")
    ev('(when (get-buffer "*xref*") (kill-buffer "*xref*"))')
    visit(main)
    goto("let first", 2)
    trail = lambda: ev("(live-in (mapcar (lambda (s) (list (plist-get s :name) (plist-get s :kind))) (fate-lsp-symbol-trail)))")
    wait("the symbols around point, for a breadcrumb", lambda: trail() == '(("main" "Function"))')

    # ---- names coloured by what the server says they are
    command("fate-lsp-semantic-tokens-mode")
    wait("semantic tokens arrive with no key pressed", true("(live-in (and fate-lsp--tokens (> (length (cddar (plist-get fate-lsp--tokens :parts))) 50)))"), 15)
    goto("fn total(a", 0)
    wait("a parameter has the face of its kind", lambda: "font-lock-variable-name-face" in (ev("(live-in (ensure-list (get-text-property (1- (point)) 'face)))") or ""))

    # ---- highlights and inlay hints
    command("fate-lsp-highlight-mode")
    goto("let first", 2)
    wait("other occurrences of the symbol at point are highlighted", lambda: number("(live-overlays 'fate-lsp-highlight)") == 2)
    command("fate-lsp-inlay-hints-mode")
    wait("inlay hints shown", lambda: number("(live-hints)") >= 3)
    hints = number("(live-hints)")

    # ---- diagnostics while typing, no save
    goto("let first", 0)
    keys("C-e RET")
    type_('let bad: u32 = "text";')
    wait("a type error appears while typing", lambda: "expected u32" in errors())
    show(errors())
    keys("C-a C-k C-k")
    # What cargo found at the last check stays: only the server's own error goes.
    wait("and goes away when the line is deleted", lambda: "expected u32" not in errors(), 10)
    show("still shown: " + errors())

    # ---- completion with the popup and TAB
    goto("let sum", 0)
    keys("C-e RET")
    type_("let side = first.")
    wait("the popup opens after a dot, before any letter", lambda: "area" in (string("(live-popup)") or ""))
    type_("ar")
    wait("completion popup offers area", lambda: (string("(live-popup)") or "").split(" ")[0] in ("area", "area()"))
    keys("TAB")
    wait("TAB inserts it", lambda: "let side = first.area" in buffer())
    note("inserted: " + [l for l in buffer().split("\n") if "let side" in l][0].strip())
    # With Tempel on LIVE_LOAD_PATH the server sends a snippet, parentheses included.
    if "first.area()" in buffer():
        keys("C-e")
        type_(";")
    else:
        type_("();")
    keys("RET")
    type_("let map: HashMa")
    wait("popup offers a type that is not imported", lambda: "HashMap" in (string("(live-popup)") or ""))
    show("popup: " + (string("(live-popup)") or ""))
    keys("TAB")
    if not wait("accepting it adds the import at the top", lambda: "use std::collections::HashMap;" in buffer() and "let map: HashMap" in buffer()):
        show("resolved: " + (ev("(live-in (mapcar (lambda (r) (list (car r) (plist-get (cdr r) :edits))) fate-lsp--resolved))") or "")[:400])
    keys("C-a C-k C-k")
    command("fate-lsp-verify")
    wait("core text equals the buffer after typing and completion", lambda: "in sync" in messages())

    # ---- rename, across files
    goto("fn total", 2)
    mark = command("fate-lsp-rename")
    answer("Rename `total' to", "C-a C-k " + spell("grand_total"))
    wait("rename a function", lambda: "fn grand_total(" in buffer() and "= grand_total(&first" in buffer())
    goto("Square::new(3", 9)
    command("fate-lsp-rename")
    answer("Rename `Square' to", "C-a C-k " + spell("Rect"))
    wait("rename across files: this buffer", lambda: "Rect::new(3)" in buffer() and "Square" not in buffer())
    wait("rename across files: the other file", lambda: "pub struct Rect" in (string('(live-text "shapes.rs")') or "") or "pub struct Rect" in read(shapes))
    note("other file after rename: " + ("changed in a buffer, not saved" if "Square" in read(shapes) else "written to disk"))
    goto("let sum", 5)
    mark = command("fate-lsp-rename")
    wait("rename on a keyword is refused with the server's reason and no prompt", lambda: "fate-lsp: " in messages(mark) and not string("(live-prompt)"), 5)
    show(messages(mark), ["renam", "fate-lsp"])
    if string("(live-prompt)"):
        keys("C-g")

    # ---- rust-analyzer's own requests, offered as commands by its adapter
    wait("the report names the adapter and what the server says of itself", lambda: "adapter: rust-analyzer" in report() and "says: fine" in report(), 10)
    show(report(), ["adapter:", "says:", "not handled", "from the adapter"])
    goto("println!", 3)
    command("fate-lsp/rust-analyzer.expandMacro")
    wait("expand macro shows the expansion in a buffer of its own", lambda: "expanded*|" in (string('(live-shown "expanded")') or "") and "print" in string('(live-shown "expanded")'))
    show((string('(live-shown "expanded")') or "")[:300])
    keys("C-x 1")
    command("fate-lsp/rust-analyzer.openCargoToml")
    wait("open Cargo.toml goes there", lambda: where().startswith("Cargo.toml"))
    keys("M-,")
    wait("M-, comes back from it", lambda: where().startswith("main.rs"))
    visit(shapes)
    mark = command("fate-lsp/rust-analyzer.parentModule")
    wait("where fate-lsp is off, the command says it is not offered", lambda: "no server offers the command" in messages(mark))
    keys("M-x fate-lsp-mode RET")
    wait("the second file's commands arrive", lambda: true('(live-in (and (fate-lsp--commands) t))')(), 10)
    command("fate-lsp/rust-analyzer.parentModule")
    wait("parent module goes to the mod line in main.rs", lambda: where().startswith("main.rs") and "mod shapes" in where())
    goto("-> u32", 1)
    command("fate-lsp/rust-analyzer.openDocs")
    wait("open documentation asks for a page on doc.rust-lang.org", lambda: "doc.rust-lang.org" in (string("live-url") or ""))
    show("page: %s" % string("live-url"))
    # ---- run what is at point, in a compilation buffer
    goto("fn main", 2)
    command("fate-lsp/rust-analyzer.run")
    if prompt("Run"):
        offered = (string("(live-choices)") or "").split("\n")
        show("runnables offered: " + " | ".join(offered))
        wanted = [c for c in offered if c.startswith("run ")]
        keys((spell(wanted[0]) + " RET") if wanted else "C-g")
        # `compile' asks about unsaved buffers, as it always does; the file
        # on disk is the one that is run.
        if prompt("Save file", 3):
            keys("q")  # save none of them
        wait("the chosen runnable runs in a compilation buffer and prints the program's output", lambda: "\n25\n" in (string('(live-text "*compilation*")') or "") and "finished" in string('(live-text "*compilation*")'), 60)
        show((string('(live-text "*compilation*")') or ""), ["cargo", "25", "finished"])
    keys("C-x 1")
    command("fate-lsp/rust-analyzer.run")
    if prompt("Run"):
        keys("C-g")
        time.sleep(0.5)
        wait("quitting the question runs nothing and leaves Emacs usable", lambda: not string("(live-prompt)") and where().startswith("main.rs"), 2)
    command("fate-lsp/rust-analyzer.analyzerStatus")
    wait("status is shown as text", lambda: len(string('(live-shown "status")') or "") > 60)
    keys("C-x 1")
    command("fate-lsp-run-command")
    if prompt("Run command"):
        show("commands offered: " + (string("(live-choices)") or "").replace("\n", " | "))
        keys("C-g")

    # ---- code actions
    goto("fn grand_total", 2)
    titles = choose_action("documentation")
    show("actions offered: " + titles.replace("\n", " | "))
    wait("code action that is resolved lazily inserts a doc comment", lambda: "/// " in buffer())
    goto("mod inline", 2)
    choose_action("to file")
    wait("code action that creates a file", lambda: os.path.exists(os.path.join(project, "src/inline.rs")) and "mod inline;" in buffer())
    if os.path.exists(os.path.join(project, "src/inline.rs")):
        wait("the new file has the module body", lambda: "pub fn helper" in (string('(live-text "inline.rs")') or "") + read(os.path.join(project, "src/inline.rs")))

    # ---- formatting
    if true('(live-in (fate-lsp--feature-p "range-formatting"))')():
        note("range formatting is offered; not tried")
    else:
        note("range formatting: rust-analyzer does not offer it here, not tried")
    visit(main)
    # The formatter for this project is written to .dir-locals.el.
    mark = command("fate-lsp-choose-formatter")
    answer("Format rust with", spell("rust-analyzer"))
    answer("Use rust-analyzer for", spell("this project"))
    locals = os.path.join(repo, ".dir-locals.el")
    wait("the choice is saved in the repository's .dir-locals.el", lambda: os.path.exists(locals) and "rust-analyzer" in read(locals))
    show(read(locals) if os.path.exists(locals) else "")
    show(messages(mark), ["fate-lsp:"])
    wait("and nothing else was written", lambda: not os.path.exists(os.path.join(project, ".fate-lsp.json")) and not os.path.exists(os.path.join(work, "xdg/fate-lsp/settings.json")), 0)
    show(report(), ["formatter:"])
    keys("M-> RET")
    type_("fn   ugly( ){}")
    mark = command("fate-lsp-format-buffer")
    wait("format buffer", lambda: "\nfn ugly() {}" in buffer())
    ev("(setq fate-lsp-format-on-save t)")
    keys("M-> RET")
    type_("fn   uglier( ){}")
    keys("C-x s !")
    wait("format on save: the file on disk is formatted", lambda: "\nfn uglier() {}" in read(main))
    wait("and every renamed file is saved", lambda: "pub struct Rect" in read(shapes))

    # ---- files changed outside Emacs
    visit(main)
    keys("M-<")
    type_("mod extra;")
    keys("RET")
    wait("a missing module file is an error", lambda: "1: " in errors() and "extra" in errors())
    show(errors())
    write(os.path.join(project, "src/extra.rs"), "pub fn nothing() {}\n")
    wait("creating the file outside Emacs clears it, with no key pressed", lambda: "extra" not in errors(), 10)

    # ---- settings, in the file VS Code uses
    wait("the inlay hints are back once the project is loaded again", lambda: number("(live-hints)") >= 3, 15)
    before = number("(live-hints)")
    settings = os.path.join(repo, ".vscode/settings.json")
    os.makedirs(os.path.dirname(settings))
    visit(settings)
    ev("(live-in (insert %s))" % json.dumps('{"rust-analyzer.inlayHints.typeHints.enable": false}\n'))
    keys("C-x C-s C-x k RET")
    visit(main)
    wait("saving the repository's .vscode/settings.json in Emacs removes type hints (%d before)" % before, lambda: 0 < before and number("(live-hints)") < before, 10)
    note("hints now: %d" % number("(live-hints)"))
    show(report(), ["settings.json]", "formatter:"])
    write(settings, '{"rust-analyzer.inlayHints.typeHints.enable": true}\n')
    wait("changing it outside Emacs brings them back, with no key pressed", lambda: number("(live-hints)") >= before, 10)
    write(os.path.join(project, ".fate-lsp.json"), '{"rust-analyzer.inlayHints.typeHints.enable": false}\n')
    time.sleep(3)
    wait("a .fate-lsp.json is not read any more", lambda: number("(live-hints)") >= before and ".fate-lsp.json" not in report(), 0)

    # ---- crash and restart
    core = number("(process-id fate-lsp--process)")
    servers = subprocess.run(["pgrep", "-P", str(core), "-f", "rust-analyzer"], capture_output=True, text=True).stdout.split()
    for pid in servers:
        os.kill(int(pid), 9)
    wait("killed rust-analyzer is restarted", lambda: len(servers) > 0 and "restarts: 1" in report() and true("(live-ready)")(), 60)
    goto("= grand_total(", 3)
    loaded()
    visit(main)
    goto("= grand_total(", 3)

    step = ["C-b", "C-f"]

    def hover_after_moving():
        # A hover asked while the server is still loading is answered "content
        # modified" and retried for 10 seconds; after that ElDoc asks only
        # when point is somewhere else.
        keys(step[0])
        step.reverse()
        time.sleep(1)
        return "fn grand_total(" in eldoc()
    wait("hover works after the restart, once the server has loaded", hover_after_moving, 30)
    mark = command("fate-lsp-restart")
    time.sleep(1)
    wait("fate-lsp-restart: ready again", true("(live-ready)"), 120)
    loaded()
    goto("fn main", 2)
    wait("hover works after fate-lsp-restart", lambda: "fn main()" in eldoc(), 10)
    note("ElDoc shows: " + eldoc()[:120].replace("\n", " "))
    command("fate-lsp-verify")
    wait("core text equals the buffer at the end", lambda: "in sync" in messages(mark))

    # ---- a root pinned in .dir-locals.el
    write(locals, '((nil . ((fate-lsp-roots . ("."))\n         (fate-lsp-formatters . ((rust-ts-mode . "rust-analyzer"))))))\n')
    keys("C-x C-s C-x C-v RET")
    time.sleep(1)
    keys("M-x fate-lsp-mode RET")
    wait("a root pinned in .dir-locals.el wins, with no question asked", lambda: not string("(live-prompt)") and "root: %s " % repo in report() and "root chosen by: pinned in .dir-locals.el" in report(), 20)
    show(report(), ["server rust-analyzer", "root chosen by"])


TREE = """use crate::other::helper;

pub trait Base {}
pub trait Shape: Base {
    fn area(&self) -> u32;
}
pub struct Square {
    side: u32,
}
impl Base for Square {}
impl Shape for Square {
    fn area(&self) -> u32 {
        helper(self.side * self.side)
    }
}

mod other;

fn main() {
    println!("{}", Square { side: 3 }.area());
}

#[test]
fn passes() {
    assert_eq!(1, 1);
}
"""


def structure(work):
    """Code lenses, folding, selecting, supertypes, formatting while typing, renaming a file."""
    project = os.path.join(work, "tree")
    os.makedirs(os.path.join(project, ".git"))
    main, other = os.path.join(project, "src/main.rs"), os.path.join(project, "src/other.rs")
    write(os.path.join(project, "Cargo.toml"), '[package]\nname = "tree"\nversion = "0.1.0"\nedition = "2021"\n')
    write(main, TREE)
    write(other, "pub fn helper(n: u32) -> u32 {\n    n\n}\n")
    write(os.path.join(work, "xdg/fate-lsp/settings.json"), '{"rust-analyzer.lens.references.adt.enable": true}\n')
    visit(main)
    keys("M-x fate-lsp-mode RET M-x fate-lsp-code-lens-mode RET")
    wait("rust-analyzer ready", true("(live-ready)"), 120)
    loaded()

    lenses = lambda: string(r"""(live-in (mapconcat (lambda (o) (format "%d:%s" (line-number-at-pos (overlay-start o)) (string-trim (overlay-get o 'before-string)))) (sort (seq-filter (lambda (o) (overlay-get o 'fate-lsp-lens)) (overlays-in (point-min) (point-max))) :key #'overlay-start) "\\n"))""") or ""
    wait("code lenses above their lines, with no key pressed", lambda: "Run" in lenses() and "implementation" in lenses(), 20)
    show(lenses())
    goto("struct Squ", 2)
    command("fate-lsp-run-code-lens")
    prompt("Code lens")
    choices = string("(live-choices)") or ""
    show(choices)
    keys(spell(next((c for c in choices.split("\n") if "implementation" in c), "")) + " RET")
    wait("a lens lists the implementations", lambda: "impl Shape for Square" in (string('(live-text "*xref*")') or ""))
    ev('(when (get-buffer "*xref*") (kill-buffer "*xref*"))')
    visit(main)
    keys("C-x 1")
    goto("fn passes", 2)
    command("fate-lsp-run-code-lens")   # the only one of its line: no question
    wait("a lens runs the test", lambda: "test passes ... ok" in (string('(live-text "*compilation*")') or ""), 90)
    visit(main)
    keys("C-x 1")

    hidden = lambda text: true("(live-in (save-excursion (goto-char (point-min)) (search-forward %s) (and (invisible-p (1- (point))) t)))" % json.dumps(text))
    goto("self.side * ")
    command("fate-lsp-fold-toggle")
    wait("the function around point is folded", lambda: hidden("helper(self")() and not hidden("fn area(&self) -> u32 {")())
    note("at: " + where())
    command("fate-lsp-fold-toggle")
    wait("and unfolded", lambda: not hidden("helper(self")())
    command("fate-lsp-fold-all")
    wait("everything is folded", lambda: hidden("println")() and hidden("side: u32")())
    command("fate-lsp-unfold-all")

    selected = lambda: string("(live-in (and (use-region-p) (buffer-substring-no-properties (region-beginning) (region-end))))") or ""
    goto("self.side * self.si")
    ev('(progn (keymap-global-set "<f5>" #\'fate-lsp-expand-selection) (keymap-global-set "<f6>" #\'fate-lsp-shrink-selection))')
    for text in ("side", "self.side", "self.side * self.side"):
        keys("<f5>")
        wait("selected: " + text, lambda: selected() == text)
    keys("<f6>")
    wait("selected again: self.side", lambda: selected() == "self.side")
    keys("C-g")

    if true('(live-in (fate-lsp--feature-p "type-hierarchy"))')():
        goto("struct Squ", 2)
        command("fate-lsp-supertypes")
        wait("supertypes of a struct", lambda: "Shape" in (string('(live-text "*fate-lsp calls*")') or ""))
        keys("q")
        visit(main)
    else:
        note("no type hierarchy from this server")

    ev("(setq fate-lsp-format-on-type t)")
    goto("println")
    keys("C-e RET")
    type_("String::new()")
    keys("RET")
    type_(".")                          # the answer is dropped when more is typed at once
    wait("a dot typed on a line of its own is indented by the server", lambda: "String::new()\n        ." in buffer())
    ev("(setq fate-lsp-format-on-type nil)")
    visit(other)
    keys("M-x fate-lsp-mode RET")
    time.sleep(2)
    command("fate-lsp-rename-file")
    prompt("Rename to")
    keys("C-a C-k %s RET" % spell(os.path.join(project, "src/renamed.rs")))
    wait("the file is renamed and the buffer follows", lambda: os.path.exists(os.path.join(project, "src/renamed.rs")) and not os.path.exists(other) and where().startswith("renamed.rs:"))
    visit(main)
    wait("what refers to it is changed", lambda: "mod renamed;" in buffer() and "crate::renamed::helper" in buffer())
    command("fate-lsp-verify")
    wait("core text equals the buffer at the end", lambda: "in sync" in messages())
    discard()


def servers_ready(what, seconds=120):
    wait(what, true("(live-ready)"), seconds)
    show(report(), ["server ", "root chosen by"])


def discard():
    """Drop the edits of the current buffer and close it; nothing is saved."""
    ev("(live-in (set-buffer-modified-p nil))")
    keys("C-x k RET")
    time.sleep(0.5)


def web(work):
    """TypeScript with ESLint, CSS and Python in the repository LIVE_WEB.
    With LIVE_WEB_TWO="eslint tsgo" (two servers the configuration lets format
    TypeScript), the formatter prompt is exercised too.
    LIVE_WEB_TS, LIVE_WEB_CSS and LIVE_WEB_PY are files in it, relative.
    Buffers are edited and never saved."""
    repo = os.environ["LIVE_WEB"]

    # ---- TypeScript: two servers on one buffer
    visit(os.path.join(repo, os.environ["LIVE_WEB_TS"]))
    this = where().split(":")[0]
    keys("M-x fate-lsp-mode RET")
    servers_ready("TypeScript server and ESLint ready")
    two = os.environ.get("LIVE_WEB_TWO", "").split()
    if two:
        # Two servers can format: asked once, remembered for the session
        # (an Emacs started with -Q cannot write a custom file).
        wait("report says no formatter is chosen", lambda: "formatter: not chosen yet" in report(), 30)
        mark = command("fate-lsp-format-buffer")
        answer("Format ", spell(two[0]))
        answer("Use %s for" % two[0], spell("all my projects"))
        wait("first format ran after the two prompts", lambda: "fate-lsp: format" in messages(mark))
        show(messages(mark), ["fate-lsp:"])
        mark = command("fate-lsp-format-buffer")
        wait("second format asks nothing", lambda: "fate-lsp: format" in messages(mark) and not string("(live-prompt)"))
        wait("report names the chosen formatter", lambda: "\nformatter: %s\n" % two[0] in report())
        command("fate-lsp-choose-formatter")
        answer("Format ", spell(two[1]))
        answer("Use %s for" % two[1], spell("all my projects"))
        wait("the choice can be changed", lambda: "\nformatter: %s\n" % two[1] in report())
        wait("nothing was written in the repository", lambda: not os.path.exists(os.path.join(repo, ".dir-locals.el")) and not os.path.exists(os.path.join(repo, ".fate-lsp.json")), 0)
        ev("(live-in (revert-buffer t t t))")
        time.sleep(2)
    goto("return useContext(", 3)
    wait("hover in ElDoc", lambda: "useContext" in eldoc(), 10)
    show(eldoc()[:200].replace("\n", " "))
    goto("import { isInternalName", 3)
    keys("M-.")
    wait("M-. goes to the definition in another file", lambda: not where().startswith(this + ":") and "isInternalName" in where())
    note("at " + where()[:100])
    keys("M-,")
    wait("M-, comes back", lambda: where().startswith(this + ":"))
    goto("const defaultSlaves", 3)
    keys("M-?")
    if string("(live-prompt)") or prompt("Find references", 3):
        keys("RET")
    if true("fate-lsp--peek")():
        keys("C-o")
    wait("M-? lists references", lambda: (string('(live-text "*xref*")') or "").count("defaultSlaves") >= 2)
    ev('(when (get-buffer "*xref*") (kill-buffer "*xref*"))')
    visit(os.path.join(repo, os.environ["LIVE_WEB_TS"]))
    command("imenu")
    if prompt("Index item"):
        wait("Imenu lists the file's symbols", lambda: "SimulatorMasterProvider" in (string("(live-choices)") or ""), 0)
        keys("C-g")
    command("fate-lsp-highlight-mode")
    goto("const defaultSlaves", 3)
    wait("occurrences highlighted", lambda: number("(live-overlays 'fate-lsp-highlight)") >= 2)

    goto("const defaultSlaves", 0)
    keys("C-e RET")
    type_("const liveUnused: number = 'x';")
    wait("the TypeScript server reports a type error while typing", lambda: "not assignable" in errors(), 10)
    wait("ESLint reports on the same line", lambda: "eslint" in errors().lower() and "liveUnused" in errors(), 10)
    show(errors(), ["liveUnused", "not assignable"])
    keys("C-a C-f C-f C-f C-f C-f C-f C-f C-f")
    # ---- what the ESLint adapter does
    choose_action("Show documentation")
    wait("ESLint's rule documentation is opened as a page", lambda: "eslint" in (string("live-url") or ""))
    show("page: %s" % string("live-url"))
    wait("the report names the adapter and ESLint's own status", lambda: "adapter: eslint" in report() and "says:" in report(), 10)
    show(report(), ["adapter:", "says:", "not handled", "eslint."])
    mark = command("fate-lsp/eslint.applyAllFixes")
    wait("fix all, the one ESLint command offered, runs", lambda: "fate-lsp: ran Fix all" in messages(mark))
    command("fate-lsp-code-actions")
    if prompt("Code action"):
        titles = string("(live-choices)") or ""
        show("actions offered: " + titles.replace("\n", " | "))
        wanted = [t for t in titles.split("\n") if "for this line" in t]
        wait("actions from ESLint are offered", lambda: bool(wanted), 0)
        keys((spell(wanted[0]) + " RET") if wanted else "C-g")
        wait("an ESLint action edits the buffer", lambda: "eslint-disable-next-line" in buffer())
    goto("const liveUnused", 0)
    keys("C-e RET")
    type_("const liveHook = useSim")
    wait("completion popup offers a symbol of this file", lambda: "useSimulatorMaster" in (string("(live-popup)") or ""))
    show("popup: " + (string("(live-popup)") or ""))
    keys("TAB")
    wait("TAB inserts it", lambda: "const liveHook = useSimulatorMaster" in buffer())
    type_("();")
    keys("RET")
    type_("isInternalName(")
    wait("signature help after typing (", lambda: "name: string" in eldoc())
    note("ElDoc shows: " + eldoc()[:150].replace("\n", " "))
    type_("'x');")
    goto("const compareSlaveType", 3)
    command("fate-lsp-rename")
    answer("Rename `compareSlaveType' to", "C-a C-k " + spell("compareKind"))
    wait("rename", lambda: "compareSlaveType" not in buffer() and buffer().count("compareKind") >= 2)
    mark = command("fate-lsp-verify")
    wait("core text equals the buffer", lambda: "in sync" in messages(mark))
    discard()

    web_css(work)
    web_python(work)


def web_css(work):
    """The CSS part of `web`; also a section of its own."""
    repo = os.environ["LIVE_WEB"]
    visit(os.path.join(repo, os.environ["LIVE_WEB_CSS"]))
    keys("M-x fate-lsp-mode RET")
    servers_ready("CSS server ready")
    goto("position: absolute", 12)
    wait("hover on a property", lambda: "position" in eldoc(), 10)
    goto("position: absolute;", 0)
    keys("RET")
    type_("colr: red;")
    wait("an unknown property is reported while typing", lambda: "colr" in errors() or "nknown" in errors(), 10)  # typos:ignore
    show(errors())
    keys("RET")
    type_("displ")
    wait("completion popup offers display", lambda: "display" in (string("(live-popup)") or ""))
    keys("TAB")
    wait("TAB inserts it", lambda: "\ndisplay" in buffer().replace("  ", ""))
    discard()



def web_python(work):
    """The Python part of `web` (two servers, and their commands); also a section of its own."""
    repo = os.environ["LIVE_WEB"]
    visit(os.path.join(repo, os.environ["LIVE_WEB_PY"]))
    keys("M-x fate-lsp-mode RET")
    servers_ready("Python servers ready")
    goto("from setuptools import setup", 2)
    wait("hover", lambda: "setup" in eldoc(), 10)
    keys("C-a")
    type_("import os")
    keys("RET")
    wait("Ruff reports the unused import while typing", lambda: "F401" in errors() or "unused" in errors().lower(), 10)
    show(errors(), ["os"])
    keys("C-p C-e")
    command("fate-lsp-code-actions")
    if prompt("Code action"):
        titles = string("(live-choices)") or ""
        show("actions offered: " + titles.replace("\n", " | "))
        wanted = [t for t in titles.split("\n") if "Remove unused import" in t]
        keys((spell(wanted[0]) + " RET") if wanted else "C-g")
        wait("a Ruff action removes the import", lambda: bool(wanted) and "import os\n" not in buffer())
    # ---- commands the servers offer
    show(report(), ["commands of", "rganize", "ruff."])
    keys("M-<")
    for line in ("import sys", "import os"):
        type_(line)
        keys("RET")
    command("fate-lsp-run-command")
    if prompt("Run command"):
        show("commands offered: " + (string("(live-choices)") or "").replace("\n", " | "))
        keys(spell("ruff.applyOrganizeImports") + " RET")
    sorted_ = lambda a, b: -1 < buffer().find("import %s\n" % a) < buffer().find("import %s\n" % b)
    wait("fate-lsp-run-command: Ruff's organize imports sorts them", lambda: sorted_("os", "sys"))
    keys("M-<")
    type_("import zlib")
    keys("RET")
    mark = command("fate-lsp/ruff.applyOrganizeImports")
    wait("the same command by its own name, M-x fate-lsp/ruff.applyOrganizeImports", lambda: sorted_("sys", "zlib"))
    show(messages(mark), ["fate-lsp"])
    command("fate-lsp/ruff.printDebugInformation")
    wait("text a command answers with is shown (Ruff's debug information)", lambda: len(string('(live-shown "debug")') or "") > 80, 10)
    show((string('(live-shown "debug")') or "")[:200])
    keys("C-x 1")
    mark = len(messages())
    ev('(live-in (condition-case err (fate-lsp-run-command "no.such") (error (message "%s" (error-message-string err)))))')
    wait("a command that is not offered says so at once", lambda: "no server offers the command" in messages(mark), 1)
    mark = command("fate-lsp-format-buffer")
    wait("format buffer answers without asking", lambda: "fate-lsp: format" in messages(mark) and not string("(live-prompt)"), 10)
    show(messages(mark), ["fate-lsp"])
    discard()


sections = sys.argv[1:] or ["rust"]
work = tempfile.mkdtemp(prefix="fate-live-")
env = dict(os.environ, LIVE_SERVER=name, XDG_CONFIG_HOME=os.path.join(work, "xdg"))
env.setdefault("LIVE_CONFIG", "")
if not env["LIVE_CONFIG"]:
    del env["LIVE_CONFIG"]
if os.environ.get("LIVE_WEB_TWO"):
    # ESLint offers formatting only when its "format" setting is on.
    write(os.path.join(work, "xdg/fate-lsp/settings.json"), '{"eslint.format.enable": true}\n')
emacs = subprocess.Popen(["emacs", "-Q", "-L", os.path.dirname(here), "-l", os.path.join(here, "live.el")], env=env, cwd=os.path.dirname(here))
try:
    wait("Emacs frame is up", true("t"), 30)
    note("Emacs %s, %s frame, popup: %s" % (ev("emacs-version"), ev("(framep (selected-frame))"), "Corfu" if true("(featurep 'corfu)")() else "none"))
    for section in sections:
        print("---- " + section, flush=True)
        globals()[section](work)
finally:
    emacs.kill()  # whatever state it is in: a prompt, a hang, a dead server
    emacs.wait(timeout=10)
    shutil.rmtree(work, ignore_errors=True)
    try:  # a killed Emacs leaves its server socket behind
        os.remove("/run/user/%d/emacs/%s" % (os.getuid(), name))
    except OSError:
        pass
print("%d failed" % failures)
sys.exit(min(failures, 1))
