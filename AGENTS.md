# Working on Grapsus

Grapsus is a Rust compiler built for sub-second rebuilds. Read `docs/goals.md` first: it holds the
targets, the non-goals and the rules for speed claims.

- **No speed claim without a reproducible measurement.** State the project, commit, cold or
  incremental, build profile and hardware. Never publish wall-clock numbers taken on the owner's Mac
  while it is in use or on shared CI runners; use instruction counts there.
- **Correct before fast.** Unsupported Rust must fail with a clear error. Never guess semantics or
  emit code for something not understood.
- **Measure before optimizing.** Profile, then change the slowest stage, then measure again.
- **Stay off the owner's machine.** Run cargo through `scripts/quiet` (background priority, two
  jobs). Heavy runs go to CI or a rented server, never the Mac.
- **CI stays cheap.** Per-push checks run on GitHub's free hosted runners. Do not move them to
  Depot or add heavy jobs to per-push CI; the Depot credits are for other projects.
- Keep `cargo fmt`, `cargo clippy -- -D warnings` and `cargo test` green.
- Benchmark corpora and raw results are fetched or generated, never committed.

## Layout

- `crates/grapsus`: the `grapsus` command (`build`, `check`) and the tests that hold the whole
  compiler to `rustc`: `tests/verdicts_against_rustc.rs` (accept or reject) and
  `tests/run_against_rustc.rs` (how the built program behaves; arm64 macOS only).
- `crates/grapsus-syntax`: lexer, syntax tree, parser, diagnostics. The lexer is tested against
  `rustc`'s.
- `crates/grapsus-sema`: name resolution and type checking.
- `crates/grapsus-ir`: the control-flow graph each function is lowered to, and the rules judged
  on it (`mut`, moves). Structs are taken apart into scalars here. Its module documentation
  defines what every operation means.
- `crates/grapsus-codegen`: arm64 machine code and the Mach-O object file.
- Every new rule or construct gets cases in both tests above before it is called done. Probe
  `rustc` for the verdict first; do not write down what you believe it is.
- A refusal is either `Invalid` (the program breaks a rule, `rustc` rejects it too) or
  `Unsupported` (Grapsus cannot compile it yet). Never report one as the other, and never accept
  what is not understood.
- New crates go under `crates/` and inherit package fields and lints from the workspace
  `Cargo.toml`.
- `docs/goals.md`: targets and measurement rules.
- `scripts/quiet`: runs a command at background priority.
- `scripts/corpus`: fetches the real source the front end is tested on (see its header).
- `docs/design.md`: the decisions and the ladder of rungs. `docs/journal.md`: what was measured,
  decided and tried; add to it as you go.
- `.ship/check`: the fast check `ship` runs before a session ends.
