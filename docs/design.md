# Design decisions

The questions that shape everything else, each with the options considered, the choice and the
reason. A choice here can be changed, but only by editing this page with the evidence that
changed it. Measurements referred to are in [baseline-hush.md](baseline-hush.md).

"From scratch" is the constraint behind several answers: Grapsus has its own front end, type
checker, borrow checker and code generator. It does not link `rustc`'s internal libraries and does
not read what `rustc` compiled.

## 1. The standard library and dependencies

Rust has no stable ABI and `rustc`'s library metadata is a private format, so there is no
supported way to link against a standard library that `rustc` built.

| Option | Verdict |
|---|---|
| Read `rustc`'s `.rlib` metadata and link its compiled standard library | Rejected. It ties Grapsus to a private format that changes every release, and it is reusing `rustc`'s output, which is not the project that was asked for. |
| Ship a small replacement standard library | Rejected. Programs written for the real one would not compile, so it would not be Rust. |
| Call a `rustc`-built standard library through a C-ABI layer | Rejected. Generic types such as `Vec<T>` and `HashMap<K, V>` cannot cross a C boundary. |
| **Compile `core`, `alloc` and `std` from source with Grapsus** | **Chosen.** |

Grapsus compiles the standard library from the `rust-src` component of one pinned toolchain
(1.100.0 to start, the version Hush pins), once, and caches the result. Dependencies from
crates.io are compiled from source the same way.

What this costs, plainly: the standard library is the hardest Rust code there is to compile. It
uses unstable features nothing else may use (compiler intrinsics, lang items, specialization,
`#[rustc_*]` attributes, inline assembly, SIMD, thread locals, unwinding), and the contract
between it and the compiler is private to each release. Grapsus has to implement that contract for
the pinned version and redo part of it at every toolchain bump. This is the largest single piece
of work on the way to Hush, and no real program compiles before it is done.

Until then, test programs are `#![no_std]` and `#![no_main]`, use only what the language builds
in (primitive types and operators, their own structs, enums, functions and traits) and reach the
outside through `extern "C"` calls into the system C library. `rustc` compiles the same files, so
they can be compared. Any path into `core` is rejected with an error until Grapsus compiles
`core`, with one exception that `rustc` forces: a `no_std` program must have a
`#[panic_handler]`, and its parameter has the type `&core::panic::PanicInfo`. Grapsus accepts
exactly that spelling, and only if the handler ignores the argument (`_`), so nothing about the
type has to be understood. Panics abort; there is no unwinding.

## 2. Procedural macros and build scripts

Both are ordinary Rust programs that run during the build. Hush on macOS has five build scripts
and no procedural macros.

- **Build scripts**: compiled by Grapsus like any other program, run, and their output (`cfg`
  flags, link instructions) cached by the hash of their inputs. They rerun only when cargo's rules
  say they must. Their own run time is a floor Grapsus cannot remove.
- **Procedural macros**: compiled by Grapsus into a dynamic library, loaded into a helper process
  that stays running, and driven through the `proc_macro` bridge, which is defined by the
  standard library's source and so comes with decision 1. Expansion results are cached by input
  tokens. Not needed for Hush on macOS, so it is built after Hush works.
- **Not chosen**: running build scripts or macros that `rustc` compiled. It would work sooner, but
  a build would then depend on `rustc` being installed and on its output.

Until Grapsus can compile the standard library it cannot compile a build script either. Nothing
with a build script is claimed to work before then.

## 3. Driving the build

| Option | Verdict |
|---|---|
| Be a drop-in `rustc` that cargo starts once per crate | First stage only. |
| **A process that stays running, owns the whole workspace and is told what changed** | **Chosen for the speed target.** |

