//! Builds the same programs with Grapsus and with `rustc`, runs both, and compares what they
//! print and how they exit. This is the check that the code Grapsus generates is right.
//!
//! Two kinds of program: ones written by hand, each aimed at something specific (every way an
//! operation can panic, evaluation order, casts between every pair of types), and ones generated
//! from a fixed seed, which reach combinations nobody thought to write.
//!
//! `rustc` builds with its defaults, a development build with overflow checks, plus
//! `-C panic=abort`, which a `no_std` program needs, and `-C link-arg=-lSystem`, because it does
//! not link the C library for such a program by itself. Only on arm64 macOS, the one target
//! Grapsus generates code for.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// What every test program starts with: output through the C library, a panic handler that
/// exits with 101 as a panicking Rust program does, and functions to print values.
const PRELUDE: &str = r#"#![no_std]
#![no_main]
unsafe extern "C" {
    fn putchar(c: i32) -> i32;
    // `fflush(NULL)` flushes every stream. The parameter is a pointer in C; a pointer-sized
    // integer is passed the same way, and the subset has no pointers.
    fn fflush(stream: usize) -> i32;
    fn exit(code: i32) -> !;
    safe fn abs(x: i32) -> i32;
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { exit(101) }
}
// Prints one character and pushes it out at once. The C library holds output back when it goes
// to a pipe, and a program that crashes loses what was held. The test has to see it.
fn out(c: i32) {
    unsafe { putchar(c) };
    unsafe { fflush(0) };
}
fn digits(n: u64) {
    if n >= 10 {
        digits(n / 10);
    }
    out(48 + (n % 10) as i32);
}
fn show(n: i64) {
    if n < 0 {
        out(45);
        digits(!(n as u64) + 1);
    } else {
        digits(n as u64);
    }
    out(10);
}
fn show_u(n: u64) {
    digits(n);
    out(10);
}
fn show_b(b: bool) {
    out(if b { 116 } else { 102 });
    out(10);
}
fn i8_(x: i8) -> i8 { x }
fn i16_(x: i16) -> i16 { x }
fn i32_(x: i32) -> i32 { x }
fn i64_(x: i64) -> i64 { x }
fn isize_(x: isize) -> isize { x }
fn u8_(x: u8) -> u8 { x }
fn u16_(x: u16) -> u16 { x }
fn u32_(x: u32) -> u32 { x }
fn u64_(x: u64) -> u64 { x }
fn usize_(x: usize) -> usize { x }
fn bool_(x: bool) -> bool { x }
"#;

const MAIN: &str = "#[unsafe(no_mangle)] pub extern \"C\" fn main() -> i32";

/// A program whose `main` has the given body. `items` are extra functions.
fn program(items: &str, body: &str) -> String {
    format!("{PRELUDE}{items}\n{MAIN} {{\n{body}\n}}\n")
}

