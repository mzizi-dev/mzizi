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

#[test]
fn qualified_ast_references_resolve_with_unique_nominal_identity() {
    use mzizi_lang_compiler::{
        expr::{ExprKind, Ty},
        parse::QualifiedUse,
        program::StmtKind,
        project::parse_loaded,
    };
    let d = Fixture::new();
    d.write("main.mz", "program main\n import geo\n import other\n fn main\n   let p: geo.point = geo.point(x = 1.0)\n   let q: other.point = other.point(x = 2.0)\n   let state: geo.direction = geo.direction.north\n   print(geo.measure(p))\n   print(\"{geo.measure(p)}\")\n   print(p.x)\n end fn main\nend program main\n");
    d.write("geo.mz", "module geo\n public record point\n   field x: float\n end\n public enum direction\n   north\n   south\n end\n public fn measure(p: point): float\n   return p.x\n end fn measure\nend module geo\n");
    d.write(
        "other.mz",
        "module other\n public record point\n   field x: float\n end\nend module other\n",
    );
    let parsed = parse_loaded(&d.load("main.mz"));
    let entry = &parsed.files[0];
    assert!(entry.diagnostics.is_empty(), "{:?}", entry.diagnostics);
    assert!(
        parsed.reference_errors().is_empty(),
        "{:?}",
        parsed.reference_errors()
    );
    let refs = &entry.syntax.references;
    assert_eq!(
        refs.iter()
            .filter(|r| r.usage == QualifiedUse::Type)
            .count(),
        3
    );
    assert_eq!(
        refs.iter()
            .filter(|r| r.usage == QualifiedUse::Call)
            .count(),
        2
    );
    assert_eq!(
        refs.iter()
            .filter(|r| r.usage == QualifiedUse::Record)
            .count(),
        2
    );
    assert_eq!(
        refs.iter()
            .filter(|r| r.usage == QualifiedUse::Variant)
            .count(),
        1
    );
    let body = &entry.body.as_ref().unwrap().fns[0].body;
    let StmtKind::Bind {
        ty: Some(p_ty),
        value: p,
        ..
    } = &body[0].kind
    else {
        panic!("missing binding")
    };
    let StmtKind::Bind { ty: Some(q_ty), .. } = &body[1].kind else {
        panic!("missing binding")
    };
    assert_ne!(p_ty.ty, q_ty.ty);
    assert_eq!(p_ty.ty.name(), "geo.point");
    assert_eq!(q_ty.ty.name(), "other.point");
    assert!(matches!(&p.kind, ExprKind::Record{name,..} if name == "geo.point"));
    let sig = parsed
        .function_signature("main.mz", "geo", "measure")
        .unwrap();
    assert_eq!(sig.params, [p_ty.ty]);
    assert_eq!(sig.ret, Ty::Float);
    assert_eq!(
        refs.iter()
            .find(|r| r.usage == QualifiedUse::Call)
            .unwrap()
            .span
            .start_line,
        8
    );
}

#[test]
fn actual_qualified_uses_reject_private_unknown_and_wrong_kind() {
    use mzizi_lang_compiler::{
        parse::QualifiedUse,
        project::{ResolveExportError, parse_loaded},
    };
    let d = Fixture::new();
    d.write("main.mz", "program main\n import lib\n fn main\n   lib.hidden()\n   lib.missing()\n   let n: lib.answer = 1\n   let x: unimported.point = 2\n end fn main\nend program main\n");
    d.write("lib.mz", "module lib\n fn hidden\n end fn hidden\n public fn answer: int\n   return 42\n end fn answer\nend module lib\n");
    let parsed = parse_loaded(&d.load("main.mz"));
    assert!(
        parsed.files[0].diagnostics.is_empty(),
        "{:?}",
        parsed.files[0].diagnostics
    );
    let errors = parsed.reference_errors();
    assert_eq!(
        errors
            .iter()
            .map(|e| (e.reference.usage, e.error, e.reference.span.start_line))
            .collect::<Vec<_>>(),
        [
            (QualifiedUse::Call, ResolveExportError::PrivateName, 4),
            (QualifiedUse::Call, ResolveExportError::UnknownName, 5),
            (QualifiedUse::Type, ResolveExportError::WrongKind, 6),
            (QualifiedUse::Type, ResolveExportError::NotImported, 7)
        ]
    );
}

