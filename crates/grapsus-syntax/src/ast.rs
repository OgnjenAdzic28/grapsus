//! The syntax tree: the program as written, before names or types mean anything.
//!
//! Expressions and blocks live in flat tables on [`Ast`] and refer to each other by index, so
//! later stages can attach what they learn (a type, what a name refers to) in tables of their
//! own with the same indices.
//!
//! The tree only has shapes for the subset Grapsus compiles today. The parser refuses everything
//! else, so nothing here stands for a construct that is half understood.

use crate::diagnostic::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

/// One source file, parsed.
#[derive(Debug, Default)]
pub struct Ast {
    /// `#![...]` attributes at the top of the file.
    pub attrs: Vec<Attr>,
    pub items: Vec<Item>,
    pub exprs: Vec<Expr>,
    pub blocks: Vec<Block>,
}

impl Ast {
    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.exprs[id.0 as usize]
    }

    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id.0 as usize]
    }
}

/// A name as written. Its text is `span.text(src)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ident {
    pub span: Span,
}

/// `#[...]` or `#![...]`. `tokens` is what is between the brackets with whitespace and comments
/// removed, which is enough to recognize the few attributes Grapsus knows.
#[derive(Clone, Debug)]
pub struct Attr {
    pub tokens: String,
    pub span: Span,
}

#[derive(Debug)]
pub enum Item {
    Fn(FnItem),
    /// `unsafe extern "C" { ... }`.
    ExternBlock(ExternBlock),
    /// `struct Name { field: Type, ... }`.
    Struct(StructItem),
    Enum {
        name: Ident,
        variants: Vec<Ident>,
    },
}

#[derive(Debug)]
pub struct MatchArm {
    /// None denotes the wildcard.
    pub pattern: Option<(Ident, Ident)>,
    pub body: ExprId,
}

/// A struct with named fields. Tuple structs, unit structs and generic structs are refused by
/// the parser.
#[derive(Debug)]
pub struct StructItem {
    pub name: Ident,
    pub fields: Vec<FieldDef>,
    pub span: Span,
}

#[derive(Debug)]
pub struct FieldDef {
    pub name: Ident,
    pub ty: Type,
}

/// `name: value` in a struct literal. Shorthand `name` is stored as `name: name`.
#[derive(Debug)]
pub struct FieldInit {
    pub name: Ident,
    pub value: ExprId,
}

#[derive(Debug)]
pub struct FnItem {
    pub attrs: Vec<Attr>,
    pub is_pub: bool,
    /// Whether it is declared `extern "C"`.
    pub is_extern_c: bool,
    pub name: Ident,
    pub params: Vec<Param>,
    /// `None` when there is no `->`, which means `()`.
    pub ret: Option<Type>,
    pub body: BlockId,
    pub span: Span,
}

#[derive(Debug)]
pub struct ExternBlock {
    pub fns: Vec<ForeignFn>,
    pub span: Span,
}

/// A function declared in an `extern` block: defined elsewhere, usually in C.
#[derive(Debug)]
pub struct ForeignFn {
    pub is_pub: bool,
    /// Declared `safe fn`: callable without `unsafe`.
    pub is_safe: bool,
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Param {
    pub pat: Pat,
    pub ty: Type,
}

/// What a `let` or a parameter binds.
#[derive(Clone, Copy, Debug)]
pub enum Pat {
    /// `_`: binds nothing.
    Wild(Span),
    /// `name` or `mut name`.
    Binding { mutable: bool, name: Ident },
}

impl Pat {
    pub fn span(&self) -> Span {
        match self {
            Pat::Wild(span) => *span,
            Pat::Binding { name, .. } => name.span,
        }
    }
}

#[derive(Debug)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum TypeKind {
    /// `i32`, `core::panic::PanicInfo`: one or more names separated by `::`.
    Path(Vec<Ident>),
    /// `()`.
    Unit,
    /// `!`.
    Never,
    /// `&T`.
    Ref(Box<Type>),
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// The final expression with no `;` after it, which is the block's value.
    pub tail: Option<ExprId>,
    pub span: Span,
}

#[derive(Debug)]
pub enum Stmt {
    Let {
        pat: Pat,
        ty: Option<Type>,
        init: Option<ExprId>,
        span: Span,
    },
    /// An expression followed by `;`. Its value is dropped.
    Semi(ExprId),
    /// A block-like expression (`if`, `while`, `loop`, a block) standing as a statement with no
    /// `;`. Its type must be `()`.
    Expr(ExprId),
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    Int(IntLit),
    Bool(bool),
    /// `()`.
    Unit,
    /// A single name: a local variable or a function.
    Name(Ident),
    Unary(UnOp, ExprId),
    Binary(BinOp, ExprId, ExprId),
    /// `place = value`.
    Assign(ExprId, ExprId),
    /// `place += value` and the like.
    AssignOp(BinOp, ExprId, ExprId),
    /// `value as Type`.
    Cast(ExprId, Type),
    Call(ExprId, Vec<ExprId>),
    /// `Name { field: value, ... }`, fields in the order written.
    StructLit(Ident, Vec<FieldInit>),
    Variant(Ident, Ident),
    Match(ExprId, Vec<MatchArm>),
    /// `value.field`.
    Field(ExprId, Ident),
    Paren(ExprId),
    Block(BlockId),
    /// `unsafe { ... }`.
    Unsafe(BlockId),
    If {
        cond: ExprId,
        then: BlockId,
        otherwise: Option<ExprId>,
    },
    While {
        cond: ExprId,
        body: BlockId,
    },
    Loop {
        body: BlockId,
    },
    Break(Option<ExprId>),
    Continue,
    Return(Option<ExprId>),
}

/// An integer literal. The value is what the digits say; whether it fits its type is decided
/// once the type is known.
#[derive(Clone, Copy, Debug)]
pub struct IntLit {
    pub value: u128,
    pub suffix: Option<Ident>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    /// `-x`.
    Neg,
    /// `!x`: logical on `bool`, bitwise on integers.
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// `&&`: the right side runs only if the left is true.
    And,
    /// `||`: the right side runs only if the left is false.
    Or,
}

impl BinOp {
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    pub fn is_shift(self) -> bool {
        matches!(self, BinOp::Shl | BinOp::Shr)
    }

    pub fn is_lazy(self) -> bool {
        matches!(self, BinOp::And | BinOp::Or)
    }

    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }
}
