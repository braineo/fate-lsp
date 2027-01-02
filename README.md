# fate-lsp

An LSP client for Emacs in which nothing on the keystroke path waits for a
language server.

- **Core** (`src/`, Rust): owns the servers, the document text, capability
  tracking, routing between several servers per language, and all filtering
  and coalescing of server output.
- **Client** (`fate-lsp-mode.el`): reports buffer events, renders results
  through standard Emacs interfaces (`completion-at-point-functions`,
  Flycheck or Flymake).

Status: early, usable. With several servers per language:

| Feature | Emacs interface |
|---|---|
| Completion with fuzzy matching, snippets, documentation, auto-import | `completion-at-point-functions` (Corfu, built-in) |
| Diagnostics, pushed and pulled | Flycheck or Flymake; shown once typing pauses (`fate-lsp-diagnostics-delay`) |
| Documentation of the thing at point | `fate-lsp-hover`: a popup at point, drawn with [posframe](https://github.com/tumashu/posframe); a window in a terminal |
| Signature help | one line in the echo area (ElDoc) with the parameter being typed highlighted. With `fate-lsp-signature-popup`: a popup above the call, opened by `(` or `,`, with the parameter's and the function's documentation; `M-n`/`M-p` go through overloads while it is shown |
| Who calls a function, what it calls | `fate-lsp-incoming-calls`, `fate-lsp-outgoing-calls`: a tree in a side window, each function over the lines that call. `TAB` unfolds a function to its own callers, `SPC` shows a line, `RET` goes there, `t` turns callers into callees |
| What a type derives from, what derives from it | `fate-lsp-supertypes`, `fate-lsp-subtypes`: the same tree |
| Definition, references, workspace symbols | Xref (`M-.`, `M-?`, `xref-find-apropos`) |
| Peek: references, and definitions when there are several, in a panel under the line of point, with the source around the chosen place | `fate-lsp-peek`, on. `M-n`/`M-p` choose, `RET` goes there, `M-RET` in another window, `C-o` hands the places to `xref-show-xrefs-function`, any other key closes |
| Implementation, type definition, declaration | `fate-lsp-find-implementation`, `-type-definition`, `-declaration` |
| All of it by key | `fate-lsp-menu`, a transient: go to, change, look. What no server of the buffer provides is greyed out. Bind it to a key of your choice |
| Document symbols | Imenu; `fate-lsp-symbol-trail` for a breadcrumb |
| Rename, format, code actions | `fate-lsp-rename`, `fate-lsp-format-buffer`, `fate-lsp-format-region`, `fate-lsp-code-actions` |
| Inlay hints | `fate-lsp-inlay-hints-mode` |
| Code lens: references, implementations, "Run Test" above a definition | `fate-lsp-code-lens-mode`; a click runs one, or `fate-lsp-run-code-lens` for those of the line |
| Folding | `fate-lsp-fold-toggle`, `fate-lsp-fold-all`, `fate-lsp-unfold-all` |
| Select the expression at point, then what is around it | `fate-lsp-expand-selection`, `fate-lsp-shrink-selection` |
| Links in the text | `fate-lsp-open-link` |
| Semantic highlighting | `fate-lsp-semantic-tokens-mode`; faces in `fate-lsp-semantic-token-faces` |
| Unused code faded, deprecated code struck out | drawn with the diagnostics (`fate-lsp-unnecessary`, `fate-lsp-deprecated` faces) |
| Occurrences of the symbol at point | `fate-lsp-highlight-mode` |
| Format on save | `fate-lsp-format-on-save` |
| Format while typing | `fate-lsp-format-on-type`, off |
| Rename the file, with the imports that name it | `fate-lsp-rename-file` |
| Edits a server wants made before a save | made when a server offers them, within `fate-lsp-format-on-save-timeout` |
| Code actions on save (organise imports, fix all) | `fate-lsp-code-actions-on-save`, a list of kinds such as `("source.organizeImports")` |
| A mark in the fringe where the line of point has a quick fix | `fate-lsp-quick-fix-hint`, on |
| Files changed outside Emacs | reported to servers automatically |

No keys are bound, except `M-n` and `M-p` while a signature popup with
several overloads is shown. [docs/VSCODE.md](docs/VSCODE.md) compares the behaviour
with VS Code and lists what is missing. Everything else is listed, per buffer, by `M-x fate-lsp-describe`
as "offered, not supported". See [docs/DESIGN.md](docs/DESIGN.md). [docs/CLIENTS.md](docs/CLIENTS.md) lists the features of VS Code,
fate-lsp, lsp-bridge, lsp-mode, Eglot and lsp-proxy side by side.

## Install

```elisp
(use-package fate-lsp-mode
  :vc (:url "https://github.com/braineo/fate-lsp")
  :hook (after-init . global-fate-lsp-mode))
```

`global-fate-lsp-mode` turns `fate-lsp-mode` on in every local file whose
extension has a server configured, built in or in your own file (see
"Configuration"); `servers = []` leaves a language out. To choose by major
mode instead, put `fate-lsp-mode` on the hooks of those modes.

Needs Emacs 31.1. posframe is installed with it. Documentation is rendered
by the built-in `markdown-ts-mode`, which needs the `markdown` and
`markdown-inline` tree-sitter grammars; without them it is shown as written.
Snippets from servers (a call with its arguments as fields, a `for` loop)
are expanded with [Tempel](https://github.com/minad/tempel) when it is
installed; without it servers are asked for plain text. Tempel moves between
fields with `M-}` and `M-{`; bind `TAB` in `tempel-map` to have it as in
VS Code.

The core is a Rust program. The first time the mode starts it offers to
download the prebuilt one for your system from the GitHub release (Linux
and macOS, x86_64 and aarch64), checked against its published checksum;
`M-x fate-lsp-download-program` does the same. To build it yourself, run
`cargo build --release` in the package directory, or set
`fate-lsp-program` to any build.

Completion candidates arrive asynchronously. With Corfu (`corfu-auto`) the
popup is refreshed when they land; other frontends pick them up
on the next keystroke (see `fate-lsp-completion-ready-hook`). After a
character the server names (a dot, say) candidates are offered before any
letter is typed. A character the server names for a candidate
(`fate-lsp-commit-characters`) accepts it and is then typed. Accepting keeps
the rest of the word after point unless `fate-lsp-completion-replace` is set.

## Configuration

Servers and languages are defined in [languages.toml](languages.toml). Point
`fate-lsp-config-file` at your own file to change them or add to them:

```toml
[server.pyright]
command = "basedpyright-langserver"

[server.rust-analyzer.settings.rust-analyzer]
check = { command = "clippy" }

[[language]]
name = "python"
servers = ["pyright", { name = "ruff", only = ["diagnostics", "formatting"] }]
```

An entry with the name of a built-in one is merged into it: what you leave
out stays as built in, here the arguments and roots of pyright, and settings
are merged key by key. A list, such as `args`, `roots` or `servers`, is
replaced whole; `args = []` is none. A new server needs a `command`, a new
language its `extensions` and `servers`.

Servers are not installed for you: the `command` of each has to be on your
`PATH`. Python uses [ty](https://docs.astral.sh/ty/) and Ruff; TypeScript and
JavaScript use `tsc`, which is a language server from TypeScript 7 on, and
ESLint. Two more are defined and not used until a language names them:
`pyright`, as above, and `typescript-language-server`, for earlier versions of
TypeScript. Name it in each of `typescript`, `typescriptreact`, `javascript`
and `javascriptreact` that you use:

```toml
[[language]]
name = "typescript"
servers = ["typescript-language-server", { name = "eslint", only = ["diagnostics", "code-action"] }]
```

## Debugging

- The mode line says `LSP`: green when every server is ready, `LSP…` or
  `LSP 42%` while one starts or loads, `LSP!` when one has a problem or has
  exited, grey without a server. The tooltip lists the servers; a click runs
  `fate-lsp-describe`.
- `M-x fate-lsp-describe`: servers, their state, who provides each feature and
  why, and each server's recent log.
- `FATE_LSP_TRACE=1`: every message to and from every server on stderr
  (buffer ` *fate-lsp stderr*`).

## Project roots

Each server has its own project root, found per file:

1. Nothing above the repository is looked at. The repository is the nearest
   directory upward that holds `.git`, as a directory or a file, so a
   submodule is its own repository.
2. A root pinned in `.dir-locals.el` that contains the file wins (below).
3. Otherwise the server's marker files (`roots = [...]` in its definition)
   are searched from the file up to the repository root, and the nearest
   directory that has one is the root, or the outermost with
   `root = "outermost"`.
4. With no marker, the root is the repository root.
5. A server with `requires-root = true` does not start without its marker.

Outside any repository the nearest marker is used, else the file's own
directory. One server process runs per server and root. `M-x
fate-lsp-describe` shows each server's root and what chose it; nothing is
ever asked.

| Server | Markers | Which |
|---|---|---|
| rust-analyzer | `Cargo.toml` | outermost |
| pyright, ruff | `pyproject.toml`, `pyrightconfig.json`, `setup.py` | nearest |
| gopls | `go.work`, `go.mod` | nearest |
| ty | `ty.toml`, `pyproject.toml`, `setup.py` | nearest |
| typescript-language-server, tsc, eslint | `package.json` | outermost |
| graphql | a GraphQL config (`.graphqlrc*`, `graphql.config.*`) | nearest, required |
| clangd, css | none | repository root |

To override, set these in the repository's `.dir-locals.el`, with paths
relative to the repository root:

    ((nil . ((fate-lsp-roots . ("services/api"))
             (fate-lsp-server-roots . (("gopls" . "go"))))))

`fate-lsp-roots` are roots for every server; `fate-lsp-server-roots` names
one server and wins for it. Both are read when a buffer is opened.

## Server commands

Servers offer commands of their own (organize imports, restart, print debug
information). The ones on offer in a buffer are listed by `M-x
fate-lsp-describe` and can be run three ways:

- `M-x fate-lsp-run-command` chooses one from the list.
- Each is a command of its own, `M-x fate-lsp/ID`, for example
  `M-x fate-lsp/ruff.applyOrganizeImports`.
- `(fate-lsp-command "ID")` returns a command to bind to a key:

      (keymap-set fate-lsp-mode-map "C-c o"
                  (fate-lsp-command "ruff.applyOrganizeImports"))

A command that is not offered in the buffer says so at once, and one the
server never answers says so after `fate-lsp-sync-timeout` seconds.

A server only names its commands; what arguments each takes is not part of
the protocol. A server definition can say, and give a title for the list:

```toml
[server.ruff.commands]
"ruff.applyOrganizeImports" = { title = "Organize imports", arguments = "document" }
```

`arguments` is `none` (the default), `uri`, `path` (the file name),
`document` (`{uri, version}`) or `text-document` (`{textDocument: {uri}}`).
Text a command answers with is shown in a buffer. A command that is not described is sent with
no arguments; servers differ in what they do then (Ruff answers and does
nothing).

## Server adapters

Some servers need code beyond the protocol: requests of their own, settings
computed per file, status notifications. That code is an adapter in the core
([src/adapter.rs](src/adapter.rs), one file per server in `src/adapter/`),
chosen by name in the server definition, never by the server's name:

```toml
[server.my-eslint-fork]
adapter = "eslint"
command = "..."
```

| Adapter | What it adds |
|---|---|
| `rust-analyzer` | code lenses that run a test or binary and list implementations; commands: run a test or binary at point (chosen from a prompt, run with `compile`), expand macro, open documentation, parent module, open Cargo.toml, status, reload workspace, rebuild proc macros; the server's health in the mode line |
| `eslint` | the settings object the VS Code extension sends, built from the same `eslint.*` keys (`eslint.format.enable`, `eslint.run`, `eslint.workingDirectories` and the rest), per file; "Show documentation" opens the rule's page; the server's status; only "fix all" is offered as a command |

An adapter can only ask Emacs for six things: show a server's status (`LSP!`
in the mode line, with the text in its tooltip), show text in a
buffer, open a page, go to a place, ask the user to choose, and run a
command line in a compilation buffer. A command line is only ever run as a
choice the user made: from a prompt, or by running a code lens or code action. Adding a server adds no Elisp.

What the adapters and the built-in definitions say about each server was
checked against that server's VS Code extension or its own source, not
written from memory; the comments name the version.

A server without an adapter still gets every standard feature. Requests and
notifications that nothing handles are answered "method not found" or
dropped, and `M-x fate-lsp-describe` lists them, so it is visible what an
adapter would have to handle.

## Settings

Server settings are JSON with the same keys VS Code uses, so a server's
documentation can be copied as it is:

    {
      "python.analysis.typeCheckingMode": "strict",
      "rust-analyzer.check.command": "clippy"
    }

They are merged per file, later layers winning:

1. `settings` in the server definition (`languages.toml`)
2. `~/.config/fate-lsp/settings.json`, for all your projects
3. `.vscode/settings.json`, from the repository root down to the file (comments allowed)

fate-lsp only reads these files. A package inside a repository can have its
own `.vscode/settings.json`. `M-x fate-lsp-describe` lists what each server
is sent for the current file and which layer each value came from. Saving a
settings file from Emacs tells the servers, and so does a change to
`.vscode/settings.json` made elsewhere; after editing the user file outside
Emacs, run `M-x fate-lsp-reload-settings`. Strings may use
`${workspaceFolder}`.

### Choosing a formatter

One server formats a buffer. When several can and none is chosen,
`fate-lsp-format-buffer` (and format on save) asks once and saves the answer
in the Emacs option `fate-lsp-formatters` (major mode to server name): with
Customize for all your projects, or in the project's `.dir-locals.el`, as
you choose. `M-x fate-lsp-choose-formatter` changes it. Without a choice, a
project's `editor.defaultFormatter` in `.vscode/settings.json` is used when
a server definition names that extension (`vscode-extension = "..."`); one
that names something that is not a language server here, such as Prettier,
is ignored.

## Working on fate-lsp

Needs a nightly Rust toolchain (edition 2024 and a few recent library
functions), Emacs 31.1 or later, and Python 3. `make` formats, lints
(clippy with warnings as errors, and `typos`) and runs the tests below.
[docs/DESIGN.md](docs/DESIGN.md) explains the structure, says what is built
and what is not, and ends with the order of the next work.

To release, on `master`, with [cargo-release](https://github.com/crate-ci/cargo-release)
(`cargo install cargo-release`): `cargo release minor` shows what would
change, and `cargo release minor --execute` sets the version in `Cargo.toml`
and fate-lsp-mode.el, commits, and pushes the commit with its tag `vX.Y.Z`.
Nothing is published when a version differs from the tag, and nothing goes to
crates.io. If it stops before the commit, undo its changes before the next try.
The release workflow builds the core for each system and publishes it with
its checksums. Do this whenever the messages between Emacs and the core
change, so that a downloaded core always matches its Lisp.

Two rules that are not in the code:

- What is encoded about a server (ids, argument shapes, request names,
  settings) is checked against its VS Code extension, its source or live
  traffic, never written from memory.
- A change a person would see is run in a real Emacs frame with
  `tests/live.py` before it is called done.

## Tests

    ./tests/run.sh

runs the Rust unit tests, the core against a fake language server
(`tests/core_test.py`) and the Emacs client against the same fake server
(`tests/emacs-fake.el`, `tests/file-ops.el`). None of them needs a real
language server. `tests/e2e-rust.el` runs every feature against
rust-analyzer on a project you point it at, and
`tools/vscode-compare/run.py` compares answers with VS Code.

`tests/live.py` drives a real Emacs frame from outside, through emacsclient:
commands are run by their keys, text is typed key by key, prompts are
answered with keys, and real servers answer. Section `rust` creates a small
cargo project and covers most features against rust-analyzer; `structure`
does so for code lens, folding, selection and file renames; section `web`
does the same for TypeScript with ESLint, CSS and Python in a repository you
name, without saving anything there. See its docstring. Run it after every
change a person would see: batch tests have passed while the feature did
not work in a frame.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
