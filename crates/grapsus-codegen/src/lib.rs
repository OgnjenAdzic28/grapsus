//! Turns the intermediate form into machine code, one statement at a time, with no optimizer.
//!
//! One target so far: `aarch64-apple-darwin`. [`compile`] produces the bytes of a Mach-O object
//! file for the system linker.

mod arm64;
mod macho;
mod slots;

pub use arm64::TooLarge;

/// Compiles a program to a Mach-O object file for arm64 macOS.
pub fn compile(program: &grapsus_ir::Program) -> Result<Vec<u8>, TooLarge> {
    let code = arm64::generate(program)?;
    Ok(macho::object_file(&code))
}
