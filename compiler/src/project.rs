//! RFC-0014 §1.4: the flat, import-driven source closure.
//!
//! Source closure, parser, typed project inspection and cross-file checking.
//! This module never interprets a crate import or reads an unrelated
//! directory entry. Registered project diagnostic codes are a separate gate.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

mod cli;
pub use cli::{library_command, project_command};

use crate::resolve::Part;
use crate::{
    diagnostic::{Confidence, Fix, Span},
    lex::{self, Tok, Token},
};

/// A source file's declaration kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// An executable entry point.
    Program,
    /// A sibling module.
    Module,
    /// A component that imports modules, or one that is being built. It is an entry only,
    /// and is checked and lowered as the module [`crate::run::component`] writes for it.
    Component,
}

/// A valid flat import and its location in the importing file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// The sibling's declaration name, without the suffix.
    pub name: String,
    /// The span of the imported name.
    pub span: Span,
}

/// Source retained with original coordinates for the later parser/checker.
#[derive(Clone, Debug)]
pub struct SourceFile {
    /// File name relative to the entry directory.
    pub file: String,
    /// The declared name.
    pub name: String,
    /// The declared kind.
    pub kind: FileKind,
    /// Exact source, without rewriting or concatenation.
    pub source: String,
    /// Header imports in source order.
    pub imports: Vec<Import>,
}

/// Closure failures. These are deliberately internal to the loader API:
/// the Wave 1 front end will map them to RFC-0014 diagnostic entries together
/// with the harness and actual check/build/run commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoadErrorKind {
    /// Invalid or missing file declaration.
    Declaration,
    /// Invalid, missing or unreadable sibling import.
    Import,
    /// Cycle in the module graph.
    Cycle,
    /// An executable program used as an imported module.
    ProgramImport,
    /// A repeated import in one file.
    DuplicateImport,
    /// Foreign module syntax.
    ForeignSpelling,
}

/// A loader failure with source coordinates and an optional repair.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadError {
    /// Category used by the front end to choose its registered diagnostic.
    pub kind: LoadErrorKind,
    /// Entry-relative file name.
    pub file: String,
    /// Source span.
    pub span: Span,
    /// Failure explanation.
    pub say: String,
    /// Optional suggestion, never an automatic rewrite.
    pub fix: Option<Fix>,
}

impl LoadError {
    fn error(kind: LoadErrorKind, file: &str, span: Span, say: impl Into<String>) -> Self {
        Self {
            kind,
            file: file.to_owned(),
            span,
            say: say.into(),
            fix: None,
        }
    }

    fn with_fix(mut self, span: Span, replace: String, confidence: Confidence) -> Self {
        self.fix = Some(Fix {
            span,
            replace,
            confidence,
        });
        self
    }
}

/// Loaded files in entry-first order, with diagnostics from closure loading.
#[derive(Debug)]
pub struct Project {
    /// Entry's relative file name.
    pub entry: String,
    /// Entry followed by the other loaded files in alphabetical order.
    pub files: Vec<SourceFile>,
    /// Closure diagnostics (not the eventual body diagnostics).
    pub diagnostics: Vec<LoadError>,
    /// The files that are the modules written for components, and where each came from. The
    /// entry is one of them when it is a component.
    pub components: BTreeMap<String, ComponentSource>,
}

/// Where a component's module came from.
#[derive(Clone, Debug)]
pub struct ComponentSource {
    /// The component's file.
    pub file: String,
    /// What is in it.
    pub text: String,
    /// For each line of the module, the place in that file it was written for.
    pub spans: Vec<Span>,
    /// The module's lines, from 1, that stand as they do in the component, columns and all.
    pub exact: BTreeSet<u32>,
    /// What its door for a host that is not Rust needs to know.
    pub door: crate::run::Door,
}

impl ComponentSource {
    /// Move a diagnostic from the module to where the component wrote it. In a line that stands
    /// there as it is, the column and the fix hold too.
    fn place(&self, d: &mut crate::diagnostic::Diagnostic) {
        let place = |span: Span| {
            let written = self.spans.get((span.start_line as usize).wrapping_sub(1));
            let exact = span.start_line == span.end_line && self.exact.contains(&span.start_line);
            match written {
                Some(at) if exact => (
                    Span {
                        start_line: at.start_line,
                        end_line: at.start_line,
                        ..span
                    },
                    true,
                ),
                Some(at) => (*at, false),
                None => (span, false),
            }
        };
        d.fix = (d.fix.take()).and_then(|fix| match place(fix.span) {
            (span, true) => Some(Fix { span, ..fix }),
            _ => None,
        });
        d.span = place(d.span).0;
        d.file.clone_from(&self.file);
    }
}

fn flat_name(name: &str) -> bool {
    !name.is_empty()
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !matches!(name, "crate" | "self" | "super" | "std" | "core" | "alloc")
        && !lex::KEYWORDS.contains(&name)
}

fn ident(token: &Token) -> Option<&str> {
    match &token.kind {
        Tok::Ident(word) => Some(word),
        _ => None,
    }
}

/// The first word of the first line that is not a comment.
fn first_word(source: &str) -> Option<&str> {
    source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("//"))
        .and_then(|line| line.split_whitespace().next())
}

fn is_line_content(t: &Token) -> bool {
    !matches!(t.kind, Tok::Doc(_) | Tok::Newline | Tok::Eof)
}

