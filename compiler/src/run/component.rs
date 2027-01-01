//! Lowering a component (RFC-0017 §10): a component becomes the source of a Mzizi `module`,
//! and the module lowers as any other does.
//!
//! The module holds what the component declares and one function that draws it:
//!
//! ```mz
//! module badge
//!   public enum badge_variant          ## the component's enums and records
//!   public record props                ## one field for each prop that is not an event
//!   public fn defaults(label: text): props
//!   public fn html(given: props): text
//! end module badge
//! ```
//!
//! So a component has no second checker and no second code generator: the module is checked,
//! narrowed, lent and trapped by the code that does it for a program, and what it imports
//! comes with it. Every line remembers the line of the component it came from, and that is
//! the line a diagnostic or a trap names.
//!
//! [`crate::render`] evaluates the same view in the compiler. The two share its tables
//! ([`tag_for`], [`markup_attr`], [`is_flag`], [`is_address`]) and
//! `compiler/tests/component_lowering.rs` holds them to the same markup.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::ast::{Attr, Component, Element, EnumDecl, PropDecl};
use crate::diagnostic::Span;
use crate::program::{BUILT_IN_NAMES, reserved_name};
use crate::render::{
    Part, condition, is_address, is_flag, is_void, is_written_out, markup_attr, parts, tag_for,
    unquote,
};
use crate::resolve::{Imported, Tables, Ty, is_number, tables};
use crate::viewexpr::{self, Expr};

/// A component as a module's source.
#[derive(Debug)]
pub struct Module {
    /// The module, in Mzizi.
    pub source: String,
    /// For each line of it, the place in the component it came from.
    pub spans: Vec<Span>,
    /// The modules it imports: the component's own, and those whose types it reaches.
    pub imports: BTreeSet<String>,
}

/// What a component holds that does not lower, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// Where it is.
    pub span: Span,
    /// What it is.
    pub say: String,
}

/// The public names the module declares itself, which a component's own types and variants
/// cannot have. Every other name it makes gives way to the component's ([`Writer::free`]).
const OWN: &[&str] = &["props", "markup", "html", "defaults"];

/// The names in [`PLAIN`] and [`OPENS`], the three functions first, none of which is a word of their text literals.
const HELPERS: &[&str] = &[
    "plain",
    "opens",
    "names_a_host",
    "value",
    "safe",
    "letter",
    "address",
    "picture",
    "before",
    "mark",
    "rest",
    "place",
    "small",
    "first",
    "slashes",
    "host",
];

/// The component as the source of a module. `imported` is what the checker read; a component
/// with errors is never given to this.
pub fn module(c: &Component, imported: &Imported) -> Result<Module, Refusal> {
    let types = tables(c, imported);
    let mut w = Writer {
        c,
        imported,
        types,
        out: Vec::new(),
        depth: 1,
        at: c.name_span,
        pending: Vec::new(),
        bindings: Vec::new(),
        helpers: BTreeSet::new(),
        modules: c.imports.iter().map(|(m, _)| m.clone()).collect(),
        taken: taken(c, imported),
    };
    for (name, span) in (c.enums.iter())
        .map(|e| (&e.name, e.variants.first().map_or(c.name_span, |v| v.span)))
        .chain(c.records.iter().map(|r| (&r.name, r.span)))
        .chain((c.enums.iter()).flat_map(|e| e.variants.iter().map(|v| (&v.name, v.span))))
    {
        if OWN.contains(&name.as_str()) {
            return Err(Refusal {
                span,
                say: format!(
                    "`{name}` is a name the lowered component gives itself — call this something else"
                ),
            });
        }
    }
    w.declarations()?;
    w.defaults()?;
    w.html()?;
    w.helpers();
    let mut lines = vec![(c.name_span, format!("module {}", c.name))];
    lines.extend(
        w.modules
            .iter()
            .map(|m| (c.name_span, format!("  import {m}"))),
    );
    lines.append(&mut w.out);
    lines.push((c.name_span, format!("end module {}", c.name)));
    let mut source = String::new();
    let mut spans = Vec::with_capacity(lines.len());
    for (span, line) in lines {
        let _ = writeln!(source, "{line}");
        spans.push(span);
    }
    Ok(Module {
        source,
        spans,
        imports: w.modules,
    })
}

