# Baseline: the regular Rust compiler on Hush

Hush (`OgnjenAdzic28/hush`) is the first project Grapsus has to compile. This page records what
compiling it requires and how long `rustc` takes, so there is a number to beat and a list of what
to build. Rerun it with:

```sh
scripts/baseline-hush --out /tmp/hush-baseline                    # a quiet machine
scripts/baseline-hush --out /tmp/hush-baseline --jobs 2 --quiet   # a machine someone is using
```

The `Baseline` workflow (started by hand) runs the same script on a GitHub-hosted macOS runner.
Those runners are virtual machines that report no instruction counts, so a run there checks that
the script works and gives rough times only.

## What Hush is

Pinned commit `5f1d867` (release 0.6.1). The `hush` binary on `aarch64-apple-darwin` is built from
27 packages: 32 `rustc` runs, counting the 5 build scripts.

| | Packages | Lines of Rust |
|---|---:|---:|
| Hush's own crates (`hush`, `hush-core`, `hush-engine`, `hush-mcp`, `hush-macos`) | 5 | 26,540 |
| Dependencies | 22 | 664,655 |
| Total, not counting the standard library | 27 | 691,195 |

Lines are everything under each package's `src/`, including code that `cfg` removes on macOS. The
largest are `libc` (133,106), `objc2-app-kit` (116,524), `objc2-foundation` (78,440),
`objc2-av-foundation` (60,222) and `objc2-metal` (41,080). Most of that is generated bindings
behind feature flags, so far less is compiled than is on disk. The standard library (`core`,
`alloc`, `std` and what they depend on) comes on top.

## What compiling it requires

Counted by text search over Hush's five crates, so these are rough sizes, not exact figures.

| Needed | Evidence |
|---|---|
| Edition 2024 for Hush, edition 2021 for every dependency | `cargo metadata` |
| No procedural macros on macOS | `cargo metadata`: no `proc-macro` target in the graph |
| 5 build scripts: `libc`, `objc2`, `serde_core`, `serde_json`, `zmij` | `cargo metadata`; each only prints `cfg` flags after probing the target or compiler version |
| Built-in derives: `Debug` 97, `Clone` 89, `PartialEq` 64, `Copy` 48, `Eq` 42, `Default` 20, `Hash` 11, `PartialOrd` 1, `Ord` 1 | 102 `#[derive]` lines |
| Closures, heavily | about 1,000 closure expressions |
| Formatting macros (`format!`, `write!`, `println!`), so `format_args!` and `core::fmt` | about 420 uses |
| Threads and shared state: `std::thread`, `std::sync` (`Arc`, `Mutex`, channels) | about 190 uses |
| `unsafe` and C calls: `extern "C"` blocks, raw pointers, `std::ffi` | about 170 `unsafe`, 34 `extern "C"` |
| Objective-C through `objc2`: `msg_send!` and friends, all `macro_rules!` | 21 uses in Hush, pervasive in the `objc2-*` crates |
| Conditional compilation | about 100 `#[cfg]` in Hush, far more in dependencies |
| Trait objects and generics | 12 `dyn`, 21 generic `impl`, 4 traits of Hush's own; the standard library's traits everywhere |
| `HashMap`, `BTreeMap`, `std::fs`, `std::process`, `std::env`, `std::time`, `std::path`, `std::io` | most used `std` modules |
| No `async`, no `static mut`, one `const fn`, one `macro_rules!` of Hush's own | |
| Links against 13 system frameworks plus `libSystem`, `libobjc`, `libiconv` | `otool -L` on the binary: AppKit, ApplicationServices, AVFoundation, CoreFoundation, CoreGraphics, CoreMedia, CoreServices, CoreText, CoreVideo, Foundation, ImageIO, Metal, Vision |
| Output: a 12 MB arm64 Mach-O executable (development build), which macOS only runs if it is code signed | `ls`, platform rule |

