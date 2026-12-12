//! Builds the control-flow graph of each function from the checked syntax tree, and applies the
//! one rule that can only be judged on that graph: a variable that is not `mut` is assigned once.

use grapsus_sema::{FnId, FnKind, LocalId, Program as Checked, Res};
use grapsus_syntax::ast::{Ast, BinOp, ExprId, ExprKind, Item, Pat, Stmt, UnOp};
use grapsus_syntax::diagnostic::{Diagnostic, Span};

use crate::{
    Block, BlockId, Body, Function, Local, Operand, Program, Rvalue, Stmt as IrStmt, Term, Ty, constant,
};

/// The most parameters a function may have: the number passed in registers. More would need
/// the stack, which the code generator does not do yet.
const MAX_PARAMS: usize = 8;

/// Lowers a checked program.
///
/// Fails with an invalid-program diagnostic if a reachable statement assigns to a variable that
/// was not declared `mut`, and with an unsupported one for the few signatures the code
/// generator cannot call yet.
pub fn lower(checked: &Checked<'_>) -> Result<Program, Diagnostic> {
    grapsus_syntax::on_deep_stack(|| {
        let mut fns = Vec::new();
        for (index, def) in checked.fns.iter().enumerate() {
            let name = def.name.span.text(checked.src).to_string();
            let c_abi = match &def.kind {
                FnKind::Foreign { .. } => true,
                FnKind::Local { item, .. } => match &checked.ast.items[*item] {
                    Item::Fn(item) => item.is_extern_c,
                    Item::ExternBlock(_) => unreachable!("a local function comes from a fn item"),
                },
            };
            if c_abi && def.params.contains(&Ty::Unit) {
                return Err(Diagnostic::unsupported(
                    def.name.span,
                    "a C function with a parameter of type `()`",
                ));
            }
            if def.params.iter().filter(|ty| **ty != Ty::Unit).count() > MAX_PARAMS {
                return Err(Diagnostic::unsupported(
                    def.name.span,
                    format!("functions with more than {MAX_PARAMS} parameters"),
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

/// A block under construction. It has no terminator until control leaves it.
#[derive(Default)]
struct Building {
    stmts: Vec<IrStmt>,
    /// Assignments in this block to variables the program declared, by position in `stmts`,
    /// for the `mut` check.
    reassignments: Vec<(LocalId, Span)>,
    term: Option<Term>,
}

struct LoopTargets {
    /// Where `continue` goes.
    head: BlockId,
    /// Where `break` goes.
    exit: BlockId,
    /// Where a `break` value is stored, if the loop has a value that needs storage.
    result: Option<Local>,
}

struct Lowerer<'p, 'a> {
    checked: &'p Checked<'a>,
    fn_index: usize,
    locals: Vec<Ty>,
    /// The local that holds each variable of the function, or `None` if its type needs no storage.
    variables: Vec<Option<Local>>,
    /// Whether each local holds a variable of the program, as opposed to a temporary.
    is_variable: Vec<bool>,
    blocks: Vec<Building>,
    current: BlockId,
    loops: Vec<LoopTargets>,
}

fn needs_storage(ty: Ty) -> bool {
    matches!(ty, Ty::Int(_) | Ty::Bool)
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
            let storage = needs_storage(local.ty).then(|| self.new_local(local.ty));
            if let Some(storage) = storage {
                self.is_variable[storage.0 as usize] = true;
            }
            self.variables.push(storage);
        }
        // A parameter bound to `_` still arrives in a register and needs a local to land in.
        let mut params = Vec::new();
        for (ty, bound) in def.params.iter().zip(param_locals) {
            if needs_storage(*ty) {
                let local = match bound {
                    Some(variable) => {
                        self.variables[variable.0 as usize].expect("an integer variable has storage")
                    }
                    None => self.new_local(*ty),
                };
                params.push(local);
            }
        }

        let value = self.block(item.body);
        self.terminate(Term::Return(value));
        self.check_assignments(locals)?;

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

    /// The rule rustc calls E0384. It is judged on reachable code only, as in rustc: an
    /// assignment that can never run is not an error.
    fn check_assignments(&self, locals: &[grapsus_sema::Local]) -> Result<(), Diagnostic> {
        let mut reachable = vec![false; self.blocks.len()];
        let mut pending = vec![BlockId(0)];
        while let Some(block) = pending.pop() {
            if std::mem::replace(&mut reachable[block.0 as usize], true) {
                continue;
            }
            match &self.blocks[block.0 as usize].term {
                Some(Term::Goto(next)) => pending.push(*next),
                Some(Term::Branch { then, otherwise, .. }) => pending.extend([*then, *otherwise]),
                Some(Term::Call { next, .. }) => pending.extend(*next),
                Some(Term::Return(_) | Term::Unreachable) | None => {}
            }
        }
        // Report the first in source order, so the message does not depend on block numbering.
        let first = self
            .blocks
            .iter()
            .zip(&reachable)
            .filter(|(_, reachable)| **reachable)
            .flat_map(|(block, _)| &block.reassignments)
            .filter(|(variable, _)| !locals[variable.0 as usize].mutable)
            .min_by_key(|(_, span)| span.start);
        match first {
            Some((variable, span)) => {
                let name = locals[variable.0 as usize].name.span.text(self.checked.src);
                Err(Diagnostic::invalid(
                    *span,
                    format!("cannot assign twice to immutable variable `{name}`"),
                ))
            }
            None => Ok(()),
        }
    }

    // Building blocks.

    fn new_local(&mut self, ty: Ty) -> Local {
        self.locals.push(ty);
        self.is_variable.push(false);
        Local(self.locals.len() as u32 - 1)
    }

    fn new_block(&mut self) -> BlockId {
        self.blocks.push(Building::default());
        BlockId(self.blocks.len() as u32 - 1)
    }

    fn building(&mut self) -> &mut Building {
        &mut self.blocks[self.current.0 as usize]
    }

    fn assign(&mut self, dest: Local, value: Rvalue) {
        // A placeholder only stands where a value of type `!` would be, which is in code that
        // cannot run. There is nothing to store.
        if matches!(value, Rvalue::Use(Operand::Unit)) {
            return;
        }
        self.building().stmts.push(IrStmt { dest, value });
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
    /// the rest of the expression is evaluated: in `x + { x = 5; 1 }` the left `x` is the old one.
    fn snapshot(&mut self, operand: Operand, ty: Ty) -> Operand {
        match operand {
            Operand::Local(local) if self.is_variable[local.0 as usize] => {
                self.temp(ty, Rvalue::Use(operand))
            }
            _ => operand,
        }
    }

    // Statements and expressions.

    fn block(&mut self, id: BlockId2) -> Operand {
        let block = self.ast().block(id);
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { pat, init, .. } => {
                    let init = init.expect("the checker refuses `let` without a value");
                    let value = self.expr(init);
                    if let Pat::Binding { name, .. } = pat
                        && let Some(local) = self.variables[self.checked.binding(*name).0 as usize]
                    {
                        self.assign(local, Rvalue::Use(value));
                    }
                }
                Stmt::Semi(expr) | Stmt::Expr(expr) => {
                    self.expr(*expr);
                }
            }
        }
        match block.tail {
            Some(tail) => self.expr(tail),
            None => Operand::Unit,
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

    /// The local behind the left side of an assignment, which the checker has made sure is a
    /// variable.
    fn place(&self, id: ExprId) -> (LocalId, Option<Local>) {
        let Res::Local(variable) = self.checked.name_res(self.strip_parens(id)) else {
            unreachable!("the checker only lets variables be assigned to")
        };
        (variable, self.variables[variable.0 as usize])
    }

    fn expr(&mut self, id: ExprId) -> Operand {
        let expr = self.ast().expr(id);
        let ty = self.ty(id);
        match &expr.kind {
            ExprKind::Int(literal) => {
                let Ty::Int(int) = ty else {
                    unreachable!("an integer literal has an integer type")
                };
                Operand::Const(constant(literal.value, int))
            }
            ExprKind::Bool(value) => Operand::Const(u64::from(*value)),
            ExprKind::Unit => Operand::Unit,
            ExprKind::Paren(inner) => self.expr(*inner),
            ExprKind::Name(_) => match self.checked.name_res(id) {
                Res::Local(variable) => {
                    self.variables[variable.0 as usize].map_or(Operand::Unit, Operand::Local)
                }
                Res::Fn(_) => unreachable!("the checker refuses functions used as values"),
            },
            ExprKind::Unary(op, inner) => {
                // `-128i8` is one constant. Negating 128 as an `i8` would be an overflow.
                let literal = self.strip_parens(*inner);
                if *op == UnOp::Neg
                    && self.checked.is_negated_literal(literal)
                    && let ExprKind::Int(value) = self.ast().expr(literal).kind
                    && let Ty::Int(int) = ty
                {
                    return Operand::Const(constant(value.value.wrapping_neg(), int));
                }
                let arg = self.expr(*inner);
                if !needs_storage(ty) {
                    return Operand::Unit;
                }
                self.temp(ty, Rvalue::Unary { op: *op, ty, arg })
            }
            ExprKind::Binary(op, lhs, rhs) if op.is_lazy() => self.lazy(*op, *lhs, *rhs),
            ExprKind::Binary(op, lhs, rhs) => {
                let (lhs_ty, rhs_ty) = (self.ty(*lhs), self.ty(*rhs));
                let lhs = self.expr(*lhs);
                let lhs = self.snapshot(lhs, lhs_ty);
                let rhs = self.expr(*rhs);
                if !needs_storage(ty) {
                    return Operand::Unit;
                }
                self.temp(
                    ty,
                    Rvalue::Binary {
                        op: *op,
                        ty: lhs_ty,
                        lhs,
                        rhs,
                        rhs_ty,
                    },
                )
            }
            ExprKind::Assign(place, value) => {
                let value = self.expr(*value);
                let (variable, local) = self.place(*place);
                if let Some(local) = local {
                    self.assign(local, Rvalue::Use(value));
                }
                self.building().reassignments.push((variable, expr.span));
                Operand::Unit
            }
            ExprKind::AssignOp(op, place, value) => {
                // For the built-in types the right side is evaluated first, then the variable
                // is read: `x += { x = 5; 1 }` leaves 6.
                let rhs_ty = self.ty(*value);
                let rhs = self.expr(*value);
                let (variable, local) = self.place(*place);
                let lhs_ty = self.ty(*place);
                let local = local.expect("compound assignment is only checked for integers and `bool`");
                let value = Rvalue::Binary {
                    op: *op,
                    ty: lhs_ty,
                    lhs: Operand::Local(local),
                    rhs,
                    rhs_ty,
                };
                self.assign(local, value);
                self.building().reassignments.push((variable, expr.span));
                Operand::Unit
            }
            ExprKind::Cast(inner, _) => {
                let from = self.ty(*inner);
                let arg = self.expr(*inner);
                if from == ty {
                    arg
                } else {
                    self.temp(ty, Rvalue::Cast { from, to: ty, arg })
                }
            }
            ExprKind::Call(callee, args) => {
                let Res::Fn(FnId(callee)) = self.checked.name_res(*callee) else {
                    unreachable!("the checker only lets functions be called")
                };
                let mut operands = Vec::new();
                for arg in args {
                    let arg_ty = self.ty(*arg);
                    let operand = self.expr(*arg);
                    let operand = self.snapshot(operand, arg_ty);
                    // The declared type decides whether an argument takes part in the call, not
                    // the type of what was written: a `!` expression may stand in for an `i32`.
                    operands.push(operand);
                }
                let params = &self.checked.fns[callee as usize].params;
                let operands: Vec<Operand> = operands
                    .into_iter()
                    .zip(params)
                    .filter(|(_, ty)| needs_storage(**ty))
                    .map(|(arg, _)| arg)
                    .collect();
                let dest = needs_storage(ty).then(|| self.new_local(ty));
                let returns = self.checked.fns[callee as usize].ret != Ty::Never;
                let next = returns.then(|| self.new_block());
                self.building().term = Some(Term::Call {
                    callee: callee as usize,
                    args: operands,
                    dest,
                    next,
                });
                self.current = match next {
                    Some(next) => next,
                    None => self.new_block(),
                };
                dest.map_or(Operand::Unit, Operand::Local)
            }
            ExprKind::Block(block) | ExprKind::Unsafe(block) => self.block(*block),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let cond = self.expr(*cond);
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
                let result = needs_storage(ty).then(|| self.new_local(ty));

                self.current = then_block;
                let value = self.block(*then);
                if let Some(result) = result {
                    self.assign(result, Rvalue::Use(value));
                }
                self.building().term = Some(Term::Goto(join));

                if let Some(otherwise) = otherwise {
                    self.current = else_block;
                    let value = self.expr(*otherwise);
                    if let Some(result) = result {
                        self.assign(result, Rvalue::Use(value));
                    }
                    self.building().term = Some(Term::Goto(join));
                }
                self.current = join;
                result.map_or(Operand::Unit, Operand::Local)
            }
            ExprKind::While { cond, body } => {
                let (head, body_block, exit) = (self.new_block(), self.new_block(), self.new_block());
                self.goto_and_continue_in(head);
                let cond = self.expr(*cond);
                self.building().term = Some(Term::Branch {
                    cond,
                    then: body_block,
                    otherwise: exit,
                });
                self.current = body_block;
                self.loops.push(LoopTargets {
                    head,
                    exit,
                    result: None,
                });
                self.block(*body);
                self.loops.pop();
                self.building().term = Some(Term::Goto(head));
                self.current = exit;
                Operand::Unit
            }
            ExprKind::Loop { body } => {
                let (head, exit) = (self.new_block(), self.new_block());
                let result = needs_storage(ty).then(|| self.new_local(ty));
                self.goto_and_continue_in(head);
                self.loops.push(LoopTargets { head, exit, result });
                self.block(*body);
                self.loops.pop();
                self.building().term = Some(Term::Goto(head));
                self.current = exit;
                result.map_or(Operand::Unit, Operand::Local)
            }
            ExprKind::Break(value) => {
                let value = value.map(|value| self.expr(value));
                let targets = self
                    .loops
                    .last()
                    .expect("the checker refuses `break` outside a loop");
                let (exit, result) = (targets.exit, targets.result);
                if let (Some(result), Some(value)) = (result, value) {
                    self.assign(result, Rvalue::Use(value));
                }
                self.terminate(Term::Goto(exit));
                Operand::Unit
            }
            ExprKind::Continue => {
                let head = self
                    .loops
                    .last()
                    .expect("the checker refuses `continue` outside a loop")
                    .head;
                self.terminate(Term::Goto(head));
                Operand::Unit
            }
            ExprKind::Return(value) => {
                let value = value.map_or(Operand::Unit, |value| self.expr(value));
                self.terminate(Term::Return(value));
                Operand::Unit
            }
        }
    }

    /// `&&` and `||`: the right side is only evaluated if the left does not settle the answer.
    fn lazy(&mut self, op: BinOp, lhs: ExprId, rhs: ExprId) -> Operand {
        let result = self.new_local(Ty::Bool);
        let lhs = self.expr(lhs);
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
        let rhs = self.expr(rhs);
        self.assign(result, Rvalue::Use(rhs));
        self.building().term = Some(Term::Goto(join));

        self.current = join;
        Operand::Local(result)
    }
}

/// The syntax tree's block index, renamed here because this crate has a `BlockId` of its own.
type BlockId2 = grapsus_syntax::ast::BlockId;
