//! Compares Grapsus's lexer token by token with `ra-ap-rustc_lexer` 0.189.0, a copy of `rustc`'s
//! lexer published from its repository.
//!
//! That copy is newer than `rustc` 1.100, which Grapsus targets, and differs from it: Unicode 18
//! tables against 17, different handling of emoji in lifetimes and character literals, and
//! frontmatter, which this test never allows. So passing here shows agreement with the newer
//! lexer, not with 1.100. See `docs/journal.md`.
//!
//! Three sources of input: edge cases written by hand, text generated from fragments that are
//! lexically interesting, and real Rust files. The real files come from the directories named in
//! `GRAPSUS_CORPUS` (separated by `:`); `scripts/corpus` fetches the standard library, Hush with
//! its dependencies, and `rustc`'s own tests. Without the variable only this repository's crates
//! are read.
//!
//! Lexing has no editions to speak of at this level: the tokens are the same for 2021 and 2024,
//! and Grapsus does not accept older editions.

use std::path::{Path, PathBuf};

use grapsus_syntax::lexer::{self, Base, DocStyle, LiteralKind, Token, TokenKind};
use ra_ap_rustc_lexer as rustc;

fn from_rustc(token: rustc::Token) -> Token {
    use rustc::TokenKind as R;
    let kind = match token.kind {
        R::LineComment { doc_style } => TokenKind::LineComment {
            doc: doc_style.map(doc),
        },
        R::BlockComment {
            doc_style,
            terminated,
        } => TokenKind::BlockComment {
            doc: doc_style.map(doc),
            terminated,
        },
        R::Whitespace => TokenKind::Whitespace,
        R::Ident => TokenKind::Ident,
        R::InvalidIdent => TokenKind::InvalidIdent,
        R::RawIdent => TokenKind::RawIdent,
        R::UnknownPrefix => TokenKind::ReservedPrefix,
        R::UnknownPrefixLifetime => TokenKind::ReservedLifetimePrefix,
        R::RawLifetime => TokenKind::RawLifetime,
        R::GuardedStrPrefix => TokenKind::GuardedStringPrefix,
        R::Literal { kind, suffix_start } => TokenKind::Literal {
            kind: literal(kind),
            suffix_start,
        },
        R::Lifetime { starts_with_number } => TokenKind::Lifetime {
            invalid: starts_with_number,
        },
        R::Semi => TokenKind::Semi,
        R::Comma => TokenKind::Comma,
        R::Dot => TokenKind::Dot,
        R::OpenParen => TokenKind::OpenParen,
        R::CloseParen => TokenKind::CloseParen,
        R::OpenBrace => TokenKind::OpenBrace,
        R::CloseBrace => TokenKind::CloseBrace,
        R::OpenBracket => TokenKind::OpenBracket,
        R::CloseBracket => TokenKind::CloseBracket,
        R::At => TokenKind::At,
        R::Pound => TokenKind::Pound,
        R::Tilde => TokenKind::Tilde,
        R::Question => TokenKind::Question,
        R::Colon => TokenKind::Colon,
        R::Dollar => TokenKind::Dollar,
        R::Eq => TokenKind::Eq,
        R::Bang => TokenKind::Bang,
        R::Lt => TokenKind::Lt,
        R::Gt => TokenKind::Gt,
        R::Minus => TokenKind::Minus,
        R::And => TokenKind::And,
        R::Or => TokenKind::Or,
        R::Plus => TokenKind::Plus,
        R::Star => TokenKind::Star,
        R::Slash => TokenKind::Slash,
        R::Caret => TokenKind::Caret,
        R::Percent => TokenKind::Percent,
        R::Unknown => TokenKind::Unknown,
        // `RustcTokens` replaces forced keywords before they get here. Frontmatter is only
        // produced when allowed, which these tests never do, and `tokenize` hides the end of input.
        R::ForcedKeywordIdent | R::Frontmatter { .. } | R::Eof => {
            panic!(
                "rustc's lexer returned {:?}, which should not reach here",
                token.kind
            )
        }
    };
    Token { kind, len: token.len }
}

