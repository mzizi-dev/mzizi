//! Wave 1's source closure contracts. These tests use real files; the public
//! check/build/run commands will be tested once the parser and checker land.
use mzizi_lang_compiler::project::{FileKind, LoadErrorKind, Project, load};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("mz-project-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn write(&self, leaf: &str, src: &str) {
        fs::write(self.0.join(leaf), src).unwrap();
    }
    fn path(&self, leaf: &str) -> PathBuf {
        self.0.join(leaf)
    }
    fn load(&self, leaf: &str) -> Project {
        load(Path::new(&self.path(leaf))).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn closure_is_entry_first_transitive_deduplicated_and_preserves_source() {
    let d = Fixture::new();
    d.write("main.mz", "## Header\nprogram main\n  import beta\n  import alpha\n  fn main\n    print(\"import ignored\")\n  end fn main\nend program main\n");
    let beta = "module beta\n  import leaf\n  public fn value: float\n    return 2.5\n  end fn value\nend module beta\n";
    d.write("beta.mz", beta);
    d.write(
        "alpha.mz",
        "module alpha\n  import leaf\nend module alpha\n",
    );
    d.write("leaf.mz", "module leaf\nend module leaf\n");
    fs::write(d.path("ignored.mz"), [0xff]).unwrap();
    let project = d.load("main.mz");
    assert!(project.diagnostics.is_empty(), "{:?}", project.diagnostics);
    assert_eq!(project.entry, "main.mz");
    assert_eq!(
        project
            .files
            .iter()
            .map(|f| f.file.as_str())
            .collect::<Vec<_>>(),
        ["main.mz", "alpha.mz", "beta.mz", "leaf.mz"]
    );
    assert_eq!(project.files[0].kind, FileKind::Program);
    assert_eq!(project.files[2].source, beta);
    assert_eq!(project.files[0].imports[0].span.start_line, 3);
    assert_eq!(project.files[0].imports[0].span.start_col, 10);
    assert_eq!(d.load("alpha.mz").files.len(), 2);
}

#[test]
fn cycles_have_canonical_rotation_and_no_duplicate_shared_load() {
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n import zed\n import alpha\nend program main\n",
    );
    d.write("zed.mz", "module zed\n import alpha\nend module zed\n");
    d.write("alpha.mz", "module alpha\n import zed\nend module alpha\n");
    let p = d.load("main.mz");
    assert_eq!(p.files.len(), 3);
    assert_eq!(p.diagnostics.len(), 1);
    assert_eq!(p.diagnostics[0].kind, LoadErrorKind::Cycle);
    assert_eq!(p.diagnostics[0].file, "alpha.mz");
    assert_eq!(p.diagnostics[0].say, "import cycle: alpha -> zed -> alpha");
}

#[test]
fn rejects_missing_dotted_duplicate_program_and_mismatched_names() {
    let d = Fixture::new();
    d.write("main.mz", "program main\n import missing\n import nested.inner\n import valid\n import valid\n import wrong\n import executable\nend program main\n");
    d.write("valid.mz", "module valid\nend module valid\n");
    d.write("wrong.mz", "module other\nend module other\n");
    d.write(
        "executable.mz",
        "program executable\nend program executable\n",
    );
    let p = d.load("main.mz");
    assert_eq!(p.files.len(), 2);
    assert_eq!(
        p.diagnostics
            .iter()
            .map(|d| (d.file.as_str(), d.kind, d.span.start_line))
            .collect::<Vec<_>>(),
        [
            ("main.mz", LoadErrorKind::Import, 2),
            ("main.mz", LoadErrorKind::Import, 3),
            ("main.mz", LoadErrorKind::DuplicateImport, 5),
            ("main.mz", LoadErrorKind::ProgramImport, 7),
            ("wrong.mz", LoadErrorKind::Declaration, 1)
        ]
    );
}

#[test]
fn body_does_not_expand_the_import_closure() {
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n fn main\n  import unread\n end fn main\nend program main\n",
    );
    fs::write(d.path("unread.mz"), [0xff]).unwrap();
    let p = d.load("main.mz");
    assert_eq!(p.files.len(), 1);
    assert!(p.diagnostics.is_empty()); // The body parser will diagnose this later.
}