/// Every name in the module that is not one this writer makes.
fn taken(c: &Component, imported: &Imported) -> BTreeSet<String> {
    let enums = c.enums.iter().map(|e| &e.name);
    let variants = (c.enums.iter()).flat_map(|e| e.variants.iter().map(|v| &v.name));
    let records = c.records.iter().map(|r| &r.name);
    let modules = c.imports.iter().map(|(m, _)| m);
    let reached = (imported.enums.iter().map(|e| &e.name))
        .chain(imported.records.keys())
        .filter_map(|n| Some(n.split_once('.')?.0));
    (enums.chain(variants).chain(records).chain(modules))
        .map(String::as_str)
        .chain(reached)
        .chain(OWN.iter().copied())
        .chain(BUILT_IN_NAMES.iter().copied())
        .map(str::to_string)
        .collect()
}

/// A piece of the markup being written.
enum Piece {
    /// Markup known now.
    Markup(String),
    /// An expression in the module, already escaped or with nothing in it to escape.
    Expr(String),
}

/// A value in a view.
enum Val {
    /// Text known now.
    Known(String),
    /// A value worked out when the component is drawn.
    Expr(String, Ty),
}

struct Writer<'a> {
    c: &'a Component,
    imported: &'a Imported,
    types: Tables,
    /// The module's lines, each with the place it came from.
    out: Vec<(Span, String)>,
    depth: usize,
    /// The element or declaration being written.
    at: Span,
    /// Markup not yet on a line, so a run of it is one line.
    pending: Vec<Piece>,
    /// The `for each` bindings in scope, with their types.
    bindings: Vec<(String, Ty)>,
    helpers: BTreeSet<&'static str>,
    modules: BTreeSet<String>,
    /// The names a binding, a parameter or a function of this writer's cannot have.
    taken: BTreeSet<String>,
}

type Result<T, E = Refusal> = std::result::Result<T, E>;

/// `value` inside a Mzizi text literal.
fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' | '"' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 32 => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Whether markup holds one of the characters that are escaped.
fn needs_escape(text: &str) -> bool {
    text.contains(['&', '<', '>', '"', '\''])
}