fn doc(style: rustc::DocStyle) -> DocStyle {
    match style {
        rustc::DocStyle::Outer => DocStyle::Outer,
        rustc::DocStyle::Inner => DocStyle::Inner,
    }
}

fn base(base: rustc::Base) -> Base {
    match base {
        rustc::Base::Binary => Base::Binary,
        rustc::Base::Octal => Base::Octal,
        rustc::Base::Decimal => Base::Decimal,
        rustc::Base::Hexadecimal => Base::Hexadecimal,
    }
}

fn literal(kind: rustc::LiteralKind) -> LiteralKind {
    use rustc::LiteralKind as R;
    match kind {
        R::Int { base: b, empty_int } => LiteralKind::Int {
            base: base(b),
            empty: empty_int,
        },
        R::Float {
            base: b,
            empty_exponent,
        } => LiteralKind::Float {
            base: base(b),
            empty_exponent,
        },
        R::Char { terminated } => LiteralKind::Char { terminated },
        R::Byte { terminated } => LiteralKind::Byte { terminated },
        R::Str { terminated } => LiteralKind::Str { terminated },
        R::ByteStr { terminated } => LiteralKind::ByteStr { terminated },
        R::CStr { terminated } => LiteralKind::CStr { terminated },
        R::RawStr { n_hashes } => LiteralKind::RawStr { hashes: n_hashes },
        R::RawByteStr { n_hashes } => LiteralKind::RawByteStr { hashes: n_hashes },
        R::RawCStr { n_hashes } => LiteralKind::RawCStr { hashes: n_hashes },
    }
}

/// The tokens of `rustc`'s lexer, as the compiler Grapsus targets (1.100.0) treats them.
///
/// The published lexer is newer than that compiler in one respect: it turns `k#name` into a
/// single "forced keyword" token. `rustc` 1.100.0 reports `k#fn` as the unknown prefix `k`, the
/// same as any other letter (checked by compiling `m!(k#fn)`). So where the published lexer
/// yields a forced keyword, this yields what it yields for every other prefix: the `k` alone as
/// an unknown prefix, then whatever follows, lexed afresh from the `#`.
struct RustcTokens<'s> {
    src: &'s str,
    offset: usize,
    cursor: rustc::Cursor<'s>,
}

impl<'s> RustcTokens<'s> {
    fn new(src: &'s str) -> Self {
        Self {
            src,
            offset: 0,
            cursor: rustc::Cursor::new(src, rustc::FrontmatterAllowed::No),
        }
    }
}

impl Iterator for RustcTokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        let token = self.cursor.advance_token();
        match token.kind {
            rustc::TokenKind::Eof => None,
            rustc::TokenKind::ForcedKeywordIdent => {
                self.offset += 1;
                self.cursor = rustc::Cursor::new(&self.src[self.offset..], rustc::FrontmatterAllowed::No);
                Some(Token {
                    kind: TokenKind::ReservedPrefix,
                    len: 1,
                })
            }
            _ => {
                self.offset += token.len as usize;
                Some(from_rustc(token))
            }
        }
    }
}

/// Describes the first place where the two lexers disagree on `src`, if any.
fn difference(src: &str) -> Option<String> {
    let mut ours = lexer::tokenize(src);
    let mut theirs = RustcTokens::new(src);
    let mut offset = 0usize;
    loop {
        let (our, their) = (ours.next(), theirs.next());
        if our != their {
            let mut end = (offset + 40).min(src.len());
            while !src.is_char_boundary(end) {
                end += 1;
            }
            return Some(format!(
                "at byte {offset}: grapsus {our:?}, rustc {their:?}, text {:?}",
                &src[offset..end]
            ));
        }
        match our {
            Some(token) => {
                if token.len == 0 {
                    return Some(format!("at byte {offset}: empty token {token:?}"));
                }
                offset += token.len as usize;
            }
            None => break,
        }
    }
    (offset != src.len()).then(|| format!("tokens cover {offset} of {} bytes", src.len()))
}

