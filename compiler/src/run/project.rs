//! RFC-0014 §1.6: real sibling Rust modules with a single crate runtime.
//! Each file's local body is lowered with its own checked import context,
//! while imported nominal names map to the exact defining module's Rust type.

use super::{
    FLOAT_TEXT_RUNTIME, Lower, OPS_RUNTIME, Package, RUNTIME, collections, control, ident,
};
use crate::diagnostic::{Diagnostic, Severity};
use crate::parse::ParsedProjectFile;
use crate::project::{self, BodyCheckError, FileKind, Project};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// A project cannot be lowered if the loader, references or body checker fail.
#[derive(Debug)]
pub enum ProjectLowerError {
    /// Invalid project source or cross-file use.
    Check(BodyCheckError),
    /// The actual body checker reported an error.
    Diagnostics(Vec<Diagnostic>),
    /// The loaded entry is a module, not an executable.
    NoProgram,
    /// A declaration is missing from the lowerer's checked environment.
    MissingDeclaration,
}

type RustNames = BTreeMap<String, (String, BTreeMap<String, String>)>;

fn lower_file(
    parsed: &project::ParsedProject,
    file: &ParsedProjectFile,
    catalog: &BTreeMap<String, RustNames>,
) -> Result<(String, String), ProjectLowerError> {
    let body = file
        .body
        .as_ref()
        .ok_or(ProjectLowerError::MissingDeclaration)?;
    let ns = project::body_namespace(parsed, file).map_err(ProjectLowerError::Check)?;
    let mut fns = BTreeMap::new();
    for f in body.fns.iter().chain(&ns.functions) {
        fns.insert(f.name.as_str(), f);
    }
    let enums: Vec<_> = body.enums.iter().chain(&ns.enums).cloned().collect();
    let records: Vec<_> = body.records.iter().chain(&ns.records).cloned().collect();
    let mut rust_enums = catalog
        .get(&body.name)
        .ok_or(ProjectLowerError::MissingDeclaration)?
        .clone();
    // Nominal names may appear in an imported public signature even if
    // their defining module is reached transitively. Actual references are
    // still checked by the direct import namespace; only identity is mapped.
    for (module, imported) in catalog {
        if module == &body.name {
            continue;
        }
        for (name, (rust, variants)) in imported {
            rust_enums.insert(
                format!("{module}.{name}"),
                (
                    format!("crate::{}::{rust}", ident(module)),
                    variants.clone(),
                ),
            );
        }
    }
    let exports: BTreeSet<_> = file.syntax.exports.iter().map(|e| e.name.clone()).collect();
    let mut lw = Lower {
        fns: &fns,
        enums: &enums,
        records: &records,
        rust_enums,
        types: BTreeMap::new(),
        sites: Vec::new(),
        ret: crate::expr::Ty::Nothing,
        exports,
        marker_file: Some(&file.file),
    };
    let mut code = String::new();
    for e in &body.enums {
        lw.marker(&mut code, e.name_span);
        lw.enum_decl(e, &mut code);
        lw.enum_columns(e, &mut code);
    }
    for r in &body.records {
        lw.marker(&mut code, r.name_span);
        lw.record_decl(r, &mut code);
    }
    for f in &body.fns {
        lw.function(f, &mut code);
    }
    let mut sites = String::new();
    for (i, (line, col, text)) in lw.sites.iter().enumerate() {
        let _ = writeln!(
            sites,
            "const MZ_AT_{n}: MzAt = MzAt {{ file: {file:?}, line: {line}, col: {col}, text: {text:?} }};",
            n = i + 1,
            file = file.file
        );
    }
    Ok((sites, code))
}

/// Check and lower a project to a dependency-free Cargo binary with actual
/// sibling Rust files and a runtime emitted only in the crate root.
/// This is the library lowering API; CLI diagnostics and safe manifest cleanup
/// are separate Wave 1 acceptance work.
pub fn lower_project(project: &Project) -> Result<Package, ProjectLowerError> {
    let parsed = project::parse_loaded(project);
    let diagnostics = project::check_bodies(project, &parsed).map_err(ProjectLowerError::Check)?;
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(ProjectLowerError::Diagnostics(diagnostics));
    }
    let entry = parsed.files.first().ok_or(ProjectLowerError::NoProgram)?;
    if entry.kind != FileKind::Program {
        return Err(ProjectLowerError::NoProgram);
    }
    let body = entry
        .body
        .as_ref()
        .ok_or(ProjectLowerError::MissingDeclaration)?;
    let catalog: BTreeMap<_, _> = parsed
        .files
        .iter()
        .filter_map(|f| {
            let b = f.body.as_ref()?;
            Some((
                b.name.clone(),
                control::rust_enum_names(&b.enums, &b.records),
            ))
        })
        .collect();
    // Reuse the ordinary single-file Cargo manifest exactly, not its Rust
    // program body. All generated modules still build offline.
    let cargo = (
        "Cargo.toml".to_owned(),
        super::cargo_manifest(&body.name, &entry.file),
    );
    let mut root = format!(
        "// Generated by mz from {:?}. Do not edit; regenerate the project.\n",
        entry.file
    );
    root.push_str(RUNTIME);
    root.push_str(collections::COLLECTIONS_RUNTIME);
    root.push('\n');
    root.push_str(FLOAT_TEXT_RUNTIME);
    root.push('\n');
    root.push_str(OPS_RUNTIME);
    let mut files = vec![cargo];
    for file in parsed.files.iter().skip(1) {
        let module = &file
            .body
            .as_ref()
            .ok_or(ProjectLowerError::MissingDeclaration)?
            .name;
        // Cargo reserves src/main.rs and auto-discovers src/lib.rs.
        // Valid modules with those names use a distinct subdirectory; their
        // Rust namespace remains the actual Mzizi module name.
        let reserved = matches!(module.as_str(), "main" | "lib");
        let leaf = if reserved {
            format!("modules/{module}.rs")
        } else {
            format!("{module}.rs")
        };
        if reserved {
            let _ = writeln!(root, "\n#[path = {leaf:?}]");
        } else {
            root.push('\n');
        }
        let _ = writeln!(root, "mod {};", ident(module));
        let (sites, code) = lower_file(&parsed, file, &catalog)?;
        let content = format!(
            "// Generated by mz from {:?}.\nuse crate::*;\n\n{sites}{code}",
            file.file
        );
        files.push((format!("src/{leaf}"), content));
    }
    let (sites, code) = lower_file(&parsed, entry, &catalog)?;
    root.push('\n');
    root.push_str(&sites);
    root.push_str(&code);
    files.insert(1, ("src/main.rs".to_owned(), root));
    let manifest = super::manifest::render(&files);
    files.push((super::manifest::MANIFEST.to_owned(), manifest));
    Ok(Package {
        name: body.name.clone(),
        files,
    })
}
