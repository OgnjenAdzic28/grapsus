//! Builds the control-flow graph of each function from the checked syntax tree, and applies the
//! rules that can only be judged on that graph: a variable that is not `mut` is assigned once,
//! and a value that has been moved is not used again.
//!
//! A struct is taken apart here. A value of a struct type becomes the list of its scalar fields,
//! nested structs flattened in declaration order, and a struct variable becomes one local per
//! scalar. Nothing after this stage knows that structs exist.

use grapsus_sema::{FnId, FnKind, LocalId, Program as Checked, Res, StructId};
use grapsus_syntax::ast::{Ast, BinOp, ExprId, ExprKind, FieldInit, Ident, Item, Pat, Stmt, UnOp};
use grapsus_syntax::diagnostic::{Diagnostic, Span};

use crate::{
    Block, BlockId, Body, Function, Local, Operand, Program, Rvalue, Stmt as IrStmt, Term, Ty, constant,
};

/// The most scalars a function may take, or return: the number of registers each way. More
/// would need the stack, which the code generator does not do yet.
const MAX_REGISTERS: usize = 8;

/// The most scalars one struct may hold. Nesting can make the count grow exponentially
/// (`struct A2 { a: A1, b: A1 }` and so on), so it is counted and checked before anything builds
/// the list. A function cannot hold more than this in its stack frame anyway.
const MAX_STRUCT_SCALARS: u64 = 4096;

/// A value as the code computes it: one operand per scalar of its type. Empty for `()`, and for
/// the "value" of an expression of type `!`, which is only ever seen by code that cannot run.
type Value = Vec<Operand>;

/// Lowers a checked program.
///
/// Fails with an invalid-program diagnostic if reachable code assigns to a variable that is not
/// `mut` or uses a value after moving it, and with an unsupported one for what the code
/// generator cannot do yet.
pub fn lower(checked: &Checked<'_>) -> Result<Program, Diagnostic> {
    grapsus_syntax::on_deep_stack(|| {
        check_struct_sizes(checked)?;
        let mut fns = Vec::new();
        for (index, def) in checked.fns.iter().enumerate() {
            let name = def.name.span.text(checked.src).to_string();
            let c_abi = match &def.kind {
                FnKind::Foreign { .. } => true,
                FnKind::Local { item, .. } => match &checked.ast.items[*item] {
                    Item::Fn(item) => item.is_extern_c,
                    _ => unreachable!("a local function comes from a fn item"),
                },
            };
            if c_abi && def.params.contains(&Ty::Unit) {
                return Err(Diagnostic::unsupported(
                    def.name.span,
                    "a C function with a parameter of type `()`",
                ));
            }
            let param_scalars: usize = def.params.iter().map(|ty| scalars(checked, *ty).len()).sum();
            if param_scalars > MAX_REGISTERS {
                return Err(Diagnostic::unsupported(
                    def.name.span,
                    format!("functions whose parameters hold more than {MAX_REGISTERS} values"),
                ));
            }
            if scalars(checked, def.ret).len() > MAX_REGISTERS {
                return Err(Diagnostic::unsupported(
                    def.name.span,
                    format!("functions whose result holds more than {MAX_REGISTERS} values"),
                ));
            }
            fns.push(match &def.kind {
                FnKind::Foreign { .. } => Function::Foreign { name },
                FnKind::Local { .. } => Function::Local(Lowerer::new(checked, index).lower(name)?),
            });
        }
        Ok(Program {
            fns,
            panic_handler: checked.panic_handler.0 as usize,
        })
    })
}

/// Refuses a struct with more scalars than [`MAX_STRUCT_SCALARS`], counting without building
/// anything.
fn check_struct_sizes(checked: &Checked<'_>) -> Result<(), Diagnostic> {
    fn count(checked: &Checked<'_>, ty: Ty, memo: &mut Vec<Option<u64>>) -> u64 {
        match ty {
            Ty::Int(_) | Ty::Bool | Ty::Enum(_) => 1,
            Ty::Unit | Ty::Never => 0,
            Ty::Struct(id) => {
                if let Some(known) = memo[id.0 as usize] {
                    return known;
                }
                let total = checked.structs[id.0 as usize]
                    .fields
                    .iter()
                    .fold(0u64, |total, (_, field)| {
                        total.saturating_add(count(checked, *field, memo))
                    });
                memo[id.0 as usize] = Some(total);
                total
            }
        }
    }
    let mut memo = vec![None; checked.structs.len()];
    for (index, def) in checked.structs.iter().enumerate() {
        if count(checked, Ty::Struct(StructId(index as u32)), &mut memo) > MAX_STRUCT_SCALARS {
            return Err(Diagnostic::unsupported(
                def.name.span,
                format!("a struct holding more than {MAX_STRUCT_SCALARS} scalar values"),
            ));
        }
    }
    Ok(())
}

