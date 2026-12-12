# Grapsus

A Rust compiler built for sub-second rebuilds.

**Status: nothing compiles yet.** Grapsus cannot compile Rust code today, and I have no speed
numbers to show. I will not claim any until they can be reproduced by someone else.

What exists so far is the measurement of what there is to beat: how long the regular Rust compiler
takes on the first target project, and what compiling that project requires
([docs/baseline-hush.md](docs/baseline-hush.md)), and the decisions about how Grapsus is built,
with the ladder of steps it has to climb ([docs/design.md](docs/design.md)).
[docs/journal.md](docs/journal.md) records what was measured and tried.

## Why

Slow builds are the complaint Rust developers raise most. The things that make Rust programs fast
(generics copied per type, heavy optimization, whole-crate compilation) are the same things that
make `rustc` slow, so the fix has to come from how the compiler is built, not from tuning the
existing one.

## What I'm aiming for

In order:

1. **Rebuild after an edit in under a second** on large, real projects, for development builds.
2. **Cold development builds** that are many times faster than `rustc`.
3. Release builds stay with LLVM. Matching LLVM's optimized output in under a second is not a goal.

Grapsus has to be real Rust: the borrow checker, traits, generics, macros and build scripts. A
compiler that is fast but sometimes wrong is not useful.

[docs/goals.md](docs/goals.md) has the full targets and the rules for how speed claims are measured.

## The name

*Grapsus* is the genus of the Sally Lightfoot crab, one of the fastest crabs on a shoreline. Rust's
mascot is a crab.

## Building

You need [rustup](https://rustup.rs). It installs the compiler pinned in `rust-toolchain.toml`.

```sh
cargo build
cargo run -- --version
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security reports go through
[SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT),
at your option. Unless you state otherwise, any contribution you submit is licensed the same way.
