//! Splits Rust source text into tokens.
//!
//! This is the first, context-free pass. It follows the lexical grammar that every edition from
//! 2021 on shares and never fails: malformed input comes out as tokens that say what is wrong
//! (`terminated: false`, [`TokenKind::Unknown`] and so on), and the tokens always cover the whole
//! input. Three things are left to whoever consumes the tokens, because they need context:
//!
//! - Multi-character operators. `=>` is [`TokenKind::Eq`] then [`TokenKind::Gt`]; adjacency
//!   tells the parser whether they join.
//! - Checking what is inside a literal: escapes, digits that do not fit the base, suffixes.
//! - [`TokenKind::GuardedStringPrefix`], which is an error from edition 2024 and plain `#`
//!   tokens before it.
//!
//! The token boundaries and classifications match the published `ra-ap-rustc_lexer` 0.189.0,
//! which the tests compare against on real source, hand-picked edge cases and generated input.
//! That is not the lexer of `rustc` 1.100, the compiler Grapsus targets. Known differences from
//! 1.100: the Unicode tables here are version 18 where 1.100 has 17, so some identifiers are
//! accepted that 1.100 rejects; emoji in lifetimes and character literals follow the newer
//! rules; and frontmatter is not lexed. `docs/journal.md` has the details and the open decision.

use unicode_properties::UnicodeEmoji;

/// One token: what it is and how many bytes of source it covers. Its text is found by adding up
/// the lengths of the tokens before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// A run of whitespace characters.
    Whitespace,
    /// `// ...` up to, not including, the end of the line.
    LineComment {
        doc: Option<DocStyle>,
    },
    /// `/* ... */`, which nests. Unterminated if the input ends first.
    BlockComment {
        doc: Option<DocStyle>,
        terminated: bool,
    },

    /// An identifier or keyword. The lexer does not tell them apart.
    Ident,
    /// `r#name`.
    RawIdent,
    /// Looks like an identifier but contains emoji, which identifiers may not.
    InvalidIdent,
    /// An identifier directly followed by `#`, `"` or `'`, such as the `k` in `k"text"`. Reserved
    /// for future literal prefixes, so it is an error. The token covers the identifier only.
    ReservedPrefix,

    /// `'name`. `invalid` if the name starts with a digit or contains emoji.
    Lifetime {
        invalid: bool,
    },
    /// `'r#name`.
    RawLifetime,
    /// `'name` directly followed by `#`. Reserved, like [`TokenKind::ReservedPrefix`].
    ReservedLifetimePrefix,

    /// Any literal. `suffix_start` is the offset within the token where a suffix such as `u8`
    /// begins; it equals the token's length when there is none.
    Literal {
        kind: LiteralKind,
        suffix_start: u32,
    },

    /// `#"` or `##`. See the module documentation.
    GuardedStringPrefix,

    Semi,
    Comma,
    Dot,
    OpenParen,
    CloseParen,
    OpenBrace,
    CloseBrace,
    OpenBracket,
    CloseBracket,
    At,
    Pound,
    Tilde,
    Question,
    Colon,
    Dollar,
    Eq,
    Bang,
    Lt,
    Gt,
    Minus,
    And,
    Or,
    Plus,
    Star,
    Slash,
    Caret,
    Percent,

    /// A character that cannot start any token.
    Unknown,
}

/// Which item a documentation comment is attached to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocStyle {
    /// `///` or `/** */`: documents what follows.
    Outer,
    /// `//!` or `/*! */`: documents what encloses it.
    Inner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiteralKind {
    /// `12`, `0x1f`, `0b1010`. `empty` if a base prefix has no digits after it, as in `0x`.
    Int {
        base: Base,
        empty: bool,
    },
    /// `1.5`, `2.`, `1e9`. `empty_exponent` if `e` has no digits after it, as in `1e`.
    Float {
        base: Base,
        empty_exponent: bool,
    },
    Char {
        terminated: bool,
    },
    Byte {
        terminated: bool,
    },
    Str {
        terminated: bool,
    },
    ByteStr {
        terminated: bool,
    },
    CStr {
        terminated: bool,
    },
    /// `r"..."` or `r#"..."#`. `hashes` is how many `#` are on each side, or `None` if the
    /// literal is malformed: no opening quote, no matching close, or more than 255 hashes.
    RawStr {
        hashes: Option<u8>,
    },
    RawByteStr {
        hashes: Option<u8>,
    },
    RawCStr {
        hashes: Option<u8>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Binary,
    Octal,
    Decimal,
    Hexadecimal,
}

/// Returns every token of `src` in order. Their lengths add up to `src.len()`.
pub fn tokenize(src: &str) -> impl Iterator<Item = Token> + '_ {
    let mut lexer = Lexer::new(src);
    std::iter::from_fn(move || lexer.next_token())
}

