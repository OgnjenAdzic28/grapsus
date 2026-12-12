# Grapsus

A Rust compiler built for sub-second rebuilds.

**Status: nothing compiles yet.** Grapsus cannot produce an executable today, and I have no speed
numbers to show. I will not claim any until they can be reproduced by someone else.

The work is a ladder of ten rungs, from lexing to building large projects
([docs/design.md](docs/design.md)). Where it stands:

| Rung | State |
|---|---|
| 0. Lexing | Done. Grapsus splits source into the same tokens as `rustc`'s lexer on every file tried: the standard library, the first target project with all its dependencies, and `rustc`'s own tests (35,279 files), plus 20 million generated inputs. |
| 1. First native programs | Half done. `grapsus check` parses and type-checks a small subset and gives the same verdict as `rustc` on 621 test programs. There is no code generator yet. |
| 2 to 9. More of the language, borrow checking, the standard library, real projects, speed | Not started. |

### What `grapsus check` accepts

Edition 2024 programs that are `#![no_std]` and `#![no_main]`, made of functions over the integer
types up to 64 bits, `bool`, `()` and `!`, with arithmetic, comparison and logical operators,
casts, `let`, assignment, blocks, `if`, `while`, `loop`, `break`, `continue`, `return`, calls, and
C functions declared in `unsafe extern "C"` blocks. Everything else is refused with a message
that says it is not supported yet, which is a different message from the one for a program that
is wrong.

Rules enforced for that subset: names resolve, types match, integer literals fit their type,
`unsafe` is required to call an unsafe function, `break` and `continue` are inside a loop.

Refused as not supported yet, though valid: names from the prelude such as `Some` and `drop`,
and names with characters outside ASCII.

Rules **not** enforced yet, so Grapsus accepts some programs `rustc` rejects:

- Assigning to a variable that was not declared `mut`.
- The lints that `rustc` treats as errors for arithmetic certain to fail, such as `255u8 + 1`
  or `1 / 0`.

Both are in the test suite as known gaps, so they cannot be forgotten.

Also here: how long the regular Rust compiler takes on the first target project and what
compiling it requires ([docs/baseline-hush.md](docs/baseline-hush.md)), and a record of what was
measured and tried ([docs/journal.md](docs/journal.md)).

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
cargo run -- check --edition 2024 program.rs
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security reports go through
[SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT),
at your option. Unless you state otherwise, any contribution you submit is licensed the same way.
