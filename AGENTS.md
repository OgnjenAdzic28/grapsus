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

- `crates/grapsus`: the `grapsus` command. Nothing else exists yet. New crates go under `crates/`
  and inherit package fields and lints from the workspace `Cargo.toml`.
- `docs/goals.md`: targets and measurement rules.
- `scripts/quiet`: runs a command at background priority.
- `.ship/check`: the fast check `ship` runs before a session ends.