#[test]
fn nested_signature_nominal_ids_remain_distinct() {
    use mzizi_lang_compiler::{
        expr::{Ty, intern},
        project::qualify_type,
    };
    let local = Ty::list(Ty::Record(intern("point")));
    assert_ne!(qualify_type("a", local), qualify_type("b", local));
    let imported = Ty::list(Ty::Record(intern("a.point")));
    assert_eq!(qualify_type("b", imported), imported);
}

#[test]
fn actual_existing_body_checker_accepts_public_calls_and_reports_wrong_nominal_type() {
    use mzizi_lang_compiler::{
        diagnostic::Severity,
        project::{check_bodies, parse_loaded},
    };
    let d = Fixture::new();
    d.write("main.mz", "program main\n import geo\n import other\n fn main\n   let p: geo.point = geo.point(x = 1.0)\n   print(geo.measure(p))\n   print(p.x)\n   let q: other.point = other.point(x = 2.0)\n   print(q.x)\n end fn main\nend program main\n");
    d.write("geo.mz", "module geo\n public record point\n   field x: float\n end\n public fn measure(p: point): float\n   return p.x\n end fn measure\nend module geo\n");
    d.write(
        "other.mz",
        "module other\n public record point\n   field x: float\n end\nend module other\n",
    );
    let project = d.load("main.mz");
    let parsed = parse_loaded(&project);
    let diagnostics = check_bodies(&project, &parsed).unwrap();
    assert!(
        !diagnostics.iter().any(|d| d.severity == Severity::Error),
        "{diagnostics:?}"
    );
    d.write("main.mz", "program main\n import geo\n import other\n fn main\n   let q: other.point = other.point(x = 2.0)\n   print(geo.measure(q))\n end fn main\nend program main\n");
    let project = d.load("main.mz");
    let errors = check_bodies(&project, &parse_loaded(&project)).unwrap();
    assert!(
        errors.iter().any(|d| d.code == "MZ0905"
            && d.file == "main.mz"
            && d.say.contains("geo.point")
            && d.say.contains("other.point")),
        "{errors:?}"
    );
}

#[test]
fn wrong_cross_file_argument_and_module_body_errors_keep_file_identity() {
    use mzizi_lang_compiler::project::{check_bodies, parse_loaded};
    let d = Fixture::new();
    d.write("main.mz","program main\n import lib\n fn main\n   print(lib.answer(\"bad\"))\n end fn main\nend program main\n");
    d.write("lib.mz","module lib\n public fn answer(x: int): int\n   return \"bad\"\n end fn answer\nend module lib\n");
    let p = d.load("main.mz");
    let errors = check_bodies(&p, &parse_loaded(&p)).unwrap();
    assert!(
        errors
            .iter()
            .any(|d| d.code == "MZ0905" && d.file == "main.mz"),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|d| d.file == "lib.mz" && d.span.start_line == 3),
        "{errors:?}"
    );
    assert!(
        !errors.iter().any(|d| d.code == "MZ0902"),
        "module must not need main: {errors:?}"
    );
}

#[test]
fn imported_enum_variant_does_not_leak_as_bare_name() {
    use mzizi_lang_compiler::{
        diagnostic::Severity,
        project::{check_bodies, parse_loaded},
    };
    let d = Fixture::new();
    d.write(
        "lib.mz",
        "module lib\n public enum color\n   red\n   green\n end\nend module lib\n",
    );
    d.write("main.mz","program main\n import lib\n fn main\n   let c: lib.color = lib.color.red\n   print(c is lib.color.red)\n end fn main\nend program main\n");
    let p = d.load("main.mz");
    let errors = check_bodies(&p, &parse_loaded(&p)).unwrap();
    assert!(
        !errors.iter().any(|d| d.severity == Severity::Error),
        "{errors:?}"
    );
    d.write("main.mz","program main\n import lib\n fn main\n   let c: lib.color = red\n   print(c is lib.color.red)\n end fn main\nend program main\n");
    let p = d.load("main.mz");
    let errors = check_bodies(&p, &parse_loaded(&p)).unwrap();
    assert!(
        errors
            .iter()
            .any(|d| d.severity == Severity::Error && d.file == "main.mz"),
        "{errors:?}"
    );
}

