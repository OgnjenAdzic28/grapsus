//! The `grapsus` command.
//!
//! Today it compiles programs written in the small subset Grapsus understands; see the README
//! for what that is and for where the work stands.

use std::path::Path;
use std::process::{Command, ExitCode};

use grapsus_syntax::diagnostic::Reason;

const USAGE: &str = "\
usage: grapsus build --edition 2024 <file.rs> -o <output>
       grapsus check --edition 2024 <file.rs>
       grapsus --version

`build` compiles one file to an executable for arm64 macOS. `check` stops after type checking.
Both build as a development build: arithmetic is checked for overflow, and a panic aborts.

Exit status: 0 success, 1 the program breaks a rule of Rust, 3 it uses something Grapsus does not
support yet, 2 the command could not run (bad arguments, unreadable file, linker failure).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version" | "-V"] => {
            println!("grapsus {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["check", "--edition", edition, path] => run(edition, path, None),
        ["build", "--edition", edition, path, "-o", output] => run(edition, path, Some(output)),
        ["check" | "build", ..] => usage_error("expected the arguments in the order shown"),
        _ => usage_error("unrecognized arguments"),
    }
}

fn usage_error(problem: &str) -> ExitCode {
    eprintln!("grapsus: {problem}\n\n{USAGE}");
    ExitCode::from(2)
}

fn run(edition: &str, path: &str, output: Option<&str>) -> ExitCode {
    if edition != "2024" {
        eprintln!("grapsus: not supported yet: edition {edition}. Only edition 2024 is.");
        return ExitCode::from(3);
    }
    let src = match std::fs::read_to_string(path) {
        Ok(src) => src,
        Err(error) => {
            eprintln!("grapsus: cannot read {path}: {error}");
            return ExitCode::from(2);
        }
    };
    let object = match grapsus::compile(&src) {
        Ok(object) => object,
        Err(diagnostic) => {
            eprintln!("{}", diagnostic.render(path, &src));
            return match diagnostic.reason {
                Reason::Invalid => ExitCode::from(1),
                Reason::Unsupported => ExitCode::from(3),
            };
        }
    };
    match output {
        None => ExitCode::SUCCESS,
        Some(output) => match link(&object, Path::new(output)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("grapsus: {problem}");
                ExitCode::from(2)
            }
        },
    }
}

/// Hands the object file to the system linker, which adds the C library and signs the result.
fn link(object: &[u8], output: &Path) -> Result<(), String> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err("linking is only supported on arm64 macOS, the one target so far".to_string());
    }
    let object_path = output.with_extension("grapsus.o");
    std::fs::write(&object_path, object)
        .map_err(|error| format!("cannot write {}: {error}", object_path.display()))?;
    let result = Command::new("cc")
        .arg(&object_path)
        .arg("-o")
        .arg(output)
        .output();
    let _ = std::fs::remove_file(&object_path);
    let result = result.map_err(|error| format!("cannot run the linker `cc`: {error}"))?;
    if !result.status.success() {
        return Err(format!(
            "the linker failed:\n{}",
            String::from_utf8_lossy(&result.stderr).trim_end()
        ));
    }
    Ok(())
}
