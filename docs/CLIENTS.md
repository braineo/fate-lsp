# Features: VS Code and the Emacs clients of the benchmark

What each client of `bench/type_bench.py` does with the Language Server
Protocol, beside VS Code. For speed see the tables in [DESIGN.md](DESIGN.md);
for how fate-lsp differs from VS Code in what it does have, [VSCODE.md](VSCODE.md).

How this was made, on 2026-12-31: by reading each client's source for the
requests it sends and the capabilities it declares. Eglot is the one in
Emacs 31.1; lsp-mode, lsp-proxy and lsp-bridge are their main branches as
cloned that week. Only fate-lsp's column was exercised against servers. A
feature a client declares but that was not seen to work is still a "yes"
here, so the other columns may flatter.

The two booster setups of the benchmark (Eglot and lsp-mode with
emacs-lsp-booster) have the features of the client they wrap: the booster
only translates JSON outside Emacs.

"part" is explained under each table.

## Completion

|                                             | VS Code | fate-lsp     | lsp-bridge      | lsp-mode               | Eglot                  | lsp-proxy              |
| ------------------------------------------- | ------- | ------------ | --------------- | ---------------------- | ---------------------- | ---------------------- |
| Popup from the first character              | yes     | yes (Corfu)  | yes (acm)       | yes (Corfu or Company) | yes (Corfu or Company) | yes (Corfu or Company) |
| Snippets from servers                       | yes     | yes (Tempel) | yes (yasnippet) | yes (yasnippet)        | yes (yasnippet)        | yes (yasnippet)        |
| Documentation of a candidate                | yes     | yes          | yes             | yes                    | yes                    | yes                    |
| Auto-import on accept                       | yes     | yes          | yes             | yes                    | yes                    | yes                    |
| Commit characters                           | yes     | yes          | no              | no                     | no                     | no                     |
| Insert or replace the word after the cursor | yes     | yes          | no              | yes                    | part                   | yes                    |
| Candidates of several servers in one list   | yes     | yes          | yes             | yes                    | no                     | yes                    |
| Inline (ghost text) completion              | yes     | no           | part            | yes                    | no                     | part                   |

- Eglot declares insert/replace support and always inserts.
- lsp-bridge and lsp-proxy have ghost text from Copilot (lsp-bridge also
  Codeium), not from `textDocument/inlineCompletion` of any server.

## Reading code

|                                             | VS Code | fate-lsp | lsp-bridge | lsp-mode | Eglot     | lsp-proxy |
| ------------------------------------------- | ------- | -------- | ---------- | -------- | --------- | --------- |
| Hover documentation in a popup              | yes     | yes      | yes        | part     | no        | part      |
| Signature help                              | popup   | echo area or popup | echo area  | popup    | echo area | echo area |
| Definition, type definition, implementation | yes     | yes      | yes        | yes      | yes       | yes       |
| Declaration                                 | yes     | yes      | no         | yes      | yes       | yes       |
| References                                  | yes     | yes      | yes        | yes      | yes       | yes       |
| Peek (definition inline, without leaving)   | yes     | yes      | yes        | part     | no        | no        |
| Symbols of the file                         | yes     | yes      | yes        | yes      | yes       | yes       |
| Symbols of the workspace                    | yes     | yes      | yes        | yes      | yes       | yes       |
| Occurrences of the symbol at point          | yes     | yes      | yes        | yes      | yes       | yes       |
| Call hierarchy                              | yes     | yes      | yes        | part     | yes       | no        |
| Type hierarchy                              | yes     | no       | no         | part     | yes       | no        |
| Inlay hints                                 | yes     | yes      | yes        | yes      | yes       | yes       |
| Semantic highlighting                       | yes     | yes      | yes        | yes      | yes       | no        |
| Code lens                                   | yes     | no       | no         | yes      | no        | no        |
| Folding ranges                              | yes     | no       | no         | part     | no        | no        |
| Selection ranges (expand selection)         | yes     | no       | no         | yes      | no        | no        |
| Document links                              | yes     | no       | no         | yes      | no        | no        |
| Colours shown beside colour values          | yes     | no       | no         | yes      | no        | no        |
| Breadcrumb of the symbol at point           | yes     | yes      | no         | yes      | no        | no        |

- lsp-mode's hover popup and peek are in the separate package lsp-ui; its
  call and type hierarchies are in lsp-treemacs; folding needs lsp-origami.
  lsp-proxy shows hover in a buffer on request.
- fate-lsp, VS Code, lsp-mode and Eglot ask what changed in the semantic
  tokens when the server can say. typescript-language-server cannot, and
  rust-analyzer 1.100.1 sends all of them after an edit to a client with
  `refreshSupport`; clangd 22 sends only the changes.

## Changing code

