//! The `grapsus` command.
//!
//! Today it can check a program written in the small subset Grapsus understands. It cannot
//! produce an executable yet; see the README for where the work stands.

use std::process::ExitCode;

use grapsus_syntax::diagnostic::Reason;

const USAGE: &str = "\
usage: grapsus check --edition 2024 <file.rs>
       grapsus --version

`check` parses and type-checks one file. Exit status: 0 the program is accepted, 1 it breaks a
rule of Rust, 3 it uses something Grapsus does not support yet, 2 the command line is wrong.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version" | "-V"] => {
            println!("grapsus {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["check", "--edition", edition, path] | ["check", path, "--edition", edition] => check(edition, path),
        ["check", _] => usage_error("pass `--edition 2024`: Grapsus does not assume an edition"),
        _ => usage_error("unrecognized arguments"),
    }
}

fn usage_error(problem: &str) -> ExitCode {
    eprintln!("grapsus: {problem}\n\n{USAGE}");
    ExitCode::from(2)
}

fn check(edition: &str, path: &str) -> ExitCode {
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
    let result =
        grapsus_syntax::parser::parse(&src).and_then(|ast| grapsus_sema::check(&src, &ast).map(drop));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(diagnostic) => {
            eprintln!("{}", diagnostic.render(path, &src));
            match diagnostic.reason {
                Reason::Invalid => ExitCode::from(1),
                Reason::Unsupported => ExitCode::from(3),
            }
        }
    }
}