/// Programs written by hand. Values pass through the identity functions of the prelude
/// (`i8_(100)`) wherever `rustc` could otherwise see at compile time that an operation is going
/// to fail, which it refuses to compile.
fn written() -> Vec<String> {
    let mut programs = Vec::new();
    let mut add = |items: &str, body: &str| programs.push(program(items, body));

    // The exit status is the low byte of what `main` returns.
    for value in [
        "0",
        "7",
        "255",
        "256",
        "-1",
        "i32_(2147483647)",
        "i32_(-2147483648)",
    ] {
        add("", value);
    }

    // Arithmetic that fits, on every type, at the edges of the range.
    add(
        "",
        "show((i8_(127) - 1 + 1) as i64); show((i8_(-128) + 1 - 1) as i64); show((i8_(-8) * 16) as i64);
         show((i8_(-128) / 2) as i64); show((i8_(-127) % 10) as i64); show((i8_(127) / -1) as i64);
         show((i16_(32767) - 32767 - 32767 - 1) as i64); show((i16_(-181) * 181) as i64);
         show((i32_(2147483647) - 1) as i64); show((i32_(-46341) * 46340) as i64); show((i32_(-7) / 2) as i64);
         show((i32_(-7) % 2) as i64); show((i32_(7) % -2) as i64); show((i32_(7) / -2) as i64);
         show(i64_(9223372036854775807) - 1); show(i64_(-9223372036854775807) - 1);
         show(i64_(3037000499) * 3037000499); show(i64_(-9223372036854775807) / -1);
         show(i64_(-9223372036854775807 - 1) / 1); show(i64_(-9223372036854775807 - 1) % 1);
         show((isize_(-5) * 3 + 2) as i64);
         show_u((u8_(255) - 255 + 255) as u64); show_u((u8_(15) * 17) as u64); show_u((u8_(255) / 2) as u64);
         show_u((u16_(255) * 257) as u64); show_u((u32_(65535) * 65537) as u64);
         show_u(u64_(18446744073709551615) - 1); show_u(u64_(4294967295) * 4294967297);
         show_u(u64_(18446744073709551615) / 3); show_u(u64_(18446744073709551615) % 1000);
         show_u((usize_(1) + 2) as u64);
         0",
    );

    // Every way an operation can panic, each in a program of its own. A line is printed first
    // so that a build which panics too early is told apart from one that panics on time.
    let panics = [
        "i8_(127) + 1",
        "i8_(-128) - 1",
        "i8_(64) * 2",
        "i8_(-128) * -1",
        "i8_(-128) / -1",
        "i8_(-128) % -1",
        "i8_(1) / i8_(0)",
        "i8_(1) % i8_(0)",
        "-i8_(-128)",
        "i16_(32767) + 1",
        "i16_(-32768) - 1",
        "i16_(256) * 128",
        "-i16_(-32768)",
        "i32_(2147483647) + 1",
        "i32_(-2147483648) - 1",
        "i32_(65536) * 32768",
        "i32_(-2147483648) / -1",
        "i32_(-2147483648) % -1",
        "-i32_(-2147483648)",
        "i32_(1) / i32_(0)",
        "i64_(9223372036854775807) + 1",
        "i64_(-9223372036854775807) - 2",
        "i64_(4294967296) * 2147483648",
        "i64_(-9223372036854775807 - 1) * -1",
        "i64_(-9223372036854775807 - 1) / -1",
        "i64_(-9223372036854775807 - 1) % -1",
        "-i64_(-9223372036854775807 - 1)",
        "i64_(5) / i64_(0)",
        "i64_(5) % i64_(0)",
        "isize_(9223372036854775807) + 1",
        "u8_(255) + 1",
        "u8_(0) - 1",
        "u8_(16) * 16",
        "u8_(1) / u8_(0)",
        "u8_(1) % u8_(0)",
        "u16_(65535) + 1",
        "u16_(0) - 1",
        "u16_(256) * 256",
        "u32_(4294967295) + 1",
        "u32_(0) - 1",
        "u32_(65536) * 65536",
        "u32_(7) / u32_(0)",
        "u64_(18446744073709551615) + 1",
        "u64_(0) - 1",
        "u64_(4294967296) * 4294967296",
        "u64_(7) % u64_(0)",
        "usize_(0) - 1",
        "i8_(1) << i32_(8)",
        "i8_(1) << i8_(-1)",
        "u8_(1) << i32_(8)",
        "u8_(1) >> i32_(8)",
        "i16_(1) << i32_(16)",
        "i32_(1) << i32_(32)",
        "i32_(1) >> i32_(32)",
        "i32_(1) << i32_(-1)",
        "u32_(1) << u64_(4294967296)",
        "i64_(1) << i32_(64)",
        "u64_(1) >> i32_(64)",
        "i64_(1) >> i64_(-9223372036854775807)",
    ];
    for expr in panics {
        add("", &format!("show(1); let x = {expr}; show(x as i64); 0"));
    }
    // The same operations one step inside the limit do not panic.
    add(
        "",
        "show((i8_(1) << 7) as i64); show((i8_(-128) >> 7) as i64); show_u((u8_(1) << 7) as u64);
         show_u((u8_(255) >> 7) as u64); show((i16_(1) << 15) as i64); show((i32_(1) << 31) as i64);
         show((i32_(-2147483648) >> 31) as i64); show_u((u32_(4294967295) >> 31) as u64); show(i64_(1) << 63);
         show(i64_(-1) >> 63); show_u(u64_(18446744073709551615) >> 63); show_u(u64_(3) << 63);
         show((i8_(-1) << 1) as i64); show((i8_(127) << 1) as i64); show((i32_(1) << u8_(31)) as i64);
         show((i32_(-9) >> i64_(1)) as i64); show_u((u8_(200) << 1) as u64);
         show((-i8_(-127)) as i64); show((-i8_(127)) as i64); show(-i64_(9223372036854775807));
         0",
    );

    // Bit operations and `!`.
    add(
        "",
        "show((i8_(-86) & 60) as i64); show((i8_(-86) | 60) as i64); show((i8_(-86) ^ 60) as i64);
         show((!i8_(-86)) as i64); show((!i8_(127)) as i64); show_u((!u8_(1)) as u64); show_u((!u16_(0)) as u64);
         show_u((!u32_(0)) as u64); show_u(!u64_(0)); show(!i64_(0)); show((!i32_(-1)) as i64);
         show_u((u8_(240) & 60) as u64); show_u((u8_(240) | 15) as u64); show_u((u8_(255) ^ 85) as u64);
         show_b(bool_(true) & false); show_b(bool_(true) | false); show_b(bool_(true) ^ true); show_b(!bool_(true));
         0",
    );

    // Comparisons, signed and unsigned, at the edges.
    add(
        "",
        "show_b(i8_(-1) < 0); show_b(i8_(-128) < 127); show_b(i8_(127) > -128); show_b(i8_(-1) >= -1);
         show_b(u8_(255) > 0); show_b(u8_(128) > 127); show_b(u8_(0) <= 0); show_b(u8_(200) < 100);
         show_b(i32_(-1) < 1); show_b(u32_(4294967295) > 1); show_b(i64_(-1) < 1); show_b(u64_(18446744073709551615) > 1);
         show_b(i64_(-9223372036854775807) < 9223372036854775807); show_b(u64_(9223372036854775808) > 9223372036854775807);
         show_b(i16_(-5) == -5); show_b(i16_(-5) != -5); show_b(bool_(false) < true); show_b(bool_(true) <= false);
         show_b(bool_(true) == true); show_b(bool_(true) != true); show_b(isize_(-3) <= -3); show_b(usize_(3) >= 4);
         0",
    );

    // Casts between every pair of integer types, from values that exercise the sign bit and the
    // bits that get cut off, and from `bool`.
    let types = [
        "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize",
    ];
    let samples = |ty: &str| -> Vec<&str> {
        match ty {
            "i8" => vec!["-128", "-1", "127"],
            "i16" => vec!["-32768", "-129", "255", "32767"],
            "i32" => vec!["-2147483648", "-32769", "65535", "2147483647"],
            "i64" | "isize" => vec![
                "-9223372036854775807",
                "-2147483649",
                "4294967295",
                "9223372036854775807",
            ],
            "u8" => vec!["0", "128", "255"],
            "u16" => vec!["255", "32768", "65535"],
            "u32" => vec!["65535", "2147483648", "4294967295"],
            _ => vec!["4294967295", "9223372036854775808", "18446744073709551615"],
        }
    };
    for from in types {
        let mut body = String::new();
        for value in samples(from) {
            for to in types {
                body += &format!("show(({from}_({value}) as {to}) as i64);\n");
            }
        }
        body += &format!("show((bool_(true) as {from}) as i64); show((bool_(false) as {from}) as i64); 0");
        add("", &body);
    }

    // Evaluation order: operands left to right, a variable read before a later assignment to
    // it, the right side of a compound assignment before the variable is read.
    add(
        "fn say(n: i32) -> i32 { show(n as i64); n }
         fn three(a: i32, b: i32, c: i32) -> i32 { a * 100 + b * 10 + c }",
        "let mut x = 1; let y = x + { x = 5; 1 }; show(y as i64); show(x as i64);
         let mut x = 1; let y = { x = 5; 1 } + x; show(y as i64);
         let mut x = 1; x += { x = 5; 1 }; show(x as i64);
         let mut x = 2; x *= { x += 1; x }; show(x as i64);
         let mut x = 1; let y = three(x, { x = 2; x }, { x = 3; x }); show(y as i64);
         let mut x = 1; let b = x < { x = 5; 3 }; show_b(b);
         let mut x = 1; let s = x << { x = 3; 2 }; show(s as i64);
         let mut x = 1; x = { x = 9; x + 1 }; show(x as i64);
         let mut x = 4; let y = (x) - ({ x = 1; x }); show(y as i64);
         let mut x = 4; let y = -x + { x = 10; x }; show(y as i64);
         let mut x = 4; let y = x as i64 + { x = 10; x as i64 }; show(y);
         let mut x = 1; let y = { x } + { x = 7; x }; show(y as i64);
         let z = say(1) + say(2) * say(3) - say(4); show(z as i64);
         let z = three(say(1), say(2), say(3)); show(z as i64);
         let z = say(1) < say(2) && say(3) > say(4) || say(5) == say(5); show_b(z);
         let mut m = 0; m += say(6); m -= say(2); show(m as i64);
         0",
    );

    // `&&` and `||` evaluate the right side only when they have to.
    add(
        "fn yes(n: i32) -> bool { show(n as i64); true }
         fn no(n: i32) -> bool { show(n as i64); false }",
        "show_b(no(1) && yes(2)); show_b(yes(3) && no(4)); show_b(yes(5) || no(6)); show_b(no(7) || yes(8));
         show_b(no(9) && yes(10) || yes(11)); show_b(yes(12) || no(13) && no(14));
         show_b(no(15) & yes(16)); show_b(yes(17) | no(18));
         if no(19) || yes(20) { show(21); } if yes(22) && no(23) { show(24); } else { show(25); }
         0",
    );

    // Control flow.
    add(
        "fn fib(n: u32) -> u64 { if n < 2 { n as u64 } else { fib(n - 1) + fib(n - 2) } }
         fn even(n: u32) -> bool { if n == 0 { true } else { odd(n - 1) } }
         fn odd(n: u32) -> bool { if n == 0 { false } else { even(n - 1) } }
         fn collatz(mut n: u64) -> u32 { let mut steps = 0; while n != 1 { n = if n % 2 == 0 { n / 2 } else { 3 * n + 1 }; steps += 1; } steps }
         fn gcd(a: u64, b: u64) -> u64 { if b == 0 { a } else { gcd(b, a % b) } }
         fn first_over(limit: i32) -> i32 { let mut i = 0; loop { i += 7; if i > limit { return i; } } }
         fn sign(n: i32) -> i32 { if n < 0 { -1 } else if n == 0 { 0 } else { 1 } }
         fn ack(m: u32, n: u32) -> u32 { if m == 0 { n + 1 } else if n == 0 { ack(m - 1, 1) } else { ack(m - 1, ack(m, n - 1)) } }",
        "show_u(fib(20)); show_b(even(10)); show_b(odd(10)); show(collatz(27) as i64); show_u(gcd(1071, 462));
         show(first_over(50) as i64); show(sign(-9) as i64); show(sign(0) as i64); show(sign(9) as i64);
         show(ack(2, 3) as i64);
         let mut total = 0; let mut i = 0;
         while i < 10 { i += 1; if i % 2 == 0 { continue; } if i > 7 { break; } total += i; }
         show(total as i64);
         let found = loop { i += 1; if i * i > 500 { break i; } }; show(found as i64);
         let mut outer = 0; let mut count = 0;
         while outer < 5 { let mut inner = 0; loop { if inner >= outer { break; } inner += 1; count += 1; } outer += 1; }
         show(count as i64);
         let x = { let a = 3; let b = { let a = a * 2; a + 1 }; a + b }; show(x as i64);
         let x = 5; let x = x * 2; { let x = x + 1; show(x as i64); } show(x as i64);
         let v = if x > 5 { if x > 8 { 1 } else { 2 } } else { 3 }; show(v as i64);
         let unit = (); let also: () = unit; also; let w = loop { break; }; w;
         let mut n = 0; while { n += 1; n < 4 } {} show(n as i64);
         let k = loop { if n > 100 { break n; } n = n * 3; }; show(k as i64);
         0",
    );

    // Calls: eight arguments, arguments of type `()`, `bool`, narrow integers, a foreign
    // function's result, a function that does not return.
    add(
        "fn eight(a: i8, b: u8, c: i16, d: u16, e: i32, f: u32, g: i64, h: u64) -> i64 {
             a as i64 + b as i64 * 2 + c as i64 * 3 + d as i64 * 4 + e as i64 * 5 + f as i64 * 6 + g * 7 + h as i64 * 8
         }
         fn with_units(a: (), b: i32, c: (), d: bool) -> i32 { a; c; if d { b } else { -b } }
         fn narrow(a: i8, b: u8) -> i8 { if b > 200 { a } else { -a } }
         fn flip(b: bool) -> bool { !b }
         fn nothing() {}
         fn stop(code: i32) -> ! { show(code as i64); unsafe { exit(code) } }
         extern \"C\" fn c_style(a: u8, b: i8) -> u16 { a as u16 * 2 + (b as u16 & 255) }",
        "show(eight(-1, 255, -32768, 65535, -2147483648, 4294967295, -9223372036854775807, 1));
         show(with_units((), 5, nothing(), false) as i64); show(narrow(-128 + 1, 255) as i64); show(narrow(100, 3) as i64);
         show_b(flip(flip(true))); show(abs(-17) as i64); show(abs(i32_(17) - 40) as i64);
         show(c_style(200, -1) as i64);
         let printed = unsafe { putchar(65) }; unsafe { putchar(10) }; show(printed as i64);
         let big = unsafe { putchar(321) }; unsafe { putchar(10) }; show(big as i64);
         if printed == 65 { stop(42) } else { 1 }",
    );

    // A panic in the middle of an expression stops there: what was printed before it stays and
    // nothing after it runs.
    add(
        "fn say(n: i32) -> i32 { show(n as i64); n }",
        "let x = say(1) + say(2147483647) + say(3); show(x as i64); 0",
    );
    add(
        "fn count(n: u8) -> u8 { show(n as i64); if n == 0 { 0 } else { 1 + count(n - 1) } }",
        "let mut total = 250u8; total += count(4); show(total as i64); total += count(1); show(total as i64); 0",
    );

    // Values that have to survive while other things are computed, in the shapes where code
    // does not run in the order it is laid out: the value of a loop or an `if` used after more
    // work, values carried around a loop, and calls in the middle of an expression.
    add(
        "fn twice(n: i32) -> i32 { n * 2 }",
        "let a = i32_(5); let b = i32_(7);
         let v = (loop { break a * 2; }) + ((a * 3) + b); show(v as i64);
         let v = (loop { break a * 2; }) + { let unused = a * 3; b }; show(v as i64);
         let v = (loop { if a > 0 { break b - a; } }) * { let unused = b * b; let also = unused; a }; show(v as i64);
         let v = (if a < b { a + 1 } else { b + 1 }) * ((b - a) * (a + b)) + (a - b); show(v as i64);
         let v = twice(a + b) + (twice(a) - twice(b)) * ((a ^ b) + twice(a * b)); show(v as i64);
         let v = (a < b && b < 10) as i32 + ((a * b) + (a + b)) * (b - a); show(v as i64);
         let mut x = a; let mut y = b; let mut turns = 0;
         while turns < 6 { let old = x; x = y + (x * 2 - turns); y = old - (y & 3) + twice(turns); turns += 1; show(x as i64); show(y as i64); }
         let mut acc = 0; let mut i = 0;
         let last = loop { i += 1; let t = (i * a) + (acc ^ b); acc = t - (acc & i); if i > 8 { break (acc + t) * 2; } };
         show(last as i64); show(acc as i64);
         let w = { let p = a * b; let q = { let r = p + a; r * 2 }; p + q } + { let s = b - a; s * s }; show(w as i64);
         0",
    );

    // Structs. Each is taken apart into its scalar fields, so these check that every field
    // lands in the right place on the way in and out of variables, calls, branches and loops,
    // in the order rustc evaluates them.
    let enums = "enum E { A, B, C }
        struct Holder { e:E }
        fn pick(n:i32)->E { show(n as i64); if n==0 { E::A } else if n==1 { E::B } else { E::C } }
        fn score(e:E)->i32 { match e { E::B=>20, E::C=>return 30, E::A=>10 } }";
    add(
        enums,
        "let mut i=0; while i<3 { let e=pick(i); show(match e { E::C=>99,_=>11 }); show(score(e) as i64); i+=1; } 0",
    );
    add(
        enums,
        "let h=Holder{e:pick(1)}; let e=match h.e { E::A=>E::C,_=>E::A }; show(score(e) as i64); match h.e { E::B=>7,_=>0 }",
    );
    add(
        enums,
        "match pick(2) { E::A=>1,E::B=>2,_=>match pick(0) { E::A=>3,_=>4 } }",
    );
    add(enums, "match pick(1) { _=>42 }");
    let structs = "struct P { x: i32, y: i32 }
         struct Mixed { a: i8, b: u16, c: bool, d: i64, e: u8, f: i32, g: u64, h: bool }
         struct In { a: i16, b: u8 }
         struct Out { first: In, n: i64, second: In }
         struct Empty {}
         struct WithUnit { u: (), v: u32 }
         fn say(n: i32) -> i32 { show(n as i64); n }
         fn sum2(p: P, extra: i32) -> i32 { p.x * 1000 + p.y * 100 + extra }
         fn skip(_: P, a: i32, _: P, b: i32) -> i32 { a * 10 + b }
         fn skip_in(_: In, a: i32, _: In, b: i8) -> i32 { a * 10 + b as i32 }
         fn make(x: i32, y: i32) -> P { P { x, y } }
         fn swap(p: P) -> P { P { x: p.y, y: p.x } }
         fn sum(p: P) -> i32 { p.x + p.y }
         fn mixed(seed: i64) -> Mixed {
             Mixed { h: seed % 2 == 0, g: (seed as u64) * 3, f: -(seed as i32), e: (seed as u8) ^ 255,
                     d: seed * -7, c: seed > 2, b: (seed as u16) * 1000, a: -(seed as i8) }
         }
         fn show_mixed(m: Mixed) {
             show(m.a as i64); show(m.b as i64); show_b(m.c); show(m.d); show(m.e as i64); show(m.f as i64);
             show_u(m.g); show_b(m.h);
         }
         fn nested(k: i64) -> Out { Out { second: In { b: k as u8, a: -(k as i16) }, n: k * 100, first: In { a: k as i16, b: 7 } } }
         fn fib_pair(n: u32) -> P { if n == 0 { P { x: 0, y: 1 } } else { let p = fib_pair(n - 1); P { x: p.y, y: p.x + p.y } } }";
    add(
        structs,
        "let p = P { y: 2, x: 1 }; show(p.x as i64); show(p.y as i64);
         let x = 5; let y = 6; let q = P { x, y }; show(sum(q) as i64);
         let r = swap(make(3, 4)); show(r.x as i64); show(r.y as i64);
         show_mixed(mixed(3)); show_mixed(mixed(-4)); show_mixed(mixed(0));
         let m = mixed(9); let m2 = m; show_mixed(m2);
         let o = nested(5); show(o.first.a as i64); show(o.first.b as i64); show(o.n); show(o.second.a as i64); show(o.second.b as i64);
         let mut o = nested(2); o.second.a = 99; o.first = In { b: 1, a: 2 }; o.n += 5;
         show(o.first.a as i64); show(o.first.b as i64); show(o.n); show(o.second.a as i64); show(o.second.b as i64);
         show(nested(3).second.a as i64); show(make(8, 9).y as i64);
         let f = fib_pair(40); show(f.x as i64); show(f.y as i64);
         let e = Empty {}; let e2 = e; let w = WithUnit { v: 4, u: () }; w.u; show(w.v as i64);
         0",
    );
    // Order: fields are computed in the order written, whatever order they were declared in,
    // and a variable read in one field keeps that value when a later field changes it.
    add(
        structs,
        "let p = P { y: say(1), x: say(2) }; show(p.x as i64); show(p.y as i64);
         let mut a = 10; let q = P { x: a, y: { a = 20; a } }; show(q.x as i64); show(q.y as i64);
         let mut p = P { x: 1, y: 2 }; p = P { x: p.y, y: p.x }; show(p.x as i64); show(p.y as i64);
         let mut p = P { x: 1, y: 2 }; let s = sum({ let old = p; p = P { x: 100, y: 200 }; old }) + p.x; show(s as i64);
         let mut p = P { x: 3, y: 4 }; let t = sum2(p, { p = P { x: 50, y: 60 }; p.x }); show(t as i64);
         let mut p = P { x: 1, y: 1 }; p.x = p.y + { p.y = 7; p.y }; show(p.x as i64); show(p.y as i64);
         let mut p = P { x: 1, y: 1 }; p.x += { p.x = 30; 2 }; show(p.x as i64);
         0",
    );
    add(
        structs,
        "let c = i32_(3);
         let p = if c > 2 { P { x: 1, y: 2 } } else { P { x: 3, y: 4 } }; show(p.y as i64);
         let q = if c < 2 { make(1, 1) } else { swap(p) }; show(q.x as i64); show(q.y as i64);
         let mut n = 0; let found = loop { n += 1; if n * n > 50 { break P { x: n, y: n * n }; } }; show(found.x as i64); show(found.y as i64);
         let mut acc = P { x: 0, y: 1 }; let mut i = 0;
         while i < 10 { let next = P { x: acc.y, y: acc.x + acc.y }; acc = next; i += 1; }
         show(acc.x as i64); show(acc.y as i64);
         let mut cur = make(1, 2); let mut k = 0;
         loop { let old = cur; cur = swap(old); k += 1; if k == 3 { break; } }
         show(cur.x as i64);
         let b = { let inner = make(4, 5); inner }; show(b.y as i64);
         0",
    );
    // A parameter bound to `_` still takes its registers: the ones after it must not shift.
    add(
        structs,
        "show(skip(make(1, 2), 3, swap(make(4, 5)), 6) as i64);
         show(skip_in(In { a: 1, b: 2 }, 7, In { b: 3, a: 4 }, -5) as i64);
         0",
    );
    // A panic while a struct is being built stops at once, with what was printed before it.
    add(
        structs,
        "let p = P { x: say(1), y: say(2147483647) + say(1) }; show(p.x as i64); 0",
    );
    add(structs, "let m = mixed(200); show_mixed(m); 0");
    add(
        structs,
        "let o = nested(1); let k = o.first.a * i16_(30000); show(k as i64); 0",
    );
    // Deep recursion. A frame must not grow with the amount of code in the function: these ran
    // out of stack when every temporary had a slot of its own. The depths are ones rustc's
    // build reaches with room to spare.
    add(
        "fn depth(n: u64) -> u64 { if n == 0 { 0 } else { 1 + depth(n - 1) } }",
        "show(depth(120000) as i64); 0",
    );
    let lines: String = (0..200)
        .map(|i| {
            format!(
                "let v{i} = a * {} + b - {i} + (a ^ {}) * 3 + (b & {}); total += v{i} % 7;\n",
                i + 2,
                i + 1,
                i + 7
            )
        })
        .collect();
    add(
        &format!(
            "fn big(n: i64, a: i64, b: i64) -> i64 {{
                 if n == 0 {{ return 0; }}
                 let mut total = 0;
                 {lines}
                 total % 5 + big(n - 1, a + 1, b + 1)
             }}"
        ),
        "show(big(400, 1, 2)); 0",
    );
    programs
}

