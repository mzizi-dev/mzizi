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
/// (RFC-0017 §10), with what it imports, as a Rust library crate. For a folder, every component
/// in it, as one (§11.1).
pub fn library_command(path: &str, out: &str) -> ExitCode {
    if std::path::Path::new(path).is_dir() {
        return folder_command(path, out);
    }
    on_project("build", path, Some(out), false, false, true)
}

/// Every component of one folder as one library. A `program` and a `module` there are not
/// components: a module is in the library where a component imports it.
fn folder_command(path: &str, out: &str) -> ExitCode {
    use crate::project::{inspect_path, is_component};
    use crate::run::{lower_folder, write};
    let root = std::path::Path::new(path);
    let Some(name) = (root.canonicalize().ok()).and_then(|p| library_name(&p)) else {
        eprintln!("mz: a library has its folder's name, and `{path}` has no letter to begin one");
        return ExitCode::from(2);
    };
    let mut files: Vec<std::path::PathBuf> = match std::fs::read_dir(root) {
        Ok(entries) => (entries.flatten().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "mz"))
            .collect(),
        Err(e) => {
            eprintln!("mz: cannot read {path}: {e}");
            return ExitCode::from(2);
        }
    };
    files.sort();
    let mut inspections = Vec::new();
    let mut said = std::collections::BTreeSet::new();
    let (mut errors, mut refused) = (0, 0);
    for file in files {
        match std::fs::read_to_string(&file) {
            Ok(source) if is_component(&source) => {}
            Ok(_) => continue,
            Err(e) => {
                eprintln!("mz: cannot read {}: {e}", file.display());
                return ExitCode::from(2);
            }
        }
        let inspection = match inspect_path(&file) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mz: cannot read {}: {e}", file.display());
                return ExitCode::from(2);
            }
        };
        // What several components import is checked with each, and said once.
        for issue in &inspection.issues {
            let words = in_words(&issue.diagnostic());
            if said.insert(words.clone()) {
                print!("{words}");
                errors += usize::from(issue.is_error());
            }
        }
        if let Some((file, r)) = &inspection.refused {
            let words = format!(
                "{file}:{}:{}: {}",
                r.span.start_line, r.span.start_col, r.say
            );
            if said.insert(words.clone()) {
                eprintln!("{words}");
                refused += 1;
            }
        }
        inspections.push(inspection);
    }
    if errors > 0 {
        println!("mz: {errors} project errors; no build or run");
        return ExitCode::from(1);
    }
    if refused > 0 {
        eprintln!("mz: {refused} of the components check and do not lower yet; nothing built");
        return ExitCode::from(1);
    }
    if inspections.is_empty() {
        eprintln!("mz: there is no component in {path}");
        return ExitCode::from(2);
    }
    let projects: Vec<_> = inspections.iter().map(|i| &i.project).collect();
    let package = match lower_folder(&projects, &name) {
        Ok(p) => p,
        Err(crate::run::ProjectLowerError::TwoCalled(name)) => {
            eprintln!("mz: two files in {path} are `{name}`, and a library has one of each name");
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("mz: project lowering refused: {e:?}");
            return ExitCode::from(1);
        }
    };
    if let Err(e) = write(&package, std::path::Path::new(out)) {
        eprintln!("mz: {e}");
        return ExitCode::from(2);
    }
    println!(
        "mz: built {} components of `{name}` into {out}",
        projects.len()
    );
    ExitCode::SUCCESS
}

/// The name of a folder's library: the folder's, as Rust and Cargo can have it.
fn library_name(folder: &std::path::Path) -> Option<String> {
    let name: String = (folder.file_name()?.to_str()?.chars())
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '_',
        })
        .collect();
    let name = name.trim_matches('_').to_string();
    name.starts_with(|c: char| c.is_ascii_lowercase())
        .then_some(name)
}

/// A diagnostic as a person reads it, with its fix on a line of its own.
fn in_words(d: &crate::diagnostic::Diagnostic) -> String {
    let kind = if d.severity == crate::diagnostic::Severity::Error {
        "error"
    } else {
        "warning"
    };
    let mut out = format!(
        "{}:{}:{}: {kind} [{}] {}\n",
        d.file, d.span.start_line, d.span.start_col, d.code, d.say
    );
    if let Some(fix) = &d.fix {
        out.push_str(&format!(
            "    fix ({:?}): {:?}\n",
            fix.confidence, fix.replace
        ));
    }
    out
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
        let _ = write!(stream, "{}", in_words(d));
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