fn assert_same(src: &str) {
    if let Some(difference) = difference(src) {
        panic!("lexers disagree on {src:?}\n{difference}");
    }
    assert_eq!(
        lexer::shebang_len(src),
        rustc::strip_shebang(src),
        "shebang of {src:?}"
    );
}

#[test]
fn edge_cases() {
    let cases = [
        "",
        "\u{feff}fn main() {}",
        "a\r\nb\u{2028}c\u{200e}d\u{85}e\u{b}f\u{c}g",
        // Comments.
        "//",
        "///",
        "////",
        "//!",
        "/// doc\n//! inner\n// plain\n//// plain",
        "/**/",
        "/***/",
        "/** doc */",
        "/*! inner */",
        "/*** plain */",
        "/* a /* nested */ b */ c",
        "/* /* unterminated */",
        "/*",
        "/**",
        "/*!",
        "/ * /",
        // Identifiers and reserved prefixes.
        "_ _a a1 r#fn r#_ r# r#1 r#\"x\"# r##\"x\"## r\"x\"",
        "é ñandú 日本語 _日本 a\u{301}",
        "k#x k#fn k#1 k# q#x k\"x\" k'x' f'a' br#x cr#x k#a🦀 xk#fn",
        "🦀 a🦀 a🦀b 🦀#x a🦀\"s\" 👨\u{200d}👩 x\u{200d}",
        "abc\u{0}def",
        // Numbers.
        "0 1 12_345 0_ 00 0b 0b_ 0b1 0b12 0o 0o17 0o8 0x 0x_ 0xfF 0xg 0b1e3 0x1e3",
        "1. 1.0 1.. 1.a 1._ 1.max(2) 1.0.0 1.e3 1.0e 1.0e+ 1.0e-5 1e 1e+ 1e3 1E-3 1e_ 1e_3 0e 0.",
        "1u8 1_u8 1.0f32 1f32 0x1f32 1e3f64 1usize 1r#u8 1é 2_é 1__ 1else 1if",
        "0.5e+ 12.34.56 1..=2 0..9 9.. ..9",
        // Characters and lifetimes.
        "'a' 'a 'ab' '\\'' '\\\\' '\\n' '' ''' '\n' 'a\nb' '/' 'a/b' '1' '1a 'a1 '_ 'static",
        "'r#a 'r#a' 'r# 'r#1 'r#fn 'a# 'a#b '1# 'é' 'é 'a'b 'a'u8 '\u{0}' 'ab'c",
        "b'a' b'ab' b'\\'' b'' b' b'\n' b'a",
        "'🦀' '🦀 'a🦀 'a🦀'",
        "'\\",
        "'",
        // Strings.
        "\"\" \"a\" \"\\\"\" \"\\\\\" \"a\nb\" \"abc\"suffix \"a\"1 \"a\"_",
        "\"unterminated",
        "\"ends with backslash\\",
        "b\"a\" b\"\\\"\" b\"x c\"a\" c\"x cr\"a\" cr#\"a\"# br\"a\" br#\"a\"# br##\"a\"#",
        "r\"a\"x r#\"a\"#x r#\"a\" r#\"a\"## r####\"a\"####",
        "r#a r#! r## r#\"",
        "b br bx c cr cx b' c' r' rb\"x\" rc\"x\" bc\"x\"",
        // Punctuation and things that are not tokens.
        ";,.(){}[]@#~?:$=!<>-&|+*/^%",
        "# ## ### #\" #! #[ #![x] ##\"x\"## #\"x\"#",
        "\\ ` \u{0} \u{7f} \u{a0} ¬ → \u{2029}",
        "a=>b a->b a::b a..=b a<<=b a&&b a||b a..b",
        // Interpreter lines.
        "#!/usr/bin/env rustc\nfn main() {}",
        "#![allow(x)]\nfn main() {}",
        "#! [allow(x)]",
        "#!\n[x]",
        "#! /* c */ // c\n [x]",
        "#! /** doc */ [x]",
        "#!",
        "#!\r\nfn main() {}",
        " #!/bin/sh",
    ];
    for case in cases {
        assert_same(case);
    }
}