/// Small, fast, deterministic random numbers (xorshift64*), so a failure reproduces.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

const TYPES: [(&str, u32, bool); 10] = [
    ("i8", 8, true),
    ("i16", 16, true),
    ("i32", 32, true),
    ("i64", 64, true),
    ("isize", 64, true),
    ("u8", 8, false),
    ("u16", 16, false),
    ("u32", 32, false),
    ("u64", 64, false),
    ("usize", 64, false),
];

/// Writes random, well-typed programs in the subset.
struct Generator {
    random: Random,
    /// The variables in scope: name and index into [`TYPES`].
    variables: Vec<(String, usize)>,
}

impl Generator {
    /// A literal of the given type. Mostly small, so that most arithmetic fits and programs run
    /// to the end; sometimes at the edges of the range, where the interesting failures are. It
    /// is passed through an identity function so that `rustc` cannot fold the arithmetic around
    /// it at compile time and refuse the program.
    fn literal(&mut self, ty: usize) -> String {
        let (name, bits, signed) = TYPES[ty];
        let max: u128 = if signed {
            (1 << (bits - 1)) - 1
        } else {
            (1u128 << bits) - 1
        };
        let magnitude = match self.random.below(20) {
            0 => max,
            1 => max - 1,
            2 => max / 2 + 1,
            3 => u128::from(self.random.next()) % (max + 1),
            4 | 5 => 0,
            _ => u128::from(self.random.next() % 12),
        };
        if signed && self.random.chance(40) {
            // The minimum is one further from zero than the maximum.
            let magnitude = if self.random.chance(5) { max + 1 } else { magnitude };
            if magnitude == max + 1 && bits == 64 {
                return format!("{name}_(-{max} - 1)");
            }
            return format!("{name}_(-{magnitude})");
        }
        format!("{name}_({magnitude})")
    }