#[test]
fn imported_namespace_cannot_be_shadowed_by_a_parameter_or_local() {
    use mzizi_lang_compiler::project::{check_bodies, parse_loaded};
    let d = Fixture::new();
    d.write(
        "lib.mz",
        "module lib\n public fn answer: int\n   return 1\n end fn answer\nend module lib\n",
    );
    d.write("main.mz","program main\n import lib\n fn f(lib: int): int\n   return lib\n end fn f\n fn main\n   let lib = 2\n   print(lib.answer())\n end fn main\nend program main\n");
    let p = d.load("main.mz");
    let errors = check_bodies(&p, &parse_loaded(&p)).unwrap();
    assert!(
        errors
            .iter()
            .any(|d| d.span.start_line == 3 && d.say.contains("imported module")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|d| d.span.start_line == 7 && d.say.contains("imported module")),
        "{errors:?}"
    );
}

#[test]
fn real_rust_modules_build_and_run_with_one_runtime_and_public_exports() {
    use mzizi_lang_compiler::run::{build, lower_project, write};
    let d = Fixture::new();
    d.write("app.mz","program app\n import geo\n import other\n fn main\n   let p: geo.point = geo.point(x = 3.0)\n   let q: other.point = other.point(x = 2.0)\n   print(geo.measure(p))\n   print(p.double())\n   print(q.x)\n   print(geo.direction.north)\n end fn main\nend program app\n");
    d.write("geo.mz","module geo\n import arithmetic\n public record point\n   field x: float\n   fn double: float\n     return self.x * 2.0\n   end fn double\n end\n public enum direction\n   north\n   south\n end\n public fn measure(p: point): float\n   return arithmetic.twice(p.x) + scale()\n end fn measure\n fn scale: float\n   return 1.0\n end fn scale\nend module geo\n");
    d.write(
        "other.mz",
        "module other\n public record point\n   field x: float\n end\nend module other\n",
    );
    d.write("arithmetic.mz","module arithmetic\n public fn twice(x: float): float\n   return x * 2.0\n end fn twice\nend module arithmetic\n");
    let project = d.load("app.mz");
    let package = lower_project(&project).unwrap();
    assert_eq!(package, lower_project(&project).unwrap());
    assert_eq!(
        package
            .files
            .iter()
            .filter(|(_, src)| src.contains("fn mz_trap("))
            .count(),
        1
    );
    let geo = package
        .files
        .iter()
        .find(|(leaf, _)| leaf == "src/geo.rs")
        .unwrap();
    assert!(
        geo.1.contains("pub struct Point")
            && geo.1.contains("pub fn measure")
            && geo.1.contains("pub fn m_double")
            && geo.1.contains("\nfn scale(")
    );
    assert!(geo.1.contains("crate::arithmetic::twice"));
    let target = d.path("package");
    write(&package, &target).unwrap();
    let binary = build(&package, &target, false).unwrap();
    let output = std::process::Command::new(binary).output().unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "7.0\n6.0\n2.0\nnorth\n"
    );
}

