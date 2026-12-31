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

| Module | Responsibility |
|---|---|
| `wire.rs` | The Emacs protocol. Small and editor-shaped, not raw LSP. |
| `server.rs` | One server process: framing, request ids, lifecycle. No policy. |
| `caps.rs` | Capability registry: static capabilities plus dynamic registrations. |
| `document.rs` | Text (rope), versions, position conversion. |
| `completion.rs` | Convert, filter, sort, merge and bound completion results. |
| `session.rs` | Routing, coalescing, restart policy, the capability report. |
| `config.rs` | Servers, languages, per-language feature filters. |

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

Measured by typing real code into a real project with completion firing on
every key (`bench/`):

| Metric | Budget |
|---|---|
| Key to screen, median | within 2 ms of Emacs without any LSP client |
| Key to screen, worst | no key over 50 ms attributable to fate-lsp |
| LSP candidates shown before the next key at 100 ms/key | at least 70% |
| Emacs CPU under a 10,000 msg/s log or progress flood | under 10% |

## Roadmap

1. Done: lifecycle with restart, sync, completion with snippets, pushed and
   pulled diagnostics, capability registry and report, multi-server routing
   with filters, Flycheck and Flymake. Exercised with rust-analyzer, tsgo,
   ESLint, the CSS server, pyright and ruff.
2. Completion quality: fuzzy matching with a matching completion style,
   `completionItem/resolve` (documentation, auto-import edits), text edits
   that replace more than the prefix.
3. Read-only features: hover and signature help (eldoc), definition and
   references (xref), document symbols (imenu).
4. Edits: workspace edits, rename, code actions, formatting.
5. Inlay hints, semantic tokens.
6. Watched files, graceful shutdown, glob document selectors, server quirk
   adapters, remote files.