/// Length of a leading `#!...` interpreter line, if `src` starts with one.
///
/// `#![` begins an attribute instead, also when whitespace or ordinary comments sit between the
/// `#!` and the `[`. Remove the interpreter line before lexing.
pub fn shebang_len(src: &str) -> Option<usize> {
    let rest = src.strip_prefix("#!")?;
    let next = tokenize(rest).map(|token| token.kind).find(|kind| {
        !matches!(
            kind,
            TokenKind::Whitespace
                | TokenKind::LineComment { doc: None }
                | TokenKind::BlockComment { doc: None, .. }
        )
    });
    if next == Some(TokenKind::OpenBracket) {
        return None;
    }
    Some(2 + rest.lines().next().map_or(0, str::len))
}

/// Whether `c` is whitespace to Rust: the Unicode `Pattern_White_Space` set, which is fixed.
pub fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{000B}'
            | '\u{000C}'
            | '\r'
            | ' '
            | '\u{0085}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Whether an identifier may start with `c`.
pub fn is_ident_start(c: char) -> bool {
    c == '_' || unicode_ident::is_xid_start(c)
}

/// Whether `c` may appear in an identifier after its first character.
pub fn is_ident_continue(c: char) -> bool {
    unicode_ident::is_xid_continue(c)
}

fn is_emoji(c: char) -> bool {
    !c.is_ascii() && c.is_emoji_char()
}

/// A cursor over source text that hands out one token at a time.
#[derive(Clone, Debug)]
pub struct Lexer<'s> {
    /// What has not been consumed yet.
    rest: std::str::Chars<'s>,
}

impl<'s> Lexer<'s> {
    /// # Panics
    ///
    /// If `src` is 4 GiB or larger, since token lengths are 32 bits. The code that loads source
    /// files is expected to refuse such a file first.
    pub fn new(src: &'s str) -> Self {
        assert!(u32::try_from(src.len()).is_ok(), "source text is 4 GiB or larger");
        Self { rest: src.chars() }
    }

    /// The next token, or `None` at the end of the input.
    pub fn next_token(&mut self) -> Option<Token> {
        let before = self.rest.as_str().len();
        let first = self.bump()?;
        let kind = self.token_starting_with(first, before);
        let len = self.consumed_since(before);
        Some(Token { kind, len })
    }