// Match only unmistakable line-leading foreign forms. The fix is exact for
// local token rewrites; an import rewrite may require qualifications elsewhere.
fn foreign_spelling(line: &str) -> Option<(u32, u32, String, Confidence)> {
    let trimmed = line.trim_start();
    let col = (line.len() - trimmed.len()) as u32 + 1;
    let text = trimmed.trim_end();
    let whole =
        |replacement: String| Some((col, text.len() as u32, replacement, Confidence::Guess));
    if let Some(rest) = text.strip_prefix("pub ")
        && rest.starts_with("fn ")
    {
        return Some((col, 3, "public".into(), Confidence::Exact));
    }
    if let Some(rest) = text.strip_prefix("export function ")
        && let Some(name) = rest.split(|c: char| c.is_whitespace() || c == '(').next()
    {
        return whole(format!("public fn {name}"));
    }
    if let Some(rest) = text.strip_prefix("import ") {
        if let Some(name) = rest.strip_suffix(';').filter(|n| flat_name(n)) {
            return Some((
                col + 7 + name.len() as u32,
                1,
                String::new(),
                Confidence::Exact,
            ));
        }
        if rest.starts_with('{') {
            let (_, path) = rest.split_once(" from ")?;
            let name = path
                .trim_matches(|c| matches!(c, '"' | '\'' | ';'))
                .strip_prefix("./")?;
            if flat_name(name) {
                return whole(format!("import {name}"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix("from ") {
        let (name, _) = rest.split_once(" import ")?;
        if flat_name(name) {
            return whole(format!("import {name}"));
        }
    }
    if let Some(rest) = text.strip_prefix("#include \"")
        && let Some(name) = rest.strip_suffix(".h\"").filter(|n| flat_name(n))
    {
        return whole(format!("import {name}"));
    }
    if let Some(rest) = text.strip_prefix("use crate::") {
        let name = rest.split("::").next()?;
        if flat_name(name) {
            return whole(format!("import {name}"));
        }
    }
    if let Some(name) = text
        .strip_prefix("mod ")
        .and_then(|s| s.strip_suffix(';'))
        .filter(|n| flat_name(n))
    {
        return whole(format!("import {name}"));
    }
    None
}

/// Parse only the declaration and the contiguous import header. Keep the actual
/// lexer and spans, rather than treating arbitrary body text as a file path.
fn header(file: &str, source: String, diagnostics: &mut Vec<LoadError>) -> Option<SourceFile> {
    // A component's own parser reports what does not belong in one, and `use` is its word.
    let component = is_component(&source);
    for (i, line) in source.lines().enumerate().filter(|_| !component) {
        if let Some((col, len, replacement, confidence)) = foreign_spelling(line) {
            let span = Span::single(i as u32 + 1, col, len);
            diagnostics.push(LoadError::error(LoadErrorKind::ForeignSpelling, file, span,
                "use Mzizi flat imports and public declarations, not another language's module syntax")
                .with_fix(span, replacement, confidence));
        }
    }
    if diagnostics
        .iter()
        .any(|d| d.file == file && d.kind == LoadErrorKind::ForeignSpelling)
    {
        return None;
    }
    let (tokens, lex_errors) = lex::lex_fragment(&source, file);
    let mut lines = tokens
        .split(|t| matches!(t.kind, Tok::Newline))
        .filter(|line| line.iter().any(is_line_content));
    let line = lines.next()?;
    let kind = match line.first().and_then(ident) {
        Some("program") => FileKind::Program,
        Some("module") => FileKind::Module,
        _ if component => FileKind::Component,
        _ => {
            diagnostics.push(LoadError::error(
                LoadErrorKind::Declaration,
                file,
                line[0].span,
                "expected a program or module declaration",
            ));
            return None;
        }
    };
    let Some(name_token) = line.get(1) else {
        diagnostics.push(LoadError::error(
            LoadErrorKind::Declaration,
            file,
            line[0].span,
            "declaration needs a file name",
        ));
        return None;
    };
    let name = ident(name_token).unwrap_or_default();
    let stem = file.strip_suffix(".mz");
    let declaration_is_clean = !lex_errors
        .iter()
        .any(|d| d.span.start_line == line[0].span.start_line);
    if kind != FileKind::Component
        && (!declaration_is_clean
            || line.iter().filter(|t| is_line_content(t)).count() != 2
            || stem != Some(name)
            || !flat_name(name))
    {
        diagnostics.push(LoadError::error(
            LoadErrorKind::Declaration,
            file,
            name_token.span,
            format!("declaration must match a flat, permitted file name: `{file}`"),
        ));
        return None;
    }
    let name = name.to_owned();
    let mut imports = Vec::new();
    let mut seen = BTreeSet::new();
    for line in lines {
        if line.first().and_then(ident) != Some("import") {
            break;
        }
        let span = line.get(1).unwrap_or(&line[0]).span;
        let import_name = line.get(1).and_then(ident);
        let clean = !lex_errors
            .iter()
            .any(|d| d.span.start_line == line[0].span.start_line);
        match import_name {
            Some(m)
                if flat_name(m)
                    && clean
                    && line.iter().filter(|t| is_line_content(t)).count() == 2 =>
            {
                if seen.insert(m.to_owned()) {
                    imports.push(Import {
                        name: m.to_owned(),
                        span,
                    });
                } else {
                    diagnostics.push(LoadError::error(
                        LoadErrorKind::DuplicateImport,
                        file,
                        span,
                        format!("module `{m}` is imported twice"),
                    ));
                }
            }
            _ => {
                let mut error = LoadError::error(
                    LoadErrorKind::Import,
                    file,
                    span,
                    "expected a flat sibling module name in import",
                );
                if let Some(name) = import_name.filter(|n| flat_name(n))
                    && line.get(2).is_some_and(|t| matches!(t.kind, Tok::Dot))
                    && let Some(last) = line.iter().rev().find(|t| is_line_content(t))
                {
                    let whole = Span {
                        end_line: last.span.end_line,
                        end_col: last.span.end_col,
                        ..span
                    };
                    error = error.with_fix(whole, name.to_string(), Confidence::Guess);
                }
                diagnostics.push(error);
            }
        }
    }
    Some(SourceFile {
        file: file.to_owned(),
        name,
        kind,
        source,
        imports,
    })
}

/// Suggest a nearby regular sibling by name only. Never read its contents.
fn missing_import(parent: &Path, from: &str, import: &Import) -> LoadError {
    let mut diagnostic = LoadError::error(
        LoadErrorKind::Import,
        from,
        import.span,
        format!("no readable sibling module `{}.mz`", import.name),
    );
    let mut names: Vec<String> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|file| file.strip_suffix(".mz").map(str::to_owned))
        .filter(|name| flat_name(name))
        .collect();
    names.sort();
    if let Some((name, _)) = crate::resolve::nearest(&import.name, names.iter().map(String::as_str))
    {
        diagnostic = diagnostic.with_fix(import.span, name, Confidence::Guess);
    }
    diagnostic
}

fn cycle_chain(stack: &[(String, usize)], target: &str) -> Option<Vec<String>> {
    let start = stack.iter().position(|(name, _)| name == target)?;
    let mut chain: Vec<String> = stack[start..].iter().map(|(n, _)| n.clone()).collect();
    let first = chain.iter().enumerate().min_by_key(|(_, name)| *name)?.0;
    chain.rotate_left(first);
    Some(chain)
}

/// Why a file cannot be imported by one of kind `by`, or `None` when it can.
fn not_importable(file: &SourceFile, by: FileKind) -> Option<String> {
    match file.kind {
        FileKind::Module => None,
        FileKind::Program => Some(format!("program `{}` cannot be imported", file.name)),
        FileKind::Component if by == FileKind::Component => None,
        FileKind::Component => Some(format!(
            "component `{}` cannot be imported here: only another component can draw it",
            file.name
        )),
    }
}

/// Read an entry and every valid transitive sibling import, without traversing
/// symlinks as module entries or looking outside the entry's directory.
///
/// Entry I/O errors are returned to the caller. Import failures are attached to
/// the importing file. An explicit stack avoids unbounded recursion on long
/// import chains. No generated code or feature is executed by loading.
pub fn load(entry: &Path) -> io::Result<Project> {
    let root = entry.canonicalize()?;
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "entry has no directory"))?;
    let file = root
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "entry has no UTF-8 name"))?
        .to_owned();
    let mut diagnostics = Vec::new();
    let source = fs::read_to_string(&root)?;
    let Some(first) = header(&file, source, &mut diagnostics) else {
        if diagnostics.is_empty() {
            diagnostics.push(LoadError::error(
                LoadErrorKind::Declaration,
                &file,
                Span::single(1, 1, 0),
                "missing program or module declaration",
            ));
        }
        return Ok(Project {
            entry: file,
            files: vec![],
            diagnostics,
            components: BTreeMap::new(),
        });
    };
    let entry_name = first.name.clone();
    let mut files = BTreeMap::from([(entry_name.clone(), first)]);
    let mut stack = vec![(entry_name.clone(), 0usize)];
    let mut attempted = BTreeSet::from([entry_name.clone()]);
    let mut cycles = BTreeSet::new();
    while let Some((current, index)) = stack.last_mut() {
        let importing = &files[current];
        let Some(import) = importing.imports.get(*index).cloned() else {
            stack.pop();
            continue;
        };
        *index += 1;
        let from = importing.file.clone();
        let by = importing.kind;
        // A program is never importable, including when it is the entry, and only a component
        // can draw another.
        if let Some(say) = (files.get(&import.name)).and_then(|f| not_importable(f, by)) {
            diagnostics.push(LoadError::error(
                LoadErrorKind::ProgramImport,
                &from,
                import.span,
                say,
            ));
            continue;
        }
        if import.name == entry_name && file.strip_suffix(".mz") != Some(&entry_name) {
            diagnostics.push(LoadError::error(
                LoadErrorKind::Declaration,
                &file,
                Span::single(1, 1, 0),
                format!(
                    "`component {entry_name}` is in `{file}`, and `{from}` imports `{entry_name}` — give this file its component's name"
                ),
            ));
            continue;
        }
        if let Some(chain) = cycle_chain(&stack, &import.name) {
            if cycles.insert(chain.clone()) {
                let mut display = chain.join(" -> ");
                display.push_str(" -> ");
                display.push_str(&chain[0]);
                diagnostics.push(LoadError::error(
                    LoadErrorKind::Cycle,
                    &from,
                    import.span,
                    format!("import cycle: {display}"),
                ));
            }
            continue;
        }
        if !attempted.insert(import.name.clone()) {
            // A shared dependency is loaded once; if it failed, its original
            // diagnostic already identifies the source/import.
            continue;
        }
        let name = format!("{}.mz", import.name);
        let path: PathBuf = parent.join(&name);
        let read = fs::symlink_metadata(&path).and_then(|m| {
            if m.file_type().is_file() {
                fs::read_to_string(&path)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "module must be a regular sibling file",
                ))
            }
        });
        let source = match read {
            Ok(source) => source,
            Err(_) => {
                diagnostics.push(missing_import(parent, &from, &import));
                continue;
            }
        };
        let Some(loaded) = header(&name, source, &mut diagnostics) else {
            if !diagnostics.iter().any(|d| d.file == name) {
                diagnostics.push(LoadError::error(
                    LoadErrorKind::Declaration,
                    &name,
                    Span::single(1, 1, 0),
                    "missing module declaration",
                ));
            }
            continue;
        };
        if let Some(say) = not_importable(&loaded, by) {
            // Another file may be able to import it, and says so itself when it cannot.
            attempted.remove(&import.name);
            diagnostics.push(LoadError::error(
                LoadErrorKind::ProgramImport,
                &from,
                import.span,
                say,
            ));
            continue;
        }
        if loaded.name != import.name {
            diagnostics.push(LoadError::error(
                LoadErrorKind::Declaration,
                &name,
                Span::single(1, 1, 0),
                format!(
                    "`component {}` is in `{name}` — an imported component has its file's name",
                    loaded.name
                ),
            ));
            continue;
        }
        let imported = loaded.name.clone();
        files.insert(imported.clone(), loaded);
        stack.push((imported, 0));
    }
    diagnostics.sort_by(|a, b| {
        (
            a.file != file,
            &a.file,
            a.span.start_line,
            a.span.start_col,
            a.kind,
        )
            .cmp(&(
                b.file != file,
                &b.file,
                b.span.start_line,
                b.span.start_col,
                b.kind,
            ))
    });
    let first = files.remove(&entry_name).expect("entry retained");
    let files = std::iter::once(first).chain(files.into_values()).collect();
    Ok(Project {
        entry: file,
        files,
        diagnostics,
        components: BTreeMap::new(),
    })
}

