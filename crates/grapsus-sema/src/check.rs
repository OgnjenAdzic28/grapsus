//! Name resolution and type checking for the subset, in one pass over each function body.
//!
//! The rules follow `rustc`'s, including the ones that are easy to get almost right: integer
//! literals take their type from how they are used and fall back to `i32`, a cast decides the
//! type of a literal it applies to directly but is otherwise judged only after that fallback,
//! `!` coerces to any type, and a block with no final expression has type
//! `!` if a statement in it never completes.
//!
//! Not checked here, because they need the control-flow graph: assigning to a variable that is
//! not `mut`. Not checked at all yet: `rustc`'s deny-by-default lints that find arithmetic that
//! is certain to overflow or divide by zero. Such a program is accepted and panics when run.

use std::collections::{HashMap, HashSet};

use grapsus_syntax::ast::*;
use grapsus_syntax::diagnostic::{Diagnostic, Span};

use crate::ty::{IntTy, StructId, Ty};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FnId(pub u32);

/// A local variable or parameter, numbered within its function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalId(pub u32);

/// What a name in an expression refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Res {
    Local(LocalId),
    Fn(FnId),
}

#[derive(Debug)]
pub struct Local {
    pub name: Ident,
    pub mutable: bool,
    pub ty: Ty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Plain,
    /// The C entry point: `#[unsafe(no_mangle)] extern "C" fn main() -> i32`.
    Main,
    /// The `#[panic_handler]`. It takes one argument, a reference it does not look at, which is
    /// not counted in [`FnDef::params`].
    PanicHandler,
}

#[derive(Debug)]
pub enum FnKind {
    /// Defined in this program. `item` indexes [`Ast::items`].
    Local {
        item: usize,
        role: Role,
        /// The variable each parameter binds, or `None` for `_`.
        param_locals: Vec<Option<LocalId>>,
        locals: Vec<Local>,
    },
    /// Declared in an `extern` block and defined elsewhere.
    Foreign { safe: bool },
}

/// A struct with named fields, in the order they were declared.
#[derive(Debug)]
pub struct StructDef {
    pub name: Ident,
    pub fields: Vec<(Ident, Ty)>,
}

#[derive(Debug)]
pub struct FnDef {
    pub name: Ident,
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub kind: FnKind,
}

/// A program that passed checking, with everything later stages need to know about it.
#[derive(Debug)]
pub struct Program<'a> {
    pub src: &'a str,
    pub ast: &'a Ast,
    pub fns: Vec<FnDef>,
    pub structs: Vec<StructDef>,
    pub main: FnId,
    pub panic_handler: FnId,
    expr_types: Vec<Option<Ty>>,
    names: Vec<Option<Res>>,
    bindings: HashMap<u32, LocalId>,
    negated_literals: HashSet<ExprId>,
    types_by_name: HashMap<&'a str, Ty>,
}

impl Program<'_> {
    pub fn variants(&self, index: usize) -> &[Ident] {
        let Item::Enum { variants, .. } = &self.ast.items[index] else {
            unreachable!()
        };
        variants
    }

    pub fn variant_index(&self, index: usize, variant: Ident) -> Option<usize> {
        self.variants(index)
            .iter()
            .position(|v| v.span.text(self.src) == variant.span.text(self.src))
    }

    fn variant(&self, name: Ident, variant: Ident) -> Checked<usize> {
        let Some(&Ty::Enum(index)) = self.types_by_name.get(name.span.text(self.src)) else {
            return Err(Diagnostic::unsupported(
                name.span,
                "paths other than local enum variants",
            ));
        };
        if self.variant_index(index, variant).is_none() {
            return Err(Diagnostic::unsupported(
                variant.span,
                "associated items other than declared variants",
            ));
        }
        Ok(index)
    }

    /// The position of a field among its struct's declared fields.
    pub fn field_index(&self, id: StructId, field: Ident) -> usize {
        let name = field.span.text(self.src);
        self.structs[id.0 as usize]
            .fields
            .iter()
            .position(|(declared, _)| declared.span.text(self.src) == name)
            .expect("the checker only lets existing fields through")
    }

    /// How a type is written, for messages.
    pub fn ty_name(&self, ty: Ty) -> String {
        match ty {
            Ty::Struct(id) => self.structs[id.0 as usize].name.span.text(self.src).to_string(),
            Ty::Enum(index) => {
                let Item::Enum { name, .. } = &self.ast.items[index] else {
                    unreachable!()
                };
                name.span.text(self.src).to_string()
            }
            other => other.to_string(),
        }
    }

    /// The type of an expression inside a function body.
    pub fn expr_ty(&self, expr: ExprId) -> Ty {
        self.expr_types[expr.0 as usize].expect("every expression in a function body has a type")
    }

    /// What a [`ExprKind::Name`] expression refers to.
    pub fn name_res(&self, expr: ExprId) -> Res {
        self.names[expr.0 as usize].expect("every name in a function body is resolved")
    }

    /// The variable a `let` or parameter pattern introduces.
    pub fn binding(&self, name: Ident) -> LocalId {
        self.bindings[&name.span.start]
    }

    /// Whether an integer literal sits directly under a unary minus, so that the two together
    /// are one negative constant.
    pub fn is_negated_literal(&self, expr: ExprId) -> bool {
        self.negated_literals.contains(&expr)
    }
}

type Checked<T> = Result<T, Diagnostic>;

/// The functions and enum variants that `core`'s prelude puts in scope in every edition 2024
/// crate, `no_std` or not. Read off `library/core/src/prelude` in the 1.100.0 source. A name
/// here that the program does not define itself is valid Rust that Grapsus cannot compile yet;
/// any other unknown name is an error.
const PRELUDE_VALUES: &[&str] = &[
    "drop",
    "align_of",
    "align_of_val",
    "size_of",
    "size_of_val",
    "None",
    "Some",
    "Err",
    "Ok",
];

/// The same for types and traits.
const PRELUDE_TYPES: &[&str] = &[
    "Copy",
    "Send",
    "Sized",
    "Sync",
    "Unpin",
    "Drop",
    "Fn",
    "FnMut",
    "FnOnce",
    "AsyncFn",
    "AsyncFnMut",
    "AsyncFnOnce",
    "Clone",
    "Eq",
    "Ord",
    "PartialEq",
    "PartialOrd",
    "AsMut",
    "AsRef",
    "From",
    "Into",
    "Default",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "Extend",
    "IntoIterator",
    "Iterator",
    "Option",
    "Result",
    "FromIterator",
    "TryFrom",
    "TryInto",
    "Future",
    "IntoFuture",
];

/// Checks a parsed edition 2024 program.
pub fn check<'a>(src: &'a str, ast: &'a Ast) -> Checked<Program<'a>> {
    grapsus_syntax::on_deep_stack(|| check_program(src, ast))
}

