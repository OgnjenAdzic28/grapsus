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
    if let ["--version" | "-V"] = args.as_slice() {
        println!("grapsus {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let Some((&command @ ("build" | "check"), rest)) = args.split_first() else {
        return usage_error("expected `build`, `check` or `--version`");
    };

    // The options may come in any order around the one file.
    let (mut edition, mut output, mut path) = (None, None, None);
    let mut rest = rest.iter();
    while let Some(&arg) = rest.next() {
        let slot = match arg {
            "--edition" => &mut edition,
            "-o" => &mut output,
            _ if arg.starts_with('-') => return usage_error(&format!("unknown option `{arg}`")),
            _ => {
                if path.replace(arg).is_some() {
                    return usage_error("expected one source file");
                }
                continue;
            }
        };
        let Some(&value) = rest.next() else {
            return usage_error(&format!("`{arg}` needs a value"));
        };
        if slot.replace(value).is_some() {
            return usage_error(&format!("`{arg}` was given twice"));
        }
    }
    let Some(path) = path else {
        return usage_error("expected a source file");
    };
    let Some(edition) = edition else {
        return usage_error("pass `--edition 2024`: Grapsus does not assume an edition");
    };
    match (command, output) {
        ("build", None) => usage_error("`build` needs `-o <output>`"),
        ("check", Some(_)) => usage_error("`check` produces no output file"),
        (_, output) => run(edition, path, output),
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
    if let Some(output) = output
        && same_file(Path::new(path), Path::new(output))
    {
        eprintln!("grapsus: the output {output} is the input file, which would be overwritten");
        return ExitCode::from(2);
    }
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

/// Whether two paths name the same file, through links and different spellings. A path that
/// does not exist yet is not the same as anything.
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Hands the object file to the system linker, which adds the C library and signs the result.
fn link(object: &[u8], output: &Path) -> Result<(), String> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err("linking is only supported on arm64 macOS, the one target so far".to_string());
    }
    // The object file goes next to the output under a name of its own, and is created only
    // if nothing is there: an existing file is never overwritten and a link is never followed.
    let unique = format!(
        "grapsus-{}-{}.o",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    );
    let object_path = output.with_extension(unique);
    let cannot_write = |error: std::io::Error| format!("cannot write {}: {error}", object_path.display());
    // If this fails, the file at that path is not ours and stays as it is.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&object_path)
        .map_err(cannot_write)?;
    if let Err(error) = std::io::Write::write_all(&mut file, object) {
        let _ = std::fs::remove_file(&object_path);
        return Err(cannot_write(error));
    }
    drop(file);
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