/// A parsed project, retaining every original file and its syntax diagnostics.
/// This is the symbol-resolution input, not a checked or lowerable project.
#[derive(Debug)]
pub struct ParsedProject {
    /// Entry file identity; the entry comes first in the file vector.
    pub entry: String,
    /// Native body trees with module metadata.
    pub files: Vec<crate::parse::ParsedProjectFile>,
    /// Loader errors, including errors from files that could not be loaded.
    pub loader_errors: Vec<LoadError>,
}

/// Parse the actual import closure without concatenating or rewriting source.
pub fn parse_loaded(project: &Project) -> ParsedProject {
    // First collect declaration identities from real recovered body trees.
    // A qualified type can refer forward to a sibling, so the second pass
    // uses that sibling's actual declaration kinds, not a spelling heuristic.
    let preliminary: Vec<_> = project
        .files
        .iter()
        .map(crate::parse::parse_project_file)
        .collect();
    let catalog: BTreeMap<_, _> = preliminary
        .iter()
        .filter_map(|f| {
            let body = f.body.as_ref()?;
            let declarations = body
                .fns
                .iter()
                .map(Declaration::Function)
                .chain(body.records.iter().map(Declaration::Record))
                .chain(body.enums.iter().map(Declaration::Enum));
            Some((
                body.name.clone(),
                declarations
                    .map(|d| (d.name().to_owned(), d.kind()))
                    .collect::<Vec<_>>(),
            ))
        })
        .collect();
    let files = project
        .files
        .iter()
        .map(|file| {
            let mut members = BTreeMap::new();
            for import in &file.imports {
                if let Some(declarations) = catalog.get(&import.name) {
                    for (name, kind) in declarations {
                        members.insert(format!("{}.{name}", import.name), *kind);
                    }
                }
            }
            crate::parse::parse_project_file_with_members(file, &members)
        })
        .collect();
    ParsedProject {
        entry: project.entry.clone(),
        files,
        loader_errors: project.diagnostics.clone(),
    }
}

/// A declaration borrowed directly from its owning module's parsed body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Declaration<'a> {
    /// Function with its parsed signature and body.
    Function(&'a crate::program::FnDecl),
    /// Named record.
    Record(&'a crate::program::RecordDecl),
    /// Named enum.
    Enum(&'a crate::program::EnumDecl),
}

impl Declaration<'_> {
    /// Name as written in the owning module.
    pub fn name(&self) -> &str {
        match self {
            Self::Function(f) => &f.name,
            Self::Record(r) => &r.name,
            Self::Enum(e) => &e.name,
        }
    }

    fn kind(&self) -> crate::parse::ExportKind {
        use crate::parse::ExportKind;
        match self {
            Self::Function(_) => ExportKind::Function,
            Self::Record(_) => ExportKind::Record,
            Self::Enum(_) => ExportKind::Enum,
        }
    }

    fn span(&self) -> Span {
        match self {
            Self::Function(f) => f.name_span,
            Self::Record(r) => r.name_span,
            Self::Enum(e) => e.name_span,
        }
    }
}

/// A failed direct, qualified name resolution (RFC-0014 §1.2–1.5).
/// The checker will supply the actual use-site span and registered code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveExportError {
    /// Loader or parse diagnostics must be resolved before using this tree.
    InvalidProject,
    /// The importing file is unknown.
    UnknownImporter,
    /// A module was not directly imported in this file.
    NotImported,
    /// The target declaration does not exist.
    UnknownName,
    /// The declaration exists but is private.
    PrivateName,
    /// The name has multiple definitions.
    AmbiguousName,
    /// The reference uses a function, record or enum in the wrong position.
    WrongKind,
}

