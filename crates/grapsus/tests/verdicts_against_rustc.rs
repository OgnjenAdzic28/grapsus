//! Compares Grapsus's verdict on small programs with `rustc`'s.
//!
//! Each case says what should happen, and both compilers are held to it:
//!
//! - `Accept`: both accept the program.
//! - `Invalid`: `rustc` rejects it, and Grapsus rejects it as breaking a rule of Rust.
//! - `Unsupported`: `rustc` accepts it, and Grapsus refuses it as not supported yet. This is the
//!   promise that unsupported code is turned away, not miscompiled.
//! - `KnownGap`: `rustc` rejects it and Grapsus wrongly accepts it. These are the rules the
//!   README lists as not enforced. A case moves out of here when its rule is implemented, and
//!   the test fails until it is moved, so the list cannot go stale.
//!
//! Grapsus's verdict comes from the whole compiler, up to the object file, because one rule
//! (assigning to a variable that is not `mut`) is only judged on the control-flow graph.
//!
//! `rustc` is the one on `PATH`, which `rust-toolchain.toml` pins.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use grapsus_syntax::diagnostic::Reason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Accept,
    Invalid,
    Unsupported,
    KnownGap,
}
use Verdict::*;

const PRELUDE: &str = "\
#![no_std]
#![no_main]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
unsafe extern \"C\" {
    fn putchar(c: i32) -> i32;
    safe fn abs(x: i32) -> i32;
    fn abort() -> !;
}
";

const MAIN: &str = "#[unsafe(no_mangle)] pub extern \"C\" fn main() -> i32";

/// A program whose `main` has the given body.
fn body(body: &str) -> String {
    format!("{PRELUDE}{MAIN} {{ {body} }}\n")
}

/// A program with the given items next to a `main` that returns 0. `MAIN { ... }` in `items`
/// stands for a `main` with that body and replaces the default one.
fn items(items: &str) -> String {
    if items.contains("MAIN") {
        format!("{PRELUDE}{}\n", items.replace("MAIN", MAIN))
    } else {
        format!("{PRELUDE}{items}\n{MAIN} {{ 0 }}\n")
    }
}

