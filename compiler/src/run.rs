//! Lowering a `program` to Rust (RFC-0013 §14), and building and running it (`mz run`, §13).
//!
//! The generated package has **no dependencies**: a `Cargo.toml` and a `src/main.rs` that
//! uses only `std`. So `cargo build --offline` always works, and running a program needs no
//! network, unlike a service.
//!
//! What the lowering keeps true (§14.1, §14.3):
//!
//! - every Mzizi value is an owned Rust value; a read of a `text` binding is a `.clone()`, so
//!   a callee never changes its caller's bindings;
//! - integer `+ - * / %`, unary `-`, `pow` and `abs`, and `to_int` on a float, go through
//!   helpers that **trap** — one line on standard error naming the `.mz` file, line, column
//!   and the expression, then exit status 101 — rather than wrap or panic. A trap is an
//!   explicit check, not `overflow-checks`, so debug and release builds stop at the same
//!   place. Float arithmetic is Rust's `f64`, IEEE 754 exactly, and never traps (§4.2);
//! - a float prints through RFC-0013 §3.8's text form, whose code is `numbers/float_text.rs`
//!   emitted verbatim, the same function the compiler's own tests run;
//! - `print` writes with `writeln!` on a locked standard output and exits 141 when the write
//!   fails (a closed pipe), so it never panics;
//! - the generated code holds no `unwrap`, `expect`, `panic!`, indexing or `unsafe`;
//! - `main` runs on a thread with a 64 MiB stack.
//!
//! Nothing here claims the lowered code is fast.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::expr::{BinOp, Expr, ExprKind, TextPart, Ty, UnOp, canonical, fold};
use crate::numbers::FLOAT_TEXT_RUNTIME;
use crate::program::options::{after_guard, path, present};
use crate::program::{EnumDecl, FnDecl, Program, RecordDecl, Stmt, StmtKind};
use crate::text::{FLOAT_OPS_RUNTIME, OPS_RUNTIME};

mod collections;
pub mod component;
mod control;
mod docs;
mod door;
mod errors;
mod library;
mod manifest;
mod project;
mod records;
pub use door::Door;
pub use project::{ProjectLowerError, lower_folder, lower_library, lower_project};

/// The generated package, as `(relative path, contents)` pairs.
#[derive(Debug, PartialEq)]
pub struct Package {
    /// The program's name, for the package and binary name.
    pub name: String,
    /// `Cargo.toml` and `src/main.rs`.
    pub files: Vec<(String, String)>,
}

impl Package {
    /// The name of the binary `cargo build` produces.
    pub fn binary(&self) -> String {
        format!("mz-{}", self.name.replace('_', "-"))
    }
}

/// What the runtime allows: its helpers are emitted whole.
const ALLOW: &str = r#"// The runtime's helpers are emitted whole, a program may declare a `fn` it never calls
// or a `var` it never changes (MZ0924 is a warning), and `return` is how Mzizi returns.
// None of these is a defect, so an inherited `-D warnings` must not fail the build.
#![allow(unused, clippy::needless_return)]

"#;

/// Where a trap happened (RFC-0013 §14.3).
const AT_RUNTIME: &str = r#"/// Where a trap happened, in the `.mz` source.
struct MzAt {
    file: &'static str,
    line: u32,
    col: u32,
    text: &'static str,
}

"#;

/// A program's trap: one line on standard error, then exit status 101.
const TRAP_RUNTIME: &str = r#"/// RFC-0013 §4.3: a trap writes one line and exits 101. It is not a panic.
fn mz_trap(at: &MzAt, what: &str) -> ! {
    let mut err = ::std::io::stderr().lock();
    let _ = writeln!(
        err,
        "mz: trap MZ0991 at {}:{}:{}: {} in `{}`",
        at.file, at.line, at.col, what, at.text
    );
    ::std::process::exit(101)
}

"#;

/// Integer arithmetic that traps.
const INT_RUNTIME: &str = r#"fn mz_add(a: i64, b: i64, at: &MzAt) -> i64 {
    match a.checked_add(b) {
        Some(v) => v,
        None => mz_trap(at, "integer overflow"),
    }
}

fn mz_sub(a: i64, b: i64, at: &MzAt) -> i64 {
    match a.checked_sub(b) {
        Some(v) => v,
        None => mz_trap(at, "integer overflow"),
    }
}

fn mz_mul(a: i64, b: i64, at: &MzAt) -> i64 {
    match a.checked_mul(b) {
        Some(v) => v,
        None => mz_trap(at, "integer overflow"),
    }
}

/// Truncates toward zero, as RFC-0013 §4.1 specifies.
fn mz_div(a: i64, b: i64, at: &MzAt) -> i64 {
    if b == 0 {
        mz_trap(at, "integer division by zero")
    }
    match a.checked_div(b) {
        Some(v) => v,
        None => mz_trap(at, "integer overflow"),
    }
}

/// Takes the sign of the dividend, as RFC-0013 §4.1 specifies. Only a zero divisor traps:
/// `int` minimum `% -1` is 0, which fits, so it is `wrapping_rem`'s exact answer.
fn mz_rem(a: i64, b: i64, at: &MzAt) -> i64 {
    if b == 0 {
        mz_trap(at, "integer division by zero")
    }
    a.wrapping_rem(b)
}

fn mz_neg(a: i64, at: &MzAt) -> i64 {
    match a.checked_neg() {
        Some(v) => v,
        None => mz_trap(at, "integer overflow"),
    }
}

fn mz_abs(a: i64, at: &MzAt) -> i64 {
    match a.checked_abs() {
        Some(v) => v,
        None => mz_trap(at, "integer overflow"),
    }
}

/// `x.pow(n)` on `int` (RFC-0013 §4.4, §14.2): `checked_pow` takes a `u32`, so a negative
/// `n` traps, and above `u32::MAX` only `0`, `1` and `-1` have an answer that fits.
fn mz_pow(x: i64, n: i64, at: &MzAt) -> i64 {
    if n < 0 {
        mz_trap(at, "negative exponent")
    }
    match u32::try_from(n) {
        Ok(n) => match x.checked_pow(n) {
            Some(v) => v,
            None => mz_trap(at, "integer overflow"),
        },
        Err(_) => match x {
            0 | 1 => x,
            -1 => {
                if n % 2 == 0 {
                    1
                } else {
                    -1
                }
            }
            _ => mz_trap(at, "integer overflow"),
        },
    }
}

"#;

