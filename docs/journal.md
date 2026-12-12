# Journal

A running record of decisions, measurements and what failed, newest last. Keep entries short and
dated. Anything stated here as working was checked, and says how.

## 2026-12-12: baseline on Hush

- Wrote `scripts/baseline-hush` and measured `rustc 1.100.0` on Hush `5f1d867`. Results and the
  inventory of what Hush needs are in [baseline-hush.md](baseline-hush.md). The numbers are from
  the owner's Mac in use, so they are guidance only.
- Headline: 163 billion `rustc` instructions cold, 3.8 billion after an edit to the last crate
  (and about half of that rebuild's time is the linker, which the count leaves out), 17 billion
  after an edit to `hush-core` because five crates rebuild. No procedural macros on macOS, five small build scripts,
  690,000 lines of Rust in the 27 packages compiled before the standard library.
- Failed: `/usr/bin/time -l` on macOS counts instructions for one process only, not its children,
  so wrapping `cargo` reported almost nothing. Fixed by counting inside a `RUSTC_WRAPPER`
  (`scripts/baseline/rustc-count`), one line per `rustc` run. The linker is still not counted.
- Not done: Cranelift and fast-linker comparisons, a run on a quiet machine.

## 2026-12-12: design decisions

- Wrote [design.md](design.md): compile the standard library from source, own one-pass code
  generator, the definition as the incremental unit, a long-lived process, patching the binary
  instead of relinking, and the ladder of rungs.
- Corrected the baseline page: it carried wall-clock times from the owner's Mac in use, which
  `AGENTS.md` forbids publishing. It now carries instruction counts only. The script still prints
  wall and CPU time for whoever runs it.
- Fixed `scripts/baseline/rustc-count` to log every `rustc` run on Linux too (instructions 0
  there), so run counts are right on any platform.
- Ran the `Baseline` workflow on a hosted macOS runner (run 48971203656): it works and agrees on
  run counts (32 cold, 1 after the last-crate edit, 5 after the `hush-core` edit). Hosted runners
  are virtual machines and report no instruction counts, so they can only give noisy times. The
  comparable numbers have to come from a real Mac.

## 2026-12-12: rung 0, the lexer

- `crates/grapsus-syntax` has the lexer. It is checked against `rustc`'s lexer
  (`ra-ap-rustc_lexer` 0.189.0, a test dependency only) three ways: edge cases by hand, input
  generated from lexically tricky fragments, and real files.
- Verified locally, release build: identical tokens on 35,279 files (190,691,448 bytes) from
  `scripts/corpus` (standard library 1.100.0: 3,004 files; Hush `5f1d867` with vendored
  dependencies: 5,244; `rust-lang/rust` tests at 1.100.0: 27,035) and on 20 million generated
  inputs. Per-push CI runs the standard library part and 300,000 generated inputs; the `Corpus`
  workflow runs all of it.
- What the comparison caught in my first version, all fixed: emoji identifiers followed by a
  quote or `#`, emoji inside lifetimes, and a suffix wrongly taken after `'ab'`.
- Known gap in the check: the published lexer is newer than `rustc` 1.100.0. One difference is
  known and handled in the test (`k#name`, which 1.100.0 reports as an unknown prefix; checked by
  compiling it). There may be others I have not found. The corpus cannot show them, because both
  lexers are run on the same text; only `rustc` 1.100.0 itself can.
- Not done by the lexer, on purpose: joining operators, checking literal contents, editions before
  2021, and source loading (`rustc` drops a byte order mark and turns CRLF into LF first).

## 2026-12-12: rung 1, the front end

- `grapsus-syntax` gained a parser and syntax tree for the first subset, `grapsus-sema` resolves
  names and checks types, and `grapsus check --edition 2024 file.rs` runs both. Exit status 1
  means the program breaks a rule, 3 means Grapsus does not support it yet.
- The check: `crates/grapsus-sema/tests/verdicts_against_rustc.rs` runs 557 small programs
  through `rustc` (a real build to an object file) and through Grapsus, and both have to give the
  verdict written next to the program. All agree.
- Things `rustc` taught me through that test, each now a test case:
  - A cast decides the type of a literal it applies to directly, so `256 as u8` is an error and
    `-1 as u8` is too. I had it backwards. The hint passes through parentheses, unary operators
    and the last expression of a block, but not through `if` branches or arithmetic.
  - `cargo check`-style runs miss the arithmetic-overflow lints; only a build to an object file
    reports them. The test uses the build.
  - `!` has no arithmetic but can be negated with `!` and compared with `!`.
  - `!` is accepted as a type everywhere in 1.100, not only as a return type.
  - Parameter names in a foreign declaration may repeat.
  - Unbalanced brackets are reported before anything is parsed.
- Found by a stress case, not by `rustc`: a chain of 500 operators overflowed the checker's stack
  on a 2 MiB test thread. Parsing and checking now run on a thread with a large stack, and the
  parser bounds both nesting (150) and chain length (500), refusing more as unsupported.
- Decided: assignment to a non-`mut` variable is not checked in the type checker. `rustc` allows
  it in unreachable code, so it has to be judged on the control-flow graph, which arrives with
  code generation.
- Panics: Grapsus assumes `panic=abort`. A `no_std` program cannot be built by `rustc` any other
  way on stable, and unwinding is far off.
- Shared target directory trap: `scripts/quiet` shares one `target` between worktrees, and a stale
  build of a crate with the same name made `cargo` report missing modules once. Touching the
  crate's `lib.rs` fixed it. If it recurs, give worktrees their own target directory.

## 2026-12-12: what review found in the checker

The review of the front-end PR found five real mistakes. All fixed, each with test cases; the
verdict test is now 621 programs.

- **Unreachable code was tracked per statement, not per expression.** `fn f() -> i32 { return 1; {} }`
  was accepted: the `{}` saw the `return` and took type `!`. rustc starts the question afresh for
  every expression. The checker now does too. 62 new cases around this, all probed against rustc
  first. One worth remembering: `true && return 1;` does not make a block diverge.
- **Depth limits multiplied.** Nesting (150) and chain length (500) were bounded separately, so
  chains inside parentheses inside chains could still build a tree tens of thousands deep and
  overflow the checker. The parser now measures the finished tree and refuses one deeper than
  600, however it was built.
- **A byte order mark was reported as an invalid token.** rustc drops it. So does the parser now.
- **Prelude names were reported as errors.** `drop(1)` and `Some(1)` are valid in a `no_std`
  crate. Names from `core`'s prelude (read off the 1.100.0 source) are now "not supported yet".
- **Names were compared as written.** rustc normalizes identifiers to NFC, so two spellings of
  `é` are one name there and two here. Names outside ASCII are refused as unsupported until
  normalization is implemented.

Lesson: the verdict test only covers what I thought to write down. Every one of these was a case
I had not thought of, in an area where I believed the rules were implemented. Before the next
construct is called done, probe its corners against rustc first and write the checker second.

## 2026-12-12: rung 1, first executables

- New crates: `grapsus-ir` (control-flow graph, lowering, the `mut` rule) and `grapsus-codegen`
  (arm64 code, Mach-O object). `grapsus build --edition 2024 file.rs -o out` links with the
  system `cc`. Design stage A from design.md: object file plus system linker.
- Code generation is the simplest correct thing: every value in a stack slot, operands loaded
  into scratch registers per statement, no register allocation, no optimization. Values are kept
  extended to 64 bits by their type, so 64-bit instructions serve every width.
- The check: `crates/grapsus/tests/run_against_rustc.rs` builds each program with Grapsus and
  with `rustc`, runs both, and compares standard output and exit status.
  - 86 programs written by hand: every way an operation can panic (59 programs, one each),
    arithmetic at the edges of every type, casts between all pairs of types, evaluation order,
    lazy operators, control flow, calls with eight arguments.
  - Generated programs from a fixed seed: 150 per test run, 1,000 run by hand
    (`GRAPSUS_RUN_CASES=1000`). All behave the same. 618 of the 1,000 end in a panic and 382 run
    to the end. The first generator panicked in 969 of 1,000, which tested little past the first
    overflow; it now uses mostly small values and odd divisors.
  - The first run of the generated programs passed, which made me distrust the test. I planted
    three bugs in the code generator, one at a time (logical for arithmetic shift, wrong
    extension for `u16`, inverted carry check for unsigned add). Each was caught by both tests.
- The `mut` rule moved from known gap to enforced, judged on reachable blocks of the graph. The
  verdict test (now run on the whole compiler, 643 programs) agrees with rustc on all the
  reachability cases, including assignments after `return` and behind `if false`.
- What rustc needed for the comparison: `-C link-arg=-lSystem` (it does not link the C library
  for a `no_std` program) and operands hidden behind identity functions, because it refuses at
  compile time arithmetic it can see will fail.
- Limits that are refused, not miscompiled: more than 8 parameters, C functions with `()`
  parameters, more than 4,095 values in one function.
- Not done: the interpreter over the same graph, any target but arm64 macOS, writing the
  executable without the system linker. No timing has been taken; there is nothing worth timing.

## 2026-12-12: what review found in the back end

- A `bool` returned by a C function was stored with whatever was in the upper bits of the
  register, and Grapsus tests and compares a `bool` as a whole register. The C calling convention
  only promises the low byte. It is now cut to that byte, like the integer types already were.
  No C library function returns a `bool` with stray upper bits, so this is tested by looking for
  the instruction, not by running a program. That is weaker than the other tests.
- `grapsus build` wrote its object file to a predictable name next to the output and would
  overwrite a file or follow a link there. It now creates a uniquely named file and fails if
  anything is already there.
- Options may come in any order again (`grapsus check file.rs --edition 2024`).

## 2026-12-12: the lexer does not match rustc 1.100

A second review of the lexer PR (three independent reviewers, findings rerun against the real
`rustc` 1.100.1) showed that rung 0 was claimed too early. The lexer matches its reference
exactly, but the reference is the wrong one.

- **The reference is newer than the target.** `ra-ap-rustc_lexer` 0.189.0 is published from
  `rustc`'s main branch. I wrote that it differed from 1.100 only in `k#name`. It differs in at
  least three more ways, and my test could not see them because both sides read the same text.
- **Unicode version.** Grapsus uses Unicode 18 tables (`unicode-ident` 1.0.27,
  `unicode-properties` 0.1.5); 1.100 ships Unicode 17. 12,823 characters start an identifier
  here and not there. `let a\u{558} = 1;` is one identifier to Grapsus and an error to 1.100.
  Grapsus accepts programs `rustc` rejects, which is the failure this project must not have.
  The reference crate pins the newer tables, so Grapsus's own dependency cannot simply be
  lowered.
- **Emoji in lifetimes and character literals** follow the newer rules: `'a\u{1f980}`,
  `'\u{1f980}>` and `'a\u{a9}'` lex differently in 1.100. Two of the three "mistakes the
  comparison caught" that I listed in the PR moved Grapsus away from 1.100. 764 of the 300,000
  generated inputs differ from the real 1.100.0 lexer.
- **Frontmatter** (a `---` block at the top of a file) is not lexed, and the test always tells
  the reference not to allow it, so 30 of the 34 files in `rustc`'s `tests/ui/frontmatter`
  passed while lexing differently from `rustc`.
- Fixed now: the corpus walk skipped every directory named `target`, which hid 4 of the 3,004
  standard library files (they lex the same). And `scripts/corpus` fetched 1.100.0 while the
  toolchain pin is 1.100.1; it now reads the pin. The corpus is 35,285 files.
- **Open, for the owner:** pin the reference to the 1.100.1 `rustc_lexer` source on Unicode 17
  (a reviewer vendored a working copy) or retarget at the newer lexer on purpose; and whether
  frontmatter becomes a token or a clear "not supported" error.
- What held up: about 30 million fuzzed inputs with no panic and no gap in coverage, and raw
  strings, comments, number suffixes, the shebang and `k#` all match 1.100.

Why it happened: I picked a reference by convenience and checked one difference by hand. A
reference has to be the thing itself, at the pinned version, or its differences have to be
measured, not assumed. The parser and checker tests do use the real pinned `rustc`.

## 2026-12-12: second review of the code generator

Three independent reviewers found no wrong arithmetic. They did find that the behaviour test was
weaker than I described, and one real difference from rustc.

- **The test could not tell crashes apart.** It compared the exit status, which is absent for
  every signal, so a stack overflow and a trap looked the same. And output printed before a
  crash was lost in the C library's buffer. Fixed: the signal is compared, and the test
  programs flush after every character. The test also read output only after exit, so a program
  printing more than a pipe holds would have stalled; it now reads while the program runs.
- **Still open at the time of writing:** Grapsus's programs run out of stack far sooner than
  rustc's, because every temporary has a stack slot of its own (next change); `-o` naming the
  input file overwrites the source; and refusing a function with tens of thousands of variables
  takes time that grows with the square of their number.

## 2026-12-12: stack slots are reused

- Every temporary had a stack slot of its own, so a frame grew with the amount of code in the
  function: about 31 KB for a 200-line function, and recursion ran out of stack where rustc's
  build did not. `grapsus-codegen/src/slots.rs` now works out where each local is live and lets
  locals that are never live together share a slot.
- Looked at with `otool`: the frame of `fn depth(n) { if n == 0 { 0 } else { 1 + depth(n - 1) } }`
  is 32 bytes (rustc's development build: 48), and the 200-line function's is 64 bytes. Both
  now recurse deeper than rustc's builds: the simple one reaches 200,000 where rustc's crashes,
  the large one 20,000 where rustc's crashes. So the two compilers still differ at the limit,
  in the other direction. How deep a program can recurse is not something Rust specifies.
- The behaviour test gained deep recursion (120,000 and 400 deep, depths rustc's build reaches
  with room to spare), programs whose values must survive loops and calls, and loops in the
  generated programs. 89 written and 600 generated programs behave the same.
- Checking the check: I removed, one at a time, the two lines that keep a value alive across a
  block boundary. The first was caught by one unit test and one program. The second was caught
  by nothing at all, twice, including by a unit test I wrote to catch it and had reasoned
  through wrongly. It took working out the exact shape (a value computed in a block that is
  emitted after the block that reads it, with an unused result written in between) to get a
  unit test and a program that fail without that line. The generated programs alone would not
  have found it.

## 2026-12-12: the last two findings from the code generator review

- `grapsus build x.rs -o x.rs` replaced the source with the executable. rustc refuses that.
  Grapsus now refuses when the output is the input file, however it is spelled or linked
  (compared by device and inode), with exit status 2.
- Refusing a function with tens of thousands of variables took time that grew with the square
  of their number: every name lookup walked the whole scope, and lowering searched the list of
  variables for every operand. Both are now constant-time lookups. Instructions retired by
  `grapsus check` (release build, owner's Mac, one run each) for 10,000 / 20,000 / 40,000
  variables: before 568M / 1,879M / 6,930M, after 179M / 303M / 580M.
- With this, all five findings of the second review of #12 are fixed.

## 2026-12-12: rung 2a, structs and moves

Ognjen said to start rung 2 without waiting on the lexer decisions (#19 stays open). Rung 2 is
split: 2a structs with move checking, 2b enums and `match`, 2c references and the borrow checker.

- Structs with named fields: literals (fields in any order, shorthand), field access at any
  depth, field assignment, structs through variables, calls, returns, `if`, `loop` and blocks.
- Representation: the lowering takes every struct apart into its scalar fields, so a struct
  variable is one local per scalar and nothing after lowering knows structs exist. Calls pass
  the scalars in x0 to x7 and return them in x0 to x7, a convention of Grapsus's own; C
  functions may not take or return structs. More than 8 scalars either way is refused. This will
  need revisiting when references arrive, because a struct whose field is borrowed has to live in
  memory in one piece.
- The move rule (E0382) is judged on the control-flow graph like the `mut` rule: a forward
  "may have been moved" analysis over reachable blocks. Uses, field reads and field assignments
  of a maybe-moved variable are errors; a whole assignment gives it its value back.
- Probed first, 130 programs, before writing the rules. Things rustc taught me: `let _ = p;`
  does not move `p` but `p;` and `(p);` do; a move in unreachable code is not an error; a struct
  and a function may share a name; `g(p, { p = q; 0 })` is valid, so arguments must be copied
  before later arguments run.
- Not understood, so refused: rustc called `struct P { x: ! }` experimental in one program and
  accepted it in another that also declared a C function returning `!`. Grapsus refuses fields
  of type `!` as unsupported.
- Checks: 771 verdict programs agree with rustc (124 new struct cases). 95 written behaviour
  programs and 600 generated ones (each with a struct of random field types, built in shuffled
  order, passed through functions) behave the same. I planted six bugs in struct lowering and the
  move check, one at a time; all six are caught, one only after I added verdict cases for
  variables declared inside loops.
- Every verdict disagreement left is the safe way round: Grapsus says "not supported yet" where
  rustc reports an error (a method call on a struct, `p.0`, a struct named `i32`).

### Second-opinion review of #28

Three reviewers ran about 2,000 programs against rustc. The move checker held on all ~1,600 move
and `mut` programs. Two findings blocked the merge; both are fixed, with most of the minor ones.

- **The generated struct test tested nothing.** `twice(g, h)` returned `if g.f == h.f { g.f } else
  { h.f }`, which is `h.f` either way, so nothing that came from `g` was ever printed; and the
  struct code ran last, after arithmetic that panicked in two thirds of the programs. My
  "600 generated programs" claim was true and meaningless. The struct part now runs first, uses
  only literals and operations that cannot fail, prints every field at every step, and combines
  the two arguments with `^`. My first rewrite repeated the mistake (`g ^ h ^ g` is `h`); caught
  on reading it back. Check: reading call results from the registers in reverse now breaks all
  150 generated programs.
- **A struct literal as a `break` or `return` value inside a condition** (`if break P { .. } {}`)
  was reported as an error; rustc accepts it. The parser now lifts the no-struct-literal rule
  inside those values, as rustc does.
- Also fixed: nesting is refused past 64 levels; the recursive-struct check is linear (it was
  quadratic: 31.5G instructions at depth 4,000, now 235M); `r#Name` as a type is refused as
  unsupported instead of reported as an error; a test now has `_: Struct` parameters (the
  reviewer's mutant that dropped their registers survived every suite; now caught); two refusal
  messages named the wrong feature.
- Not fixed, documented in the README: stack use per scalar is 8 bytes, so a large struct kept
  alive across deep recursion overflows sooner than in rustc's build.
- Lesson, second time in this project: a test that passes on its first run has to be shown to
  fail. I planted bugs in the compiler for #28 but never one the generated struct code alone
  would have to catch.

## 2026-12-12: matching enums with unit variants

I started with nonempty enums whose variants carry no data. The checker keeps each enum
distinct. Lowering uses a u32 tag in declaration order and evaluates the input once. The
last arm needs no comparison because the checker requires full coverage and refuses
redundant arms. Payloads will need separate rules for bindings and partial moves.

I probed rustc 1.100.1 with a moved variable. Matching it against just a wildcard works,
as does naming the only variant of a one-variant enum. Choosing between two variants reads
the tag and fails after a move. A call used as the input still runs even for a wildcard.
I also checked E0170 with parameters and local bindings. An immutable binding named for
a variant of its own enum fails, while a mutable one works.
