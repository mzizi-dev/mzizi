//! Options in a program (RFC-0013 §8, tracker row K3): `option(T)` as a type anywhere a type
//! goes, `none` as its missing value, a value where an option is expected, and reading one as
//! its value where it is known to be there.

use std::process::Command;

use mzizi_lang_compiler::check;
use mzizi_lang_compiler::diagnostic::Diagnostic;

fn found(src: &str) -> Vec<Diagnostic> {
    check(src, "t.mz").diagnostics
}

fn clean(src: &str) {
    let d = found(src);
    assert!(d.is_empty(), "{d:#?}\n{src}");
}

fn one(src: &str, code: &str) -> Diagnostic {
    let d = found(src);
    assert_eq!(d.len(), 1, "one diagnostic, for:\n{src}\n{d:#?}");
    assert_eq!(d[0].code, code, "{:#?}", d[0]);
    d[0].clone()
}

/// `body` as the body of `fn f(x: option(int), y: option(int)): <ret>`.
fn in_f(ret: &str, body: &str) -> String {
    let body: String = body.lines().map(|l| format!("    {l}\n")).collect();
    format!(
        "program t\n\n  fn f(x: option(int), y: option(int)): {ret}\n{body}  end fn f\n\n  fn main\n    print(\"{{f(1, none)}}\")\n  end fn main\n\nend program t\n"
    )
}