/// A float to an int. It needs `std`, as all of `f64`'s methods do.
const TO_INT_RUNTIME: &str = r#"/// `f.to_int()` (RFC-0013 §4.4): truncates toward zero; `nan`, the infinities and any value
/// outside `int` trap.
fn mz_to_int(x: f64, at: &MzAt) -> i64 {
    let t = x.trunc();
    if t.is_nan() || t < -9223372036854775808.0 || t >= 9223372036854775808.0 {
        mz_trap(at, "float to int out of range")
    }
    t as i64
}

"#;

/// Text methods that trap, and the text form of a value.
const TEXT_RUNTIME: &str = r#"/// `s.repeat(n)` (RFC-0013 §10): traps on a negative `n` or a result too long to hold.
fn mz_repeat(s: &str, n: i64, at: &MzAt) -> String {
    match mz_text_repeat(s, n) {
        Ok(v) => v,
        Err(what) => mz_trap(at, what),
    }
}

/// `s.split(sep)` (RFC-0013 §10): traps on an empty separator, which a literal one is
/// `MZ0915` for, so only a separator that is empty at run time gets here.
fn mz_split(s: &str, sep: &str, at: &MzAt) -> Vec<String> {
    match mz_text_split(s, sep) {
        Ok(v) => v,
        Err(what) => mz_trap(at, what),
    }
}

/// A value's text form (RFC-0013 §3.8), and its form inside a collection, where text is
/// quoted.
trait MzText {
    fn mz_text(&self) -> String;
    fn mz_text_in(&self) -> String {
        self.mz_text()
    }
}

"#;

/// A program's text form of an int.
const INT_IMPL_RUNTIME: &str = r#"impl MzText for i64 {
    fn mz_text(&self) -> String {
        self.to_string()
    }
}

"#;

/// A float's text form.
const FLOAT_IMPL_RUNTIME: &str = r#"impl MzText for f64 {
    fn mz_text(&self) -> String {
        mz_float_text(*self)
    }
}

"#;

/// The text forms of a bool and of text.
const TEXT_IMPLS_RUNTIME: &str = r#"impl MzText for bool {
    fn mz_text(&self) -> String {
        String::from(if *self { "true" } else { "false" })
    }
}

impl MzText for String {
    fn mz_text(&self) -> String {
        self.clone()
    }
    fn mz_text_in(&self) -> String {
        mz_quote(self)
    }
}

"#;

/// A program's `print`.
const PRINT_RUNTIME: &str = r#"/// `print`: one line on standard output. A closed pipe exits 141, the shell's status for
/// it, and never panics as the `println` macro would.
fn mz_print<T: MzText>(v: &T) {
    let mut out = ::std::io::stdout().lock();
    if writeln!(out, "{}", v.mz_text()).is_err() {
        ::std::process::exit(141);
    }
}

"#;

/// The thread `main` runs on.
const MAIN_RUNTIME: &str = r#"/// `main` runs on a thread with a 64 MiB stack, so deep recursion has room (§4.3).
fn main() {
    match ::std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(mz_main)
    {
        Ok(running) => {
            if running.join().is_err() {
                ::std::process::exit(101);
            }
        }
        Err(_) => mz_main(),
    }
}
"#;

/// The runtime every program's `main.rs` starts with.
fn program_runtime() -> String {
    [
        ALLOW,
        "use std::io::Write as _;\n\n",
        AT_RUNTIME,
        TRAP_RUNTIME,
        INT_RUNTIME,
        TO_INT_RUNTIME,
        TEXT_RUNTIME,
        INT_IMPL_RUNTIME,
        FLOAT_IMPL_RUNTIME,
        TEXT_IMPLS_RUNTIME,
        PRINT_RUNTIME,
        MAIN_RUNTIME,
        collections::COLLECTIONS_RUNTIME,
        collections::FLOAT_SUM_RUNTIME,
        "\n",
        FLOAT_TEXT_RUNTIME,
        "\n",
        OPS_RUNTIME,
        "\n",
        FLOAT_OPS_RUNTIME,
    ]
    .concat()
}

/// Lower a checked program. Call only on a program with no errors: the lowering never
/// guesses at a tree the checker rejected.
pub fn lower(p: &Program, source: &str) -> Package {
    let mut fns = BTreeMap::new();
    for f in &p.fns {
        fns.insert(f.name.as_str(), f);
    }
    let mut lw = Lower {
        fns: &fns,
        enums: &p.enums,
        records: &p.records,
        rust_enums: control::rust_enum_names(&p.enums, &p.records),
        lent: std::collections::BTreeSet::new(),
        vars: std::collections::BTreeSet::new(),
        types: BTreeMap::new(),
        sites: Vec::new(),
        ret: Ty::Nothing,
        exports: std::collections::BTreeSet::new(),
        marker_file: None,
        origins: &[],
        narrowed: Vec::new(),
    };
    let mut body = String::new();
    for e in &p.enums {
        lw.enum_decl(e, &mut body);
        lw.enum_columns(e, &mut body);
    }
    for r in &p.records {
        lw.record_decl(r, &mut body);
    }
    for f in &p.fns {
        lw.function(f, &mut body);
    }
    let mut main = String::new();
    let _ = writeln!(
        main,
        "// Generated by `mz` from `{source}` (RFC-0013 §14). Do not edit; regenerate it with\n// `mz build {source} --out <dir>`.\n"
    );
    main.push_str(&program_runtime());
    if !lw.sites.is_empty() {
        main.push('\n');
    }
    for (i, (line, col, text)) in lw.sites.iter().enumerate() {
        let _ = writeln!(
            main,
            "const MZ_AT_{n}: MzAt = MzAt {{ file: {file:?}, line: {line}, col: {col}, text: {text:?} }};",
            n = i + 1,
            file = source,
        );
    }
    main.push_str(&body);
    let cargo = cargo_manifest(&p.name, source);
    Package {
        name: p.name.clone(),
        files: vec![
            ("Cargo.toml".to_string(), cargo),
            ("src/main.rs".to_string(), main),
        ],
    }
}

/// Dependency-free generated binary manifest, shared with project lowering.
fn cargo_manifest(name: &str, source: &str) -> String {
    format!(
        r#"# Generated by `mz` from `{source}`. Do not edit (RFC-0013 §14).
[package]
name = "mz-{name}"
version = "0.0.0"
edition = "2024"
publish = false

# Its own workspace root, so it never joins a surrounding workspace.
[workspace]

# None, by design: a program's package builds offline (RFC-0013 §13.1).
[dependencies]

# Traps are explicit checks, so both profiles behave alike; this is a second net.
[profile.release]
overflow-checks = true
"#,
        name = name.replace('_', "-"),
    )
}

