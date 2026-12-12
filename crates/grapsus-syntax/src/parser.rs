//! Turns source text into a syntax tree.
//!
//! The parser knows the subset of Rust that Grapsus compiles today and says so about the rest:
//! anything outside it is refused as [`Reason::Unsupported`](crate::diagnostic::Reason), never
//! skipped or approximated. It stops at the first problem.

use crate::ast::*;
use crate::diagnostic::{Diagnostic, Span};
use crate::lexer::{self, Base, LiteralKind, TokenKind};

/// Parses one source file of an edition 2024 crate.
pub fn parse(src: &str) -> Result<Ast, Diagnostic> {
    if u32::try_from(src.len()).is_err() {
        return Err(Diagnostic::unsupported(
            Span::new(0, 0),
            "source files of 4 GiB or more",
        ));
    }
    let mut parser = Parser {
        src,
        tokens: significant_tokens(src)?,
        pos: 0,
        ast: Ast::default(),
        depth: 0,
        in_condition: false,
        in_cast_type: false,
        expr_depths: Vec::new(),
        block_depths: Vec::new(),
        too_deep: None,
    };
    crate::on_deep_stack(move || {
        parser.file()?;
        if let Some(span) = parser.too_deep {
            return Err(Diagnostic::unsupported(span, "code nested this deeply"));
        }
        Ok(parser.ast)
    })
}

/// A token the parser looks at: comments and whitespace are gone.
#[derive(Clone, Copy, Debug)]
struct Tok {
    kind: TokenKind,
    span: Span,
    /// Whether the next token starts exactly where this one ends, which is what lets `=` and
    /// `>` read as `=>`.
    joint: bool,
}

fn significant_tokens(src: &str) -> Result<Vec<Tok>, Diagnostic> {
    let mut tokens: Vec<Tok> = Vec::new();
    // rustc drops a byte order mark, then an interpreter line, before it lexes.
    let mut offset = if src.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    offset += lexer::shebang_len(&src[offset..]).unwrap_or(0);
    let mut offset = offset as u32;
    let mut after_trivia = true;
    for token in lexer::tokenize(&src[offset as usize..]) {
        let span = Span::new(offset, offset + token.len);
        offset += token.len;
        match token.kind {
            TokenKind::Whitespace
            | TokenKind::LineComment { doc: None }
            | TokenKind::BlockComment {
                doc: None,
                terminated: true,
            } => {
                after_trivia = true;
                continue;
            }
            TokenKind::BlockComment {
                terminated: false, ..
            } => {
                return Err(Diagnostic::invalid(span, "unterminated block comment"));
            }
            TokenKind::LineComment { doc: Some(_) } | TokenKind::BlockComment { doc: Some(_), .. } => {
                return Err(Diagnostic::unsupported(span, "documentation comments"));
            }
            TokenKind::Unknown => {
                return Err(Diagnostic::invalid(
                    span,
                    format!("unknown start of token: {}", span.text(src)),
                ));
            }
            TokenKind::InvalidIdent => {
                return Err(Diagnostic::invalid(span, "identifiers cannot contain emoji"));
            }
            TokenKind::ReservedPrefix | TokenKind::ReservedLifetimePrefix => {
                return Err(Diagnostic::invalid(
                    span,
                    format!("prefix `{}` is unknown", span.text(src)),
                ));
            }
            TokenKind::GuardedStringPrefix => {
                return Err(Diagnostic::invalid(
                    span,
                    "invalid string literal: `#\"` and `##` are reserved",
                ));
            }
            _ => {}
        }
        if !after_trivia && let Some(previous) = tokens.last_mut() {
            previous.joint = true;
        }
        after_trivia = false;
        tokens.push(Tok {
            kind: token.kind,
            span,
            joint: false,
        });
    }
    check_delimiters(&tokens)?;
    Ok(tokens)
}

/// Brackets have to pair up across the whole file before anything is parsed, as in `rustc`.
/// Doing it first also means a missing `}` is reported as that, and not as whatever the parser
/// trips over later.
fn check_delimiters(tokens: &[Tok]) -> Result<(), Diagnostic> {
    use TokenKind::*;
    let mut open: Vec<Tok> = Vec::new();
    for tok in tokens {
        let opener = match tok.kind {
            OpenParen | OpenBracket | OpenBrace => {
                open.push(*tok);
                continue;
            }
            CloseParen => OpenParen,
            CloseBracket => OpenBracket,
            CloseBrace => OpenBrace,
            _ => continue,
        };
        match open.pop() {
            Some(last) if last.kind == opener => {}
            Some(_) => return Err(Diagnostic::invalid(tok.span, "mismatched closing delimiter")),
            None => return Err(Diagnostic::invalid(tok.span, "unexpected closing delimiter")),
        }
    }
    match open.last() {
        Some(unclosed) => Err(Diagnostic::invalid(
            unclosed.span,
            "this file contains an unclosed delimiter",
        )),
        None => Ok(()),
    }
}

/// Words that can never be used as a name.
const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for", "if",
    "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self",
    "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "async",
    "await", "dyn", "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof",
    "unsized", "virtual", "yield", "try", "gen",
];

/// How deeply expressions, blocks and types may nest before Grapsus gives up, so that a
/// pathological file gets an error and not a stack overflow.
const MAX_DEPTH: u32 = 150;

/// How deep the finished syntax tree may be. A chain such as `a + b + c + ...` adds a level per
/// operator without recursing in the parser, so the tree is measured as it is built. Everything
/// after the parser walks the tree recursively and relies on this bound.
const MAX_TREE_DEPTH: u32 = 600;

struct Parser<'s> {
    src: &'s str,
    tokens: Vec<Tok>,
    pos: usize,
    ast: Ast,
    depth: u32,
    /// Parsing the condition of an `if` or `while`, where `name {` ends the condition and does
    /// not begin a struct literal.
    in_condition: bool,
    /// Parsing the type of an `as` cast, where a `<` after it is an error and not generics.
    in_cast_type: bool,
    /// The depth of the tree under each expression and block, by index.
    expr_depths: Vec<u32>,
    block_depths: Vec<u32>,
    /// Where the tree first went past [`MAX_TREE_DEPTH`], if it did.
    too_deep: Option<Span>,
}

type Parsed<T> = Result<T, Diagnostic>;

/// What an operator token sequence means between two operands.
enum Infix {
    Binary(BinOp),
    Assign,
    AssignOp(BinOp),
}