fn check_program<'a>(src: &'a str, ast: &'a Ast) -> Checked<Program<'a>> {
    check_crate_attrs(ast)?;
    let (structs, types_by_name) = check_types(src, ast)?;
    let types = &types_by_name;

    let mut fns = Vec::new();
    let mut by_name: HashMap<&str, FnId> = HashMap::new();
    let mut declare = |def: FnDef, fns: &mut Vec<FnDef>| -> Checked<()> {
        let name = def.name.span.text(src);
        if by_name.insert(name, FnId(fns.len() as u32)).is_some() {
            return Err(Diagnostic::invalid(
                def.name.span,
                format!("the name `{name}` is defined multiple times"),
            ));
        }
        fns.push(def);
        Ok(())
    };
    for (index, item) in ast.items.iter().enumerate() {
        match item {
            Item::Fn(item) => declare(local_fn_signature(src, types, index, item)?, &mut fns)?,
            Item::ExternBlock(block) => {
                for foreign in &block.fns {
                    declare(foreign_fn_signature(src, types, foreign)?, &mut fns)?;
                }
            }
            Item::Struct(_) | Item::Enum { .. } => {}
        }
    }

    let with_role = |wanted: Role| {
        fns.iter()
            .enumerate()
            .filter(move |(_, def)| matches!(def.kind, FnKind::Local { role, .. } if role == wanted))
    };
    let mut handlers = with_role(Role::PanicHandler);
    let Some((panic_handler, _)) = handlers.next() else {
        return Err(Diagnostic::invalid(
            Span::new(0, 0),
            "`#[panic_handler]` function required, but not found",
        ));
    };
    if let Some((_, second)) = handlers.next() {
        return Err(Diagnostic::invalid(
            second.name.span,
            "found duplicate lang item `panic_impl`",
        ));
    }
    let Some((main, _)) = with_role(Role::Main).next() else {
        return Err(Diagnostic::unsupported(
            Span::new(0, 0),
            "a program without `#[unsafe(no_mangle)] pub extern \"C\" fn main() -> i32`",
        ));
    };
    let (main, panic_handler) = (FnId(main as u32), FnId(panic_handler as u32));

    let mut program = Program {
        src,
        ast,
        fns,
        structs,
        main,
        panic_handler,
        expr_types: vec![None; ast.exprs.len()],
        names: vec![None; ast.exprs.len()],
        bindings: HashMap::new(),
        negated_literals: HashSet::new(),
        types_by_name,
    };
    for id in 0..program.fns.len() {
        if let FnKind::Local { item, .. } = program.fns[id].kind {
            let Item::Fn(item) = &ast.items[item] else {
                unreachable!("a local function comes from a fn item")
            };
            let (param_locals, locals) = FnChecker::new(&mut program, &by_name, id).check(item)?;
            let FnKind::Local {
                param_locals: slot,
                locals: locals_slot,
                ..
            } = &mut program.fns[id].kind
            else {
                unreachable!()
            };
            *slot = param_locals;
            *locals_slot = locals;
        }
    }
    Ok(program)
}

fn check_crate_attrs(ast: &Ast) -> Checked<()> {
    let (mut no_std, mut no_main) = (false, false);
    for attr in &ast.attrs {
        match attr.tokens.as_str() {
            "no_std" => no_std = true,
            "no_main" => no_main = true,
            other => {
                return Err(Diagnostic::unsupported(
                    attr.span,
                    format!("the crate attribute `{other}`"),
                ));
            }
        }
    }
    if !(no_std && no_main) {
        return Err(Diagnostic::unsupported(
            Span::new(0, 0),
            "programs that use the standard library: only `#![no_std]` `#![no_main]` programs compile today",
        ));
    }
    Ok(())
}

type TypeNames<'a> = HashMap<&'a str, Ty>;

/// Checks the struct definitions: names are unique, fields are unique and of known types, and no
/// struct contains itself, which would make it infinitely large.
fn check_types<'a>(src: &'a str, ast: &'a Ast) -> Checked<(Vec<StructDef>, TypeNames<'a>)> {
    let items: Vec<&StructItem> = ast
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(item) => Some(item),
            _ => None,
        })
        .collect();
    let mut names = TypeNames::new();
    for (index, item) in ast.items.iter().enumerate() {
        let Item::Enum { name, variants } = item else {
            continue;
        };
        let text = name.span.text(src);
        if IntTy::from_name(text).is_some() || matches!(text, "bool" | "char" | "str" | "i128" | "u128") {
            return Err(Diagnostic::unsupported(
                name.span,
                "an enum named like a built-in type",
            ));
        }
        if names.insert(text, Ty::Enum(index)).is_some() {
            return Err(Diagnostic::invalid(name.span, "duplicate type name"));
        }
        let mut seen = HashSet::new();
        for variant in variants {
            if !seen.insert(variant.span.text(src)) {
                return Err(Diagnostic::invalid(variant.span, "duplicate enum variant"));
            }
        }
    }
    for (index, item) in items.iter().enumerate() {
        let name = item.name.span.text(src);
        if IntTy::from_name(name).is_some() || matches!(name, "bool" | "char" | "str" | "i128" | "u128") {
            return Err(Diagnostic::unsupported(
                item.name.span,
                "a struct named like a built-in type",
            ));
        }
        if names.insert(name, Ty::Struct(StructId(index as u32))).is_some() {
            return Err(Diagnostic::invalid(
                item.name.span,
                format!("the name `{name}` is defined multiple times"),
            ));
        }
    }
    let mut structs = Vec::new();
    for item in &items {
        let mut seen = HashSet::new();
        let mut fields = Vec::new();
        for field in &item.fields {
            let field_name = field.name.span.text(src);
            if !seen.insert(field_name) {
                return Err(Diagnostic::invalid(
                    field.name.span,
                    format!("field `{field_name}` is already declared"),
                ));
            }
            let ty = resolve_ty(src, &names, &field.ty)?;
            // rustc 1.100 calls a field of type `!` experimental in one program and accepts it in
            // another (it accepted one that also declared a C function returning `!`). Without
            // knowing the rule, the only safe answer is to not take it.
            if ty == Ty::Never {
                return Err(Diagnostic::unsupported(field.ty.span, "fields of type `!`"));
            }
            fields.push((field.name, ty));
        }
        structs.push(StructDef {
            name: item.name,
            fields,
        });
    }
    // How deep each struct nests, found in one pass that visits each struct once. Reaching a
    // struct that is still being visited means it contains itself, which makes it infinitely
    // large. rustc gives up on nesting past its query depth limit (129 levels were refused in a
    // probe), so Grapsus refuses well before that.
    #[derive(Clone, Copy)]
    enum Visit {
        Unvisited,
        InProgress,
        Depth(u32),
    }
    fn depth(structs: &[StructDef], id: StructId, visits: &mut [Visit]) -> Result<u32, StructId> {
        match visits[id.0 as usize] {
            Visit::Depth(depth) => return Ok(depth),
            Visit::InProgress => return Err(id),
            Visit::Unvisited => {}
        }
        visits[id.0 as usize] = Visit::InProgress;
        let mut deepest = 0;
        for (_, ty) in &structs[id.0 as usize].fields {
            if let Ty::Struct(inner) = ty {
                deepest = deepest.max(depth(structs, *inner, visits)?);
            }
        }
        visits[id.0 as usize] = Visit::Depth(deepest + 1);
        Ok(deepest + 1)
    }
    const MAX_NESTING: u32 = 64;
    let mut visits = vec![Visit::Unvisited; structs.len()];
    for index in 0..structs.len() {
        match depth(&structs, StructId(index as u32), &mut visits) {
            Err(cyclic) => {
                let def = &structs[cyclic.0 as usize];
                let name = def.name.span.text(src);
                return Err(Diagnostic::invalid(
                    def.name.span,
                    format!("recursive type `{name}` has infinite size"),
                ));
            }
            Ok(depth) if depth > MAX_NESTING => {
                return Err(Diagnostic::unsupported(
                    structs[index].name.span,
                    format!("structs nested more than {MAX_NESTING} deep"),
                ));
            }
            Ok(_) => {}
        }
    }
    Ok((structs, names))
}