/// Rust's keywords (strict, reserved and weak, edition 2024), which a Mzizi name is
/// emitted around as a raw identifier (RFC-0013 §14.2).
const RUST_KEYWORDS: &[&str] = &[
    "as",
    "break",
    "const",
    "continue",
    "else",
    "enum",
    "extern",
    "false",
    "fn",
    "for",
    "if",
    "impl",
    "in",
    "let",
    "loop",
    "match",
    "mod",
    "move",
    "mut",
    "pub",
    "ref",
    "return",
    "static",
    "struct",
    "trait",
    "true",
    "type",
    "unsafe",
    "use",
    "where",
    "while",
    "async",
    "await",
    "dyn",
    "abstract",
    "become",
    "box",
    "do",
    "final",
    "macro",
    "override",
    "priv",
    "typeof",
    "unsized",
    "virtual",
    "yield",
    "try",
    "gen",
    "macro_rules",
    "union",
    "raw",
    "safe",
];

/// A comparison, `and` or `or` as Rust writes it (RFC-0013 §14.2).
fn rust_cmp_op(op: BinOp) -> &'static str {
    match op {
        BinOp::Is => "==",
        BinOp::IsNot => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::And => "&&",
        _ => "||",
    }
}

/// A Mzizi name as a Rust identifier.
fn ident(name: &str) -> String {
    match name {
        // A method's receiver is `self` in Rust too (RFC-0013 §11.2); no Mzizi binding is.
        "self" => "self".to_string(),
        "crate" | "super" | "Self" => format!("mz_kw_{name}"),
        n if RUST_KEYWORDS.contains(&n) => format!("r#{n}"),
        n => n.to_string(),
    }
}

/// A Mzizi function's Rust name: `main` is the generated `mz_main`.
fn fn_ident(name: &str) -> String {
    if let Some((module, item)) = name.split_once('.') {
        return format!("crate::{}::{}", ident(module), ident(item));
    }
    if name == "main" {
        "mz_main".to_string()
    } else {
        ident(name)
    }
}

/// An `int` as Rust. The minimum is spelled `i64::MIN`, so the generated code never relies on
/// rustc accepting the negated digits of a literal that does not fit (RFC-0013 §3.1).
fn int_literal(v: i64) -> String {
    if v == i64::MIN {
        "i64::MIN".to_string()
    } else {
        format!("{v}i64")
    }
}

/// Whether a value of type `t` is passed as it is: it is copied in a register, or it is an
/// option of one that is.
fn by_value(t: Ty) -> bool {
    match t {
        Ty::Option(t) => t.is_copy(),
        t => t.is_copy(),
    }
}

/// What an assignment adds to the end of a text ([`Lower::added_to`]).
enum Added {
    /// One `String`, made before the text it goes on is touched.
    Whole(String),
    /// Each part as a `&str`, added in turn.
    Each(Vec<String>),
}

/// Where a value is read in place: a binding, or a field of one.
struct Place {
    /// The place in Rust.
    rust: String,
    /// It is a binding, not a field or an option's value.
    name: bool,
    /// What `rust` names is a reference.
    lent: bool,
}

struct Lower<'a> {
    fns: &'a BTreeMap<&'a str, &'a FnDecl>,
    /// The program's enums, which a bare variant name resolves against.
    enums: &'a [EnumDecl],
    /// The program's records, whose fields and methods a value of their type has (§11).
    records: &'a [RecordDecl],
    /// Each enum's and each record's Rust name, and each enum's variants' (RFC-0013 §14.2).
    rust_enums: BTreeMap<String, (String, BTreeMap<String, String>)>,
    /// The bindings that are a Rust reference (RFC-0013 §14.1): a parameter whose value is
    /// not copied in a register, and the element of a list read in place. Reading one as a
    /// value copies it, as reading any other binding does.
    lent: std::collections::BTreeSet<String>,
    /// The `var`s, whose value can change while something holds it.
    vars: std::collections::BTreeSet<String>,
    /// The type of every binding in the function being lowered. A name is bound at most
    /// once in a function (RFC-0013 §5.3), so one map per function is exact.
    types: BTreeMap<String, Ty>,
    /// Trap sites: line, column, and the expression's canonical text.
    sites: Vec<(u32, u32, String)>,
    /// The return type of the function being lowered.
    ret: Ty,
    /// Top-level declarations exported by the current module.
    exports: std::collections::BTreeSet<String>,
    marker_file: Option<&'a str>,
    /// For each line of a module written for a component, where the component wrote it.
    origins: &'a [crate::diagnostic::Span],
    /// The options known to be there where the cursor stands, by path: the checker's list
    /// ([`crate::program::options`]), rebuilt from the same conditions.
    narrowed: Vec<String>,
}