#[test]
fn generated_module_trap_reports_origin_and_private_imports_never_lower() {
    use mzizi_lang_compiler::run::{ProjectLowerError, build, lower_project, write};
    let d = Fixture::new();
    d.write("app.mz","program app\n import lib\n fn main\n   print(lib.divide(0))\n end fn main\nend program app\n");
    d.write("lib.mz","module lib\n public fn divide(n: int): int\n   return 1 / n\n end fn divide\n fn hidden: int\n   return 1\n end fn hidden\nend module lib\n");
    let package = lower_project(&d.load("app.mz")).unwrap();
    let target = d.path("package");
    write(&package, &target).unwrap();
    let output = std::process::Command::new(build(&package, &target, false).unwrap())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("MZ0991 at lib.mz:3:")
    );
    d.write("app.mz","program app\n import lib\n fn main\n   print(lib.hidden())\n end fn main\nend program app\n");
    assert!(matches!(
        lower_project(&d.load("app.mz")),
        Err(ProjectLowerError::Check(_))
    ));
}

#[test]
fn project_manifest_removes_only_unmodified_stale_generated_files() {
    use mzizi_lang_compiler::run::{lower_project, write};
    let d = Fixture::new();
    d.write("app.mz","program app\n import unused\n import edited\n fn main\n   print(1)\n end fn main\nend program app\n");
    d.write(
        "unused.mz",
        "module unused\n public fn value: int\n   return 1\n end fn value\nend module unused\n",
    );
    d.write(
        "edited.mz",
        "module edited\n public fn other: int\n   return 2\n end fn other\nend module edited\n",
    );
    let out = d.path("package");
    let first = lower_project(&d.load("app.mz")).unwrap();
    write(&first, &out).unwrap();
    assert!(out.join("mz-manifest.txt").exists());
    fs::write(out.join("src/notes.rs"), "unrelated").unwrap();
    fs::write(out.join("src/edited.rs"), "hand edited").unwrap();
    d.write(
        "app.mz",
        "program app\n fn main\n   print(1)\n end fn main\nend program app\n",
    );
    let second = lower_project(&d.load("app.mz")).unwrap();
    write(&second, &out).unwrap();
    assert!(!out.join("src/unused.rs").exists());
    assert_eq!(
        fs::read_to_string(out.join("src/edited.rs")).unwrap(),
        "hand edited"
    );
    assert_eq!(
        fs::read_to_string(out.join("src/notes.rs")).unwrap(),
        "unrelated"
    );
    let expected = second
        .files
        .iter()
        .find(|(n, _)| n == "mz-manifest.txt")
        .unwrap()
        .1
        .as_str();
    assert_eq!(
        fs::read_to_string(out.join("mz-manifest.txt")).unwrap(),
        expected
    );
    write(&second, &out).unwrap();
}

#[test]
fn project_manifest_rejects_traversal_and_unowned_output() {
    use mzizi_lang_compiler::run::{lower_project, write};
    let d = Fixture::new();
    d.write(
        "app.mz",
        "program app\n fn main\n   print(1)\n end fn main\nend program app\n",
    );
    let p = lower_project(&d.load("app.mz")).unwrap();
    let out = d.path("package");
    fs::create_dir_all(out.join("src")).unwrap();
    fs::write(out.join("src/main.rs"), "foreign").unwrap();
    assert!(write(&p, &out).is_err());
    assert_eq!(
        fs::read_to_string(out.join("src/main.rs")).unwrap(),
        "foreign"
    );
    assert!(!out.join("Cargo.toml").exists());
    let sentinel = d.path("sentinel");
    fs::write(&sentinel, "keep").unwrap();
    fs::write(
        out.join("mz-manifest.txt"),
        format!("mz-generated-files-v1\n{}\t../sentinel\n", "0".repeat(64)),
    )
    .unwrap();
    assert!(write(&p, &out).is_err());
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "keep");
}

#[cfg(unix)]
#[test]
fn project_manifest_refuses_symlinked_output_children() {
    use mzizi_lang_compiler::run::{lower_project, write};
    let d = Fixture::new();
    d.write(
        "app.mz",
        "program app\n fn main\n   print(1)\n end fn main\nend program app\n",
    );
    let p = lower_project(&d.load("app.mz")).unwrap();
    let out = d.path("package");
    fs::create_dir_all(&out).unwrap();
    let other = Fixture::new();
    std::os::unix::fs::symlink(&other.0, out.join("src")).unwrap();
    assert!(write(&p, &out).is_err());
    assert!(!other.path("main.rs").exists());
    assert!(!out.join("Cargo.toml").exists());
}