|                                           | VS Code | fate-lsp | lsp-bridge | lsp-mode | Eglot | lsp-proxy |
| ----------------------------------------- | ------- | -------- | ---------- | -------- | ----- | --------- |
| Rename                                    | yes     | yes      | yes        | yes      | yes   | yes       |
| Rename checked with the server first      | yes     | yes      | yes        | yes      | yes   | no        |
| Rename with a preview of the changes      | yes     | no       | no         | no       | part  | no        |
| Code actions                              | yes     | yes      | yes        | yes      | yes   | yes       |
| Code actions resolved lazily              | yes     | yes      | no         | yes      | yes   | yes       |
| Hint that a quick fix exists at point     | yes     | yes      | no         | yes      | yes   | no        |
| Code actions on save (organise imports)   | yes     | yes      | no         | part     | no    | no        |
| Format the file                           | yes     | yes      | yes        | yes      | yes   | yes       |
| Format a region                           | yes     | yes      | yes        | yes      | yes   | no        |
| Format on save                            | yes     | yes      | no         | yes      | part  | part      |
| Format while typing                       | yes     | no       | no         | yes      | yes   | no        |
| Linked editing (both HTML tags at once)   | yes     | no       | no         | yes      | no    | no        |
| Edits that create, rename or delete files | yes     | yes      | yes        | yes      | yes   | yes       |
| Servers told when you rename a file       | yes     | no       | yes        | yes      | no    | no        |

- Eglot asks before applying an edit, showing it as a diff, when
  `eglot-confirm-server-edits` says so.
- Format on save in Eglot and lsp-proxy is a hook you add yourself; lsp-mode's
  actions on save exist for some servers through their own settings.

## Diagnostics

|                                          | VS Code       | fate-lsp            | lsp-bridge       | lsp-mode            | Eglot   | lsp-proxy           |
| ---------------------------------------- | ------------- | ------------------- | ---------------- | ------------------- | ------- | ------------------- |
| Pushed by the server                     | yes           | yes                 | yes              | yes                 | yes     | yes                 |
| Pulled by the client                     | yes           | yes                 | yes              | yes                 | yes     | yes                 |
| Of files that are not open               | yes           | part                | yes              | yes                 | part    | no                  |
| Unused code faded, deprecated struck out | yes           | yes                 | no               | yes                 | yes     | no                  |
| Held back while typing                   | yes           | yes                 | yes              | no                  | no      | yes                 |
| Shown through                            | its own panel | Flymake or Flycheck | its own overlays | Flymake or Flycheck | Flymake | Flycheck or Flymake |

- fate-lsp and Eglot keep what servers push for closed files and do not ask
  for workspace diagnostics.

## Servers and projects

|                                       | VS Code       | fate-lsp | lsp-bridge | lsp-mode    | Eglot          | lsp-proxy   |
| ------------------------------------- | ------------- | -------- | ---------- | ----------- | -------------- | ----------- |
| Several servers for one file          | yes           | yes      | yes        | yes         | no             | yes         |
| A feature taken from one server only  | yes           | yes      | part       | part        | no             | yes         |
| Monorepo roots chosen per server      | yes           | yes      | no         | part        | no             | yes         |
| Settings pulled by the server         | yes           | yes      | yes        | yes         | yes            | yes         |
| File watching                         | yes           | yes      | yes        | yes         | yes            | yes         |
| Progress of a loading server          | yes           | yes      | yes        | yes         | yes            | yes         |
| Questions from a server, with buttons | yes           | no       | no         | yes         | yes            | yes         |
| Server installed for you              | by extensions | no       | no         | many        | no             | no          |
| Server restarted after a crash        | yes           | yes      | no         | asks        | no             | yes         |
| Remote files                          | yes           | no       | yes        | yes (TRAMP) | yes (TRAMP)    | yes (TRAMP) |
| Debugger (DAP)                        | yes           | no       | no         | dap-mode    | dape, separate | no          |

- lsp-bridge pairs servers through "multiserver" files that say which of two
  answers what; lsp-mode has add-on servers with priorities.
- fate-lsp answers a server's question with no choice made.

## How Emacs is kept responsive

|                                          | fate-lsp             | lsp-bridge               | lsp-mode                 | Eglot                    | lsp-proxy    |
| ---------------------------------------- | -------------------- | ------------------------ | ------------------------ | ------------------------ | ------------ |
| Where server messages are parsed         | Rust process         | Python process           | Emacs (booster: outside) | Emacs (booster: outside) | Rust process |
| Where candidates are filtered and sorted | Rust process         | Python process           | Emacs                    | Emacs                    | Rust process |
| Completion blocks Emacs while it waits   | never                | never                    | until input arrives      | until input arrives      | never        |
| Other dependencies                       | one binary, posframe | Python with six packages | none                     | none                     | one binary   |

## What fate-lsp lacks that another Emacs client has

In the order they would be missed: code lens (lsp-mode), type hierarchy
(Eglot), buttons for a server's questions (lsp-mode,
Eglot, lsp-proxy), formatting while typing (lsp-mode, Eglot), telling servers
of renamed files (lsp-mode, lsp-bridge), remote files, folding and selection
ranges, document links, colours, linked editing and inline completion
(lsp-mode).

What it has that none of them do: commit characters, and code actions on
save for any server and any kind.