impl Lower<'_> {
    /// The place a span of this file came from: itself, or the component line a module's
    /// line was written for ([`component`]).
    fn origin(&self, span: crate::diagnostic::Span) -> crate::diagnostic::Span {
        let line = usize::try_from(span.start_line).unwrap_or(0);
        (self.origins.get(line.wrapping_sub(1)).copied()).unwrap_or(span)
    }

    fn marker(&self, out: &mut String, span: crate::diagnostic::Span) {
        if let Some(file) = self.marker_file {
            let span = self.origin(span);
            let _ = writeln!(out, "// @mz {file}:{}:{}", span.start_line, span.start_col);
        }
    }

    fn visibility(&self, name: &str) -> &'static str {
        if self.exports.contains(name) {
            "pub "
        } else {
            ""
        }
    }

    /// A Mzizi type as Rust.
    fn rust_type(&self, t: Ty) -> String {
        match t {
            Ty::Int => "i64".to_string(),
            Ty::Float => "f64".to_string(),
            Ty::Bool => "bool".to_string(),
            Ty::Text => "String".to_string(),
            Ty::Enum(e) | Ty::Record(e) => self
                .rust_enums
                .get(e)
                .map_or_else(|| "()".to_string(), |(n, _)| n.clone()),
            Ty::Result(&(ok, err)) => {
                format!("Result<{}, {}>", self.rust_type(ok), self.rust_type(err))
            }
            Ty::List(t) => format!("Vec<{}>", self.rust_type(*t)),
            Ty::Option(t) => format!("Option<{}>", self.rust_type(*t)),
            Ty::Map(&(k, v)) => format!(
                "::std::collections::BTreeMap<{}, {}>",
                self.rust_type(k),
                self.rust_type(v)
            ),
            Ty::Set(t) => format!("::std::collections::BTreeSet<{}>", self.rust_type(*t)),
            Ty::Func(sig) => {
                let params: Vec<String> = sig.params.iter().map(|p| self.param_type(*p)).collect();
                match sig.ret {
                    Ty::Nothing => format!("fn({})", params.join(", ")),
                    r => format!("fn({}) -> {}", params.join(", "), self.rust_type(r)),
                }
            }
            Ty::Nothing | Ty::Error => "()".to_string(),
        }
    }

    /// A parameter's type as Rust: a reference to a value that is not copied in a register
    /// (RFC-0013 §14.1). Nobody can tell: a parameter cannot be assigned, so the callee never
    /// changes what it was lent, and the caller waits while it is read.
    fn param_type(&self, t: Ty) -> String {
        match t {
            t if by_value(t) => self.rust_type(t),
            Ty::Text => "&str".to_string(),
            t => format!("&{}", self.rust_type(t)),
        }
    }

    /// Bind `name` to an owned value of type `t`.
    fn own(&mut self, name: &str, t: Ty) {
        self.lent.remove(name);
        self.vars.remove(name);
        self.types.insert(name.to_string(), t);
    }

    /// Bind `name` to a reference to a value of type `t`.
    fn lend(&mut self, name: &str, t: Ty) {
        self.own(name, t);
        self.lent.insert(name.to_string());
    }

    /// Bind a parameter, and write it as Rust declares it.
    fn param(&mut self, name: &str, t: Ty) -> String {
        if by_value(t) {
            self.own(name, t);
        } else {
            self.lend(name, t);
        }
        format!("{}: {}", ident(name), self.param_type(t))
    }

    /// An argument for a parameter of type `want`: a value, or a reference to one.
    fn arg(&mut self, e: &Expr, want: Ty) -> String {
        if by_value(want) || want.has_error() {
            return self.expr_want(e, want);
        }
        let as_it_is = self.ty(e) == want
            && !matches!(
                e.kind,
                ExprKind::List(_)
                    | ExprKind::MapLit(_)
                    | ExprKind::None
                    | ExprKind::When { .. }
                    | ExprKind::Match { .. }
            );
        if as_it_is {
            return self.seen(e);
        }
        let v = self.expr_want(e, want);
        match want {
            Ty::Text => format!("({v}).as_str()"),
            _ => format!("&({v})"),
        }
    }

    fn function(&mut self, f: &FnDecl, out: &mut String) {
        self.marker(out, f.name_span);
        self.types.clear();
        self.ret = f.ret.map_or(Ty::Nothing, |r| r.ty);
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| self.param(&p.name, p.ty.ty))
            .collect();
        let ret = f
            .ret
            .map(|r| format!(" -> {}", self.rust_type(r.ty)))
            .unwrap_or_default();
        let result_main = errors::is_result_main(f);
        let _ = writeln!(
            out,
            "\n// {}\n{}fn {}({}){ret} {{",
            f.signature(),
            self.visibility(&f.name),
            if result_main {
                "mz_main_result".to_string()
            } else {
                fn_ident(&f.name)
            },
            params.join(", ")
        );
        self.block(&f.body, 1, out);
        if let Some(tail) = errors::none_result_tail(f) {
            out.push_str(tail);
        }
        out.push_str("}\n");
        if result_main {
            out.push_str(errors::RESULT_MAIN);
        }
    }

    fn block(&mut self, stmts: &[Stmt], depth: usize, out: &mut String) {
        let known = self.narrowed.len();
        for s in stmts {
            self.stmt(s, depth, out);
            // The program is checked, so no `match` misses a case, and every `break` is in a loop.
            self.narrowed.extend(after_guard(s, &[], true));
        }
        self.narrowed.truncate(known);
    }

    fn stmt(&mut self, s: &Stmt, depth: usize, out: &mut String) {
        self.marker(out, s.span);
        let pad = "    ".repeat(depth);
        // A `match` on a result used as a value: its cases' names are typed before the value
        // is, since a branch is typed by what it reads (`case ok v` then `v`).
        if let StmtKind::Bind { value, .. }
        | StmtKind::Assign { value, .. }
        | StmtKind::Return(Some(value)) = &s.kind
        {
            self.case_names(value);
        }
        match &s.kind {
            StmtKind::Bind {
                mutable,
                name,
                ty,
                value,
                ..
            } => {
                let t = ty.map_or_else(|| self.ty(value), |t| t.ty);
                let rust = self.rust_type(t);
                let value = self.expr_want(value, t);
                self.own(name, t);
                if *mutable {
                    self.vars.insert(name.clone());
                }
                let _ = writeln!(
                    out,
                    "{pad}let {}{}: {rust} = {value};",
                    if *mutable { "mut " } else { "" },
                    ident(name),
                );
            }
            // `s = "{s}…"` adds to the text `s` holds rather than copying it each time round
            // a loop. What is added is made first, so it may read `s`.
            StmtKind::Assign { name, value, .. }
                if let Some(added) = self.added_to(name, value) =>
            {
                let name = ident(name);
                match added {
                    Added::Whole(text) => {
                        let _ = writeln!(
                            out,
                            "{pad}{{ let mz_v = {text}; {name}.push_str(mz_v.as_str()); }}"
                        );
                    }
                    Added::Each(pieces) => {
                        for piece in pieces {
                            let _ = writeln!(out, "{pad}{name}.push_str({piece});");
                        }
                    }
                }
            }
            StmtKind::Assign { name, value, .. } => {
                let want = self.types.get(name).copied().unwrap_or(Ty::Error);
                let _ = writeln!(
                    out,
                    "{pad}{} = {};",
                    ident(name),
                    self.expr_want(value, want)
                );
            }
            StmtKind::Return(None) => {
                let _ = writeln!(out, "{pad}{}", self.bare_return());
            }
            StmtKind::Return(Some(v)) => {
                let _ = writeln!(out, "{pad}return {};", self.returned(v));
            }
            StmtKind::When {
                cond,
                then,
                else_whens,
                otherwise,
            } => {
                let known = self.narrowed.len();
                let _ = writeln!(out, "{pad}if {} {{", self.expr(cond));
                self.knowing(cond, |lw| lw.block(then, depth + 1, out));
                present(cond, false, &mut self.narrowed);
                for w in else_whens {
                    let _ = writeln!(out, "{pad}}} else if {} {{", self.expr(&w.cond));
                    self.knowing(&w.cond, |lw| lw.block(&w.body, depth + 1, out));
                    present(&w.cond, false, &mut self.narrowed);
                }
                if let Some(o) = otherwise {
                    let _ = writeln!(out, "{pad}}} else {{");
                    self.block(o, depth + 1, out);
                }
                self.narrowed.truncate(known);
                let _ = writeln!(out, "{pad}}}");
            }
            StmtKind::Expr(e) => {
                let _ = writeln!(out, "{pad}{};", self.expr(e));
            }
            StmtKind::FieldAssign {
                name,
                name_span,
                field,
                field_span: _,
                value,
            } => {
                let line = self.field_assign(name, *name_span, field, value);
                let _ = writeln!(out, "{pad}{line}");
            }
            StmtKind::IndexAssign {
                name,
                name_span,
                index,
                value,
            } => {
                // The trap names the element written, `xs[i]`.
                let at = Expr {
                    span: *name_span,
                    kind: ExprKind::Index {
                        base: Box::new(Expr {
                            kind: ExprKind::Name(name.clone()),
                            span: *name_span,
                        }),
                        index: Box::new(index.clone()),
                    },
                };
                let _ = writeln!(out, "{pad}{}", self.index_assign(&at, name, index, value));
            }
            StmtKind::Match { .. }
            | StmtKind::For { .. }
            | StmtKind::While { .. }
            | StmtKind::Break
            | StmtKind::Continue => self.control(s, depth, out),
        }
    }

    /// What `value` adds to the end of the text `name` holds, when it is a text literal that
    /// starts with `{name}` and has more after it.
    fn added_to(&mut self, name: &str, value: &Expr) -> Option<Added> {
        let ExprKind::Text(parts) = &value.kind else {
            return None;
        };
        let (TextPart::Expr(first), rest) = parts.split_first()? else {
            return None;
        };
        let same = matches!(&first.kind, ExprKind::Name(n) if n == name);
        let text = self.types.get(name) == Some(&Ty::Text);
        if !same || !text || rest.is_empty() {
            return None;
        }
        // What is added reads `s` as it was, so it is made whole first where it reads it.
        let reads = rest.iter().any(|p| match p {
            TextPart::Expr(e) => canonical(e)
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == name),
            TextPart::Lit(_) => false,
        });
        Some(if reads {
            Added::Whole(self.text(rest))
        } else {
            Added::Each(self.pieces(rest))
        })
    }

    /// Where `e` is read in place, or `None` for anything that makes a new value.
    fn place_of(&mut self, e: &Expr) -> Option<Place> {
        let narrowed = self.is_narrowed(e);
        let place = match &e.kind {
            ExprKind::Name(n) if self.types.contains_key(n) => Place {
                rust: ident(n),
                name: true,
                lent: n == "self" || self.lent.contains(n),
            },
            ExprKind::Field { base, name, .. } if matches!(self.ty(base), Ty::Record(_)) => {
                let owner = self.place_of(base)?.rust;
                Place {
                    rust: format!("{owner}.{}", ident(name)),
                    name: false,
                    lent: false,
                }
            }
            _ => return None,
        };
        if !narrowed {
            return Some(place);
        }
        // An option known to be there (RFC-0013 §8). The `None` arm is the one the checker
        // proved is never taken.
        let by_ref = if place.lent { "" } else { "&" };
        Some(Place {
            rust: format!("mz_there({by_ref}{})", place.rust),
            name: false,
            lent: true,
        })
    }

    /// The value at a place, copied out of it (RFC-0013 §14.1), or `None` where `e` is none.
    fn read(&mut self, e: &Expr) -> Option<String> {
        let t = self.ty(e);
        let Place { rust, name, lent } = self.place_of(e)?;
        Some(match t {
            t if t.is_copy() && lent => format!("(*{rust})"),
            t if t.is_copy() => rust,
            Ty::Text if name && lent => format!("String::from({rust})"),
            _ => format!("{rust}.clone()"),
        })
    }

    /// `e` as a Rust reference to its value, with no copy of a value that is in a place: a
    /// `&str` for text and a `&T` for any other `T`.
    fn seen(&mut self, e: &Expr) -> String {
        if self.ty(e) == Ty::Text {
            return self.text_str(e);
        }
        match self.place_of(e) {
            Some(p) if p.lent => p.rust,
            Some(p) => format!("&{}", p.rust),
            None => format!("&({})", self.expr(e)),
        }
    }

    /// Run `f` knowing what `cond` holding says about options (RFC-0013 §8).
    fn knowing<T>(&mut self, cond: &Expr, f: impl FnOnce(&mut Self) -> T) -> T {
        let known = self.narrowed.len();
        present(cond, true, &mut self.narrowed);
        let out = f(self);
        self.narrowed.truncate(known);
        out
    }

    /// Whether `e` is an option known to be there, so it is read as its value.
    fn is_narrowed(&self, e: &Expr) -> bool {
        !self.narrowed.is_empty()
            && path(e).is_some_and(|p| self.narrowed.contains(&p))
            && matches!(self.declared_ty(e), Ty::Option(_))
    }

    /// An expression's type where it is read: an option known to be there is its value.
    fn ty(&self, e: &Expr) -> Ty {
        match self.declared_ty(e) {
            Ty::Option(t) if self.is_narrowed(e) => *t,
            t => t,
        }
    }

    /// An expression's type. The program was checked, so every name is bound.
    fn declared_ty(&self, e: &Expr) -> Ty {
        match &e.kind {
            ExprKind::Int(_) => Ty::Int,
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Text(_) => Ty::Text,
            ExprKind::Name(n) => match self.types.get(n) {
                Some(t) => *t,
                None => match self.fns.get(n.as_str()) {
                    // A bare `fn` name is a function value (RFC-0018 §2).
                    Some(f) => Ty::func(
                        f.params.iter().map(|p| p.ty.ty).collect(),
                        f.ret.map_or(Ty::Nothing, |r| r.ty),
                    ),
                    None => self.variant_type(n, None),
                },
            },
            ExprKind::Variant { enum_name, .. } => self.variant_type("", Some(enum_name)),
            ExprKind::When { arms, .. } => arms.first().map_or(Ty::Error, |(_, v)| self.ty(v)),
            ExprKind::Match {
                arms, otherwise, ..
            } => match (arms.first(), otherwise) {
                (Some(a), _) => self.ty(&a.body),
                (None, Some(o)) => self.ty(&o.body),
                (None, None) => Ty::Error,
            },
            ExprKind::Call { name, .. } if name == "error" => self.ret,
            ExprKind::Call { name, .. } if name == "range" && !self.fns.contains_key("range") => {
                Ty::list(Ty::Int)
            }
            ExprKind::List(_) | ExprKind::MapLit(_) => self.bracket_ty(e),
            ExprKind::Index { base, .. } => match self.ty(base) {
                Ty::List(t) => Ty::option(*t),
                Ty::Map(&(_, v)) => Ty::option(v),
                Ty::Text => Ty::option(Ty::Text),
                _ => Ty::Error,
            },
            ExprKind::None => Ty::Error,
            ExprKind::Binary {
                op: BinOp::Otherwise,
                lhs,
                rhs,
                ..
            } => self.otherwise_ty(lhs, rhs),

            ExprKind::Call { name, .. } => self
                .fns
                .get(name.as_str())
                .map_or(Ty::Nothing, |f| f.ret.map_or(Ty::Nothing, |r| r.ty)),
            // The receiver's type once: a chain of methods is typed in linear time.
            ExprKind::Method {
                recv, name, args, ..
            } => match self.ty(recv) {
                rt if rt.is_collection() => self.method_ty(rt, name, args),
                Ty::Record(_) => self.record_method_ty(self.ty(recv), name),
                rt => crate::expr::method_signature(rt, name).map_or(Ty::Error, |(_, ret)| ret),
            },
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => self.ty(operand),
            ExprKind::Unary { op: UnOp::Not, .. } => Ty::Bool,
            ExprKind::Unary {
                op: UnOp::Try,
                operand,
            } => self.ty(operand).as_result().map_or(Ty::Error, |(ok, _)| ok),
            ExprKind::Field { base, name, .. } => self.field_ty(base, name),
            ExprKind::Record { name, .. } => Ty::Record(crate::expr::intern(name)),
            ExprKind::With { base, .. } => self.ty(base),
            ExprKind::Binary { op, lhs, .. } if op.is_arithmetic() => self.ty(lhs),
            ExprKind::Binary { .. } => Ty::Bool,
            ExprKind::Error => Ty::Error,
        }
    }

    /// A trap site for `e`, and its constant's name.
    fn site(&mut self, e: &Expr) -> String {
        let at = self.origin(e.span);
        self.sites.push((at.start_line, at.start_col, canonical(e)));
        format!("&MZ_AT_{}", self.sites.len())
    }

    /// An expression as Rust, safe to use as an operand of a Rust binary operator.
    fn atom(&mut self, e: &Expr) -> String {
        let s = self.expr(e);
        match &e.kind {
            ExprKind::Binary { op, .. } if !op.is_arithmetic() => format!("({s})"),
            _ => s,
        }
    }

    fn expr(&mut self, e: &Expr) -> String {
        if let Some(Ok(v)) = fold(e) {
            return int_literal(v);
        }
        if let Some(v) = self.read(e) {
            return v;
        }
        match &e.kind {
            ExprKind::Int(v) => int_literal(*v),
            ExprKind::Float(v) => format!("{v:?}f64"),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Text(parts) => self.text(parts),
            ExprKind::Name(n) => match self.types.get(n) {
                Some(_) => ident(n),
                None if self.fns.contains_key(n.as_str()) => fn_ident(n),
                None => self.variant_path(n, None),
            },
            ExprKind::Variant {
                enum_name, name, ..
            } => self.variant_path(name, Some(enum_name)),
            ExprKind::When { .. } | ExprKind::Match { .. } => self.block_value(e, Ty::Error),
            ExprKind::List(_) | ExprKind::MapLit(_) => self.bracket(e, Ty::Error),
            ExprKind::Index { base, index } => self.index(base, index),
            ExprKind::None => "()".to_string(),
            ExprKind::Binary {
                op: BinOp::Otherwise,
                lhs,
                rhs,
                ..
            } => self.otherwise(lhs, rhs),
            ExprKind::Binary { op, lhs, rhs, .. }
                if let Some(c) = self.collection_compare(*op, lhs, rhs) =>
            {
                c
            }
            ExprKind::Call { name, args, .. }
                if name == "range" && !self.fns.contains_key("range") && args.len() == 2 =>
            {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let at = self.site(e);
                format!("mz_range({a}, {b}, {at})")
            }
            ExprKind::Call { name, args, .. } => {
                if name == "print" {
                    return match args.first() {
                        Some(a) if self.ty(a).is_copy() || self.ty(a) == Ty::Text => {
                            format!("mz_print(&{})", self.atom(a))
                        }
                        Some(a) => format!("mz_print({})", self.seen(a)),
                        None => "()".to_string(),
                    };
                }
                if name == "error" {
                    let err = self.ret.as_result().map_or(Ty::Error, |(_, err)| err);
                    let arg = args
                        .first()
                        .map(|a| self.expr_want(a, err))
                        .unwrap_or_default();
                    return format!("Err({arg})");
                }
                let through_value = match self.types.get(name) {
                    Some(Ty::Func(sig)) => Some(sig.params.clone()),
                    _ => None,
                };
                let params: Vec<Ty> = match &through_value {
                    Some(p) => p.clone(),
                    None => self
                        .fns
                        .get(name.as_str())
                        .map(|f| f.params.iter().map(|p| p.ty.ty).collect())
                        .unwrap_or_default(),
                };
                let args: Vec<String> = args
                    .iter()
                    .enumerate()
                    .map(|(k, a)| self.arg(a, params.get(k).copied().unwrap_or(Ty::Error)))
                    .collect();
                let callee = match self.fns.get(name.as_str()) {
                    _ if through_value.is_some() => ident(name),
                    Some(f) if errors::is_result_main(f) => "mz_main_result".to_string(),
                    _ => fn_ident(name),
                };
                format!("{callee}({})", args.join(", "))
            }
            ExprKind::Method {
                recv, name, args, ..
            } => self.method(e, recv, name, args),
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } if self.ty(operand) == Ty::Float => format!("(-{})", self.atom(operand)),
            ExprKind::Unary {
                op: UnOp::Try,
                operand,
            } => self.try_expr(operand),
            ExprKind::Field { base, name, .. } => self.field(base, name),
            ExprKind::Record { name, fields, .. } => self.record_literal(e, name, fields),
            ExprKind::With { base, fields } => self.with_expr(e, base, fields),
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => {
                let inner = self.expr(operand);
                let at = self.site(e);
                format!("mz_neg({inner}, {at})")
            }
            ExprKind::Unary {
                op: UnOp::Not,
                operand,
            } => format!("!{}", self.atom(operand)),
            ExprKind::Binary { op, lhs, rhs, .. }
                if op.is_arithmetic() && self.ty(lhs) == Ty::Float =>
            {
                // IEEE 754 exactly (RFC-0013 §4.2): no trap, `1.0 / 0.0` is `inf`.
                let l = self.atom(lhs);
                let r = self.atom(rhs);
                format!("({l} {} {r})", op.text())
            }
            ExprKind::Binary { op, lhs, rhs, .. } => {
                if op.is_arithmetic() {
                    let helper = match op {
                        BinOp::Add => "mz_add",
                        BinOp::Sub => "mz_sub",
                        BinOp::Mul => "mz_mul",
                        BinOp::Div => "mz_div",
                        _ => "mz_rem",
                    };
                    let l = self.expr(lhs);
                    let r = self.expr(rhs);
                    let at = self.site(e);
                    return format!("{helper}({l}, {r}, {at})");
                }
                if op.is_comparison()
                    && let Some(cmp) = self.variant_comparison(*op, lhs, rhs)
                {
                    return cmp;
                }
                let rust_op = rust_cmp_op(*op);
                if op.is_comparison() && self.ty(lhs) == self.ty(rhs) && !self.ty(lhs).is_copy() {
                    let l = self.seen(lhs);
                    let r = self.seen(rhs);
                    return format!("{l} {rust_op} {r}");
                }
                let l = self.atom(lhs);
                // The right side of `and` runs only when the left holds, and of `or` only
                // when it does not (§3.4, §8).
                let known = self.narrowed.len();
                match op {
                    BinOp::And => present(lhs, true, &mut self.narrowed),
                    BinOp::Or => present(lhs, false, &mut self.narrowed),
                    _ => {}
                }
                let r = self.atom(rhs);
                self.narrowed.truncate(known);
                format!("{l} {rust_op} {r}")
            }
            ExprKind::Error => "()".to_string(),
        }
    }

    /// A numeric method (RFC-0013 §4.4, §14.2). The ones that can trap go through a helper
    /// with the expression's site.
    fn method(&mut self, e: &Expr, recv: &Expr, name: &str, args: &[Expr]) -> String {
        let rt = self.ty(recv);
        if let Ty::Record(_) = rt {
            return self.record_method_call(recv, rt, name, args);
        }
        if rt == Ty::Text {
            return self.text_method(e, recv, name, args);
        }
        if rt.is_collection() {
            return self.method_call(e, recv, rt, name, args);
        }
        let r = self.atom(recv);
        // A receiver that folded to a negative constant is `-4i64`, and Rust reads
        // `-4i64.min(n)` as `-(4i64.min(n))`: the parentheses keep Mzizi's `(-4).min(n)`.
        let r = if r.starts_with('-') {
            format!("({r})")
        } else {
            r
        };
        let args: Vec<String> = args.iter().map(|a| self.atom(a)).collect();
        let arg = args.first().cloned().unwrap_or_default();
        match (rt, name) {
            (Ty::Int, "to_float") => format!("({r} as f64)"),
            (Ty::Float, "to_int") => {
                let at = self.site(e);
                format!("mz_to_int({r}, {at})")
            }
            (Ty::Int, "abs") => {
                let at = self.site(e);
                format!("mz_abs({r}, {at})")
            }
            (Ty::Int, "pow") => {
                let at = self.site(e);
                format!("mz_pow({r}, {arg}, {at})")
            }
            // `as` from `i64` to `f64` rounds to nearest, which is `to_float` (§4.4).
            (Ty::Float, "pow") => format!("{r}.powf({arg} as f64)"),
            _ => format!("{r}.{name}({})", args.join(", ")),
        }
    }

    /// A text method (RFC-0013 §10, §14.2). Lengths count scalar values, through
    /// `text/ops.rs`; the rest are `str`'s own methods, which work on scalar values too:
    /// none of them cuts a character, so none can panic on non-ASCII text. `repeat` traps
    /// through a helper with the expression's site.
    fn text_method(&mut self, e: &Expr, recv: &Expr, name: &str, exprs: &[Expr]) -> String {
        let r = self.text_str(recv);
        let args: Vec<String> = exprs
            .iter()
            .map(|a| {
                if self.ty(a) == Ty::Text {
                    self.text_str(a)
                } else {
                    self.expr(a)
                }
            })
            .collect();
        let arg = |k: usize| args.get(k).cloned().unwrap_or_default();
        match name {
            "length" => format!("mz_text_length({r})"),
            "contains" => format!("mz_text_seek({r}, {}).is_some()", arg(0)),
            "starts_with" | "ends_with" => format!("{r}.{name}({})", arg(0)),
            "trim" => format!("{r}.trim().to_string()"),
            "to_upper" => format!("{r}.to_uppercase()"),
            "to_lower" => format!("{r}.to_lowercase()"),
            "replace" => format!("mz_text_replace({r}, {}, {})", arg(0), arg(1)),
            "repeat" => {
                let at = self.site(e);
                format!("mz_repeat({r}, {}, {at})", arg(0))
            }
            "find" => format!("mz_text_find({r}, {})", arg(0)),
            "slice" => format!("mz_text_slice({r}, {}, {})", arg(0), arg(1)),
            "split" => {
                let at = self.site(e);
                format!("mz_split({r}, {}, {at})", arg(0))
            }
            "chars" => format!("mz_text_chars({r})"),
            "parse_int" => format!("mz_text_parse_int({r})"),
            "parse_float" => format!("mz_text_parse_float({r})"),
            // The checker admits no other name on text, and a test lowers every name in
            // `text::METHODS`; a method added there without an arm here fails to build
            // (`MZ0990`) with this message, rather than lowering to the wrong call.
            _ => format!("compile_error!(\"mz: no lowering for the text method `{name}`\")"),
        }
    }

    /// A `text` expression as a Rust `&str`: a literal without interpolation as a string
    /// literal, a binding borrowed rather than cloned, anything else borrowed from the
    /// `String` it builds (a temporary that lives to the end of the statement).
    fn text_str(&mut self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Text(parts) if parts.iter().all(|p| matches!(p, TextPart::Lit(_))) => {
                let lit: String = parts
                    .iter()
                    .map(|p| match p {
                        TextPart::Lit(s) => s.as_str(),
                        TextPart::Expr(_) => "",
                    })
                    .collect();
                format!("{lit:?}")
            }
            _ => match self.place_of(e) {
                // A lent text is a `&str` already.
                Some(Place {
                    rust,
                    name: true,
                    lent: true,
                }) => rust,
                Some(Place { rust, .. }) => format!("{rust}.as_str()"),
                None => format!("({}).as_str()", self.expr(e)),
            },
        }
    }

    /// Each part of a text literal as a `&str`, a value through its text form.
    fn pieces(&mut self, parts: &[TextPart]) -> Vec<String> {
        let piece = |part: &TextPart| match part {
            TextPart::Lit(s) => format!("{s:?}"),
            TextPart::Expr(e) if self.ty(e) == Ty::Text => self.text_str(e),
            TextPart::Expr(e) if self.ty(e).is_copy() => {
                format!("MzText::mz_text(&{}).as_str()", self.atom(e))
            }
            TextPart::Expr(e) => format!("MzText::mz_text({}).as_str()", self.seen(e)),
        };
        parts.iter().map(piece).collect()
    }

    /// A text literal: `String::from` when it has one part, else the parts joined.
    fn text(&mut self, parts: &[TextPart]) -> String {
        // Written apart rather than with `format!`, whose machinery is larger than most
        // programs' own text.
        let pieces = self.pieces(parts);
        match pieces.as_slice() {
            [] => "String::new()".to_string(),
            [one] => match one.strip_suffix(").as_str()") {
                Some(owned) if owned.starts_with("MzText::mz_text(") => format!("{owned})"),
                _ => format!("String::from({one})"),
            },
            many => format!("[{}].concat()", many.join(", ")),
        }
    }
}

