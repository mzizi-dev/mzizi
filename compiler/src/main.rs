//! `mz` — the check loop's entry point.
//!
//! ```text
//! mz check <file.mz>            human-readable diagnostics
//! mz check --agent <file.mz>    NDJSON, one diagnostic per line + a summary line
//! mz check [--agent] <dir>      every .mz file under <dir>, one summary at the end
//! mz fix <file.mz>              apply every `exact` fix in place, then check again
//! mz contract <file.mz>         evaluate the `contract` block (RFC-0006); also on a <dir>
//! mz outline <file.mz>          the interface only, as valid Mzizi (RFC-0003 §4)
//! mz hash <file.mz>             the root hash and the stored node count
//! mz ir <file.mz>               every node with its hash and structural path
//! mz build <file.mz> --out <dir> lower a service to an axum package (RFC-0011 §8), or a
//!                               program to a dependency-free Rust package (RFC-0013 §14)
//! mz build <file.mz> --out <dir> --lib  lower a module (RFC-0014 §6.7) or a component
//!                               (RFC-0017 §10), and what it imports, to a library crate
//!                               that Rust calls
//! mz run [--release] <file.mz>  check, lower, build and run a program (RFC-0013 §13)
//! mz harness version            the protocol and language versions (RFC-0012 §5)
//! mz harness definition [--agent]  every language-harness entry, as JSON
//! mz harness entry <name>       one entry, as JSON
//! ```
//!
//! The commands that take a file are the ones registered in the language harness
//! ([`mzizi_lang_compiler::harness::COMMANDS`]): `mz` dispatches on that table.
//!
//! Exit status is 0 when there are no errors (warnings do not fail), 1 when there are, and
//! 2 for a usage or I/O problem — so the loop can branch on status without parsing output.
//! `mz run` is the exception, because 1 belongs to the program it runs (RFC-0013 §13.1): it
//! exits with the program's own status (0, or 101 for a trap, or 141 for a closed standard
//! output), 2 for a usage problem, and 3 when the program did not compile.
//! `mz contract` keeps that contract: a failed assertion exits 1, exactly as a compile
//! error does, which is what lets a benchmark harness branch on status alone.
//!
//! `check` and `contract` are separate subcommands rather than one pass, because CHARTER.md
//! §6 measures two different things and says so: "a syntax/compile error is not itself a
//! defect for this metric… the defect rate measures what gets _past_ the compiler wrong".
//! One exit code covering both would make the Phase 0 defect metric unreadable. RFC-0001
//! §1.6's "`mz check` runs them as part of the loop" is narrowed by RFC-0006 §7 for that
//! reason.

#![forbid(unsafe_code)]

use std::io::Write;
use std::process::ExitCode;
use std::time::Instant;