#[test]
fn reserved_cargo_module_names_have_distinct_real_files() {
    use mzizi_lang_compiler::run::{build, lower_project, write};
    let d = Fixture::new();
    d.write("app.mz","program app\n import lib\n fn main\n   print(lib.value())\n end fn main\nend program app\n");
    d.write(
        "lib.mz",
        "module lib\n import main\n public fn value: int\n   return 3 + main.value()\n end fn value\nend module lib\n",
    );
    d.write(
        "main.mz",
        "module main\n public fn value: int\n   return 4\n end fn value\nend module main\n",
    );
    let p = lower_project(&d.load("app.mz")).unwrap();
    assert!(p.files.iter().any(|(n, _)| n == "src/modules/main.rs"));
    assert!(p.files.iter().any(|(n, _)| n == "src/modules/lib.rs"));
    let out = d.path("package");
    write(&p, &out).unwrap();
    let output = std::process::Command::new(build(&p, &out, false).unwrap())
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"7\n");
}

#[test]
fn transitive_public_nominal_return_is_inferred_but_not_implicitly_imported() {
    use mzizi_lang_compiler::run::{ProjectLowerError, build, lower_project, write};
    let d = Fixture::new();
    d.write("app.mz","program app\n import factory\n fn main\n   let p = factory.make()\n   print(p.x)\n end fn main\nend program app\n");
    d.write("factory.mz","module factory\n import geo\n public fn make: geo.point\n   return geo.point(x = 3.0)\n end fn make\nend module factory\n");
    d.write(
        "geo.mz",
        "module geo\n public record point\n   field x: float\n end\nend module geo\n",
    );
    let p = lower_project(&d.load("app.mz")).unwrap();
    let out = d.path("package");
    write(&p, &out).unwrap();
    let result = std::process::Command::new(build(&p, &out, false).unwrap())
        .output()
        .unwrap();
    assert_eq!(result.stdout, b"3.0\n");
    d.write("app.mz","program app\n import factory\n fn main\n   let p: geo.point = factory.make()\n   print(p.x)\n end fn main\nend program app\n");
    assert!(matches!(
        lower_project(&d.load("app.mz")),
        Err(ProjectLowerError::Check(_))
    ));
}

#[test]
fn public_surface_cannot_expose_private_nominal_type() {
    use mzizi_lang_compiler::{
        project::BodyCheckError,
        run::{ProjectLowerError, lower_project},
    };
    let d = Fixture::new();
    d.write(
        "app.mz",
        "program app\n import factory\n fn main\n   print(1)\n end fn main\nend program app\n",
    );
    d.write("factory.mz","module factory\n record hidden\n   field x: float\n end\n public fn make: hidden\n   return hidden(x = 1.0)\n end fn make\nend module factory\n");
    assert!(matches!(
        lower_project(&d.load("app.mz")),
        Err(ProjectLowerError::Check(BodyCheckError::PrivateSurface))
    ));
}

#[cfg(unix)]
#[test]
fn updating_a_generated_file_does_not_modify_an_unrelated_hard_link() {
    use mzizi_lang_compiler::run::{lower_project, write};
    let d = Fixture::new();
    d.write(
        "app.mz",
        "program app\n fn main\n   print(1)\n end fn main\nend program app\n",
    );
    let out = d.path("package");
    write(&lower_project(&d.load("app.mz")).unwrap(), &out).unwrap();
    let original = fs::read(out.join("src/main.rs")).unwrap();
    let extra = d.path("keep.rs");
    fs::hard_link(out.join("src/main.rs"), &extra).unwrap();
    d.write(
        "app.mz",
        "program app\n fn main\n   print(2)\n end fn main\nend program app\n",
    );
    write(&lower_project(&d.load("app.mz")).unwrap(), &out).unwrap();
    assert_eq!(fs::read(extra).unwrap(), original);
    assert_ne!(fs::read(out.join("src/main.rs")).unwrap(), original);
}