/// Why `mz run` could not run a program.
#[derive(Debug)]
pub enum RunError {
    /// `cargo` could not be started, or failed for a reason that is not the lowered code
    /// (an old toolchain, a full disk): a usage or environment problem, exit 2.
    Cargo(String),
    /// The package could not be written: an I/O problem, exit 2.
    Io(String),
    /// `rustc` rejected the lowered code: a compiler bug by construction (`MZ0990`, exit 3).
    /// Holds `rustc`'s first error message.
    Build(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Cargo(s) | RunError::Io(s) | RunError::Build(s) => f.write_str(s),
        }
    }
}

/// Where `mz run` keeps a program's package: `<name>-<path hash>` under `$MZ_CACHE_DIR`, or
/// else `mzizi/mz-run/` under the user's cache directory (`$XDG_CACHE_HOME`, else
/// `$HOME/.cache`). Per user, so no other account can plant a file in a package `cargo`
/// builds; keyed by the source file's path, so each edit rebuilds in place and Cargo's own
/// fingerprint decides what an unchanged program skips. There is no fallback to the system's
/// temporary directory: a fixed name there is one another account can create first, so with
/// none of the three variables set this is an error that names them.
pub fn cache_dir(pkg: &Package, source: &Path) -> Result<PathBuf, RunError> {
    let env_dir = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = env_dir("MZ_CACHE_DIR")
        .or_else(|| env_dir("XDG_CACHE_HOME").map(|c| c.join("mzizi/mz-run")))
        .or_else(|| env_dir("HOME").map(|h| h.join(".cache/mzizi/mz-run")))
        .ok_or_else(|| {
            RunError::Io(
                "no per-user cache directory: set MZ_CACHE_DIR, XDG_CACHE_HOME or HOME".to_string(),
            )
        })?;
    let absolute = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let key = crate::hash::sha256(absolute.to_string_lossy().as_bytes()).short();
    Ok(base.join(format!("{}-{key}", pkg.name)))
}