/// A rejected actual parsed qualified reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceError {
    /// Entry-relative file.
    pub file: String,
    /// The specific source reference.
    pub reference: crate::parse::QualifiedReference,
    /// Why the resolution failed.
    pub error: ResolveExportError,
}

/// Qualify the nominal identity of types written locally in a declaration
/// before exposing its signature to an importing module. Already qualified
/// identities are preserved, including those nested in containers.
pub fn qualify_type(module: &str, ty: crate::expr::Ty) -> crate::expr::Ty {
    use crate::expr::{Ty, intern};
    match ty {
        Ty::Record(n) if !n.contains('.') => Ty::Record(intern(&format!("{module}.{n}"))),
        Ty::Enum(n) if !n.contains('.') => Ty::Enum(intern(&format!("{module}.{n}"))),
        Ty::Result((a, b)) => Ty::result(qualify_type(module, *a), qualify_type(module, *b)),
        Ty::List(t) => Ty::list(qualify_type(module, *t)),
        Ty::Option(t) => Ty::option(qualify_type(module, *t)),
        Ty::Map((a, b)) => Ty::map(qualify_type(module, *a), qualify_type(module, *b)),
        Ty::Set(t) => Ty::set(qualify_type(module, *t)),
        Ty::Func(sig) => Ty::func(
            sig.params
                .iter()
                .map(|t| qualify_type(module, *t))
                .collect(),
            qualify_type(module, sig.ret),
        ),
        other => other,
    }
}

impl ParsedProject {
    /// Validate references captured in the actual parsed AST against public
    /// declarations of direct imports. Visibility checks are not a substitute
    /// for the later full expression/type checker.
    pub fn reference_errors(&self) -> Vec<ReferenceError> {
        use crate::parse::{ExportKind, QualifiedUse};
        self.files
            .iter()
            .flat_map(|file| {
                file.syntax.references.iter().filter_map(|reference| {
                    let result = self
                        .resolve_export(&file.file, &reference.module, &reference.name)
                        .and_then(|decl| {
                            let valid = match reference.usage {
                                QualifiedUse::Type => {
                                    matches!(decl.kind(), ExportKind::Record | ExportKind::Enum)
                                }
                                QualifiedUse::Call | QualifiedUse::Value => {
                                    decl.kind() == ExportKind::Function
                                }
                                QualifiedUse::Record => decl.kind() == ExportKind::Record,
                                QualifiedUse::Variant => decl.kind() == ExportKind::Enum,
                            };
                            if valid {
                                Ok(())
                            } else {
                                Err(ResolveExportError::WrongKind)
                            }
                        });
                    result.err().map(|error| ReferenceError {
                        file: file.file.clone(),
                        reference: reference.clone(),
                        error,
                    })
                })
            })
            .collect()
    }

    /// A directly imported public function's signature with stable nominal
    /// identity for all local and nested types.
    pub fn function_signature(
        &self,
        importer: &str,
        module: &str,
        name: &str,
    ) -> Result<crate::expr::FnSig, ResolveExportError> {
        use crate::expr::{FnSig, Ty};
        match self.resolve_export(importer, module, name)? {
            Declaration::Function(f) => Ok(FnSig {
                params: f
                    .params
                    .iter()
                    .map(|p| qualify_type(module, p.ty.ty))
                    .collect(),
                ret: f.ret.map_or(Ty::Nothing, |r| qualify_type(module, r.ty)),
            }),
            _ => Err(ResolveExportError::WrongKind),
        }
    }

    /// Resolve a qualified reference through the importing file's direct
    /// imports, then the actual target body and public export metadata.
    /// Transitive imports never grant visibility.
    pub fn resolve_export(
        &self,
        importer: &str,
        module: &str,
        name: &str,
    ) -> Result<Declaration<'_>, ResolveExportError> {
        if !self.loader_errors.is_empty()
            || self.files.iter().any(|f| {
                f.body.is_none()
                    || !f.syntax.errors.is_empty()
                    || f.diagnostics
                        .iter()
                        .any(|d| d.severity == crate::diagnostic::Severity::Error)
            })
        {
            return Err(ResolveExportError::InvalidProject);
        }
        let from = self
            .files
            .iter()
            .find(|f| f.file == importer)
            .ok_or(ResolveExportError::UnknownImporter)?;
        if !from.syntax.imports.iter().any(|i| i.name == module) {
            return Err(ResolveExportError::NotImported);
        }
        let module_file = format!("{module}.mz");
        let target = self
            .files
            .iter()
            .find(|f| f.file == module_file && f.kind == FileKind::Module)
            .ok_or(ResolveExportError::InvalidProject)?;
        let body = target
            .body
            .as_ref()
            .ok_or(ResolveExportError::InvalidProject)?;
        let mut declarations = body
            .fns
            .iter()
            .map(Declaration::Function)
            .chain(body.records.iter().map(Declaration::Record))
            .chain(body.enums.iter().map(Declaration::Enum))
            .filter(|d| d.name() == name);
        let declaration = declarations.next().ok_or(ResolveExportError::UnknownName)?;
        if declarations.next().is_some() {
            return Err(ResolveExportError::AmbiguousName);
        }
        if !target
            .syntax
            .exports
            .iter()
            .any(|e| e.name == name && e.kind == declaration.kind() && e.span == declaration.span())
        {
            return Err(ResolveExportError::PrivateName);
        }
        Ok(declaration)
    }
}

/// The body checker refuses to operate on a project with invalid source or
/// unresolved qualified references. The caller retains the corresponding
/// loader/parser/reference errors for the future registered diagnostic layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyCheckError {
    /// The source closure or parser failed.
    InvalidSource,
    /// At least one actual qualified reference is invalid.
    InvalidReference,
    /// A public declaration exposes a private nominal type.
    PrivateSurface,
}

/// Type-check every local body through the existing expression checker using
/// actual public, directly imported signatures and nominal declarations.
/// This foundation is not a complete Wave 1 acceptance check: the internal
/// name-conflict reports still need the RFC-0014 diagnostic registrations and
/// cross-file CLI integration.
pub fn check_bodies(
    project: &Project,
    parsed: &ParsedProject,
) -> Result<Vec<crate::diagnostic::Diagnostic>, BodyCheckError> {
    use crate::diagnostic::Severity;
    if !parsed.loader_errors.is_empty()
        || parsed.files.iter().any(|file| {
            file.body.is_none()
                || !file.syntax.errors.is_empty()
                || file
                    .diagnostics
                    .iter()
                    .any(|d| d.severity == Severity::Error)
        })
    {
        return Err(BodyCheckError::InvalidSource);
    }
    if !parsed.reference_errors().is_empty() {
        return Err(BodyCheckError::InvalidReference);
    }
    if !surface_errors(parsed).is_empty() {
        return Err(BodyCheckError::PrivateSurface);
    }
    let mut diagnostics = Vec::new();
    for file in &parsed.files {
        let source = project
            .files
            .iter()
            .find(|f| f.file == file.file)
            .ok_or(BodyCheckError::InvalidSource)?;
        let body = file.body.as_ref().ok_or(BodyCheckError::InvalidSource)?;
        let mut ns = body_namespace(parsed, file)?;
        ns.component = project.components.contains_key(&file.file);
        let mut found =
            crate::program::check_with_namespace(body, &source.file, &source.source, &ns);
        // Advice on how a program is best written, which the module of a component cannot take:
        // a `var` that turned out to hold nothing, a chain a view has no `match` for.
        if ns.component {
            found.retain(|d| !matches!(d.code, "MZ0924" | "MZ0936"));
        }
        diagnostics.append(&mut found);
    }
    Ok(diagnostics)
}