fn resolve_ty(src: &str, structs: &TypeNames<'_>, ty: &Type) -> Checked<Ty> {
    match &ty.kind {
        TypeKind::Unit => Ok(Ty::Unit),
        TypeKind::Never => Ok(Ty::Never),
        TypeKind::Ref(_) => Err(Diagnostic::unsupported(ty.span, "references")),
        TypeKind::Path(segments) => {
            let [name] = segments.as_slice() else {
                return Err(Diagnostic::unsupported(ty.span, "types named by a path"));
            };
            let name = name.span.text(src);
            if let Some(&id) = structs.get(name) {
                return Ok(id);
            }
            if let Some(int) = IntTy::from_name(name) {
                return Ok(Ty::Int(int));
            }
            match name {
                "bool" => Ok(Ty::Bool),
                "i128" | "u128" => Err(Diagnostic::unsupported(ty.span, "128-bit integers")),
                "f16" | "f32" | "f64" | "f128" => {
                    Err(Diagnostic::unsupported(ty.span, "floating-point numbers"))
                }
                "char" => Err(Diagnostic::unsupported(ty.span, "`char`")),
                "str" => Err(Diagnostic::unsupported(ty.span, "`str`")),
                _ if PRELUDE_TYPES.contains(&name) => Err(Diagnostic::unsupported(
                    ty.span,
                    format!("`{name}` from the prelude"),
                )),
                _ => Err(Diagnostic::invalid(
                    ty.span,
                    format!("cannot find type `{name}` in this scope"),
                )),
            }
        }
    }
}

/// The types of a function's parameters and result. A C function cannot take or return a struct
/// yet: how a struct is passed in C is a calling convention of its own.
fn signature_types(
    src: &str,
    structs: &TypeNames<'_>,
    params: &[Param],
    ret: &Option<Type>,
    c_abi: bool,
    foreign: bool,
) -> Checked<(Vec<Ty>, Ty)> {
    let mut seen = HashSet::new();
    let mut types = Vec::new();
    for param in params {
        // Parameter names in a foreign declaration are only documentation; rustc lets them repeat.
        if !foreign
            && let Pat::Binding { name, .. } = param.pat
            && !seen.insert(name.span.text(src))
        {
            return Err(Diagnostic::invalid(
                name.span,
                format!(
                    "identifier `{}` is bound more than once in this parameter list",
                    name.span.text(src)
                ),
            ));
        }
        let ty = resolve_ty(src, structs, &param.ty)?;
        if c_abi && matches!(ty, Ty::Struct(_) | Ty::Enum(_)) {
            return Err(Diagnostic::unsupported(
                param.ty.span,
                "passing a struct or enum to or from a C function",
            ));
        }
        if ty == Ty::Never {
            return Err(Diagnostic::unsupported(param.ty.span, "parameters of type `!`"));
        }
        types.push(ty);
    }
    let ret_ty = ret;
    let ret = match ret {
        Some(ty) => resolve_ty(src, structs, ty)?,
        None => Ty::Unit,
    };
    if c_abi && matches!(ret, Ty::Struct(_) | Ty::Enum(_)) {
        let span = ret_ty.as_ref().map_or(Span::new(0, 0), |ty| ty.span);
        return Err(Diagnostic::unsupported(
            span,
            "passing a struct or enum to or from a C function",
        ));
    }
    Ok((types, ret))
}

fn local_fn_signature(src: &str, structs: &TypeNames<'_>, index: usize, item: &FnItem) -> Checked<FnDef> {
    let (mut no_mangle, mut handler) = (false, false);
    for attr in &item.attrs {
        match attr.tokens.as_str() {
            "unsafe(no_mangle)" => no_mangle = true,
            "panic_handler" => handler = true,
            "no_mangle" => {
                return Err(Diagnostic::invalid(
                    attr.span,
                    "unsafe attribute used without unsafe: write `#[unsafe(no_mangle)]`",
                ));
            }
            other => {
                return Err(Diagnostic::unsupported(
                    attr.span,
                    format!("the attribute `{other}`"),
                ));
            }
        }
    }
    let kind = |role| FnKind::Local {
        item: index,
        role,
        param_locals: Vec::new(),
        locals: Vec::new(),
    };

    if handler {
        if no_mangle || item.is_extern_c {
            return Err(Diagnostic::unsupported(
                item.name.span,
                "a panic handler that is `extern` or `no_mangle`",
            ));
        }
        let plain = match item.params.as_slice() {
            [
                Param {
                    pat: Pat::Wild(_),
                    ty:
                        Type {
                            kind: TypeKind::Ref(inner),
                            ..
                        },
                },
            ] => match &inner.kind {
                TypeKind::Path(segments) => {
                    segments
                        .iter()
                        .map(|segment| segment.span.text(src))
                        .eq(["core", "panic", "PanicInfo"])
                }
                _ => false,
            },
            _ => false,
        };
        if !plain {
            return Err(Diagnostic::unsupported(
                item.name.span,
                "a panic handler whose parameters are not exactly `_: &core::panic::PanicInfo`",
            ));
        }
        if !matches!(
            item.ret,
            Some(Type {
                kind: TypeKind::Never,
                ..
            })
        ) {
            return Err(Diagnostic::invalid(
                item.name.span,
                "the return type of a panic handler should be `!`",
            ));
        }
        return Ok(FnDef {
            name: item.name,
            params: Vec::new(),
            ret: Ty::Never,
            kind: kind(Role::PanicHandler),
        });
    }

    let (params, ret) = signature_types(src, structs, &item.params, &item.ret, item.is_extern_c, false)?;
    let role = if no_mangle {
        let is_main = item.name.span.text(src) == "main"
            && item.is_extern_c
            && params.is_empty()
            && ret == Ty::Int(IntTy::I32);
        if !is_main {
            return Err(Diagnostic::unsupported(
                item.name.span,
                "`no_mangle` on anything but `extern \"C\" fn main() -> i32`",
            ));
        }
        Role::Main
    } else {
        Role::Plain
    };
    Ok(FnDef {
        name: item.name,
        params,
        ret,
        kind: kind(role),
    })
}

fn foreign_fn_signature(src: &str, structs: &TypeNames<'_>, foreign: &ForeignFn) -> Checked<FnDef> {
    let (params, ret) = signature_types(src, structs, &foreign.params, &foreign.ret, true, true)?;
    Ok(FnDef {
        name: foreign.name,
        params,
        ret,
        kind: FnKind::Foreign {
            safe: foreign.is_safe,
        },
    })
}

