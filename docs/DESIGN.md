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
| `session.rs`    | Routing, coalescing, restart policy, the capability report.          |
| `session/requests.rs` | Requests made for the user: fan-out, merge, edits, code actions. |
| `digest.rs`     | LSP results to editor-shaped values: locations, edits, symbols.      |
| `config.rs`     | Servers, languages, per-language feature filters.                    |

Server-specific behaviour does not belong in any of these. When the first
real quirk appears it gets its own module with fixed hook points (initialize
options, URI schemes, result fix-ups).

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
- **Server quirks are data where possible.** Settings in `languages.toml`
  take `${root}`, `${rootUri}`, `${rootName}` and `${null}`, which is all
  ESLint needed.
- **Diagnostics are pulled after a pause.** For servers that only answer
  `textDocument/diagnostic`, the core asks 200 ms after the last edit and
  cancels requests for text that has since changed.
- **One request shape.** Emacs sends `request {kind, position, args}`; the
  core picks the servers, merges or chooses by kind, converts positions and
  answers once with a `result`. An edit cancels the requests that were
  computed for the old text. Commands that must hand a value back to Emacs
  (Xref, Imenu, the code action menu) wait for that result, with a timeout
  and interruptible by `C-g`; nothing on the typing path waits.
- **Noisy output is coalesced** in one outbox, newest wins per key, with a
  fixed maximum delay: diagnostics 150 ms per buffer, progress and messages
  250 ms per server. Diagnostics equal to what Emacs already shows are not
  sent at all.
- **Honest capabilities towards servers.** The initialize request advertises
  only what is implemented. Unsupported server requests are refused with an
  error, not silently acknowledged.

## Completion flow

1. A self-inserting command changes the buffer. Emacs sends `change`, then
   `complete` if the character before point is a word character or one of the
   trigger characters the core reported.
2. The core cancels the previous round (`$/cancelRequest`), asks every server
   that provides completion for this document, and forwards each server's
   answer as it lands, merged with what arrived before.
3. `fate-lsp-completion-at-point` only ever returns candidates already
   received for the current word, so it cannot block. When fresh candidates
   arrive, `fate-lsp-completion-ready-hook` refreshes the popup.

## Latency budget

Measured with `bench/` on rust-analyzer and a 22k-line Rust project; one run
per figure, so differences of a few milliseconds are noise.

| Metric                                               | Budget                                       | Measured                                                           | Met           |
| ---------------------------------------------------- | -------------------------------------------- | ------------------------------------------------------------------ | ------------- |
| Key to screen, median                                | within 2 ms of Emacs with no LSP client      | 10.4 ms against 3.8 ms (terminal, `-Q`)                            | no, see below |
| Key to screen, worst                                 | no key over 50 ms attributable to fate-lsp   | 0 of 307 over 50 ms (terminal); 0-1 of 307 in GUI with a full init | yes           |
| Wanted candidate on top when the prefix is typed     | 9 of 9 TAB completions, at 100 and 70 ms/key | 9 of 9 at both speeds, typical wait 0 ms, worst 66 ms              | yes           |
| Emacs CPU under a 10,000 msg/s log or progress flood | under 10%                                    | 2%, the same as idle                                               | yes           |
| Emacs CPU under 500 publishes/s of 300 diagnostics   | (none set)                                   | 13%, no key over 26 ms                                             | -             |

The median budget is not met as written, but the comparison is unfair to it:
the no-client run draws no completion popup at all, and the 6.6 ms difference
is mostly Corfu drawing one on every key. The budget needs a baseline that
shows a popup from a local source before it can be judged.

## Status against the goals