/// A binary's public module surface must not expose a private nominal type,
/// including through containers or function signatures. A caller may infer a
/// public type returned transitively, but never gain a private type that way.
/// A public declaration whose signature exposes a private nominal type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceError {
    /// Entry-relative source file.
    pub file: String,
    /// Public declaration name.
    pub name: String,
    /// Original name span.
    pub span: Span,
}

/// Report each public declaration that exposes a private nominal type.
pub fn surface_errors(parsed: &ParsedProject) -> Vec<SurfaceError> {
    use crate::expr::Ty;
    use crate::parse::ExportKind;
    fn accessible(parsed: &ParsedProject, owner: &str, ty: Ty) -> bool {
        match ty {
            Ty::Record(name) | Ty::Enum(name) => {
                let (module, member) = name.split_once('.').unwrap_or((owner, name));
                let wanted = if matches!(ty, Ty::Record(_)) {
                    ExportKind::Record
                } else {
                    ExportKind::Enum
                };
                parsed.files.iter().any(|f| {
                    f.kind == FileKind::Module
                        && f.body.as_ref().is_some_and(|b| b.name == module)
                        && f.syntax
                            .exports
                            .iter()
                            .any(|e| e.name == member && e.kind == wanted)
                })
            }
            Ty::List(t) | Ty::Option(t) | Ty::Set(t) => accessible(parsed, owner, *t),
            Ty::Map((a, b)) | Ty::Result((a, b)) => {
                accessible(parsed, owner, *a) && accessible(parsed, owner, *b)
            }
            Ty::Func(sig) => {
                accessible(parsed, owner, sig.ret)
                    && sig.params.iter().all(|t| accessible(parsed, owner, *t))
            }
            _ => true,
        }
    }
    let mut errors = Vec::new();
    for file in parsed.files.iter().filter(|f| f.kind == FileKind::Module) {
        let Some(body) = file.body.as_ref() else {
            continue;
        };
        let signature = |f: &crate::program::FnDecl| {
            f.params
                .iter()
                .all(|p| accessible(parsed, &body.name, p.ty.ty))
                && f.ret.is_none_or(|r| accessible(parsed, &body.name, r.ty))
        };
        for e in &file.syntax.exports {
            let valid = match e.kind {
                ExportKind::Function => body
                    .fns
                    .iter()
                    .find(|f| f.name == e.name)
                    .is_some_and(signature),
                ExportKind::Record => {
                    body.records
                        .iter()
                        .find(|r| r.name == e.name)
                        .is_some_and(|r| {
                            r.fields
                                .iter()
                                .all(|f| accessible(parsed, &body.name, f.ty.ty))
                                && r.methods.iter().all(signature)
                        })
                }
                ExportKind::Enum => true,
            };
            if !valid {
                errors.push(SurfaceError {
                    file: file.file.clone(),
                    name: e.name.clone(),
                    span: e.span,
                });
            }
        }
    }
    errors
}

/// Public imported declaration environment shared by checker and lowering.
pub(crate) fn body_namespace(
    parsed: &ParsedProject,
    file: &crate::parse::ParsedProjectFile,
) -> Result<crate::program::BodyNamespace, BodyCheckError> {
    use crate::program::{BodyNamespace, FnDecl};
    fn qualify_fn(module: &str, f: &FnDecl, qualified_name: bool) -> FnDecl {
        let mut result = f.clone();
        if qualified_name {
            result.name = format!("{module}.{}", result.name);
        }
        for p in &mut result.params {
            p.ty.ty = qualify_type(module, p.ty.ty);
        }
        if let Some(ret) = &mut result.ret {
            ret.ty = qualify_type(module, ret.ty);
        }
        // External function bodies are never checked or lowered here.
        result.body.clear();
        result
    }
    let mut ns = BodyNamespace {
        module: file.kind == FileKind::Module,
        imports: file.syntax.imports.iter().map(|i| i.name.clone()).collect(),
        ..BodyNamespace::default()
    };
    // Functions are available only through a direct import. Nominal type
    // environments also need public reachable records/enums returned by a
    // public signature; explicit syntax still goes through resolve_export,
    // so a transitive type is never an implicit named import.
    for target in parsed
        .files
        .iter()
        .filter(|f| f.kind == FileKind::Module && f.file != file.file)
    {
        let body = target.body.as_ref().ok_or(BodyCheckError::InvalidSource)?;
        let owner = body.name.as_str();
        let direct = file.syntax.imports.iter().any(|i| i.name == owner);
        for export in &target.syntax.exports {
            match export.kind {
                crate::parse::ExportKind::Function if direct => {
                    let declaration = parsed
                        .resolve_export(&file.file, owner, &export.name)
                        .map_err(|_| BodyCheckError::InvalidReference)?;
                    if let Declaration::Function(f) = declaration {
                        ns.functions.push(qualify_fn(owner, f, true));
                    }
                }
                crate::parse::ExportKind::Record => {
                    let mut record = body
                        .records
                        .iter()
                        .find(|r| r.name == export.name && r.name_span == export.span)
                        .ok_or(BodyCheckError::InvalidReference)?
                        .clone();
                    record.name = format!("{owner}.{}", record.name);
                    for field in &mut record.fields {
                        field.ty.ty = qualify_type(owner, field.ty.ty);
                    }
                    record.methods = record
                        .methods
                        .iter()
                        .map(|m| qualify_fn(owner, m, false))
                        .collect();
                    ns.records.push(record);
                }
                crate::parse::ExportKind::Enum => {
                    let mut en = body
                        .enums
                        .iter()
                        .find(|e| e.name == export.name && e.name_span == export.span)
                        .ok_or(BodyCheckError::InvalidReference)?
                        .clone();
                    en.name = format!("{owner}.{}", en.name);
                    ns.enums.push(en);
                }
                _ => {}
            }
        }
    }
    Ok(ns)
}

/// Whether a source file holds a component.
pub fn is_component(source: &str) -> bool {
    first_word(source) == Some("component")
}

/// Whether a component has an `import` line.
fn imports(component: &str) -> bool {
    component.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some("import")
            && words
                .next()
                .is_some_and(|w| w.starts_with(|c: char| c.is_ascii_alphabetic()))
    })
}