#[test]
fn project_detection_preserves_ordinary_program_and_component_syntax() {
    use mzizi_lang_compiler::project::requires_project;
    assert!(!requires_project(
        "component card\n  prop title: text\n  view\n  end\nend component card\n"
    ));
    assert!(!requires_project("service api\nend service api\n"));
    assert!(!requires_project(
        "program p\n fn import\n end fn import\n fn main\n  import()\n  let public = 1\n  print(\"import geometry\")\n end fn main\nend program p\n"
    ));
    assert!(requires_project("module lib\nend module lib\n"));
    assert!(requires_project(
        "program p\n import geo.deep\n fn main\n end fn main\nend program p\n"
    ));
    assert!(requires_project(
        "program p\n public fn main\n end fn main\nend program p\n"
    ));
    assert!(requires_project(
        "program p\n fn main\n  import geo\n end fn main\nend program p\n"
    ));
}

#[test]
fn path_inspection_is_deterministic_and_names_real_sibling_diagnostics() {
    use mzizi_lang_compiler::project::{ProjectIssue, inspect_path};
    let d = Fixture::new();
    d.write("entry.mz","program entry\n import left\n import right\n fn main\n   print(left.value(\"bad\"))\n end fn main\nend program entry\n");
    d.write("left.mz","module left\n public fn value(n: int): int\n   return \"bad\"\n end fn value\nend module left\n");
    d.write(
        "right.mz",
        "module right\n public fn value: int\n   return true\n end fn value\nend module right\n",
    );
    let first = inspect_path(&d.path("entry.mz")).unwrap();
    let second = inspect_path(&d.path("entry.mz")).unwrap();
    assert_eq!(first.issues, second.issues);
    assert!(first.body_checked && !first.is_clean());
    let errors: Vec<_> = first.issues.iter().filter(|e| e.is_error()).collect();
    assert_eq!(
        errors.iter().map(|e| e.file()).collect::<Vec<_>>(),
        ["entry.mz", "left.mz", "right.mz"]
    );
    assert!(
        errors
            .iter()
            .all(|e| matches!(e, ProjectIssue::Diagnostic(_)))
    );
    d.write(
        "entry.mz",
        "program entry\n import missing\n fn main\n end fn main\nend program entry\n",
    );
    let missing = inspect_path(&d.path("entry.mz")).unwrap();
    assert!(!missing.body_checked && !missing.is_clean());
    assert!(matches!(missing.issues[0], ProjectIssue::Loader(_)));
    assert_eq!(missing.issues[0].code(), Some("MZ1002"));
}

#[test]
fn path_inspection_exposes_real_private_surface_location() {
    use mzizi_lang_compiler::project::{ProjectIssue, inspect_path};
    let d = Fixture::new();
    d.write(
        "entry.mz",
        "program entry\n import lib\n fn main\n end fn main\nend program entry\n",
    );
    d.write("lib.mz","module lib\n record secret\n   field x: int\n end\n public fn hidden: secret\n   return secret(x = 1)\n end fn hidden\nend module lib\n");
    let report = inspect_path(&d.path("entry.mz")).unwrap();
    assert!(!report.is_clean() && !report.body_checked);
    let issue = report
        .issues
        .iter()
        .find(|i| matches!(i, ProjectIssue::Surface(_)))
        .unwrap();
    assert_eq!(issue.file(), "lib.mz");
    assert_eq!(issue.span().start_line, 5);
    assert!(issue.message().contains("hidden"));
}