    fn arithmetic(&mut self, ty: usize, depth: u32) -> String {
        let (lhs, rhs) = (self.int(ty, depth), self.int(ty, depth));
        let signed = TYPES[ty].2;
        match self.random.below(12) {
            0 | 1 => format!("({lhs} + {rhs})"),
            // Unsigned subtraction fails half the time on random values, so it is rarer.
            2 if signed || self.random.chance(30) => format!("({lhs} - {rhs})"),
            3 => format!("({lhs} * {rhs})"),
            // An odd divisor is never zero. Zero divisors get their turn now and then.
            4 if self.random.chance(90) => format!("({lhs} / ({rhs} | 1))"),
            5 if self.random.chance(90) => format!("({lhs} % ({rhs} | 1))"),
            4 => format!("({lhs} / {rhs})"),
            5 => format!("({lhs} % {rhs})"),
            6 | 7 => format!("({lhs} & {rhs})"),
            8 | 9 => format!("({lhs} | {rhs})"),
            _ => format!("({lhs} ^ {rhs})"),
        }
    }

    fn int(&mut self, ty: usize, depth: u32) -> String {
        let name = TYPES[ty].0;
        if depth == 0 || self.random.chance(20) {
            let candidates: Vec<&String> = self
                .variables
                .iter()
                .filter(|(_, var_ty)| *var_ty == ty)
                .map(|(name, _)| name)
                .collect();
            if !candidates.is_empty() && self.random.chance(60) {
                return candidates[self.random.below(candidates.len())].clone();
            }
            return self.literal(ty);
        }
        let depth = depth - 1;
        match self.random.below(16) {
            0..=5 => self.arithmetic(ty, depth),
            6 | 7 => {
                // Shift amounts are nearly always in range, so that few shifts panic.
                let op = if self.random.chance(50) { "<<" } else { ">>" };
                let amount_ty = self.random.below(TYPES.len());
                let amount = if self.random.chance(95) {
                    format!(
                        "{}_({})",
                        TYPES[amount_ty].0,
                        self.random.below(TYPES[ty].1 as usize)
                    )
                } else {
                    self.int(amount_ty, depth)
                };
                format!("({} {op} {amount})", self.int(ty, depth))
            }
            8 => format!("(!{})", self.int(ty, depth)),
            9 if TYPES[ty].2 => format!("(-{})", self.int(ty, depth)),
            9..=11 => {
                let from = self.random.below(TYPES.len());
                format!("({} as {name})", self.int(from, depth))
            }
            12 => format!("({} as {name})", self.boolean(depth)),
            13 | 14 => {
                let (cond, then, otherwise) = (self.boolean(depth), self.int(ty, depth), self.int(ty, depth));
                format!("(if {cond} {{ {then} }} else {{ {otherwise} }})")
            }
            _ => format!("{{ let t = {}; t }}", self.int(ty, depth)),
        }
    }