/// Detect the contextual project syntax without changing the established
/// single-file component/service/program path. Comments, string literals,
/// ordinary calls named `import`, and bindings named `public` do not select it.
pub fn requires_project(source: &str) -> bool {
    // Avoid lexing the large ordinary component/service registry twice.
    if is_component(source) {
        return imports(source);
    }
    if !matches!(
        first_word(source),
        Some("program" | "Program" | "module" | "Module")
    ) {
        return false;
    }
    let (tokens, _) = lex::lex_project_file(source, "<entry>");
    let mut lines = tokens
        .split(|t| matches!(t.kind, Tok::Newline))
        .filter(|line| line.iter().any(is_line_content));
    let Some(first) = lines.next() else {
        return false;
    };
    match first.first().and_then(ident) {
        Some("module") => true,
        Some("program") => {
            source.lines().any(|line| foreign_spelling(line).is_some())
                || lines.any(|line| match line.first().and_then(ident) {
                    Some("import") => !line
                        .get(1)
                        .is_some_and(|t| matches!(t.kind, Tok::LParen | Tok::Equals | Tok::Dot)),
                    Some("public") => line.get(1).is_some_and(|t| {
                        matches!(&t.kind, Tok::Keyword("fn" | "enum" | "contract"))
                            || matches!(&t.kind,Tok::Ident(w) if w=="record")
                    }),
                    _ => false,
                })
        }
        _ => false,
    }
}

/// A source-located project issue mapped to the approved diagnostic family.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectIssue {
    /// Source-closure issue.
    Loader(LoadError),
    /// Existing registered lexer/parser/body diagnostic.
    Diagnostic(crate::diagnostic::Diagnostic),
    /// New contextual project syntax issue.
    Syntax {
        /// Source file of the syntax error.
        file: String,
        /// Original syntax error.
        issue: crate::parse::ProjectSyntaxError,
    },
    /// Actual invalid qualified reference.
    Reference(ReferenceError),
    /// A public surface exposes a private nominal.
    Surface(SurfaceError),
    /// Internal project context could not be checked (no false success).
    Context {
        /// Entry source file.
        file: String,
        /// Why body checking could not complete.
        why: BodyCheckError,
    },
}

impl ProjectIssue {
    /// Filename from the actual source closure.
    pub fn file(&self) -> &str {
        match self {
            Self::Loader(x) => &x.file,
            Self::Diagnostic(x) => &x.file,
            Self::Syntax { file, .. } | Self::Context { file, .. } => file,
            Self::Reference(x) => &x.file,
            Self::Surface(x) => &x.file,
        }
    }
    /// Original source coordinates (entry start for an invalid context).
    pub fn span(&self) -> Span {
        match self {
            Self::Loader(x) => x.span,
            Self::Diagnostic(x) => x.span,
            Self::Syntax { issue, .. } => issue.span,
            Self::Reference(x) => x.reference.span,
            Self::Surface(x) => x.span,
            Self::Context { .. } => Span::single(1, 1, 0),
        }
    }
    /// Ordinary diagnostics may be warnings; every typed project issue is fatal.
    pub fn is_error(&self) -> bool {
        !matches!(self, Self::Diagnostic(d) if d.severity == crate::diagnostic::Severity::Warning)
    }
    /// Stable diagnostic code from the approved Tier 2 family or a reused code.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Diagnostic(d) => Some(d.code),
            Self::Loader(x) => Some(match x.kind {
                LoadErrorKind::Declaration => "MZ1001",
                LoadErrorKind::Import => "MZ1002",
                LoadErrorKind::Cycle => "MZ1003",
                LoadErrorKind::ProgramImport => "MZ1007",
                LoadErrorKind::DuplicateImport => "MZ1008",
                LoadErrorKind::ForeignSpelling => "MZ1009",
            }),
            Self::Syntax { issue, .. } => Some(match issue.kind {
                crate::parse::ProjectSyntaxErrorKind::Import
                | crate::parse::ProjectSyntaxErrorKind::Public => "MZ1006",
                crate::parse::ProjectSyntaxErrorKind::ModuleMain => "MZ1007",
            }),
            Self::Reference(x) => Some(match x.error {
                ResolveExportError::PrivateName => "MZ1004",
                ResolveExportError::UnknownName => "MZ1005",
                ResolveExportError::NotImported => "MZ0707",
                ResolveExportError::WrongKind => "MZ0905",
                ResolveExportError::AmbiguousName => "MZ0921",
                _ => "MZ0990",
            }),
            Self::Surface(_) => Some("MZ1004"),
            Self::Context { .. } => Some("MZ0990"),
        }
    }
    /// Render this issue through the existing diagnostic protocol.
    pub fn diagnostic(&self) -> crate::diagnostic::Diagnostic {
        if let Self::Diagnostic(d) = self {
            return d.clone();
        }
        let mut d = crate::diagnostic::Diagnostic::error(
            self.code().expect("every project issue is coded"),
            self.file(),
            self.span(),
            self.message(),
        );
        d.fix = self.fix().cloned();
        if let Self::Syntax { issue, .. } = self
            && issue.kind == crate::parse::ProjectSyntaxErrorKind::Public
        {
            d = d.with_fix(issue.span, "", Confidence::Exact);
        }
        d
    }
    /// Existing repair, where the loader or registered diagnostic supplied one.
    pub fn fix(&self) -> Option<&Fix> {
        match self {
            Self::Loader(x) => x.fix.as_ref(),
            Self::Diagnostic(x) => x.fix.as_ref(),
            _ => None,
        }
    }
    /// A source-specific human explanation.
    pub fn message(&self) -> String {
        use crate::parse::ProjectSyntaxErrorKind;
        match self {
            Self::Loader(x) => x.say.clone(),
            Self::Diagnostic(x) => x.say.clone(),
            Self::Syntax { issue, .. } => match issue.kind {
                ProjectSyntaxErrorKind::Import => {
                    "imports must be flat and before declarations".into()
                }
                ProjectSyntaxErrorKind::Public => {
                    "public belongs only on module declarations".into()
                }
                ProjectSyntaxErrorKind::ModuleMain => {
                    "a module cannot declare an executable main".into()
                }
            },
            Self::Reference(x) => {
                let why = match x.error {
                    ResolveExportError::InvalidProject => {
                        "the imported source has unresolved errors"
                    }
                    ResolveExportError::UnknownImporter => "the importing file is unknown",
                    ResolveExportError::NotImported => "the module is not directly imported here",
                    ResolveExportError::UnknownName => "the module has no declaration of that name",
                    ResolveExportError::PrivateName => {
                        "the declaration is private; if intended as an export, add public in its declaring module"
                    }
                    ResolveExportError::AmbiguousName => "multiple declarations share this name",
                    ResolveExportError::WrongKind => {
                        "the declaration is not valid in this position"
                    }
                };
                format!(
                    "qualified reference `{}.{}`: {why}",
                    x.reference.module, x.reference.name
                )
            }
            Self::Surface(x) => format!(
                "public declaration `{}` exposes a private nominal type",
                x.name
            ),
            Self::Context { why, .. } => format!("project body checking failed: {why:?}"),
        }
    }
}