#[test]
fn raw_string_with_too_many_hashes() {
    for hashes in [254, 255, 256, 300] {
        let delimiter = "#".repeat(hashes);
        assert_same(&format!("r{delimiter}\"text\"{delimiter} after"));
        assert_same(&format!("br{delimiter}\"text\"{delimiter}suffix"));
        assert_same(&format!("cr{delimiter}\"text\""));
    }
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
}

/// Pieces that push the lexer toward its decision points when put next to each other.
const FRAGMENTS: &[&str] = &[
    "a", "b", "c", "r", "k", "k#", "e", "E", "x", "o", "f", "u8", "_", "é", "🦀", "\u{200d}", "\u{301}", "0",
    "1", "9", ".", "+", "-", "'", "\"", "#", "\\", "/", "*", "!", "\n", "\r", " ", "\t", "\u{2028}", "\u{0}",
    "=", "<", ">", "&", "|", ":", ";", ",", "(", ")", "[", "]", "{", "}", "$", "@", "~", "?", "^", "%", "`",
    "//", "/*", "*/", "0x", "0b", "0o", "r#", "br", "cr", "b'", "b\"", "c\"", "r\"", "'a", "'r#", "1.", "1e",
    "..", "#!", "\\'", "\\\"", "\\\\",
];

#[test]
fn generated_input() {
    // `GRAPSUS_LEX_CASES` raises the count for a longer run by hand.
    let cases = std::env::var("GRAPSUS_LEX_CASES").map_or(300_000, |count| {
        count.parse::<u64>().expect("GRAPSUS_LEX_CASES must be a number")
    });
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut text = String::new();
    for _ in 0..cases {
        text.clear();
        for _ in 0..1 + random.below(12) {
            text.push_str(FRAGMENTS[random.below(FRAGMENTS.len())]);
        }
        assert_same(&text);
    }
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            let name = entry.file_name();
            // Only version control is skipped. A directory called `target` can hold real source:
            // the standard library vendors a crate with a `src/target/`.
            if name != ".git" {
                rust_files(&path, out);
            }
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn real_source() {
    let roots: Vec<PathBuf> = match std::env::var_os("GRAPSUS_CORPUS") {
        Some(dirs) => std::env::split_paths(&dirs).collect(),
        // The crates, not the repository root, which may hold a build directory.
        None => vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("..")],
    };
    let mut files = Vec::new();
    for root in &roots {
        assert!(
            root.is_dir(),
            "corpus directory {} does not exist",
            root.display()
        );
        rust_files(root, &mut files);
    }
    files.sort();

    let (mut compared, mut not_utf8, mut bytes) = (0usize, 0usize, 0usize);
    let mut failures = Vec::new();
    for file in &files {
        // rustc refuses a file that is not UTF-8 before lexing it, so there is nothing to compare.
        let Ok(src) = std::fs::read_to_string(file) else {
            not_utf8 += 1;
            continue;
        };
        compared += 1;
        bytes += src.len();
        if let Some(difference) = difference(&src) {
            failures.push(format!("{}: {difference}", file.display()));
        } else if lexer::shebang_len(&src) != rustc::strip_shebang(&src) {
            failures.push(format!("{}: shebang length differs", file.display()));
        }
    }
    println!("compared {compared} files, {bytes} bytes; skipped {not_utf8} that are not UTF-8");
    assert!(compared > 0, "no Rust files under {roots:?}");
    assert!(
        failures.is_empty(),
        "{} of {compared} files lex differently:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