    fn boolean(&mut self, depth: u32) -> String {
        if depth == 0 {
            return format!("bool_({})", self.random.chance(50));
        }
        let depth = depth - 1;
        match self.random.below(10) {
            0..=4 => {
                let ty = self.random.below(TYPES.len());
                let op = ["==", "!=", "<", "<=", ">", ">="][self.random.below(6)];
                format!("({} {op} {})", self.int(ty, depth), self.int(ty, depth))
            }
            5 => format!("({} && {})", self.boolean(depth), self.boolean(depth)),
            6 => format!("({} || {})", self.boolean(depth), self.boolean(depth)),
            7 => format!("(!{})", self.boolean(depth)),
            8 => {
                let op = ["&", "|", "^", "==", "<"][self.random.below(5)];
                format!("({} {op} {})", self.boolean(depth), self.boolean(depth))
            }
            _ => format!("bool_({})", self.random.chance(50)),
        }
    }

    /// A struct of random scalar fields, built in a shuffled order, passed through a function,
    /// changed a field at a time and combined with another, printing every field at each step.
    /// It comes first in the program, before any arithmetic that might panic, and uses only
    /// literals and operations that cannot fail, so it always runs.
    fn struct_part(&mut self) -> (String, String) {
        // At most four fields, so that `mix` takes at most the eight values that fit in registers.
        let fields: Vec<usize> = (0..2 + self.random.below(3))
            .map(|_| self.random.below(TYPES.len()))
            .collect();
        let declared: Vec<String> = fields
            .iter()
            .enumerate()
            .map(|(i, ty)| format!("f{i}: {}", TYPES[*ty].0))
            .collect();
        // Every field of the result depends on both arguments, so a field of either that arrived
        // in the wrong register shows up. (An earlier version returned `g ^ h ^ g`, which is `h`
        // whatever `g` holds, and so tested nothing about `g`.)
        let mixed: Vec<String> = (0..fields.len())
            .map(|i| format!("f{i}: g.f{i} ^ h.f{i}"))
            .collect();
        let items = format!(
            "struct G {{ {} }}\nfn pass(g: G) -> G {{ g }}\nfn mix(g: G, h: G) -> G {{ G {{ {} }} }}\nfn show_g(g: G) {{ {} }}",
            declared.join(", "),
            mixed.join(", "),
            (0..fields.len())
                .map(|i| format!("show(g.f{i} as i64);"))
                .collect::<String>()
        );
        let mut order: Vec<usize> = (0..fields.len()).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, self.random.below(i + 1));
        }
        let inits: Vec<String> = order
            .iter()
            .map(|i| format!("f{i}: {}", self.literal(fields[*i])))
            .collect();
        let mut part = format!(
            "let mut g = pass(G {{ {} }});\nshow_g(pass(G {{ {} }}));\n",
            inits.join(", "),
            inits.join(", ")
        );
        let changed = self.random.below(fields.len());
        part += &format!("g.f{changed} = {};\n", self.literal(fields[changed]));
        part += "let k = pass(g);\n";
        for i in 0..fields.len() {
            part += &format!("show(k.f{i} as i64);\n");
        }
        let others: Vec<String> = (0..fields.len())
            .map(|i| format!("f{i}: {}", self.literal(fields[i])))
            .collect();
        part += &format!("show_g(mix(pass(k), G {{ {} }}));\n", others.join(", "));
        (items, part)
    }

    fn program(&mut self) -> String {
        self.variables.clear();
        let (items, struct_part) = self.struct_part();
        let mut body = String::new();
        for index in 0..12 {
            let ty = self.random.below(TYPES.len());
            let name = format!("v{index}");
            let mutable = self.random.chance(50);
            let value = if index < 4 {
                self.literal(ty)
            } else {
                self.int(ty, 3)
            };
            let keyword = if mutable { "let mut" } else { "let" };
            body += &format!(
                "{keyword} {name}: {} = {value}; show({name} as i64);\n",
                TYPES[ty].0
            );
            if mutable {
                let op = ["+=", "&=", "|=", "^=", "=", "="][self.random.below(6)];
                body += &format!("{name} {op} {}; show({name} as i64);\n", self.int(ty, 2));
            }
            if self.random.chance(30) {
                body += &format!("show_b({});\n", self.boolean(3));
            }
            self.variables.push((name.clone(), ty));
            // A loop that keeps changing the variable: values have to survive from one turn to
            // the next, and around the temporaries each turn computes.
            if mutable && self.random.chance(40) {
                let (turns, update) = (2 + self.random.below(4), self.int(ty, 2));
                let keep = if self.random.chance(50) {
                    format!("if {} {{ continue; }}", self.boolean(2))
                } else {
                    String::new()
                };
                body += &format!(
                    "let mut turn{index} = 0; while turn{index} < {turns} {{ turn{index} += 1; {keep} \
                     {name} = {update}; show({name} as i64); }}\nshow({name} as i64);\n"
                );
            }
        }
        body += "0";
        program(&items, &format!("{struct_part}{body}"))
    }
}