/// Write the package's files under `dir`, leaving a file alone when it already holds the
/// same text, so `cargo` sees nothing new and rebuilds nothing.
pub fn write(pkg: &Package, dir: &Path) -> Result<(), RunError> {
    if pkg.files.iter().any(|(rel, _)| rel == manifest::MANIFEST) {
        return manifest::write_project(pkg, dir);
    }
    for (rel, text) in &pkg.files {
        let path = dir.join(rel);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == *text) {
            continue;
        }
        path.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|e| RunError::Io(format!("cannot write {}: {e}", path.display())))?;
    }
    Ok(())
}

/// Resolve the first rustc arrow against the exact generated package bytes.
/// Never opens a rustc-supplied path; only package-owned generated files match.
pub fn project_error_origin(pkg: &Package, error: &str) -> Option<(String, u32, u32)> {
    error.lines().find_map(|line| {
        let (content, generated_line) = generated_location(pkg, line)?;
        let lines: Vec<_> = content.lines().collect();
        let marker = lines[..generated_line]
            .iter()
            .rev()
            .find_map(|line| line.trim().strip_prefix("// @mz "))?;
        let mut source = marker.rsplitn(3, ':');
        let col = source.next()?.parse().ok()?;
        let line = source.next()?.parse().ok()?;
        Some((source.next()?.to_owned(), line, col))
    })
}