/// What `mz run` prints, or `None` without `cargo`.
fn run(name: &str, src: &str) -> Option<String> {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("SKIPPED: `cargo` is not on the path, so `mz run` cannot build anything");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("mz-options-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("t.mz");
    std::fs::write(&file, src).expect("write");
    let out = Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .args(["run", file.to_str().expect("utf-8")])
        .env("MZ_CACHE_DIR", dir.join("cache"))
        .output()
        .expect("mz runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8(out.stdout).expect("utf-8"))
}

#[test]
fn an_option_is_a_type_wherever_a_type_goes() {
    clean(
        "program t\n\n  record r\n    field a: option(int)\n    field b: option(list(text))\n  end\n\n  fn f(x: option(text)): option(r)\n    when x is none\n      return none\n    end\n    return r(a = none, b = [x])\n  end fn f\n\n  fn main\n    var n: option(int) = 3\n    n = none\n    let xs: list(option(int)) = [1, none]\n    print(xs)\n    print(n is none)\n    print(f(\"a\") is none)\n  end fn main\n\nend program t\n",
    );
}

#[test]
fn a_value_is_read_as_there_where_it_is_known_to_be() {
    for body in [
        // Inside the question, in its `else`, and after a guard that leaves.
        "when x is not none\n  return x + 1\nend\nreturn 0",
        "when x is none\n  return 0\nelse\n  return x + 1\nend",
        "when x is none\n  return 0\nend\nreturn x + 1",
        // `and`, `or`, `not`, and two options asked at once.
        "when x is not none and x > 1\n  return x\nend\nreturn 0",
        "when x is none or x > 1\n  return 0\nend\nreturn x",
        "when not (x is none or x < 1)\n  return x\nend\nreturn 0",
        "when x is none or y is none\n  return 0\nend\nreturn x + y",
        "when x is not none and y is not none\n  return x + y\nend\nreturn 0",
        // `else when` knows what the `when` above it found.
        "when x is none\n  return 0\nelse when x > 1\n  return x\nend\nreturn x + 1",
        // A `when` as a value.
        "let n = when x is none\n  0\nelse\n  x + 1\nend\nreturn n",
        // A name bound to it, and a loop that stops.
        "let z = x\nwhen z is none\n  return 0\nend\nreturn z",
        "var n = 0\nfor each i in range(0, to = 3)\n  when x is none\n    continue\n  end\n  n = n + x\nend\nreturn n",
    ] {
        clean(&in_f("int", body));
    }
}

#[test]
fn a_value_is_not_read_as_there_where_it_may_be_missing() {
    for body in [
        "return x + 1",
        "when x is none\n  return x\nend\nreturn 0",
        // Only one of two was found, by either.
        "when x is not none or y is not none\n  return x\nend\nreturn 0",
        // The guard does not leave.
        "when x is none\n  print(0)\nend\nreturn x",
        // The question was asked in a block that has ended.
        "when y is not none\n  when x is none\n    return 0\n  end\nend\nreturn x",
    ] {
        let d = found(&in_f("int", body));
        assert!(
            !d.is_empty() && d.iter().all(|d| ["MZ0710", "MZ0912"].contains(&d.code)),
            "{body}\n{d:#?}"
        );
    }
    let d = one(&in_f("int", "return x + 1"), "MZ0710");
    assert!(d.say.contains("is not none"), "{}", d.say);
}

#[test]
fn an_assignment_cannot_take_away_what_is_read_as_there() {
    let var = |inside: &str| {
        in_f(
            "int",
            &format!("var z = x\nwhen z is none\n  return 0\nend\n{inside}\nreturn z",),
        )
    };
    clean(&var("z = 4"));
    clean(&var("z = z + 1"));
    one(&var("z = none"), "MZ0710");
    one(&var("z = y"), "MZ0710");
    // A loop's body runs again after the assignment at its end.
    let d = found(&in_f(
        "int",
        "var z = x\nvar n = 0\nwhile z is not none\n  n = n + z\n  z = none\nend\nreturn n",
    ));
    assert!(d.iter().all(|d| d.code == "MZ0710"), "{d:#?}");
}

#[test]
fn none_needs_to_know_what_is_missing() {
    one(
        "program t\n  fn main\n    let x = none\n    print(1)\n  end fn main\nend program t\n",
        "MZ0961",
    );
    clean(
        "program t\n  fn main\n    let x: option(int) = none\n    print(x is none)\n  end fn main\nend program t\n",
    );
    // An `int` is never missing.
    one(
        "program t\n  fn main\n    let x = 1\n    print(x is none)\n  end fn main\nend program t\n",
        "MZ0912",
    );
}

#[test]
fn what_is_there_is_read_where_it_is_and_never_unwrapped() {
    let src = in_f("int", "when x is none\n  return 0\nend\nreturn x + 1");
    let (Some(mzizi_lang_compiler::parse::Program::Program(p)), _) =
        mzizi_lang_compiler::parse::parse_program(&src, "t.mz")
    else {
        panic!("not a program");
    };
    let main = mzizi_lang_compiler::run::lower(&p, "t.mz").files[1]
        .1
        .clone();
    assert!(main.contains("fn f(x: Option<i64>, y: Option<i64>) -> i64 {"));
    assert!(main.contains("return mz_add((*mz_there(&x)), 1i64, &MZ_AT_1);"));
    for banned in ["unwrap", "expect(", "panic!", "unsafe"] {
        assert!(!main.contains(banned), "the lowering holds `{banned}`");
    }
}

#[test]
fn a_lent_value_is_a_copy_to_whoever_keeps_it() {
    // A parameter and a loop's element are lent, and a `var` made from one is its own.
    let Some(out) = run(
        "lent",
        "program t\n\n  record r\n    field xs: list(int)\n    field name: text\n  end\n\n  fn main\n    let a = r(xs = [1], name = \"a\")\n    let b = grown(a)\n    print(a)\n    print(b)\n    var all = [a, b]\n    for each one in all\n      all.push(one with (name = \"{one.name}{one.name}\"))\n    end\n    print(all)\n    print(twice(\"ab\"))\n  end fn main\n\n  fn grown(of: r): r\n    var out = of\n    var xs = of.xs\n    xs.push(2)\n    out.xs = xs\n    out.name = \"{out.name}{of.name}!\"\n    return out\n  end fn grown\n\n  fn twice(s: text): text\n    var out = s\n    out = \"{out}{out}\"\n    for each c in s.chars()\n      out = \"{out}-{c}\"\n    end\n    return out\n  end fn twice\n\nend program t\n",
    ) else {
        return;
    };
    assert_eq!(
        out,
        "r(xs = [1], name = \"a\")\nr(xs = [1, 2], name = \"aa!\")\n[r(xs = [1], name = \"a\"), r(xs = [1, 2], name = \"aa!\"), r(xs = [1], name = \"aa\"), r(xs = [1, 2], name = \"aa!aa!\")]\nabab-a-b\n"
    );
}

#[test]
fn a_character_can_be_written_by_its_number() {
    let wrap = |t: &str| {
        format!("program t\n  fn main\n    print(\"{t}\")\n  end fn main\nend program t\n")
    };
    clean(&wrap("a\\u{a0}b \\u{1f39f}"));
    for wrong in ["\\u{}", "\\u{d800}", "\\u{110000}", "\\u{zz}", "\\u12"] {
        let d = found(&wrap(wrong));
        assert!(d.iter().any(|d| d.code == "MZ0917"), "{wrong}: {d:#?}");
    }
    let Some(out) = run("escape", &wrap("a\\u{a0}b \\u{1f39f}")) else {
        return;
    };
    assert_eq!(out, "a\u{a0}b \u{1f39f}\n");
}

#[test]
fn an_enum_columns_text_holds_an_escaped_character_and_an_escaped_brace() {
    let src = "program t\n  enum cur\n    euro sign \"\\u{20AC} \\{x\\}\"\n  end\n  fn main\n    print(cur.euro.sign)\n  end fn main\nend program t\n";
    clean(src);
    if let Some(out) = run("column", src) {
        assert_eq!(out, "€ {x}\n");
    }
    assert_eq!(found(&src.replace("\\{x", "{x"))[0].code, "MZ0302");
}

/// A collection that is not empty is not an option that is there, so nothing ends.
#[test]
fn a_record_whose_list_is_not_empty_can_be_replaced() {
    let src = "program t\n  record bag\n    field items: list(int)\n    field note: option(text)\n  end\n  fn main\n    var b = bag(items = [1, 2], note = none)\n    while b.items is not none\n      print(b.items.length())\n      b = bag(items = [], note = \"n\")\n    end\n    when b.note is not none\n      b.items = [3]\n      print(b)\n    end\n  end fn main\nend program t\n";
    clean(src);
    if let Some(out) = run("bag", src) {
        assert!(out.starts_with("2\n"), "{out}");
    }
    let taken = src.replace("b.items = [3]", "b = bag(items = [], note = none)");
    one(&taken, "MZ0710");
}

/// What is known to be there is changed where it is, so the option holds the change.
#[test]
fn what_is_there_can_be_changed() {
    let src = "program t\n  record p\n    field x: int\n    field l: list(int)\n    contract\n      always x >= 0\n    end\n  end\n  fn main\n    var l: option(list(int)) = [1]\n    var s: option(set(int)) = [1]\n    var m: option(map(text, int)) = [\"a\": 1]\n    var r: option(p) = p(x = 1, l = [])\n    when l is not none and s is not none and m is not none and r is not none\n      l.push(l.length())\n      l[0] = 5\n      s.insert(2)\n      s.remove(1)\n      m[\"b\"] = 2\n      r.x = r.x + 1\n      r.l = l\n    end\n    print(l otherwise [])\n    print(s otherwise [])\n    print(m otherwise [])\n    when r is not none\n      print(r.x)\n      print(r.l)\n    end\n  end fn main\nend program t\n";
    clean(src);
    if let Some(out) = run("changed", src) {
        assert_eq!(out, "[5, 1]\n[2]\n[\"a\": 1, \"b\": 2]\n2\n[5, 1]\n");
    }
}
