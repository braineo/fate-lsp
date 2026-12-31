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
| Completion with fuzzy matching, snippets, documentation, auto-import | `completion-at-point-functions` (Corfu, Company, built-in) |
| Diagnostics, pushed and pulled | Flycheck or Flymake |
| Hover, signature help | ElDoc |
| Definition, references, workspace symbols | Xref (`M-.`, `M-?`, `xref-find-apropos`) |
| Implementation, type definition, declaration | `fate-lsp-find-implementation`, `-type-definition`, `-declaration` |
| Document symbols | Imenu |
| Rename, format, code actions | `fate-lsp-rename`, `fate-lsp-format-buffer`, `fate-lsp-format-region`, `fate-lsp-code-actions` |
| Inlay hints | `fate-lsp-inlay-hints-mode` |
| Occurrences of the symbol at point | `fate-lsp-highlight-mode` |
| Format on save | `fate-lsp-format-on-save` |
| Files changed outside Emacs | reported to servers automatically |

No keys are bound. [docs/VSCODE.md](docs/VSCODE.md) compares the behaviour
with VS Code and lists what is missing. Everything else is listed, per buffer, by `M-x fate-lsp-describe`
as "not implemented in fate-lsp yet". See [docs/DESIGN.md](docs/DESIGN.md).

## Install

```sh
cargo build --release
```

```elisp
(add-to-list 'load-path "/path/to/fate-lsp")
(require 'fate-lsp-mode)
(setq fate-lsp-server-path "/path/to/fate-lsp/target/release/fate-lsp")
(add-hook 'rust-ts-mode-hook #'fate-lsp-mode)
```

Completion candidates arrive asynchronously. With Corfu and `corfu-auto` the
popup is refreshed when they land; other frontends pick them up on the next
keystroke (see `fate-lsp-completion-ready-hook`).

## Configuration

Servers and languages are defined in [languages.toml](languages.toml). Point
`fate-lsp-config-file` at your own file to override entries by name:

```toml
[server.pyright]
command = "basedpyright-langserver"
args = ["--stdio"]

[[language]]
name = "python"
extensions = ["py", "pyi"]
roots = ["pyproject.toml"]
servers = ["pyright", { name = "ruff", only = ["diagnostics", "formatting"] }]
```

## Debugging

- `M-x fate-lsp-describe`: servers, their state, who provides each feature and
  why, and each server's recent log.
- `FATE_LSP_TRACE=1`: every message to and from every server on stderr
  (buffer ` *fate-lsp stderr*`).

## Settings

Server settings are JSON with the same keys VS Code uses, so a server's
documentation can be copied as it is:

    {
      "python.analysis.typeCheckingMode": "strict",
      "rust-analyzer.check.command": "clippy"
    }

They are merged per file, later layers winning:

1. `settings` in the server definition (`languages.toml`)
2. `~/.config/fate-lsp/settings.json`
3. `.vscode/settings.json`, from the project root down to the file (read, never written; comments allowed)
4. `.fate-lsp.json`, likewise
5. the Emacs variable `fate-lsp-settings`, for computed values; it can be set per directory

A package inside a repository can therefore have its own settings.
`M-x fate-lsp-describe` lists what each server is sent for the current file
and which layer each value came from. Saving a settings file from Emacs
tells the servers; after editing one elsewhere, run
`M-x fate-lsp-reload-settings`. Strings may use `${workspaceFolder}`.

### Choosing a formatter

One server formats a buffer. When several can and none is chosen,
`fate-lsp-format-buffer` (and format on save) asks once, then saves the
answer as `"fate-lsp.formatter.<language>": "<server>"` in `.fate-lsp.json`
of the project or in your user file, as you choose. `M-x
fate-lsp-choose-formatter` changes it. A project's
`editor.defaultFormatter` in `.vscode/settings.json` is honoured when a
server definition names that extension (`vscode-extension = "..."`); if it
names something that is not a language server here, such as Prettier,
formatting says so and does nothing. A settings file with comments is never
rewritten: you are shown the line to add.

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
cargo project and covers every feature against rust-analyzer; section `web`
does the same for TypeScript with ESLint, CSS and Python in a repository you
name, without saving anything there. See its docstring. Run it after every
change a person would see: batch tests have passed while the feature did
not work in a frame.
