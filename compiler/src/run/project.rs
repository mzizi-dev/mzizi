//! RFC-0014 §1.6: real sibling Rust modules with a single crate runtime.
//! Each file's local body is lowered with its own checked import context,
//! while imported nominal names map to the exact defining module's Rust type.

use super::{Lower, Package, control, door, ident, library, program_runtime};
use crate::diagnostic::{Diagnostic, Severity};
use crate::expr::Ty;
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
    /// The loaded entry is a program, and only a module is a library.
    NoModule,
    /// A declaration is missing from the lowerer's checked environment.
    MissingDeclaration,
    /// Two files of one folder are called this, and a library has one of each name.
    TwoCalled(String),
}

type RustNames = BTreeMap<String, (String, BTreeMap<String, String>)>;

fn lower_file(
    parsed: &project::ParsedProject,
    file: &ParsedProjectFile,
    catalog: &BTreeMap<String, RustNames>,
    components: &BTreeMap<String, project::ComponentSource>,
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
    // A component's module answers for the component: its file, and the lines written there.
    let component = components.get(&file.file);
    let named = component.map_or(&file.file, |c| &c.file);
    let mut lw = Lower {
        fns: &fns,
        enums: &enums,
        records: &records,
        rust_enums,
        lent: BTreeSet::new(),
        vars: BTreeSet::new(),
        types: BTreeMap::new(),
        sites: Vec::new(),
        ret: crate::expr::Ty::Nothing,
        exports,
        marker_file: Some(named),
        origins: component.map_or(&[], |c| &c.spans),
        narrowed: Vec::new(),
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
            file = named
        );
    }
    Ok((sites, code))
}

/// Every file's own enums and records, by the names Rust has for them.
fn rust_names(parsed: &project::ParsedProject) -> BTreeMap<String, RustNames> {
    parsed
        .files
        .iter()
        .filter_map(|f| {
            let b = f.body.as_ref()?;
            Some((
                b.name.clone(),
                control::rust_enum_names(&b.enums, &b.records),
            ))
        })
        .collect()
}

/// The project's files, when its bodies check.
fn checked(project: &Project) -> Result<project::ParsedProject, ProjectLowerError> {
    let parsed = project::parse_loaded(project);
    let diagnostics = project::check_bodies(project, &parsed).map_err(ProjectLowerError::Check)?;
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(ProjectLowerError::Diagnostics(diagnostics));
    }
    Ok(parsed)
}

/// One module as a Rust file, and the line in the crate root that declares it.
fn module_file(
    parsed: &project::ParsedProject,
    file: &ParsedProjectFile,
    catalog: &BTreeMap<String, RustNames>,
    components: &BTreeMap<String, project::ComponentSource>,
    visibility: &str,
    root: &mut String,
) -> Result<(String, String), ProjectLowerError> {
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
    root.push('\n');
    if reserved {
        let _ = writeln!(root, "#[path = {leaf:?}]");
    }
    let _ = writeln!(root, "{visibility}mod {};", ident(module));
    let (sites, mut code) = lower_file(parsed, file, catalog, components)?;
    if components.contains_key(&file.file) {
        code.push_str(&props_by_default(file).unwrap_or_default());
    }
    Ok((
        format!("src/{leaf}"),
        format!(
            "// Generated by mz from {:?}.\nuse crate::*;\n\n{sites}{code}",
            components.get(&file.file).map_or(&file.file, |c| &c.file)
        ),
    ))
}

/// `Props::default()`, for `..Props::default()`, where each prop an app has to give has an empty
/// value of its own. One that takes a record or a variant has none to choose.
fn props_by_default(file: &ParsedProjectFile) -> Option<String> {
    let fns = &file.body.as_ref()?.fns;
    let defaults = fns.iter().find(|f| f.name == "defaults")?;
    let empty = (defaults.params.iter()).map(|p| match p.ty.ty {
        Ty::Text => Some("\"\""),
        Ty::Int => Some("0"),
        Ty::Float => Some("0.0"),
        Ty::Bool => Some("false"),
        _ => None,
    });
    Some(format!(
        "\nimpl Default for Props {{\n    /// As `defaults`, with what an app has to give left empty.\n    fn default() -> Self {{\n        defaults({})\n    }}\n}}\n",
        empty.collect::<Option<Vec<_>>>()?.join(", ")
    ))
}

/// Check and lower a module, with the modules it imports, to a dependency-free Cargo library
/// that Rust calls (RFC-0014 §6.7). Each module is a `pub mod` and each `public` declaration
/// is `pub`. Without a float and without `print` the crate is `no_std`, so a WebAssembly
/// module or a phone app carries only the rules.
pub fn lower_library(project: &Project) -> Result<Package, ProjectLowerError> {
    library_of(&[project], None)
}