use mzizi_lang_compiler::diagnostic::Severity;
use mzizi_lang_compiler::harness;
use mzizi_lang_compiler::ir::{Store, lower, paths};
use mzizi_lang_compiler::outline::outline;
use mzizi_lang_compiler::parse::Program;
use mzizi_lang_compiler::project;
use mzizi_lang_compiler::{
    apply_exact_fixes, check, check_contract, check_program, check_with_ast,
};

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("harness") {
        return harness(&args[1..]);
    }
    let agent = args.iter().any(|a| a == "--agent");
    let release = args.iter().any(|a| a == "--release");
    let lib = args.iter().any(|a| a == "--lib");
    // `--out <dir>` is `mz build`'s only option with a value.
    let out = match args.iter().position(|a| a == "--out") {
        Some(i) if i + 1 < args.len() => {
            let dir = args.remove(i + 1);
            args.remove(i);
            Some(dir)
        }
        Some(_) => {
            eprintln!("mz: `--out` needs a directory");
            return ExitCode::from(2);
        }
        None => None,
    };
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();

    let (command, path) = match positional.as_slice() {
        [cmd, path] if harness::takes_file(cmd) => (cmd.as_str(), *path),
        [path] => ("check", *path),
        _ => {
            usage();
            return ExitCode::from(2);
        }
    };
    if command == "build" && out.is_none() {
        eprintln!(
            "usage: mz build <file.mz> --out <dir> [--lib], or a folder of components with --lib"
        );
        return ExitCode::from(2);
    }
    if lib && command != "build" {
        eprintln!("mz: `--lib` is an option of `mz build`");
        return ExitCode::from(2);
    }

    // A directory: `check` and `contract` read every `.mz` file under it (the registry's
    // components are hundreds of files, and `mz` used to take one).
    if std::path::Path::new(path).is_dir() {
        if matches!(command, "check" | "contract") {
            return many(command, path, agent);
        }
        if let (true, Some(dir)) = (lib, out.as_deref()) {
            return project::library_command(path, dir);
        }
        eprintln!(
            "mz: `{command}` takes one file; only `check`, `contract` and `build --lib` take a directory"
        );
        return ExitCode::from(2);
    }

    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mz: cannot read {path}: {e}");
            return ExitCode::from(2);
        }
    };

    // The project branch is selected only by contextual module syntax, not
    // by every ordinary program.
    if let (true, Some(dir)) = (lib, out.as_deref()) {
        return project::library_command(path, dir);
    }
    let importing = project::requires_project(&src);
    let component = importing && project::is_component(&src);
    if importing && !(component && !matches!(command, "check" | "build" | "run")) {
        return project::project_command(command, path, out.as_deref(), agent, release);
    }

    // `mz fix`: one pass of every `exact` fix (RFC-0001 §4.3), written back in place, then
    // the ordinary check of the result — so the output and the exit status describe the
    // file as it now is. `guess` fixes are never applied. A fix that was demoted to
    // `guess` because it overlapped another may be `exact` on the next check; `mz fix`
    // does one pass, as promised, and the re-check says what is left.
    if command == "fix" {
        // A component that imports is checked with what it imports, and only its own file
        // is fixed.
        let found = |src: &str| {
            if component {
                project::component_report(std::path::Path::new(path)).map(|(_, r)| r)
            } else {
                Ok(check(src, path))
            }
        };
        let mut before = match found(&src) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mz: cannot read {path}: {e}");
                return ExitCode::from(2);
            }
        };
        if component {
            let own = file_name(path);
            before.diagnostics.retain(|d| d.file == own);
        }
        let applied = before.exact_fixable();
        if applied > 0 {
            let fixed = apply_exact_fixes(&src, &before);
            if let Err(e) = std::fs::write(path, fixed) {
                eprintln!("mz: cannot write {path}: {e}");
                return ExitCode::from(2);
            }
        }
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("mz: cannot read {path}: {e}");
                return ExitCode::from(2);
            }
        };
        let started = Instant::now();
        let report = match found(&src) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mz: cannot read {path}: {e}");
                return ExitCode::from(2);
            }
        };
        let elapsed = started.elapsed().as_millis();
        if agent {
            print!("{}", report.to_ndjson(elapsed));
        } else {
            print_human(&report);
            println!(
                "mz: applied {applied} exact fixes; {} errors ({} exact-fixable) remain, {elapsed}ms",
                report.error_count(),
                report.exact_fixable(),
            );
        }
        return if report.error_count() > 0 {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        };
    }

    if command == "run" {
        return run(&src, path, agent, release);
    }

    // `mz build`: check, then lower a service to an axum package (RFC-0011 §8). Only a
    // file with no errors is lowered, so the generated code never guesses at a tree.
    if command == "build" {
        let (program, report) = check_program(&src, path);
        if report.error_count() > 0 {
            print_human(&report);
            println!(
                "mz: {} errors ({} exact-fixable); nothing built",
                report.error_count(),
                report.exact_fixable()
            );
            return ExitCode::from(1);
        }
        let dir = std::path::PathBuf::from(out.unwrap_or_default());
        if let Some(Program::Program(p)) = &program {
            let package = mzizi_lang_compiler::run::lower(p, &file_name(path));
            if let Err(e) = mzizi_lang_compiler::run::write(&package, &dir) {
                eprintln!("mz: {e}");
                return ExitCode::from(2);
            }
            println!(
                "mz: built `program {}` into {} ({} functions); run it with `cargo run --manifest-path {}`",
                p.name,
                dir.display(),
                p.fns.len(),
                dir.join("Cargo.toml").display()
            );
            return ExitCode::SUCCESS;
        }
        let Some(Program::Service(service)) = program else {
            eprintln!("mz: a component is built as a Rust library: add `--lib` (RFC-0017 §10)");
            return ExitCode::from(2);
        };
        let package = mzizi_lang_compiler::lower::lower(&service, &file_name(path));
        let from = std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new(""));
        let mut written = Vec::new();
        for (rel, text) in &package.files {
            written.push((dir.join(rel), text.clone().into_bytes()));
        }
        for rel in &package.fixtures {
            match std::fs::read(from.join(rel)) {
                Ok(bytes) => written.push((dir.join(rel), bytes)),
                Err(e) => {
                    eprintln!("mz: cannot read fixture {rel}: {e}");
                    return ExitCode::from(2);
                }
            }
        }
        for (file, bytes) in written {
            let made = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&file, bytes));
            if let Err(e) = made {
                eprintln!("mz: cannot write {}: {e}", file.display());
                return ExitCode::from(2);
            }
        }
        println!(
            "mz: built `service {}` into {} ({} routes, {} fixtures); run it with `cargo run --release --manifest-path {}`",
            service.name,
            dir.display(),
            service.routes.len(),
            package.fixtures.len(),
            dir.join("Cargo.toml").display()
        );
        return ExitCode::SUCCESS;
    }

    if command == "contract" {
        let started = Instant::now();
        let (report, tally) = if importing {
            match project::component_contract(std::path::Path::new(path)) {
                Ok(judged) => judged,
                Err(e) => {
                    eprintln!("mz: cannot read {path}: {e}");
                    return ExitCode::from(2);
                }
            }
        } else {
            check_contract(&src, path)
        };
        let elapsed = started.elapsed().as_millis();

        if agent {
            print!(
                "{}",
                report.to_ndjson_with(elapsed, Some((tally.clauses, tally.failed)), tally.tested)
            );
        } else {
            print_human(&report);
            // RFC-0010 C-4: generated cases are reported as tested, with their count.
            let tested = tally
                .tested
                .map(|n| format!(", tested over {n} generated requests"))
                .unwrap_or_default();
            println!(
                "mz: {} errors ({} exact-fixable), {} contract clauses, {} failed{tested}, {}ms",
                report.error_count(),
                report.exact_fixable(),
                tally.clauses,
                tally.failed,
                elapsed
            );
        }

        return if report.error_count() > 0 {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        };
    }

    // The IR-backed commands all need the tree, so they share one parse.
    if command != "check" {
        let checked = if component {
            project::component_report(std::path::Path::new(path))
        } else {
            Ok(check_with_ast(&src, path))
        };
        let (component, report) = match checked {
            Ok(c) => c,
            Err(e) => {
                eprintln!("mz: cannot read {path}: {e}");
                return ExitCode::from(2);
            }
        };
        if component.is_none() {
            // Services and programs have no IR yet (RFC-0011 §13, RFC-0013), so these
            // commands have nothing to print. Saying so is a usage error, not a silent
            // success.
            let kind = match check_program(&src, path) {
                (Some(Program::Service(_)), _) => Some("services"),
                (Some(Program::Program(_)), _) => Some("programs"),
                _ => None,
            };
            if let Some(kind) = kind {
                eprintln!(
                    "mz: `{command}` does not cover {kind} yet; `check`, `fix` and `contract` do"
                );
                return ExitCode::from(2);
            }
        }
        let Some(component) = component else {
            eprintln!("mz: {path} does not parse; run `mz check` for diagnostics");
            return ExitCode::from(1);
        };
        match command {
            "outline" => print!("{}", outline(&component)),
            "hash" => {
                let mut store = Store::new();
                let root = lower(&component, &mut store);
                println!(
                    "{}  {}  {} nodes",
                    root.short(),
                    component.name,
                    store.len()
                );
            }
            "ir" => {
                let mut store = Store::new();
                let root = lower(&component, &mut store);
                for (path, hash) in paths(&store, root) {
                    println!("{}  {}", hash.short(), path);
                }
            }
            _ => unreachable!("dispatch guarded above"),
        }
        return if report.error_count() > 0 {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        };
    }

    let started = Instant::now();
    let report = check(&src, path);
    let elapsed = started.elapsed().as_millis();

    if agent {
        print!("{}", report.to_ndjson(elapsed));
    } else {
        print_human(&report);
        println!(
            "mz: {} errors ({} exact-fixable), {}ms",
            report.error_count(),
            report.exact_fixable(),
            elapsed
        );
    }

    if report.error_count() > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Every `.mz` file under `dir`, recursively, in sorted path order so two runs print the
