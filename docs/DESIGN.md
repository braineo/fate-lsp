# Design

## Goals

1. **Typing never waits.** No keystroke triggers a synchronous request, and
   no burst of server output can occupy Emacs for long.
2. **Completion is on time.** Requests go out immediately; stale ones are
   cancelled, never queued behind a timer.
3. **Capabilities are explicit.** For every buffer you can see which server
   provides which feature, whether that was declared statically or registered
   dynamically, what the configuration disabled, and what fate-lsp itself
   does not implement yet. Commands for a feature nobody provides say so
   instead of timing out.
4. **Several servers per language is the normal case.** One server is a list
   of one; there is no separate code path.
5. **Standard Emacs interfaces first**: capf, Flycheck/Flymake, then xref,
   eldoc, imenu.

## Shape

```
Emacs  <--- one JSON object per line, stdio --->  core  <--- LSP --->  servers
```

The core is a single actor (`session.rs`). It owns all state and handles one
event at a time; servers and Emacs reach it only through a channel. I/O and
JSON parsing happen in per-server tasks, so a chatty server costs the actor
only the handling of already-parsed messages.

| Module          | Responsibility                                                       |
| --------------- | -------------------------------------------------------------------- |
| `wire.rs`       | The Emacs protocol. Small and editor-shaped, not raw LSP.            |
| `server.rs`     | One server process: framing, request ids, lifecycle. No policy.      |
| `caps.rs`       | Capability registry: static capabilities plus dynamic registrations. |
| `document.rs`   | Text (rope), versions, position conversion.                          |
| `completion.rs` | Convert, filter, sort, merge and bound completion results.           |
| `session.rs`    | The state of the actor, routing of events, what Emacs is sent and when. |
| `session/*.rs`  | The rest of the actor, one file per part of LSP: `lifecycle`, `text_document_sync`, `diagnostics`, `completion`, `code_action`, `window`, …; `messages` takes what servers send, `describe` is the report. |
| `session/language_features.rs` | The requests sent for the user: method, params and result of each. |
| `session/requests.rs` | What holds for all of those: providers, cancelling, retrying, responses. |
| `results.rs`    | LSP results to editor-shaped values: locations, edits, symbols.      |
| `config.rs`     | Servers, languages, per-language feature filters.                    |

Server-specific behaviour does not belong in any of these. It goes in an
adapter; see Server quirks.

## Rules

- **Emacs sends notifications only.** A request for results (`complete`) is
  answered later by a message carrying the request id and the buffer version;
  Emacs drops answers whose id or version is no longer current.
- **Positions are (line, UTF-8 byte column).** Emacs gets these from
  `position-bytes` for free. The core negotiates UTF-8 with each server and
  converts to UTF-16 for those that refuse.
- **The core holds the text.** Incremental or full sync per server is the
  core's business. If Emacs cannot describe an edit exactly, it resends the
  whole buffer rather than risk drift.
- **Everything bound for Emacs is bounded.** Completion lists are filtered,
  sorted and truncated in the core. Server logs never leave the core unless
  asked for.
- **Server quirks are data where possible, an adapter otherwise.** Settings
  in `languages.toml` take `${root}`, `${rootUri}`, `${rootName}` and
  `${null}`. That covers ESLint in a single-root project and nothing more.
- **Diagnostics are pulled after a pause.** For servers that only answer
  `textDocument/diagnostic`, the core asks 200 ms after the last edit and
  cancels requests for text that has since changed.
- **One request shape.** Emacs sends `request {kind, position, args}`; the
  core picks the servers, merges or chooses by kind, converts positions and
  answers once with a `result`. An edit cancels the requests that were
  computed for the old text. Commands that must hand a value back to Emacs
  (definitions, Imenu, the code action menu) wait for that result, with a
  timeout and interruptible by `C-g`; nothing on the typing path waits.
  References do not wait either, as a server can take many seconds to find
  them: they are shown when they arrive, in the panel, or as a list in another
  window if point has moved meanwhile. An edit or `C-g` takes the question back.
