//! `mz build <module.mz> --out <dir> --lib` (RFC-0014 §6.7): a module, with what it imports,
//! as a Rust crate that Rust calls. The module is the registry's ticket card's rules
//! (`examples/components/registration`).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the repo")
        .to_path_buf()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mz-library-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn mz(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .args(args)
        .output()
        .expect("mz runs")
}

fn build(module: &Path, out: &Path) -> Output {
    mz(&[
        "build",
        module.to_str().expect("utf-8"),
        "--out",
        out.to_str().expect("utf-8"),
        "--lib",
    ])
}

fn text(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn rust_calls_the_ticket_cards_rules() {
    let dir = temp("rules");
    let lib = dir.join("rules");
    let out = build(
        &root().join("examples/components/registration/registration.mz"),
        &lib,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let crate_root = text(lib.join("src/lib.rs"));
    // Whole numbers, text and options need no `std`, and a float's text form is not there.
    assert!(crate_root.contains("#![no_std]\n#![forbid(unsafe_code)]"));
    assert!(crate_root.contains("pub mod registration;") && crate_root.contains("pub mod money;"));
    for absent in ["f64", "process::exit", "stdout", "fn main"] {
        assert!(!crate_root.contains(absent), "{absent}");
    }
    let rules = text(lib.join("src/registration.rs"));
    assert!(rules.contains(
        "pub fn start(p: &Props, tier: &Option<String>, quantity: Option<i64>) -> Choice {"
    ));
    assert!(
        rules.contains("\nfn tier_called("),
        "a private `fn` stays private"
    );

    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("SKIPPED: `cargo` is not on the path");
        return;
    }
    let app = dir.join("app");
    std::fs::create_dir_all(app.join("src")).expect("app");
    std::fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\nmz-registration = { path = \"../rules\" }\n",
    )
    .expect("manifest");
    std::fs::write(
        app.join("src/main.rs"),
        r#"use mz_registration::{money::Money, registration::{self, News, Props, Tier}};

fn main() {
    let tier = |id: &str, minor, remaining| Tier {
        id: id.into(), name: id.to_uppercase(), amount: Some(Money { minor, currency: "USD".into() }),
        words: String::new(), note: None, remaining, sold_out: false,
    };
    let props = Props {
        tiers: vec![tier("day", 1250, None), tier("vip", 9900, Some(2))], locale: "en-ZW".into(),
        min: 1, max: 10, disabled: false, sending: false, words: registration::english(),
    };
    let chosen = registration::choose(&props, &registration::start(&props, &None, Some(5)), "vip");
    assert_eq!((chosen.choice.quantity, chosen.news), (2, News::Changed));
    let total = registration::shown(&props, &chosen.choice).total.map(|t| t.words);
    println!("{} {}", total.unwrap_or_default(), chosen.say.unwrap_or_default());
    // A trap is a panic, which the caller can stop.
    std::panic::set_hook(Box::new(|info| println!("{}", info.payload_as_str().unwrap_or("?"))));
    let most = registration::Choice { tier: None, quantity: i64::MAX };
    let many = Props { max: i64::MAX, ..props };
    assert!(std::panic::catch_unwind(|| registration::step_by(&many, &most, 1)).is_err());
}
"#,
    )
    .expect("app");
    let run = Command::new("cargo")
        .args(["run", "--quiet", "--offline"])
        .current_dir(&app)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("cargo runs");
    let said = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(
        lines[0], "US$198.00 VIP chosen. Quantity 2, US$198.00",
        "{said}"
    );
    assert!(
        lines[1].starts_with("mz: trap MZ0991 at registration.mz:")
            && lines[1].ends_with("integer overflow in `c.quantity + change`"),
        "{said}"
    );
}

#[test]
fn a_float_or_print_brings_std_and_a_word_in_a_text_does_not() {
    let dir = temp("needs");
    let of = |name: &str, body: &str| {
        let file = dir.join(format!("{name}.mz"));
        std::fs::write(
            &file,
            format!(
                "module {name}\n  public fn f(n: int): text\n{body}  end fn f\nend module {name}\n"
            ),
        )
        .expect("write");
        let out = dir.join(name);
        let built = build(&file, &out);
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stdout)
        );
        text(out.join("src/lib.rs"))
    };
    let float = of("halves", "    return \"{n.to_float() / 2.0}\"\n");
    assert!(!float.contains("no_std") && float.contains("fn mz_float_text"));
    let prints = of("prints", "    print(n)\n    return \"\"\n");
    assert!(!prints.contains("no_std") && prints.contains("fn mz_print"));
    assert!(!prints.contains("process::exit") && !prints.contains("fn mz_float_text"));
    // Quoted words are text, not code.
    let words = of("words", "    return \"f64 mz_print( \\\" f64 {n}\"\n");
    assert!(words.contains("#![no_std]"));
    // A module may be called what the crate root's macros are.
    of("vec", "    return \"{[n, 1]}\"\n");
    let checked = Command::new("cargo")
        .args(["check", "--quiet", "--offline"])
        .current_dir(dir.join("vec"))
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("cargo runs");
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn a_program_is_not_a_library_and_a_module_is_not_a_program() {
    let dir = temp("kinds");
    let program = build(&root().join("examples/modules/main.mz"), &dir.join("a"));
    assert_eq!(program.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&program.stderr).contains("MZ1007"));
    let module = mz(&[
        "build",
        root()
            .join("examples/modules/geometry.mz")
            .to_str()
            .expect("utf-8"),
        "--out",
        dir.join("b").to_str().expect("utf-8"),
    ]);
    assert_eq!(module.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&module.stderr).contains("--lib"));
    let check = mz(&["check", "--lib", "examples/hello.mz"]);
    assert_eq!(check.status.code(), Some(2));
}
