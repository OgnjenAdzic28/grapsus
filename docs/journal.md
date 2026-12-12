# Journal

A running record of decisions, measurements and what failed, newest last. Keep entries short and
dated. Anything stated here as working was checked, and says how.

## 2026-12-12: baseline on Hush

- Wrote `scripts/baseline-hush` and measured `rustc 1.100.0` on Hush `5f1d867`. Results and the
  inventory of what Hush needs are in [baseline-hush.md](baseline-hush.md). The numbers are from
  the owner's Mac in use, so they are guidance only.
- Headline: cold 47 s, edit to the last crate 1.7 s (half of it the linker), edit to `hush-core`
  4.8 s because five crates rebuild. No procedural macros on macOS, five small build scripts,
  690,000 lines of Rust in the 27 packages compiled before the standard library.
- Failed: `/usr/bin/time -l` on macOS counts instructions for one process only, not its children,
  so wrapping `cargo` reported almost nothing. Fixed by counting inside a `RUSTC_WRAPPER`
  (`scripts/baseline/rustc-count`), one line per `rustc` run. The linker is still not counted.
- Not done: Cranelift and fast-linker comparisons, a run on a quiet machine.