- **Emacs is woken for what it shows.** Every message costs it parsing and
  garbage collection, on the thread that reads keys. Noisy output is
  coalesced in one outbox, newest wins per key: messages 250 ms per server,
  the progress of all servers 500 ms. Diagnostics are sent 150 ms after they
  came, at most twice a second, and not before typing has paused for
  `fate-lsp-diagnostics-delay`; only those of servers that have others than
  before. More than 900 in a file are sent in parts of 600, one every 100 ms
  from the lines in view on, so that Emacs reads keys between them. Semantic
  tokens are asked for the lines in view and as many on both sides. A server
  without ranges is asked for all, and the core keeps them until the text
  changes. What equals what Emacs has is not sent at all.
- **What a busy server refuses is retried.** When one answers "content
  modified" or "server cancelled" while it loads a project, the core retries
  the request, for 10 seconds at most. After that Emacs is told of a failure and keeps what it
  shows; it never gets an empty answer in place of one that did not come.
- **Honest capabilities towards servers.** The initialize request advertises
  only what is implemented. Unsupported server requests are refused with an
  error, not silently acknowledged.

## Completion flow

1. A self-inserting command changes the buffer. Emacs sends `change`, then
   `complete` if the character before point is a word character or one of the
   trigger characters the core reported.
2. At the start of a word the core asks every server that provides completion
   for this document, and forwards each server's answer as it lands, merged
   with what arrived before. While only that word is typed on, the servers are
   not asked again and a request in flight is left to finish: its answer is
   filtered by the word as it is by then. A server slower than the typing
   would otherwise never get to answer. They are asked again for another word,
   when anything else was edited, when the word is deleted back past where they
   were asked, when nothing matches any more, and, each for itself, when a list
   was marked incomplete. A request that is no longer wanted is cancelled
   (`$/cancelRequest`).
3. `fate-lsp-completion-at-point` only ever returns candidates already
   received for the current word, so it cannot block. When fresh candidates
   arrive, `fate-lsp-completion-ready-hook` refreshes the popup.

## Latency budget

Measured with `bench/` and rust-analyzer; one run per figure unless a range
is given, so differences of a few milliseconds are noise. The first three
rows are from this repository (`BENCH_SCRIPT=fate`, `src/session.rs`), the
last two from a 22k-line Rust project.

| Metric                                               | Budget                                                        | Measured                                                      | Met |
| ---------------------------------------------------- | ------------------------------------------------------------- | ------------------------------------------------------------- | --- |
| Key to screen, median                                | within 2 ms of the same popup filled from a local word list   | 8.9 to 11.6 ms against 9.1 to 12.4 ms (terminal, `-Q`, 4 runs) | yes |
| Key to screen, worst                                 | no key over 50 ms attributable to fate-lsp                    | 0 of 220 over 50 ms, worst 41 to 48 ms                        | yes |
| Wanted candidate on top when the prefix is typed     | every TAB completion, at 100 ms/key                           | 7 of 7, typical wait 0 ms, worst 5 ms                         | yes |
| Emacs CPU under a 10,000 msg/s log or progress flood | under 10%                                                     | 2%, the same as idle                                          | yes |
| Emacs CPU under 500 publishes/s of 300 diagnostics   | (none set)                                                    | 13%, no key over 26 ms                                        | -   |

The baseline is the `words` client of the bench: Corfu drawing its popup on
every key from a list of the buffer's words, with no server. Most of a key's
cost is that popup, whoever fills it. One key used to exceed 50 ms, the
first snippet accepted in a session, which loaded the snippet library; it
is now loaded while Emacs is idle (and is Tempel, a fraction of the size).

The same session with other clients, one run each, all byte-compiled, each
with Corfu as the popup except lsp-bridge, which draws its own:

