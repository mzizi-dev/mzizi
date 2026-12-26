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
    if agent && command != "check" {
        eprintln!("mz: project --agent is currently supported for check only");
        return ExitCode::from(2);
    }
    let started = std::time::Instant::now();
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
    if agent {
        let diagnostics: Vec<_> = inspection
            .issues
            .iter()
            .map(|issue| issue.diagnostic())
            .collect();
        let errors = diagnostics
            .iter()
            .filter(|d| d.severity == crate::diagnostic::Severity::Error)
            .count();
        let warnings = diagnostics.len() - errors;
        let exact = diagnostics
            .iter()
            .filter(|d| {
                d.fix
                    .as_ref()
                    .is_some_and(|f| f.confidence == crate::diagnostic::Confidence::Exact)
            })
            .count();
        for d in diagnostics {
            println!("{}", d.to_ndjson());
        }
        print!(
            "{}",
            crate::diagnostic::summary_ndjson(
                Some(inspection.parsed.files.len()),
                errors,
                warnings,
                exact,
                None,
                None,
                started.elapsed().as_millis()
            )
        );
        return ExitCode::from(if inspection.is_clean() { 0 } else { 1 });
    }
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
        eprintln!(
            "{}:1:1: error [MZ1007] a module is not an executable program; use its importing entry",
            entry.file
        );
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
            let origin = crate::run::project_error_origin(&package, &e.to_string());
            let nominated = origin.unwrap_or_else(|| (entry.file.clone(), 1, 1));
            let excerpt = inspection
                .project
                .files
                .iter()
                .find(|f| f.file == nominated.0)
                .and_then(|f| f.source.lines().nth(nominated.1.saturating_sub(1) as usize))
                .unwrap_or("")
                .trim();
            eprintln!(
                "{}:{}:{}: error [MZ0990] checked project's Rust did not compile — a bug in mz: {e} ({excerpt})",
                nominated.0, nominated.1, nominated.2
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
