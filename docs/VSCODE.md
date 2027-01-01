# fate-lsp compared with VS Code

VS Code is the reference client: servers are written and tested against it.
This page records where fate-lsp behaves the same, where it differs on
purpose, and what is still missing.

## Measured

`tools/vscode-compare/run.py` asks VS Code and fate-lsp the same questions
about one file and records the traffic of both. VS Code runs with a
throwaway profile, the rust-analyzer extension, and a probe extension that
calls VS Code's own `vscode.execute*Provider` commands. Both clients use the
same rust-analyzer binary.

Result on the lsp-proxy sources (`src/main_loop.rs`, VS Code 1.151,
rust-analyzer 1.102 nightly), one run:

| Question | Result |
|---|---|
| hover | same text; VS Code adds rust-analyzer's "Go to" command links |
| definition, type definition, implementation | same locations |
| references | same 2 locations |
| document symbols | same 28 symbols |
| workspace symbols | same 5 symbols |
| signature help | same label and active parameter |
| inlay hints (80 lines) | same 22 hints |
| rename | same edits |
| formatting | same (no edits needed) |
| completion of `self.edi` | same candidate; VS Code received 43 unfiltered items and filters in the editor, fate-lsp filters in the core |
| code actions | 3 against 4: VS Code folds two actions into one group through a rust-analyzer extension to the protocol |

Requests each client sent during that session:

| Method | VS Code | fate-lsp | Why |
|---|---|---|---|
| `textDocument/codeAction` | 10 | 1 | VS Code asks on every cursor move for the lightbulb; fate-lsp asks when you run the command |
| `textDocument/inlayHint` | 8 | 1 | fate-lsp asks for visible text when Emacs is idle |
| `textDocument/references` | 6 | 1 | probe polling, plus code lens resolution |
| `textDocument/documentSymbol` | 3 | 1 | outline and breadcrumbs; fate-lsp asks when Imenu is used |
| `textDocument/diagnostic` | 8 | 4 | both pull after edits and on refresh |
| `textDocument/prepareRename` | 1 | 0 | implemented since this run |
| `textDocument/semanticTokens/*` | 5 | 0 | implemented since this run |
| `textDocument/codeLens` | 5 | 0 | implemented since this run |
| `textDocument/foldingRange` | 4 | 0 | implemented since this run; asked for by the folding commands only |
| `workspace/didChangeConfiguration` | 12 | 1 | VS Code resends on every settings event |
| `$/cancelRequest` | 12-17 | 0 | nothing was typed during fate-lsp's run; edits cancel in-flight requests in both |

Not measured: the same comparison for TypeScript, ESLint, CSS or Python.
The VS Code extensions for those add client-side logic of their own.

## Same behaviour