#[cfg(unix)]
#[test]
fn a_symlink_is_not_an_importable_sibling() {
    let d = Fixture::new();
    let outside = Fixture::new();
    d.write("main.mz", "program main\n import link\nend program main\n");
    outside.write("link.mz", "module link\nend module link\n");
    std::os::unix::fs::symlink(outside.path("link.mz"), d.path("link.mz")).unwrap();
    let p = d.load("main.mz");
    assert_eq!(p.files.len(), 1);
    assert_eq!(p.diagnostics[0].kind, LoadErrorKind::Import);
}

#[test]
fn a_program_cannot_import_itself() {
    let d = Fixture::new();
    d.write("main.mz", "program main\n import main\nend program main\n");
    let p = d.load("main.mz");
    assert_eq!(p.diagnostics[0].kind, LoadErrorKind::ProgramImport);
}

#[test]
fn missing_import_guess_does_not_read_the_suggested_file() {
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n import geomtery\nend program main\n",
    );
    fs::write(d.path("geometry.mz"), [0xff]).unwrap();
    let p = d.load("main.mz");
    assert_eq!(p.files.len(), 1);
    assert_eq!(p.diagnostics.len(), 1);
    let fix = p.diagnostics[0].fix.as_ref().unwrap();
    assert_eq!(fix.replace, "geometry");
    assert_eq!(
        fix.confidence,
        mzizi_lang_compiler::diagnostic::Confidence::Guess
    );
}

#[test]
fn actual_module_ast_has_native_bodies_and_only_top_level_exports() {
    use mzizi_lang_compiler::parse::{ExportKind, parse_project_file};
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n import geometry\n fn main\n   print(1)\n end fn main\nend program main\n",
    );
    d.write("geometry.mz", "module geometry\n public fn area(w: float, h: float): float\n   return w * h\n end fn area\n public record point\n   field x: float\n   field y: float\n end\n public enum direction\n   north\n   south\n end\n fn helper(p: point): float\n   return p.x\n end fn helper\nend module geometry\n");
    let project = d.load("main.mz");
    assert!(project.diagnostics.is_empty());
    let entry = parse_project_file(&project.files[0]);
    assert!(entry.diagnostics.is_empty(), "{:?}", entry.diagnostics);
    assert_eq!(entry.syntax.imports, project.files[0].imports);
    let module = parse_project_file(&project.files[1]);
    assert!(module.diagnostics.is_empty(), "{:?}", module.diagnostics);
    assert!(module.syntax.errors.is_empty());
    assert_eq!(
        module
            .syntax
            .exports
            .iter()
            .map(|e| (e.kind, e.name.as_str()))
            .collect::<Vec<_>>(),
        [
            (ExportKind::Function, "area"),
            (ExportKind::Record, "point"),
            (ExportKind::Enum, "direction")
        ]
    );
    assert_eq!(module.syntax.exports[0].span.start_line, 2);
    let body = module.body.unwrap();
    assert_eq!(body.name, "geometry");
    assert_eq!(body.fns.len(), 2);
    assert_eq!(body.fns[1].name, "helper");
    assert_eq!(body.records[0].name, "point");
    assert_eq!(body.enums[0].name, "direction");
    assert!(body.fns[0].body.len() == 1);
}

#[test]
fn contextual_words_remain_usable_as_local_identifiers() {
    use mzizi_lang_compiler::parse::parse_project_file;
    let d = Fixture::new();
    d.write("module_words.mz", "module module_words\n public fn sum: int\n   let public = 1\n   let import = 2\n   let module = 3\n   return public + import + module\n end fn sum\nend module module_words\n");
    let p = d.load("module_words.mz");
    let m = parse_project_file(&p.files[0]);
    assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
    assert!(m.syntax.errors.is_empty());
    assert_eq!(m.body.unwrap().fns[0].body.len(), 4);
}

#[test]
fn project_parser_rejects_late_import_public_program_and_module_main() {
    use mzizi_lang_compiler::parse::{ProjectSyntaxErrorKind, parse_project_file};
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n public fn main\n end fn main\n import late\nend program main\n",
    );
    let p = d.load("main.mz");
    let main = parse_project_file(&p.files[0]);
    assert!(main.syntax.exports.is_empty());
    assert_eq!(
        main.syntax
            .errors
            .iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>(),
        [
            ProjectSyntaxErrorKind::Public,
            ProjectSyntaxErrorKind::Import
        ]
    );
    d.write(
        "library.mz",
        "module library\n fn main\n end fn main\nend module library\n",
    );
    let library = d.load("library.mz");
    let parsed = parse_project_file(&library.files[0]);
    assert_eq!(
        parsed.syntax.errors[0].kind,
        ProjectSyntaxErrorKind::ModuleMain
    );
}