fn cases() -> Vec<(Verdict, String)> {
    let mut cases = Vec::new();
    let mut add =
        |verdict, sources: &[String]| cases.extend(sources.iter().map(|source| (verdict, source.clone())));

    let enums = |source: &str| items(&format!("enum E {{ A, B }} {source}"));
    add(
        Accept,
        &[
            "MAIN { let e=E::A; match e { E::B=>1,E::A=>2 }; match e { E::A=>3,_=>4 } }",
            "MAIN { let e=E::A; let q=e; match e { _=>0 } }",
            "fn f(mut A:E) { match A { E::A=>{} E::B=>{} } }",
            "enum S { Only } fn f(s:S) { let q=s; match s { S::Only=>() } }",
            "fn f(e:E)->E { match e { E::A=>return E::B, _=>E::A } }",
            "MAIN { let mut e=E::A; let q=e; e=E::B; match e { E::A=>1, E::B=>2 } }",
            "struct S { e:E } fn f(s:S)->S { match s.e { E::A=>(),_=>() }; s }",
        ]
        .map(enums),
    );
    add(
        Invalid,
        &[
            "fn f(A:E) {}",
            "fn f(e:E){let A=e;}",
            "enum F { A,A }",
            "struct E {}",
            "MAIN { match E::A { E::A=>0 } }",
            "MAIN { match E::A {} }",
            "enum F { A } MAIN { match E::A { F::A=>1,_=>0 } }",
            "MAIN { match E::A { E::A=>true,_=>0 } }",
            "MAIN { let e=E::A; let q=e; match e { E::A=>1,_=>0 } }",
            "MAIN { let e=E::A; let q=e; let z=e; 0 }",
            "MAIN { let e=E::A; e=E::B; 0 }",
            "MAIN { let e=E::A; if e==E::B {1}else{0} }",
            "fn f(e:E,v:E){match e { E::A=>{let q=v;},_=>() }; let z=v; }",
        ]
        .map(enums),
    );
    add(
        Unsupported,
        &[
            "enum F { A=1 }",
            "enum F {}",
            "enum F { A{x:i32} }",
            "MAIN { E::A as i32 }",
            "MAIN { match E::A { E::A if true=>1,_=>2 } }",
            "MAIN { match E::A { E::A=>1,E::A=>2,_=>3 } }",
            "MAIN { match E::A { E::A | E::B=>0 } }",
        ]
        .map(enums),
    );

    add(
        Accept,
        &[
            "0",
            "return 0",
            "return 0;",
            "let x = 1; x",
            "let _x = 1; _x",
            "let x: u8 = 255; x as i32",
            "let x = 1u64; let y = x + 2; (y * 3) as i32",
            "let mut i = 0; while i < 10 { i += 1; } i",
            "let x = loop { break 5; }; x",
            "let x = if true { 1 } else { 2 }; x",
            "if true { return 1; } 0",
            "loop {}",
            "loop { return 3; }",
            "loop { break; } 0",
            "let a = -128i8; a as i32",
            "let a: i8 = -128; a as i32",
            "let a: i8 = -(128); a as i32",
            "let a = 1 << 3u8; a",
            "let a: u8 = 1; let b = a << 3i64; b as i32",
            "let a = true & false | true ^ false; a as i32",
            "let a = !0u8; let b = !true; a as i32 + b as i32",
            "let a = (255 + 1) as u8; a as i32",
            "let a = (0 - 1) as u8; a as i32",
            "let a = !0 as u8; a as i32",
            "let a = { 255 } as u8; a as i32",
            "let a = if true { 255 } else { 0 } as u8; a as i32",
            "let a = if true { 256 } else { 0 } as u8; a as i32",
            "let a = if true { 0 } else if false { 1 } else { 256 } as u8; a as i32",
            "let a = 255u16 as u8; a as i32",
            "let a = loop { break 256 } as u8; a as i32",
            "let x = 256; let a = x as u8; a as i32",
            "let a = -128 as i8; a as i32",
            "let a = 1; let b = a as u8; let c: u16 = a; b as i32 + c as i32",
            "unsafe { putchar(65) }",
            "unsafe { { putchar(65) } }",
            "abs(-3)",
            "unsafe { abs(-3) }",
            "unsafe { abort() }",
            "let x: i32 = unsafe { abort() }; x",
            "let x: i32 = return 1; x",
            "let _ = 5; 0",
            "let _: u8 = 5; 0",
            "let x = (); x; 0",
            "{ 1 }",
            "{ { 2 } }",
            "let x = { let y = 2; y + 1 }; x",
            "let x = 1; let x = x + 1; x",
            "let x = 5; { let x = true; if x { return 1; } } x",
            "let a = 1 < 2 && 3 >= 4 || true != false; a as i32",
            "let a = 1 == 1; a as i32",
            "let mut x = 1; x = 2; x += 3; x <<= 1; x -= 1; x *= 2; x /= 3; x %= 5; x >>= 1; x",
            "let mut x = 1; (x) = 2; ((x)) += 1; x",
            "let mut b = true; b &= false; b |= true; b ^= true; b as i32",
            "let mut x = 0; loop { x += 1; if x == 5 { break; } } x",
            "let mut x = 0; while x < 5 { x += 1; if x == 3 { continue; } } x",
            "let x = loop { break; }; x; 0",
            "if true { 1 } else { 2 }",
            "if true { 1 } else if false { 2 } else { 3 }",
            "while false {} 0",
            "let x: u64 = 18446744073709551615; (x >> 63) as i32",
            "let x = 0xff_u8; let y = 0b1010; let z = 0o17; (x as i32) + y + z",
            "let x = 2147483647; x",
            "let x: i64 = -9223372036854775808; (x >> 62) as i32",
            "(((1)))",
            "let x = 5 % 3 / 1 - 1 * 2; x",
            "let x = 1 + if true { 2 } else { 3 }; x",
            "let x = !(1 > 2); x as i32",
            "let a = true as u8; let b = true as bool; a as i32 + b as i32",
            "let a = 3 as i64 as u8 as i32; a",
            "let a = -1i32 as u32 as i32; a",
            "let a = -(1 + 2); a",
            "let a = - - 1; a",
            "let a = 1 - -1; a",
            "let x = 1; let y = if x == 1 { return 7 } else { 3 }; y",
            "let x: i32 = loop { break 1 }; x",
            "let x = loop { if true { break 1u8; } break 2; }; x as i32",
            "let mut x = 0; while { x += 1; x < 3 } {} x",
            "if false {} 0",
            "if false {} else {} 0",
            "; ; 0",
            "let x = 1;; x",
            "{}; 0",
            "{} 0",
            "unsafe {} 0",
            "unsafe { 1 }",
            "let c = 1 > 0; if c { 1 } else { 0 }",
            "let t = true; while t { break; } 0",
            "return if true { 1 } else { 2 };",
            "let x = 1u8; let y = x as i8; let z = -y; z as i32",
            "let x: isize = -1; let y: usize = x as usize; (y >> 60) as i32",
            "let a: bool = 1 == 1 && { true }; a as i32",
            "let a = { 5 } + 1; a",
            "let a = 1 as i32 + 2; a",
            "let a = (1 as i32) < 2; a as i32",
            "let a = 1 as i32 <= 2; a as i32",
            "0 as i32",
            "let a = 1u8; let b = 2u8; let c = (a < b) == true; c as i32",
            "/* a /* nested */ comment */ 0 /* and another */",
            "// a line comment\n 0",
            "let a = 1; let b = 2; let c = a&b|a^b; c",
            "let a = 1; let b = a<<2>>1; b",
            "let a = 5; let b = a>-1; b as i32",
            "let a = 5; let b = -a; b",
            "let x = true; let y = if x { 1 } else { 2 }; y",
            "let mut x = 3; x = { x + 1 }; x",
            "let x = (1 + 2) * 3; x",
            "let b = false || return 1; b as i32",
            "let b = true && loop {}; b as i32",
            "let x = 7; let y = loop { if x > 3 { break x * 2; } }; y",
            "loop { loop { break; } break; } 0",
            "let mut n = 0; loop { n += 1; if n < 3 { continue; } break; } n",
            "let x: u8 = 0; let y = x == 0 && x <= 5 && x >= 0 && x != 9; y as i32",
            "let x = 1i8; let y = 1i16; let z = 1i32; let w = 1i64; let v = 1isize; (x as i64 + y as i64 + z as i64 + w + v as i64) as i32",
            "let x = 1u8; let y = 1u16; let z = 1u32; let w = 1u64; let v = 1usize; (x as u64 + y as u64 + z as u64 + w + v as u64) as i32",
        ]
        .map(body),
    );
    add(
        Accept,
        &[
            "fn f() {}",
            "fn f() {} MAIN { f(); 0 }",
            "fn f() {} MAIN { let x: () = f(); x; 0 }",
            "pub fn f(a: i32, b: i32) -> i32 { a + b } MAIN { f(1, 2) }",
            "fn f(a: i32, b: i32,) -> i32 { a + b } MAIN { f(1, 2,) }",
            "MAIN { f(1) } fn f(a: i32) -> i32 { a }",
            "fn f(mut a: i32, _: bool) -> i32 { a += 1; a } MAIN { f(1, true) }",
            "fn fib(n: u32) -> u32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } } MAIN { fib(10) as i32 }",
            "fn even(n: u32) -> bool { if n == 0 { true } else { odd(n - 1) } } fn odd(n: u32) -> bool { if n == 0 { false } else { even(n - 1) } } MAIN { even(4) as i32 }",
            "fn die() -> ! { loop {} } MAIN { die() }",
            "fn die() -> ! { loop {} } MAIN { die(); }",
            "fn die() -> ! { loop {} } fn f() -> i32 { die() } MAIN { f() }",
            "fn die() -> ! { unsafe { abort() } }",
            "fn f() -> u8 { 300u16 as u8 }",
            "fn f(x: u8) -> u8 { x } MAIN { f(1 + 2) as i32 }",
            "fn f() -> i32 { return 1; }",
            "fn f() -> i32 { loop { break 1; } }",
            "fn f() -> i32 { if true { return 1; } else { return 2; } }",
            "fn f() -> i32 { if true { return 1; } else { return 2; }; }",
            "fn f() -> () { return; }",
            "fn f() { return (); }",
            "fn f() { return }",
            "fn f() { if true { return; } }",
            "fn f(x: i32) -> bool { x > 0 }",
            "extern \"C\" fn g(x: i32) -> i32 { x } MAIN { g(3) }",
            "pub extern \"C\" fn g() {}",
            "extern fn g() {}",
            "fn f(x: i32) -> i32 { x } MAIN { let f = 3; f }",
            "fn f(x: i32) -> i32 { x } MAIN { f(f(f(1))) }",
            "fn unit() {} fn f() -> i32 { unit(); unit(); 1 }",
            "unsafe extern \"C\" { fn getchar() -> i32; pub fn rand() -> i32; unsafe fn free_all(); safe fn labs(x: i64) -> i64; }",
            "unsafe extern \"C\" {} unsafe extern {}",
            "fn f(_: i32, _: i32) {}",
            "MAIN { main_helper() } fn main_helper() -> i32 { 4 }",
        ]
        .map(items),
    );

    add(
        Invalid,
        &[
            "",
            "1u8",
            "true",
            "let x: u8 = 256; 0",
            "let a = 256 as u8; a as i32",
            "let a = (256) as u8; a as i32",
            "let a = -1 as u8; a as i32",
            "let a = -(1) as u8; a as i32",
            "let a = { 256 } as u8; a as i32",
            "let a = unsafe { 256 } as u8; a as i32",
            "let a = !256 as u8; a as i32",
            "let a = 128 as i8; a as i32",
            "let x = 2147483648; 0",
            "let x: i8 = -129; 0",
            "let x = 128i8; 0",
            "let x: u8 = -1; 0",
            "let x = -1u8; 0",
            "let x: bool = 1; 0",
            "let x: i32 = true; x",
            "let x: u8 = 1u16; 0",
            "let x = 1u8 + 1u16; 0",
            "let x = 1 + true; 0",
            "let x = true + true; 0",
            "let x = !(); 0",
            "let x = -true; 0",
            "let x = 1 && 2; 0",
            "if 1 {} 0",
            "while 1 {} 0",
            "let x = 1 as bool; 0",
            "let x = true as u8 as bool; 0",
            "let x = () as i32; 0",
            "y",
            "f()",
            "let x = 1; x()",
            "putchar(65)",
            "abs()",
            "abs(1, 2)",
            "abs(true)",
            "break; 0",
            "continue; 0",
            "while true { break 1; } 0",
            "loop { while break {} }",
            "loop { while continue {} }",
            "return;",
            "if true { 1 }",
            "if true { 1 } 0",
            "if true { 1 } else { true }",
            "let x = if true { 1 }; 0",
            "{ 1 } 0",
            "let x = loop { break 1; break true; }; 0",
            "1 = 2; 0",
            "abs = 1; 0",
            "let x = 1 < 2 < 3; 0",
            "let x = 1 == 2 == true; 0",
            "let a = 1u8; let b = 2u8; let c = a < b == true; c as i32",
            "let x = 1 as i32 < 2; 0",
            "let x = 1 as i32 << 2; 0",
            "let x = 1 +; 0",
            "let = 1; 0",
            "let x 1; 0",
            "(1; 0",
            "1 1",
            "let fn = 1; 0",
            "let x = 0b12; 0",
            "let x = 0x; 0",
            "let x = 1foo; 0",
            "let x = 340282366920938463463374607431768211456; 0",
            "let x: i33 = 1; 0",
            "let x: u8 = 1; let y: u16 = x; 0",
            "let a = 1u8; let b = a << true; 0",
            "let a = 1u8 == 1u16; 0",
            "let a = 1 == true; 0",
            "let a = () == 1; 0",
            "let a = 1 ` 2; 0",
            "let a = k#a; 0",
            "/* unterminated",
            "let x: () = 1; 0",
            "let x = 1; let y: bool = x; let z: u8 = x; 0",
            "let x = 1u8; let y = -x; 0",
            "let x = 1; let y = -x; let z: u32 = y; 0",
            "while true { 1 } 0",
            "loop { 1 }",
            "let x: i32 = loop { break; }; x",
            "let mut x = 1; x = true; x",
            "let mut x = 1u8; x += 1u16; 0",
            "let mut x = true; x += true; 0",
            "let mut x = 1; x += true; 0",
            "let x = 1 + (); 0",
            "0 0",
            "unsafe 0",
            "let x = (1; 0",
            "let x = 5; x = ; 0",
            "let x = 1 as; 0",
            "if true { 0 } else",
            "let x = 08 + 0o8; 0",
        ]
        .map(body),
    );
    add(
        Invalid,
        &[
            "fn f() {} fn f() {}",
            "fn putchar() {}",
            "unsafe extern \"C\" { fn abs(x: i32) -> i32; }",
            "fn f(a: i32, a: i32) {}",
            "fn f() -> i32 {}",
            "fn f() -> ! {}",
            "fn f() -> ! { 1 }",
            "fn f() -> i32 { while true { return 1; } }",
            "fn f() -> i32 { loop { if true { break; } } }",
            "fn f() -> i32 { if true { return 1; } }",
            "extern \"C\" { fn f(); }",
            "unsafe extern \"C\" { fn f(mut x: i32); }",
            "fn f(x: i32) {} MAIN { f(1u8); 0 }",
            "fn f(x: i32) {} MAIN { f(); 0 }",
            "fn f() -> i32 { 1 } MAIN { f() + true }",
            "fn f() {} MAIN { f() }",
            "fn f() {} MAIN { let x: i32 = f(); x }",
            "fn f(x: i32) -> u8 { x }",
            "fn f() { return 1; }",
            "fn f() -> i32 { return; }",
            "fn f() -> i32 { true }",
            "fn f(x) {}",
            "fn f(x: i32) -> { x }",
            "fn () {}",
            "fn f() }",
            "fn f() { ",
            "pub pub fn f() {}",
            "1",
            "fn f(x: i32) -> i32 { y }",
            "fn f() { g(); }",
            "fn f(_: i32) -> i32 { _ }",
        ]
        .map(items),
    );
    add(
        Invalid,
        &[
            // No panic handler, two panic handlers, a handler that returns.
            format!("#![no_std]\n#![no_main]\n{MAIN} {{ 0 }}\n"),
            format!(
                "{PRELUDE}#[panic_handler]\nfn other(_: &core::panic::PanicInfo) -> ! {{ loop {{}} }}\n{MAIN} {{ 0 }}\n"
            ),
            format!(
                "#![no_std]\n#![no_main]\n#[panic_handler]\nfn panic(_: &core::panic::PanicInfo) {{}}\n{MAIN} {{ 0 }}\n"
            ),
            // Edition 2024 wants `unsafe(no_mangle)`.
            format!("{PRELUDE}#[no_mangle] pub extern \"C\" fn main() -> i32 {{ 0 }}\n"),
        ],
    );

    add(
        Unsupported,
        &[
            "let x = 1.5; 0",
            "let x = 1e3; 0",
            "let x = 1f32; 0",
            "let c = 'a'; 0",
            "let s = \"hi\"; 0",
            "let s = b\"hi\"; let b = b'a'; 0",
            "let x: u128 = 1; 0",
            "let x = 1u128; 0",
            "let x: f64 = 1 as f64; 0",
            "let t = (1, 2); 0",
            "let a = [1, 2]; 0",
            "let x; x = 1; x",
            "let r = &1; 0",
            "let f = || 1; 0",
            "match 1 { _ => 0 }",
            "for _ in 0..3 {} 0",
            "let x = abs; 0",
            "let x = 1..2; 0",
            "'a: loop { break 'a; } 0",
            "let x = () == (); 0",
            "if let _ = 1 {} 0",
            "let x = 1i32.pow(2); x",
            "let x = i32::MAX; 0",
            "let x = core::mem::size_of::<u8>(); 0",
            "let r#x = 1; 0",
            "fn inner() {} 0",
            "const X: i32 = 1; X",
            "#[allow(unused)] let x = 1; 0",
            "let (a, b) = (1, 2); 0",
            "let ref x = 1; 0",
            "let x: (i32,) = (1,); 0",
            "let x: &i32 = &1; 0",
            "let x = (abs)(1); x",
            "let x = unsafe { core::hint::unreachable_unchecked() }; x",
            "struct S; 0",
            "use core::mem; 0",
            "let x = 1 as char; 0",
            "let x = 1 as usize as *const u8; 0",
            "let Some(x) = Some(1) else { return 0 }; x",
            "let x = if true { 1i32 } else { 2 }.pow(2); x",
            "let x = const { 1 }; x",
            "_ = 1; 0",
        ]
        .map(body),
    );
    add(
        Unsupported,
        &[
            "struct S;",
            "enum E { A(i32) }",
            "use core::mem;",
            "const X: i32 = 1;",
            "static X: i32 = 1;",
            "mod m {}",
            "fn f<T>(x: T) {}",
            "fn f(x: &i32) {}",
            "fn f(x: (i32, i32)) {}",
            "fn f() -> [u8; 2] { [0, 0] }",
            "unsafe fn f() {}",
            "pub(crate) fn f() {}",
            "const fn f() {}",
            "/// documented\nfn f() {}",
            "#[inline] fn f() {}",
            "#[allow(dead_code)] fn f() {}",
            "trait T {}",
            "impl S {} struct S;",
            "type T = i32;",
            "macro_rules! m { () => {} }",
            "unsafe extern \"C\" { fn printf(format: *const u8, ...) -> i32; }",
            "unsafe extern \"C\" { static X: i32; }",
            "unsafe extern \"C\" { #[link_name = \"abs\"] fn f(x: i32) -> i32; }",
            "extern \"system\" fn f() {}",
            "#[unsafe(no_mangle)] pub extern \"C\" fn other() {}",
            "fn f(x: i32) -> i32 where i32: Copy { x }",
        ]
        .map(items),
    );
    add(
        Unsupported,
        &[
            // The standard library.
            "fn main() {}\n".to_string(),
            "fn main() { println!(\"hello\"); }\n".to_string(),
            // A panic handler that looks at its argument.
            format!(
                "#![no_std]\n#![no_main]\n#[panic_handler]\nfn panic(info: &core::panic::PanicInfo) -> ! {{ loop {{}} }}\n{MAIN} {{ 0 }}\n"
            ),
            format!(
                "#![no_std]\n#![no_main]\n#![allow(unused)]\n#[panic_handler]\nfn panic(_: &core::panic::PanicInfo) -> ! {{ loop {{}} }}\n{MAIN} {{ 0 }}\n"
            ),
        ],
    );

    // Deep but allowed trees must not overflow the checker's stack.
    add(
        Accept,
        &[
            body(&format!("let x = 1{}; x", " + 0".repeat(500))),
            body(&format!("let x = {}1{}; x", "(".repeat(140), ")".repeat(140))),
        ],
    );
    add(
        Unsupported,
        &[body(&format!(
            "let x = {}1{}; x",
            "(".repeat(200),
            ")".repeat(200)
        ))],
    );

    // Rules Grapsus does not enforce yet. See the module documentation.
    add(
        KnownGap,
        &[
            // rustc's lints for arithmetic that is certain to fail.
            "let x: u8 = 255 + 1; x as i32",
            "let x = 1 / 0; x",
            "let x = 1 % 0; x",
            "let x = 1i32 << 40; x",
            "let x = -(-128i8); x as i32",
            "let x = 2147483647 + 1; x",
        ]
        .map(body),
    );

    // Assigning to a variable that is not `mut`. rustc judges this on the control-flow graph:
    // an assignment that can never run is not an error, and one behind a condition that is
    // always false still is.
    add(
        Invalid,
        &[
            "let x = 1; x = 2; x",
            "let x = 1; x += 2; x",
            "let x = 1; (x) = 2; x",
            "let _x = 1; _x = 2; 0",
            "let x = 1; if false { x = 2; } x",
            "let x = 1; while false { x = 2; } x",
            "let x = 1; false && { x = 2; true }; x",
            "let x = 1; { x = 2; } x",
            "let x = 1; let y = { x = 2; 3 }; x + y",
            "let mut x = 1; x = 2; let y = x; y = 3; y",
            "let x = 1; loop { x += 1; break; } x",
            "let x = true; x &= false; x as i32",
        ]
        .map(body),
    );
    add(
        Invalid,
        &[
            "fn f(x: i32) { x = 1; }",
            "fn f(a: i32, mut b: i32) -> i32 { b += 1; a = b; a }",
        ]
        .map(items),
    );
    add(
        Accept,
        &[
            "let x = 1; let x = 2; x",
            "let x = 1; return x; x = 2;",
            "let x = 1; loop {} x = 2;",
            "let x = 1; if true { return 0; } else { return 1; } x = 2;",
            "let x = 1; x = return 3;",
            "let x = 1; unsafe { abort() }; x = 2; 0",
            "let x = 1; loop { break; x = 2; } x",
            "let x = 1; while true { continue; x = 2; } x",
            "let x = 1; loop { return x; x += 1; }",
        ]
        .map(body),
    );
    add(
        Accept,
        &[
            "fn f(mut a: i32, b: i32) -> i32 { a = b; a }",
            "fn die() -> ! { loop {} } MAIN { let x = 1; die(); x = 2; 0 }",
        ]
        .map(items),
    );

    // Found by probing: programs whose verdict was not obvious until rustc gave it.
    add(
        Accept,
        &[
            "MAIN { let x: u8 = loop { break return 1; }; 0 }",
            "MAIN { while true { return 1; } 0 }",
            "MAIN { let x: i32 = { return 1; }; x }",
            "MAIN { let x: i32 = { return 1 }; x }",
            "MAIN { let x: i32 = { loop {}; }; x }",
            "MAIN { let x: i32 = if true { return 1; } else { 2 }; x }",
            "MAIN { true && return 1; 0 }",
            "MAIN { let x = true && (return 1); 0 }",
            "MAIN { let mut x = 1; x = return 3; }",
            "MAIN { let x: () = while true {}; 0 }",
            "MAIN { let x: () = loop { break; }; 0 }",
            "MAIN { let x: () = if true {}; 0 }",
            "MAIN { let x: () = { 1; }; 0 }",
            "MAIN { let mut x = 1; x = 2u8; x as i32 }",
            "MAIN { let x = 1; let y = x + 2u64; y as i32 }",
            "MAIN { let x = 1u8 << 2u64 >> 1i8; x as i32 }",
            "MAIN { let x = 1 << 1 << 1; x }",
            "MAIN { let x = !1 == -2; x as i32 }",
            "MAIN { let x = 255u8 as i8; x as i32 }",
            "MAIN { unsafe { putchar(1); } 0 }",
            "MAIN { let x = unsafe { putchar(1) } + 1; x }",
            "MAIN { let abs = 3; abs }",
            "MAIN { let mut x = 1; x += x; x }",
            "MAIN { let x = (1); let y = ((x)); y }",
            "MAIN { let x = (); let y: () = x; 0 }",
            "MAIN { let x = 1_000; x }",
            "MAIN { let x = 0x_ff; x }",
            "MAIN { let x = 0b_1; x }",
            "MAIN { let x = 1__; x }",
            "MAIN { let x = 0o7_i8; 0 }",
            "MAIN { let x = 0xFFFF_FFFFu32; 0 }",
            "MAIN { if true { 1 } else { 2 }; 0 }",
            "MAIN { unsafe { 1 }; 0 }",
            "MAIN { loop { break 1; }; 0 }",
            "MAIN { { 1 }; 0 }",
            "MAIN { let x = if true { 1 } else { 2 } + 3; x }",
            "MAIN { -1 }",
            "MAIN { !0 }",
            "MAIN { !true as i32 }",
            "MAIN { return 1 + 2 }",
            "MAIN { return (1) }",
            "MAIN { loop { break 1 } }",
            "MAIN { loop { break (); }; 0 }",
            "MAIN { let x: i32 = loop { break (1); }; x }",
            "MAIN { while true { continue; } 0 }",
            "MAIN { let x = 08; x }",
            "MAIN { let x: bool = !!true; x as i32 }",
            "MAIN { let x = - - - 1; x }",
            "MAIN { let x = true < false; x as i32 }",
            "MAIN { let x = true == (1 == 1); x as i32 }",
            "MAIN { let x = 1 > 2 || 3 < 4; x as i32 }",
            "MAIN { let x = 1 | 2 == 3; x as i32 }",
            "MAIN { let x = 1 & 2 == 2; x as i32 }",
            "MAIN { let x = 1 + 2 << 3 & 4; x }",
            "MAIN { let x = 1 << 2 + 3; x }",
            "MAIN { let x = 2 * -3; x }",
            "MAIN { let x = 1 -1; x }",
            "MAIN { let x = 1 as u8 + 1; x as i32 }",
            "MAIN { let x = -1 as i8 as u8; x as i32 }",
            "MAIN { let x = 1 as u8 as i8 as u16 as i64 as usize as isize as u32 as i16 as u64; x as i32 }",
            "MAIN { let x = true as i32 + false as i32; x }",
            "MAIN { let x = (true) as u8 as i32; x }",
            "MAIN { let x = 1 as i32 as i32; x }",
            "MAIN { let mut x = 0; x = x + 1; let _y = x = 2; x }",
            "MAIN { let x = 5; let y = x == 5 as i32; y as i32 }",
            "MAIN { let x = if true { 1 } else { 2 } as u8; x as i32 }",
            "MAIN { let x = (if true { 1 } else { 2 }) as u8; x as i32 }",
            "MAIN { let x = 1; let y = -x as u8; y as i32 }",
            "MAIN { let x = !0 as u64 as i32; x }",
            "MAIN { let x = -(-1) as i8; x as i32 }",
            "MAIN { loop { if true { break 1 } else { break 2 } } }",
            "MAIN { loop { let x = 1; if x > 0 { break x; } } }",
            "MAIN { let mut x = 1u8; x <<= 2u64; x as i32 }",
            "MAIN { let mut x = 1; (x += 1); x }",
            "MAIN { let mut x = 1; let y = x += 1; y; x }",
            "fn f() -> i32 { { return 1; } }",
            "fn f() -> i32 { loop {}; }",
            "fn f() -> i32 { if true { return 1 } else { loop {} } }",
            "fn f() -> i32 { if (return 1) { 2 } else { 3 } }",
            "fn f() -> i32 { return 1;; }",
            "fn f() -> i32 { (return 1); }",
            "fn f() -> i32 { let x: i32 = return 1; }",
            "fn f() -> bool { return true || loop {}; }",
            "fn f(x: bool) -> i32 { if x { 1 } else { return 2; } }",
            "fn f() -> i32 { unsafe { abort() } }",
            "fn f() -> i32 { unsafe { abort(); } }",
            "fn f(x: i32) -> i32 { let x = x + 1; x }",
            "fn f() { f() }",
            "fn f() -> i32 { f() + 1 }",
            "fn f(x: ()) {} MAIN { f(()); 0 }",
            "fn f() -> () {}",
            "fn f() -> i32 { loop { break; }; loop {} }",
            "fn f() -> i32 { while true { return 1; }; loop {} }",
            "fn f() -> i32 { let mut i = 0; loop { i += 1; if i > 3 { return i; } } }",
            "fn f() -> ! { loop {} } fn g() -> i32 { f(); }",
            "fn f() -> ! { loop {} } fn g() -> i32 { if true { f() } else { 1 } }",
            "fn f() -> ! { loop {} } fn g() -> ! { f() }",
            "fn f() -> ! { loop {} } fn g() -> ! { f(); }",
            "fn f() -> ! { return loop {} }",
            "fn f() -> i32 { if true { 1 } else { 2 } }",
            "fn f(a: i32) -> i32 { a } MAIN { f(return 1) }",
            "fn f(a: i32, b: i32) -> i32 { a } MAIN { f(return 1, loop {}) }",
            "fn f(a: u8) -> u8 { a } MAIN { let x = 5; f(x); let y: u8 = x; 0 }",
            "fn f(a: i8) -> i8 { a } MAIN { f(-128) as i32 }",
            "unsafe extern \"C\" { fn f(a: i32, a: i32); }",
            "unsafe extern \"C\" { fn f(_: i32, _: i32); }",
            "unsafe extern \"C\" { fn f() -> !; safe fn g(); } MAIN { g(); unsafe { f() } }",
            "unsafe extern \"C\" { safe fn g() -> bool; } MAIN { if g() { 1 } else { 0 } }",
            "/* MAIN */ #[unsafe(no_mangle)] extern \"C\" fn main() -> i32 { 0 }",
        ]
        .map(items),
    );
    add(
        Invalid,
        &[
            "MAIN { let x = (return 1) + 1; x }",
            "MAIN { let x = -(return 0); x }",
            "MAIN { let x: i32 = { loop {} ; 5u8 }; x }",
            "MAIN { let x: i32 = if true { loop {} }; x }",
            "MAIN { { let y = 1; } y }",
            "MAIN { let x = x; 0 }",
            "MAIN { let x = 300; let y: u8 = x; 0 }",
            "MAIN { let x = true << 1; 0 }",
            "MAIN { let x = 1 == 1 && 2 < 3 == true; 0 }",
            "MAIN { let a = 1; let b = a as bool; 0 }",
            "MAIN { let x = - 1u8 as i8; 0 }",
            "MAIN { let x = 256u8 as i32; x }",
            "MAIN { if true { putchar(1); } 0 }",
            "MAIN { let abs = 3; abs(1) }",
            "MAIN { let mut x = 1; x = x = 2; 0 }",
            "MAIN { let x = 1 as !; 0 }",
            "MAIN { let x = 0xffi8; 0 }",
            "MAIN { let x = 0xFFFF_FFFF; 0 }",
            "MAIN { let a = 1 < 2 == (3 > 4); 0 }",
            "MAIN { if true { 1 } else { 2 } 0 }",
            "MAIN { unsafe { 1 } 0 }",
            "MAIN { loop { break 1; } 0 }",
            "MAIN { if true { 1 } else { 2 } + 3 }",
            "MAIN { let x = 1; { x } + 1 }",
            "MAIN { let x = true | 1 == 1; x as i32 }",
            "MAIN { let x = 1; x; }",
            "MAIN { 1; }",
            "MAIN { if true { 0 } else { 1 } as i32 }",
            "MAIN { let x: u32 = -1 as u32; 0 }",
            "MAIN { let x = { -1 } as u8; 0 }",
            "MAIN { let x = -{ 1 } as u8; 0 }",
            "MAIN { let x = (-(1)) as u8; 0 }",
            "MAIN { let x = 1u8 as bool; 0 }",
            "MAIN { break }",
            "MAIN { let mut x = 1; x <<= true; x }",
            "MAIN { let mut b = true; b &= 1; 0 }",
            "MAIN { let mut b = true; b <<= 1; 0 }",
            "MAIN { let mut x = 1; x -= return 2; x }",
            "MAIN { let mut x = 1; let y: i32 = x += 1; x }",
            "fn f() -> i32 { return 1; 2u8 }",
            "fn f() -> i32 { loop {} ; () }",
            "fn f() -> i32 { if return 1 {} }",
            "fn f() -> i32 { 1; }",
            "fn f() -> i32 { loop { return 1; break; } }",
            "fn f() -> i32 { while true {} }",
            "fn f() -> i32 { g() } fn g() -> u8 { 1 }",
            "fn f() -> ! { loop {} } fn g() -> i32 { 1 + f() }",
            "fn f() -> ! { loop { break; } }",
            "fn f() -> ! { g() } fn g() {}",
            "fn f() -> i32 { if true { 1 } else { 2 }; }",
            "fn f() -> u8 { if true { 1 } else { 256 } }",
            "fn f(a: u8) -> u8 { a } MAIN { f(256) as i32 }",
            "fn f(a: i8) -> i8 { a } MAIN { f(-129) as i32 }",
            "MAIN { let x = (return 1) & 1; x }",
            "MAIN { let x = 1 << (return 1); x }",
            "MAIN { let x = true | (return 1); 0 }",
            "MAIN { let x = (return 1) == 1; 0 }",
            "MAIN { let x = 1 as (); 0 }",
            "MAIN { let x = true as (); 0 }",
            "MAIN { let x = 1 + as; 0 }",
            "MAIN { let mut x = 1; x <<= return 2; x }",
            "MAIN { let x = (return 1) < 2; 0 }",
        ]
        .map(items),
    );
    add(
        Unsupported,
        &[
            "MAIN { let x: i32 = (return 1) as i32; x }",
            "MAIN { let x = !loop {}; 0 }",
            "MAIN { let _x = loop {}; 0 }",
            "MAIN { let _ = loop {}; 0 }",
            "MAIN { let x = loop { break return 1; }; 0 }",
            "MAIN { let x = { return 1; }; 0 }",
            "MAIN { let x: ! = loop {}; 0 }",
            "MAIN { let x: i32 = 1 as _; x }",
            "MAIN { let x: _ = 1; x }",
            "MAIN { let x = return 1 + 2; 0 }",
            "MAIN { let x = 1; let y = &x; 0 }",
            "fn f(x: !) {}",
            "fn f() -> ! { loop {} } fn g() -> i32 { let x = f(); x }",
            "unsafe extern \"C\" { fn f(x: !); }",
            "MAIN { let x = (return 1) == (return 2); 0 }",
            "MAIN { let x = () as (); 0 }",
            "MAIN { let x = (return 1) as !; 0 }",
            "/* MAIN */ pub extern \"C\" fn main() -> i32 { 0 }",
            "/* MAIN */ #[unsafe(no_mangle)] pub extern \"C\" fn main() {}",
            "/* MAIN */ #[unsafe(no_mangle)] pub extern \"C\" fn main(argc: i32) -> i32 { argc }",
            "/* MAIN */ #[unsafe(no_mangle)] pub fn main() -> i32 { 0 }",
            "/* MAIN */ fn main() -> i32 { 0 }",
        ]
        .map(items),
    );
    add(Invalid, &["MAIN { let x = 1; x += 1; x }"].map(items));

    // Unreachable code. rustc decides the type of a block with no final expression from whether
    // a statement in it never completes, and it starts that question afresh for every
    // expression: `return 1; {}` is an error because the `{}` is a `()`.
    add(
        Accept,
        &[
            "fn f() -> i32 { return 1; ; }",
            "fn f() -> i32 { return 1; {}; }",
            "fn f() -> i32 { let x: i32 = { return 1; {}; }; x }",
            "fn f() -> i32 { if true { return 1; {}; } else { 2 } }",
            "fn f() -> i32 { loop { return 1; {} } }",
            "fn f() -> i32 { { return 1; }; }",
            "fn f() -> i32 { { { return 1; } } }",
            "fn f() -> i32 { { { return 1; }; } }",
            "fn f() -> i32 { unsafe { return 1; } }",
            "fn f() -> i32 { unsafe { return 1; }; }",
            "fn f() -> i32 { let _a = 1; return 1; }",
            "fn f() -> i32 { return 1; let _a = 1; }",
            "fn f() -> i32 { loop {} }",
            "fn f() -> i32 { loop { loop {} } }",
            "fn f() -> i32 { loop { break; } loop {} }",
            "fn f() -> i32 { while true { loop {} } loop {} }",
            "fn f() -> i32 { if true { loop {} } loop {} }",
            "fn f() -> i32 { let x = 1; if x == 1 { return 2; } else { loop {} } }",
            "fn f() -> i32 { let x = 1; if x == 1 { return 2; } else { loop {} }; }",
            "fn f() -> i32 { let x = 1; { if x == 1 { return 2; } else { loop {} } } }",
            "fn f() -> i32 { let _b = (return 1) && true; }",
            "fn f() -> i32 { g(return 1); } fn g(_: i32) {}",
            "fn f() -> i32 { g(return 1) } fn g(_: i32) -> i32 { 1 }",
            "fn f() -> i32 { let mut x = 1; x = return 2; }",
            "fn f() -> i32 { loop { break return 1; } }",
            "fn f() -> i32 { if { return 1; } { 1 } else { 2 } }",
            "MAIN { let drop = 1; drop }",
            "fn drop(x: i32) -> i32 { x } MAIN { drop(1) }",
            "fn Some(x: i32) -> i32 { x } MAIN { Some(1) }",
        ]
        .map(items),
    );
    add(
        Invalid,
        &[
            "fn f() -> i32 { return 1; {} }",
            "fn f() -> i32 { loop {} {} }",
            "fn f() -> i32 { return 1; if true {} }",
            "fn f() -> i32 { return 1; while true {} }",
            "fn f() -> i32 { return 1; loop { break; } }",
            "fn f() -> i32 { return 1; unsafe {} }",
            "fn f() -> i32 { return 1; () }",
            "fn f() -> i32 { return 1; {} {} }",
            "fn f() -> i32 { let x: i32 = { return 1; {} }; x }",
            "fn f() -> i32 { if true { return 1; {} } else { 2 } }",
            "fn f() -> i32 { { return 1; } {} }",
            "fn f() -> i32 { if true { return 1; } else { return 2; } {} }",
            "fn f() -> i32 { return 1; let _a: i32 = {}; }",
            "fn f() -> i32 { while true { loop {} } }",
            "fn f() -> i32 { true && return 1; }",
            "fn f() -> i32 { (true && return 1); }",
            "fn f() -> i32 { let _b = true && return 1; }",
            "fn f() -> i32 { g(return 1) } fn g(_: i32) {}",
            "fn f() -> i32 { let mut x = 1; x += { return 2; }; }",
            "fn f() -> i32 { while { return 1; } {} }",
            "fn f() -> i32 { while (return 1) {} }",
            "fn f() -> i32 { if (return 1) {} }",
            "fn f() -> i32 { if { return 1; } {} else {} }",
            "MAIN { nope(1); 0 }",
        ]
        .map(items),
    );
    add(
        Unsupported,
        &[
            "fn f() -> i32 { (return 1, ).0 }",
            "fn f() -> i32 { let _x: i32 = (return 2) as i32; }",
            "fn f() -> i32 { return { return 1; }; }",
            "fn f() -> i32 { loop { break { return 1; }; } }",
            "fn f() -> i32 { let _x: () = loop { break { return 1; }; }; }",
            "fn f() -> i32 { !return 1; }",
            "fn f() -> i32 { let _x = !return 1; }",
            "MAIN { drop(1); 0 }",
            "MAIN { let _x = Some(1); 0 }",
        ]
        .map(items),
    );

    // What rustc does to the file before lexing it, and names Grapsus does not take yet.
    add(
        Accept,
        &[
            format!("\u{feff}{}", body("0")),
            format!("#!/usr/bin/env run\n{}", body("0")),
        ],
    );
    add(Unsupported, &[body("let caf\u{e9} = 1; caf\u{e9}")]);

    // A variable declared inside a loop is new on every turn, so moving it each time is fine.
    add(
        Accept,
        &[
            "struct P { x: i32 } MAIN { let mut n = 0; loop { let p = P { x: n }; let q = p; n += q.x + 1; if n > 5 { break; } } n }",
            "struct P { x: i32 } fn eat(p: P) -> i32 { p.x } MAIN { let mut i = 0; while i < 3 { let p = P { x: i }; i += eat(p) + 1; } i }",
            "struct P { x: i32 } MAIN { let mut p = P { x: 1 }; let mut i = 0; while i < 3 { let q = p; p = P { x: q.x + 1 }; i += 1; } p.x }",
        ]
        .map(items),
    );
    add(
        Invalid,
        &["struct P { x: i32 } MAIN { let mut p = P { x: 1 }; let mut i = 0; while i < 3 { let q = p; if i == 1 { p = P { x: 0 }; } i += 1; } 0 }"]
            .map(items),
    );
    // rustc 1.100 accepts this program, though in another it calls a field of type `!`
    // experimental. See check.rs.
    add(Unsupported, &["struct P { x: ! } MAIN { 0 }"].map(items));
    // A struct literal may be the value of a `break` or `return` inside a condition.
    add(Accept, &[
        "struct P { x: i32, y: i32 } MAIN { loop { if break P { x: 5, y: 2 } {} }; 0 }",
        "struct P { x: i32, y: i32 } MAIN { let p = loop { if break P { x: 5, y: 2 } {} }; p.x }",
        "struct P { x: i32, y: i32 } MAIN { if return P { x: 1, y: 2 }.x {} 0 }",
        "struct P { x: i32, y: i32 } fn f() -> P { while return P { x: 1, y: 2 } {} P { x: 0, y: 0 } } MAIN { f().x }",
        "struct P { x: i32 } MAIN { if return 1 {} 0 }",
    ].map(items));
    add(
        Invalid,
        &[
            "struct P { x: i32, y: i32 } MAIN { let x = 1; if return x {} 0 }",
            "struct P { x: i32, y: i32 } MAIN { let x = 1; if return x { } else { } }",
            "struct P { x: i32, y: i32 } MAIN { loop { while break {} } 0 }",
            "struct P { x: i32, y: i32 } MAIN { let p = loop { while break P { x: 1, y: 1 } {} }; p.y }",
        ]
        .map(items),
    );
    add(
        Unsupported,
        &[
            "struct P { x: i32 } fn f(r: r#P) -> i32 { r.x } MAIN { f(P { x: 1 }) }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; { p }.x }",
            "struct P { x: i32 } MAIN { let p = self::P { x: 1 }; 0 }",
        ]
        .map(items),
    );
    // Nesting deeper than Grapsus takes, and a long chain that it does take.
    add(
        Unsupported,
        &[items(&format!(
            "struct N0 {{ x: i32 }} {} MAIN {{ 0 }}",
            (1..65)
                .map(|i| format!("struct N{i} {{ a: N{} }}", i - 1))
                .collect::<String>()
        ))],
    );
    add(
        Accept,
        &[items(&format!(
            "struct N0 {{ x: i32 }} {} fn f(n: N63) -> i32 {{ n{}.x }} MAIN {{ 0 }}",
            (1..64)
                .map(|i| format!("struct N{i} {{ a: N{} }}", i - 1))
                .collect::<String>(),
            ".a".repeat(63)
        ))],
    );
    // Nesting doubles the size at every level: 2^40 scalars. Refused, not built.
    add(
        Unsupported,
        &[items(&format!(
            "struct A0 {{ x: i32 }} {} fn f(p: A40) {{}}",
            (1..=40)
                .map(|i| format!("struct A{i} {{ a: A{}, b: A{} }}", i - 1, i - 1))
                .collect::<String>()
        ))],
    );

    // Structs, and the rule that a moved value is not used again (rung 2a). Verdicts probed
    // against rustc first. rustc reports some of these as errors where Grapsus says it does not
    // support them yet, such as a method call on a struct; those are left out, since neither
    // verdict below fits them, and they are the safe way round.
    add(
        Accept,
        &[
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p.x + p.y }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { y: 2, x: 1 }; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let x = 1; let p = P { x, y: 2 }; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; p.x = 5; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let q = p; q.x }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; let q = p; p = P { x: 3, y: 4 }; p.x + q.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let _ = p; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; { p }; 0 }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; return 0; let q = p; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; loop { let q = p; break; } 0 }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; loop { let q = p; p = P { x: 0, y: 0 }; if q.x == 0 { break; } } 0 }",
            "struct P { x: i32, y: i32 } fn f(p: P) -> i32 { p.x } MAIN { let p = P { x: 1, y: 2 }; f(p) }",
            "struct P { x: i32, y: i32 } fn mk() -> P { P { x: 1, y: 2 } } MAIN { mk().x }",
            "struct S { x: () } MAIN { let s = S { x: () }; s.x; 0 }",
            "struct E {} MAIN { let e = E {}; 0 }",
            "struct P { x: i32 } fn P() {} MAIN { 0 }",
            "struct P { x: i32 } MAIN { let P = 1; P }",
            "struct In { a: i32 } struct Out { i: In, b: i32 } MAIN { let o = Out { i: In { a: 1 }, b: 2 }; o.i.a + o.b }",
            "struct In { a: i32 } struct Out { i: In, b: i32 } MAIN { let mut o = Out { i: In { a: 1 }, b: 2 }; o.i.a = 7; o.i.a }",
            "struct In { a: i32 } struct Out { i: In, b: i32 } MAIN { let mut o = Out { i: In { a: 1 }, b: 2 }; o.i = In { a: 9 }; o.i.a }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let q = if true { p } else { P { x: 0, y: 0 } }; q.y }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let q = loop { break p; }; q.y }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; p.x += 1; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; if p.x == 1 { 1 } else { 0 } }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; if (P { x: 1, y: 2 }).x == 1 { 1 } else { 0 } }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let q = P { x: p.y, y: p.x }; q.x }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; p = P { x: p.y, y: p.x }; p.x }",
            "struct P { pub x: i32 } MAIN { 0 }",
            "pub struct P { x: i32 } MAIN { 0 }",
            "struct P { x: i32 } fn f() -> P { return P { x: 1 }; } MAIN { f().x }",
            "struct P { x: i32 } fn f(p: P) -> P { p } MAIN { f(f(P { x: 3 })).x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; let r = q; let s = r; s.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let c = true; if c { let q = p; } else { let r = p; } 0 }",
            "struct P { x: i32 } fn g(a: i32, b: P) -> i32 { a + b.x } MAIN { let p = P { x: 1 }; g(p.x, p) }",
            "struct P { x: i32 } fn g(a: P, b: i32) -> i32 { a.x + b } MAIN { let mut p = P { x: 1 }; g(p, { p = P { x: 5 }; p.x }) }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = P { x: p.x }; let r = p; q.x + r.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let p = p; p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let mut q = p; q.x = 3; q.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let x = p.x; let y = p.x; x + y }",
            "struct P { x: u8 } MAIN { let p = P { x: 255 }; p.x as i32 }",
            "struct P { x: i32 } MAIN { let p = P { x: return 1 }; 0 }",
            "struct P { x: i32 } MAIN { let p: P = return 1; 0 }",
            "struct P { x: i32 } MAIN { let p: P = loop {}; }",
            "struct P { x: i32 } fn f() -> P { loop {} } MAIN { f().x }",
            "struct P { x: i32 } MAIN { let mut p = P { x: 1 }; let q = p; p = P { x: 2 }; p.x + q.x }",
            "struct p { x: i32 } MAIN { 0 }",
            "struct P { X: i32 } MAIN { 0 }",
            "struct P { x: i32 } MAIN { let mut p = P { x: 1 }; (p).x = 2; (p.x) = 3; p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1, }; p.x }",
            "struct P { x: i32, } MAIN { 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; let _ = p; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; let _ = p.x; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; let _ = (p); 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let _ = (p); let q = p; q.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let _: P = p; p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; loop {} ; p.x }",
            "struct P { x: i32 } MAIN { let mut a = P { x: 1 }; let mut b = P { x: 2 }; a = b; b = a; b.x }",
            "struct P { x: i32 } MAIN { let mut a = P { x: 1 }; a = a; a.x }",
        ]
        .map(items),
    );
    add(
        Invalid,
        &[
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1 }; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2, z: 3 }; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, x: 2, y: 3 }; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p.z }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p.x = 5; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let q = p; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; let q = p; p.x = 3; q.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let _q = p; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; if false { let q = p; } p.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; loop { let q = p; } }",
            "struct P { x: i32, y: i32 } fn f(p: P) -> i32 { p.x } MAIN { let p = P { x: 1, y: 2 }; f(p) + f(p) }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p == p }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p as i32 }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: true, y: 2 }; 0 }",
            "struct P { x: i32, y: i32 } MAIN { let p: P = 1; 0 }",
            "struct S { s: S } MAIN { 0 }",
            "struct A { b: B } struct B { a: A } MAIN { 0 }",
            "struct P { x: i32, y: i32 } struct P { z: i32 } MAIN { 0 }",
            "struct P { x: i32, x: i32 } MAIN { 0 }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; p.x += 1; p.x }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; let q = p; p.x += 1; 0 }",
            "struct P { x: i32, y: i32 } MAIN { let n = 1; n.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; if P { x: 1, y: 2 }.x == 1 { 1 } else { 0 } }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; while true { let q = p; } 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let c = true; if c { let q = p; } p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let x = { let q = p; 3 } + p.x; x }",
            "struct P { x: i32 } fn g(a: P, b: P) -> i32 { a.x + b.x } MAIN { let p = P { x: 1 }; g(p, p) }",
            "struct P { x: i32 } fn g(a: P, b: i32) -> i32 { a.x + b } MAIN { let p = P { x: 1 }; g(p, p.x) }",
            "struct P { x: u8 } MAIN { let p = P { x: 256 }; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; p = P { x: 2 }; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let x: u8 = p.x; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; p }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; p.x.y }",
            "struct P { } MAIN { let p = P { }; let q = p; let r = p; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; (p); 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = Q { x: 1 }; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; let r = { p }; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = p; if true { return 0; } p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let c = true; while c { let q = p; break; } p.x }",
            "struct P { x: i32 } MAIN { let mut p = P { x: 1 }; let q = p; p.x = 3; 0 }",
            "struct P { x: i32, y: i32 } MAIN { let mut p = P { x: 1, y: 2 }; let q = p; p = P { x: p.y, y: 1 }; 0 }",
            "struct P { x: i32 } fn f(p: P) {} MAIN { let p = P { x: 1 }; f(p); f(P { x: p.x }); 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let x = (return 0).x; 0 }",
            "struct P { x: i32 } MAIN { ().x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = P { x: 1 }; let r = if true { p } else { q }; p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let r = if true { p } else { P { x: 2 } }; let s = if false { p } else { P { x: 2 } }; 0 }",
            "struct P { x: i32 } struct Q { p: P, q: P } MAIN { let p = P { x: 1 }; let q = Q { p: p, q: p }; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = P { x: { let r = p; r.x } }; p.x }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let n = !p; 0 }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; if p { 1 } else { 0 } }",
            "struct P { x: i32 } MAIN { let p = P { x: 1 }; let q = P { x: 1 }; let b = p < q; 0 }",
        ]
        .map(items),
    );
    add(
        Unsupported,
        &[
            "struct E; MAIN { 0 }",
            "struct T(i32); MAIN { 0 }",
            "struct In { a: i32 } struct Out { i: In, b: i32 } MAIN { let o = Out { i: In { a: 1 }, b: 2 }; let i = o.i; i.a + o.b }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; if true { p } else { P { x: 0, y: 0 } }.x }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let t = P { ..p }; 0 }",
            "struct P { x: i32, y: i32 } MAIN { let p = P { x: 1, y: 2 }; let q = P { x: p.x, ..p }; 0 }",
            "struct P { x: i32 } unsafe extern \"C\" { fn f(p: P); } MAIN { 0 }",
            "struct P { x: i32 } extern \"C\" fn f(p: P) {} MAIN { 0 }",
            "struct P { x: i32 } extern \"C\" fn f() -> P { P { x: 1 } } MAIN { 0 }",
            "struct P { r#x: i32 } MAIN { 0 }",
            "struct P { x: i32 } MAIN { P { x: 1 }.x = 2; 0 }",
            "struct P { x: i32 } fn f() -> P { P { x: 1 } } MAIN { f().x = 2; 0 }",
            "struct P { x: i32 } fn f() -> P { P { x: 1 } } MAIN { let p = f; 0 }",
        ]
        .map(items),
    );
    cases
}

