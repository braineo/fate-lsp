# Benchmark: typing with eight LSP setups in Emacs

How long a key takes to reach the screen while a language server is at work,
for fate-lsp and the other well-known clients. Measured in December 2026 on one
machine (24 cores, Linux, GNU Emacs 31.1.90 in a terminal). Every figure is
**one run**; medians moved by a few milliseconds between repeated runs, so
only large gaps mean something.

## What is compared

| Setup | Popup |
|---|---|
| No server: Corfu over a fixed word list (the floor) | Corfu |
| fate-lsp | Corfu |
| [lsp-bridge](https://github.com/manateelazycat/lsp-bridge) | acm, its own |
| [Eglot](https://github.com/joaotavora/eglot) | Corfu |
| Eglot + [emacs-lsp-booster](https://github.com/blahgeek/emacs-lsp-booster) | Corfu |
| [lsp-mode](https://github.com/emacs-lsp/lsp-mode) (with [lsp-ui](https://github.com/emacs-lsp/lsp-ui) on the TypeScript projects) | Corfu |
| lsp-mode + emacs-lsp-booster (plist build) | Corfu |
| [lsp-proxy](https://github.com/jadestrong/lsp-proxy) | Corfu |

The Corfu setups share one configuration: popup after the first character, no
delay, documentation beside the chosen candidate. lsp-bridge runs its
defaults. Each client talks to the same single server.

## Method

`bench/type_bench.py` drives a real `emacs -nw` through a pseudo-terminal. A
script types code at one key per 100 ms, accepts completions with `TAB`, and
makes and repairs a typo.

- **Key ms**: from the moment a key is due until Emacs has redrawn. Time a key
  spends queued behind other work counts.
- **Keys over 50 ms**: the ones a person notices.
- **Completions on top**: of the `TAB`s in the script, how many found the
  wanted candidate first in the popup within 500 ms. Otherwise the word is
  typed by hand.
- **Prefix → candidate**: from the last character of a prefix until the wanted
  candidate is first in the popup.
- **Emacs CPU**: the Emacs process only. Helper processes (fate-lsp's core,
  lsp-bridge's Python, lsp-proxy's server, the booster) are not counted.

## 1. A very large file: TypeScript's `checker.ts`

[microsoft/TypeScript](https://github.com/microsoft/TypeScript) at `v5.9.3`:
701 files, 443,000 lines. The script types inside
`src/compiler/checker.ts`, one file of 53,776 lines (3.1 MB) with thousands of
names in scope. Server: `tsc --lsp` 7.1.2. 305 keys, 7 completions.

| Setup | Median key ms | 90th pct | Worst | Keys over 50 ms | Completions on top | Emacs CPU |
|---|---|---|---|---|---|---|
| No server | 8.6 | 22.6 | 273 | 21 | 5 of 7 | 17% |
| **fate-lsp** | 9.2 | 21.3 | 268 | 21 | 7 of 7 | 17% |
| lsp-bridge | 10.9 | 29.4 | 265 | 25 | 7 of 7 | 31% |
| lsp-proxy | 17.1 | 50.4 | 265 | 31 | 7 of 7 | 31% |
| Eglot | 30.3 | 137 | 567 | 77 | 7 of 7 | 56% |
| lsp-mode + lsp-ui | 31.8 | 184 | 2,081 | 90 | 3 of 7 | 89% |
| Eglot + booster | 49.3 | 718 | 1,982 | 155 | 2 of 7 | 85% |
| lsp-mode + lsp-ui + booster | 109.4 | 1,561 | 1,966 | 217 | 3 of 7 | 75% |

fate-lsp matches the run with no server: the 21 slow keys and the 270 ms worst
case are Emacs itself in a 3 MB buffer. The booster made Eglot and lsp-mode
worse in this run; why was not investigated.

Not established: the project's dependencies were not installed, so the server
reports errors a full checkout would not; the amount of data the server sent
was not measured; lsp-proxy limits diagnostics to 50.

## 2. A mid-size TypeScript project

A private React component library: 739 TypeScript files, 51,000 lines, typing
in a 409-line file. Server: `tsc --lsp` 7.1.2. 297 keys, 7 completions, all
on top for every client.

| Setup | Median key ms | 90th pct | Worst | Keys over 50 ms | Prefix → candidate, median ms | Emacs CPU |
|---|---|---|---|---|---|---|
| No server | 3.0 | 8.5 | 18.4 | 0 | – | 4% |
| lsp-bridge | 5.0 | 15.0 | 24.3 | 0 | 11 (three at 112–119) | 14% |
| **fate-lsp** | 6.4 | 16.7 | 33.4 | 0 | 16 | 11% |
| lsp-proxy | 9.9 | 28.9 | 90.8 | 1 | 16 | 17% |
| lsp-mode + lsp-ui + booster | 12.0 | 37.1 | 129.1 | 24 | 8 | 30% |
| lsp-mode + lsp-ui | 12.6 | 51.8 | 154.4 | 31 | 14 | 32% |
| Eglot | 12.8 | 26.9 | 40.6 | 0 | 17 | 17% |
| Eglot + booster | 14.5 | 31.9 | 48.3 | 0 | 28 | 20% |

## 3. A mid-size Rust project

[tree-sitter](https://github.com/tree-sitter/tree-sitter) (49,000 lines),
typing in `cli/loader/src/lib.rs`. Server: rust-analyzer. About 250 keys,
7 completions. lsp-mode without lsp-ui here.

| Setup | Median key ms | 90th pct | Worst | Keys over 50 ms | Completions on top | Prefix → candidate, median ms |
|---|---|---|---|---|---|---|
| No server | 5.7 | 13.8 | 21.8 | 0 | 2 of 7 | – |
| lsp-bridge | 5.2 | 16.7 | 31.4 | 0 | 7 of 7 | 127 |
| **fate-lsp** | 6.4 | 14.3 | 35.1 | 0 | 7 of 7 | 13 |
| lsp-proxy | 8.2 | 22.9 | 71.5 | 3 | 7 of 7 | 15 |
| Eglot | 9.0 | 20.1 | 34.0 | 0 | 7 of 7 | 19 |
| lsp-mode | 10.1 | 24.3 | 57.5 | 1 | 6 of 7 | 15 |
| Eglot + booster | 10.6 | 21.4 | 34.9 | 0 | 7 of 7 | 20 |
| lsp-mode + booster | 10.8 | 29.4 | 85.1 | 8 | 6 of 7 | 26 |

The key figures and the prefix → candidate figures come from two separate
rounds. In the first, two copies of the run queue overlapped by mistake;
runs measured twice agreed within 0.2 ms on the median.

## 4. A flooding server

`bench/fakels.py` stands in for the server and sends as fast as it is asked
to, for 33 seconds, while 214 keys are typed. **Taken in** is the share of the
flood the client read; a low share means the client fell behind and the
server was blocked.

### 10,000 log messages per second

| Setup | Median key ms | Worst | Keys over 50 ms | Emacs CPU | Taken in |
|---|---|---|---|---|---|
| No server | 2.7 | 16.6 | 0 | 3% | – |
| **fate-lsp** | 1.9 | 23.3 | 0 | 2% | all |
| lsp-bridge | 2.3 | 26.0 | 0 | 41% | all |
| Eglot | 2.0 | 16.0 | 0 | 78% | all |
| Eglot + booster | 2.7 | 27.9 | 0 | 86% | all |
| lsp-proxy | 4.2 | 15.9 | 0 | 93% | all |
| lsp-mode + booster | 51.5 | 115.5 | 114 | 100% | all |
| lsp-mode | 58.2 | 113.5 | 137 | 100% | 16% |

### 10,000 progress reports per second

| Setup | Median key ms | Worst | Keys over 50 ms | Emacs CPU | Taken in |
|---|---|---|---|---|---|
| **fate-lsp** | 1.6 | 13.7 | 0 | 2% | all |
| lsp-proxy | 3.1 | 23.0 | 0 | 78% | all |
| lsp-bridge | 5.2 | 44.3 | 0 | 72% | 94% |
| Eglot + booster | 2.7 | 12.4 | 0 | 100% | all |
| Eglot | 3.1 | 15.9 | 0 | 100% | all |
| lsp-mode + booster | 79.2 | 167.6 | 149 | 100% | all |
| lsp-mode | 92.4 | 209.9 | 162 | 100% | 17% |

### 500 publishes per second of 300 diagnostics each

| Setup | Median key ms | Worst | Keys over 50 ms | Emacs CPU | Taken in |
|---|---|---|---|---|---|
| **fate-lsp** | 1.2 | 11.6 | 0 | 4% | all |
| lsp-bridge | 2.2 | 16.6 | 0 | 12% | all |
| lsp-proxy | 1.2 | 15.2 | 0 | 49% | all |
| Eglot | 8.7 | 26.2 | 0 | 100% | 12% |
| lsp-mode | 10.0 | 20.7 | 0 | 100% | 31% |
| Eglot + booster | 10.7 | 34.5 | 0 | 100% | all |
| lsp-mode + booster | 11.1 | 28.4 | 0 | 100% | all |

fate-lsp is the only client whose Emacs stays idle under all three. Here the
booster does what it is for: Eglot and lsp-mode no longer fall behind the
server, though Emacs stays at 100%.

## Limits of these numbers

- One run per figure; no confidence intervals.
- A terminal Emacs. A graphical frame draws popups differently, lsp-ui's
  documentation frame in particular.
- Inlay hints were switched on in every client on the TypeScript projects,
  but the server sent none without further settings, so none were drawn.
- The script never pauses, so features that draw when idle (symbol
  highlights, hover) had little chance to run.
- Diagnostics were checked to appear, not how soon or whether they were stale.
- lsp-mode runs its own defaults (breadcrumb, code lens, modeline actions)
  that the others have no counterpart for.
- In the `checker.ts` runs lsp-mode asked whether to watch the project's 2,788
  directories. The question stayed on screen while the script typed, and some
  keys went to it instead of the buffer, so that row is not a fair measure of
  lsp-mode. Run again with `lsp-enable-file-watchers` off, it had 206 of 311
  keys over 50 ms (median 107 ms); between runs it varied more than any other
  client.
- The recording on the site (https://braineo.github.io/fate-lsp/) is a later
  run of section 2: slow keys Eglot 68, lsp-proxy 30, lsp-bridge 23,
  fate-lsp 21, no server 21.

## Running it

```bash
python3 bench/type_bench.py fate 30 mylabel
```

The client is one of `words`, `fate`, `eglot`, `eglot-booster`, `lsp-mode`,
`lsp-mode-booster`, `lsp-proxy`, `lsp-bridge`; then the seconds to let the
server load the project, and a label for the output. `BENCH_FILE` and
`BENCH_ANCHOR` choose the file and the line to type after, `BENCH_LOAD` names
an Elisp file that can set the script (`b-script`), and `BENCH_ELPA` lists
where the other clients are installed.

As committed, the bench runs the Rust session of section 3 and the comparison
in [DESIGN.md](DESIGN.md). The scripts for sections 1, 2 and 4 (the
TypeScript sessions, the flood harness for clients other than fate-lsp, and
the prefix → candidate timing) are not in the repository yet.
