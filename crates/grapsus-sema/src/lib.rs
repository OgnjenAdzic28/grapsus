//! Gives a parsed program its meaning: what each name refers to and what type each expression
//! has. A program that comes out of [`check`] obeys every rule listed in the README as enforced.

mod check;
mod ty;

pub use check::{FnDef, FnId, FnKind, Local, LocalId, Program, Res, Role, StructDef, check};
pub use ty::{IntTy, StructId, Ty};