fn grapsus_verdict(src: &str) -> (Verdict, String) {
    match grapsus::compile(src) {
        Ok(_) => (Accept, String::new()),
        Err(diagnostic) => {
            let verdict = match diagnostic.reason {
                Reason::Invalid => Invalid,
                Reason::Unsupported => Unsupported,
            };
            (verdict, diagnostic.message)
        }
    }
}

/// Whether `rustc` accepts the program, and what it printed. It is asked for an object file and
/// not only to check, because some of its errors (arithmetic that is certain to overflow) are
/// only found on the way to generating code.
fn rustc_accepts(dir: &Path, index: usize, src: &str) -> (bool, String) {
    let file = dir.join(format!("case{index}.rs"));
    std::fs::write(&file, src).unwrap();
    let out_dir = dir.join(format!("out{index}"));
    std::fs::create_dir_all(&out_dir).unwrap();
    let output = Command::new("rustc")
        .args(["--edition", "2024", "--crate-type", "bin", "-C", "panic=abort"])
        .args(["--emit", "obj"])
        .arg("--out-dir")
        .arg(&out_dir)
        .arg(&file)
        .output()
        .expect("rustc should be runnable");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn verdicts_match_rustc() {
    let cases = cases();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("verdicts");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let next = AtomicUsize::new(0);
    let problems = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((expected, src)) = cases.get(index) else { break };
                    let (ours, message) = grapsus_verdict(src);
                    let (rustc_ok, rustc_said) = rustc_accepts(&dir, index, src);
                    let (want_ours, want_rustc_ok) = match expected {
                        Accept => (Accept, true),
                        Invalid => (Invalid, false),
                        Unsupported => (Unsupported, true),
                        KnownGap => (Accept, false),
                    };
                    if ours != want_ours || rustc_ok != want_rustc_ok {
                        let first_error =
                            rustc_said.lines().find(|line| line.starts_with("error")).unwrap_or("").to_string();
                        problems.lock().unwrap().push(format!(
                            "case {index} expected {expected:?}: grapsus {ours:?} ({message}), rustc {} ({first_error})\n    {}",
                            if rustc_ok { "accepts" } else { "rejects" },
                            src.strip_prefix(PRELUDE).unwrap_or(src).trim_end().replace('\n', "\n    "),
                        ));
                    }
                }
            });
        }
    });

    let mut problems = problems.into_inner().unwrap();
    problems.sort();
    assert!(
        problems.is_empty(),
        "{} of {} cases disagree:\n\n{}",
        problems.len(),
        cases.len(),
        problems.join("\n")
    );
    println!(
        "{} programs: Grapsus and rustc agree on every verdict",
        cases.len()
    );
}

/// Trees too deep for the checker are refused by the parser, whatever mix of nesting and operator
/// chains builds them. Not compared with `rustc`, which may itself give up on such input.
#[test]
fn trees_too_deep_are_refused_without_crashing() {
    let mut nested = "1".to_string();
    for _ in 0..140 {
        nested = format!("({nested}{})", " + 1 * 2 - 3".repeat(100));
    }
    let chain = format!("1{}", " + 0".repeat(50_000));
    for expr in [nested, chain] {
        let (verdict, message) = grapsus_verdict(&body(&format!("let x = {expr}; x")));
        assert_eq!(verdict, Unsupported, "{message}");
    }
}