| Client                                | Median | 90th percentile | Worst  | Keys over 50 ms | Candidate wait, median |
| ------------------------------------- | ------ | --------------- | ------ | --------------- | ---------------------- |
| No server, words of the buffer        | 12.4   | 21.7            | 36.1   | 0 of 227        | 0 ms                   |
| fate-lsp                              | 11.6   | 23.6            | 40.7   | 0 of 220        | 0 ms                   |
| lsp-bridge                            | 12.9   | 27.3            | 38.2   | 0 of 220        | 38 ms                  |
| lsp-proxy                             | 14.2   | 33.4            | 97.9   | 11 of 220       | 1 ms                   |
| lsp-mode                              | 15.3   | 30.0            | 105.3  | 3 of 222        | 0 ms                   |
| Eglot                                 | 17.3   | 33.4            | 55.7   | 2 of 220        | 0 ms                   |
| lsp-mode with emacs-lsp-booster       | 17.5   | 37.5            | 141.4  | 9 of 222        | 0 ms                   |
| Eglot with emacs-lsp-booster          | 17.8   | 34.9            | 68.9   | 3 of 220        | 0 ms                   |

Times in milliseconds from a key being due until the screen is redrawn. The
file is 1,300 lines in a 6,000-line project: small, so parsing large
answers, where the booster helps, hardly shows. In the lsp-mode and
lsp-bridge runs two of the seven completions inserted something other than
the wanted text, which the driver repaired; that is a flaw of the bench
setup for those clients as likely as of the clients.

### With vowls, and while something slow runs