| Goal                                  | Status                          | Evidence, and what is missing                                                                                                                                                                                                                                      |
| ------------------------------------- | ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1. Typing never waits | Met | Nothing on the typing path waits: completion, diagnostics, ElDoc, inlay hints and edits are asynchronous. Floods are absorbed in the core. Xref, Imenu and the code action menu must return a value to Emacs, so those commands wait for their answer, up to `fate-lsp-sync-timeout`, interruptible with `C-g`. One bounded wait remains near typing: documentation for the selected candidate (0.3 s at most, abandoned on the next key). |
| 2. Completion is on time | Met for timing, partly for quality | No debounce, stale rounds cancelled, answers shown per server as they land. Fuzzy matching in three tiers, `completionItem/resolve` for documentation and auto-import, text edits that start before the prefix. Missing: commit characters, insert/replace edits, per-character scoring. |
| 3. Capabilities are explicit          | Mostly met                      | `fate-lsp-describe` shows state, static or dynamic source, config filters, unimplemented features and logs. Dynamic registration is honoured except for glob selectors. Not yet true: "commands say so instead of timing out", because no such commands exist yet. |
| 4. Several servers is the normal case | Met | One code path. Verified with tsgo + ESLint, pyright + ruff, and servers with different position encodings in one buffer. Each request kind either merges all providers or takes the first in the language's list (`merged` in `session/requests.rs`). |
| 5. Standard Emacs interfaces | Mostly met | capf, Flycheck, Flymake, ElDoc, Xref, Imenu. Popup refresh on arrival works only with Corfu and uses two of its internal functions. |

## Client design

`fate-lsp-mode.el` is about 400 lines and holds no LSP knowledge: it never
sees a server name, a capability object, a URI or a UTF-16 offset. Per buffer
it keeps a version counter, the last `buffer` message (servers, features,
trigger characters), the latest completion answer and the latest diagnostics.

What is weak today:

- The definition of a word (`[[:alnum:]_]`) is written twice, once in the core
  and once in the client. The core should send it or own the decision.
- One process and one global buffer table; no notion of several Emacs frames
  or remote hosts.
- Refreshing the popup depends on Corfu internals. Company and plain
  `completion-at-point` only see new candidates on the next key.

## Server quirks

So far every server difference was absorbed without naming a server in code.
There is no server name in `src/` or in the client outside comments and tests.

| Server     | What it needed                                               | Where it went                                                |
| ---------- | ------------------------------------------------------------ | ------------------------------------------------------------ |
| pyright    | a `didChangeConfiguration` before it analyses                | core, for every server (all mainstream clients send it)      |
| tsgo       | diagnostics only on request                                  | core, generic pull diagnostics                               |
| CSS server | offers completion only to snippet-capable clients            | core + client, generic snippet support                       |
| ESLint     | its workspace folder in the settings, and an explicit `null` | `languages.toml`, via `${rootUri}`, `${rootName}`, `${null}` |

This covers quirks of two kinds: behaviour the protocol allows but few
clients test, and settings a server insists on. It does not yet cover quirks
that need code, and none has been attempted:

- non-file URI schemes (`jdt://`, `deno:`, C# metadata),
- servers that proxy for others (Vue),
- custom requests and notifications (rust-analyzer macro expansion, Dart
  closing labels),
- result fix-ups.

The plan for those is a `quirks` module with fixed hook points, selected by
server name from configuration. It is a plan, not a proven design.

## Adding things

| To add                                                   | Work today                                                                                                                                                          |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A server or language                                     | An entry in `languages.toml` or the user file. No code.                                                                                                             |
| A server with unusual settings                           | The same, with placeholders. No code.                                                                                                                               |
| A second server for a language, limited to some features | `only` / `except` in the language entry. No code.                                                                                                                   |
| An LSP feature | A row in `caps.rs`, a parameter case and a digest case in `session/requests.rs`, and the Emacs function that shows the result. No new message types. |

Features that are not request and answer (semantic tokens with deltas, watched
files, code lens refresh) still need their own state in the session.

## Open design decisions

These should be settled before the features that depend on them, because
each one shapes several features at once:

1. **Server requests that need the user** (`showMessageRequest`,
   `showDocument`): the same waiting-on-Emacs mechanism that
   `workspace/applyEdit` now uses.
2. **Quirk hooks**, before the first server that needs code.
3. **Completion frontends**: a refresh mechanism that does not rely on Corfu
   internals.

Settled since: the generic request path with a per-kind merge policy, and
edits (digested by the core, applied by Emacs, version-checked, answered
back for `workspace/applyEdit`).

## Roadmap

1. Done: lifecycle with restart and shutdown, sync, completion (fuzzy,
   snippets, resolve, auto-import), pushed and pulled diagnostics, capability
   registry and report, multi-server routing with filters, hover, signature
   help, navigation, symbols, rename, formatting, code actions, workspace
   edits, inlay hints. Checked against VS Code in [VSCODE.md](VSCODE.md).
2. Next: the "Missing" list in [VSCODE.md](VSCODE.md), starting with watched
   files and file operations in workspace edits.
3. Later: glob document selectors, server quirk adapters, remote files.