/// The scalar types a value of `ty` is made of, in order.
fn scalars(checked: &Checked<'_>, ty: Ty) -> Vec<Ty> {
    match ty {
        Ty::Int(_) | Ty::Bool => vec![ty],
        Ty::Enum(_) => vec![Ty::Int(crate::IntTy::U32)],
        Ty::Unit | Ty::Never => Vec::new(),
        Ty::Struct(id) => checked.structs[id.0 as usize]
            .fields
            .iter()
            .flat_map(|(_, field)| scalars(checked, *field))
            .collect(),
    }
}

/// Something that happens to a variable, for the move check. Recorded in the order the code
/// runs, in the block it runs in.
#[derive(Clone, Copy)]
enum Event {
    /// The variable's value is moved somewhere else.
    Move(LocalId, Span),
    /// The variable, or part of it, is read.
    Read(LocalId, Span),
    /// A field of the variable is assigned to.
    AssignPart(LocalId, Span),
    /// The whole variable gets a value.
    Init(LocalId),
}

/// An assignment to a variable the program declared, for the `mut` check.
struct Reassignment {
    variable: LocalId,
    /// The assignment, for where the error points.
    span: Span,
    /// The place assigned to, when it is a field.
    field: Option<Span>,
}

/// A block under construction. It has no terminator until control leaves it.
#[derive(Default)]
struct Building {
    stmts: Vec<IrStmt>,
    reassignments: Vec<Reassignment>,
    events: Vec<Event>,
    term: Option<Term>,
}

struct LoopTargets {
    /// Where `continue` goes.
    head: BlockId,
    /// Where `break` goes.
    exit: BlockId,
    /// Where a `break` value is stored: one local per scalar of the loop's type.
    result: Vec<Local>,
}

/// Where a place expression (a variable, or a field of one, however deep) is: the variable it
/// is part of, which of that variable's scalars it covers, and its type.
struct Place {
    variable: LocalId,
    start: usize,
    len: usize,
    ty: Ty,
}

struct Lowerer<'p, 'a> {
    checked: &'p Checked<'a>,
    fn_index: usize,
    locals: Vec<Ty>,
    /// The locals that hold each variable of the function, one per scalar.
    variables: Vec<Vec<Local>>,
    /// Whether each local holds part of a variable of the program, as opposed to a temporary.
    is_variable: Vec<bool>,
    blocks: Vec<Building>,
    current: BlockId,
    loops: Vec<LoopTargets>,
}

fn successors(term: Option<&Term>) -> Vec<BlockId> {
    match term {
        Some(Term::Goto(next)) => vec![*next],
        Some(Term::Branch { then, otherwise, .. }) => vec![*then, *otherwise],
        Some(Term::Call { next, .. }) => next.iter().copied().collect(),
        Some(Term::Return(_) | Term::Unreachable) | None => Vec::new(),
    }
}

impl<'p, 'a> Lowerer<'p, 'a> {
    fn new(checked: &'p Checked<'a>, fn_index: usize) -> Self {
        Self {
            checked,
            fn_index,
            locals: Vec::new(),
            variables: Vec::new(),
            is_variable: Vec::new(),
            blocks: vec![Building::default()],
            current: BlockId(0),
            loops: Vec::new(),
        }
    }