    fn token_starting_with(&mut self, first: char, start: usize) -> TokenKind {
        use TokenKind::*;
        match first {
            '/' => match self.peek() {
                Some('/') => self.line_comment(),
                Some('*') => self.block_comment(),
                _ => Slash,
            },
            c if is_whitespace(c) => {
                self.eat_while(is_whitespace);
                Whitespace
            }
            'r' => match (self.peek(), self.peek_second()) {
                (Some('#'), Some(c)) if is_ident_start(c) => {
                    self.bump();
                    self.eat_ident();
                    RawIdent
                }
                (Some('#' | '"'), _) => {
                    let hashes = self.raw_string();
                    self.literal(LiteralKind::RawStr { hashes }, hashes.is_some(), start)
                }
                _ => self.ident_or_reserved_prefix(),
            },
            'b' => match (self.peek(), self.peek_second()) {
                (Some('\''), _) => {
                    self.bump();
                    let terminated = self.char_body();
                    self.literal(LiteralKind::Byte { terminated }, terminated, start)
                }
                (Some('"'), _) => {
                    self.bump();
                    let terminated = self.string_body();
                    self.literal(LiteralKind::ByteStr { terminated }, terminated, start)
                }
                (Some('r'), Some('"' | '#')) => {
                    self.bump();
                    let hashes = self.raw_string();
                    self.literal(LiteralKind::RawByteStr { hashes }, hashes.is_some(), start)
                }
                _ => self.ident_or_reserved_prefix(),
            },
            'c' => match (self.peek(), self.peek_second()) {
                (Some('"'), _) => {
                    self.bump();
                    let terminated = self.string_body();
                    self.literal(LiteralKind::CStr { terminated }, terminated, start)
                }
                (Some('r'), Some('"' | '#')) => {
                    self.bump();
                    let hashes = self.raw_string();
                    self.literal(LiteralKind::RawCStr { hashes }, hashes.is_some(), start)
                }
                _ => self.ident_or_reserved_prefix(),
            },
            c if is_ident_start(c) => self.ident_or_reserved_prefix(),
            c @ '0'..='9' => {
                let kind = self.number(c);
                self.literal(kind, true, start)
            }
            '\'' => self.lifetime_or_char(start),
            '"' => {
                let terminated = self.string_body();
                self.literal(LiteralKind::Str { terminated }, terminated, start)
            }
            '#' => {
                if matches!(self.peek(), Some('"' | '#')) {
                    self.bump();
                    GuardedStringPrefix
                } else {
                    Pound
                }
            }
            ';' => Semi,
            ',' => Comma,
            '.' => Dot,
            '(' => OpenParen,
            ')' => CloseParen,
            '{' => OpenBrace,
            '}' => CloseBrace,
            '[' => OpenBracket,
            ']' => CloseBracket,
            '@' => At,
            '~' => Tilde,
            '?' => Question,
            ':' => Colon,
            '$' => Dollar,
            '=' => Eq,
            '!' => Bang,
            '<' => Lt,
            '>' => Gt,
            '-' => Minus,
            '&' => And,
            '|' => Or,
            '+' => Plus,
            '*' => Star,
            '^' => Caret,
            '%' => Percent,
            c if is_emoji(c) => self.invalid_ident(),
            _ => Unknown,
        }
    }

    // Reading the input.

    fn peek(&self) -> Option<char> {
        self.rest.clone().next()
    }

    fn peek_second(&self) -> Option<char> {
        self.rest.clone().nth(1)
    }

    fn peek_third(&self) -> Option<char> {
        self.rest.clone().nth(2)
    }

    fn bump(&mut self) -> Option<char> {
        self.rest.next()
    }

    fn eat_while(&mut self, keep: impl Fn(char) -> bool) {
        while self.peek().is_some_and(&keep) {
            self.bump();
        }
    }

    fn consumed_since(&self, remaining_before: usize) -> u32 {
        // Cannot truncate: `new` checked that the whole input fits in 32 bits.
        (remaining_before - self.rest.as_str().len()) as u32
    }

    // Comments.

    /// Called after the first `/` with a second one next.
    fn line_comment(&mut self) -> TokenKind {
        self.bump();
        let doc = match (self.peek(), self.peek_second()) {
            (Some('!'), _) => Some(DocStyle::Inner),
            // `////` and longer are ordinary comments.
            (Some('/'), second) if second != Some('/') => Some(DocStyle::Outer),
            _ => None,
        };
        self.eat_while(|c| c != '\n');
        TokenKind::LineComment { doc }
    }