/// A type while a function body is being checked: known, or an integer type still to be decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Infer {
    Known(Ty),
    /// Some integer type. Indexes [`FnChecker::vars`].
    IntVar(u32),
}

const UNIT: Infer = Infer::Known(Ty::Unit);
const BOOL: Infer = Infer::Known(Ty::Bool);
const NEVER: Infer = Infer::Known(Ty::Never);

#[derive(Clone, Copy, Debug)]
enum VarState {
    Unbound,
    Bound(IntTy),
    Same(u32),
}

/// A check that has to wait until every integer type in the function is decided.
enum Deferred {
    /// `-x` needs a signed type.
    Negation {
        span: Span,
        ty: Infer,
    },
    Cast {
        span: Span,
        from: Infer,
        to: Ty,
    },
    /// A `let` whose value never arrives. Valid, and not compiled yet.
    NeverVariable {
        span: Span,
    },
    /// A literal has to fit its type.
    Literal {
        expr: ExprId,
        ty: Infer,
    },
}

enum LoopCtx {
    /// Inside the condition of a `while`, where `rustc` refuses `break` and `continue`: they
    /// would apply to the `while` itself, which is rarely what was meant.
    WhileCondition,
    While,
    /// The type `break` values have agreed on so far, and whether there was any `break`.
    Loop {
        ty: Option<Infer>,
        broken: bool,
    },
}

struct FnChecker<'p, 'a> {
    program: &'p mut Program<'a>,
    by_name: &'p HashMap<&'a str, FnId>,
    fn_index: usize,
    vars: Vec<VarState>,
    locals: Vec<(Ident, bool, Infer)>,
    /// Names in scope, innermost last, so a block can drop the ones it introduced.
    scope: Vec<&'a str>,
    /// For each name in scope, the variables it has named, innermost last. Looking a name up is
    /// then one hash lookup, not a walk over everything in scope.
    by_scope_name: HashMap<&'a str, Vec<LocalId>>,
    loops: Vec<LoopCtx>,
    /// Types of the expressions of this function, by `ExprId`, until they are final.
    types: HashMap<ExprId, Infer>,
    deferred: Vec<Deferred>,
    /// Whether the code being checked can no longer be reached within the current statement.
    /// Mirrors `rustc`'s rule, which is what decides the type of a block with no final expression.
    diverges: bool,
    unsafe_depth: u32,
}

impl<'p, 'a> FnChecker<'p, 'a> {
    fn new(program: &'p mut Program<'a>, by_name: &'p HashMap<&'a str, FnId>, fn_index: usize) -> Self {
        Self {
            program,
            by_name,
            fn_index,
            vars: Vec::new(),
            locals: Vec::new(),
            scope: Vec::new(),
            by_scope_name: HashMap::new(),
            loops: Vec::new(),
            types: HashMap::new(),
            deferred: Vec::new(),
            diverges: false,
            unsafe_depth: 0,
        }
    }

