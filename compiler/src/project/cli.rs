//! Shared project command adapter for the compiler driver and mzizi-cli.

use std::{io::Write, process::ExitCode};

/// Project-aware check, build and run. `--agent` works with check only.
pub fn project_command(
    command: &str,
    path: &str,
    out: Option<&str>,
    agent: bool,
    release: bool,
) -> ExitCode {
    on_project(command, path, out, agent, release, false)
}

/// `mz build <file.mz> --out <dir> --lib`: a module (RFC-0014 §6.7) or a component
/// (RFC-0017 §10), with what it imports, as a Rust library crate.
pub fn library_command(path: &str, out: &str) -> ExitCode {
    on_project("build", path, Some(out), false, false, true)
}

fn on_project(
    command: &str,
    path: &str,
    out: Option<&str>,
    agent: bool,
    release: bool,
    lib: bool,
) -> ExitCode {
    use crate::{
        project::{FileKind, inspect_path},
        run::{RunError, build, cache_dir, lower_library, lower_project, write},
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
    // Render both interfaces from the same protocol diagnostics. Some typed
    // project issues synthesize a repair only when converted to a Diagnostic.
    let diagnostics: Vec<_> = inspection
        .issues
        .iter()
        .map(|issue| issue.diagnostic())
        .collect();
    if agent {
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
    for d in &diagnostics {
        let kind = if d.severity == crate::diagnostic::Severity::Error {
            "error"
        } else {
            "warning"
        };
        let _ = writeln!(
            stream,
            "{}:{}:{}: {kind} [{}] {}",
            d.file, d.span.start_line, d.span.start_col, d.code, d.say
        );
        if let Some(fix) = &d.fix {
            let _ = writeln!(stream, "    fix ({:?}): {:?}", fix.confidence, fix.replace);
        }
    }
    if !inspection.is_clean() {
        let errors = inspection.issues.iter().filter(|i| i.is_error()).count();
        let _ = writeln!(stream, "mz: {errors} project errors; no build or run");
        return ExitCode::from(if run { 3 } else { 1 });
    }
    if let (Some((file, refused)), "build") = (&inspection.refused, command) {
        eprintln!(
            "{file}:{}:{}: {}",
            refused.span.start_line, refused.span.start_col, refused.say
        );
        eprintln!("mz: the component checks and does not lower yet; nothing built");
        return ExitCode::from(1);
    }
    if let (Some((file, refused)), "check") = (&inspection.refused, command) {
        let _ = writeln!(
            stream,
            "mz: 0 errors; it does not lower yet, {file}:{}:{}: {}",
            refused.span.start_line, refused.span.start_col, refused.say
        );
        return ExitCode::SUCCESS;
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
    if lib && entry.kind != FileKind::Module {
        eprintln!(
            "{}:1:1: error [MZ1007] a program is not a library; `--lib` takes a `module` file",
            entry.file
        );
        return ExitCode::from(1);
    }
    if !lib && entry.kind != FileKind::Program {
        eprintln!(
            "{}:1:1: error [MZ1007] a module is not an executable program; use its importing entry, or `mz build --lib` for a library that Rust calls",
            entry.file
        );
        return ExitCode::from(if run { 3 } else { 1 });
    }
    let lowered = if lib {
        lower_library(&inspection.project)
    } else {
        lower_project(&inspection.project)
    };
    let package = match lowered {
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
            "mz: built {} `{}` into {} ({} source files)",
            match (!inspection.project.components.is_empty(), lib) {
                (true, _) => "component",
                (false, true) => "library",
                (false, false) => "project",
            },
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
