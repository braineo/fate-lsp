# Features: VS Code and the Emacs clients of the benchmark

What each client of `bench/type_bench.py` does with the Language Server
Protocol, beside VS Code. For speed see the tables in [DESIGN.md](DESIGN.md);
for how fate-lsp differs from VS Code in what it does have, [VSCODE.md](VSCODE.md).

How this was made, on 2026-12-31: by reading each client's source for the
requests it sends and the capabilities it declares. Eglot is the one in
Emacs 31.1; lsp-mode, lsp-proxy and lsp-bridge are their main branches as
cloned that week, as is vowls (`c31446e`, read on 2027-01-01). Only fate-lsp's column was exercised against servers. A
feature a client declares but that was not seen to work is still a "yes"
here, so the other columns may flatter.

The two booster setups of the benchmark (Eglot and lsp-mode with
emacs-lsp-booster) have the features of the client they wrap: the booster
only translates JSON outside Emacs.

"part" is explained under each table.

## Completion

|                                             | VS Code | fate-lsp     | lsp-bridge      | lsp-mode               | Eglot                  | lsp-proxy              | vowls           |
| ------------------------------------------- | ------- | ------------ | --------------- | ---------------------- | ---------------------- | ---------------------- | --------------- |
| Popup from the first character              | yes     | yes (Corfu)  | yes (acm)       | yes (Corfu or Company) | yes (Corfu or Company) | yes (Corfu or Company) | yes (Corfu)     |
| Snippets from servers                       | yes     | yes (Tempel) | yes (yasnippet) | yes (yasnippet)        | yes (yasnippet)        | yes (yasnippet)        | yes (yasnippet) |
| Documentation of a candidate                | yes     | yes          | yes             | yes                    | yes                    | yes                    | yes             |
| Auto-import on accept                       | yes     | yes          | yes             | yes                    | yes                    | yes                    | yes             |
| Commit characters                           | yes     | yes          | no              | no                     | no                     | no                     | no              |
| Insert or replace the word after the cursor | yes     | yes          | no              | yes                    | part                   | yes                    | no              |
| Candidates of several servers in one list   | yes     | yes          | yes             | yes                    | no                     | yes                    | yes             |
| Inline (ghost text) completion              | yes     | no           | part            | yes                    | no                     | part                   | no              |

- Eglot declares insert/replace support and always inserts.
- lsp-bridge and lsp-proxy have ghost text from Copilot (lsp-bridge also
  Codeium), not from `textDocument/inlineCompletion` of any server.

## Reading code

|                                             | VS Code | fate-lsp | lsp-bridge | lsp-mode | Eglot     | lsp-proxy | vowls           |
| ------------------------------------------- | ------- | -------- | ---------- | -------- | --------- | --------- | --------------- |
| Hover documentation in a popup              | yes     | yes      | yes        | part     | no        | part      | no              |
| Signature help                              | popup   | echo area or popup | echo area  | popup    | echo area | echo area | echo area       |
| Definition, type definition, implementation | yes     | yes      | yes        | yes      | yes       | yes       | yes             |
| Declaration                                 | yes     | yes      | no         | yes      | yes       | yes       | yes             |
| References                                  | yes     | yes      | yes        | yes      | yes       | yes       | yes             |
| Peek (definition inline, without leaving)   | yes     | yes      | yes        | part     | no        | no        | no              |
| Symbols of the file                         | yes     | yes      | yes        | yes      | yes       | yes       | yes             |
| Symbols of the workspace                    | yes     | yes      | yes        | yes      | yes       | yes       | yes             |
| Occurrences of the symbol at point          | yes     | yes      | yes        | yes      | yes       | yes       | part            |
| Call hierarchy                              | yes     | yes      | yes        | part     | yes       | no        | yes             |
| Type hierarchy                              | yes     | yes      | no         | part     | yes       | no        | yes             |
| Inlay hints                                 | yes     | yes      | yes        | yes      | yes       | yes       | yes             |
| Semantic highlighting                       | yes     | yes      | yes        | yes      | yes       | no        | yes             |
| Code lens                                   | yes     | yes      | no         | yes      | no        | no        | part            |
| Folding ranges                              | yes     | yes      | no         | part     | no        | no        | no              |
| Selection ranges (expand selection)         | yes     | yes      | no         | yes      | no        | no        | no              |
| Document links                              | yes     | yes      | no         | yes      | no        | no        | part            |
| Colours shown beside colour values          | yes     | no       | no         | yes      | no        | no        | no              |
| Breadcrumb of the symbol at point           | yes     | yes      | no         | yes      | no        | no        | no              |

- lsp-mode's hover popup and peek are in the separate package lsp-ui; its
  call and type hierarchies are in lsp-treemacs; folding needs lsp-origami.
  lsp-proxy shows hover in a buffer on request.
- vowls offers code lenses and links as a list to choose from, not in the
  text, and highlights occurrences when a command is run.
- fate-lsp's semantic highlighting asks for the lines in view where the
  server can give them, and for the whole file otherwise; VS Code, lsp-mode
  and Eglot also use deltas.

## Changing code

