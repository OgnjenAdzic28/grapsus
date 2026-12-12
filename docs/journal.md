# Journal

A running record of decisions, measurements and what failed, newest last. Keep entries short and
dated. Anything stated here as working was checked, and says how.

## 2026-12-12: baseline on Hush

- Wrote `scripts/baseline-hush` and measured `rustc 1.100.0` on Hush `5f1d867`. Results and the
  inventory of what Hush needs are in [baseline-hush.md](baseline-hush.md). The numbers are from
  the owner's Mac in use, so they are guidance only.
- Headline: 163 billion `rustc` instructions cold, 3.8 billion after an edit to the last crate
  (and about half of that rebuild's time is the linker, which the count leaves out), 17 billion
  after an edit to `hush-core` because five crates rebuild. No procedural macros on macOS, five small build scripts,
  690,000 lines of Rust in the 27 packages compiled before the standard library.
- Failed: `/usr/bin/time -l` on macOS counts instructions for one process only, not its children,
  so wrapping `cargo` reported almost nothing. Fixed by counting inside a `RUSTC_WRAPPER`
  (`scripts/baseline/rustc-count`), one line per `rustc` run. The linker is still not counted.
- Not done: Cranelift and fast-linker comparisons, a run on a quiet machine.

## 2026-12-12: design decisions

- Wrote [design.md](design.md): compile the standard library from source, own one-pass code
  generator, the definition as the incremental unit, a long-lived process, patching the binary
  instead of relinking, and the ladder of rungs.
- Corrected the baseline page: it carried wall-clock times from the owner's Mac in use, which
  `AGENTS.md` forbids publishing. It now carries instruction counts only. The script still prints
  wall and CPU time for whoever runs it.
- Fixed `scripts/baseline/rustc-count` to log every `rustc` run on Linux too (instructions 0
  there), so run counts are right on any platform.
- Ran the `Baseline` workflow on a hosted macOS runner (run 48971203656): it works and agrees on
  run counts (32 cold, 1 after the last-crate edit, 5 after the `hush-core` edit). Hosted runners
  are virtual machines and report no instruction counts, so they can only give noisy times. The
  comparable numbers have to come from a real Mac.

## 2026-12-12: rung 0, the lexer

- `crates/grapsus-syntax` has the lexer. It is checked against `rustc`'s lexer
  (`ra-ap-rustc_lexer` 0.189.0, a test dependency only) three ways: edge cases by hand, input
  generated from lexically tricky fragments, and real files.
- Verified locally, release build: identical tokens on 35,279 files (190,691,448 bytes) from
  `scripts/corpus` (standard library 1.100.0: 3,004 files; Hush `5f1d867` with vendored
  dependencies: 5,244; `rust-lang/rust` tests at 1.100.0: 27,035) and on 20 million generated
  inputs. Per-push CI runs the standard library part and 300,000 generated inputs; the `Corpus`
  workflow runs all of it.
- What the comparison caught in my first version, all fixed: emoji identifiers followed by a
  quote or `#`, emoji inside lifetimes, and a suffix wrongly taken after `'ab'`.
- Known gap in the check: the published lexer is newer than `rustc` 1.100.0. One difference is
  known and handled in the test (`k#name`, which 1.100.0 reports as an unknown prefix; checked by
  compiling it). There may be others I have not found. The corpus cannot show them, because both
  lexers are run on the same text; only `rustc` 1.100.0 itself can.
- Not done by the lexer, on purpose: joining operators, checking literal contents, editions before
  2021, and source loading (`rustc` drops a byte order mark and turns CRLF into LF first).