/// same lines in the same order. Hidden directories and `target` are skipped. A directory
/// that cannot be read is an error, never silently empty.
fn mz_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    entries.sort();
    for path in entries {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = name.unwrap_or_default();
        // A symlinked directory is not followed, so a link back up the tree cannot loop.
        let linked = path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink());
        if path.is_dir() {
            if !linked && !name.starts_with('.') && name != "target" {
                mz_files(&path, out)?;
            }
        } else if path.extension().is_some_and(|x| x == "mz") {
            out.push(path);
        }
    }
    Ok(())
}

/// `mz check <dir>` and `mz contract <dir>`: the same work as on one file, for every `.mz`
/// file under the directory, with one summary at the end. The `file` key of each diagnostic
/// is the path as found under `dir`. A file that cannot be read is reported on standard
/// error and makes the exit status 2 (a usage or I/O problem), after every other file has
/// been checked; otherwise the status is 1 when any file has an error and 0 when none does.
fn many(command: &str, dir: &str, agent: bool) -> ExitCode {
    let mut files = Vec::new();
    if let Err(e) = mz_files(std::path::Path::new(dir), &mut files) {
        eprintln!("mz: cannot read {dir}: {e}");
        return ExitCode::from(2);
    }
    if files.is_empty() {
        eprintln!("mz: no .mz files under {dir}");
        return ExitCode::from(2);
    }
    let contract = command == "contract";
    let started = Instant::now();
    let mut all = mzizi_lang_compiler::diagnostic::CheckReport::default();
    let mut seen = std::collections::BTreeSet::new();
    let (mut clauses, mut failed, mut tested) = (0, 0, None::<usize>);
    let mut unreadable = 0;
    for file in &files {
        let path = file.to_string_lossy();
        let src = match std::fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("mz: cannot read {path}: {e}");
                unreadable += 1;
                continue;
            }
        };
        let (report, tally) = if project::requires_project(&src) {
            if contract && !project::is_component(&src) {
                eprintln!(
                    "mz: {path} uses a module project; project contracts are not supported yet"
                );
                unreadable += 1;
                continue;
            }
            let read = if contract {
                project::component_contract(file).map(|(r, tally)| (r.diagnostics, tally, true))
            } else {
                project::inspect_path(file).map(|i| {
                    let found: Vec<_> = i.issues.iter().map(|issue| issue.diagnostic()).collect();
                    let complete = i.is_clean() || i.issues.iter().any(|i| i.is_error());
                    (found, Default::default(), complete)
                })
            };
            let (found, tally, complete) = match read {
                Ok(read) => read,
                Err(e) => {
                    eprintln!("mz: cannot read project {path}: {e}");
                    unreadable += 1;
                    continue;
                }
            };
            // Each file is still checked, including unimported modules. A
            // diagnostic reached through several entry closures is emitted once.
            let parent = file
                .parent()
                .expect("directory traversal found a child path");
            let mut diagnostics = found;
            for d in &mut diagnostics {
                d.file = parent.join(&d.file).to_string_lossy().into_owned();
            }
            if !complete {
                eprintln!("mz: {path} project check did not complete");
                unreadable += 1;
            }
            (
                mzizi_lang_compiler::diagnostic::CheckReport { diagnostics },
                tally,
            )
        } else if contract {
            check_contract(&src, &path)
        } else {
            (
                check(&src, &path),
                mzizi_lang_compiler::contract::Tally::default(),
            )
        };
        clauses += tally.clauses;
        failed += tally.failed;
        if let Some(n) = tally.tested {
            tested = Some(tested.unwrap_or(0) + n);
        }
        (all.diagnostics).extend(
            (report.diagnostics.into_iter())
                .filter(|d| seen.insert((d.file.clone(), d.to_ndjson()))),
        );
    }
    // Imported diagnostics can belong to a sibling later in traversal order.
    // Preserve global deterministic path/span order and one final summary.
    all.diagnostics.sort_by(|a, b| {
        (
            &a.file,
            a.span.start_line,
            a.span.start_col,
            a.span.end_line,
            a.span.end_col,
            a.code,
        )
            .cmp(&(
                &b.file,
                b.span.start_line,
                b.span.start_col,
                b.span.end_line,
                b.span.end_col,
                b.code,
            ))
    });
    let errors = all.error_count();
    let warnings = all.diagnostics.len() - errors;
    let exact = all.exact_fixable();
    if agent {
        print!("{}", all.diagnostics_ndjson());
    } else {
        print_human(&all);
    }
    let elapsed = started.elapsed().as_millis();
    let counts = contract.then_some((clauses, failed));
    if agent {
        print!(
            "{}",
            mzizi_lang_compiler::diagnostic::summary_ndjson(
                Some(files.len()),
                errors,
                warnings,
                exact,
                counts,
                tested,
                elapsed
            )
        );
    } else {
        let contracts = if contract {
            format!(", {clauses} contract clauses, {failed} failed")
        } else {
            String::new()
        };
        println!(
            "mz: {} files, {errors} errors ({exact} exact-fixable), {warnings} warnings{contracts}, {elapsed}ms",
            files.len()
        );
    }
    if unreadable > 0 {
        ExitCode::from(2)
    } else if errors > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Every registered command's usage line, from the language harness.
