# Goals and how claims are measured

## Targets

| Goal | Status |
|---|---|
| Rebuild after a one-file edit in under 1 second, development build, on a large real project | Primary goal |
| Cold development build of a large project (about 1 million lines with dependencies) in under 1 second | Stretch goal. Needs roughly 60,000 lines per second per core on 16 cores. |
| Optimized output as good as LLVM's, in under 1 second | Not a goal |

"Under a second" can only be claimed for real-world code. Trait resolution, const evaluation and
macros can express arbitrary computation, so no compiler can bound compile time for every program.

## What counts as Rust

The full language: borrow checking, traits, generics, declarative and procedural macros, `build.rs`,
`unsafe`. Skipping a hard part to look fast is not allowed. Unsupported code must fail with a clear
error, never compile to something wrong.

## Known floors

- Procedural macros and build scripts are ordinary programs that run during the build. Their own
  run time is a floor.
- Linking a large binary takes time. Getting under it needs incremental linking or patching the
  binary in place.
- Every type a generic is used with produces its own copy of the code to compile.

## Direction

Not "rustc, but tuned". The design to explore:

- type checking and borrow checking spread across cores at a fine grain
- per-function results cached by content and reused across builds
- a fast code generator for development builds, LLVM kept for release builds
- patching the built binary instead of relinking it

Before designing anything, profile `rustc` on two or three real projects (`-Z self-profile`,
`cargo build --timings`) to see where the time goes.

## Rules for speed claims

A number goes in the README, a PR or a post only if all of these hold:

1. It names the project compiled, the commit, cold or incremental, development or release, and the
   hardware.
2. It is compared with `rustc` + LLVM, `rustc` + Cranelift, and a fast linker such as `mold`, on the
   same machine.
3. Anyone can rerun it from a script in this repository.
4. It says how fast the produced binary runs, not only how fast it compiled.
5. A warm cache is reported as a warm cache.

Timings from a laptop in use or from shared CI runners are noisy. Use instruction counts
(`perf stat`, `cachegrind`) for comparisons there, and a quiet dedicated machine for published
wall-clock numbers.

## Correctness

Measured by pass rate on rustc's own test suite and by building widely used crates. Report pass
rates as they are.

## Test loops

| Loop | What runs | Time | When |
|---|---|---|---|
| Inner | Unit tests and small sample files | Seconds | Every change |
| Middle | A fixed set of 10 to 20 real crates against the last result | 1 to 5 minutes | When checking a speedup |
| Outer | rustc's test suite, large corpora | An hour or more | Scheduled or before a milestone |

Per-push CI runs on GitHub's free hosted runners. Heavy runs never run on every push.