#[cfg(feature = "driver")]
#[test]
fn real_driver_checks_builds_and_runs_an_imported_module_from_path() {
    let d = Fixture::new();
    d.write("entry.mz","program entry\n import lib\n fn main\n   print(lib.twice(21))\n end fn main\nend program entry\n");
    d.write("lib.mz","module lib\n public fn twice(n: int): int\n   return n * 2\n end fn twice\nend module lib\n");
    let call = |args: &[&str], entry: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_mz-driver"))
            .args(args)
            .arg(d.path(entry))
            .env("MZ_CACHE_DIR", d.path("cache"))
            .output()
            .unwrap()
    };
    let checked = call(&["check"], "entry.mz");
    assert!(checked.status.success(), "{checked:?}");
    assert!(String::from_utf8_lossy(&checked.stdout).contains("2 project files"));
    let module_check = call(&["check"], "lib.mz");
    assert!(module_check.status.success(), "{module_check:?}");
    let target = d.path("out");
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .args(["build", "--out"])
        .arg(&target)
        .arg(d.path("entry.mz"))
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    assert!(target.join("src/modules/lib.rs").exists());
    assert!(target.join("mz-manifest.txt").exists());
    let ran = call(&["run"], "entry.mz");
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(ran.stdout, b"42\n");
    let nonexec = call(&["run"], "lib.mz");
    assert_eq!(nonexec.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&nonexec.stderr).contains("not an executable program"));
    let agent = call(&["check", "--agent"], "entry.mz");
    assert!(agent.status.success());
    assert!(String::from_utf8_lossy(&agent.stdout).contains("\"errors\":0"));
    assert!(agent.stderr.is_empty());
    d.write(
        "lib.mz",
        "module lib\n fn twice(n: int): int\n   return n * 2\n end fn twice\nend module lib\n",
    );
    let rejected = call(&["check"], "entry.mz");
    assert_eq!(rejected.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&rejected.stdout)
            .contains("qualified reference `lib.twice`: the declaration is private")
    );
    let rejected = call(&["run"], "entry.mz");
    assert_eq!(rejected.status.code(), Some(3));
    assert!(rejected.stdout.is_empty());
}

#[cfg(feature = "driver")]
#[test]
fn project_human_check_and_agent_report_the_same_exact_sibling_repairs() {
    let d = Fixture::new();
    d.write(
        "entry.mz",
        "program entry\n import lib\n fn main\n end fn main\nend program entry\n",
    );
    let source = "module lib\n record thing\n   public field x: int\n end\n fn bad\n   import missing\n   public let x = 1\n end fn bad\nend module lib\n";
    d.write("lib.mz", source);
    let call = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_mz-driver"))
            .args(args)
            .arg(d.path("entry.mz"))
            .output()
            .unwrap()
    };
    let human = call(&["check"]);
    assert_eq!(human.status.code(), Some(1));
    let human = String::from_utf8(human.stdout).unwrap();
    assert_eq!(human.matches("fix (Exact): \"\"").count(), 2, "{human}");
    assert!(human.contains("lib.mz:3:4: error [MZ1006]"), "{human}");
    assert!(human.contains("lib.mz:7:4: error [MZ1006]"), "{human}");

    let agent = call(&["check", "--agent"]);
    assert_eq!(agent.status.code(), Some(1));
    assert!(agent.stderr.is_empty());
    let agent = String::from_utf8(agent.stdout).unwrap();
    assert_eq!(
        agent.matches("\"confidence\":\"exact\"").count(),
        2,
        "{agent}"
    );
    assert!(agent.contains("\"exact_fixable\":2"), "{agent}");
    for line in [3, 7] {
        assert!(
            agent.lines().any(|d| {
                d.contains("\"file\":\"lib.mz\"")
                    && d.contains(&format!("\"span\":[{line},4,"))
                    && d.contains("\"code\":\"MZ1006\"")
                    && d.contains("\"replace\":\"\",\"confidence\":\"exact\"")
            }),
            "{agent}"
        );
    }
    assert_eq!(fs::read_to_string(d.path("lib.mz")).unwrap(), source);
}

