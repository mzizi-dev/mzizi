//! The library a module lowers to (RFC-0014 §6.7): `mz build <module.mz> --out <dir> --lib`.
//!
//! It differs from a program in what surrounds the modules:
//!
//! - **A trap panics.** A program writes one line and exits 101; a library is inside someone
//!   else's process, so it panics with the same line and the caller decides. In a WebAssembly
//!   module that is the module stopping, never the page.
//! - **It is `no_std` where it can be.** A float's methods and `print` need `std`; whole
//!   numbers, text, collections, records and options do not.
//! - **Nothing it does not use is emitted for a float**, because a float's text form is the
//!   largest part of the runtime.

use std::fmt::Write as _;

use super::{
    ALLOW, AT_RUNTIME, FLOAT_IMPL_RUNTIME, INT_RUNTIME, TEXT_IMPLS_RUNTIME, TEXT_RUNTIME,
    TO_INT_RUNTIME, collections,
};
use crate::numbers::FLOAT_TEXT_RUNTIME;
use crate::text::{FLOAT_OPS_RUNTIME, OPS_RUNTIME};

/// What the lowered modules use beyond whole numbers, text and collections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Needs {
    float: bool,
    print: bool,
}

impl Needs {
    /// Read from the generated code outside its text literals and comments.
    pub(super) fn of<'a>(files: impl Iterator<Item = &'a str>) -> Self {
        let mut needs = Self {
            float: false,
            print: false,
        };
        for file in files {
            let code = code_only(file);
            needs.float |= code.contains("f64") || code.contains("mz_text_parse_float");
            needs.print |= code.contains("mz_print");
        }
        needs
    }

    /// Whether the library needs the standard library.
    pub(super) fn std(self) -> bool {
        self.float || self.print
    }
}

/// Generated Rust without its text literals and line comments, which can hold any words.
fn code_only(rust: &str) -> String {
    let mut out = String::with_capacity(rust.len());
    let mut chars = rust.chars().peekable();
    let mut in_text = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_text => {
                chars.next();
            }
            '"' => in_text = !in_text,
            '/' if !in_text && chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                out.push('\n');
            }
            _ if in_text => {}
            c => out.push(c),
        }
    }
    out
}

/// A library's trap: a panic that says what a program's trap says.
const TRAP: &str = r#"/// RFC-0014 §6.7: a trap in a library panics, with the line a program would write.
#[cold]
fn mz_trap(at: &MzAt, what: &str) -> ! {
    panic!(
        "mz: trap MZ0991 at {}:{}:{}: {} in `{}`",
        at.file, at.line, at.col, what, at.text
    )
}

"#;

/// A page's module has nobody to read the line, and the words for it are weight: a trap only stops
/// it, and the page carries on with the markup it already has.
const PAGE_TRAP: &str = r#"/// A trap stops the module.
#[cfg(all(target_arch = "wasm32", feature = "page"))]
#[cold]
fn mz_trap(_: &MzAt, _: &str) -> ! {
    core::arch::wasm32::unreachable()
}

"#;

/// A whole number's text form, with none of Rust's own formatting: a page downloads what it uses.
const INT_IMPL: &str = r#"impl MzText for i64 {
    fn mz_text(&self) -> String {
        mz_digits(*self)
    }
}

/// A whole number, as it is written.
fn mz_digits(n: i64) -> String {
    let mut out = String::new();
    let mut left = n.unsigned_abs();
    loop {
        out.insert(0, char::from(b'0' + (left % 10) as u8));
        left /= 10;
        if left == 0 {
            break;
        }
    }
    if n < 0 {
        out.insert(0, '-');
    }
    out
}

"#;

/// A library's `print`. A closed pipe is the caller's to notice, so the line is dropped.
const PRINT: &str = r#"/// `print`: one line on standard output.
fn mz_print<T: MzText>(v: &T) {
    use ::std::io::Write as _;
    let _ = writeln!(::std::io::stdout().lock(), "{}", v.mz_text());
}
"#;

/// The crate root: the runtime, then each module.
pub(super) fn root(source: &str, name: &str, needs: Needs, mods: &str, page: bool) -> String {
    let what = if source.ends_with('/') {
        format!("The components in `{source}`, lowered")
    } else {
        format!("`module {name}`, lowered from `{source}`")
    };
    let mut out = format!(
        "//! {what} by `mz` (RFC-0014 §6.7). Do not edit;\n//! regenerate it with `mz build {source} --out <dir> --lib`.\n\n"
    );
    out.push_str(ALLOW.trim_end());
    // A page's script calls a WebAssembly module by name, which Rust calls unsafe, and the
    // module has a small allocator of its own, which has to be.
    let safe = if page {
        "#![cfg_attr(not(feature = \"page\"), forbid(unsafe_code))]"
    } else {
        "#![forbid(unsafe_code)]"
    };
    if needs.std() {
        let _ = write!(out, "\n{safe}\n\n");
    } else {
        // The lowering names collections by their `std` path, and `alloc` has the same ones.
        let _ = write!(
            out,
            "\n#![no_std]\n{safe}\n\n#[macro_use]\nextern crate alloc as std;\n\nuse std::string::{{String, ToString as _}};\nuse std::vec::Vec;\n\n",
        );
    }
    out.push_str(AT_RUNTIME);
    if page {
        out.push_str(PAGE_TRAP);
        out.push_str("#[cfg(not(all(target_arch = \"wasm32\", feature = \"page\")))]\n");
    }
    out.push_str(TRAP);
    out.push_str(INT_RUNTIME);
    if needs.float {
        out.push_str(TO_INT_RUNTIME);
    }
    out.push_str(TEXT_RUNTIME);
    out.push_str(INT_IMPL);
    if needs.float {
        out.push_str(FLOAT_IMPL_RUNTIME);
    }
    out.push_str(TEXT_IMPLS_RUNTIME);
    if needs.print {
        out.push_str(PRINT);
    }
    out.push_str(collections::COLLECTIONS_RUNTIME);
    if needs.float {
        out.push_str(collections::FLOAT_SUM_RUNTIME);
        out.push('\n');
        out.push_str(FLOAT_TEXT_RUNTIME);
    }
    out.push('\n');
    out.push_str(OPS_RUNTIME);
    if needs.float {
        out.push('\n');
        out.push_str(FLOAT_OPS_RUNTIME);
    }
    out.push_str(mods);
    out
}

/// The library's manifest. No dependencies, as for a program, so it builds offline.
pub(super) fn cargo_manifest(name: &str, source: &str, page: bool) -> String {
    let page = if page { PAGE } else { "" };
    let package = name.replace('_', "-");
    format!(
        r#"# Generated by `mz` from `{source}`. Do not edit (RFC-0014 §6.7).
[package]
name = "mz-{package}"
version = "0.0.0"
edition = "2024"
rust-version = "1.85"
publish = false

[lib]
name = "mz_{name}"
path = "src/lib.rs"

# None, by design: it builds offline.
[dependencies]
{page}"#
    )
}

/// A component that answers a person can be a page's WebAssembly module.
const PAGE: &str = r#"
# The module a page loads, in target/wasm32-unknown-unknown/release:
#   cargo rustc --release --features page --crate-type cdylib --target wasm32-unknown-unknown
[features]
page = []

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
"#;