impl Writer<'_> {
    /// A name of this writer's, or one made from it where the component has that name.
    fn free(&self, name: &str) -> String {
        self.free_with(name, "_here")
    }

    fn free_with(&self, name: &str, ending: &str) -> String {
        let mut name = name.to_string();
        while self.taken.contains(&name) || reserved_name(&name).is_some() {
            name.push_str(ending);
        }
        name
    }

    fn line(&mut self, text: impl AsRef<str>) {
        let text = format!("{}{}", "  ".repeat(self.depth), text.as_ref());
        self.out.push((self.at, text));
    }

    fn refuse<T>(&self, say: impl Into<String>) -> Result<T> {
        Err(Refusal {
            span: self.at,
            say: say.into(),
        })
    }

    fn find_enum(&self, name: &str) -> Option<&EnumDecl> {
        (self.c.enums.iter())
            .chain(&self.imported.enums)
            .find(|e| e.name == name)
    }

    /// A type as the module writes it.
    fn ty(&mut self, ty: &Ty) -> Result<String> {
        Ok(match ty {
            Ty::Content => "markup".to_string(),
            Ty::List(t) => format!("list({})", self.ty(t)?),
            Ty::Option(t) => format!("option({})", self.ty(t)?),
            Ty::Enum(n) | Ty::Record(n) => {
                self.import_of(n);
                n.clone()
            }
            Ty::Bool | Ty::Int | Ty::Float | Ty::Text => ty.to_string(),
            Ty::Event(_) | Ty::Fn | Ty::Other(_) | Ty::Unknown => {
                return self.refuse(format!("a value of type {ty} does not lower yet"));
            }
        })
    }

    /// Import the module a qualified name belongs to, which the component may reach only
    /// through another's fields.
    fn import_of(&mut self, name: &str) {
        if let Some((module, _)) = name.split_once('.') {
            self.modules.insert(module.to_string());
        }
    }

    /// The component's props that are values, with their types.
    fn props(&self) -> Vec<(&PropDecl, Ty)> {
        (self.c.props.iter())
            .filter_map(|p| {
                let ty = self.types.props.get(&p.name)?.clone();
                (!matches!(ty, Ty::Event(_))).then_some((p, ty))
            })
            .collect()
    }

    fn declarations(&mut self) -> Result<()> {
        for e in &self.c.enums {
            self.at = e.variants.first().map_or(self.c.name_span, |v| v.span);
            self.line(format!("public enum {}", e.name));
            self.depth += 1;
            for v in &e.variants {
                self.at = v.span;
                let mut row = v.name.clone();
                for (col, written) in &v.columns {
                    // A column that names another enum's variant is a function instead: a
                    // module's column is a literal.
                    if let Some(Ty::Enum(_)) = self.column(&e.name, col) {
                        continue;
                    }
                    let value = if written.starts_with('"') {
                        format!("\"{}\"", quoted(unquote(written)))
                    } else {
                        written.clone()
                    };
                    let _ = write!(row, " {col} {value}");
                }
                self.line(row);
            }
            self.depth -= 1;
            self.line("end");
        }
        for e in &self.c.enums {
            let Some(first) = e.variants.first() else {
                continue;
            };
            for (col, _) in &first.columns {
                let Some(Ty::Enum(other)) = self.column(&e.name, col).cloned() else {
                    continue;
                };
                self.line(format!("fn {}_of_{}(of: {}): {other}", col, e.name, e.name));
                self.depth += 1;
                self.line("match of");
                self.depth += 1;
                for v in &e.variants {
                    self.at = v.span;
                    let Some((_, named)) = v.columns.iter().find(|(c, _)| c == col) else {
                        continue;
                    };
                    self.line(format!("case {}", v.name));
                    self.line(format!("  return {other}.{named}"));
                }
                self.depth -= 1;
                self.line("end");
                self.depth -= 1;
                self.line(format!("end fn {}_of_{}", col, e.name));
            }
        }
        for r in &self.c.records {
            self.at = r.span;
            self.line(format!("public record {}", r.name));
            let fields = self.types.records.get(&r.name).cloned().unwrap_or_default();
            for (name, ty) in &fields {
                let ty = self.ty(ty)?;
                self.line(format!("  field {name}: {ty}"));
            }
            self.line("end");
        }
        if self.props().iter().any(|(_, ty)| *ty == Ty::Content) {
            self.at = self.c.name_span;
            self.line("## Markup that is already drawn and escaped, by another component.");
            self.line("public record markup");
            self.line("  field html: text");
            self.line("end");
        }
        self.at = self.c.name_span;
        let props: Vec<(String, Span, Ty)> = self
            .props()
            .into_iter()
            .map(|(p, ty)| (p.name.clone(), p.span, ty))
            .collect();
        self.line("public record props");
        for (name, span, ty) in props {
            self.at = span;
            let ty = self.ty(&ty)?;
            self.line(format!("  field {name}: {ty}"));
        }
        self.at = self.c.name_span;
        self.line("end");
        Ok(())
    }

    fn column(&self, of: &str, col: &str) -> Option<&Ty> {
        self.types.columns.get(&(of.to_string(), col.to_string()))
    }

    /// `defaults`: the props an app must pass are its parameters, and the rest have the
    /// value they have when omitted.
    fn defaults(&mut self) -> Result<()> {
        let mut params = Vec::new();
        let mut fields = Vec::new();
        let props: Vec<(String, Option<String>, Ty)> = self
            .props()
            .into_iter()
            .map(|(p, ty)| (p.name.clone(), p.default.clone(), ty))
            .collect();
        for (name, default, ty) in props {
            let value = match (&default, &ty) {
                (Some(written), Ty::Enum(e)) => format!("{e}.{written}"),
                (Some(written), _) if written.starts_with('"') => {
                    format!("\"{}\"", quoted(unquote(written)))
                }
                (Some(written), _) => written.clone(),
                (None, Ty::Option(_)) => "none".to_string(),
                (None, Ty::List(_)) => "[]".to_string(),
                (None, Ty::Content) => "markup(html = \"\")".to_string(),
                (None, _) => {
                    let ty = self.ty(&ty)?;
                    // A prop can be called what a parameter cannot: `prop text: text`.
                    let mut param = self.free_with(&name, "_given");
                    if HELPERS[..3].contains(&param.as_str()) {
                        param.push_str("_given");
                    }
                    params.push(format!("{param}: {ty}"));
                    param
                }
            };
            fields.push(format!("{name} = {value}"));
        }
        self.line("## The props with everything an app can leave out left out.");
        let params = if params.is_empty() {
            String::new()
        } else {
            format!("({})", params.join(", "))
        };
        self.line(format!("public fn defaults{params}: props"));
        self.line(format!("  return props({})", fields.join(", ")));
        self.line("end fn defaults");
        Ok(())
    }

    fn html(&mut self) -> Result<()> {
        self.at = self.c.name_span;
        self.line(format!(
            "## `{}`, drawn: HTML, with every value escaped.",
            self.c.name
        ));
        let given = self.free("given");
        let out = self.free("out");
        self.line(format!("public fn html({given}: props): text"));
        self.depth += 1;
        self.line(format!("var {out} = \"\""));
        for el in self.c.view.as_deref().unwrap_or(&[]) {
            self.element(el)?;
        }
        self.flush();
        self.at = self.c.name_span;
        self.line(format!("return {out}"));
        self.depth -= 1;
        self.line("end fn html");
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Markup
    // -----------------------------------------------------------------------------------

    fn markup(&mut self, text: &str) {
        if let Some(Piece::Markup(last)) = self.pending.last_mut() {
            last.push_str(text);
        } else {
            self.pending.push(Piece::Markup(text.to_string()));
        }
    }

    /// The markup waiting, as one line that adds it.
    fn flush(&mut self) {
        let pieces = std::mem::take(&mut self.pending);
        if pieces.is_empty() {
            return;
        }
        let out = self.free("out");
        let mut text = format!("{{{out}}}");
        for piece in pieces {
            match piece {
                Piece::Markup(m) => text.push_str(&quoted(&m)),
                Piece::Expr(e) => {
                    let _ = write!(text, "{{{e}}}");
                }
            }
        }
        self.line(format!("{out} = \"{text}\""));
    }

    fn open(&mut self, line: impl AsRef<str>) {
        self.flush();
        self.line(line);
        self.depth += 1;
    }

    fn close(&mut self, line: &str) {
        self.flush();
        self.depth -= 1;
        self.line(line);
    }

    /// A value's markup, escaped now or by the module.
    fn write(&mut self, value: Val) -> Result<()> {
        match value {
            Val::Known(text) => self.markup(&crate::render::escape(&text)),
            Val::Expr(expr, ty) => {
                let plain = match &ty {
                    Ty::Bool | Ty::Int | Ty::Float | Ty::Enum(_) => true,
                    Ty::Text => self.column_is_plain(&expr),
                    _ => return self.refuse(format!("`{expr}` is {ty}, which has no text")),
                };
                let expr = if plain {
                    expr
                } else {
                    self.helpers.insert("plain");
                    format!("{}({expr})", self.free("plain"))
                };
                // Arithmetic can trap, so it has a line of its own that names its attribute.
                let traps = expr.starts_with('(');
                if traps {
                    self.flush();
                }
                self.pending.push(Piece::Expr(expr));
                if traps {
                    self.flush();
                }
            }
        }
        Ok(())
    }

    /// Whether an expression reads an enum's column and no variant's holds a character that
    /// is escaped.
    fn column_is_plain(&self, expr: &str) -> bool {
        let Some((of, col)) = expr.rsplit_once('.') else {
            return false;
        };
        let Some(Ty::Enum(name)) = self.expr_ty(of) else {
            return false;
        };
        self.find_enum(&name).is_some_and(|e| {
            e.variants.iter().all(|v| {
                (v.columns.iter()).all(|(c, written)| c != col || !needs_escape(unquote(written)))
            })
        })
    }

    /// The type of an expression this writer made for a path.
    fn expr_ty(&self, expr: &str) -> Option<Ty> {
        if let Some((called, _)) = expr.split_once('(') {
            let (col, of) = called.rsplit_once("_of_")?;
            return self.column(of, col).cloned();
        }
        let path = (expr.strip_prefix(&format!("{}.", self.free("given"))))
            .or_else(|| expr.strip_prefix("each_"))
            .unwrap_or(expr);
        self.walk(path).ok().map(|(_, ty)| ty)
    }

    // -----------------------------------------------------------------------------------
    // Values
    // -----------------------------------------------------------------------------------

    /// A path in the view, as the module writes it, with its type. Options on the way are
    /// read as what they hold: the checker saw each narrowed, and the module's checker does
    /// again.
    fn walk(&self, path: &str) -> Result<(String, Ty)> {
        let segments: Vec<&str> = path.split('.').collect();
        let head = segments[0];
        let bound = self.bindings.iter().rev().find(|(n, _)| n == head);
        let (mut expr, mut ty, mut next) = if let Some((name, ty)) = bound {
            (format!("each_{name}"), ty.clone(), 1)
        } else if let Some(ty) = self.types.props.get(head) {
            (format!("{}.{head}", self.free("given")), ty.clone(), 1)
        } else if let (Some(_), Some(variant)) = (self.find_enum(head), segments.get(1)) {
            (format!("{head}.{variant}"), Ty::Enum(head.to_string()), 2)
        } else if let Some(e) =
            (self.c.enums.iter()).find(|e| e.variants.iter().any(|v| v.name == head))
        {
            (format!("{}.{head}", e.name), Ty::Enum(e.name.clone()), 1)
        } else {
            return self.refuse(format!(
                "`{path}` is another component's, and one component inside another does not lower yet (tracker U2)"
            ));
        };
        while next < segments.len() {
            let member = segments[next];
            while let Ty::Option(inner) = ty {
                ty = *inner;
            }
            ty = match &ty {
                Ty::Record(name) => {
                    let fields = self.types.records.get(name);
                    let field = fields.and_then(|f| f.iter().find(|(n, _)| n == member));
                    expr = format!("{expr}.{member}");
                    field.map(|(_, ty)| ty.clone())
                }
                Ty::Enum(name) => {
                    let col = self.column(name, member).cloned();
                    expr = match col {
                        Some(Ty::Enum(_)) => format!("{member}_of_{name}({expr})"),
                        _ => format!("{expr}.{member}"),
                    };
                    col
                }
                _ => None,
            }
            .ok_or_else(|| Refusal {
                span: self.at,
                say: format!("`{path}` does not resolve to a value"),
            })?;
            next += 1;
        }
        Ok((expr, ty))
    }

    /// A path's value: text known now when the view names the variant itself.
    fn path(&self, path: &str) -> Result<Val> {
        let (expr, ty) = self.walk(path)?;
        let mut inner = ty;
        while let Ty::Option(t) = inner {
            inner = *t;
        }
        if let Some((of, variant)) = expr.split_once('.')
            && inner == Ty::Enum(of.to_string())
        {
            return Ok(Val::Known(variant.to_string()));
        }
        Ok(Val::Expr(expr, inner))
    }

    fn arithmetic(&self, e: &Expr) -> Result<String> {
        Ok(match e {
            Expr::Int(n) => n.to_string(),
            Expr::Path(p) => match self.path(p)? {
                Val::Known(t) | Val::Expr(t, _) => t,
            },
            Expr::Neg(e) => format!("(-{})", self.arithmetic(e)?),
            Expr::Bin(op, a, b) => {
                format!("({} {op} {})", self.arithmetic(a)?, self.arithmetic(b)?)
            }
            Expr::MinMax(is_min, a, b) => format!(
                "({}).{}({})",
                self.arithmetic(a)?,
                if *is_min { "min" } else { "max" },
                self.arithmetic(b)?
            ),
        })
    }

    /// An attribute's value as the parts it is written in, or `None` for `none`.
    fn value(&self, written: &str) -> Result<Option<Vec<Val>>> {
        if written.starts_with('"') {
            let Some(parts) = parts(unquote(written)) else {
                return self.refuse(format!("{written} has a `{{` that is never closed"));
            };
            let mut out = Vec::new();
            for part in parts {
                out.push(match part {
                    Part::Text(t) => Val::Known(t.to_string()),
                    Part::Body(body) => match viewexpr::parse(body) {
                        Ok(Expr::Path(p)) => self.path(&p)?,
                        Ok(e) => Val::Expr(self.arithmetic(&e)?, Ty::Int),
                        Err(e) => return self.refuse(format!("`{{{body}}}`: {}", e.say)),
                    },
                });
            }
            return Ok(Some(out));
        }
        if matches!(written, "none" | "nothing") {
            return Ok(None);
        }
        if is_number(written) || matches!(written, "true" | "false") {
            return Ok(Some(vec![Val::Known(written.to_string())]));
        }
        Ok(Some(vec![self.path(written)?]))
    }

    /// A condition, from its words.
    fn condition(&mut self, words: &[&Attr]) -> Result<String> {
        let shape: Vec<&str> = words.iter().map(|a| a.name.as_str()).collect();
        Ok(match shape.as_slice() {
            [""] => self.walk(&words[0].value)?.0,
            ["not"] => format!("not {}", self.walk(&words[0].value)?.0),
            ["", "is"] => {
                let (expr, ty) = self.walk(&words[0].value)?;
                let absent = matches!(ty, Ty::Option(_)) && words[1].value == "none";
                let mut of = ty;
                while let Ty::Option(inner) = of {
                    of = *inner;
                }
                match of {
                    _ if absent => format!("{expr} is none"),
                    Ty::Content => format!("{expr}.html is \"\""),
                    Ty::Enum(e) => {
                        self.import_of(&e);
                        format!("{expr} is {e}.{}", words[1].value)
                    }
                    _ => format!("{expr} is {}", words[1].value),
                }
            }
            _ => return self.refuse("this condition does not lower"),
        })
    }

    // -----------------------------------------------------------------------------------
    // The view
    // -----------------------------------------------------------------------------------

    fn element(&mut self, el: &Element) -> Result<()> {
        self.at = el.span;
        match el.tag.as_str() {
            "nothing" => return Ok(()),
            "when" => {
                let test = self.condition(&condition(el))?;
                self.open(format!("when {test}"));
                self.children(&el.children)?;
                if let Some(otherwise) = &el.else_children {
                    self.at = el.span;
                    self.close("else");
                    self.depth += 1;
                    self.children(otherwise)?;
                }
                self.at = el.span;
                self.close("end");
                return Ok(());
            }
            "for" => {
                let (Some(each), Some(source)) = (el.attrs.first(), el.attrs.get(1)) else {
                    return self.refuse("a `for` with no list");
                };
                let (list, ty) = self.walk(&source.value)?;
                let Ty::List(item) = ty else {
                    return self.refuse(format!("`{}` is not a list", source.value));
                };
                self.open(format!("for each each_{} in {list}", each.value));
                self.bindings.push((each.value.clone(), *item));
                self.children(&el.children)?;
                self.bindings.pop();
                self.at = el.span;
                self.close("end");
                return Ok(());
            }
            word if self.types.props.get(word) == Some(&Ty::Content) => {
                let given = self.free("given");
                self.pending
                    .push(Piece::Expr(format!("{given}.{word}.html")));
                return Ok(());
            }
            _ => {}
        }
        let word = el.tag.as_str();
        let Some(tag) = tag_for(word) else {
            return self.refuse(format!(
                "`{word}` has no markup of its own: it is another component, which does not lower inside this one yet (tracker U2), or a word the element table does not have"
            ));
        };
        self.markup(&format!("<{tag}"));
        let named: Vec<&Attr> = el.attrs.iter().filter(|a| !a.name.is_empty()).collect();
        for attr in named.iter().filter(|a| a.name != "text") {
            if let Some(name) = markup_attr(&attr.name) {
                self.attribute(attr, &name, tag)?;
            }
        }
        self.markup(">");
        let texts: Vec<&&Attr> = named.iter().filter(|a| a.name == "text").collect();
        if is_void(tag) {
            if texts.is_empty() && el.children.is_empty() {
                return Ok(());
            }
            self.at = el.span;
            return self.refuse(format!("`{word}` is a `{tag}`, which cannot have children"));
        }
        for attr in texts {
            self.chain(attr, &mut |w, written| {
                for part in w.value(written)?.into_iter().flatten() {
                    w.write(part)?;
                }
                Ok(())
            })?;
        }
        self.children(&el.children)?;
        self.markup(&format!("</{tag}>"));
        Ok(())
    }

    fn children(&mut self, children: &[Element]) -> Result<()> {
        children.iter().try_for_each(|el| self.element(el))
    }

    /// An attribute's alternatives, each with the condition it is written for.
    fn chain(
        &mut self,
        attr: &Attr,
        write: &mut dyn FnMut(&mut Self, &str) -> Result<()>,
    ) -> Result<()> {
        self.at = attr.span;
        if attr.guard.is_none() {
            return write(self, &attr.value);
        }
        let mut opened = false;
        for link in std::iter::once(attr).chain(&attr.otherwise) {
            if opened {
                self.flush();
                self.depth -= 1;
            }
            match &link.guard {
                Some(words) => {
                    let test = self.condition(&words.iter().collect::<Vec<_>>())?;
                    let otherwise = if opened { "else " } else { "" };
                    self.open(format!("{otherwise}when {test}"));
                }
                None => self.open("else"),
            }
            opened = true;
            write(self, &link.value)?;
            if link.guard.is_none() {
                break;
            }
        }
        self.close("end");
        Ok(())
    }

    fn attribute(&mut self, attr: &Attr, name: &str, tag: &str) -> Result<()> {
        self.chain(attr, &mut |w, written| {
            let Some(value) = w.value(written)? else {
                return Ok(());
            };
            if is_flag(name) {
                return w.flag(name, value);
            }
            if is_address(name) && !is_written_out(written) {
                return w.address(name, value, tag == "img");
            }
            w.markup(&format!(" {name}=\""));
            for part in value {
                w.write(part)?;
            }
            w.markup("\"");
            Ok(())
        })
    }

    /// An attribute that is there or not.
    fn flag(&mut self, name: &str, value: Vec<Val>) -> Result<()> {
        match value.into_iter().next() {
            Some(Val::Known(v)) => {
                if v == "true" {
                    self.markup(&format!(" {name}=\"\""));
                }
            }
            Some(Val::Expr(test, _)) => {
                self.open(format!("when {test}"));
                self.markup(&format!(" {name}=\"\""));
                self.close("end");
            }
            None => {}
        }
        Ok(())
    }

    /// An address the app passed: left out unless a browser opens it.
    fn address(&mut self, name: &str, value: Vec<Val>, picture: bool) -> Result<()> {
        let mut text = String::new();
        for part in &value {
            match part {
                Val::Known(t) => text.push_str(&quoted(t)),
                Val::Expr(e, _) => {
                    let _ = write!(text, "{{{e}}}");
                }
            }
        }
        self.helpers.extend(["opens", "plain"]);
        let whole = match value.as_slice() {
            [Val::Expr(e, Ty::Text)] => e.clone(),
            _ => format!("\"{text}\""),
        };
        let opens = self.free("opens");
        self.open(format!("when {opens}({whole}, {picture})"));
        self.markup(&format!(" {name}=\""));
        for part in value {
            self.write(part)?;
        }
        self.markup("\"");
        self.close("end");
        Ok(())
    }

    /// A helper's source, with any of [`HELPERS`] the component has too called something else.
    fn renamed(&self, source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut word = String::new();
        for c in source.chars().chain([' ']) {
            if c.is_ascii_lowercase() || c == '_' {
                word.push(c);
                continue;
            }
            if HELPERS.contains(&word.as_str()) {
                word = self.free(&word);
            }
            out.push_str(&word);
            word.clear();
            out.push(c);
        }
        out
    }

    fn helpers(&mut self) {
        self.at = self.c.name_span;
        for name in std::mem::take(&mut self.helpers) {
            let source = match name {
                "plain" => PLAIN,
                _ => OPENS,
            };
            let source = self.renamed(source);
            for line in source.lines() {
                self.line(line);
            }
        }
    }
}

