# Benchmark: typing with LSP clients in Emacs

How long a key takes to reach the screen while a language server is at work.
Figures of one section compare with each other; those of different sections
may come from different machines.

## Method

`bench/type_bench.py` of fate-lsp drives a real `emacs -nw` through a
pseudo-terminal at one key per 100 ms.

- **Key ms**: from the moment a key is due until Emacs has redrawn. Time a key
  spends queued behind other work counts.
- **Keys over 50 ms**: the ones a person notices.
- **Emacs CPU**: the Emacs process only. Helper processes (fate-lsp's core,
  lsp-bridge's Python, lsp-proxy's server, the booster) are not counted.

The Corfu setups share one configuration: popup after the first character, no
delay. lsp-bridge draws its own popup. Each client talks to one server, the
same for all.

## The recording of the home page

171 keys inside `src/compiler/checker.ts` of
[TypeScript](https://github.com/microsoft/TypeScript) 5.9.3, one file of 53,776
lines, with `tsc --lsp` 7.1.2. Plain code without a mistake and without
accepting a completion, so that every client gets the same keys at the same
moments. Three runs each, one client at a time in changing order; the middle
one is shown. All 18 ended with the same text. 2027-01-01, a 4-core cloud
machine, Emacs 31.1 at 160 by 50, fate-lsp at commit `50e11d5`.

| Setup | Median key ms | 90th pct | Worst | Keys over 50 ms, each run | Emacs CPU |
|---|---|---|---|---|---|
| No server | 11.5 | 39.7 | 429 | 15, 14, 16 | 26% |
| **fate-lsp** | 13.1 | 41.6 | 450 | 17, 17, 17 | 29% |
| lsp-bridge | 13.8 | 98.8 | 475 | 21, 20, 21 | 37% |
| lsp-proxy | 20.9 | 104.9 | 455 | 52, 53, 57 | 48% |
| Eglot | 27.7 | 103.8 | 498 | 58, 41, 54 | 61% |
| lsp-mode + lsp-ui | 109.5 | 1,096 | 2,705 | 64, 150, 158 | 77% |

- The slow keys of Emacs alone come from a 3 MB buffer, not from a server.
- Formatting while typing was off in Eglot and lsp-mode, to keep the text the
  same; file watching was off in lsp-mode, which otherwise stops to ask.
- At this pace the popups of Eglot and lsp-proxy rarely get a turn: they came
  about two seconds after typing stopped.
- One run of Eglot hung before the first key and was repeated; why was not found.
- The project's dependencies were not installed.

Files here: `demo.el` (the session and each client's setup), `record.py` (one
run in a terminal), `build.py` (the recordings as `assets/clip.js`; it refuses
runs whose keys or text differ).

## With vowls, and while something slow runs

[vowls](https://github.com/conao3/vowls.el) does all its work in Emacs, in
Lisp, and never waits. Measured on 2027-01-01 at its commit `c31446e`, on
another machine than the sections below (a 4-core cloud VM, Xeon at 2.3 GHz), so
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
request back, where vowls goes on and delivers. This server answers in well under a second; the
slower the server, the longer the two that wait stand still.

`bench/type_bench.py` has the scenes (`BENCH_SCENE`).

# Older sections

December 2026, a 24-core Linux machine, Emacs 31.1.90 in a terminal. **One run
per figure**; medians moved by a few milliseconds between runs. These sessions
also accept completions with `TAB`, and make and repair typos. **Completions on
top** counts the `TAB`s that found the wanted candidate first within 500 ms;
**prefix → candidate** is how long it took to get there.

## The same large file, with typos and completions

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

lsp-mode was asked here whether to watch 2,788 directories, and some keys went
to that question: its rows are not a fair measure.

## A mid-size TypeScript project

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

## A mid-size Rust project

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

## A flooding server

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

The scripts for the TypeScript sessions and the flood of other clients are not
published.