    /// Called after `/` with `*` next.
    fn block_comment(&mut self) -> TokenKind {
        self.bump();
        let doc = match (self.peek(), self.peek_second()) {
            (Some('!'), _) => Some(DocStyle::Inner),
            // `/***` is an ordinary comment and `/**/` is an empty one.
            (Some('*'), second) if !matches!(second, Some('*' | '/')) => Some(DocStyle::Outer),
            _ => None,
        };
        let mut depth = 1usize;
        while let Some(c) = self.bump() {
            match (c, self.peek()) {
                ('/', Some('*')) => {
                    self.bump();
                    depth += 1;
                }
                ('*', Some('/')) => {
                    self.bump();
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        TokenKind::BlockComment {
            doc,
            terminated: depth == 0,
        }
    }

    // Identifiers.

    fn eat_ident(&mut self) {
        if self.peek().is_some_and(is_ident_start) {
            self.bump();
            self.eat_while(is_ident_continue);
        }
    }

    /// Called after the first character of an identifier.
    fn ident_or_reserved_prefix(&mut self) -> TokenKind {
        self.eat_while(is_ident_continue);
        match self.peek() {
            Some('#' | '"' | '\'') => TokenKind::ReservedPrefix,
            Some(c) if is_emoji(c) => self.invalid_ident(),
            _ => TokenKind::Ident,
        }
    }

    /// Takes everything that would have been an identifier had emoji been allowed in one, so
    /// the error covers the whole word. A `#` or quote after it does not make it a reserved
    /// prefix: it is already an error.
    fn invalid_ident(&mut self) -> TokenKind {
        self.eat_while(|c| is_ident_continue(c) || is_emoji(c));
        TokenKind::InvalidIdent
    }

    // Literals.

    /// Finishes a literal token: takes a suffix if the literal is well formed enough to have one.
    fn literal(&mut self, kind: LiteralKind, may_have_suffix: bool, start: usize) -> TokenKind {
        let suffix_start = self.consumed_since(start);
        if may_have_suffix {
            self.eat_ident();
        }
        TokenKind::Literal { kind, suffix_start }
    }

    /// Called after the first digit.
    fn number(&mut self, first_digit: char) -> LiteralKind {
        let mut base = Base::Decimal;
        if first_digit == '0' {
            match self.peek() {
                Some('b') => base = Base::Binary,
                Some('o') => base = Base::Octal,
                Some('x') => base = Base::Hexadecimal,
                Some('0'..='9' | '_') => {
                    self.eat_decimal_digits();
                }
                Some('.' | 'e' | 'E') => {}
                _ => return LiteralKind::Int { base, empty: false },
            }
            if base != Base::Decimal {
                self.bump();
                // Digits too large for the base are accepted here and reported when the
                // literal's value is computed, so `0b12` is one token.
                let has_digits = if base == Base::Hexadecimal {
                    self.eat_hexadecimal_digits()
                } else {
                    self.eat_decimal_digits()
                };
                if !has_digits {
                    return LiteralKind::Int { base, empty: true };
                }
            }
        } else {
            self.eat_decimal_digits();
        }

        match (self.peek(), self.peek_second()) {
            // `1..2` is a range and `1.max(2)` a method call: the dot belongs to neither number.
            (Some('.'), second) if second != Some('.') && !second.is_some_and(is_ident_start) => {
                self.bump();
                let mut empty_exponent = false;
                if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.eat_decimal_digits();
                    if matches!(self.peek(), Some('e' | 'E')) {
                        self.bump();
                        empty_exponent = !self.eat_exponent();
                    }
                }
                LiteralKind::Float { base, empty_exponent }
            }
            (Some('e' | 'E'), _) => {
                self.bump();
                let empty_exponent = !self.eat_exponent();
                LiteralKind::Float { base, empty_exponent }
            }
            _ => LiteralKind::Int { base, empty: false },
        }
    }

    /// Takes digits and `_` separators. Returns whether there was at least one digit.
    fn eat_decimal_digits(&mut self) -> bool {
        let mut has_digits = false;
        loop {
            match self.peek() {
                Some('_') => {}
                Some('0'..='9') => has_digits = true,
                _ => return has_digits,
            }
            self.bump();
        }
    }

    fn eat_hexadecimal_digits(&mut self) -> bool {
        let mut has_digits = false;
        loop {
            match self.peek() {
                Some('_') => {}
                Some('0'..='9' | 'a'..='f' | 'A'..='F') => has_digits = true,
                _ => return has_digits,
            }
            self.bump();
        }
    }

    /// Called after `e` or `E`. Returns whether the exponent has digits.
    fn eat_exponent(&mut self) -> bool {
        if matches!(self.peek(), Some('-' | '+')) {
            self.bump();
        }
        self.eat_decimal_digits()
    }

    /// Called after `'`. Decides between a lifetime and a character literal.
    fn lifetime_or_char(&mut self, start: usize) -> TokenKind {
        // `'a'` and `'1'` are character literals; `'a` and `'1` start a lifetime.
        let first = self.peek();
        let mut invalid = first.is_some_and(|c| c.is_ascii_digit() || is_emoji(c));
        let could_be_lifetime =
            self.peek_second() != Some('\'') && (invalid || first.is_some_and(is_ident_start));
        if !could_be_lifetime {
            let terminated = self.char_body();
            return self.literal(LiteralKind::Char { terminated }, terminated, start);
        }

        if self.peek() == Some('r')
            && self.peek_second() == Some('#')
            && self.peek_third().is_some_and(is_ident_start)
        {
            self.bump();
            self.bump();
            self.eat_ident();
            return TokenKind::RawLifetime;
        }

        let starts_with_digit = first.is_some_and(|c| c.is_ascii_digit());
        self.bump();
        invalid |= self.ident_or_reserved_prefix() == TokenKind::InvalidIdent;
        match self.peek() {
            // `'ab'`: a character literal with too many characters, reported later. It is
            // already an error, so nothing after it is taken as a suffix.
            Some('\'') => {
                self.bump();
                self.literal(LiteralKind::Char { terminated: true }, false, start)
            }
            Some('#') if !starts_with_digit => TokenKind::ReservedLifetimePrefix,
            _ => TokenKind::Lifetime { invalid },
        }
    }

    /// Takes the rest of a character or byte literal after its opening quote. Returns whether
    /// it found the closing quote.
    ///
    /// A literal with no closing quote stops at the end of the line or at a `/`, so that a stray
    /// quote does not swallow the code and comments after it.
    fn char_body(&mut self) -> bool {
        if self.peek_second() == Some('\'') && self.peek() != Some('\\') {
            self.bump();
            self.bump();
            return true;
        }
        loop {
            match self.peek() {
                Some('\'') => {
                    self.bump();
                    return true;
                }
                None | Some('/') => return false,
                Some('\n') if self.peek_second() != Some('\'') => return false,
                Some('\\') => {
                    self.bump();
                    self.bump();
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    /// Takes the rest of a string literal after its opening quote. Returns whether it found the
    /// closing quote.
    fn string_body(&mut self) -> bool {
        while let Some(c) = self.bump() {
            match c {
                '"' => return true,
                '\\' if matches!(self.peek(), Some('\\' | '"')) => {
                    self.bump();
                }
                _ => {}
            }
        }
        false
    }

    /// Takes a raw string starting at its hashes or opening quote, the `r` already consumed.
    /// Returns the number of hashes, or `None` if the literal is malformed.
    fn raw_string(&mut self) -> Option<u8> {
        let mut hashes = 0usize;
        while self.peek() == Some('#') {
            self.bump();
            hashes += 1;
        }
        if self.bump() != Some('"') {
            return None;
        }
        loop {
            self.eat_while(|c| c != '"');
            self.bump()?;
            let mut closing = 0usize;
            while closing < hashes && self.peek() == Some('#') {
                self.bump();
                closing += 1;
            }
            if closing == hashes {
                return u8::try_from(hashes).ok();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each token of `src` with its text, leaving out whitespace.
    fn lex(src: &str) -> Vec<(TokenKind, &str)> {
        let mut offset = 0;
        tokenize(src)
            .map(|token| {
                let text = &src[offset..offset + token.len as usize];
                offset += token.len as usize;
                (token.kind, text)
            })
            .filter(|(kind, _)| *kind != TokenKind::Whitespace)
            .collect()
    }

    fn literal(kind: LiteralKind, suffix_start: u32) -> TokenKind {
        TokenKind::Literal { kind, suffix_start }
    }

    #[test]
    fn tokens_cover_the_input() {
        let src = "fn main() { let x = 1 + 2; } // done\n\"open";
        let total: usize = tokenize(src).map(|token| token.len as usize).sum();
        assert_eq!(total, src.len());
    }

    #[test]
    fn operators_are_single_characters() {
        use TokenKind::*;
        assert_eq!(lex("a => b"), [(Ident, "a"), (Eq, "="), (Gt, ">"), (Ident, "b")]);
    }

    #[test]
    fn a_dot_after_a_number_belongs_to_it_only_when_nothing_else_claims_it() {
        use TokenKind::*;
        let int = literal(
            LiteralKind::Int {
                base: Base::Decimal,
                empty: false,
            },
            1,
        );
        let float = |len| {
            literal(
                LiteralKind::Float {
                    base: Base::Decimal,
                    empty_exponent: false,
                },
                len,
            )
        };
        assert_eq!(lex("1.5"), [(float(3), "1.5")]);
        assert_eq!(lex("1."), [(float(2), "1.")]);
        assert_eq!(lex("1..2"), [(int, "1"), (Dot, "."), (Dot, "."), (int, "2")]);
        assert_eq!(lex("1.max"), [(int, "1"), (Dot, "."), (Ident, "max")]);
    }

    #[test]
    fn suffixes_are_part_of_the_literal() {
        let hex = literal(
            LiteralKind::Int {
                base: Base::Hexadecimal,
                empty: false,
            },
            4,
        );
        assert_eq!(lex("0xffu8"), [(hex, "0xffu8")]);
        let string = literal(LiteralKind::Str { terminated: true }, 3);
        assert_eq!(lex("\"a\"x"), [(string, "\"a\"x")]);
    }

    #[test]
    fn a_quote_starts_a_lifetime_or_a_character() {
        use TokenKind::*;
        let character = literal(LiteralKind::Char { terminated: true }, 3);
        assert_eq!(lex("'a'"), [(character, "'a'")]);
        assert_eq!(lex("'a "), [(Lifetime { invalid: false }, "'a")]);
        assert_eq!(lex("'r#fn"), [(RawLifetime, "'r#fn")]);
        assert_eq!(
            lex("&'a T"),
            [(And, "&"), (Lifetime { invalid: false }, "'a"), (Ident, "T")]
        );
    }

    #[test]
    fn raw_strings_end_at_a_quote_with_enough_hashes() {
        let raw = literal(LiteralKind::RawStr { hashes: Some(2) }, 11);
        assert_eq!(lex("r##\"a\"#b\"##"), [(raw, "r##\"a\"#b\"##")]);
        let unterminated = literal(LiteralKind::RawStr { hashes: None }, 6);
        assert_eq!(lex("r#\"a\" "), [(unterminated, "r#\"a\" ")]);
    }

    #[test]
    fn block_comments_nest() {
        use TokenKind::*;
        let comment = BlockComment {
            doc: None,
            terminated: true,
        };
        assert_eq!(
            lex("/* a /* b */ c */ d"),
            [(comment, "/* a /* b */ c */"), (Ident, "d")]
        );
        let open = BlockComment {
            doc: None,
            terminated: false,
        };
        assert_eq!(lex("/* a /* b */"), [(open, "/* a /* b */")]);
    }

    #[test]
    fn doc_comments_are_told_apart_from_ordinary_ones() {
        use TokenKind::*;
        let line = |doc| LineComment { doc };
        assert_eq!(lex("/// a")[0].0, line(Some(DocStyle::Outer)));
        assert_eq!(lex("//! a")[0].0, line(Some(DocStyle::Inner)));
        assert_eq!(lex("// a")[0].0, line(None));
        assert_eq!(lex("//// a")[0].0, line(None));
        assert_eq!(
            lex("/** a */")[0].0,
            BlockComment {
                doc: Some(DocStyle::Outer),
                terminated: true
            }
        );
        assert_eq!(
            lex("/**/")[0].0,
            BlockComment {
                doc: None,
                terminated: true
            }
        );
    }

    #[test]
    fn unknown_literal_prefixes_are_reserved() {
        use TokenKind::*;
        let string = literal(LiteralKind::Str { terminated: true }, 3);
        assert_eq!(lex("k\"a\""), [(ReservedPrefix, "k"), (string, "\"a\"")]);
        assert_eq!(lex("r#match"), [(RawIdent, "r#match")]);
    }

    #[test]
    fn an_interpreter_line_is_not_an_attribute() {
        assert_eq!(shebang_len("#!/usr/bin/env run\nfn main() {}"), Some(18));
        assert_eq!(shebang_len("#![no_std]\nfn main() {}"), None);
        assert_eq!(shebang_len("#! /* why */ [no_std]"), None);
        assert_eq!(shebang_len("fn main() {}"), None);
    }
}
