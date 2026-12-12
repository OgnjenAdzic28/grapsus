//! The form a checked program takes before machine code: every function is a control-flow graph
//! whose blocks hold simple statements and end in one jump.
//!
//! Nothing here is nested. Operators take values that are already computed, control flow is
//! jumps between blocks, and evaluation order is the order of the statements. That makes it the
//! place to ask questions about control flow (can this assignment ever run?) and the thing a
//! code generator can translate one statement at a time.
//!
//! # What the operations mean
//!
//! Values are integers of up to 64 bits and booleans. Grapsus builds development builds, so
//! arithmetic is checked as `rustc` checks it with overflow checks on: an operation marked as
//! panicking below calls the program's panic handler and never returns.
//!
//! - `+ - *` panic if the result does not fit the type.
//! - `/ %` panic if the divisor is zero, or for a signed type if the result would not fit
//!   (the minimum value divided by -1).
//! - `<< >>` panic if the amount, read as unsigned, is the type's width in bits or more. `>>`
//!   copies the sign bit for signed types.
//! - Unary `-` panics on the minimum value.
//! - Bit operations, comparisons, `!` and casts never panic. A cast keeps the low bits that fit
//!   the target and fills the rest according to the target's signedness; widening fills
//!   according to the source's.

mod lower;

pub use grapsus_sema::{IntTy, Role, Ty};
pub use grapsus_syntax::ast::{BinOp, UnOp};
pub use lower::lower;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Local(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

/// A whole program. `fns` has the same order as [`grapsus_sema::Program::fns`].
#[derive(Debug)]
pub struct Program {
    pub fns: Vec<Function>,
    pub panic_handler: usize,
}

#[derive(Debug)]
pub enum Function {
    Local(Body),
    /// Defined elsewhere under this C name.
    Foreign {
        name: String,
    },
}

#[derive(Debug)]
pub struct Body {
    pub name: String,
    pub role: Role,
    /// The locals that receive the arguments, in order: one per scalar of each parameter, so a
    /// struct parameter has one per field and a `()` parameter none.
    pub params: Vec<Local>,
    /// The type of every local. Only integers and `bool`: a struct is split into one local per
    /// scalar field, and values of type `()` and `!` need no storage.
    pub locals: Vec<Ty>,
    /// Block 0 is where the function starts.
    pub blocks: Vec<Block>,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub term: Term,
}

/// `dest = value`.
#[derive(Debug)]
pub struct Stmt {
    pub dest: Local,
    pub value: Rvalue,
}

#[derive(Debug)]
pub enum Rvalue {
    Use(Operand),
    /// `ty` is the type of the argument and the result.
    Unary {
        op: UnOp,
        ty: Ty,
        arg: Operand,
    },
    /// `ty` is the type of `lhs`. For everything but shifts it is also the type of `rhs`; the
    /// amount of a shift has the integer type `rhs_ty`. Never `&&` or `||`, which are control
    /// flow.
    Binary {
        op: BinOp,
        ty: Ty,
        lhs: Operand,
        rhs: Operand,
        rhs_ty: Ty,
    },
    Cast {
        from: Ty,
        to: Ty,
        arg: Operand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Local(Local),
    /// A constant as it sits in a 64-bit register: sign-extended for signed types, zero-extended
    /// otherwise, 0 or 1 for `bool`.
    Const(u64),
    /// The value of type `()`, or a placeholder where a value of type `!` would be.
    Unit,
}

#[derive(Debug)]
pub enum Term {
    Goto(BlockId),
    Branch {
        cond: Operand,
        then: BlockId,
        otherwise: BlockId,
    },
    /// Returns the function's result: one operand per scalar a value of its type is made of
    /// (none for `()`, one for an integer, one per field for a struct of integers).
    Return(Vec<Operand>),
    /// Calls `fns[callee]`. `dest` receives the scalars of the result, in the same order as
    /// [`Term::Return`] gives them. `next` is where execution continues, or `None` if the callee
    /// never returns.
    Call {
        callee: usize,
        args: Vec<Operand>,
        dest: Vec<Local>,
        next: Option<BlockId>,
    },
    /// Ends a block that cannot be reached.
    Unreachable,
}

impl Body {
    /// Which blocks can be reached from the start of the function.
    pub fn reachable(&self) -> Vec<bool> {
        let mut reachable = vec![false; self.blocks.len()];
        let mut pending = vec![BlockId(0)];
        while let Some(block) = pending.pop() {
            if std::mem::replace(&mut reachable[block.0 as usize], true) {
                continue;
            }
            match &self.blocks[block.0 as usize].term {
                Term::Goto(next) => pending.push(*next),
                Term::Branch { then, otherwise, .. } => pending.extend([*then, *otherwise]),
                Term::Call { next, .. } => pending.extend(*next),
                Term::Return(_) | Term::Unreachable => {}
            }
        }
        reachable
    }
}

/// The bits of `value` as a constant of type `ty`: cut to the type's width, then extended to 64
/// bits the way [`Operand::Const`] is stored.
pub fn constant(value: u128, ty: IntTy) -> u64 {
    let bits = ty.bits();
    let low = (value as u64) & (u64::MAX >> (64 - bits));
    if ty.is_signed() && bits < 64 && low >> (bits - 1) == 1 {
        low | (u64::MAX << bits)
    } else {
        low
    }
}