    fn ast(&self) -> &'a Ast {
        self.checked.ast
    }

    fn scalars(&self, ty: Ty) -> Vec<Ty> {
        scalars(self.checked, ty)
    }

    fn lower(mut self, name: String) -> Result<Body, Diagnostic> {
        let def = &self.checked.fns[self.fn_index];
        let FnKind::Local {
            item,
            role,
            param_locals,
            locals,
        } = &def.kind
        else {
            unreachable!("only local functions are lowered")
        };
        let Item::Fn(item) = &self.ast().items[*item] else {
            unreachable!()
        };

        for local in locals {
            let storage: Vec<Local> = self
                .scalars(local.ty)
                .into_iter()
                .map(|ty| self.new_local(ty))
                .collect();
            for local in &storage {
                self.is_variable[local.0 as usize] = true;
            }
            self.variables.push(storage);
        }
        // A parameter bound to `_` still arrives in registers and needs locals to land in.
        let mut params = Vec::new();
        for (ty, bound) in def.params.iter().zip(param_locals) {
            match bound {
                Some(variable) => params.extend(self.variables[variable.0 as usize].iter().copied()),
                None => {
                    for scalar in self.scalars(*ty) {
                        params.push(self.new_local(scalar));
                    }
                }
            }
        }

        let value = self.block(item.body)?;
        self.terminate(Term::Return(value));
        let reachable = self.reachable();
        self.check_assignments(locals, &reachable)?;
        self.check_moves(locals, &reachable)?;

        let blocks = self
            .blocks
            .into_iter()
            .map(|block| Block {
                stmts: block.stmts,
                term: block.term.unwrap_or(Term::Unreachable),
            })
            .collect();
        Ok(Body {
            name,
            role: *role,
            params,
            locals: self.locals,
            blocks,
        })
    }

    fn reachable(&self) -> Vec<bool> {
        let mut reachable = vec![false; self.blocks.len()];
        let mut pending = vec![BlockId(0)];
        while let Some(block) = pending.pop() {
            if std::mem::replace(&mut reachable[block.0 as usize], true) {
                continue;
            }
            pending.extend(successors(self.blocks[block.0 as usize].term.as_ref()));
        }
        reachable
    }

    /// The rules rustc calls E0384 and E0594: a variable that is not `mut` is not assigned to,
    /// in whole or in part, after it gets its value. Judged on reachable code only, as in rustc.
    fn check_assignments(
        &self,
        locals: &[grapsus_sema::Local],
        reachable: &[bool],
    ) -> Result<(), Diagnostic> {
        // Report the first in source order, so the message does not depend on block numbering.
        let first = self
            .blocks
            .iter()
            .zip(reachable)
            .filter(|(_, reachable)| **reachable)
            .flat_map(|(block, _)| &block.reassignments)
            .filter(|assignment| !locals[assignment.variable.0 as usize].mutable)
            .min_by_key(|assignment| assignment.span.start);
        let Some(assignment) = first else { return Ok(()) };
        let name = locals[assignment.variable.0 as usize]
            .name
            .span
            .text(self.checked.src);
        let message = match assignment.field {
            None => format!("cannot assign twice to immutable variable `{name}`"),
            Some(place) => format!(
                "cannot assign to `{}`, as `{name}` is not declared as mutable",
                place.text(self.checked.src)
            ),
        };
        Err(Diagnostic::invalid(assignment.span, message))
    }

    /// The rule rustc calls E0382: once a struct or enum has been moved out of a variable, the variable
    /// is not read, moved or assigned in part until it gets a whole new value. A use counts if
    /// the variable *may* have been moved on some path to it. Judged on reachable code only.
    fn check_moves(&self, locals: &[grapsus_sema::Local], reachable: &[bool]) -> Result<(), Diagnostic> {
        // Number the non-Copy variables densely so integers add no work per block.
        let mut tracked = vec![None; locals.len()];
        let mut count = 0;
        for (variable, local) in locals.iter().enumerate() {
            if matches!(local.ty, Ty::Struct(_) | Ty::Enum(_)) {
                tracked[variable] = Some(count);
                count += 1;
            }
        }
        if count == 0 {
            return Ok(());
        }
        // Which variables may have been moved when each block starts, worked out forwards
        // until nothing changes.
        let transfer = |moved: &mut Vec<bool>, events: &[Event]| {
            for event in events {
                match *event {
                    Event::Move(variable, _) => {
                        if let Some(index) = tracked[variable.0 as usize] {
                            moved[index] = true;
                        }
                    }
                    Event::Init(variable) => {
                        if let Some(index) = tracked[variable.0 as usize] {
                            moved[index] = false;
                        }
                    }
                    Event::Read(..) | Event::AssignPart(..) => {}
                }
            }
        };
        // A worklist: a block is looked at again only when what reaches it has changed, so the
        // work is not multiplied by the number of blocks (passes over the blocks in numeric order
        // were quadratic in the number of `if`s, whose join blocks come before their `else`).
        let mut moved_in = vec![vec![false; count]; self.blocks.len()];
        let mut pending: Vec<usize> = (0..self.blocks.len()).filter(|index| reachable[*index]).collect();
        let mut queued = reachable.to_vec();
        while let Some(index) = pending.pop() {
            queued[index] = false;
            let mut moved = moved_in[index].clone();
            transfer(&mut moved, &self.blocks[index].events);
            for next in successors(self.blocks[index].term.as_ref()) {
                let next = next.0 as usize;
                let mut grew = false;
                for (state, now) in moved_in[next].iter_mut().zip(&moved) {
                    if *now && !*state {
                        *state = true;
                        grew = true;
                    }
                }
                if grew && !queued[next] {
                    queued[next] = true;
                    pending.push(next);
                }
            }
        }

        let mut first: Option<(Span, String)> = None;
        for (index, block) in self.blocks.iter().enumerate() {
            if !reachable[index] {
                continue;
            }
            let mut moved = moved_in[index].clone();
            for event in &block.events {
                let violation = match *event {
                    Event::Move(variable, span) | Event::Read(variable, span)
                        if tracked[variable.0 as usize].is_some_and(|index| moved[index]) =>
                    {
                        Some((span, "use of moved value", variable))
                    }
                    Event::AssignPart(variable, span)
                        if tracked[variable.0 as usize].is_some_and(|index| moved[index]) =>
                    {
                        Some((span, "assign to part of moved value", variable))
                    }
                    _ => None,
                };
                if let Some((span, what, variable)) = violation
                    && first
                        .as_ref()
                        .is_none_or(|(earliest, _)| span.start < earliest.start)
                {
                    let name = locals[variable.0 as usize].name.span.text(self.checked.src);
                    first = Some((span, format!("{what}: `{name}`")));
                }
                transfer(&mut moved, std::slice::from_ref(event));
            }
        }
        match first {
            Some((span, message)) => Err(Diagnostic::invalid(span, message)),
            None => Ok(()),
        }
    }

    // Building blocks.

    fn new_local(&mut self, ty: Ty) -> Local {
        self.locals.push(ty);
        self.is_variable.push(false);
        Local(self.locals.len() as u32 - 1)
    }

    fn new_locals(&mut self, ty: Ty) -> Vec<Local> {
        self.scalars(ty)
            .into_iter()
            .map(|scalar| self.new_local(scalar))
            .collect()
    }

    fn new_block(&mut self) -> BlockId {
        self.blocks.push(Building::default());
        BlockId(self.blocks.len() as u32 - 1)
    }

    fn building(&mut self) -> &mut Building {
        &mut self.blocks[self.current.0 as usize]
    }

    fn event(&mut self, event: Event) {
        self.building().events.push(event);
    }

    fn assign(&mut self, dest: Local, value: Rvalue) {
        // A placeholder only stands where a value of type `!` would be, which is in code that
        // cannot run. There is nothing to store.
        if matches!(value, Rvalue::Use(Operand::Unit)) {
            return;
        }
        self.building().stmts.push(IrStmt { dest, value });
    }

    /// Stores a value in a list of locals, one scalar each. All operands are read before any
    /// local is written, so `p = P { x: p.y, y: p.x }` swaps.
    fn assign_value(&mut self, dests: &[Local], value: Value) {
        // A value of type `!` has no scalars; the code storing it cannot run.
        if value.len() != dests.len() {
            return;
        }
        let overlaps = value
            .iter()
            .any(|operand| matches!(operand, Operand::Local(local) if dests.contains(local)));
        let value = if overlaps && dests.len() > 1 {
            value
                .into_iter()
                .zip(dests)
                .map(|(operand, dest)| self.temp(self.locals[dest.0 as usize], Rvalue::Use(operand)))
                .collect()
        } else {
            value
        };
        for (dest, operand) in dests.iter().zip(value) {
            self.assign(*dest, Rvalue::Use(operand));
        }
    }

    /// Ends the current block. What is lowered next lands in a new block that nothing jumps
    /// to, which is right: it is the code after a `return` or a `break`.
    fn terminate(&mut self, term: Term) {
        self.building().term = Some(term);
        self.current = self.new_block();
    }

    /// Ends the current block with a jump to `target` and continues there.
    fn goto_and_continue_in(&mut self, target: BlockId) {
        self.building().term = Some(Term::Goto(target));
        self.current = target;
    }

    fn temp(&mut self, ty: Ty, value: Rvalue) -> Operand {
        let temp = self.new_local(ty);
        self.assign(temp, value);
        Operand::Local(temp)
    }

    /// Makes sure a value read from a variable is not affected by assignments that happen while
    /// the rest of the expression is evaluated: in `x + { x = 5; 1 }` the left `x` is the old one,
    /// and in `f(p, { p = q; 0 })` so is the `p` passed.
    fn snapshot(&mut self, value: Value) -> Value {
        value
            .into_iter()
            .map(|operand| match operand {
                Operand::Local(local) if self.is_variable[local.0 as usize] => {
                    self.temp(self.locals[local.0 as usize], Rvalue::Use(operand))
                }
                _ => operand,
            })
            .collect()
    }

    // Statements and expressions.

    fn block(&mut self, id: BlockId2) -> Result<Value, Diagnostic> {
        let block = self.ast().block(id);
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { pat, init, .. } => {
                    let init = init.expect("the checker refuses `let` without a value");
                    match pat {
                        // `let _ = place;` does not touch the place at all: nothing is read or
                        // moved. Anything else is evaluated and dropped.
                        Pat::Wild(_) if self.place(init).is_some() => {}
                        Pat::Wild(_) => {
                            self.expr(init)?;
                        }
                        Pat::Binding { name, .. } => {
                            let value = self.expr(init)?;
                            let variable = self.checked.binding(*name);
                            let dests = self.variables[variable.0 as usize].clone();
                            self.assign_value(&dests, value);
                            self.event(Event::Init(variable));
                        }
                    }
                }
                Stmt::Semi(expr) | Stmt::Expr(expr) => {
                    self.expr(*expr)?;
                }
            }
        }
        match block.tail {
            Some(tail) => self.expr(tail),
            None => Ok(Vec::new()),
        }
    }

    fn ty(&self, expr: ExprId) -> Ty {
        self.checked.expr_ty(expr)
    }

    fn strip_parens(&self, mut id: ExprId) -> ExprId {
        while let ExprKind::Paren(inner) = self.ast().expr(id).kind {
            id = inner;
        }
        id
    }

    /// Where a place expression is, or `None` if `id` is not one.
    fn place(&self, id: ExprId) -> Option<Place> {
        let id = self.strip_parens(id);
        match self.ast().expr(id).kind {
            ExprKind::Name(_) => match self.checked.name_res(id) {
                Res::Local(variable) => {
                    let ty = self.ty(id);
                    Some(Place {
                        variable,
                        start: 0,
                        len: self.scalars(ty).len(),
                        ty,
                    })
                }
                Res::Fn(_) => None,
            },
            ExprKind::Field(base, field) => {
                let base = self.place(base)?;
                let (start, len, ty) = self.field_range(base.ty, field);
                Some(Place {
                    variable: base.variable,
                    start: base.start + start,
                    len,
                    ty,
                })
            }
            _ => None,
        }
    }

    /// Which of a struct's scalars a field covers, and the field's type.
    fn field_range(&self, base: Ty, field: Ident) -> (usize, usize, Ty) {
        let Ty::Struct(id) = base else {
            unreachable!("the checker only allows fields on structs")
        };
        let index = self.checked.field_index(id, field);
        let fields = &self.checked.structs[id.0 as usize].fields;
        let start = fields[..index]
            .iter()
            .map(|(_, ty)| self.scalars(*ty).len())
            .sum();
        let ty = fields[index].1;
        (start, self.scalars(ty).len(), ty)
    }

    fn place_locals(&self, place: &Place) -> Vec<Local> {
        self.variables[place.variable.0 as usize][place.start..place.start + place.len].to_vec()
    }

    /// The one operand of a scalar value, or a placeholder for one that cannot be computed
    /// because it has type `!`.
    fn scalar(value: Value) -> Operand {
        value.first().copied().unwrap_or(Operand::Unit)
    }

    fn expr(&mut self, id: ExprId) -> Result<Value, Diagnostic> {
        let expr = self.ast().expr(id);
        let ty = self.ty(id);
        Ok(match &expr.kind {
            ExprKind::Int(literal) => {
                let Ty::Int(int) = ty else {
                    unreachable!("an integer literal has an integer type")
                };
                vec![Operand::Const(constant(literal.value, int))]
            }
            ExprKind::Bool(value) => vec![Operand::Const(u64::from(*value))],
            ExprKind::Unit => Vec::new(),
            ExprKind::Paren(inner) => self.expr(*inner)?,
            ExprKind::Name(_) => match self.checked.name_res(id) {
                Res::Local(variable) => {
                    // Structs and enums move even when represented by one scalar.
                    if matches!(ty, Ty::Struct(_) | Ty::Enum(_)) {
                        self.event(Event::Move(variable, expr.span));
                    }
                    self.variables[variable.0 as usize]
                        .iter()
                        .map(|local| Operand::Local(*local))
                        .collect()
                }
                Res::Fn(_) => unreachable!("the checker refuses functions used as values"),
            },
            ExprKind::Field(base, field) => match self.place(id) {
                Some(place) => {
                    if matches!(place.ty, Ty::Struct(_) | Ty::Enum(_)) {
                        return Err(Diagnostic::unsupported(
                            expr.span,
                            "moving a non-Copy value out of a field of a variable",
                        ));
                    }
                    self.event(Event::Read(place.variable, expr.span));
                    self.place_locals(&place)
                        .into_iter()
                        .map(Operand::Local)
                        .collect()
                }
                None => {
                    // A field of a value that is not in a variable, such as a call's result.
                    let base_ty = self.ty(*base);
                    let value = self.expr(*base)?;
                    let (start, len, _) = self.field_range(base_ty, *field);
                    if value.len() < start + len {
                        Vec::new()
                    } else {
                        value[start..start + len].to_vec()
                    }
                }
            },
            ExprKind::StructLit(_, fields) => {
                let Ty::Struct(struct_id) = ty else {
                    unreachable!("a struct literal has a struct type")
                };
                self.struct_literal(struct_id, fields)?
            }
            ExprKind::Unary(op, inner) => {
                // `-128i8` is one constant. Negating 128 as an `i8` would be an overflow.
                let literal = self.strip_parens(*inner);
                if *op == UnOp::Neg
                    && self.checked.is_negated_literal(literal)
                    && let ExprKind::Int(value) = self.ast().expr(literal).kind
                    && let Ty::Int(int) = ty
                {
                    return Ok(vec![Operand::Const(constant(value.value.wrapping_neg(), int))]);
                }
                let arg = Self::scalar(self.expr(*inner)?);
                if !matches!(ty, Ty::Int(_) | Ty::Bool) {
                    return Ok(Vec::new());
                }
                vec![self.temp(ty, Rvalue::Unary { op: *op, ty, arg })]
            }
            ExprKind::Binary(op, lhs, rhs) if op.is_lazy() => vec![self.lazy(*op, *lhs, *rhs)?],
            ExprKind::Binary(op, lhs, rhs) => {
                let (lhs_ty, rhs_ty) = (self.ty(*lhs), self.ty(*rhs));
                let lhs = self.expr(*lhs)?;
                let lhs = Self::scalar(self.snapshot(lhs));
                let rhs = Self::scalar(self.expr(*rhs)?);
                if !matches!(ty, Ty::Int(_) | Ty::Bool) {
                    return Ok(Vec::new());
                }
                vec![self.temp(
                    ty,
                    Rvalue::Binary {
                        op: *op,
                        ty: lhs_ty,
                        lhs,
                        rhs,
                        rhs_ty,
                    },
                )]
            }
            ExprKind::Assign(target, value) => {
                // The value is computed first, then the place is written.
                let value = self.expr(*value)?;
                let place = self
                    .place(*target)
                    .expect("the checker only lets places be assigned to");
                let target_expr = self.ast().expr(self.strip_parens(*target));
                let is_field = matches!(target_expr.kind, ExprKind::Field(..));
                if is_field {
                    self.event(Event::AssignPart(place.variable, expr.span));
                } else {
                    self.event(Event::Init(place.variable));
                }
                self.building().reassignments.push(Reassignment {
                    variable: place.variable,
                    span: expr.span,
                    field: is_field.then_some(target_expr.span),
                });
                let dests = self.place_locals(&place);
                self.assign_value(&dests, value);
                Vec::new()
            }
            ExprKind::AssignOp(op, target, value) => {
                // For the built-in types the right side is evaluated first, then the place is
                // read: `x += { x = 5; 1 }` leaves 6.
                let rhs_ty = self.ty(*value);
                let rhs = Self::scalar(self.expr(*value)?);
                let place = self
                    .place(*target)
                    .expect("the checker only lets places be assigned to");
                let target_expr = self.ast().expr(self.strip_parens(*target));
                let is_field = matches!(target_expr.kind, ExprKind::Field(..));
                if is_field {
                    self.event(Event::Read(place.variable, expr.span));
                }
                self.building().reassignments.push(Reassignment {
                    variable: place.variable,
                    span: expr.span,
                    field: is_field.then_some(target_expr.span),
                });
                let [local] = self.place_locals(&place)[..] else {
                    unreachable!("compound assignment is only checked for integers and `bool`")
                };
                let value = Rvalue::Binary {
                    op: *op,
                    ty: place.ty,
                    lhs: Operand::Local(local),
                    rhs,
                    rhs_ty,
                };
                self.assign(local, value);
                Vec::new()
            }
            ExprKind::Cast(inner, _) => {
                let from = self.ty(*inner);
                let arg = Self::scalar(self.expr(*inner)?);
                if from == ty || from == Ty::Never {
                    vec![arg]
                } else {
                    vec![self.temp(ty, Rvalue::Cast { from, to: ty, arg })]
                }
            }
            ExprKind::Call(callee, args) => {
                let Res::Fn(FnId(callee)) = self.checked.name_res(*callee) else {
                    unreachable!("the checker only lets functions be called")
                };
                let mut operands = Vec::new();
                for arg in args {
                    let value = self.expr(*arg)?;
                    operands.extend(self.snapshot(value));
                }
                let dest = self.new_locals(ty);
                let returns = self.checked.fns[callee as usize].ret != Ty::Never;
                let next = returns.then(|| self.new_block());
                self.building().term = Some(Term::Call {
                    callee: callee as usize,
                    args: operands,
                    dest: dest.clone(),
                    next,
                });
                self.current = match next {
                    Some(next) => next,
                    None => self.new_block(),
                };
                dest.into_iter().map(Operand::Local).collect()
            }
            ExprKind::Block(block) | ExprKind::Unsafe(block) => self.block(*block)?,
            ExprKind::Variant(_, variant) => {
                let Ty::Enum(index) = ty else { unreachable!() };
                vec![Operand::Const(
                    self.checked.variant_index(index, *variant).unwrap() as u64,
                )]
            }
            ExprKind::Match(input, arms) => {
                let Ty::Enum(index) = self.ty(*input) else {
                    unreachable!()
                };
                // A place is inspected, never moved. An irrefutable pattern needs no read.
                let tag = if let Some(place) = self.place(*input) {
                    if arms.len() > 1 {
                        self.event(Event::Read(place.variable, self.ast().expr(*input).span));
                    }
                    Operand::Local(self.place_locals(&place)[0])
                } else {
                    Self::scalar(self.expr(*input)?)
                };
                let join = self.new_block();
                let result = self.new_locals(ty);
                for (i, arm) in arms.iter().enumerate() {
                    // Exhaustiveness and the absence of redundant arms make the last arm unconditional.
                    let next = if i + 1 < arms.len() {
                        let (_, variant) = arm.pattern.unwrap();
                        let tag_ty = Ty::Int(crate::IntTy::U32);
                        let rhs = Operand::Const(self.checked.variant_index(index, variant).unwrap() as u64);
                        let cond = self.temp(
                            Ty::Bool,
                            Rvalue::Binary {
                                op: BinOp::Eq,
                                ty: tag_ty,
                                lhs: tag,
                                rhs,
                                rhs_ty: tag_ty,
                            },
                        );
                        let then = self.new_block();
                        let otherwise = self.new_block();
                        self.building().term = Some(Term::Branch {
                            cond,
                            then,
                            otherwise,
                        });
                        self.current = then;
                        otherwise
                    } else {
                        join
                    };
                    let value = self.expr(arm.body)?;
                    self.assign_value(&result, value);
                    self.building().term = Some(Term::Goto(join));
                    self.current = next;
                }
                result.into_iter().map(Operand::Local).collect()
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let cond = Self::scalar(self.expr(*cond)?);
                let (then_block, join) = (self.new_block(), self.new_block());
                let else_block = if otherwise.is_some() {
                    self.new_block()
                } else {
                    join
                };
                self.building().term = Some(Term::Branch {
                    cond,
                    then: then_block,
                    otherwise: else_block,
                });
                let result = self.new_locals(ty);

                self.current = then_block;
                let value = self.block(*then)?;
                self.assign_value(&result, value);
                self.building().term = Some(Term::Goto(join));

                if let Some(otherwise) = otherwise {
                    self.current = else_block;
                    let value = self.expr(*otherwise)?;
                    self.assign_value(&result, value);
                    self.building().term = Some(Term::Goto(join));
                }
                self.current = join;
                result.into_iter().map(Operand::Local).collect()
            }
            ExprKind::While { cond, body } => {
                let (head, body_block, exit) = (self.new_block(), self.new_block(), self.new_block());
                self.goto_and_continue_in(head);
                let cond = Self::scalar(self.expr(*cond)?);
                self.building().term = Some(Term::Branch {
                    cond,
                    then: body_block,
                    otherwise: exit,
                });
                self.current = body_block;
                self.loops.push(LoopTargets {
                    head,
                    exit,
                    result: Vec::new(),
                });
                self.block(*body)?;
                self.loops.pop();
                self.building().term = Some(Term::Goto(head));
                self.current = exit;
                Vec::new()
            }
            ExprKind::Loop { body } => {
                let (head, exit) = (self.new_block(), self.new_block());
                let result = self.new_locals(ty);
                self.goto_and_continue_in(head);
                self.loops.push(LoopTargets {
                    head,
                    exit,
                    result: result.clone(),
                });
                self.block(*body)?;
                self.loops.pop();
                self.building().term = Some(Term::Goto(head));
                self.current = exit;
                result.into_iter().map(Operand::Local).collect()
            }
            ExprKind::Break(value) => {
                let value = match value {
                    Some(value) => self.expr(*value)?,
                    None => Vec::new(),
                };
                let targets = self
                    .loops
                    .last()
                    .expect("the checker refuses `break` outside a loop");
                let (exit, result) = (targets.exit, targets.result.clone());
                self.assign_value(&result, value);
                self.terminate(Term::Goto(exit));
                Vec::new()
            }
            ExprKind::Continue => {
                let head = self
                    .loops
                    .last()
                    .expect("the checker refuses `continue` outside a loop")
                    .head;
                self.terminate(Term::Goto(head));
                Vec::new()
            }
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => self.expr(*value)?,
                    None => Vec::new(),
                };
                self.terminate(Term::Return(value));
                Vec::new()
            }
        })
    }

    /// The fields are computed in the order written and stored in the order declared.
    fn struct_literal(&mut self, id: StructId, fields: &'a [FieldInit]) -> Result<Value, Diagnostic> {
        let declared = self.checked.structs[id.0 as usize].fields.len();
        let mut values: Vec<Option<Value>> = vec![None; declared];
        for field in fields {
            let value = self.expr(field.value)?;
            let index = self.checked.field_index(id, field.name);
            values[index] = Some(self.snapshot(value));
        }
        let mut value = Vec::new();
        for (index, field_value) in values.into_iter().enumerate() {
            let field_ty = self.checked.structs[id.0 as usize].fields[index].1;
            let field_value = field_value.expect("the checker refuses missing fields");
            // A field of type `!` has no scalars to give: the code here cannot run.
            if field_value.len() != self.scalars(field_ty).len() {
                return Ok(Vec::new());
            }
            value.extend(field_value);
        }
        Ok(value)
    }

    /// `&&` and `||`: the right side is only evaluated if the left does not settle the answer.
    fn lazy(&mut self, op: BinOp, lhs: ExprId, rhs: ExprId) -> Result<Operand, Diagnostic> {
        let result = self.new_local(Ty::Bool);
        let lhs = Self::scalar(self.expr(lhs)?);
        let (evaluate_rhs, settled, join) = (self.new_block(), self.new_block(), self.new_block());
        let (then, otherwise) = if op == BinOp::And {
            (evaluate_rhs, settled)
        } else {
            (settled, evaluate_rhs)
        };
        self.building().term = Some(Term::Branch {
            cond: lhs,
            then,
            otherwise,
        });

        self.current = settled;
        self.assign(result, Rvalue::Use(Operand::Const(u64::from(op == BinOp::Or))));
        self.building().term = Some(Term::Goto(join));

        self.current = evaluate_rhs;
        let rhs = Self::scalar(self.expr(rhs)?);
        self.assign(result, Rvalue::Use(rhs));
        self.building().term = Some(Term::Goto(join));

        self.current = join;
        Ok(Operand::Local(result))
    }
}

/// The syntax tree's block index, renamed here because this crate has a `BlockId` of its own.
type BlockId2 = grapsus_syntax::ast::BlockId;
