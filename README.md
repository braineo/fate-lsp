# fate-lsp

An LSP client for Emacs in which nothing on the keystroke path waits for a
language server.

- **Core** (`src/`, Rust): owns the servers, the document text, capability
  tracking, routing between several servers per language, and all filtering
  and coalescing of server output.
- **Client** (`fate-lsp-mode.el`): reports buffer events, renders results
  through standard Emacs interfaces (`completion-at-point-functions`,
  Flycheck or Flymake).

Status: early. Completion (with snippets when yasnippet is installed) and
diagnostics (pushed and pulled) work, with several servers per language. Everything else is listed, per buffer, by `M-x fate-lsp-describe`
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