// Match only Rust files emitted by this package. Rustc may print Windows
// separators; normalize them without opening a filesystem path.
fn generated_location<'a>(pkg: &'a Package, line: &str) -> Option<(&'a str, usize)> {
    let location = line.trim().strip_prefix("--> ")?;
    let mut parts = location.rsplitn(3, ':');
    let column: usize = parts.next()?.parse().ok()?;
    let generated_line: usize = parts.next()?.parse().ok()?;
    let path = parts.next()?.replace('\\', "/");
    let (_, content) = pkg
        .files
        .iter()
        .find(|(name, _)| name == &path && name.ends_with(".rs"))?;
    (column > 0 && generated_line > 0 && generated_line <= content.lines().count())
        .then_some((content.as_str(), generated_line))
}

/// `cargo build --offline --quiet` in `dir`, into `dir/target`. Returns the binary's path.
pub fn build(pkg: &Package, dir: &Path, release: bool) -> Result<PathBuf, RunError> {
    let target = dir.join("target");
    let mut cmd = Command::new("cargo");
    cmd.arg("build")
        .arg("--offline")
        .arg("--quiet")
        // Captured rustc diagnostics are parsed as text. Explicitly override
        // inherited CARGO_TERM_COLOR (CI often forces colors).
        .arg("--color")
        .arg("never")
        .arg("--manifest-path")
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target);
    if release {
        cmd.arg("--release");
    }
    let output = cmd
        .output()
        .map_err(|e| RunError::Cargo(format!("cannot run `cargo`: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // A coded rustc error or a location in generated Rust is a lowering
        // fault, including unnumbered syntax errors in a sibling module.
        // Unrelated Cargo failures (old toolchain, full disk) are environmental.
        let rejected = stderr.contains("error[E")
            || stderr.contains("src/main.rs:")
            || stderr
                .lines()
                .any(|line| generated_location(pkg, line).is_some());
        let first = stderr
            .lines()
            .skip_while(|l| !l.starts_with("error"))
            .take_while(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let first = if first.is_empty() {
            stderr.trim().to_string()
        } else {
            first
        };
        return Err(if rejected {
            RunError::Build(first)
        } else {
            RunError::Cargo(format!("`cargo build` failed: {first}"))
        });
    }
    let profile = if release { "release" } else { "debug" };
    let exe = format!("{}{}", pkg.binary(), std::env::consts::EXE_SUFFIX);
    Ok(target.join(profile).join(exe))
}
