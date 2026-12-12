# Grapsus

A Rust compiler built for sub-second rebuilds.

**Status: Grapsus compiles a very small subset of Rust.** It cannot compile a real program,
and I have no speed numbers to show. I will not claim any until they can be reproduced by someone
else.

The work is a ladder of ten rungs, from lexing to building large projects
([docs/design.md](docs/design.md)). Where it stands:

| Rung | State |
|---|---|
| 0. Lexing | **Not done, though I said it was.** Grapsus's lexer matches a published copy of `rustc`'s lexer on 35,285 real files and 20 million generated inputs. That copy is newer than the `rustc` 1.100 Grapsus targets, and the two differ: Grapsus accepts some identifiers 1.100 rejects (it uses Unicode 18 tables, 1.100 uses Unicode 17), treats emoji in lifetimes and character literals differently, and does not lex frontmatter. Which lexer to match is an open decision. |
| 1. First native programs | Done, for arm64 macOS. `grapsus build` turns programs in the subset below into executables. On 86 programs written to probe specific behavior and 1,000 generated ones, the executable prints the same and exits the same as the one `rustc` builds. |
| 2 to 9. Structs, enums, references, borrow checking, traits, the standard library, real projects, speed | Not started. |

### What Grapsus compiles today

Edition 2024 programs that are `#![no_std]` and `#![no_main]`, made of functions over the integer
types up to 64 bits, `bool`, `()` and `!`, with arithmetic, comparison and logical operators,
casts, `let`, assignment, blocks, `if`, `while`, `loop`, `break`, `continue`, `return`, calls, and
C functions declared in `unsafe extern "C"` blocks. No structs, no references, no strings, no
standard library: nothing a real program is made of. Everything outside the subset is refused
with a message that says it is not supported yet, which is a different message from the one for
a program that is wrong.

Builds are development builds: arithmetic is checked for overflow as `rustc` checks it without
optimization, and a panic aborts. The generated code is not optimized at all.

Rules enforced for that subset: names resolve, types match, integer literals fit their type,
`unsafe` is required to call an unsafe function, `break` and `continue` are inside a loop, and a
variable that is not `mut` is assigned once. On 643 test programs Grapsus accepts and rejects
exactly what `rustc` does.

Refused as not supported yet, though valid: names from the prelude such as `Some` and `drop`,
and names with characters outside ASCII.

One rule is **not** enforced, so Grapsus accepts some programs `rustc` rejects: the lints that
`rustc` treats as errors for arithmetic certain to fail, such as `255u8 + 1` or `1 / 0`. Grapsus
compiles these and they panic when run. They are in the test suite as known gaps.

There is no borrow checker, because the subset has nothing to borrow.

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
cargo run -- build --edition 2024 program.rs -o program    # arm64 macOS only
cargo run -- check --edition 2024 program.rs               # anywhere
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security reports go through
[SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT),
at your option. Unless you state otherwise, any contribution you submit is licensed the same way.