|                                           | VS Code | fate-lsp | lsp-bridge | lsp-mode | Eglot | lsp-proxy | vowls           |
| ----------------------------------------- | ------- | -------- | ---------- | -------- | ----- | --------- | --------------- |
| Rename                                    | yes     | yes      | yes        | yes      | yes   | yes       | yes             |
| Rename checked with the server first      | yes     | yes      | yes        | yes      | yes   | no        | yes             |
| Rename with a preview of the changes      | yes     | no       | no         | no       | part  | no        | no              |
| Code actions                              | yes     | yes      | yes        | yes      | yes   | yes       | yes             |
| Code actions resolved lazily              | yes     | yes      | no         | yes      | yes   | yes       | yes             |
| Hint that a quick fix exists at point     | yes     | yes      | no         | yes      | yes   | no        | no              |
| Code actions on save (organise imports)   | yes     | yes      | no         | part     | no    | no        | no              |
| Format the file                           | yes     | yes      | yes        | yes      | yes   | yes       | yes             |
| Format a region                           | yes     | yes      | yes        | yes      | yes   | no        | yes             |
| Format on save                            | yes     | yes      | no         | yes      | part  | part      | yes             |
| Format while typing                       | yes     | yes      | no         | yes      | yes   | no        | yes             |
| Linked editing (both HTML tags at once)   | yes     | no       | no         | yes      | no    | no        | no              |
| Edits that create, rename or delete files | yes     | yes      | yes        | yes      | yes   | yes       | no              |
| Servers told when you rename a file       | yes     | yes      | yes        | yes      | no    | no        | no              |

- fate-lsp tells servers of files renamed with `fate-lsp-rename-file`, not
  of those renamed in Dired.
- vowls refuses an edit that creates, renames or deletes files. A format or
  a search for references goes on while you type: it asks again, or moves the
  answer along with the text. The others that do not block, fate-lsp and
  VS Code, drop it at the next edit.
- Eglot asks before applying an edit, showing it as a diff, when
  `eglot-confirm-server-edits` says so.
- Format on save in Eglot and lsp-proxy is a hook you add yourself; lsp-mode's
  actions on save exist for some servers through their own settings.

## Diagnostics

|                                          | VS Code       | fate-lsp            | lsp-bridge       | lsp-mode            | Eglot   | lsp-proxy           | vowls           |
| ---------------------------------------- | ------------- | ------------------- | ---------------- | ------------------- | ------- | ------------------- | --------------- |
| Pushed by the server                     | yes           | yes                 | yes              | yes                 | yes     | yes                 | yes             |
| Pulled by the client                     | yes           | yes                 | yes              | yes                 | yes     | yes                 | yes             |
| Of files that are not open               | yes           | part                | yes              | yes                 | part    | no                  | no              |
| Unused code faded, deprecated struck out | yes           | yes                 | no               | yes                 | yes     | no                  | no              |
| Held back while typing                   | yes           | yes                 | yes              | no                  | no      | yes                 | no              |
| Shown through                            | its own panel | Flymake or Flycheck | its own overlays | Flymake or Flycheck | Flymake | Flycheck or Flymake | Flymake         |

- fate-lsp and Eglot keep what servers push for closed files and do not ask
  for workspace diagnostics.

## Servers and projects

|                                       | VS Code       | fate-lsp | lsp-bridge | lsp-mode    | Eglot          | lsp-proxy   | vowls           |
| ------------------------------------- | ------------- | -------- | ---------- | ----------- | -------------- | ----------- | --------------- |
| Several servers for one file          | yes           | yes      | yes        | yes         | no             | yes         | yes             |
| A feature taken from one server only  | yes           | yes      | part       | part        | no             | yes         | yes             |
| Monorepo roots chosen per server      | yes           | yes      | no         | part        | no             | yes         | no              |
| Settings pulled by the server         | yes           | yes      | yes        | yes         | yes            | yes         | yes             |
| File watching                         | yes           | yes      | yes        | yes         | yes            | yes         | yes             |
| Progress of a loading server          | yes           | yes      | yes        | yes         | yes            | yes         | yes             |
| Questions from a server, with buttons | yes           | yes      | no         | yes         | yes            | yes         | no              |
| Server installed for you              | by extensions | no       | no         | many        | no             | no          | no              |
| Server restarted after a crash        | yes           | yes      | no         | asks        | no             | yes         | yes             |
| Remote files                          | yes           | no       | yes        | yes (TRAMP) | yes (TRAMP)    | yes (TRAMP) | yes (TRAMP)     |
| Debugger (DAP)                        | yes           | no       | no         | dap-mode    | dape, separate | no          | no              |

- lsp-bridge pairs servers through "multiserver" files that say which of two
  answers what; lsp-mode has add-on servers with priorities.
- fate-lsp asks a server's question in the minibuffer once Emacs is idle.

## How Emacs is kept responsive

|                                          | fate-lsp             | lsp-bridge               | lsp-mode                 | Eglot                    | lsp-proxy    | vowls           |
| ---------------------------------------- | -------------------- | ------------------------ | ------------------------ | ------------------------ | ------------ | --------------- |
| Where server messages are parsed         | Rust process         | Python process           | Emacs (booster: outside) | Emacs (booster: outside) | Rust process | Emacs           |
| Where candidates are filtered and sorted | Rust process         | Python process           | Emacs                    | Emacs                    | Rust process | Emacs           |
| Completion blocks Emacs while it waits   | never                | never                    | until input arrives      | until input arrives      | never        | never           |
| Other dependencies                       | one binary, posframe | Python with six packages | none                     | none                     | one binary   | vow.el          |

## What fate-lsp lacks that another Emacs client has

In the order they would be missed: remote files (lsp-mode, Eglot, lsp-bridge,
lsp-proxy, vowls), colours, linked editing and inline completion (lsp-mode).

What it has that none of them do: commit characters, and code actions on
save for any server and any kind.
