# Contributing to Grapsus

Thanks for helping. Grapsus is at the very start, so an issue that describes a real problem or a
measurement is as useful as code.

## Before you start

- Read [docs/goals.md](docs/goals.md). It says what the project is aiming for and how speed claims
  are measured.
- For anything bigger than a fix, open an issue first so we can agree on the shape.

## Build and check

You need the Rust toolchain pinned in `rust-toolchain.toml` (rustup installs it).

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs the same commands on every pull request.

## Pull requests

- One change per PR, small enough to review in one sitting.
- Say what changed and how you checked it.
- A speedup needs numbers: the command, the machine, the project compiled, cold or incremental, and
  the before and after. See the rules in `docs/goals.md`.
- Tests should fail on a real regression. Don't add tests that only restate the code.

## License

By contributing you agree that your contribution is licensed under both the MIT license and the
Apache License 2.0, the same as the project.