Cargo does its own work to decide what changed before any compiler starts, and a new compiler
process per crate has to load everything it needs again. A sub-second rebuild cannot afford
either.
Grapsus reads the build plan from cargo (`cargo metadata`, feature and `cfg` resolution stay
cargo's job) and then compiles the workspace as one program in one long-lived process. A cold
start with no process running is measured and reported separately from a warm one, as
`docs/goals.md` requires.

To begin with, `grapsus` is a plain command that compiles one program, because correctness work
does not need the long-lived process. The process arrives with the incremental work.

## 4. The unit of incremental work

`rustc` invalidates per crate at the cargo level: a private function added to `hush-core` rebuilt
five crates (17 billion instructions against 3.8 billion for the last crate alone).

**Chosen: the definition.** A function body, a type, a trait, an impl. Every step of compilation
is a function from definitions to results, keyed by a stable path, with a fingerprint of its
result. A step reruns only when the fingerprint of something it read changed. Crates are not a
boundary: editing a body in `hush-core` re-checks that body, regenerates code for that function
and for nothing else, as long as its signature is unchanged.

Generated code is cached per function instance, keyed by the content of its body after type
checking plus the type arguments it was instantiated with. The cache is kept in memory by the
running process and on disk for a cold start.

Not chosen: the crate (what `rustc` and cargo do) and the file (too coarse for generic code and
no easier to track).

## 5. Linking

Relinking Hush's 12 MB binary was the largest single stage of `rustc`'s rebuild after a one-line
change, roughly half of it in the run measured.

| Stage | What | Why |
|---|---|---|
| A | Write standard object files and run the system linker | Simplest thing that is correct. Used while the language work is the bottleneck. |
| B | Grapsus writes the executable itself, in process | It already holds every function's code and what it refers to, so there is no object file to write and read back. |
| C | **Patch the existing executable** when a rebuild changes a few functions | The target. Functions get room to grow, a changed function is rewritten in place or moved, and only the code-signature hashes of the pages touched are recomputed. |

macOS on Apple silicon refuses to run an unsigned binary, so stages B and C include writing the
ad hoc code signature. System frameworks are linked dynamically, as now.

## 6. The code generator for development builds

| Option | Verdict |
|---|---|
| LLVM | Too slow for this goal. Kept in mind for release builds only. |
| Cranelift | Rejected for the core. It is fast, but code generation is one of the parts Grapsus is meant to own, and its per-function cost is still well above a direct translation. |
| **Grapsus's own one-pass generator** | **Chosen.** |

Type-checked code is lowered to a control-flow graph of simple statements (the same shape the
borrow checker needs), and a development build translates that graph to machine code in one pass
with no optimizer. The first target is `aarch64-apple-darwin`, Hush's platform and the owner's.
`x86_64-unknown-linux-gnu` follows, since that is what most CI runs on.

The same graph will be run directly by an interpreter (not built yet). Rust requires one anyway for `const`
evaluation, and it gives a second implementation to check the code generator against.

How release builds reach LLVM is not decided yet and does not block anything.

## 7. What is checked, and against what

Every rung of the ladder has two tests:

- **Accepts correctly**: each test program is built by Grapsus and by `rustc`, both are run, and
  standard output, standard error and exit status must match.
- **Rejects correctly**: code Grapsus does not support fails with an error naming the feature, and
  code that breaks a rule Grapsus enforces fails with an error for that rule. A program must
  never be accepted by guessing.

A rule Grapsus does not enforce yet (borrow checking, for example, before it is built) is listed
as not enforced in the README's status. A compiler that skips the borrow checker accepts programs
that are not Rust, so no rung is called complete for a subset until the rules for that subset are
enforced.

Oracles for the front end: lexing is compared token by token with `rustc`'s own lexer, used as a
test dependency only. Parsing, type checking and borrow checking are measured by pass rate on
`rustc`'s test suite once Grapsus can run it.

## The ladder

| Rung | Reached when |
|---|---|
| 0, not reached: matches a newer lexer than 1.100's, see the journal | Every Rust source file in Hush, its dependencies and the standard library lexes to the same tokens as `rustc`'s lexer |
| 1, reached on arm64 macOS | `no_std` programs with integers, booleans, functions and control flow build to native executables that behave as `rustc`'s do |
| 2, structs done | Structs, enums, `match`, tuples, arrays, references, with borrow checking enforced |
| 3 | Traits, generics, closures, `macro_rules!`, modules across files |
| 4 | `core` compiles and its own tests pass |
| 5 | `alloc` and `std` compile; a normal `fn main` with `println!` works |
| 6 | Hush's dependencies compile, build scripts included |
| 7 | Hush builds and its test suite passes on the result |
| 8 | Hush builds faster than with `rustc`, cold and after an edit, measured by the rules in `docs/goals.md` |
| 9 | Larger projects |

Speed work (decisions 3 to 5) starts in earnest after rung 5, when there is real code to measure.
Before that, the design only has to avoid closing those doors.
