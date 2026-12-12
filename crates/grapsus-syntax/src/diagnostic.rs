//! Where things are in the source, and what Grapsus says when it refuses a program.

use std::fmt;

/// A range of bytes in one source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// The smallest span covering both.
    pub fn to(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    pub fn text(self, src: &str) -> &str {
        &src[self.start as usize..self.end as usize]
    }
}

/// Why a program was refused. The two are kept apart on purpose: one is the user's problem and
/// the other is Grapsus's, and saying which is part of being honest about what works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The program breaks a rule of Rust. `rustc` refuses it too.
    Invalid,
    /// The program may well be valid Rust, but uses something Grapsus cannot compile yet.
    Unsupported,
}

/// One refusal. Grapsus stops at the first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub reason: Reason,
    pub span: Span,
    pub message: String,
}

impl Diagnostic {
    pub fn invalid(span: Span, message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Invalid,
            span,
            message: message.into(),
        }
    }

    pub fn unsupported(span: Span, message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Unsupported,
            span,
            message: message.into(),
        }
    }

    /// The diagnostic as shown to a person: the message, where it is, and the line it is on.
    pub fn render<'a>(&'a self, path: &'a str, src: &'a str) -> impl fmt::Display + 'a {
        Rendered {
            diagnostic: self,
            path,
            src,
        }
    }
}

struct Rendered<'a> {
    diagnostic: &'a Diagnostic,
    path: &'a str,
    src: &'a str,
}

impl fmt::Display for Rendered<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Diagnostic {
            reason,
            span,
            message,
        } = self.diagnostic;
        let start = (span.start as usize).min(self.src.len());
        let line_start = self.src[..start].rfind('\n').map_or(0, |newline| newline + 1);
        let line_end = self.src[start..]
            .find('\n')
            .map_or(self.src.len(), |newline| start + newline);
        let line_number = self.src[..start].matches('\n').count() + 1;
        let column = self.src[line_start..start].chars().count() + 1;
        let label = match reason {
            Reason::Invalid => "error",
            Reason::Unsupported => "not supported yet",
        };
        writeln!(f, "{label}: {message}")?;
        writeln!(f, " --> {}:{line_number}:{column}", self.path)?;
        let line = &self.src[line_start..line_end];
        writeln!(f, "  | {line}")?;
        let end = (span.end as usize).clamp(start, line_end);
        let width = self.src[start..end].chars().count().max(1);
        write!(f, "  | {}{}", " ".repeat(column - 1), "^".repeat(width))
    }
}
