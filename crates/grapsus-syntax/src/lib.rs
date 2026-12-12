//! Grapsus's view of Rust source text: the lexer, the syntax tree and the parser that builds it.

pub mod ast;
pub mod diagnostic;
pub mod lexer;
pub mod parser;

/// Runs `work` on a thread with a stack large enough for the deepest program the parser lets
/// through.
///
/// The parser and the checker walk the syntax tree recursively. The parser bounds how deep the
/// tree can be, and this gives that bound room: the stack a caller happens to have (2 MiB on a
/// test thread) is not enough for it in an unoptimized build. Memory for the stack is only
/// used as far as the recursion actually reaches.
pub fn on_deep_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    const STACK_BYTES: usize = 256 * 1024 * 1024;
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .expect("the operating system should be able to start a thread");
        match worker.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}