fn usage() {
    for (i, c) in harness::COMMANDS.iter().enumerate() {
        let lead = if i == 0 { "usage:" } else { "      " };
        eprintln!("{lead} {}", c.usage);
    }
}

/// `mz harness` (RFC-0012 §5): read the language harness. Exits 0, or 2 for a usage problem
/// or an unknown entry name.
fn harness(args: &[String]) -> ExitCode {
    let agent = args.iter().any(|a| a == "--agent");
    let words: Vec<&str> = args
        .iter()
        .filter(|a| *a != "--agent")
        .map(String::as_str)
        .collect();
    match words.as_slice() {
        ["version"] => print!("{}", harness::version()),
        ["definition"] => print!("{}", harness::definition(!agent)),
        ["entry", name @ ..] if !name.is_empty() => {
            let name = name.join(" ");
            match harness::entry_text(&name, !agent) {
                Some(text) => print!("{text}"),
                None => {
                    eprintln!(
                        "mz: the language harness has no entry `{name}`; `mz harness definition` lists every entry"
                    );
                    return ExitCode::from(2);
                }
            }
        }
        _ => {
            eprintln!("usage: mz harness version | definition [--agent] | entry <name> [--agent]");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

/// `mz run` (RFC-0013 §13.1): check, lower into the build cache, `cargo build --offline`,
/// then run the binary with this process's standard input, output and error, and exit
/// with its status. `mz`'s own messages go to standard error, which leaves standard output
/// to the program.
fn run(src: &str, path: &str, agent: bool, release: bool) -> ExitCode {
    use mzizi_lang_compiler::run::{RunError, build, cache_dir, lower, write};
    if agent {
        eprintln!(
            "mz: `run --agent` is designed (RFC-0013 §13.1) but not built yet; run `mz check --agent` for NDJSON diagnostics"
        );
        return ExitCode::from(2);
    }
    let (program, report) = check_program(src, path);
    // Warnings too: a run that succeeds still says what `mz check` would.
    print_human_to(&report, &mut std::io::stderr().lock());
    if report.error_count() > 0 {
        eprintln!(
            "mz: {} errors ({} exact-fixable); nothing ran",
            report.error_count(),
            report.exact_fixable()
        );
        return ExitCode::from(3);
    }
    let Some(Program::Program(p)) = program else {
        eprintln!("mz: `run` runs a program (`program <name>` … `end program <name>`)");
        return ExitCode::from(2);
    };
    let package = lower(&p, &file_name(path));
    let binary = match cache_dir(&package, std::path::Path::new(path))
        .and_then(|dir| write(&package, &dir).map(|()| dir))
        .and_then(|dir| build(&package, &dir, release))
    {
        Ok(b) => b,
        Err(e @ RunError::Build(_)) => {
            // Lowered code that rustc rejects is a compiler bug, by construction (P5).
            eprintln!(
                "{path}:{}:{}: error [MZ0990] the Rust lowered from `program {}` did not compile — a bug in mz, not in the program: {e}",
                p.name_span.start_line, p.name_span.start_col, p.name,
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

/// The file name alone, for the generated package's header.
fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// One line per diagnostic, in the same shape for every subcommand.
fn print_human(report: &mzizi_lang_compiler::diagnostic::CheckReport) {
    print_human_to(report, &mut std::io::stdout().lock());
}

/// [`print_human`], to any stream: `mz run` writes it to standard error.
fn print_human_to(report: &mzizi_lang_compiler::diagnostic::CheckReport, out: &mut dyn Write) {
    for d in &report.diagnostics {
        let level = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let _ = writeln!(
            out,
            "{}:{}:{}: {} [{}] {}",
            d.file, d.span.start_line, d.span.start_col, level, d.code, d.say
        );
        if let Some(fix) = &d.fix {
            let _ = writeln!(out, "    fix ({:?}): {:?}", fix.confidence, fix.replace);
        }
    }
}