fn generated(count: usize) -> Vec<String> {
    let mut generator = Generator {
        random: Random(0x9E37_79B9_7F4A_7C15),
        variables: Vec::new(),
    };
    (0..count).map(|_| generator.program()).collect()
}

/// How a program ended and what it printed.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    /// The exit status, if the program exited.
    status: Option<i32>,
    /// The signal that ended it, if one did. A stack overflow and a trap are different signals,
    /// and must not compare equal just because neither is an exit status.
    signal: Option<i32>,
    stdout: Vec<u8>,
}

fn run(executable: &Path) -> Result<Outcome, String> {
    run_command(Command::new(executable))
}

fn run_command(mut command: Command) -> Result<Outcome, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start {:?}: {error}", command.get_program()))?;
    // Output is read while the program runs. Reading only after it exits would leave a program
    // that prints more than a pipe holds waiting forever for room.
    let mut pipe = child.stdout.take().expect("stdout was piped");
    let reader = std::thread::spawn(move || {
        let mut stdout = Vec::new();
        std::io::Read::read_to_end(&mut pipe, &mut stdout).map(|_| stdout)
    });
    // The programs here finish at once. One that does not is a bug, not something to wait on.
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) => break status,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{:?} did not finish in 20 seconds",
                    command.get_program()
                ));
            }
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    };
    let stdout = reader
        .join()
        .expect("the reader does not panic")
        .map_err(|error| error.to_string())?;
    Ok(Outcome {
        status: status.code(),
        signal: std::os::unix::process::ExitStatusExt::signal(&status),
        stdout,
    })
}