/// [`crate::render::escape`], in Mzizi.
const PLAIN: &str = r#"## The five characters that mean something in HTML, written so that they do not.
fn plain(value: text): text
  var safe = ""
  for each letter in value.chars()
    match letter
      case "&"
        safe = "{safe}&#38;"
      case "<"
        safe = "{safe}&#60;"
      case ">"
        safe = "{safe}&#62;"
      case "\""
        safe = "{safe}&#34;"
      case "'"
        safe = "{safe}&#39;"
      else
        safe = "{safe}{letter}"
    end
  end
  return safe
end fn plain"#;

/// [`crate::render::opens`], in Mzizi.
const OPENS: &str = r##"## Whether a browser opens the address, rather than runs it or sends a name with it.
fn opens(address: text, picture: bool): bool
  var before = ""
  var mark = ""
  var rest = ""
  for each letter in address.chars()
    when "\u{0}\u{1}\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}\u{8}\u{9}\u{a}\u{b}\u{c}\u{d}\u{e}\u{f}\u{10}\u{11}\u{12}\u{13}\u{14}\u{15}\u{16}\u{17}\u{18}\u{19}\u{1a}\u{1b}\u{1c}\u{1d}\u{1e}\u{1f} \u{7f}".contains(letter)
      return false
    else when mark is not ""
      rest = "{rest}{letter}"
    else when ":/\\?#".contains(letter)
      mark = letter
    else
      let place = "ABCDEFGHIJKLMNOPQRSTUVWXYZ".find(letter)
      let small = when place is none
        letter
      else
        "abcdefghijklmnopqrstuvwxyz"[place] otherwise letter
      end
      before = "{before}{small}"
    end
  end
  when mark is ":"
    match before
      case "http" "https"
        return names_a_host(rest)
      case "mailto" "tel"
        return true
      case "data"
        return picture and rest.starts_with("image/")
      else
        return false
    end
  end
  let first = rest[0] otherwise ""
  when (mark is "/" or mark is "\\") and (first is "/" or first is "\\")
    return names_a_host("{mark}{rest}")
  end
  return address is not ""
