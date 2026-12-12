//! The `grapsus` command. There is no compiler here yet; see `docs/goals.md`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let version = env!("CARGO_PKG_VERSION");
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!("grapsus {version}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("grapsus {version}: not implemented yet. It cannot compile Rust code.");
            ExitCode::from(2)
        }
    }
}