impl Parser<'_> {
    // Looking at tokens.

    fn peek_at(&self, ahead: usize) -> Option<Tok> {
        self.tokens.get(self.pos + ahead).copied()
    }

    fn peek(&self) -> Option<Tok> {
        self.peek_at(0)
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.peek().is_some_and(|tok| tok.kind == kind)
    }

    /// Whether the next tokens are exactly `kinds`, with nothing between them.
    fn at_joined(&self, kinds: &[TokenKind]) -> bool {
        kinds.iter().enumerate().all(|(i, kind)| {
            self.peek_at(i)
                .is_some_and(|tok| tok.kind == *kind && (i + 1 == kinds.len() || tok.joint))
        })
    }

    fn text(&self, tok: Tok) -> &str {
        tok.span.text(self.src)
    }

    fn at_word(&self, word: &str) -> bool {
        self.word_at(0, word)
    }

    fn word_at(&self, ahead: usize, word: &str) -> bool {
        self.peek_at(ahead)
            .is_some_and(|tok| tok.kind == TokenKind::Ident && self.text(tok) == word)
    }

    /// Where the next token is, or the end of the file.
    fn here(&self) -> Span {
        match self.peek() {
            Some(tok) => tok.span,
            None => {
                let end = self.src.len() as u32;
                Span::new(end, end)
            }
        }
    }

    /// The end of the token just consumed.
    fn last_end(&self) -> u32 {
        self.tokens[self.pos - 1].span.end
    }

    fn bump(&mut self) -> Tok {
        let tok = self.tokens[self.pos];
        self.pos += 1;
        tok
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        let found = self.at(kind);
        if found {
            self.pos += 1;
        }
        found
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.at_word(word);
        if found {
            self.pos += 1;
        }
        found
    }

    fn describe_next(&self) -> String {
        match self.peek() {
            Some(tok) => format!("`{}`", self.text(tok)),
            None => "the end of the file".to_string(),
        }
    }

    fn expected(&self, what: &str) -> Diagnostic {
        Diagnostic::invalid(
            self.here(),
            format!("expected {what}, found {}", self.describe_next()),
        )
    }

    fn expect(&mut self, kind: TokenKind, what: &str) -> Parsed<Tok> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            Err(self.expected(what))
        }
    }

    fn unsupported<T>(&self, what: &str) -> Parsed<T> {
        Err(Diagnostic::unsupported(self.here(), what))
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth == MAX_DEPTH {
            return self.unsupported("code nested this deeply");
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn ident(&mut self) -> Parsed<Ident> {
        match self.peek() {
            Some(tok) if tok.kind == TokenKind::Ident => {
                let text = self.text(tok);
                if KEYWORDS.contains(&text) {
                    return Err(Diagnostic::invalid(
                        tok.span,
                        format!("expected identifier, found keyword `{text}`"),
                    ));
                }
                if text == "_" {
                    return Err(Diagnostic::invalid(
                        tok.span,
                        "expected identifier, found reserved identifier `_`",
                    ));
                }
                // rustc treats two spellings of a name as the same name when they normalize to
                // the same characters (NFC). Grapsus compares the text as written, so it only
                // takes names where the two cannot differ.
                if !text.is_ascii() {
                    return Err(Diagnostic::unsupported(
                        tok.span,
                        "names with characters outside ASCII",
                    ));
                }
                self.pos += 1;
                Ok(Ident { span: tok.span })
            }
            Some(tok) if tok.kind == TokenKind::RawIdent => {
                Err(Diagnostic::unsupported(tok.span, "raw identifiers"))
            }
            _ => Err(self.expected("identifier")),
        }
    }

    // Items.

    fn file(&mut self) -> Parsed<()> {
        let kind_at = |parser: &Self, ahead| parser.peek_at(ahead).map(|tok| tok.kind);
        while kind_at(self, 0) == Some(TokenKind::Pound)
            && kind_at(self, 1) == Some(TokenKind::Bang)
            && kind_at(self, 2) == Some(TokenKind::OpenBracket)
        {
            let start = self.bump().span;
            self.bump();
            let attr = self.attr_body(start)?;
            self.ast.attrs.push(attr);
        }
        while self.peek().is_some() {
            let item = self.item()?;
            self.ast.items.push(item);
        }
        Ok(())
    }

    /// Parses `[...]` of an attribute, the `#` or `#!` already consumed.
    fn attr_body(&mut self, start: Span) -> Parsed<Attr> {
        self.expect(TokenKind::OpenBracket, "`[`")?;
        let mut tokens = String::new();
        let mut depth = 0usize;
        loop {
            let Some(tok) = self.peek() else {
                return Err(self.expected("`]`"));
            };
            match tok.kind {
                TokenKind::OpenBracket | TokenKind::OpenParen | TokenKind::OpenBrace => depth += 1,
                TokenKind::CloseBracket if depth == 0 => break,
                TokenKind::CloseBracket | TokenKind::CloseParen | TokenKind::CloseBrace => {
                    if depth == 0 {
                        return Err(self.expected("`]`"));
                    }
                    depth -= 1;
                }
                _ => {}
            }
            // A space keeps two words apart that the source kept apart.
            if !tokens.is_empty()
                && tok.kind == TokenKind::Ident
                && tokens.ends_with(|c: char| c.is_alphanumeric() || c == '_')
            {
                tokens.push(' ');
            }
            tokens.push_str(self.text(tok));
            self.pos += 1;
        }
        let end = self.bump().span;
        Ok(Attr {
            tokens,
            span: start.to(end),
        })
    }

    fn outer_attrs(&mut self) -> Parsed<Vec<Attr>> {
        let mut attrs = Vec::new();
        while self.at(TokenKind::Pound) {
            let start = self.bump().span;
            if self.at(TokenKind::Bang) {
                return Err(Diagnostic::invalid(
                    self.here(),
                    "an inner attribute is not permitted in this context",
                ));
            }
            attrs.push(self.attr_body(start)?);
        }
        Ok(attrs)
    }

    fn item(&mut self) -> Parsed<Item> {
        let start = self.here();
        let attrs = self.outer_attrs()?;
        let is_pub = self.eat_word("pub");
        if is_pub && self.at(TokenKind::OpenParen) {
            return self.unsupported("restricted visibility such as `pub(crate)`");
        }
        if self.at_word("fn") {
            return Ok(Item::Fn(self.fn_item(start, attrs, is_pub, false)?));
        }
        if self.at_word("extern") {
            self.bump();
            if self.at_word("crate") {
                return self.unsupported("`extern crate`");
            }
            self.abi()?;
            if self.at_word("fn") {
                return Ok(Item::Fn(self.fn_item(start, attrs, is_pub, true)?));
            }
            if self.at(TokenKind::OpenBrace) {
                return Err(Diagnostic::invalid(start, "extern blocks must be unsafe"));
            }
            return Err(self.expected("`fn` or `{`"));
        }
        if self.at_word("unsafe") && self.word_at(1, "extern") {
            self.bump();
            self.bump();
            self.abi()?;
            if !self.at(TokenKind::OpenBrace) {
                return self.unsupported("`unsafe` functions");
            }
            if let Some(attr) = attrs.first() {
                return Err(Diagnostic::unsupported(attr.span, "attributes on extern blocks"));
            }
            if is_pub {
                return Err(Diagnostic::invalid(
                    start,
                    "visibility qualifiers are not permitted here",
                ));
            }
            return Ok(Item::ExternBlock(self.extern_block(start)?));
        }
        if self.eat_word("enum") {
            if let Some(attr) = attrs.first() {
                return Err(Diagnostic::unsupported(attr.span, "enum attributes"));
            }
            let name = self.ident()?;
            if !self.eat(TokenKind::OpenBrace) {
                return self.unsupported("generic enums and where clauses");
            }
            let mut variants = Vec::new();
            while !self.at(TokenKind::CloseBrace) {
                if self.at(TokenKind::Pound) {
                    return self.unsupported("variant attributes");
                }
                variants.push(self.ident()?);
                if self.at(TokenKind::OpenParen) || self.at(TokenKind::OpenBrace) || self.at(TokenKind::Eq) {
                    return self.unsupported("variant payloads and explicit discriminants");
                }
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::CloseBrace, "`}`")?;
            if variants.is_empty() {
                return self.unsupported("empty enums");
            }
            return Ok(Item::Enum { name, variants });
        }
        if self.at_word("struct") {
            if let Some(attr) = attrs.first() {
                return Err(Diagnostic::unsupported(
                    attr.span,
                    "attributes on structs, such as `derive`",
                ));
            }
            return Ok(Item::Struct(self.struct_item(start)?));
        }
        let unsupported = [
            ("unsafe", "`unsafe` functions, traits and impls"),
            ("union", "unions"),
            ("use", "`use` declarations"),
            ("mod", "modules"),
            ("const", "constants and `const` functions"),
            ("static", "statics"),
            ("impl", "impl blocks"),
            ("trait", "traits"),
            ("type", "type aliases"),
            ("async", "`async` functions"),
            ("macro_rules", "macros"),
        ];
        for (word, what) in unsupported {
            if self.at_word(word) {
                return self.unsupported(what);
            }
        }
        if self.peek().is_some_and(|tok| tok.kind == TokenKind::Ident)
            && self.peek_at(1).is_some_and(|tok| tok.kind == TokenKind::Bang)
        {
            return self.unsupported("macros");
        }
        Err(self.expected("an item"))
    }

    /// Parses `struct Name { field: Type, ... }`, the cursor at `struct`.
    fn struct_item(&mut self, start: Span) -> Parsed<StructItem> {
        self.bump();
        let name = self.ident()?;
        if self.at(TokenKind::Lt) {
            return self.unsupported("generic structs");
        }
        if self.at(TokenKind::Semi) {
            return self.unsupported("unit structs");
        }
        if self.at(TokenKind::OpenParen) {
            return self.unsupported("tuple structs");
        }
        if self.at_word("where") {
            return self.unsupported("`where` clauses");
        }
        self.expect(TokenKind::OpenBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.at(TokenKind::CloseBrace) {
            if self.at(TokenKind::Pound) {
                return self.unsupported("attributes on fields");
            }
            if self.eat_word("pub") && self.at(TokenKind::OpenParen) {
                return self.unsupported("restricted visibility such as `pub(crate)`");
            }
            let field = self.ident()?;
            self.expect(TokenKind::Colon, "`:`")?;
            let ty = self.ty()?;
            fields.push(FieldDef { name: field, ty });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        let end = self.expect(TokenKind::CloseBrace, "`,` or `}`")?.span;
        Ok(StructItem {
            name,
            fields,
            span: start.to(end),
        })
    }

    /// Parses the fields of a struct literal, the cursor at `{`.
    fn struct_literal(&mut self, name: Ident, start: Span) -> Parsed<ExprId> {
        self.bump();
        let was_in_condition = std::mem::replace(&mut self.in_condition, false);
        let mut fields = Vec::new();
        while !self.at(TokenKind::CloseBrace) {
            if self.at_joined(&[TokenKind::Dot, TokenKind::Dot]) {
                return self.unsupported("struct update syntax `..`");
            }
            if self.at(TokenKind::Pound) {
                return self.unsupported("attributes on fields");
            }
            if matches!(self.peek().map(|tok| tok.kind), Some(TokenKind::Literal { .. })) {
                return self.unsupported("numbered fields");
            }
            let field = self.ident()?;
            let value = if self.eat(TokenKind::Colon) {
                self.expr()?
            } else {
                self.push(ExprKind::Name(field), field.span)
            };
            fields.push(FieldInit { name: field, value });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::CloseBrace, "`,` or `}`")?;
        self.in_condition = was_in_condition;
        Ok(self.push(ExprKind::StructLit(name, fields), self.span_from(start)))
    }

    /// Parses the optional ABI string after `extern`. Only `"C"`, which is also what a missing
    /// string means.
    fn abi(&mut self) -> Parsed<()> {
        let Some(tok) = self.peek() else { return Ok(()) };
        if let TokenKind::Literal {
            kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. },
            ..
        } = tok.kind
        {
            if self.text(tok) != "\"C\"" {
                return self.unsupported("ABIs other than \"C\"");
            }
            self.bump();
        }
        Ok(())
    }

    fn fn_item(&mut self, start: Span, attrs: Vec<Attr>, is_pub: bool, is_extern_c: bool) -> Parsed<FnItem> {
        self.bump();
        let name = self.ident()?;
        if self.at(TokenKind::Lt) {
            return self.unsupported("generic functions");
        }
        let params = self.params(false)?;
        let ret = self.return_type()?;
        if self.at_word("where") {
            return self.unsupported("`where` clauses");
        }
        if !self.at(TokenKind::OpenBrace) {
            return Err(self.expected("`{`"));
        }
        let body = self.block()?;
        Ok(FnItem {
            attrs,
            is_pub,
            is_extern_c,
            name,
            params,
            ret,
            body,
            span: start.to(self.ast.block(body).span),
        })
    }

    fn return_type(&mut self) -> Parsed<Option<Type>> {
        if self.at_joined(&[TokenKind::Minus, TokenKind::Gt]) {
            self.bump();
            self.bump();
            return Ok(Some(self.ty()?));
        }
        Ok(None)
    }

    fn params(&mut self, foreign: bool) -> Parsed<Vec<Param>> {
        self.expect(TokenKind::OpenParen, "`(`")?;
        let mut params = Vec::new();
        while !self.at(TokenKind::CloseParen) {
            if self.at(TokenKind::Dot) {
                return self.unsupported("variadic functions");
            }
            if self.at(TokenKind::Pound) {
                return self.unsupported("attributes on parameters");
            }
            if self.at_word("self") || self.at(TokenKind::And) {
                return self.unsupported("methods");
            }
            let pat = self.pat()?;
            if foreign && let Pat::Binding { mutable: true, name } = pat {
                return Err(Diagnostic::invalid(
                    name.span,
                    "patterns aren't allowed in foreign function declarations",
                ));
            }
            self.expect(TokenKind::Colon, "`:`")?;
            let ty = self.ty()?;
            params.push(Param { pat, ty });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::CloseParen, "`)`")?;
        Ok(params)
    }

    fn extern_block(&mut self, start: Span) -> Parsed<ExternBlock> {
        self.expect(TokenKind::OpenBrace, "`{`")?;
        let mut fns = Vec::new();
        while !self.at(TokenKind::CloseBrace) {
            let fn_start = self.here();
            if self.at(TokenKind::Pound) {
                return self.unsupported("attributes inside extern blocks");
            }
            let is_pub = self.eat_word("pub");
            if is_pub && self.at(TokenKind::OpenParen) {
                return self.unsupported("restricted visibility such as `pub(crate)`");
            }
            let is_safe = self.eat_word("safe");
            if !is_safe {
                self.eat_word("unsafe");
            }
            if self.at_word("static") {
                return self.unsupported("statics");
            }
            if self.at_word("type") {
                return self.unsupported("extern types");
            }
            if !self.eat_word("fn") {
                return Err(self.expected("`fn`"));
            }
            let name = self.ident()?;
            if self.at(TokenKind::Lt) {
                return self.unsupported("generic functions");
            }
            let params = self.params(true)?;
            let ret = self.return_type()?;
            let end = self.expect(TokenKind::Semi, "`;`")?.span;
            fns.push(ForeignFn {
                is_pub,
                is_safe,
                name,
                params,
                ret,
                span: fn_start.to(end),
            });
        }
        let end = self.bump().span;
        Ok(ExternBlock {
            fns,
            span: start.to(end),
        })
    }

    // Patterns and types.

    fn pat(&mut self) -> Parsed<Pat> {
        if self.at_word("_") {
            return Ok(Pat::Wild(self.bump().span));
        }
        let mutable = self.eat_word("mut");
        if self.at_word("ref") {
            return self.unsupported("`ref` patterns");
        }
        let Some(tok) = self.peek() else {
            return Err(self.expected("a pattern"));
        };
        match tok.kind {
            TokenKind::Ident if !KEYWORDS.contains(&self.text(tok)) => {
                let name = self.ident()?;
                let more = matches!(
                    self.peek().map(|next| next.kind),
                    Some(
                        TokenKind::At
                            | TokenKind::OpenParen
                            | TokenKind::OpenBrace
                            | TokenKind::Bang
                            | TokenKind::Dot
                    )
                ) || self.at_joined(&[TokenKind::Colon, TokenKind::Colon]);
                if more {
                    return self.unsupported("patterns other than a name or `_`");
                }
                Ok(Pat::Binding { mutable, name })
            }
            TokenKind::OpenParen
            | TokenKind::OpenBracket
            | TokenKind::And
            | TokenKind::Literal { .. }
            | TokenKind::Minus
            | TokenKind::Dot
            | TokenKind::RawIdent => self.unsupported("patterns other than a name or `_`"),
            _ => Err(self.expected("a pattern")),
        }
    }

    fn ty(&mut self) -> Parsed<Type> {
        self.nested(Self::ty_inner)
    }

    fn ty_inner(&mut self) -> Parsed<Type> {
        let start = self.here();
        let Some(tok) = self.peek() else {
            return Err(self.expected("a type"));
        };
        let kind = match tok.kind {
            TokenKind::OpenParen => {
                self.bump();
                if !self.eat(TokenKind::CloseParen) {
                    return self.unsupported("tuple and parenthesized types");
                }
                TypeKind::Unit
            }
            TokenKind::Bang => {
                self.bump();
                TypeKind::Never
            }
            TokenKind::And => {
                self.bump();
                if matches!(
                    self.peek().map(|tok| tok.kind),
                    Some(TokenKind::Lifetime { .. } | TokenKind::RawLifetime)
                ) {
                    return self.unsupported("lifetimes");
                }
                if self.at_word("mut") {
                    return self.unsupported("`&mut` references");
                }
                TypeKind::Ref(Box::new(self.ty()?))
            }
            TokenKind::Ident => {
                for (word, what) in [
                    ("fn", "function pointer types"),
                    ("impl", "`impl Trait` types"),
                    ("dyn", "trait objects"),
                    ("unsafe", "function pointer types"),
                    ("extern", "function pointer types"),
                    ("for", "higher-ranked types"),
                    ("Self", "`Self`"),
                    ("crate", "paths starting with `crate`"),
                    ("self", "paths starting with `self`"),
                    ("super", "paths starting with `super`"),
                ] {
                    if self.at_word(word) {
                        return self.unsupported(what);
                    }
                }
                if self.at_word("_") {
                    return self.unsupported("the inferred type `_`");
                }
                let mut segments = vec![self.ident()?];
                while self.at_joined(&[TokenKind::Colon, TokenKind::Colon]) {
                    self.bump();
                    self.bump();
                    if self.at(TokenKind::Lt) {
                        return self.unsupported("generic types");
                    }
                    segments.push(self.ident()?);
                }
                if self.at(TokenKind::Lt) && !self.in_cast_type {
                    return self.unsupported("generic types");
                }
                TypeKind::Path(segments)
            }
            TokenKind::Star => return self.unsupported("raw pointer types"),
            TokenKind::RawIdent => return self.unsupported("raw identifiers"),
            TokenKind::OpenBracket => return self.unsupported("array and slice types"),
            TokenKind::Lt | TokenKind::Colon => return self.unsupported("qualified and global paths"),
            TokenKind::Question => return self.unsupported("`?Sized` bounds"),
            _ => return Err(self.expected("a type")),
        };
        Ok(Type {
            kind,
            span: Span::new(start.start, self.last_end()),
        })
    }

    // Blocks and statements.

    fn block(&mut self) -> Parsed<BlockId> {
        self.nested(Self::block_inner)
    }

    fn block_inner(&mut self) -> Parsed<BlockId> {
        let was_in_condition = std::mem::replace(&mut self.in_condition, false);
        let start = self.expect(TokenKind::OpenBrace, "`{`")?.span;
        let mut stmts = Vec::new();
        let mut tail = None;
        loop {
            if self.eat(TokenKind::Semi) {
                continue;
            }
            if self.at(TokenKind::CloseBrace) {
                break;
            }
            if self.peek().is_none() {
                return Err(self.expected("`}`"));
            }
            if self.at_word("let") {
                stmts.push(self.let_stmt()?);
                continue;
            }
            self.refuse_item_in_block()?;
            let block_like = self.at_block_like();
            let expr = if block_like {
                self.block_like()?
            } else {
                self.expr()?
            };
            if self.eat(TokenKind::Semi) {
                stmts.push(Stmt::Semi(expr));
            } else if self.at(TokenKind::CloseBrace) {
                tail = Some(expr);
            } else if block_like {
                if matches!(
                    self.peek().map(|tok| tok.kind),
                    Some(TokenKind::Dot | TokenKind::Question)
                ) {
                    return self.unsupported(
                        "using the value of a block, `if`, `loop` or `while` that starts a statement",
                    );
                }
                stmts.push(Stmt::Expr(expr));
            } else {
                return Err(self.expected("`;` or `}`"));
            }
        }
        let end = self.bump().span;
        self.in_condition = was_in_condition;
        let below = stmts
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Let { init, .. } => *init,
                Stmt::Semi(expr) | Stmt::Expr(expr) => Some(*expr),
            })
            .chain(tail)
            .map(|expr| self.expr_depths[expr.0 as usize])
            .max()
            .unwrap_or(0);
        self.note_depth(below + 1, start);
        self.block_depths.push(below + 1);
        self.ast.blocks.push(Block {
            stmts,
            tail,
            span: start.to(end),
        });
        Ok(BlockId(self.ast.blocks.len() as u32 - 1))
    }

    fn refuse_item_in_block(&self) -> Parsed<()> {
        if self.at(TokenKind::Pound) {
            return self.unsupported("attributes on statements");
        }
        let next_is_brace = self
            .peek_at(1)
            .is_some_and(|tok| tok.kind == TokenKind::OpenBrace);
        let items = [
            "fn", "struct", "enum", "use", "mod", "static", "impl", "trait", "type", "extern", "pub",
        ];
        let is_item = items.iter().any(|word| self.at_word(word))
            // `const {` is an expression; anything else after `const` is an item.
            || (self.at_word("const") && !next_is_brace)
            || (self.at_word("unsafe")
                && ["fn", "impl", "trait", "extern", "mod"].iter().any(|word| self.word_at(1, word)));
        if is_item {
            return self.unsupported("items inside a function body");
        }
        Ok(())
    }

    fn let_stmt(&mut self) -> Parsed<Stmt> {
        let start = self.bump().span;
        let pat = self.pat()?;
        let ty = if self.eat(TokenKind::Colon) {
            Some(self.ty()?)
        } else {
            None
        };
        let init = if self.at(TokenKind::Eq) && !self.at_joined(&[TokenKind::Eq, TokenKind::Eq]) {
            self.bump();
            Some(self.expr()?)
        } else {
            None
        };
        if self.at_word("else") {
            return self.unsupported("`let ... else`");
        }
        let end = self.expect(TokenKind::Semi, "`;`")?.span;
        Ok(Stmt::Let {
            pat,
            ty,
            init,
            span: start.to(end),
        })
    }

    // Expressions.

    fn push(&mut self, kind: ExprKind, span: Span) -> ExprId {
        let expr = |id: &ExprId| self.expr_depths[id.0 as usize];
        let block = |id: &BlockId| self.block_depths[id.0 as usize];
        let below = match &kind {
            ExprKind::Int(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit
            | ExprKind::Variant(_, _)
            | ExprKind::Name(_)
            | ExprKind::Continue
            | ExprKind::Break(None)
            | ExprKind::Return(None) => 0,
            ExprKind::Unary(_, inner)
            | ExprKind::Cast(inner, _)
            | ExprKind::Paren(inner)
            | ExprKind::Field(inner, _)
            | ExprKind::Break(Some(inner))
            | ExprKind::Return(Some(inner)) => expr(inner),
            ExprKind::Binary(_, lhs, rhs) | ExprKind::Assign(lhs, rhs) | ExprKind::AssignOp(_, lhs, rhs) => {
                expr(lhs).max(expr(rhs))
            }
            ExprKind::Match(value, arms) => {
                arms.iter().map(|arm| expr(&arm.body)).fold(expr(value), u32::max)
            }
            ExprKind::Call(callee, args) => args.iter().map(expr).fold(expr(callee), u32::max),
            ExprKind::StructLit(_, fields) => {
                fields.iter().map(|field| expr(&field.value)).max().unwrap_or(0)
            }
            ExprKind::Block(body) | ExprKind::Unsafe(body) | ExprKind::Loop { body } => block(body),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => expr(cond)
                .max(block(then))
                .max(otherwise.as_ref().map_or(0, expr)),
            ExprKind::While { cond, body } => expr(cond).max(block(body)),
        };
        self.note_depth(below + 1, span);
        self.expr_depths.push(below + 1);
        self.ast.exprs.push(Expr { kind, span });
        ExprId(self.ast.exprs.len() as u32 - 1)
    }

    fn note_depth(&mut self, depth: u32, span: Span) {
        if depth > MAX_TREE_DEPTH && self.too_deep.is_none() {
            self.too_deep = Some(span);
        }
    }

    fn span_from(&self, start: Span) -> Span {
        Span::new(start.start, self.last_end())
    }

    /// Whether the next expression is one that ends a statement by itself, without a `;`.
    fn at_block_like(&self) -> bool {
        self.at(TokenKind::OpenBrace)
            || ["if", "while", "loop", "match"]
                .iter()
                .any(|word| self.at_word(word))
            || (self.at_word("unsafe")
                && self
                    .peek_at(1)
                    .is_some_and(|tok| tok.kind == TokenKind::OpenBrace))
    }

    fn block_like(&mut self) -> Parsed<ExprId> {
        self.nested(Self::block_like_inner)
    }

    fn block_like_inner(&mut self) -> Parsed<ExprId> {
        let start = self.here();
        if self.at(TokenKind::OpenBrace) {
            let block = self.block()?;
            return Ok(self.push(ExprKind::Block(block), self.span_from(start)));
        }
        if self.eat_word("unsafe") {
            let block = self.block()?;
            return Ok(self.push(ExprKind::Unsafe(block), self.span_from(start)));
        }
        if self.eat_word("match") {
            let value = self.condition()?;
            self.expect(TokenKind::OpenBrace, "an opening brace")?;
            let outer = std::mem::take(&mut self.in_condition);
            let mut arms = Vec::new();
            while !self.at(TokenKind::CloseBrace) {
                let pattern = if self.eat_word("_") {
                    None
                } else {
                    if !self.at(TokenKind::Ident) || KEYWORDS.contains(&self.text(self.peek().unwrap())) {
                        return self.unsupported("patterns other than enum variants and _");
                    }
                    let name = self.ident()?;
                    if !self.at_joined(&[TokenKind::Colon, TokenKind::Colon]) {
                        return self.unsupported("unqualified patterns");
                    }
                    self.bump();
                    self.bump();
                    Some((name, self.ident()?))
                };
                if !self.at_joined(&[TokenKind::Eq, TokenKind::Gt]) {
                    return self.unsupported("complex patterns and guards");
                }
                self.bump();
                self.bump();
                let block_like = self.at_block_like();
                let body = if block_like {
                    self.block_like()?
                } else {
                    self.expr()?
                };
                arms.push(MatchArm { pattern, body });
                if !self.eat(TokenKind::Comma) && !block_like && !self.at(TokenKind::CloseBrace) {
                    return self.unsupported("match arms without separating commas");
                }
            }
            self.bump();
            self.in_condition = outer;
            return Ok(self.push(ExprKind::Match(value, arms), self.span_from(start)));
        }
        if self.eat_word("if") {
            let cond = self.condition()?;
            let then = self.block()?;
            let otherwise = if self.eat_word("else") {
                if self.at_word("if") {
                    Some(self.block_like()?)
                } else {
                    let else_start = self.here();
                    let block = self.block()?;
                    Some(self.push(ExprKind::Block(block), self.span_from(else_start)))
                }
            } else {
                None
            };
            return Ok(self.push(
                ExprKind::If {
                    cond,
                    then,
                    otherwise,
                },
                self.span_from(start),
            ));
        }
        if self.eat_word("while") {
            let cond = self.condition()?;
            let body = self.block()?;
            return Ok(self.push(ExprKind::While { cond, body }, self.span_from(start)));
        }
        if self.eat_word("loop") {
            let body = self.block()?;
            return Ok(self.push(ExprKind::Loop { body }, self.span_from(start)));
        }
        Err(self.expected("an expression"))
    }

    fn condition(&mut self) -> Parsed<ExprId> {
        if self.at_word("let") {
            return self.unsupported("`if let` and `while let`");
        }
        let was_in_condition = std::mem::replace(&mut self.in_condition, true);
        let cond = self.expr();
        self.in_condition = was_in_condition;
        cond
    }

    fn expr(&mut self) -> Parsed<ExprId> {
        self.nested(Self::assignment)
    }

    /// The operator at the cursor, if the next tokens form one, and how many tokens it is.
    fn infix(&self) -> Option<(Infix, usize)> {
        use TokenKind::*;
        let assign = |op| Infix::AssignOp(op);
        let table: &[(&[TokenKind], Infix)] = &[
            (&[Lt, Lt, Eq], assign(BinOp::Shl)),
            (&[Gt, Gt, Eq], assign(BinOp::Shr)),
            (&[Or, Or], Infix::Binary(BinOp::Or)),
            (&[And, And], Infix::Binary(BinOp::And)),
            (&[Eq, Eq], Infix::Binary(BinOp::Eq)),
            (&[Bang, Eq], Infix::Binary(BinOp::Ne)),
            (&[Lt, Eq], Infix::Binary(BinOp::Le)),
            (&[Gt, Eq], Infix::Binary(BinOp::Ge)),
            (&[Lt, Lt], Infix::Binary(BinOp::Shl)),
            (&[Gt, Gt], Infix::Binary(BinOp::Shr)),
            (&[Plus, Eq], assign(BinOp::Add)),
            (&[Minus, Eq], assign(BinOp::Sub)),
            (&[Star, Eq], assign(BinOp::Mul)),
            (&[Slash, Eq], assign(BinOp::Div)),
            (&[Percent, Eq], assign(BinOp::Rem)),
            (&[And, Eq], assign(BinOp::BitAnd)),
            (&[Or, Eq], assign(BinOp::BitOr)),
            (&[Caret, Eq], assign(BinOp::BitXor)),
            (&[Lt], Infix::Binary(BinOp::Lt)),
            (&[Gt], Infix::Binary(BinOp::Gt)),
            (&[Plus], Infix::Binary(BinOp::Add)),
            (&[Minus], Infix::Binary(BinOp::Sub)),
            (&[Star], Infix::Binary(BinOp::Mul)),
            (&[Slash], Infix::Binary(BinOp::Div)),
            (&[Percent], Infix::Binary(BinOp::Rem)),
            (&[And], Infix::Binary(BinOp::BitAnd)),
            (&[Or], Infix::Binary(BinOp::BitOr)),
            (&[Caret], Infix::Binary(BinOp::BitXor)),
            (&[Eq], Infix::Assign),
        ];
        // `=>` and `->` are not operators between expressions.
        if self.at_joined(&[Eq, Gt]) || self.at_joined(&[Minus, Gt]) {
            return None;
        }
        table
            .iter()
            .find(|(kinds, _)| self.at_joined(kinds))
            .map(|(kinds, infix)| {
                let infix = match infix {
                    Infix::Binary(op) => Infix::Binary(*op),
                    Infix::AssignOp(op) => Infix::AssignOp(*op),
                    Infix::Assign => Infix::Assign,
                };
                (infix, kinds.len())
            })
    }

    fn assignment(&mut self) -> Parsed<ExprId> {
        let start = self.here();
        let lhs = self.binary(0)?;
        match self.infix() {
            Some((Infix::Assign, len)) => {
                self.pos += len;
                let rhs = self.expr()?;
                Ok(self.push(ExprKind::Assign(lhs, rhs), self.span_from(start)))
            }
            Some((Infix::AssignOp(op), len)) => {
                self.pos += len;
                let rhs = self.expr()?;
                Ok(self.push(ExprKind::AssignOp(op, lhs, rhs), self.span_from(start)))
            }
            _ => {
                if self.at_joined(&[TokenKind::Dot, TokenKind::Dot]) {
                    return self.unsupported("range expressions");
                }
                Ok(lhs)
            }
        }
    }

    /// How tightly a binary operator binds. Higher binds tighter.
    fn precedence(op: BinOp) -> u8 {
        match op {
            BinOp::Or => 1,
            BinOp::And => 2,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 3,
            BinOp::BitOr => 4,
            BinOp::BitXor => 5,
            BinOp::BitAnd => 6,
            BinOp::Shl | BinOp::Shr => 7,
            BinOp::Add | BinOp::Sub => 8,
            BinOp::Mul | BinOp::Div | BinOp::Rem => 9,
        }
    }

    /// Parses operators that bind at least as tightly as `min`.
    fn binary(&mut self, min: u8) -> Parsed<ExprId> {
        let start = self.here();
        let mut lhs = self.cast()?;
        let mut last_was_comparison = false;
        while let Some((Infix::Binary(op), len)) = self.infix() {
            let precedence = Self::precedence(op);
            if precedence < min {
                break;
            }
            if op.is_comparison() && last_was_comparison {
                return Err(Diagnostic::invalid(
                    self.here(),
                    "comparison operators cannot be chained",
                ));
            }
            self.pos += len;
            let rhs = self.nested(|parser| parser.binary(precedence + 1))?;
            lhs = self.push(ExprKind::Binary(op, lhs, rhs), self.span_from(start));
            last_was_comparison = op.is_comparison();
        }
        Ok(lhs)
    }

    fn cast(&mut self) -> Parsed<ExprId> {
        let start = self.here();
        let mut expr = self.unary()?;
        while self.eat_word("as") {
            let was_in_cast_type = std::mem::replace(&mut self.in_cast_type, true);
            let ty = self.ty();
            self.in_cast_type = was_in_cast_type;
            let ty = ty?;
            // rustc reads a `<` after a type as the start of generic arguments.
            if let Some((Infix::Binary(op @ (BinOp::Lt | BinOp::Shl)), _)) = self.infix() {
                return Err(Diagnostic::invalid(
                    self.here(),
                    format!(
                        "`{}` is interpreted as a start of generic arguments, not as an operator; put the cast in parentheses",
                        op.symbol()
                    ),
                ));
            }
            expr = self.push(ExprKind::Cast(expr, ty), self.span_from(start));
        }
        Ok(expr)
    }

    fn unary(&mut self) -> Parsed<ExprId> {
        let start = self.here();
        let op = match self.peek().map(|tok| tok.kind) {
            Some(TokenKind::Minus) => UnOp::Neg,
            Some(TokenKind::Bang) => UnOp::Not,
            Some(TokenKind::Star) => return self.unsupported("dereferencing"),
            Some(TokenKind::And) => return self.unsupported("borrowing with `&`"),
            _ => return self.postfix(),
        };
        self.bump();
        let operand = self.nested(Self::unary)?;
        Ok(self.push(ExprKind::Unary(op, operand), self.span_from(start)))
    }

    fn postfix(&mut self) -> Parsed<ExprId> {
        let start = self.here();
        let mut expr = self.primary()?;
        loop {
            match self.peek().map(|tok| tok.kind) {
                Some(TokenKind::OpenParen) => {
                    self.bump();
                    let was_in_condition = std::mem::replace(&mut self.in_condition, false);
                    let mut args = Vec::new();
                    while !self.at(TokenKind::CloseParen) {
                        args.push(self.expr()?);
                        if !self.eat(TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(TokenKind::CloseParen, "`)` or `,`")?;
                    self.in_condition = was_in_condition;
                    expr = self.push(ExprKind::Call(expr, args), self.span_from(start));
                }
                Some(TokenKind::Dot) if !self.at_joined(&[TokenKind::Dot, TokenKind::Dot]) => {
                    self.bump();
                    let is_word = self.peek().is_some_and(|tok| tok.kind == TokenKind::Ident);
                    if !is_word {
                        return self.unsupported("numbered fields and `.await`");
                    }
                    let followed_by_call = self
                        .peek_at(1)
                        .is_some_and(|tok| tok.kind == TokenKind::OpenParen)
                        || self
                            .peek_at(1)
                            .is_some_and(|tok| tok.kind == TokenKind::Colon && tok.joint);
                    if followed_by_call || self.at_word("await") {
                        return self.unsupported("method calls and `.await`");
                    }
                    let field = self.ident()?;
                    expr = self.push(ExprKind::Field(expr, field), self.span_from(start));
                }
                Some(TokenKind::OpenBracket) => return self.unsupported("indexing"),
                Some(TokenKind::Question) => return self.unsupported("the `?` operator"),
                _ => return Ok(expr),
            }
        }
    }

    /// Whether the next token could begin the value of a `break` or `return`.
    fn at_expr_start(&self) -> bool {
        match self.peek() {
            None => false,
            Some(tok) => match tok.kind {
                TokenKind::Ident => !matches!(self.text(tok), "as" | "else" | "in" | "where"),
                TokenKind::RawIdent
                | TokenKind::Literal { .. }
                | TokenKind::Lifetime { .. }
                | TokenKind::RawLifetime
                | TokenKind::OpenParen
                | TokenKind::OpenBracket
                | TokenKind::OpenBrace
                | TokenKind::Minus
                | TokenKind::Bang
                | TokenKind::Star
                | TokenKind::And
                | TokenKind::Or
                | TokenKind::Lt
                | TokenKind::Dot
                | TokenKind::Pound => true,
                _ => false,
            },
        }
    }

    fn jump_value(&mut self, keyword: &str) -> Parsed<Option<ExprId>> {
        if !self.at_expr_start() {
            return Ok(None);
        }
        if self.at(TokenKind::OpenBrace) {
            // In `while break {}` the brace starts the loop body.
            if self.in_condition {
                return Ok(None);
            }
            return self.unsupported(&format!("`{keyword}` directly followed by `{{`"));
        }
        // rustc lets the value of a `break` or `return` be a struct literal even inside a
        // condition: `if break P { x: 1 } {}` breaks with a `P`.
        let was_in_condition = std::mem::replace(&mut self.in_condition, false);
        let value = self.expr();
        self.in_condition = was_in_condition;
        Ok(Some(value?))
    }

    fn primary(&mut self) -> Parsed<ExprId> {
        let Some(tok) = self.peek() else {
            return Err(self.expected("an expression"));
        };
        let start = tok.span;
        match tok.kind {
            TokenKind::Literal { kind, suffix_start } => {
                self.bump();
                let literal = self.int_literal(tok, kind, suffix_start)?;
                Ok(self.push(ExprKind::Int(literal), start))
            }
            TokenKind::OpenParen => {
                self.bump();
                if self.eat(TokenKind::CloseParen) {
                    return Ok(self.push(ExprKind::Unit, self.span_from(start)));
                }
                let was_in_condition = std::mem::replace(&mut self.in_condition, false);
                let inner = self.expr()?;
                self.in_condition = was_in_condition;
                if self.at(TokenKind::Comma) {
                    return self.unsupported("tuples");
                }
                self.expect(TokenKind::CloseParen, "`)`")?;
                Ok(self.push(ExprKind::Paren(inner), self.span_from(start)))
            }
            TokenKind::OpenBrace => self.block_like(),
            TokenKind::Ident => self.word_expr(tok),
            TokenKind::RawIdent => self.unsupported("raw identifiers"),
            TokenKind::Lifetime { .. } | TokenKind::RawLifetime => self.unsupported("loop labels"),
            TokenKind::OpenBracket => self.unsupported("arrays"),
            TokenKind::Or => self.unsupported("closures"),
            TokenKind::Lt | TokenKind::Colon => self.unsupported("qualified and global paths"),
            TokenKind::Dot => self.unsupported("range expressions"),
            TokenKind::Pound => self.unsupported("attributes on expressions"),
            _ => Err(self.expected("an expression")),
        }
    }

    /// An expression that starts with a word: a keyword form, `true`, `false` or a name.
    fn word_expr(&mut self, tok: Tok) -> Parsed<ExprId> {
        let start = tok.span;
        let unsupported = [
            ("for", "`for` loops"),
            ("async", "`async` blocks"),
            ("move", "closures"),
            ("const", "`const` blocks"),
            ("static", "closures"),
            ("let", "`let` in expressions"),
            ("self", "`self` and paths starting with `self`"),
            ("Self", "`Self`"),
            ("crate", "paths"),
            ("super", "paths"),
            ("try", "`try` blocks"),
            ("gen", "`gen` blocks"),
            ("yield", "`yield`"),
            ("become", "`become`"),
            ("do", "`do yeet`"),
        ];
        let text = self.text(tok);
        if let Some((_, what)) = unsupported.iter().find(|(word, _)| *word == text) {
            return self.unsupported(what);
        }
        match text {
            "true" | "false" => {
                let value = text == "true";
                self.bump();
                Ok(self.push(ExprKind::Bool(value), start))
            }
            "if" | "while" | "loop" | "match" => self.block_like(),
            "unsafe" => {
                if !self
                    .peek_at(1)
                    .is_some_and(|next| next.kind == TokenKind::OpenBrace)
                {
                    self.bump();
                    return Err(self.expected("`{`"));
                }
                self.block_like()
            }
            "break" => {
                self.bump();
                if matches!(
                    self.peek().map(|next| next.kind),
                    Some(TokenKind::Lifetime { .. } | TokenKind::RawLifetime)
                ) {
                    return self.unsupported("loop labels");
                }
                let value = self.jump_value("break")?;
                Ok(self.push(ExprKind::Break(value), self.span_from(start)))
            }
            "continue" => {
                self.bump();
                if matches!(
                    self.peek().map(|next| next.kind),
                    Some(TokenKind::Lifetime { .. } | TokenKind::RawLifetime)
                ) {
                    return self.unsupported("loop labels");
                }
                Ok(self.push(ExprKind::Continue, start))
            }
            "return" => {
                self.bump();
                let value = self.jump_value("return")?;
                Ok(self.push(ExprKind::Return(value), self.span_from(start)))
            }
            "_" => {
                let assigned = self
                    .peek_at(1)
                    .is_some_and(|next| next.kind == TokenKind::Eq && !next.joint);
                if assigned {
                    return self.unsupported("assigning to `_`");
                }
                Err(Diagnostic::invalid(
                    start,
                    "in expressions, `_` can only be used on the left-hand side of an assignment",
                ))
            }
            _ => {
                if KEYWORDS.contains(&text) {
                    return Err(self.expected("an expression"));
                }
                let name = self.ident()?;
                if self.at_joined(&[TokenKind::Colon, TokenKind::Colon]) {
                    self.bump();
                    self.bump();
                    if !self.at(TokenKind::Ident) {
                        return self.unsupported("generic paths");
                    }
                    let variant = self.ident()?;
                    if self.at(TokenKind::Colon)
                        || self.at(TokenKind::Bang)
                        || (!self.in_condition && self.at(TokenKind::OpenBrace))
                    {
                        return self.unsupported("long paths, macros and braced variants");
                    }
                    return Ok(self.push(ExprKind::Variant(name, variant), self.span_from(start)));
                }
                if self.at(TokenKind::Bang) && !self.at_joined(&[TokenKind::Bang, TokenKind::Eq]) {
                    return self.unsupported("macros");
                }
                if self.at(TokenKind::OpenBrace) && !self.in_condition {
                    return self.struct_literal(name, start);
                }
                Ok(self.push(ExprKind::Name(name), start))
            }
        }
    }

    fn int_literal(&self, tok: Tok, kind: LiteralKind, suffix_start: u32) -> Parsed<IntLit> {
        let error = |message: &str| Err(Diagnostic::invalid(tok.span, message));
        let (base, empty) = match kind {
            LiteralKind::Int { base, empty } => (base, empty),
            LiteralKind::Float { .. } => {
                return Err(Diagnostic::unsupported(tok.span, "floating-point numbers"));
            }
            LiteralKind::Char { terminated: false } | LiteralKind::Byte { terminated: false } => {
                return error("unterminated character literal");
            }
            LiteralKind::Str { terminated: false }
            | LiteralKind::ByteStr { terminated: false }
            | LiteralKind::CStr { terminated: false } => {
                return error("unterminated double quote string");
            }
            LiteralKind::RawStr { hashes: None }
            | LiteralKind::RawByteStr { hashes: None }
            | LiteralKind::RawCStr { hashes: None } => {
                return error("malformed raw string");
            }
            LiteralKind::Char { .. } | LiteralKind::Byte { .. } => {
                return Err(Diagnostic::unsupported(tok.span, "character literals"));
            }
            _ => return Err(Diagnostic::unsupported(tok.span, "string literals")),
        };
        if empty {
            return error("no valid digits found for number");
        }
        let text = self.text(tok);
        let (radix, digits) = match base {
            Base::Decimal => (10, &text[..suffix_start as usize]),
            Base::Binary => (2, &text[2..suffix_start as usize]),
            Base::Octal => (8, &text[2..suffix_start as usize]),
            Base::Hexadecimal => (16, &text[2..suffix_start as usize]),
        };
        let mut value: u128 = 0;
        for digit in digits.chars().filter(|c| *c != '_') {
            let Some(digit) = digit.to_digit(radix) else {
                return error(&format!("invalid digit for a base {radix} literal"));
            };
            value = match value
                .checked_mul(radix as u128)
                .and_then(|value| value.checked_add(digit as u128))
            {
                Some(value) => value,
                None => return error("integer literal is too large"),
            };
        }
        let suffix = (suffix_start < tok.span.end - tok.span.start).then(|| Ident {
            span: Span::new(tok.span.start + suffix_start, tok.span.end),
        });
        Ok(IntLit { value, suffix })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::Reason;

    /// The expression with every grouping made explicit.
    fn show(ast: &Ast, src: &str, id: ExprId) -> String {
        let show = |id| show(ast, src, id);
        match &ast.expr(id).kind {
            ExprKind::Int(literal) => literal.value.to_string(),
            ExprKind::Bool(value) => value.to_string(),
            ExprKind::Unit => "()".to_string(),
            ExprKind::Name(name) => name.span.text(src).to_string(),
            ExprKind::Unary(UnOp::Neg, inner) => format!("(-{})", show(*inner)),
            ExprKind::Unary(UnOp::Not, inner) => format!("(!{})", show(*inner)),
            ExprKind::Binary(op, lhs, rhs) => format!("({} {} {})", show(*lhs), op.symbol(), show(*rhs)),
            ExprKind::Assign(place, value) => format!("({} = {})", show(*place), show(*value)),
            ExprKind::AssignOp(op, place, value) => {
                format!("({} {}= {})", show(*place), op.symbol(), show(*value))
            }
            ExprKind::Cast(inner, ty) => format!("({} as {})", show(*inner), ty.span.text(src)),
            ExprKind::Call(callee, args) => {
                let args: Vec<String> = args.iter().map(|arg| show(*arg)).collect();
                format!("{}({})", show(*callee), args.join(", "))
            }
            ExprKind::Paren(inner) => format!("[{}]", show(*inner)),
            ExprKind::Field(base, field) => format!("{}.{}", show(*base), field.span.text(src)),
            ExprKind::StructLit(name, fields) => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|field| format!("{}: {}", field.name.span.text(src), show(field.value)))
                    .collect();
                format!("{} {{ {} }}", name.span.text(src), fields.join(", "))
            }
            ExprKind::Return(Some(value)) => format!("(return {})", show(*value)),
            ExprKind::Break(Some(value)) => format!("(break {})", show(*value)),
            other => format!("{other:?}"),
        }
    }

    /// Parses `expr` as the value of a `let` and shows how it was grouped.
    fn grouped(expr: &str) -> String {
        let src = format!("fn f() {{ let x = {expr}; }}");
        let ast = parse(&src).unwrap_or_else(|diagnostic| panic!("{expr}: {}", diagnostic.message));
        let Item::Fn(item) = &ast.items[0] else { panic!() };
        let Stmt::Let { init: Some(init), .. } = &ast.block(item.body).stmts[0] else {
            panic!()
        };
        show(&ast, &src, *init)
    }

    fn refusal(src: &str) -> Reason {
        parse(src).expect_err("should not parse").reason
    }

    #[test]
    fn operators_group_by_precedence() {
        assert_eq!(grouped("1 + 2 * 3"), "(1 + (2 * 3))");
        assert_eq!(grouped("1 * 2 + 3"), "((1 * 2) + 3)");
        assert_eq!(
            grouped("1 + 2 << 3 & 4 ^ 5 | 6"),
            "(((((1 + 2) << 3) & 4) ^ 5) | 6)"
        );
        assert_eq!(grouped("a | b == c"), "((a | b) == c)");
        assert_eq!(grouped("a == b && c < d || e"), "(((a == b) && (c < d)) || e)");
        assert_eq!(grouped("a || b && c"), "(a || (b && c))");
    }

    #[test]
    fn binary_operators_group_to_the_left() {
        assert_eq!(grouped("1 - 2 - 3"), "((1 - 2) - 3)");
        assert_eq!(grouped("8 / 4 % 3 * 2"), "(((8 / 4) % 3) * 2)");
        assert_eq!(grouped("1 << 2 >> 3"), "((1 << 2) >> 3)");
    }

    #[test]
    fn assignment_groups_to_the_right_and_binds_loosest() {
        assert_eq!(grouped("a = b = c"), "(a = (b = c))");
        assert_eq!(grouped("a += b || c"), "(a += (b || c))");
    }

    #[test]
    fn unary_binds_tighter_than_cast_which_binds_tighter_than_arithmetic() {
        assert_eq!(grouped("-1 as u8"), "((-1) as u8)");
        assert_eq!(grouped("!a as i32 * 2"), "(((!a) as i32) * 2)");
        assert_eq!(grouped("1 + 2 as i64 as u8"), "(1 + ((2 as i64) as u8))");
        assert_eq!(grouped("- -1"), "(-(-1))");
        assert_eq!(grouped("-f(1)"), "(-f(1))");
    }

    #[test]
    fn adjacent_characters_form_one_operator_and_separated_ones_do_not() {
        assert_eq!(grouped("a<<b"), "(a << b)");
        assert_eq!(grouped("a< -b"), "(a < (-b))");
        assert_eq!(grouped("a<-b"), "(a < (-b))");
        assert_eq!(grouped("a>=b"), "(a >= b)");
        assert_eq!(grouped("a&&b"), "(a && b)");
        assert_eq!(grouped("a==-1"), "(a == (-1))");
        assert_eq!(refusal("fn f() { let x = a = = b; }"), Reason::Invalid);
        assert_eq!(refusal("fn f() { let x = a < = b; }"), Reason::Invalid);
    }

    #[test]
    fn a_jump_takes_the_whole_expression_after_it() {
        assert_eq!(grouped("return 1 + 2"), "(return (1 + 2))");
        assert_eq!(
            grouped("loop { break 1 + 2 }").matches("break").count(),
            0,
            "break is inside the loop block"
        );
        assert_eq!(grouped("a || return b"), "(a || (return b))");
    }

    #[test]
    fn fields_bind_tighter_than_any_operator() {
        assert_eq!(grouped("-p.x"), "(-p.x)");
        assert_eq!(grouped("a.b.c + d.e * f"), "(a.b.c + (d.e * f))");
        assert_eq!(grouped("f(x).y as u8"), "(f(x).y as u8)");
        assert_eq!(grouped("(p).x"), "[p].x");
    }

    #[test]
    fn a_struct_literal_keeps_its_fields_in_the_order_written() {
        assert_eq!(grouped("P { y: 1 + 2, x }"), "P { y: (1 + 2), x: x }");
        assert_eq!(grouped("P { a: Q { b: 1 }, }.a.b"), "P { a: Q { b: 1 } }.a.b");
    }

    #[test]
    fn a_brace_after_a_name_in_a_condition_starts_the_body() {
        let src = "fn f() { if x { 1 } else { 2 }; while y { } }";
        assert!(parse(src).is_ok());
        assert_eq!(refusal("fn f() { if P { x: 1 }.x == 1 {} }"), Reason::Invalid);
        assert!(parse("fn f() { if (P { x: 1 }).x == 1 {} }").is_ok());
    }

    #[test]
    fn struct_forms_outside_the_subset_are_refused() {
        for src in [
            "struct T(i32);",
            "struct U;",
            "struct G<T> { x: T }",
            "#[derive(Clone)] struct P { x: i32 }",
            "fn f() { let q = P { ..p }; }",
            "fn f() { let a = p.0; }",
            "fn f() { let a = p.len(); }",
        ] {
            assert_eq!(refusal(src), Reason::Unsupported, "{src}");
        }
    }

    #[test]
    fn parentheses_are_kept() {
        assert_eq!(grouped("(1 + 2) * 3"), "([(1 + 2)] * 3)");
    }

    #[test]
    fn integer_literals_are_read_in_their_base() {
        assert_eq!(
            grouped("0xff + 0b101 + 0o17 + 1_000"),
            "(((255 + 5) + 15) + 1000)"
        );
        assert_eq!(
            grouped("340282366920938463463374607431768211455"),
            "340282366920938463463374607431768211455"
        );
    }

    #[test]
    fn deeply_nested_code_is_refused_not_crashed_on() {
        let src = format!("fn f() {{ let x = {}1{}; }}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(refusal(&src), Reason::Unsupported);
        let src = format!("fn f() {{ let x = {}1; }}", "-".repeat(5000));
        assert_eq!(refusal(&src), Reason::Unsupported);
        let src = format!("fn f() {{ {}{} }}", "{".repeat(5000), "}".repeat(5000));
        assert_eq!(refusal(&src), Reason::Unsupported);
    }

    #[test]
    fn the_depth_of_the_tree_is_bounded_however_it_is_built() {
        let chain = |count| format!("fn f() {{ let x = 1{}; }}", " + 1".repeat(count));
        assert!(parse(&chain(500)).is_ok());
        assert_eq!(refusal(&chain(100_000)), Reason::Unsupported);
        let casts = format!("fn f() {{ let x = 1{}; }}", " as u8".repeat(100_000));
        assert_eq!(refusal(&casts), Reason::Unsupported);
        // Chains inside parentheses inside chains: each level alone is within the limits.
        let mut nested = "1".to_string();
        for _ in 0..100 {
            nested = format!("({nested}{})", " + 1 * 2 - 3".repeat(100));
        }
        assert_eq!(
            refusal(&format!("fn f() {{ let x = {nested}; }}")),
            Reason::Unsupported
        );
    }

    #[test]
    fn a_byte_order_mark_and_an_interpreter_line_are_skipped() {
        assert!(parse("\u{feff}fn f() {}").is_ok());
        assert!(parse("\u{feff}#!/usr/bin/env run\nfn f() {}").is_ok());
        assert!(parse("#!/usr/bin/env run\nfn f() {}").is_ok());
        assert_eq!(refusal("fn f() {}\u{feff}"), Reason::Invalid);
    }

    #[test]
    fn names_outside_ascii_are_not_supported() {
        assert_eq!(refusal("fn caf\u{e9}() {}"), Reason::Unsupported);
        assert_eq!(
            refusal("fn f() { let caf\u{65}\u{301} = 1; }"),
            Reason::Unsupported
        );
    }
}