    fn src(&self) -> &'a str {
        self.program.src
    }

    fn ast(&self) -> &'a Ast {
        self.program.ast
    }

    fn ret(&self) -> Ty {
        self.program.fns[self.fn_index].ret
    }

    fn check(mut self, item: &'a FnItem) -> Checked<(Vec<Option<LocalId>>, Vec<Local>)> {
        let role = match self.program.fns[self.fn_index].kind {
            FnKind::Local { role, .. } => role,
            FnKind::Foreign { .. } => unreachable!("only local functions have bodies"),
        };
        let mut param_locals = Vec::new();
        if role != Role::PanicHandler {
            let types = self.program.fns[self.fn_index].params.clone();
            for (param, ty) in item.params.iter().zip(types) {
                param_locals.push(self.bind(param.pat, Infer::Known(ty)));
            }
        }

        let body_ty = self.block(item.body)?;
        let ret = Infer::Known(self.ret());
        let body = self.ast().block(item.body);
        let blame = body
            .tail
            .map_or(Span::new(body.span.end - 1, body.span.end), |tail| {
                self.ast().expr(tail).span
            });
        self.coerce(body_ty, ret, blame)?;

        self.finish()?;
        // E0170 applies to immutable bindings, including function parameters.
        for &(name, mutable, ty) in &self.locals {
            if !mutable
                && let Ty::Enum(index) = self.final_ty(ty)
                && self.program.variant_index(index, name).is_some()
            {
                return Err(Diagnostic::invalid(
                    name.span,
                    "binding has the same name as an enum variant",
                ));
            }
        }
        let locals = self
            .locals
            .iter()
            .map(|&(name, mutable, ty)| Local {
                name,
                mutable,
                ty: self.final_ty(ty),
            })
            .collect();
        for (&expr, &ty) in &self.types {
            self.program.expr_types[expr.0 as usize] = Some(self.final_ty(ty));
        }
        Ok((param_locals, locals))
    }

    /// Runs once the body is checked: undecided integers become `i32`, then the checks that
    /// were waiting for that run.
    fn finish(&mut self) -> Checked<()> {
        for var in 0..self.vars.len() {
            if let Infer::IntVar(root) = self.resolve(Infer::IntVar(var as u32)) {
                self.vars[root as usize] = VarState::Bound(IntTy::I32);
            }
        }
        for deferred in std::mem::take(&mut self.deferred) {
            match deferred {
                Deferred::Negation { span, ty } => {
                    if let Ty::Int(int) = self.final_ty(ty)
                        && !int.is_signed()
                    {
                        return Err(Diagnostic::invalid(
                            span,
                            format!("cannot apply unary operator `-` to type `{}`", int.name()),
                        ));
                    }
                }
                Deferred::Cast { span, from, to } => {
                    let from = self.final_ty(from);
                    let allowed = match (from, to) {
                        (Ty::Enum(_), Ty::Int(_)) => return Err(Diagnostic::unsupported(span, "enum casts")),
                        (Ty::Int(_) | Ty::Bool, Ty::Int(_)) | (Ty::Bool, Ty::Bool) => true,
                        (Ty::Never, _) => {
                            return Err(Diagnostic::unsupported(span, "casting an expression of type `!`"));
                        }
                        // `() as ()`: allowed by rustc, pointless, and not compiled yet.
                        (from, to) if from == to => {
                            return Err(Diagnostic::unsupported(span, "a cast to the same type"));
                        }
                        _ => false,
                    };
                    if !allowed {
                        return Err(Diagnostic::invalid(
                            span,
                            format!(
                                "cannot cast `{}` as `{}`",
                                self.program.ty_name(from),
                                self.program.ty_name(to)
                            ),
                        ));
                    }
                }
                Deferred::NeverVariable { span } => {
                    return Err(Diagnostic::unsupported(span, "a variable of type `!`"));
                }
                Deferred::Literal { expr, ty } => {
                    let Ty::Int(int) = self.final_ty(ty) else {
                        unreachable!("an integer literal has an integer type")
                    };
                    let ExprKind::Int(literal) = self.ast().expr(expr).kind else {
                        unreachable!()
                    };
                    let negated = self.program.negated_literals.contains(&expr) && int.is_signed();
                    let limit = int.max() + u128::from(negated);
                    if literal.value > limit {
                        return Err(Diagnostic::invalid(
                            self.ast().expr(expr).span,
                            format!("literal out of range for `{}`", int.name()),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    // Types that are still being decided.

    fn fresh_int(&mut self) -> Infer {
        self.vars.push(VarState::Unbound);
        Infer::IntVar(self.vars.len() as u32 - 1)
    }

    /// Follows what is known about an integer variable as far as it goes.
    fn resolve(&self, ty: Infer) -> Infer {
        let Infer::IntVar(mut var) = ty else { return ty };
        loop {
            match self.vars[var as usize] {
                VarState::Unbound => return Infer::IntVar(var),
                VarState::Bound(int) => return Infer::Known(Ty::Int(int)),
                VarState::Same(other) => var = other,
            }
        }
    }

    fn final_ty(&self, ty: Infer) -> Ty {
        match self.resolve(ty) {
            Infer::Known(ty) => ty,
            Infer::IntVar(_) => unreachable!("every integer variable is decided before types are read"),
        }
    }

    fn describe(&self, ty: Infer) -> String {
        match self.resolve(ty) {
            Infer::Known(ty) => self.program.ty_name(ty),
            Infer::IntVar(_) => "{integer}".to_string(),
        }
    }

    fn mismatch(&self, expected: Infer, found: Infer, span: Span) -> Diagnostic {
        Diagnostic::invalid(
            span,
            format!(
                "mismatched types: expected `{}`, found `{}`",
                self.describe(expected),
                self.describe(found)
            ),
        )
    }

    /// Makes two types the same type, or fails.
    fn unify(&mut self, expected: Infer, found: Infer, span: Span) -> Checked<Infer> {
        match (self.resolve(expected), self.resolve(found)) {
            (Infer::IntVar(a), Infer::IntVar(b)) => {
                if a != b {
                    self.vars[b as usize] = VarState::Same(a);
                }
                Ok(Infer::IntVar(a))
            }
            (Infer::IntVar(var), Infer::Known(Ty::Int(int)))
            | (Infer::Known(Ty::Int(int)), Infer::IntVar(var)) => {
                self.vars[var as usize] = VarState::Bound(int);
                Ok(Infer::Known(Ty::Int(int)))
            }
            (Infer::Known(a), Infer::Known(b)) if a == b => Ok(Infer::Known(a)),
            _ => Err(self.mismatch(expected, found, span)),
        }
    }

    /// Checks that a value of type `found` may be used where `expected` is wanted. Unlike
    /// [`Self::unify`], this lets `!` stand in for anything.
    fn coerce(&mut self, found: Infer, expected: Infer, span: Span) -> Checked<()> {
        if self.resolve(found) == NEVER {
            return Ok(());
        }
        self.unify(expected, found, span).map(drop)
    }

    // Names.

    fn bind(&mut self, pat: Pat, ty: Infer) -> Option<LocalId> {
        let Pat::Binding { mutable, name } = pat else {
            return None;
        };
        let id = LocalId(self.locals.len() as u32);
        self.locals.push((name, mutable, ty));
        let text = name.span.text(self.src());
        self.scope.push(text);
        self.by_scope_name.entry(text).or_default().push(id);
        self.program.bindings.insert(name.span.start, id);
        Some(id)
    }

    fn lookup(&self, name: Ident) -> Checked<Res> {
        let text = name.span.text(self.src());
        if let Some(&local) = self.by_scope_name.get(text).and_then(|shadowed| shadowed.last()) {
            return Ok(Res::Local(local));
        }
        if let Some(&id) = self.by_name.get(text) {
            return Ok(Res::Fn(id));
        }
        if PRELUDE_VALUES.contains(&text) {
            return Err(Diagnostic::unsupported(
                name.span,
                format!("`{text}` from the prelude"),
            ));
        }
        Err(Diagnostic::invalid(
            name.span,
            format!("cannot find value `{text}` in this scope"),
        ))
    }

    // Blocks and statements.

    fn block(&mut self, id: BlockId) -> Checked<Infer> {
        self.block_hinted(id, None)
    }

    /// Checks a block whose value is being cast; see [`Self::expr_hinted`].
    fn block_hinted(&mut self, id: BlockId, hint: Option<IntTy>) -> Checked<Infer> {
        let block = self.ast().block(id);
        let scope_len = self.scope.len();
        for stmt in &block.stmts {
            let diverged_before = std::mem::replace(&mut self.diverges, false);
            self.stmt(stmt)?;
            self.diverges |= diverged_before;
        }
        let ty = match block.tail {
            Some(tail) => self.expr_hinted(tail, hint)?,
            None if self.diverges => NEVER,
            None => UNIT,
        };
        for name in self.scope.drain(scope_len..) {
            if let Some(shadowed) = self.by_scope_name.get_mut(name) {
                shadowed.pop();
            }
        }
        Ok(ty)
    }

    fn stmt(&mut self, stmt: &'a Stmt) -> Checked<()> {
        match stmt {
            Stmt::Let { pat, ty, init, span } => {
                let Some(init) = init else {
                    return Err(Diagnostic::unsupported(*span, "`let` without an initial value"));
                };
                let init_ty = self.expr(*init)?;
                let ty = match ty {
                    Some(annotation) => {
                        let annotated =
                            Infer::Known(resolve_ty(self.src(), &self.program.types_by_name, annotation)?);
                        self.coerce(init_ty, annotated, self.ast().expr(*init).span)?;
                        annotated
                    }
                    None => init_ty,
                };
                if self.resolve(ty) == NEVER {
                    // Deferred so that an error in the initializer, such as a bad cast, is
                    // reported in preference to this.
                    self.deferred.push(Deferred::NeverVariable { span: *span });
                }
                self.bind(*pat, ty);
            }
            Stmt::Semi(expr) => {
                self.expr(*expr)?;
            }
            Stmt::Expr(expr) => {
                let ty = self.expr(*expr)?;
                self.coerce(ty, UNIT, self.ast().expr(*expr).span)?;
            }
        }
        Ok(())
    }

    // Expressions.

    fn expr(&mut self, id: ExprId) -> Checked<Infer> {
        self.expr_hinted(id, None)
    }

    /// Checks an expression that is being cast to the integer type `hint`, if any.
    ///
    /// `rustc` lets the target of a cast decide the type of an integer literal it applies to
    /// directly: `300 as u8` is an out-of-range `u8` literal, not an `i32` that gets truncated.
    /// The hint reaches a literal through parentheses, unary operators and the final expression
    /// of a block, and nowhere else: in `(255 + 1) as u8` and in `if c { 256 } else { 0 } as u8`
    /// the literals are `i32`. Each of these was checked against `rustc`.
    fn expr_hinted(&mut self, id: ExprId, hint: Option<IntTy>) -> Checked<Infer> {
        // As in rustc, every expression starts with a clean slate and adds what it finds to
        // what was known before. Without this, the `{}` in `return 1; {}` would see the
        // `return`, take type `!`, and be accepted as the value of a function returning `i32`.
        let diverged_before = std::mem::replace(&mut self.diverges, false);
        let ty = self.expr_kind(id, hint)?;
        if self.resolve(ty) == NEVER {
            self.diverges = true;
        }
        self.types.insert(id, ty);
        self.diverges |= diverged_before;
        Ok(ty)
    }

    /// Checks a block that is an expression of its own to rustc though not a separate node in
    /// Grapsus's tree: the body of an `if`, `while` or `loop`.
    fn nested_block(&mut self, id: BlockId) -> Checked<Infer> {
        let diverged_before = std::mem::replace(&mut self.diverges, false);
        let ty = self.block(id)?;
        if self.resolve(ty) == NEVER {
            self.diverges = true;
        }
        self.diverges |= diverged_before;
        Ok(ty)
    }

    /// Checks an operand of an operator. `!` is not coerced there, so it needs its own answer:
    /// `!` has no arithmetic, which makes `(return) + 1` an error in `rustc`, but it does
    /// implement `Not` and the comparison traits, which Grapsus does not compile yet.
    fn operand(&mut self, id: ExprId, hint: Option<IntTy>, never_has_impl: bool) -> Checked<Infer> {
        let ty = self.expr_hinted(id, hint)?;
        if self.resolve(ty) == NEVER {
            let span = self.ast().expr(id).span;
            return Err(if never_has_impl {
                Diagnostic::unsupported(span, "an operator applied to an expression of type `!`")
            } else {
                Diagnostic::invalid(span, "this operator cannot be applied to type `!`")
            });
        }
        Ok(ty)
    }

    fn strip_parens(&self, mut id: ExprId) -> ExprId {
        while let ExprKind::Paren(inner) = self.ast().expr(id).kind {
            id = inner;
        }
        id
    }

    fn expr_kind(&mut self, id: ExprId, hint: Option<IntTy>) -> Checked<Infer> {
        let expr = self.ast().expr(id);
        let span = expr.span;
        match &expr.kind {
            ExprKind::Int(literal) => {
                let ty = match literal.suffix {
                    None => match hint {
                        Some(int) => Infer::Known(Ty::Int(int)),
                        None => self.fresh_int(),
                    },
                    Some(suffix) => {
                        let name = suffix.span.text(self.src());
                        match (IntTy::from_name(name), name) {
                            (Some(int), _) => Infer::Known(Ty::Int(int)),
                            (None, "i128" | "u128") => {
                                return Err(Diagnostic::unsupported(span, "128-bit integers"));
                            }
                            (None, "f16" | "f32" | "f64" | "f128") => {
                                return Err(Diagnostic::unsupported(span, "floating-point numbers"));
                            }
                            (None, _) => {
                                return Err(Diagnostic::invalid(
                                    suffix.span,
                                    format!("invalid suffix `{name}` for number literal"),
                                ));
                            }
                        }
                    }
                };
                self.deferred.push(Deferred::Literal { expr: id, ty });
                Ok(ty)
            }
            ExprKind::Bool(_) => Ok(BOOL),
            ExprKind::Unit => Ok(UNIT),
            ExprKind::Paren(inner) => self.expr_hinted(*inner, hint),
            ExprKind::Field(base, field) => {
                let base_ty = self.expr(*base)?;
                Ok(Infer::Known(self.field_ty(base_ty, *field)?))
            }
            ExprKind::StructLit(name, fields) => self.struct_literal(*name, fields, span),
            ExprKind::Name(name) => match self.lookup(*name)? {
                Res::Local(local) => {
                    self.program.names[id.0 as usize] = Some(Res::Local(local));
                    Ok(self.locals[local.0 as usize].2)
                }
                Res::Fn(_) => Err(Diagnostic::unsupported(span, "a function used as a value")),
            },
            ExprKind::Unary(op, inner) => {
                let ty = self.operand(*inner, hint, *op == UnOp::Not)?;
                match (op, self.resolve(ty)) {
                    (UnOp::Neg, Infer::Known(Ty::Int(_)) | Infer::IntVar(_)) => {
                        let literal = self.strip_parens(*inner);
                        if matches!(self.ast().expr(literal).kind, ExprKind::Int(_)) {
                            self.program.negated_literals.insert(literal);
                        }
                        self.deferred.push(Deferred::Negation { span, ty });
                        Ok(ty)
                    }
                    (UnOp::Not, Infer::Known(Ty::Int(_) | Ty::Bool) | Infer::IntVar(_)) => Ok(ty),
                    (UnOp::Neg, _) => Err(Diagnostic::invalid(
                        span,
                        format!("cannot apply unary operator `-` to type `{}`", self.describe(ty)),
                    )),
                    (UnOp::Not, _) => Err(Diagnostic::invalid(
                        span,
                        format!("cannot apply unary operator `!` to type `{}`", self.describe(ty)),
                    )),
                }
            }
            ExprKind::Binary(op, lhs, rhs) if op.is_lazy() => {
                let lhs_ty = self.expr(*lhs)?;
                self.coerce(lhs_ty, BOOL, self.ast().expr(*lhs).span)?;
                let diverged_after_lhs = self.diverges;
                let rhs_ty = self.expr(*rhs)?;
                self.coerce(rhs_ty, BOOL, self.ast().expr(*rhs).span)?;
                // The right side may not run, so it cannot make what follows unreachable.
                self.diverges = diverged_after_lhs;
                Ok(BOOL)
            }
            ExprKind::Binary(op, lhs, rhs) => {
                if op.is_comparison() {
                    // `!` can be compared with `!` and with nothing else.
                    let lhs_ty = self.expr(*lhs)?;
                    let rhs_ty = self.expr(*rhs)?;
                    match (self.resolve(lhs_ty) == NEVER, self.resolve(rhs_ty) == NEVER) {
                        (false, false) => {}
                        (true, true) => {
                            return Err(Diagnostic::unsupported(span, "comparing expressions of type `!`"));
                        }
                        _ => return Err(Diagnostic::invalid(span, "`!` can only be compared with `!`")),
                    }
                    return self.binary(*op, lhs_ty, rhs_ty, span, self.ast().expr(*rhs).span);
                }
                let lhs_ty = self.operand(*lhs, None, false)?;
                let rhs_ty = self.operand(*rhs, None, false)?;
                self.binary(*op, lhs_ty, rhs_ty, span, self.ast().expr(*rhs).span)
            }
            ExprKind::Assign(place, value) => {
                let place_ty = self.place(*place)?;
                let value_ty = self.expr(*value)?;
                self.coerce(value_ty, place_ty, self.ast().expr(*value).span)?;
                Ok(UNIT)
            }
            ExprKind::AssignOp(op, place, value) => {
                let place_ty = self.place(*place)?;
                let value_ty = self.operand(*value, None, false)?;
                self.binary(*op, place_ty, value_ty, span, self.ast().expr(*value).span)?;
                Ok(UNIT)
            }
            ExprKind::Cast(inner, ty) => {
                let to = resolve_ty(self.src(), &self.program.types_by_name, ty)?;
                let target = match to {
                    Ty::Int(int) => Some(int),
                    _ => None,
                };
                let from = self.expr_hinted(*inner, target)?;
                self.deferred.push(Deferred::Cast { span, from, to });
                Ok(Infer::Known(to))
            }
            ExprKind::Call(callee, args) => self.call(*callee, args, span),
            ExprKind::Block(block) => self.block_hinted(*block, hint),
            ExprKind::Unsafe(block) => {
                self.unsafe_depth += 1;
                let ty = self.block_hinted(*block, hint);
                self.unsafe_depth -= 1;
                ty
            }
            ExprKind::Variant(name, variant) => {
                Ok(Infer::Known(Ty::Enum(self.program.variant(*name, *variant)?)))
            }
            ExprKind::Match(value, arms) => {
                let input = self.expr(*value)?;
                let Infer::Known(Ty::Enum(index)) = self.resolve(input) else {
                    return Err(Diagnostic::unsupported(span, "matching values other than enums"));
                };
                let input_diverges = self.diverges;
                let mut all_diverge = true;
                let mut result = NEVER;
                let mut seen = HashSet::new();
                let mut wildcard = false;
                for arm in arms {
                    let site = self.ast().expr(arm.body).span;
                    if wildcard || seen.len() == self.program.variants(index).len() {
                        return Err(Diagnostic::unsupported(site, "unreachable match arms"));
                    }
                    if let Some((name, variant)) = arm.pattern {
                        if self.program.variant(name, variant)? != index {
                            return Err(Diagnostic::invalid(
                                name.span,
                                "pattern belongs to a different enum",
                            ));
                        }
                        if !seen.insert(variant.span.text(self.src())) {
                            return Err(Diagnostic::unsupported(variant.span, "repeated match patterns"));
                        }
                    } else {
                        wildcard = true;
                    }
                    self.diverges = false;
                    let branch = self.expr(arm.body)?;
                    all_diverge &= self.diverges;
                    if self.resolve(result) == NEVER {
                        result = branch;
                    } else if self.resolve(branch) != NEVER {
                        result = self.unify(result, branch, site)?;
                    }
                }
                if !wildcard && seen.len() != self.program.variants(index).len() {
                    return Err(Diagnostic::invalid(
                        span,
                        "non-exhaustive match: missing enum variant",
                    ));
                }
                self.diverges = input_diverges || all_diverge;
                Ok(result)
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let cond_ty = self.expr(*cond)?;
                self.coerce(cond_ty, BOOL, self.ast().expr(*cond).span)?;
                let cond_diverges = std::mem::replace(&mut self.diverges, false);
                let then_ty = self.nested_block(*then)?;
                let then_diverges = std::mem::replace(&mut self.diverges, false);
                let Some(otherwise) = otherwise else {
                    self.coerce(then_ty, UNIT, self.ast().block(*then).span)?;
                    self.diverges = cond_diverges;
                    return Ok(UNIT);
                };
                let else_ty = self.expr(*otherwise)?;
                self.diverges = cond_diverges | (then_diverges & self.diverges);
                if self.resolve(then_ty) == NEVER {
                    Ok(else_ty)
                } else if self.resolve(else_ty) == NEVER {
                    Ok(then_ty)
                } else {
                    self.unify(then_ty, else_ty, self.ast().expr(*otherwise).span)
                }
            }
            ExprKind::While { cond, body } => {
                self.loops.push(LoopCtx::WhileCondition);
                let cond_ty = self.expr(*cond)?;
                self.loops.pop();
                self.coerce(cond_ty, BOOL, self.ast().expr(*cond).span)?;
                self.loops.push(LoopCtx::While);
                let body_ty = self.nested_block(*body)?;
                self.loops.pop();
                self.coerce(body_ty, UNIT, self.ast().block(*body).span)?;
                // A `while` can always end, so nothing after it is unreachable because of it.
                self.diverges = false;
                Ok(UNIT)
            }
            ExprKind::Loop { body } => {
                self.loops.push(LoopCtx::Loop {
                    ty: None,
                    broken: false,
                });
                let body_ty = self.nested_block(*body)?;
                let Some(LoopCtx::Loop { ty, broken }) = self.loops.pop() else {
                    unreachable!()
                };
                self.coerce(body_ty, UNIT, self.ast().block(*body).span)?;
                if !broken {
                    return Ok(NEVER);
                }
                self.diverges = false;
                Ok(ty.unwrap_or(NEVER))
            }
            ExprKind::Break(value) => {
                let value_ty = match value {
                    Some(value) => Some((self.expr(*value)?, self.ast().expr(*value).span)),
                    None => None,
                };
                match self.loops.last() {
                    None => return Err(Diagnostic::invalid(span, "`break` outside of a loop")),
                    Some(LoopCtx::WhileCondition) => {
                        return Err(Diagnostic::invalid(
                            span,
                            "`break` in the condition of a `while` loop",
                        ));
                    }
                    Some(LoopCtx::While) => {
                        if value_ty.is_some() {
                            return Err(Diagnostic::invalid(
                                span,
                                "`break` with value from a `while` loop",
                            ));
                        }
                    }
                    Some(LoopCtx::Loop { ty: so_far, .. }) => {
                        let so_far = *so_far;
                        let (found, blame) = value_ty.unwrap_or((UNIT, span));
                        let agreed = if self.resolve(found) == NEVER {
                            so_far
                        } else {
                            match so_far {
                                Some(expected) => Some(self.unify(expected, found, blame)?),
                                None => Some(found),
                            }
                        };
                        let Some(LoopCtx::Loop { ty, broken }) = self.loops.last_mut() else {
                            unreachable!()
                        };
                        *ty = agreed;
                        *broken = true;
                    }
                }
                Ok(NEVER)
            }
            ExprKind::Continue => {
                match self.loops.last() {
                    None => return Err(Diagnostic::invalid(span, "`continue` outside of a loop")),
                    Some(LoopCtx::WhileCondition) => {
                        return Err(Diagnostic::invalid(
                            span,
                            "`continue` in the condition of a `while` loop",
                        ));
                    }
                    Some(_) => {}
                }
                Ok(NEVER)
            }
            ExprKind::Return(value) => {
                let ret = Infer::Known(self.ret());
                match value {
                    Some(value) => {
                        let ty = self.expr(*value)?;
                        self.coerce(ty, ret, self.ast().expr(*value).span)?;
                    }
                    None => {
                        if ret != UNIT {
                            return Err(Diagnostic::invalid(
                                span,
                                "`return;` in a function whose return type is not `()`",
                            ));
                        }
                    }
                }
                Ok(NEVER)
            }
        }
    }

    /// The type of `field` on a value of type `base`.
    fn field_ty(&self, base: Infer, field: Ident) -> Checked<Ty> {
        let name = field.span.text(self.src());
        let no_field = || {
            Diagnostic::invalid(
                field.span,
                format!("no field `{name}` on type `{}`", self.describe(base)),
            )
        };
        match self.resolve(base) {
            Infer::Known(Ty::Struct(id)) => self.program.structs[id.0 as usize]
                .fields
                .iter()
                .find(|(declared, _)| declared.span.text(self.src()) == name)
                .map(|(_, ty)| *ty)
                .ok_or_else(no_field),
            Infer::Known(Ty::Int(_) | Ty::Bool) | Infer::IntVar(_) => Err(Diagnostic::invalid(
                field.span,
                format!(
                    "`{}` is a primitive type and therefore doesn't have fields",
                    self.describe(base)
                ),
            )),
            Infer::Known(Ty::Unit | Ty::Never | Ty::Enum(_)) => Err(no_field()),
        }
    }

    fn struct_literal(&mut self, name: Ident, fields: &'a [FieldInit], span: Span) -> Checked<Infer> {
        let text = name.span.text(self.src());
        let Some(&Ty::Struct(id)) = self.program.types_by_name.get(text) else {
            return Err(Diagnostic::invalid(
                name.span,
                format!("cannot find struct, variant or union type `{text}` in this scope"),
            ));
        };
        let mut given = HashSet::new();
        // Each value is checked in the order written, which is the order it runs in.
        for field in fields {
            let field_name = field.name.span.text(self.src());
            let declared = self.program.structs[id.0 as usize]
                .fields
                .iter()
                .find(|(declared, _)| declared.span.text(self.src()) == field_name)
                .map(|(_, ty)| *ty);
            let Some(ty) = declared else {
                return Err(Diagnostic::invalid(
                    field.name.span,
                    format!("struct `{text}` has no field named `{field_name}`"),
                ));
            };
            if !given.insert(field_name) {
                return Err(Diagnostic::invalid(
                    field.name.span,
                    format!("field `{field_name}` specified more than once"),
                ));
            }
            let value = self.expr(field.value)?;
            self.coerce(value, Infer::Known(ty), self.ast().expr(field.value).span)?;
        }
        let missing = self.program.structs[id.0 as usize]
            .fields
            .iter()
            .find(|(declared, _)| !given.contains(declared.span.text(self.src())));
        if let Some((declared, _)) = missing {
            return Err(Diagnostic::invalid(
                span,
                format!(
                    "missing field `{}` in initializer of `{text}`",
                    declared.span.text(self.src())
                ),
            ));
        }
        Ok(Infer::Known(Ty::Struct(id)))
    }

    /// Checks the left side of an assignment: a variable, or a field of one, however deep.
    fn place(&mut self, id: ExprId) -> Checked<Infer> {
        let target = self.strip_parens(id);
        let expr = self.ast().expr(target);
        let invalid = || Diagnostic::invalid(expr.span, "invalid left-hand side of assignment");
        let ty = match expr.kind {
            ExprKind::Name(name) => {
                let Res::Local(local) = self.lookup(name)? else {
                    return Err(invalid());
                };
                self.program.names[target.0 as usize] = Some(Res::Local(local));
                self.locals[local.0 as usize].2
            }
            ExprKind::Field(base, field) => {
                let root = self.strip_parens(base);
                if !matches!(
                    self.ast().expr(root).kind,
                    ExprKind::Name(_) | ExprKind::Field(..)
                ) {
                    return Err(Diagnostic::unsupported(
                        expr.span,
                        "assigning to a field of a temporary value",
                    ));
                }
                let base_ty = self.place(base)?;
                Infer::Known(self.field_ty(base_ty, field)?)
            }
            _ => return Err(invalid()),
        };
        let mut wrapper = id;
        loop {
            self.types.insert(wrapper, ty);
            match self.ast().expr(wrapper).kind {
                ExprKind::Paren(inner) => wrapper = inner,
                _ => break,
            }
        }
        Ok(ty)
    }

    /// Types `lhs op rhs` for the operators that always evaluate both sides.
    fn binary(&mut self, op: BinOp, lhs: Infer, rhs: Infer, span: Span, rhs_span: Span) -> Checked<Infer> {
        let is_int =
            |checker: &Self, ty| matches!(checker.resolve(ty), Infer::Known(Ty::Int(_)) | Infer::IntVar(_));
        let cannot = |checker: &Self| {
            Diagnostic::invalid(
                span,
                format!(
                    "binary operation `{}` cannot be applied to types `{}` and `{}`",
                    op.symbol(),
                    checker.describe(lhs),
                    checker.describe(rhs)
                ),
            )
        };
        if op.is_shift() {
            // The amount may be any integer type, independent of what is shifted.
            if !is_int(self, lhs) || !is_int(self, rhs) {
                return Err(cannot(self));
            }
            return Ok(lhs);
        }
        let either_unit = self.resolve(lhs) == UNIT || self.resolve(rhs) == UNIT;
        if op.is_comparison() && either_unit {
            if self.resolve(lhs) == self.resolve(rhs) {
                return Err(Diagnostic::unsupported(span, "comparing values of type `()`"));
            }
            return Err(self.mismatch(lhs, rhs, rhs_span));
        }
        let is_aggregate =
            |checker: &Self, ty| matches!(checker.resolve(ty), Infer::Known(Ty::Struct(_) | Ty::Enum(_)));
        if is_aggregate(self, lhs) || is_aggregate(self, rhs) {
            return Err(cannot(self));
        }
        let ty = self.unify(lhs, rhs, rhs_span)?;
        let is_bool = self.resolve(ty) == BOOL;
        if op.is_comparison() {
            return Ok(BOOL);
        }
        let allows_bool = matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
        if is_int(self, ty) || (is_bool && allows_bool) {
            Ok(ty)
        } else {
            Err(cannot(self))
        }
    }

    fn call(&mut self, callee: ExprId, args: &'a [ExprId], span: Span) -> Checked<Infer> {
        let callee_expr = self.ast().expr(callee);
        let ExprKind::Name(name) = callee_expr.kind else {
            return Err(Diagnostic::unsupported(
                callee_expr.span,
                "calling anything but a function by its name",
            ));
        };
        let id = match self.lookup(name)? {
            Res::Fn(id) => id,
            Res::Local(local) => {
                let ty = self.locals[local.0 as usize].2;
                return Err(Diagnostic::invalid(
                    callee_expr.span,
                    format!("expected function, found `{}`", self.describe(ty)),
                ));
            }
        };
        self.program.names[callee.0 as usize] = Some(Res::Fn(id));
        self.types.insert(callee, UNIT);

        let def = &self.program.fns[id.0 as usize];
        if matches!(
            def.kind,
            FnKind::Local {
                role: Role::PanicHandler,
                ..
            }
        ) {
            return Err(Diagnostic::unsupported(
                span,
                "calling the panic handler directly",
            ));
        }
        if matches!(def.kind, FnKind::Foreign { safe: false }) && self.unsafe_depth == 0 {
            return Err(Diagnostic::invalid(
                span,
                format!(
                    "call to unsafe function `{}` is unsafe and requires unsafe block",
                    name.span.text(self.src())
                ),
            ));
        }
        let (params, ret) = (def.params.clone(), def.ret);
        if params.len() != args.len() {
            return Err(Diagnostic::invalid(
                span,
                format!(
                    "this function takes {} arguments but {} were supplied",
                    params.len(),
                    args.len()
                ),
            ));
        }
        for (&arg, param) in args.iter().zip(params) {
            let ty = self.expr(arg)?;
            self.coerce(ty, Infer::Known(param), self.ast().expr(arg).span)?;
        }
        Ok(Infer::Known(ret))
    }
}