/// A path-aware project check retaining the loaded source, genuine diagnostics
/// and typed issues. This is the shared library boundary for CLI integration.
#[derive(Debug)]
pub struct ProjectInspection {
    /// Exact import closure.
    pub project: Project,
    /// Parsed source trees.
    pub parsed: ParsedProject,
    /// Issues in entry-first, then file and span order.
    pub issues: Vec<ProjectIssue>,
    /// Whether body checking actually ran.
    pub body_checked: bool,
    /// A component that checks and does not lower yet: its file and what stopped it, for a
    /// build to say.
    pub refused: Option<(String, crate::run::component::Refusal)>,
}

impl ProjectInspection {
    /// A successful check requires actual body checking and no error.
    pub fn is_clean(&self) -> bool {
        self.body_checked && !self.issues.iter().any(ProjectIssue::is_error)
    }
}

/// Check a real path, with no disguised success on a skipped body checker.
/// Loader/parser issues are reported before name resolution to avoid cascades.
///
/// A component is checked as the component it is, with the types of what it imports, and then
/// as the module it lowers to. The inspection returned is that module's, so what builds a
/// module builds a component.
pub fn inspect_path(entry: &Path) -> io::Result<ProjectInspection> {
    Ok(inspect_entry(entry)?.1)
}

/// [`inspect_path`], with the component and what it imports when the entry is one that checks.
fn inspect_entry(entry: &Path) -> io::Result<(Option<Arc<Part>>, ProjectInspection)> {
    let mut project = load(entry)?;
    if project
        .files
        .first()
        .is_none_or(|f| f.kind != FileKind::Component)
    {
        return Ok((None, inspect(project)));
    }
    let entry_name = project.files[0].name.clone();
    let (mut waiting, modules): (Vec<_>, Vec<_>) =
        (project.files.into_iter()).partition(|f| f.kind == FileKind::Component);
    project.files = modules;
    let mut inspection = inspect(project);
    // A module that does not check leaves nothing true to say about its types.
    if inspection.issues.iter().any(ProjectIssue::is_error) {
        return Ok((None, inspection));
    }
    // Each component is checked after the ones it draws, with their props. What draws one that
    // does not check is never ready, so the one mistake is reported once.
    let names: BTreeSet<String> = waiting.iter().map(|f| f.name.clone()).collect();
    let mut parts: BTreeMap<String, Arc<Part>> = BTreeMap::new();
    let mut checked = Vec::new();
    while let Some(next) = waiting.iter().position(|f| {
        (f.imports.iter()).all(|i| parts.contains_key(&i.name) || !names.contains(&i.name))
    }) {
        let file = waiting.remove(next);
        let imported = imported(&inspection.parsed, &file, &parts);
        let (program, diagnostics) = crate::front_end_with(&file.source, &file.file, &imported);
        let mut report = crate::diagnostic::CheckReport { diagnostics };
        report.disjoint_exact_fixes();
        report.sort();
        let clean = report.error_count() == 0;
        (inspection.issues).extend(report.diagnostics.into_iter().map(ProjectIssue::Diagnostic));
        if let (Some(crate::parse::Program::Component(component)), true) = (program, clean) {
            let part = Arc::new(Part::new(component, imported));
            parts.insert(file.name.clone(), Arc::clone(&part));
            checked.push((file, part));
        }
    }
    let Some(entry) = parts.get(&entry_name).map(Arc::clone) else {
        return Ok((None, inspection));
    };
    let mut written = Vec::new();
    let mut sources = BTreeMap::new();
    for (file, part) in checked {
        let component = &part.component;
        let module = match crate::run::component::module(component, &part.imported) {
            Ok(module) => module,
            Err(refused) => {
                if component.has_code() {
                    let unread = crate::live::unchecked(&refused, &file.file);
                    inspection.issues.push(ProjectIssue::Diagnostic(unread));
                    return Ok((Some(entry), inspection));
                }
                // It checks; it is a build of it that stops here.
                inspection.refused = Some((file.file, refused));
                return Ok((Some(entry), inspection));
            }
        };
        let mut imports = file.imports;
        for name in module.imports {
            if !imports.iter().any(|i| i.name == name) {
                imports.push(Import {
                    name,
                    span: component.name_span,
                });
            }
        }
        let name = format!("{}.mz", component.name);
        sources.insert(
            name.clone(),
            ComponentSource {
                file: file.file,
                text: file.source,
                spans: module.spans,
                exact: module.exact,
                door: module.door,
            },
        );
        written.push(SourceFile {
            file: name,
            name: component.name.clone(),
            kind: FileKind::Module,
            source: module.source,
            imports,
        });
    }
    let mut project = inspection.project;
    project.entry = format!("{}.mz", entry.component.name);
    project.files.append(&mut written);
    let first = project.entry.clone();
    (project.files).sort_by(|a, b| (a.file != first, &a.file).cmp(&(b.file != first, &b.file)));
    project.components = sources;
    let found = inspection.issues;
    let mut inspection = inspect(project);
    // The components checked, so what their modules' own check adds is about their lowering.
    // It is reported where the component wrote it.
    let sources = &inspection.project.components;
    for issue in &mut inspection.issues {
        if let Some(source) = sources.get(issue.file()) {
            let mut d = issue.diagnostic();
            source.place(&mut d);
            *issue = ProjectIssue::Diagnostic(d);
        }
    }
    said_once(&mut inspection.issues);
    inspection.issues.extend(found.into_iter().filter(
        |i| matches!(i, ProjectIssue::Diagnostic(d) if sources.values().any(|s| s.file == d.file)),
    ));
    Ok((Some(entry), inspection))
}

/// The code of a component is in several functions of its module (a `let` is in each that reads
/// it), and what is wrong with it is one mistake: keep the first report of each.
fn said_once(issues: &mut Vec<ProjectIssue>) {
    // A line of the component's own, before the name that the whole component answers with.
    let mut at: BTreeMap<(String, String), Span> = BTreeMap::new();
    for issue in issues.iter() {
        let place = at
            .entry((issue.file().to_string(), issue.message()))
            .or_insert(issue.span());
        if issue.span().start_line > place.start_line {
            *place = issue.span();
        }
    }
    issues.retain(|i| {
        let key = (i.file().to_string(), i.message());
        if at.get(&key) == Some(&i.span()) {
            at.remove(&key);
            return true;
        }
        false
    });
}

/// What is wrong in the code of a component that imports nothing and has no other error: the
/// check of the module it becomes ([`crate::run::component`]), said where the component has it.
pub(crate) fn code_errors(
    component: &crate::ast::Component,
    file: &str,
) -> Vec<crate::diagnostic::Diagnostic> {
    let imported = crate::resolve::Imported::default();
    let module = match crate::run::component::module(component, &imported) {
        Ok(module) => module,
        Err(refused) => return vec![crate::live::unchecked(&refused, file)],
    };
    let name = format!("{}.mz", component.name);
    let source = ComponentSource {
        file: file.to_string(),
        text: String::new(),
        spans: module.spans,
        exact: module.exact,
        door: module.door,
    };
    let mut inspection = inspect(Project {
        entry: name.clone(),
        files: vec![SourceFile {
            file: name.clone(),
            name: component.name.clone(),
            kind: FileKind::Module,
            source: module.source,
            imports: Vec::new(),
        }],
        diagnostics: Vec::new(),
        components: BTreeMap::from([(name, source.clone())]),
    });
    for issue in &mut inspection.issues {
        let mut d = issue.diagnostic();
        source.place(&mut d);
        *issue = ProjectIssue::Diagnostic(d);
    }
    said_once(&mut inspection.issues);
    (inspection.issues.iter())
        .map(ProjectIssue::diagnostic)
        .collect()
}