/// Builds `src` with both compilers and runs both. Returns how the program ended, or a
/// description of the difference if the two builds behave differently.
fn compare(dir: &Path, index: usize, src: &str) -> Result<Outcome, String> {
    let file = dir.join(format!("program{index}.rs"));
    std::fs::write(&file, src).unwrap();
    let (by_rustc, by_grapsus) = (
        dir.join(format!("rustc{index}")),
        dir.join(format!("grapsus{index}")),
    );

    let rustc = Command::new("rustc")
        .args([
            "--edition",
            "2024",
            "-C",
            "panic=abort",
            "-C",
            "link-arg=-lSystem",
            "-A",
            "warnings",
        ])
        .arg(&file)
        .arg("-o")
        .arg(&by_rustc)
        .output()
        .expect("rustc should be runnable");
    if !rustc.status.success() {
        return Err(format!(
            "rustc refused the program:\n{}",
            String::from_utf8_lossy(&rustc.stderr)
        ));
    }
    let grapsus = Command::new(env!("CARGO_BIN_EXE_grapsus"))
        .args(["build", "--edition", "2024"])
        .arg(&file)
        .arg("-o")
        .arg(&by_grapsus)
        .output()
        .expect("grapsus should be runnable");
    if !grapsus.status.success() {
        return Err(format!(
            "grapsus refused the program:\n{}",
            String::from_utf8_lossy(&grapsus.stderr)
        ));
    }

    let (expected, actual) = (run(&by_rustc)?, run(&by_grapsus)?);
    if expected != actual {
        return Err(format!(
            "rustc's build: exit {:?}, signal {:?}, printed {:?}\ngrapsus's build: exit {:?}, signal {:?}, printed {:?}",
            expected.status,
            expected.signal,
            String::from_utf8_lossy(&expected.stdout),
            actual.status,
            actual.signal,
            String::from_utf8_lossy(&actual.stdout),
        ));
    }
    Ok(expected)
}