| Area | Behaviour |
|---|---|
| Positions | UTF-8 when the server accepts it, UTF-16 otherwise |
| Sync | incremental or full as the server asks; `didSave`, also when registered later, with text when asked |
| Completion | request at the start of a word and on trigger characters, keep that request while the word is typed on and filter its answer, ask again when the list is incomplete, fuzzy match on `filterText`, order by match quality then `sortText`, resolve the selected item, apply additional edits (auto-import) after accepting, even when they arrive late |
| Diagnostics | pushed and pulled; stale versions dropped; pull again on `workspace/diagnostic/refresh` and on `ServerCancelled` |
| Several servers | hover, definitions, references, code actions, inlay hints and diagnostics are merged from all servers |
| Capabilities | static and dynamic registration both honoured; only what is implemented is advertised |
| Workspace edits | versioned edits refused when the document has moved on; file create, rename and delete applied in order; `workspace/applyEdit` answered with the real outcome |
| Watched files | servers that register watchers hear about files created, changed or deleted on disk, matched against their globs; version-control-ignored directories and `node_modules` are not watched |
| Rename | `prepareRename` first; the server's placeholder is the default name |
| Format on save | optional, with a timeout after which the file is saved unformatted (VS Code: 750 ms, the same default) |
| Save | `willSaveWaitUntil` edits are applied first, with the same timeout; the first server that has any is taken |
| Code lens | resolved when in view, kept while the text is the same, asked for again on `workspace/codeLens/refresh`; commands the editor must run itself (`editor.action.showReferences`, rust-analyzer's) are run by the core and its adapters |
| `window/showDocument` | a file is shown, a page is opened in the browser, and the server is told whether it was |
| Document highlight | occurrences of the symbol at point, when idle (`fate-lsp-highlight-mode`) |
| Code actions | literal actions, lazy `codeAction/resolve`, edit first and command second, disabled actions hidden |
| Server commands | the server's `executeCommandProvider` list, static and registered later, can be run by the user (`fate-lsp-run-command`); in VS Code each extension wraps its server's commands in Command Palette entries and builds their arguments in its own code, here a server definition names the argument shape |
| Server extensions | in VS Code each server ships an extension that runs its own code in the editor; here that code is an adapter in the core, limited to status, show text, open a page, go to a place, ask, and run a command line the user chose. Built: rust-analyzer (its own requests as commands, `experimental/serverStatus`) and ESLint (`workspace/configuration` per file, `eslint/openDoc`, `eslint/status`, `eslint/confirmESLintExecution` approved as for any server) |
| Editing while a format or a search for references runs | the request is cancelled and nothing comes of it (watched in VS Code 1.151.1 for a format; there moving point ends a search for references too, here only an edit does) |
| Errors | `RequestCancelled` and `ContentModified` are dropped silently |
| Restart | restarted after a crash; given up after 5 crashes in 3 minutes; not restarted when `initialize` fails |
| Exit | `shutdown`, then `exit`, then killed after 2 seconds |

## Different on purpose

| Area | VS Code | fate-lsp |
|---|---|---|
| Questions from a server (`window/showMessageRequest`) | a notification with buttons | a `completing-read` prompt, opened once Emacs has been idle for half a second and no other prompt is open; quitting it answers that nothing was chosen |
| Hover | on mouse hover | `fate-lsp-hover`: a popup at point, gone with the next command; through ElDoc as well with `fate-lsp-eldoc-hover` |
| Signature help | popup on trigger characters | one line in the echo area, through ElDoc, by default. With `fate-lsp-signature-popup`, a popup above the call as in VS Code; the server is not told which overload is being looked at |
| Diagnostics while typing | drawn as they arrive | held until typing pauses for `fate-lsp-diagnostics-delay`, so that text does not move where errors are drawn as lines of their own |
| Semantic highlighting | on; the whole file, then deltas and ranges | `fate-lsp-semantic-tokens-mode`; the lines in view and as many around them, asked for when typing pauses and when others are scrolled to; from a server without ranges the whole file, which the core keeps. While the text is newer than the tokens, changed lines keep the major mode's colours. Token types the mode already colours well (keywords, strings, comments, numbers) are left to it |
| Code actions | requested on every cursor move, a light bulb where there are any | requested by `fate-lsp-code-actions`. The mark in the fringe is for quick fixes only, asked for when Emacs is idle and only on a line with a diagnostic; none in a terminal |
| Code actions on save | `editor.codeActionsOnSave`, off by default | `fate-lsp-code-actions-on-save`, off by default; they run before the format, each waiting `fate-lsp-format-on-save-timeout` at most |
| Code lens | on | `fate-lsp-code-lens-mode`, off until turned on |
| Folding | marks in the margin, ranges kept current | commands only; ranges asked for when one is run |
| Links | underlined, followed by a click | followed by `fate-lsp-open-link`, not underlined |
| Format while typing | `editor.formatOnType`, off by default | `fate-lsp-format-on-type`, off by default |
| Renaming a file | from the explorer; asks before updating imports | `fate-lsp-rename-file`; the edits are made in buffers and left unsaved |
| Document symbols | kept current for the outline | requested when Imenu is used |
| Noisy servers | every `$/progress` and message reaches the UI thread | coalesced in the core; logs stay out of Emacs |
| Completion filtering | in the editor, on the full list | in the core; Emacs receives at most 100 ranked items |
| Completion order when a server gives many items one `sortText` | by label | shortest name first, so `documents` comes before `document_by_path` after typing `docu` |
| Formatter with several servers | asks which formatter and saves it as `editor.defaultFormatter` | asks once and saves it in the Emacs option `fate-lsp-formatters`, through Customize or the project's `.dir-locals.el`; reads `editor.defaultFormatter` when it names a server's extension. Formatters that are not language servers (Prettier) are out of scope |
| Rename with several servers | first rename provider that accepts | first server in `languages.toml` that offers it; use `except` to skip one |
| Server-specific protocol extensions | implemented by each extension | none; servers get plain LSP |
| Deleting files in a workspace edit | applied | asks first |
| Watched file changes | sent as they happen | batched for 200 ms |
| Settings | settings UI; user, workspace and folder `settings.json` | the same keys in JSON files, read only: a user file and `.vscode/settings.json`, answered per file. No extension translates its keys into the shape a server expects (ESLint needs that) |

## Missing

Ordered by how much a user would notice.

1. Colours beside colour values, linked editing, inline completion.
   `M-x fate-lsp-describe` lists these as not supported when a server
   offers them.
2. Diagnostics of the whole workspace, when a server has to be asked for them.
3. Completion: VS Code's scoring is approximated (first character must
   match; consecutive characters and word starts score higher), not copied.

Known limits of what exists: for directories created after start, only the
project root's `.gitignore` is consulted; buffers visiting files under a
renamed directory do not follow it; servers are asked and told about a rename
made with `fate-lsp-rename-file` only, not about one made in Dired or by a
server's own edit, and not about files created or deleted.

## Seen in a live Emacs session

`tests/live.py` drives a real frame with keys. What it showed that differs
from VS Code:

- Completing a function inserts its name only (`first.area`), because
  the suite runs without Tempel, so servers are told snippets are not
  supported; VS Code inserts `first.area()`, as fate-lsp does with Tempel.
- A hover asked while a server is still loading is answered "content
  modified". VS Code drops it, and its inlay hints go until the server asks
  for a refresh; the core retries both for 10 seconds. A hover that takes
  longer stays empty until point moves.
- rust-analyzer keeps the last value of a setting that is no longer sent.
  VS Code always sends every default, so removing a setting there takes
  effect at once; here it takes effect when the server restarts.
- Code lenses are resolved once and kept until the text changes or the server
  asks for a refresh, as in VS Code, Neovim and lsp-mode. rust-analyzer asks
  before it indexes, not after, so a count it gives while it indexes stays:
  once in 15 cold starts a struct with two implementations said "0
  implementations" until the next edit.
- ESLint returns an edit even when formatting changes nothing, so the echo
  area can say a file changed when the text is the same.