#[test]
fn wrong_module_closer_is_diagnosed_at_the_original_source() {
    use mzizi_lang_compiler::parse::parse_project_file;
    let d = Fixture::new();
    d.write(
        "geometry.mz",
        "module geometry\n public fn area: int\n   return 1\n end fn area\nend program geometry\n",
    );
    let p = d.load("geometry.mz");
    let parsed = parse_project_file(&p.files[0]);
    assert_eq!(parsed.diagnostics.len(), 1, "{:?}", parsed.diagnostics);
    assert_eq!(parsed.diagnostics[0].span.start_line, 5);
    assert_eq!(
        parsed.diagnostics[0].fix.as_ref().unwrap().replace,
        "module"
    );
}

#[test]
fn qualified_resolution_uses_direct_imports_and_actual_exports() {
    use mzizi_lang_compiler::project::{Declaration, ResolveExportError, parse_loaded};
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n import alpha\n import beta\n fn main\n end fn main\nend program main\n",
    );
    d.write("alpha.mz", "module alpha\n import leaf\n public fn value: int\n   return 1\n end fn value\n fn hidden: int\n   return 2\n end fn hidden\n public record point\n   field x: float\n end\nend module alpha\n");
    d.write(
        "beta.mz",
        "module beta\n public fn value: float\n   return 2.5\n end fn value\nend module beta\n",
    );
    d.write(
        "leaf.mz",
        "module leaf\n public fn secret: int\n   return 3\n end fn secret\nend module leaf\n",
    );
    let parsed = parse_loaded(&d.load("main.mz"));
    match parsed.resolve_export("main.mz", "alpha", "value").unwrap() {
        Declaration::Function(f) => {
            assert_eq!(f.ret.unwrap().ty, mzizi_lang_compiler::expr::Ty::Int)
        }
        other => panic!("expected function, got {other:?}"),
    }
    match parsed.resolve_export("main.mz", "beta", "value").unwrap() {
        Declaration::Function(f) => {
            assert_eq!(f.ret.unwrap().ty, mzizi_lang_compiler::expr::Ty::Float)
        }
        other => panic!("expected function, got {other:?}"),
    }
    assert!(matches!(
        parsed.resolve_export("main.mz", "alpha", "point"),
        Ok(Declaration::Record(_))
    ));
    assert_eq!(
        parsed.resolve_export("main.mz", "alpha", "hidden"),
        Err(ResolveExportError::PrivateName)
    );
    assert_eq!(
        parsed.resolve_export("main.mz", "alpha", "unknown"),
        Err(ResolveExportError::UnknownName)
    );
    assert_eq!(
        parsed.resolve_export("main.mz", "leaf", "secret"),
        Err(ResolveExportError::NotImported)
    );
    assert!(matches!(
        parsed.resolve_export("alpha.mz", "leaf", "secret"),
        Ok(Declaration::Function(_))
    ));
    assert_eq!(
        parsed.resolve_export("unknown.mz", "alpha", "value"),
        Err(ResolveExportError::UnknownImporter)
    );
}

#[test]
fn resolution_does_not_accept_ambiguous_or_invalid_declaration_trees() {
    use mzizi_lang_compiler::project::{ResolveExportError, parse_loaded};
    let d = Fixture::new();
    d.write(
        "main.mz",
        "program main\n import one\n fn main\n end fn main\nend program main\n",
    );
    d.write("one.mz", "module one\n public fn value: int\n   return 1\n end fn value\n fn value: int\n   return 2\n end fn value\nend module one\n");
    let parsed = parse_loaded(&d.load("main.mz"));
    assert_eq!(
        parsed.resolve_export("main.mz", "one", "value"),
        Err(ResolveExportError::AmbiguousName)
    );
    d.write(
        "one.mz",
        "module one\n public fn main\n end fn main\nend module one\n",
    );
    let parsed = parse_loaded(&d.load("main.mz"));
    assert_eq!(
        parsed.resolve_export("main.mz", "one", "main"),
        Err(ResolveExportError::InvalidProject)
    );
}