fn compare_all(name: &str, programs: &[String]) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let (next, panicked) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let differences = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(src) = programs.get(index) else { break };
                    match compare(&dir, index, src) {
                        Ok(outcome) if outcome.status == Some(101) => {
                            panicked.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(_) => {}
                        Err(difference) => differences.lock().unwrap().push((index, difference)),
                    }
                }
            });
        }
    });

    let mut differences = differences.into_inner().unwrap();
    differences.sort();
    let report: Vec<String> = differences
        .iter()
        .take(5)
        .map(|(index, difference)| format!("{}/program{index}.rs\n{difference}", dir.display()))
        .collect();
    assert!(
        differences.is_empty(),
        "{} of {} programs behave differently. The first few:\n\n{}",
        differences.len(),
        programs.len(),
        report.join("\n\n")
    );
    println!(
        "{name}: {} programs behave the same built by Grapsus and by rustc; {} of them end in a panic",
        programs.len(),
        panicked.into_inner()
    );
}

#[test]
fn written_programs_behave_as_rustc_builds_them() {
    compare_all("written", &written());
}

#[test]
fn generated_programs_behave_as_rustc_builds_them() {
    // `GRAPSUS_RUN_CASES` raises the count for a longer run by hand.
    let count = std::env::var("GRAPSUS_RUN_CASES").map_or(150, |count| {
        count.parse().expect("GRAPSUS_RUN_CASES must be a number")
    });
    compare_all("generated", &generated(count));
}

/// The comparison itself: two programs that print different things and die of different signals
/// are different, and nothing printed before the crash is lost. This is what a build that
/// crashes where `rustc`'s does not would look like.
#[test]
fn crashes_are_told_apart() {
    let shell = |script: &str| {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        run_command(command).unwrap()
    };
    let segv = shell("printf 1; kill -SEGV $$");
    let trap = shell("printf 99; kill -TRAP $$");
    assert_eq!(
        segv,
        Outcome {
            status: None,
            signal: Some(11),
            stdout: b"1".to_vec()
        }
    );
    assert_eq!(
        trap,
        Outcome {
            status: None,
            signal: Some(5),
            stdout: b"99".to_vec()
        }
    );
    assert_ne!(segv, trap);
}

/// A program may print more than a pipe holds (64 KiB here) without the test stalling.
#[test]
fn large_output_is_read_while_the_program_runs() {
    let mut command = Command::new("sh");
    command.args(["-c", "head -c 300000 /dev/zero"]);
    let outcome = run_command(command).unwrap();
    assert_eq!((outcome.status, outcome.stdout.len()), (Some(0), 300_000));
}