/// Check and lower the components of a folder to one library, called `name`: what they share is
/// in it once, and so is the module a page loads (RFC-0017 §11.1).
pub fn lower_folder(projects: &[&Project], name: &str) -> Result<Package, ProjectLowerError> {
    library_of(projects, Some(name))
}

fn library_of(projects: &[&Project], folder: Option<&str>) -> Result<Package, ProjectLowerError> {
    let mut parsed = Vec::with_capacity(projects.len());
    for project in projects {
        parsed.push(checked(project)?);
    }
    let mut mods = String::new();
    let mut files: Vec<(String, String)> = Vec::new();
    let mut parts = Vec::new();
    let (mut name, mut source) = (String::new(), String::new());
    for (project, parsed) in projects.iter().zip(&parsed) {
        let entry = parsed.files.first().ok_or(ProjectLowerError::NoProgram)?;
        if entry.kind != FileKind::Module {
            return Err(ProjectLowerError::NoModule);
        }
        let own = entry
            .body
            .as_ref()
            .ok_or(ProjectLowerError::MissingDeclaration)?;
        let catalog = rust_names(parsed);
        for file in &parsed.files {
            let mut line = String::new();
            let (path, made) = module_file(
                parsed,
                file,
                &catalog,
                &project.components,
                "pub ",
                &mut line,
            )?;
            let text = match project.components.get(&file.file) {
                Some(component) => Some(&component.text),
                None => (project.files.iter().find(|f| f.file == file.file)).map(|f| &f.source),
            };
            let made = (
                path,
                super::docs::documented(&made, text.map_or("", |t| t.as_str())),
            );
            // What two components of a folder import is one file, lowered the same.
            match files.iter().find(|(path, _)| *path == made.0) {
                Some((_, text)) if *text == made.1 => {}
                Some(_) => {
                    let name = made.0.trim_start_matches("src/").trim_end_matches(".rs");
                    return Err(ProjectLowerError::TwoCalled(name.to_owned()));
                }
                None => {
                    files.push(made);
                    mods.push_str(&line);
                }
            }
        }
        let component = project.components.get(&entry.file);
        if let Some(c) = component {
            parts.push(door::Part {
                module: own,
                door: &c.door,
            });
        }
        name.clone_from(&own.name);
        source = component.map_or(&entry.file, |c| &c.file).clone();
    }
    if let Some(folder) = folder {
        (name, source) = (folder.to_string(), format!("{folder}/"));
    }
    let modules = (parsed.iter().flat_map(|p| &p.files)).filter_map(|f| f.body.as_ref());
    let no_std = |door: &str| {
        let files = files.iter().map(|(_, text)| text.as_str());
        !library::Needs::of(files.chain([door])).std()
    };
    let door = door::door(&parts, modules, folder.is_some(), no_std);
    let answers = door.as_ref().is_some_and(|d| d.answers);
    if let Some(door) = door {
        let _ = write!(
            mods,
            "\n{}mod {name};\npub use {name}::{};\n",
            if folder.is_some() { "pub " } else { "" },
            door.exports,
            name = door::FILE
        );
        files.extend(door.files);
    }
    let needs = library::Needs::of(files.iter().map(|(_, text)| text.as_str()));
    files.insert(
        0,
        (
            "src/lib.rs".to_owned(),
            library::root(&source, &name, needs, &mods, answers),
        ),
    );
    files.insert(
        0,
        (
            "Cargo.toml".to_owned(),
            library::cargo_manifest(&name, &source, answers),
        ),
    );
    let manifest = super::manifest::render(&files);
    files.push((super::manifest::MANIFEST.to_owned(), manifest));
    Ok(Package { name, files })
}

/// Check and lower a project to a dependency-free Cargo binary with actual
/// sibling Rust files and a runtime emitted only in the crate root.
/// This is the library lowering API; CLI diagnostics and safe manifest cleanup
/// are separate Wave 1 acceptance work.
pub fn lower_project(project: &Project) -> Result<Package, ProjectLowerError> {
    let parsed = checked(project)?;
    let entry = parsed.files.first().ok_or(ProjectLowerError::NoProgram)?;
    if entry.kind != FileKind::Program {
        return Err(ProjectLowerError::NoProgram);
    }
    let body = entry
        .body
        .as_ref()
        .ok_or(ProjectLowerError::MissingDeclaration)?;
    let catalog = rust_names(&parsed);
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
    root.push_str(&program_runtime());
    let mut files = vec![cargo];
    for file in parsed.files.iter().skip(1) {
        files.push(module_file(
            &parsed,
            file,
            &catalog,
            &project.components,
            "",
            &mut root,
        )?);
    }
    let (sites, code) = lower_file(&parsed, entry, &catalog, &project.components)?;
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
