//! The Grapsus compiler as a library: source text in, object file out. The `grapsus` command
//! is a thin wrapper around [`compile`].

use grapsus_syntax::diagnostic::{Diagnostic, Span};

/// Compiles an edition 2024 program to a Mach-O object file for arm64 macOS.
///
/// `grapsus check` runs all of this too and throws the object away, because one rule (assigning
/// to a variable that is not `mut`) is only judged once the control-flow graph exists.
pub fn compile(src: &str) -> Result<Vec<u8>, Diagnostic> {
    let ast = grapsus_syntax::parser::parse(src)?;
    let checked = grapsus_sema::check(src, &ast)?;
    let program = grapsus_ir::lower(&checked)?;
    grapsus_codegen::compile(&program).map_err(|too_large| {
        let span = checked
            .fns
            .iter()
            .find(|def| def.name.span.text(src) == too_large.function)
            .map_or(Span::new(0, 0), |def| def.name.span);
        Diagnostic::unsupported(span, "a function with this many values in it")
    })
}
