//! Shared project command adapter for the compiler driver and mzizi-cli.

use std::{io::Write, process::ExitCode};

/// In-repo driver for project-aware check/build/run while the new
/// diagnostic family awaits its registered protocol. No guessed NDJSON codes.
pub fn project_command(
    command: &str,
    path: &str,
    out: Option<&str>,
    agent: bool,
    release: bool,
) -> ExitCode {
    use crate::{
        project::{FileKind, inspect_path},
        run::{RunError, build, cache_dir, lower_project, write},
    };
    if agent {
        eprintln!(
            "mz: project --agent requires the registered Tier 2 diagnostic protocol; use human check for this draft"
        );
        return ExitCode::from(2);
    }
    if !matches!(command, "check" | "build" | "run") {
        eprintln!("mz: project `{command}` is not supported yet; use check, build or run");
        return ExitCode::from(2);
    }
    let inspection = match inspect_path(std::path::Path::new(path)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("mz: cannot read project {path}: {e}");
            return ExitCode::from(2);
        }
    };
    let run = command == "run";
    let mut stream: Box<dyn Write> = if run {
        Box::new(std::io::stderr())
    } else {
        Box::new(std::io::stdout())
    };
    for issue in &inspection.issues {
        let span = issue.span();
        let kind = if issue.is_error() { "error" } else { "warning" };
        if let Some(code) = issue.code() {
            let _ = writeln!(
                stream,
                "{}:{}:{}: {kind} [{code}] {}",
                issue.file(),
                span.start_line,
                span.start_col,
                issue.message()
            );
        } else {
            let _ = writeln!(
                stream,
                "{}:{}:{}: {kind} {}",
                issue.file(),
                span.start_line,
                span.start_col,
                issue.message()
            );
        }
        if let Some(fix) = issue.fix() {
            let _ = writeln!(stream, "    fix ({:?}): {:?}", fix.confidence, fix.replace);
        }
    }
    if !inspection.is_clean() {
        let errors = inspection.issues.iter().filter(|i| i.is_error()).count();
        let _ = writeln!(stream, "mz: {errors} project errors; no build or run");
        return ExitCode::from(if run { 3 } else { 1 });
    }
    if command == "check" {
        let _ = writeln!(
            stream,
            "mz: checked {} project files, 0 errors",
            inspection.parsed.files.len()
        );
        return ExitCode::SUCCESS;
    }
    let Some(entry) = inspection.parsed.files.first() else {
        eprintln!("mz: project has no entry");
        return ExitCode::from(2);
    };
    if entry.kind != FileKind::Program {
        eprintln!("mz: a module is not an executable program; use its importing entry");
        return ExitCode::from(if run { 3 } else { 1 });
    }
    let package = match lower_project(&inspection.project) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("mz: project lowering refused: {e:?}");
            return ExitCode::from(if run { 3 } else { 1 });
        }
    };
    if command == "build" {
        let Some(dir) = out.map(std::path::Path::new) else {
            return ExitCode::from(2);
        };
        if let Err(e) = write(&package, dir) {
            eprintln!("mz: {e}");
            return ExitCode::from(2);
        }
        println!(
            "mz: built project `{}` into {} ({} source files)",
            package.name,
            dir.display(),
            inspection.parsed.files.len()
        );
        return ExitCode::SUCCESS;
    }
    let binary = match cache_dir(&package, std::path::Path::new(path))
        .map(|dir| dir.join("project"))
        .and_then(|dir| write(&package, &dir).map(|()| dir))
        .and_then(|dir| build(&package, &dir, release))
    {
        Ok(binary) => binary,
        Err(e @ RunError::Build(_)) => {
            eprintln!(
                "{}:1:1: error [MZ0990] checked project's Rust did not compile — a bug in mz: {e}",
                entry.file
            );
            return ExitCode::from(3);
        }
        Err(e) => {
            eprintln!("mz: {e}");
            return ExitCode::from(2);
        }
    };
    match std::process::Command::new(&binary).status() {
        Ok(status) => ExitCode::from(exit_byte(status)),
        Err(e) => {
            eprintln!("mz: cannot run {}: {e}", binary.display());
            ExitCode::from(2)
        }
    }
}

/// A child's exit status as one byte: its code, or 128 plus the signal that ended it.
fn exit_byte(status: std::process::ExitStatus) -> u8 {
    if let Some(code) = status.code() {
        return u8::try_from(code & 0xff).unwrap_or(1);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(sig) = status.signal() {
            return u8::try_from((128 + sig) & 0xff).unwrap_or(1);
        }
    }
    1
}