#[test]
fn nested_import_and_public_member_are_typed_source_errors() {
    use mzizi_lang_compiler::{
        parse::ProjectSyntaxErrorKind,
        project::{ProjectIssue, inspect_path},
    };
    let d = Fixture::new();
    d.write("lib.mz","module lib\n record thing\n   public field x: int\n end\n fn bad\n   import missing\n   public let x = 1\n end fn bad\nend module lib\n");
    let report = inspect_path(&d.path("lib.mz")).unwrap();
    assert!(!report.is_clean());
    let issues: Vec<_> = report
        .issues
        .iter()
        .filter_map(|x| match x {
            ProjectIssue::Syntax { issue, .. } => Some((issue.kind, issue.span.start_line)),
            _ => None,
        })
        .collect();
    assert_eq!(
        issues,
        [
            (ProjectSyntaxErrorKind::Public, 3),
            (ProjectSyntaxErrorKind::Import, 6),
            (ProjectSyntaxErrorKind::Public, 7)
        ]
    );
    assert!(
        !report
            .issues
            .iter()
            .any(|i| matches!(i, ProjectIssue::Loader(_))),
        "a late import must never attempt to load missing.mz"
    );
}

#[test]
fn project_markers_map_real_rustc_lowering_error_and_keep_code_semantics() {
    use mzizi_lang_compiler::run::{RunError, build, lower_project, project_error_origin};
    let d = Fixture::new();
    d.write(
        "app.mz",
        "program app\n import geo\n fn main\n print(geo.value())\n end fn main\nend program app\n",
    );
    d.write(
        "geo.mz",
        "module geo\n public fn value: int\n return 42\n end fn value\nend module geo\n",
    );
    let mut package = lower_project(&d.load("app.mz")).unwrap();
    let geo = &mut package
        .files
        .iter_mut()
        .find(|(name, _)| name == "src/geo.rs")
        .unwrap()
        .1;
    assert!(geo.contains("// @mz geo.mz:3:2"));
    let lines: Vec<_> = geo.lines().collect();
    let marker = lines
        .iter()
        .position(|line| line.contains("// @mz geo.mz:3:2"))
        .unwrap();
    let generated_line = marker + 2;
    assert_eq!(
        project_error_origin(
            &package,
            &format!("error[E0308]: test\n --> src/geo.rs:{generated_line}:1")
        ),
        Some(("geo.mz".into(), 3, 2))
    );
    assert!(project_error_origin(&package, "error\n --> /tmp/not-owned.rs:1:1").is_none());
    assert_eq!(
        project_error_origin(
            &package,
            &format!(
                "error: test\n --> /tmp/not-owned.rs:1:1\n --> src/geo.rs:0:1\n --> src\\geo.rs:{generated_line}:1"
            )
        ),
        Some(("geo.mz".into(), 3, 2))
    );
    assert!(project_error_origin(&package, "error\n --> ../src/geo.rs:1:1").is_none());
    let out = d.path("fault-package");
    // Write the genuine package then inject an error in the generated code;
    // never change compiler production lowering or add a feature flag.
    mzizi_lang_compiler::run::write(&package, &out).unwrap();
    let source = out.join("src/geo.rs");
    let code = std::fs::read_to_string(&source).unwrap();
    let mut bad = code.lines().map(str::to_string).collect::<Vec<_>>();
    bad[marker + 1] = "    return missing_test_symbol;".into();
    std::fs::write(&source, bad.join("\n")).unwrap();
    let error = build(&package, &out, false).unwrap_err();
    assert!(
        !error.to_string().contains('\u{1b}'),
        "captured Cargo diagnostics must never carry ANSI escapes"
    );
    assert_eq!(
        project_error_origin(&package, &error.to_string()),
        Some(("geo.mz".into(), 3, 2)),
        "{error}"
    );

    // Syntax diagnostics need not have an error code. A sibling's generated
    // path is sufficient to classify this as a lowering fault, not Cargo I/O.
    bad[marker + 1] = "    return @;".into();
    std::fs::write(&source, bad.join("\n")).unwrap();
    let error = build(&package, &out, false).unwrap_err();
    assert!(matches!(&error, RunError::Build(_)), "{error}");
    assert_eq!(
        project_error_origin(&package, &error.to_string()),
        Some(("geo.mz".into(), 3, 2)),
        "{error}"
    );
}