end fn opens

fn names_a_host(rest: text): bool
  var slashes = 0
  var host = false
  for each letter in rest.chars()
    when letter is "/" or letter is "\\"
      when host
        return slashes is 2
      end
      slashes = slashes + 1
    else when letter is "?" or letter is "#"
      return host and slashes is 2
    else when letter is "@"
      return false
    else
      host = true
    end
  end
  return host and slashes is 2
end fn names_a_host"##;

/// What a component's author wrote for an address is theirs; only the tests read these.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render::opens, resolve::absence_test};

    #[test]
    fn a_literal_keeps_what_was_written() {
        assert_eq!(quoted("a\"b{c}\\d\n"), "a\\\"b\\{c\\}\\\\d\\n");
        assert!(needs_escape("[&_svg]:size-4") && !needs_escape("size-4"));
    }

    #[test]
    fn an_address_is_opened_or_left_out() {
        for yes in [
            "/a",
            "a/b",
            "?q=1",
            "#top",
            "https://mzizi.dev/a@b",
            "HTTP://x",
            "mailto:a@b.c",
            "//host/x",
        ] {
            assert!(opens(yes, false), "{yes}");
        }
        for no in [
            "",
            "javascript:alert(1)",
            "JavaScript:x",
            "https:x",
            "https://",
            "https://a@b",
            "//a@b",
            "///x",
            "data:image/png;base64,x",
            "a b",
            "\tjavascript:x",
        ] {
            assert!(!opens(no, false), "{no}");
        }
        assert!(opens("data:image/png;base64,x", true) && !opens("data:text/html,x", true));
    }

    #[test]
    fn a_path_tested_for_absence() {
        let word = |name: &str, value: &str| Attr {
            name: name.to_string(),
            value: value.to_string(),
            span: Span::single(1, 1, 1),
            segments: Vec::new(),
            guard: None,
            otherwise: Vec::new(),
        };
        assert_eq!(
            absence_test(&[word("", "hint"), word("is", "none")]),
            Some("hint")
        );
        assert_eq!(absence_test(&[word("", "size"), word("is", "sm")]), None);
    }
}