The dependencies raise the bar well above Hush's own code: `serde_json`, `memchr` and `libc` use
generics, traits, `macro_rules!` and `cfg` at full strength, and the standard library uses unstable
features that only it is allowed to use.

Hush's own tests: 230 `#[test]` functions (`hush-core` 105, `hush-engine` 81, `hush` 26,
`hush-macos` 14, `hush-mcp` 4). Tests that read or drive real apps are `#[ignore]` and need a Mac
with Accessibility permission.

## How much work `rustc` does

Instructions retired by each `rustc` process, summed. The linker that `rustc` starts is not
counted. Wall-clock times are left out on purpose: this was measured on the owner's Mac while it
was in use, where they are too noisy to publish. A timed run on a quiet machine is still owed.

Hush `5f1d867`, development profile, `rustc 1.100.0 (0ef1bc386 2026-11-09)`. Apple M4 Pro,
macOS 27.2.1. One run, 12 December 2026.

| Build | rustc runs | rustc instructions |
|---|---:|---:|
| Cold, dependencies already downloaded | 32 | 162,712,143,065 |
| Nothing changed | 0 | none: cargo alone |
| After adding a function to `hush/src/main.rs` (the last crate) | 1 | 3,825,240,923 |
| After adding a function to `hush-core/src/lib.rs` (every crate uses it) | 5 | 17,015,479,873 |
| `cargo check`, cold | 27 | 76,939,412,024 |
| `cargo check` after the `hush` edit | 1 | 605,913,476 |
| `cargo check` after the `hush-core` edit | 5 | 4,617,690,652 |

Cold build, the ten most expensive `rustc` runs:

| Crate | Instructions |
|---|---:|
| hush_macos | 28,199,156,927 |
| hush | 17,498,132,332 |
| objc2_foundation | 17,361,863,817 |
| hush_core | 16,684,343,975 |
| serde_core | 10,452,815,155 |
| objc2_core_foundation | 9,077,293,074 |
| objc2 | 6,198,988,114 |
| objc2_core_graphics | 5,821,288,617 |
| serde_json | 5,660,241,461 |
| hush_engine | 5,645,994,228 |

### Where a rebuild goes

From `rustc -Z time-passes` on the stable compiler (`RUSTC_BOOTSTRAP=1`) after a comment-only
edit, one run each on the same machine. These are shares of a noisy wall-clock run, so read them
as rough proportions only.

Rebuilding the `hush` binary crate: running the linker is about half. Code generation with LLVM
is under a fifth, copying object files into the incremental cache about an eighth, macro
expansion and name resolution a few percent. Type checking and borrow checking are reused from
the incremental cache and barely register.

Rebuilding the `hush-core` library: no stage dominates. Copying into the incremental cache,
writing crate metadata, code generation and macro expansion are each between a tenth and a
quarter.

## What this says about the target

1. **Hush is small for the sub-second goal.** `rustc`'s rebuild after an edit to the last crate is
   already short: one compiler run and a link. Beating it is the acceptance test, but it does not
   prove the goal in `docs/goals.md`, which is about large projects.
2. **About half of that rebuild is the linker,** relinking a 12 MB binary whose code changed by
   one function. Not relinking is the largest single win available.
3. **An edit deep in the graph costs `rustc` a rebuild of every crate above it.** Adding a private
   function to `hush-core` made `rustc` recompile five crates (17 billion instructions against 3.8
   billion for the last crate alone), although nothing those crates can see had changed. Tracking
   changes per function across crate boundaries removes that.
4. **`rustc`'s front end is already cheap when incremental.** `cargo check` after the `hush` edit
   costs a sixth of the instructions of the full rebuild. What is left is mostly process startup
   and reloading state, which a process that stays running avoids.
5. **A cold build is dominated by a few crates.** Five `rustc` runs are more than half of the cold
   instruction count. Cold-build work has to start with them and with the standard library.

Not measured yet: `rustc` with the Cranelift back end, a faster linker, and how fast the built
binary runs. `docs/goals.md` requires all three before any comparison is published.
