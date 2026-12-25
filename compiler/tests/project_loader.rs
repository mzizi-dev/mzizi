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