/// What a component can name and draw, from the modules and the checked components loaded with
/// it.
fn imported(
    parsed: &ParsedProject,
    component: &SourceFile,
    parts: &BTreeMap<String, Arc<Part>>,
) -> crate::resolve::Imported {
    use crate::resolve::{Imported, Ty as View};
    fn view(ty: crate::expr::Ty) -> View {
        use crate::expr::Ty;
        match ty {
            Ty::Int => View::Int,
            Ty::Float => View::Float,
            Ty::Bool => View::Bool,
            Ty::Text => View::Text,
            Ty::Enum(n) => View::Enum(n.to_owned()),
            Ty::Record(n) => View::Record(n.to_owned()),
            Ty::List(t) => View::List(Box::new(view(*t))),
            Ty::Option(t) => View::Option(Box::new(view(*t))),
            other => View::Other(other.name().to_owned()),
        }
    }
    let mut out = Imported {
        modules: component.imports.iter().map(|i| i.name.clone()).collect(),
        parts: (component.imports.iter())
            .filter_map(|i| Some((i.name.clone(), Arc::clone(parts.get(&i.name)?))))
            .collect(),
        ..Imported::default()
    };
    for file in &parsed.files {
        let Some(body) = &file.body else { continue };
        let module = body.name.as_str();
        let public = |name: &str| file.syntax.exports.iter().any(|e| e.name == name);
        for record in &body.records {
            let name = format!("{module}.{}", record.name);
            if !public(&record.name) {
                out.private.insert(name);
                continue;
            }
            let fields = (record.fields.iter())
                .map(|f| (f.name.clone(), view(qualify_type(module, f.ty.ty))))
                .collect();
            out.records.insert(name, fields);
        }
        for e in &body.enums {
            let name = format!("{module}.{}", e.name);
            if !public(&e.name) {
                out.private.insert(name);
                continue;
            }
            out.enums.push(crate::ast::EnumDecl {
                name,
                variants: (e.variants.iter())
                    .map(|v| crate::ast::Variant {
                        name: v.name.clone(),
                        span: v.span,
                        columns: (v.columns.iter())
                            .map(|c| (c.name.clone(), written(&c.value)))
                            .collect(),
                    })
                    .collect(),
            });
        }
    }
    for part in parts.values() {
        out.types_of(part);
    }
    out
}

/// A column's literal as a component writes one: text in quotes, with nothing escaped.
fn written(value: &crate::expr::Expr) -> String {
    use crate::expr::{ExprKind, TextPart};
    match &value.kind {
        ExprKind::Text(parts) => {
            let text: String = (parts.iter())
                .map(|p| match p {
                    TextPart::Lit(t) => t.as_str(),
                    TextPart::Expr(_) => "",
                })
                .collect();
            format!("\"{text}\"")
        }
        _ => crate::expr::canonical(value),
    }
}

/// A component that imports: its tree when it checks, and everything the check found in it and
/// in what it imports.
pub fn component_report(
    entry: &Path,
) -> io::Result<(
    Option<crate::ast::Component>,
    crate::diagnostic::CheckReport,
)> {
    let (part, report) = component_part(entry)?;
    Ok((part.map(|p| p.component), report))
}

/// [`component_report`], with what the component imports, which [`crate::render::tree_with`]
/// draws it with.
pub fn component_part(entry: &Path) -> io::Result<(Option<Part>, crate::diagnostic::CheckReport)> {
    let (part, report) = part_report(entry)?;
    Ok((part.and_then(Arc::into_inner), report))
}

fn part_report(entry: &Path) -> io::Result<(Option<Arc<Part>>, crate::diagnostic::CheckReport)> {
    let (component, inspection) = inspect_entry(entry)?;
    let diagnostics = (inspection.issues.iter())
        .map(ProjectIssue::diagnostic)
        .collect();
    let mut report = crate::diagnostic::CheckReport { diagnostics };
    report.sort();
    Ok((component, report))
}

/// `mz contract` on a component that imports: the check, then its contract.
pub fn component_contract(
    entry: &Path,
) -> io::Result<(crate::diagnostic::CheckReport, crate::contract::Tally)> {
    let (component, mut report) = part_report(entry)?;
    let mut tally = crate::contract::Tally::default();
    if let (Some(component), 0) = (component, report.error_count()) {
        let file = entry.file_name().unwrap_or_default().to_string_lossy();
        let (evaluated, mut failures) =
            crate::contract::evaluate_with(&component.component, &component.imported, &file);
        tally = evaluated;
        report.diagnostics.append(&mut failures);
    }
    report.sort();
    Ok((report, tally))
}

/// Check a loaded project.
fn inspect(project: Project) -> ProjectInspection {
    let parsed = parse_loaded(&project);
    let mut issues: Vec<_> = parsed
        .loader_errors
        .iter()
        .cloned()
        .map(ProjectIssue::Loader)
        .collect();
    for file in &parsed.files {
        issues.extend(
            file.diagnostics
                .iter()
                .cloned()
                .map(ProjectIssue::Diagnostic),
        );
        for issue in &file.syntax.errors {
            // Loader and parser both see a broken header. The loader's
            // specific import error already covers that source line.
            if issue.kind == crate::parse::ProjectSyntaxErrorKind::Import
                && parsed.loader_errors.iter().any(|e| {
                    e.file == file.file
                        && e.span.start_line == issue.span.start_line
                        && matches!(
                            e.kind,
                            LoadErrorKind::Import | LoadErrorKind::DuplicateImport
                        )
                })
            {
                continue;
            }
            issues.push(ProjectIssue::Syntax {
                file: file.file.clone(),
                issue: issue.clone(),
            });
        }
    }
    let mut body_checked = false;
    if !issues.iter().any(ProjectIssue::is_error) {
        issues.extend(
            parsed
                .reference_errors()
                .into_iter()
                .map(ProjectIssue::Reference),
        );
        if !issues.iter().any(ProjectIssue::is_error) {
            issues.extend(
                surface_errors(&parsed)
                    .into_iter()
                    .map(ProjectIssue::Surface),
            );
            if !issues.iter().any(ProjectIssue::is_error) {
                match check_bodies(&project, &parsed) {
                    Ok(diags) => {
                        body_checked = true;
                        issues.extend(diags.into_iter().map(ProjectIssue::Diagnostic));
                    }
                    Err(why) => issues.push(ProjectIssue::Context {
                        file: project.entry.clone(),
                        why,
                    }),
                }
            }
        }
    }
    let root = &project.entry;
    issues.sort_by(|a, b| {
        (
            a.file() != root,
            a.file(),
            a.span().start_line,
            a.span().start_col,
        )
            .cmp(&(
                b.file() != root,
                b.file(),
                b.span().start_line,
                b.span().start_col,
            ))
    });
    ProjectInspection {
        project,
        parsed,
        issues,
        body_checked,
        refused: None,
    }
}