[vowls](https://github.com/conao3/vowls.el) does all its work in Emacs, in
Lisp, and never waits. Measured on 2027-01-01 at its commit `c31446e`, on
another machine than the table above (a 4-core cloud VM, Xeon at 2.3 GHz), so
only figures of one table compare. Emacs 31.1 in a terminal with `-Q`,
rust-analyzer 1.100.1, yasnippet or Tempel, everything byte-compiled, one
client at a time in rotating order. The same typing session, middle of three
runs, and the worst key of all three:

| Client                          | Median | 90th percentile | 99th percentile | Worst | Keys over 50 ms | Garbage collection | Emacs CPU |
| ------------------------------- | ------ | --------------- | --------------- | ----- | --------------- | ------------------ | --------- |
| No server, words of the buffer  | 5.0    | 8.9             | 21.6            | 27.1  | 0 of 681        | 0.4 s              | 15%       |
| fate-lsp                        | 6.2    | 19.4            | 28.1            | 32.2  | 0 of 660        | 0.9 s              | 19%       |
| vowls                           | 7.4    | 22.9            | 31.2            | 50.0  | 1 of 660        | 1.7 s              | 24%       |
| lsp-mode                        | 7.0    | 37.5            | 105.4           | 136.1 | 20 of 666       | 2.5 s              | 26%       |
| Eglot                           | 13.8   | 33.3            | 42.1            | 49.0  | 0 of 660        | 2.7 s              | 30%       |

Every wanted candidate was on top in time with fate-lsp, vowls and Eglot (21
of 21), typically at once. fate-lsp and vowls are close here: a few
milliseconds between them are within what runs differ by. One run in a
graphical frame had the same order: worst key 33 ms with fate-lsp, 40 with
vowls, 47 with Eglot.

The other scenes are after the benchmark of vowls, in a file of 6,377 lines
(`src/ast/parse.rs` of regex-syntax 0.8.8): ask for the references of
`Option::unwrap`, or format the file, and type on without waiting; or page
through the file. The worst key of two runs, in milliseconds, and what came
of the request:

| Client   | Typing during a search for references | Typing during a format | Scrolling |
| -------- | ------------------------------------- | ---------------------- | --------- |
| fate-lsp | 21, dropped at the first edit         | 21, dropped at the first edit | 21 |
| vowls    | 46, 60 references                     | 41, formatted          | 26        |
| Eglot    | 260, 60 references                    | 487, formatted         | 26        |
| lsp-mode | 590, 60 references                    | 3,373, formatted       | 33        |

Eglot and lsp-mode stop reading keys until the answer is there. fate-lsp's
figures are the lowest partly because it has less to do: an edit takes the
request back, where vowls goes on and delivers. That is decided: fate-lsp does
as VS Code does. This server answers in well under a second; the
slower the server, the longer the two that wait stand still.

`bench/type_bench.py` has the scenes (`BENCH_SCENE`).

## Status against the goals

| Goal                                  | Status                          | Evidence, and what is missing                                                                                                                                                                                                                                      |
| ------------------------------------- | ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1. Typing never waits | Met | Nothing on the typing path waits: completion, diagnostics, ElDoc, inlay hints and edits are asynchronous. Floods are absorbed in the core. Xref, Imenu and the code action menu must return a value to Emacs, so those commands wait for their answer, up to `fate-lsp-sync-timeout`, interruptible with `C-g`. One bounded wait remains near typing: documentation for the selected candidate (0.3 s at most, abandoned on the next key). |
| 2. Completion is on time | Met | No debounce, one request per word, stale requests cancelled, answers shown per server as they land. Fuzzy matching in three tiers, `completionItem/resolve` for documentation and auto-import, text edits that start before the prefix. Each character scored (consecutive runs and word starts first), insert/replace edits, commit characters, candidates offered after a trigger character before any letter. |
| 3. Capabilities are explicit          | Met                             | `fate-lsp-describe` shows state, static or dynamic source, config filters, unsupported features and logs. Dynamic registration is honoured, with language, scheme and glob selectors. A command that is not on offer says so at once, and one that gets no answer says so after `fate-lsp-sync-timeout`. |
| 4. Several servers is the normal case | Met | One code path. Verified with tsgo + ESLint, pyright + ruff, and servers with different position encodings in one buffer. Each request kind either merges all providers or takes the first in the language's list (`Request::is_for_all_providers` in `session/language_features.rs`). |
| 5. Standard Emacs interfaces | Met | capf, Flycheck, Flymake, ElDoc, Xref, Imenu. The popup is refreshed on arrival with Corfu, through one of its internal functions; other frontends show the candidates on the next key. Documentation at point is the one thing shown outside these interfaces by default: a popup (`fate-lsp-hover`), because ElDoc's echo area changes height as point moves. |

## Client design

`fate-lsp-mode.el` holds next to no LSP knowledge: it shows server names but
never acts on one, and never sees a capability object, a URI or a UTF-16
offset. Per buffer
it keeps a version counter, the last `buffer` message (servers, features,
trigger characters), the latest completion answer and the latest diagnostics.

What is weak today:

- The definition of a word (`[[:alnum:]_]`) is written twice, once in the core
  and once in the client. The core should send it or own the decision.
- One process and one global buffer table; no notion of several Emacs frames
  or remote hosts.
- Refreshing the popup depends on Corfu internals. Other frontends and plain
  `completion-at-point` only see new candidates on the next key.

## Server quirks

Decided: quirks live in Rust adapters inside the core. The Elisp client is
like the VS Code core: it knows no server and no quirk.

Why this needs code at all: in lsp-mode 65 of 140 server clients use at least
one code hook, and in nvim-lspconfig 133 of 435 configs contain a function.
A static file describes about half of real servers.

### Where each kind goes

| Kind of quirk | Where |
|---|---|
| Command, arguments, fixed settings, root markers, feature filters | Configuration (data) |
| Settings or initialization options that depend on the root or the file | Adapter. The core answers `workspace/configuration` per `scopeUri`. |
| Project root that needs logic (Deno only with `deno.json`) | Adapter |
| Custom requests and notifications from the server | Adapter, which turns them into generic messages for Emacs |
| Commands the client must run (inside code actions and lenses) | Adapter |
| Custom requests the user invokes (expand macro) | Adapter, offered to Emacs as a named command |
| Server-held documents (`jdt:`, `deno:`, `csharp:`) | Adapter fetches; Emacs shows a read-only buffer named by the URI |
| Result fix-ups, tolerated spec violations | Adapter, or generic code when every server benefits |
| One server calling another (Vue) | Adapter |

### Rules

- An adapter is selected by a name in the server's configuration, not by
  matching the server's name in the session. A fork or a renamed server
  (basedpyright, vtsls) reuses an adapter by naming it.
- Adapters talk to Emacs only through generic, editor-shaped messages: show
  status text, show text in a buffer, open a URL, ask a question, offer a
  command, open a document by name. Adding a server adds no Elisp.
- Behaviour that the protocol allows and several servers need (scoped
  configuration, pull diagnostics, actions on save, `workspace/executeCommand`,
  `workspace/textDocumentContent`) is generic core code, not an adapter.
- A server without an adapter still gets every standard feature. Its unknown
  requests are answered "method not found", its unknown notifications are
  dropped, and both are listed by `fate-lsp-describe` so it is visible what
  an adapter would have to handle.

### Adapter interface

An adapter is a Rust type with optional hooks (`src/adapter.rs`, one file
per adapter under `src/adapter/`). A server without one uses the default of
each. Built for rust-analyzer and ESLint.

| Hook | Runs when | Example | Built |
|---|---|---|---|
| Root | a file is opened | Deno only with `deno.json` | no |
| Initialize | before the server starts | command line and initialization options (jdtls data directory) | experimental capabilities only |
| Settings | the server asks for configuration | the object the ESLint extension builds, per file | yes |
| Server request | a non-standard request arrives | `eslint/openDoc`; Vue `tsserver/request` | yes |
| Server notification | a non-standard notification arrives | `eslint/status`, `experimental/serverStatus` | yes |
| Client command | an action or lens names a command the client runs | rust-analyzer run test, `java.apply.workspaceEdit` | yes |
| User commands | listed per buffer, run on demand | rust-analyzer expand macro, run what is at point | yes |
| Document | a location has a non-file URI | `jdt:`, `kls:`, `deno:` | no |
| Fix-up | a result is converted | rust-analyzer completion labels | no |

Messages an adapter may send to Emacs, and nothing else: status (text and
severity per server), show text (title, text, language), open URL, go to a
place, ask (question and choices, answered back), run a command line with
`compile` (only as a choice the user made, from a prompt or by running a lens or action). Not built: open a server-held
document by name.

What an adapter encodes about its server is checked against the server's VS
Code extension, its source, or live traffic, and the file says which and at
what version. Nothing is written from memory.

**Commands.** The `buffer` message lists the commands on offer for that
buffer: adapter commands and the server's `executeCommandProvider` list, each
with an id, a title and what it needs (nothing, position, range). Emacs keeps
the list buffer-locally, offers `fate-lsp-run-command` over it, defines an
`M-x` command per id in one generic loop, and gives `(fate-lsp-command ID)`
for key bindings. Nothing is added to a major mode by fate-lsp.

**Order.** rust-analyzer and ESLint are done. Next jdtls, the heaviest (computed
command line, `jdt:` documents, client commands that ask questions, status
notifications). The fwcd Kotlin server needs a small one (`kls:` documents,
a storage path). GraphQL needs none and is defined. Tailwind needs none if three generic things
exist: a root condition "a `package.json` up the tree depends on X", "start
only when the root file exists", and preferring `node_modules/.bin`.

**One formatter per language.** When more than one server can format a
buffer and none is chosen, fate-lsp asks once and saves the answer in the
Emacs option `fate-lsp-formatters`: with Customize for the user, or in
`.dir-locals.el` for the project. `editor.defaultFormatter`
from `.vscode/settings.json` is honoured where a server definition names the
VS Code extension it corresponds to, and ignored otherwise. Formatters that
are not language servers (Prettier) are out of scope; format on save is off
by default so it does not compete with them. This replaces "first in the list wins".

### Not built: raw requests from Elisp

A way for Elisp to send and receive arbitrary server methods would let users
support a server's extras without a rebuild. It is left out on purpose: it
puts UTF-16 positions and raw payloads into Elisp, it is a public interface
that must then stay stable, and quirks would collect there instead of in
adapters. Add it when a concrete server needs it and an adapter is not
practical; it is one message in each direction.

## Settings

Layers and per-file answers are built (`settings.rs`); schemas and writing
settings are not.

- **Written as JSON with VS Code's setting keys**
  (`"python.analysis.typeCheckingMode": "strict"`), so server documentation
  can be copied as it is. The core turns dotted keys into the object a server
  asks for and resolves them per file.
- **Layers**, later ones winning: `settings` in the server definition,
  `~/.config/fate-lsp/settings.json`, then `.vscode/settings.json` in each
  directory from the project root down to the file. Comments and trailing
  commas are accepted; `"[language]"` blocks are ignored for now.
- **No project file of fate-lsp's own, and no server settings in
  dir-locals.** To keep the number of layers down.
- **Schemas are a URL per server** in the server's configuration (`schema =`),
  with a remote default and any URL or `file://` path as an override. When a
  settings file is open, the core passes the URLs of that project's servers
  to the JSON language server, which fetches them itself. The core never
  downloads and never interprets a schema; unknown keys are marked in the
  buffer by the JSON server.
- **`fate-lsp-describe` shows the settings sent to each server** for the
  current file, and the layer each value came from.

Not built: the `schema` field and the association with the JSON server (open:
a default URL per server, since VS Code manifests are not schemas and
nlsp-settings.nvim covers only some servers; whether the standalone JSON
server combines several schemas for one file).

## Project roots

Built (`config::find_root`). A server's root is the directory holding its own project file. Per file and
per server:

1. **Boundary**: the nearest directory upward containing `.git`, as a
   directory or a file, so a submodule is its own repository. Nothing is
   searched above it.
2. **Pinned root**: if the user pinned a root that contains the file, use it.
3. **Markers**: search from the file up to the boundary for the server's
   marker files and take the nearest or the outermost, as its definition says.
4. **Fallback**: the repository root.
5. **Required**: a server marked as needing its config file does not start
   without one.

One process per server and root. Sharing a process across repositories
through workspace folders is left for later.

| Server | Markers | Direction |
|---|---|---|
| gopls | `go.work`, `go.mod` | nearest |
| pyright, ruff | `pyproject.toml`, `pyrightconfig.json`, `setup.py` | nearest |
| rust-analyzer | `Cargo.toml` | outermost |
| TypeScript, ESLint | `package.json` | outermost |
| jdtls, Kotlin | `settings.gradle`, `settings.gradle.kts` | outermost |
| clangd, CSS | none | repository root |
| Tailwind, GraphQL | their config file | nearest, required |

Run in a live Emacs session on a single-package TypeScript project with
Python beside it: no marker file or override was needed. Traced by hand only
for Go in a subfolder with submodules.

`fate-lsp-describe` shows each server's root and the step that chose it.
There is never a prompt.

## Emacs-only project configuration

What VS Code has no use for lives in `.dir-locals.el`, with paths relative
to the repository root:

- subfolders that are roots for every server, and a root per server
  (`fate-lsp-roots`, `fate-lsp-server-roots`);
- the formatter per major mode, written when the user answers the question
  (`fate-lsp-formatters`);
- servers switched off. Not built.

Each variable needs a `safe-local-variable` declaration, since a cloned
repository can set it. Server settings do not go here.

## Questions from a server

`window/showMessageRequest` goes to Emacs as `ask`, as an adapter's question
does, and comes back as `answer`. It is marked `unprompted`, because the user
did nothing to cause it. Without actions it is shown as a message.

A question is asked with `completing-read`, as Eglot does, once Emacs has
been idle for half a second and no other prompt is open, so it does not open
in the middle of a word.
Every question gets exactly one reply: the chosen option, or `null` when the
prompt is cancelled, so the server is never left waiting. A server that
still needs the answer asks again. The answer to a server that has exited
since is dropped. No queue, no mode-line marker.

## Remote files

Decided: not supported for now. The design leaves it cheap to add, because
Emacs and the core exchange lines over stdio: the core runs on the remote
host (`ssh host fate-lsp`), where its root search, settings files and file
watching work unchanged, and Emacs adds and strips the Tramp prefix.

Two things keep it cheap, both in the client: paths go through one pair of
functions between `buffer-file-name` and the wire, and nothing outside the
transport assumes there is exactly one core process. Until remote support
exists, the mode should not start in a remote buffer; that check is not
built.

Not covered by this: a server in a container with the files outside it,
which needs path mapping per server.

## Adding things

| To add                                                   | Work today                                                                                                                                                          |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A server or language                                     | An entry in `languages.toml` or the user file. No code.                                                                                                             |
| A server with unusual settings                           | The same, with placeholders. No code.                                                                                                                               |
| A second server for a language, limited to some features | `only` / `except` in the language entry. No code.                                                                                                                   |
| A server's own requests, settings shape or commands | An adapter: a file under `src/adapter/`, a line in `adapter::by_name`, and `adapter = "NAME"` in the server's definition. No Elisp. |
| An LSP feature | A line in `features!` in `caps.rs`, a variant of `Request` in `session/language_features.rs`, for which the compiler then asks the params and the result, and the Emacs function that shows it. No new message types. |

Features that are not request and answer (semantic tokens with deltas, watched
files, code lenses) still need their own state in the session. The lenses of
a document are kept per text version (`session/code_lens.rs`) and resolved
when they come into view; Emacs names one by its index and title, so a lens
that has since moved is never run by mistake.

## Open design decisions

Blocking the next work:

Nothing.

Settled by default, to revisit if they prove wrong:

- Popup refresh stays Corfu-specific behind `fate-lsp-completion-ready-hook`.
- Each adapter says whether its server-held documents need `didOpen`; a
  short, interruptible wait when Xref jumps to one is accepted.
- The median latency budget is to be measured against Emacs with Corfu and a
  local completion source, so that both sides draw a popup.
- Installing servers is out of scope; the report names a missing command.

Reviewed and accepted by the user as built: when several servers answer,
hover shows every answer in configured order; definition and its relatives,
references, symbols, highlights, code actions, inlay hints, completion and
diagnostics are merged; rename, signature help and document symbols take the
first server that offers them; formatting uses the one chosen server. Merged
locations must have duplicates removed, so that two servers naming the same
place still jump straight there.

Built, not yet reviewed by the user: the edit protocol (converted by the core,
applied by Emacs, refused when the document has moved on, answered back for
`workspace/applyEdit`).

## Roadmap

1. Done: lifecycle with restart and shutdown, sync, completion (fuzzy,
   snippets, resolve, auto-import), pushed and pulled diagnostics, capability
   registry and report, multi-server routing with filters, hover, signature
   help, navigation, symbols, rename, formatting and format on save, code
   actions, workspace edits with file operations, inlay hints, document
   highlight, watched files. Checked against VS Code in [VSCODE.md](VSCODE.md).
2. Done since: configuration answered per `scopeUri`, settings from files,
   a project root per server, server commands, the adapter interface with
   rust-analyzer and ESLint.
   Questions from a server. Code lens with the client command hook, type
   hierarchy, folding, selection ranges, document links, formatting while
   typing, edits before a save, `window/showDocument`, and servers asked and
   told when a file is renamed.
3. Next, in this order: the adapter hooks not built yet (root,
   initialize, document, fix-up), driven by jdtls and then
   Kotlin; servers switched off per project; no start in remote buffers; a
   schema URL per server. Debugging a runnable needs a debugger client and
   is not planned here. Then the rest of the "Missing" list in
   [VSCODE.md](VSCODE.md).
4. Later: remote files.
