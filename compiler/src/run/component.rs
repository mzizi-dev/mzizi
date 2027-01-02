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
//! ([`tag_for`], [`markup_on`], [`is_flag`], [`is_address`]) and
//! `compiler/tests/component_lowering.rs` holds them to the same markup.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::ast::{Attr, CodeLine, Component, EXTRA, Element, EnumDecl, Handler, PropDecl};
use crate::diagnostic::Span;
use crate::live::{Live, wire, words};
use crate::program::{BUILT_IN_NAMES, reserved_name};
use crate::render::{
    FETCHES, Part, condition, is_address, is_flag, is_void, is_written_out, markup_on, parts,
    tag_for, unquote,
};
use crate::resolve::{Imported, Part as Composed, Tables, Ty, is_number, tables, type_of};
use crate::viewexpr::{self, Expr};

use super::door::Door;

/// A component as a module's source.
#[derive(Debug)]
pub struct Module {
    /// The module, in Mzizi.
    pub source: String,
    /// For each line of it, the place in the component it came from.
    pub spans: Vec<Span>,
    /// The lines of it, from 1, that stand as they do in the component, so that a column in one
    /// is a column of the component's line.
    pub exact: BTreeSet<u32>,
    /// What it imports: the component's own, and those whose types it reaches.
    pub imports: BTreeSet<String>,
    /// What its door for a host that is not Rust needs to know.
    pub door: Door,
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

/// Those a component that answers a person has besides.
const LIVE_OWN: &[&str] = &[
    "state",
    "answer",
    "start",
    "html_at",
    "drawn_at",
    "inside_at",
    "shown_at",
    "page_values",
];

/// The names in [`PLAIN`], [`OPENS`], [`OPENS_EACH`] and [`STAYS`], the six functions first, none of which is a word of their text literals.
const HELPERS: &[&str] = &[
    "plain",
    "opens",
    "opens_each",
    "stays",
    "names_a_host",
    "takes",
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
    "wanted",
    "listed",
    "one",
    "size",
    "found",
    "rules",
    "word",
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
        drawn: 0,
        target: String::new(),
        pending: Vec::new(),
        bindings: Vec::new(),
        helpers: BTreeSet::new(),
        live: Live::of(c, imported),
        binding: false,
        exact: BTreeSet::new(),
        hears: BTreeMap::new(),
        unbound: BTreeSet::new(),
        bare: Vec::new(),
        counted: 0,
        modules: c.imports.iter().map(|(m, _)| m.clone()).collect(),
        taken: taken(c, imported),
    };
    w.target = w.free("out");
    for (name, span) in (c.enums.iter())
        .map(|e| (&e.name, e.variants.first().map_or(c.name_span, |v| v.span)))
        .chain(c.records.iter().map(|r| (&r.name, r.span)))
        .chain((c.enums.iter()).flat_map(|e| e.variants.iter().map(|v| (&v.name, v.span))))
        .chain(c.imports.iter().map(|(name, span)| (name, *span)))
        .chain(c.handlers.iter().map(|h| (&h.name, h.span)))
        .chain((c.states.iter().chain(&c.lets)).map(|w| (&w.name, w.span)))
    {
        let own =
            OWN.contains(&name.as_str()) || (c.is_live() && LIVE_OWN.contains(&name.as_str()));
        if own {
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
    if c.is_live() {
        w.answers()?;
    }
    w.html()?;
    w.helpers();
    let door = Door {
        needed: (w.props().into_iter())
            .filter(|(p, ty)| omitted(p, ty, "").is_none())
            .map(|(p, _)| p.name.clone())
            .collect(),
        hears: std::mem::take(&mut w.hears),
        reshapes: (c.view.iter().flatten()).any(|el| w.live.reshapes(el)),
    };
    let mut lines = vec![(c.name_span, format!("module {}", c.name))];
    lines.extend(
        w.modules
            .iter()
            .map(|m| (c.name_span, format!("  import {m}"))),
    );
    let before = lines.len() as u32;
    let exact = w.exact.iter().map(|line| line + before).collect();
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
        exact,
        imports: w.modules,
        door,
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
    let worked = c.states.iter().chain(&c.lets).map(|w| &w.name);
    let fns = c.handlers.iter().map(|h| &h.name);
    // What a program in the component is read with: its props, and the names it binds itself.
    let bound = (c.has_code().then_some(&c.props).into_iter().flatten()).map(|p| &p.name);
    let held = c.handlers.iter().filter_map(|h| Some(&h.param.as_ref()?.0));
    let mut looped = Vec::new();
    for el in c.view.as_deref().unwrap_or(&[]) {
        in_loops(el, &mut looped);
    }
    (enums.chain(variants).chain(records).chain(modules))
        .chain(looped)
        .chain(worked)
        .chain(fns)
        .chain(bound)
        .chain(held)
        .map(String::as_str)
        .chain(reached)
        .chain(OWN.iter().copied())
        .chain(LIVE_OWN.iter().copied().filter(|_| c.is_live()))
        .chain(BUILT_IN_NAMES.iter().copied())
        .map(str::to_string)
        .collect()
}

/// The names a program in a `for each` reads and binds: what the line names, and its `let`s.
fn in_loops<'c>(el: &'c Element, out: &mut Vec<&'c String>) {
    if !el.lets.is_empty() {
        let named = |a: &&Attr| matches!(a.name.as_str(), "each" | "at");
        out.extend(el.attrs.iter().filter(named).map(|a| &a.value));
        out.extend(el.lets.iter().map(|l| &l.name));
    }
    for child in el.children.iter().chain(el.else_children.iter().flatten()) {
        in_loops(child, out);
    }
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
    /// How many other components have been drawn so far, for names no two of them share.
    drawn: usize,
    /// The variable the markup being written goes to: the component's own, or the content of
    /// another component inside it.
    target: String,
    /// Markup not yet on a line, so a run of it is one line.
    pending: Vec<Piece>,
    /// The `for each` bindings in scope, with their types.
    bindings: Vec<(String, Ty)>,
    helpers: BTreeSet<&'static str>,
    /// What in the view changes, where the cursor stands.
    live: Live<'a>,
    /// Whether an element says which of its attributes change (`data-bind`).
    binding: bool,
    /// The lines of [`Writer::out`], from 1, that stand where the component has them.
    exact: BTreeSet<u32>,
    modules: BTreeSet<String>,
    /// The props that the code being written reads and no binding can be called: one with the
    /// name of a component it imports, or of a word of the language (`error`).
    unbound: BTreeSet<String>,
    /// What a `for each` names that a `let` in it reads, bound by the name the component uses.
    bare: Vec<String>,
    /// How many `for each` lines have said `at`, so that each has a count of its own.
    counted: usize,
    /// The functions a control is wired to, each with what the page calls it.
    hears: BTreeMap<String, String>,
    /// The names a binding, a parameter or a function of this writer's cannot have.
    taken: BTreeSet<String>,
}

type Result<T, E = Refusal> = std::result::Result<T, E>;

/// A prop's value when it is left out, as the module writes it, or `None` when it cannot be.
/// `owner` goes before the names a component's module gives itself.
fn omitted(prop: &PropDecl, ty: &Ty, owner: &str) -> Option<String> {
    Some(match (&prop.default, ty) {
        (Some(written), Ty::Enum(e)) => format!("{e}.{written}"),
        (Some(written), _) if written.starts_with('"') => {
            format!("\"{}\"", quoted(unquote(written)))
        }
        (Some(written), _) => plain_number(written),
        (None, Ty::Option(_)) => "none".to_string(),
        (None, Ty::List(_) | Ty::Attrs) => "[]".to_string(),
        (None, Ty::Content) => format!("{owner}markup(html = \"\")"),
        (None, _) => return None,
    })
}

/// A literal with a very small or large number in it written out, as a program writes one: the
/// lexer keeps `0.00000001` as `1.0e-8`.
fn plain_number(written: &str) -> String {
    match written.parse::<f64>() {
        Ok(x) if written.contains('e') && is_number(written) => {
            let digits = x.to_string();
            let point = if digits.contains('.') { "" } else { ".0" };
            format!("{digits}{point}")
        }
        _ => written.to_string(),
    }
}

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

impl<'a> Writer<'a> {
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

    /// What the module calls a `for each` binding.
    fn bound(&self, name: &str) -> String {
        self.free(&format!("each_{name}"))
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

    fn is_variant(&self, of: &str, name: &str) -> bool {
        self.find_enum(of)
            .is_some_and(|e| e.variants.iter().any(|v| v.name == name))
    }

    /// Whether a word places content: a prop, or what a `for each` over a list of it binds.
    fn is_content(&self, word: &str) -> bool {
        let bound = self.bindings.iter().rev().find(|(n, _)| n == word);
        bound
            .map(|(_, ty)| ty)
            .or_else(|| self.types.props.get(word))
            == Some(&Ty::Content)
    }

    /// Go over a `for each`: a line before it that starts counting, when it says `at i`. Returns
    /// the lines in it that count.
    fn counts(&mut self, el: &Element) -> Vec<String> {
        let Some(place) = el.attrs.get(2).filter(|a| a.name == "at") else {
            return Vec::new();
        };
        // The count stands outside the loop, where another loop beside this one has its own.
        self.counted += 1;
        let count = self.free(&format!("count_{}", self.counted));
        self.flush();
        self.line(format!("var {count} = -1"));
        self.bindings.push((place.value.clone(), Ty::Int));
        vec![
            format!("{count} = {count} + 1"),
            format!("let {} = {count}", self.bound(&place.value)),
        ]
    }

    /// The `let`s of a `for each`, for the item it is at. Returns how many names had been bound
    /// as the component writes them, for the end of the loop to go back to.
    fn work_out(&mut self, el: &Element) -> Result<usize> {
        let before = self.bare.len();
        let read: BTreeSet<&str> = (el.lets.iter().filter(|l| l.content().is_none()))
            .flat_map(|l| &l.lines)
            .flat_map(|l| words(&l.text))
            .collect();
        if !el.lets.is_empty() {
            self.flush();
        }
        // The module calls what a loop names something else, and a program here its own name.
        for (name, ty) in self.bindings.clone() {
            if ty != Ty::Content && read.contains(name.as_str()) && !self.bare.contains(&name) {
                self.at = el.span;
                self.line(format!("let {name} = {}", self.bound(&name)));
                self.bare.push(name);
            }
        }
        for worked in &el.lets {
            if let Some((list, at)) = worked.content().flatten() {
                self.at = worked.span;
                let (list, at) = (self.walk(list)?.0, self.walk(at)?.0);
                self.line(format!(
                    "let {} = {list}[{at}] otherwise markup(html = \"\")",
                    self.bound(&worked.name)
                ));
                self.bindings.push((worked.name.clone(), Ty::Content));
                continue;
            }
            for line in &worked.lines {
                self.code(line.number, line.text.clone());
            }
            self.at = worked.span;
            self.line(format!(
                "let {} = {}",
                self.bound(&worked.name),
                worked.name
            ));
            let ty = type_of(self.c, self.imported, &worked.ty);
            self.bindings.push((worked.name.clone(), ty));
            self.bare.push(worked.name.clone());
        }
        Ok(before)
    }

    /// A type as the module writes it.
    fn ty(&mut self, ty: &Ty) -> Result<String> {
        Ok(match ty {
            Ty::Content => "markup".to_string(),
            Ty::Attrs => "map(text, text)".to_string(),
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

    /// The events of a component that answers nothing itself: the app gives each the name of
    /// what it does, which the page's script gives back.
    fn heard_outside(&self) -> Vec<(String, Span)> {
        if self.c.is_live() {
            return Vec::new();
        }
        (self.c.props.iter())
            .filter(|p| matches!(self.types.props.get(&p.name), Some(Ty::Event(_))))
            .map(|p| (p.name.clone(), p.span))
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
        let content = |ty: &Ty| *ty == Ty::Content || *ty == Ty::List(Box::new(Ty::Content));
        if self.props().iter().any(|(_, ty)| content(ty)) {
            self.at = self.c.name_span;
            self.line("## Markup that is already drawn and escaped, by another component.");
            self.line("public record markup");
            self.line("  field html: text");
            self.line("end");
        }
        self.at = self.c.name_span;
        let mut props: Vec<(String, Span, Ty)> = self
            .props()
            .into_iter()
            .map(|(p, ty)| (p.name.clone(), p.span, ty))
            .collect();
        for (name, span) in self.heard_outside() {
            props.push((name, span, Ty::Option(Box::new(Ty::Text))));
        }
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
        let props: Vec<(String, Option<String>, Ty)> = (self.props().into_iter())
            .map(|(p, ty)| (p.name.clone(), omitted(p, &ty, ""), ty))
            .collect();
        for (name, default, ty) in props {
            let value = match default {
                Some(value) => value,
                None => {
                    let ty = self.ty(&ty)?;
                    // A prop can be called what a parameter cannot: `prop text: text`.
                    let mut param = self.free_with(&name, "_given");
                    if HELPERS[..6].contains(&param.as_str()) {
                        param.push_str("_given");
                    }
                    params.push(format!("{param}: {ty}"));
                    param
                }
            };
            fields.push(format!("{name} = {value}"));
        }
        fields.extend((self.heard_outside().into_iter()).map(|(name, _)| format!("{name} = none")));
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

    /// The functions that draw it. One that remembers nothing has `html` alone; the others are
    /// RFC-0017 §11's.
    fn html(&mut self) -> Result<()> {
        self.at = self.c.name_span;
        let c = self.c;
        let view = c.view.as_deref().unwrap_or(&[]);
        let (given, now) = (self.free("given"), self.free("now"));
        let drawn = format!("## `{}`, drawn: HTML, with every value escaped.", c.name);
        if c.states.is_empty() {
            self.line(drawn);
            if !c.is_live() {
                self.line(format!("public fn html({given}: props): text"));
                return self.draws("html", view, None);
            }
            self.line(format!("public fn html({given}: props): text"));
            self.line(format!("  return drawn_at({given}, \"\")"));
            self.line("end fn html");
            let on_root = self.free("on_root");
            self.line("## The same, with more on its first element.");
            self.line(format!(
                "public fn drawn_at({given}: props, {on_root}: text): text"
            ));
            return self.draws("drawn_at", view, Some(&on_root));
        }
        let on_root = self.free("on_root");
        self.line(format!("{drawn} As it starts."));
        self.line(format!("public fn html({given}: props): text"));
        self.line(format!("  return drawn_at({given}, start({given}), \"\")"));
        self.line("end fn html");
        self.line("## The same, as it is now.");
        self.line(format!(
            "public fn html_at({given}: props, {now}: state): text"
        ));
        self.line(format!("  return drawn_at({given}, {now}, \"\")"));
        self.line("end fn html_at");
        let Some(root) = view.iter().find(|el| el.tag != "nothing") else {
            return self.refuse(format!("`{}` has a state and draws nothing", c.name));
        };
        self.binding = true;
        self.line("## The same, with more on its first element.");
        self.line(format!(
            "public fn drawn_at({given}: props, {now}: state, {on_root}: text): text"
        ));
        self.depth += 1;
        self.worked_in_view(std::slice::from_ref(root), true)?;
        self.target = self.free("out");
        let (out, at) = (self.target.clone(), self.free("at"));
        self.line(format!("var {out} = \"\""));
        self.line(format!("var {at} = 0"));
        let tag = self.opening(root, Some(&on_root))?;
        if !is_void(tag) {
            self.pending
                .push(Piece::Expr(format!("inside_at({given}, {now})")));
            self.markup(&format!("</{tag}>"));
        }
        self.flush();
        self.at = c.name_span;
        self.line(format!("return {out}"));
        self.depth -= 1;
        self.line("end fn drawn_at");
        self.inside(root, tag)?;
        self.shown(root)
    }

    /// A function that draws `view`, from its first line on.
    fn draws(&mut self, name: &str, view: &[Element], on_root: Option<&str>) -> Result<()> {
        self.depth += 1;
        self.worked_in_view(view, false)?;
        let out = self.target.clone();
        self.line(format!("var {out} = \"\""));
        let mut on_root = on_root;
        for el in view {
            let plain = !matches!(el.tag.as_str(), "nothing" | "when" | "for")
                && !self.imported.parts.contains_key(&el.tag)
                && !self.is_content(&el.tag);
            if plain && on_root.is_some() {
                let tag = self.opening(el, on_root.take())?;
                self.rest(el, tag)?;
            } else {
                self.element(el)?;
            }
        }
        self.flush();
        self.at = self.c.name_span;
        self.line(format!("return {out}"));
        self.depth -= 1;
        self.line(format!("end fn {name}"));
        Ok(())
    }

    /// What is inside the first element, which is drawn again when what is in it changes.
    fn inside(&mut self, root: &Element, tag: &str) -> Result<()> {
        let (given, now) = (self.free("given"), self.free("now"));
        self.at = self.c.name_span;
        self.line("## What is inside its first element.");
        self.line(format!(
            "public fn inside_at({given}: props, {now}: state): text"
        ));
        self.depth += 1;
        let bound = (root.attrs.iter())
            .filter(|a| !a.name.is_empty() && self.live.attr(a))
            .filter(|a| wire(&a.name).is_none())
            .count();
        let (out, at) = (self.target.clone(), self.free("at"));
        if is_void(tag) {
            self.line("return \"\"");
        } else {
            self.worked_in_view(std::slice::from_ref(root), false)?;
            self.line(format!("var {out} = \"\""));
            self.line(format!("var {at} = {bound}"));
            self.filled(root)?;
            self.flush();
            self.at = self.c.name_span;
            self.line(format!("return {out}"));
        }
        self.depth -= 1;
        self.line("end fn inside_at");
        Ok(())
    }

    /// What its bound attributes and texts are now, in the order the page has them, and what
    /// elements there are.
    fn shown(&mut self, root: &Element) -> Result<()> {
        let (given, now) = (self.free("given"), self.free("now"));
        self.at = self.c.name_span;
        self.line("## What changes in the page: each value it is bound to, in order, and a text");
        self.line("## that differs where the elements do.");
        self.line("public record page_values");
        self.line("  field values: list(text)");
        self.line("  field shape: text");
        self.line("end");
        self.line(format!(
            "public fn shown_at({given}: props, {now}: state): page_values"
        ));
        self.depth += 1;
        self.worked_in_view(std::slice::from_ref(root), false)?;
        let (values, shape) = (self.free("values"), self.free("shape"));
        self.line(format!("var {values}: list(text) = []"));
        self.line(format!("var {shape} = \"\""));
        self.show(root)?;
        self.at = self.c.name_span;
        self.line(format!(
            "return page_values(values = {values}, shape = {shape})"
        ));
        self.depth -= 1;
        self.line("end fn shown_at");
        Ok(())
    }

    /// The lines of [`Writer::shown`] for an element: one value for each attribute that
    /// [`Writer::opening`] binds, in its order.
    fn show(&mut self, el: &Element) -> Result<()> {
        if !self.live.within(el) {
            return Ok(());
        }
        self.at = el.span;
        let shape = self.free("shape");
        let reshapes = self.live.shape(el);
        match el.tag.as_str() {
            "nothing" => {}
            "when" => {
                let test = self.condition(&condition(el))?;
                self.line(format!("when {test}"));
                for (mark, children) in [
                    ("a", el.children.as_slice()),
                    ("b", el.else_children.as_deref().unwrap_or(&[])),
                ] {
                    if mark == "b" {
                        self.at = el.span;
                        self.line("else");
                    }
                    self.depth += 1;
                    if reshapes {
                        self.line(format!("{shape} = \"{{{shape}}}{mark}\""));
                    }
                    let lines = self.out.len();
                    for child in children {
                        self.show(child)?;
                    }
                    if !reshapes && self.out.len() == lines {
                        self.line(format!("{shape} = {shape}"));
                    }
                    self.depth -= 1;
                }
                self.at = el.span;
                self.line("end");
            }
            "for" => {
                let (Some(each), Some(source)) = (el.attrs.first(), el.attrs.get(1)) else {
                    return self.refuse("a `for` with no list");
                };
                let (list, ty) = self.walk(&source.value)?;
                let Ty::List(item) = ty else {
                    return self.refuse(format!("`{}` is not a list", source.value));
                };
                let depth = self.bindings.len();
                let place = self.counts(el);
                self.line(format!("for each {} in {list}", self.bound(&each.value)));
                self.depth += 1;
                for line in place {
                    self.line(line);
                }
                if reshapes {
                    self.line(format!("{shape} = \"{{{shape}}},\""));
                }
                let outer = self.enter(el);
                self.bindings.push((each.value.clone(), *item));
                let bare = self.work_out(el)?;
                for child in &el.children {
                    self.show(child)?;
                }
                self.bindings.truncate(depth);
                self.bare.truncate(bare);
                self.live = outer;
                self.at = el.span;
                self.depth -= 1;
                self.line("end");
                if self.live.reshapes(el) {
                    self.line(format!("{shape} = \"{{{shape}}};\""));
                }
            }
            _ if reshapes => {
                // A component inside this one is drawn again whole when what it is given changes.
                let outer = std::mem::replace(&mut self.target, shape);
                self.element(el)?;
                self.flush();
                self.target = outer;
            }
            _ => {
                let tag = tag_for(&el.tag).unwrap_or_default();
                for attr in self.bound_attrs(el) {
                    self.show_attr(attr, tag)?;
                }
                for child in &el.children {
                    self.show(child)?;
                }
            }
        }
        Ok(())
    }

    /// One value for an attribute: `t` and its text, `1` or `0` for one that is there or not, or
    /// `-` where it is left out.
    fn show_attr(&mut self, attr: &Attr, tag: &str) -> Result<()> {
        self.at = attr.span;
        let name = markup_on(&attr.name, tag).unwrap_or_default();
        let absent = if is_flag(&name) { "0" } else { "-" };
        let links: Vec<&Attr> = std::iter::once(attr).chain(&attr.otherwise).collect();
        let values = self.free("values");
        let mut opened = false;
        let mut closed = attr.guard.is_none();
        for link in links {
            if let Some(words) = &link.guard {
                let test = self.condition(&words.iter().collect::<Vec<_>>())?;
                let otherwise = if opened { "else " } else { "" };
                self.line(format!("{otherwise}when {test}"));
                opened = true;
            } else if opened {
                self.line("else");
                closed = true;
            }
            self.depth += usize::from(opened);
            self.show_value(&link.value, &name, tag, absent)?;
            self.depth -= usize::from(opened);
            if closed {
                break;
            }
        }
        if opened {
            if !closed {
                self.line("else");
                self.line(format!("  {values}.push(\"{absent}\")"));
            }
            self.line("end");
        }
        Ok(())
    }

    fn show_value(&mut self, written: &str, name: &str, tag: &str, absent: &str) -> Result<()> {
        let values = self.free("values");
        let Some(parts) = self.value(written)? else {
            self.line(format!("{values}.push(\"{absent}\")"));
            return Ok(());
        };
        if is_flag(name) {
            match parts.into_iter().next() {
                Some(Val::Expr(test, _)) => {
                    self.line(format!("when {test}"));
                    self.line(format!("  {values}.push(\"1\")"));
                    self.line("else");
                    self.line(format!("  {values}.push(\"0\")"));
                    self.line("end");
                }
                Some(Val::Known(v)) => {
                    let on = u8::from(v == "true");
                    self.line(format!("{values}.push(\"{on}\")"));
                }
                None => {}
            }
            return Ok(());
        }
        let mut text = String::new();
        for part in &parts {
            match part {
                Val::Known(t) => text.push_str(&quoted(t)),
                Val::Expr(e, _) => {
                    let _ = write!(text, "{{{e}}}");
                }
            }
        }
        if is_address(name) && !is_written_out(written) {
            let opens = self.opens(name, &format!("\"{text}\""), tag);
            self.line(format!("when {opens}"));
            self.line(format!("  {values}.push(\"t{text}\")"));
            self.line("else");
            self.line(format!("  {values}.push(\"-\")"));
            self.line("end");
            return Ok(());
        }
        self.line(format!("{values}.push(\"t{text}\")"));
        Ok(())
    }

    /// The attributes of an element that the page sets again, in the order they are written.
    fn bound_attrs<'e>(&self, el: &'e Element) -> Vec<&'e Attr> {
        (el.attrs.iter())
            .filter(|a| !a.name.is_empty() && wire(&a.name).is_none() && self.live.attr(a))
            .collect()
    }

    /// Go inside a `for each`: what it names changes when its list does. Returns what was so
    /// outside it.
    fn enter(&mut self, el: &Element) -> Live<'a> {
        let inner = self.live.inside(el);
        std::mem::replace(&mut self.live, inner)
    }

    // -----------------------------------------------------------------------------------
    // What answers a person (RFC-0017 §11)
    // -----------------------------------------------------------------------------------

    /// The state, what starts it, and a function for each `fn` and each event a control is
    /// wired to.
    fn answers(&mut self) -> Result<()> {
        let c = self.c;
        self.at = c.name_span;
        let (given, now) = (self.free("given"), self.free("now"));
        let remembers = !c.states.is_empty();
        let event = |p: &PropDecl, types: &Tables| match types.props.get(&p.name) {
            Some(Ty::Event(payload)) => Some(payload.clone()),
            _ => None,
        };
        let events: Vec<(&PropDecl, Option<Box<Ty>>)> = (c.props.iter())
            .filter_map(|p| Some((p, event(p, &self.types)?)))
            .collect();
        if !remembers && events.is_empty() {
            return self.refuse(format!(
                "`{}` has a `fn` and neither a `state` to change nor an event to `emit`, so it does nothing",
                c.name
            ));
        }
        if remembers {
            self.line("## What it remembers while it is on a page.");
            self.line("public record state");
            for s in &c.states {
                self.at = s.span;
                let ty = self
                    .types
                    .props
                    .get(&s.name)
                    .cloned()
                    .unwrap_or(Ty::Unknown);
                let ty = self.ty(&ty)?;
                self.line(format!("  field {}: {ty}", s.name));
            }
            self.at = c.name_span;
            self.line("end");
        }
        self.line("## What came of an answer: what it remembers now, and what the app hears.");
        self.line("public record answer");
        if remembers {
            self.line("  field now: state");
        }
        for (prop, payload) in &events {
            self.at = prop.span;
            if prop.name == "now" {
                return self.refuse("an event called `now` has the name of the state in an answer — call it something else");
            }
            let ty = match payload {
                None => "bool".to_string(),
                Some(t) if matches!(**t, Ty::Option(_)) => {
                    return self.refuse(format!("`{}` gives an option, and an answer says with one whether it was heard — give it a record or a text", prop.name));
                }
                Some(t) => format!("option({})", self.ty(t)?),
            };
            self.line(format!("  field {}: {ty}", prop.name));
        }
        self.at = c.name_span;
        self.line("end");
        if remembers {
            self.line("## What it remembers before anybody touches it.");
            self.line(format!("public fn start({given}: props): state"));
            self.depth += 1;
            let code: Vec<&CodeLine> = c.states.iter().flat_map(|s| &s.lines).collect();
            self.binds(&code, &BTreeSet::new(), false)?;
            for s in &c.states {
                for (i, line) in s.lines.iter().enumerate() {
                    // `let` stands where `state` does, so that what follows stays in its column.
                    let text = match i {
                        0 => line.text.replacen("state", "let  ", 1),
                        _ => line.text.clone(),
                    };
                    self.code(line.number, text);
                }
            }
            self.at = c.name_span;
            let fields: Vec<String> = (c.states.iter())
                .map(|s| format!("{} = {}", s.name, s.name))
                .collect();
            self.line(format!("return state({})", fields.join(", ")));
            self.depth -= 1;
            self.line("end fn start");
        }
        for h in &c.handlers {
            self.handler(h, &events)?;
            if wired(c.view.as_deref().unwrap_or(&[]), &h.name, self.imported) {
                self.hears.insert(h.name.clone(), h.name.clone());
            }
        }
        for (prop, payload) in &events {
            if !wired(c.view.as_deref().unwrap_or(&[]), &prop.name, self.imported) {
                continue;
            }
            self.at = prop.span;
            let holds = match payload {
                None => String::new(),
                Some(t) if matches!(**t, Ty::Text | Ty::Int | Ty::Enum(_)) => {
                    format!(", {}: {}", self.free("held"), self.ty(t)?)
                }
                Some(t) => {
                    return self.refuse(format!("`{}` gives {t}, which is not what a control holds — wire a `fn` that works it out and emits it", prop.name));
                }
            };
            let state = if remembers {
                format!(", {now}: state")
            } else {
                String::new()
            };
            self.line(format!("## The app hears `{}`.", prop.name));
            // The event's own name is a variable in every `fn` that can `emit` it.
            let hear = self.free(&format!("hear_{}", prop.name));
            self.line(format!(
                "public fn {hear}({given}: props{state}{holds}): answer"
            ));
            self.hears.insert(hear.clone(), prop.name.clone());
            let held = match payload {
                None => "true".to_string(),
                Some(_) => self.free("held"),
            };
            let mut fields = Vec::new();
            if remembers {
                fields.push(format!("now = {now}"));
            }
            for (other, payload) in &events {
                let value = match payload {
                    _ if other.name == prop.name => held.as_str(),
                    None => "false",
                    Some(_) => "none",
                };
                fields.push(format!("{} = {value}", other.name));
            }
            self.line(format!("  return answer({})", fields.join(", ")));
            self.line(format!("end fn {hear}"));
        }
        Ok(())
    }

    /// A `fn` of the component as a function of the module: its props and its state go in, and
    /// the answer comes out. An `emit` gives the answer's field of that event a value, in the
    /// column where the value stood.
    fn handler(&mut self, h: &Handler, events: &[(&PropDecl, Option<Box<Ty>>)]) -> Result<()> {
        let c = self.c;
        self.at = h.span;
        let (given, now) = (self.free("given"), self.free("now"));
        let remembers = !c.states.is_empty();
        let mut params = vec![format!("{given}: props")];
        if remembers {
            params.push(format!("{now}: state"));
        }
        if let Some((name, _, ty)) = &h.param {
            params.push(format!("{name}: {ty}"));
        }
        self.line(format!(
            "public fn {}({}): answer",
            h.name,
            params.join(", ")
        ));
        self.depth += 1;
        let code: Vec<&CodeLine> = h.lines.iter().collect();
        let own = bound_in(h);
        self.binds(&code, &own, true)?;
        for (prop, payload) in events {
            let (ty, value) = match payload {
                None => (String::new(), "false"),
                Some(t) => (format!(": option({})", self.ty(t)?), "none"),
            };
            self.line(format!("var {}{ty} = {value}", prop.name));
        }
        let mut fields = Vec::new();
        let states: Vec<String> = (c.states.iter())
            .map(|s| format!("{} = {}", s.name, s.name))
            .collect();
        let states = states.join(", ");
        if remembers {
            fields.push(format!("now = state({states})"));
        }
        fields.extend(
            events
                .iter()
                .map(|(p, _)| format!("{} = {}", p.name, p.name)),
        );
        let returns = format!("return answer({})", fields.join(", "));
        let last = h.lines.iter().rposition(|l| !l.text.trim().is_empty());
        for (i, line) in h.lines.iter().enumerate() {
            let statement = line.text.trim();
            if statement == "return" {
                // The one at the end says what the end says.
                if Some(i) != last {
                    self.at = Span::single(line.number, 1, 1);
                    self.line(&returns);
                }
                continue;
            }
            let indent = &line.text[..line.text.len() - line.text.trim_start().len()];
            if let Some((called, value)) = own_call(c, statement) {
                let came = self.free(&format!("came_{i}"));
                let mut with = vec![given.clone()];
                if remembers {
                    with.push(format!("state({states})"));
                }
                with.extend((!value.is_empty()).then(|| value.to_string()));
                self.code(
                    line.number,
                    format!("{indent}let {came} = {called}({})", with.join(", ")),
                );
                for s in &c.states {
                    self.code(
                        line.number,
                        format!("{indent}{} = {came}.now.{}", s.name, s.name),
                    );
                }
                for (prop, payload) in events {
                    let name = &prop.name;
                    let set = if payload.is_some() {
                        " is not none"
                    } else {
                        ""
                    };
                    self.code(line.number, format!("{indent}when {came}.{name}{set}"));
                    self.code(line.number, format!("{indent}  {name} = {came}.{name}"));
                    self.code(line.number, format!("{indent}end"));
                }
                continue;
            }
            let Some(emitted) = statement.strip_prefix("emit ") else {
                self.code(line.number, line.text.clone());
                continue;
            };
            let text = match emitted.split_once('(') {
                Some((name, value)) => {
                    let value = value.strip_suffix(')').unwrap_or(value);
                    format!("{indent}{name}    = {value}")
                }
                None => format!("{indent}{emitted} = true"),
            };
            self.code(line.number, text);
        }
        self.at = h.span;
        self.line(returns);
        self.depth -= 1;
        self.line(format!("end fn {}", h.name));
        Ok(())
    }

    /// A line of the component's own code, where it stands there.
    fn code(&mut self, number: u32, text: String) {
        let from = text.len() - text.trim_start().len();
        self.at = Span::single(number, from as u32 + 1, (text.len() - from) as u32);
        let given = self.free("given");
        let mut moved = text.clone();
        for name in &self.unbound {
            let module = self.c.imports.iter().any(|(m, _)| m == name);
            moved = read_from(&moved, name, &given, module);
        }
        // A line with a longer name in it has lost its columns.
        let stands = moved == text;
        self.out.push((self.at, moved));
        if stands {
            self.exact.insert(self.out.len() as u32);
        }
    }

    /// Bind what `code` reads by name: a prop, a state and a `let`, each once. `own` are the
    /// names the code gives a value itself. A `fn` changes every state, so it has them all.
    fn binds(&mut self, code: &[&CodeLine], own: &BTreeSet<&str>, changes: bool) -> Result<()> {
        let c = self.c;
        let mut read: BTreeSet<&str> = (code.iter())
            .filter(|l| !l.text.trim_start().starts_with("##"))
            .flat_map(|l| words(&l.text))
            .collect();
        for worked in c.lets.iter().rev() {
            if read.contains(worked.name.as_str()) {
                read.extend(worked.lines.iter().flat_map(|l| words(&l.text)));
            }
        }
        let (given, now) = (self.free("given"), self.free("now"));
        self.at = c.name_span;
        let imports = self.modules.clone();
        let free = |name: &str| {
            reserved_name(name).is_none()
                && !BUILT_IN_NAMES.contains(&name)
                && !imports.contains(name)
        };
        let can = |name: &str| !own.contains(name) && free(name);
        let (props, unbound): (Vec<String>, Vec<String>) = (self.props().into_iter())
            .filter(|(p, ty)| *ty != Ty::Content && read.contains(p.name.as_str()))
            .map(|(p, _)| p.name.clone())
            .filter(|name| !own.contains(name.as_str()))
            .partition(|name| free(name));
        self.unbound = unbound.into_iter().collect();
        for name in props {
            self.line(format!("let {name} = {given}.{name}"));
        }
        // In `start` the states are what the code itself gives values to.
        let starts = !changes
            && code
                .first()
                .is_some_and(|l| l.text.trim_start().starts_with("state "));
        for s in &c.states {
            if starts {
                break;
            }
            if changes {
                self.line(format!("var {} = {now}.{}", s.name, s.name));
            } else if read.contains(s.name.as_str()) {
                self.line(format!("let {} = {now}.{}", s.name, s.name));
            }
        }
        let live = crate::live::live_names(c);
        for worked in &c.lets {
            if read.contains(worked.name.as_str()) && can(&worked.name) {
                if starts && live.contains(&worked.name) {
                    self.at = worked.span;
                    return self.refuse(format!("a `state` starts from the props, and one here reads `let {}`, which changes with a state", worked.name));
                }
                for line in &worked.lines {
                    self.code(line.number, line.text.clone());
                }
            }
        }
        Ok(())
    }

    /// Bind the `let`s a view reads. `outer`: only what the element itself reads, and not what is
    /// inside it.
    fn worked_in_view(&mut self, view: &[Element], outer: bool) -> Result<()> {
        fn read<'e>(
            el: &'e Element,
            deep: bool,
            out: &mut Vec<&'e str>,
            programs: &mut Vec<&'e CodeLine>,
        ) {
            let mut attrs: Vec<&Attr> = el.attrs.iter().collect();
            while let Some(a) = attrs.pop() {
                out.extend(words(&a.value));
                attrs.extend(a.guard.iter().flatten());
                attrs.extend(&a.otherwise);
            }
            if deep {
                let lines =
                    (el.lets.iter().filter(|l| l.content().is_none())).flat_map(|l| &l.lines);
                out.extend(lines.clone().flat_map(|l| words(&l.text)));
                programs.extend(lines);
                for child in el.children.iter().chain(el.else_children.iter().flatten()) {
                    read(child, deep, out, programs);
                }
            }
        }
        let c = self.c;
        let (mut names, mut programs) = (Vec::new(), Vec::new());
        for el in view {
            read(el, !outer, &mut names, &mut programs);
        }
        let used: BTreeSet<&str> = (c.lets.iter().map(|l| l.name.as_str()))
            .filter(|n| names.contains(n))
            .collect();
        let code: Vec<CodeLine> = (used.iter())
            .map(|n| CodeLine {
                number: 0,
                text: (*n).to_string(),
            })
            .collect();
        programs.extend(&code);
        self.binds(&programs, &BTreeSet::new(), false)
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
        let out = self.target.clone();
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
                (v.columns.iter())
                    .find(|(c, _)| c == col)
                    .is_some_and(|(_, written)| !needs_escape(unquote(written)))
            })
        })
    }

    /// The type of an expression this writer made for a path.
    fn expr_ty(&self, expr: &str) -> Option<Ty> {
        if let Some((called, _)) = expr.split_once('(') {
            let (col, of) = called.rsplit_once("_of_")?;
            return self.column(of, col).cloned();
        }
        if let Some(path) = expr.strip_prefix(&format!("{}.", self.free("given"))) {
            return self.walk(path).ok().map(|(_, ty)| ty);
        }
        if let Some(path) = expr.strip_prefix(&format!("{}.", self.free("now"))) {
            return self.walk(path).ok().map(|(_, ty)| ty);
        }
        let head = expr.split('.').next().unwrap_or(expr);
        if self.worked(head) == Some(false) {
            return self.walk(expr).ok().map(|(_, ty)| ty);
        }
        for (name, _) in self.bindings.iter().rev() {
            match expr.strip_prefix(&self.bound(name)) {
                Some(rest) if rest.is_empty() || rest.starts_with('.') => {
                    return (self.walk(&format!("{name}{rest}")).ok()).map(|(_, ty)| ty);
                }
                _ => {}
            }
        }
        // All that is left is a variant written out: `tone.calm`.
        let (of, variant) = expr.rsplit_once('.')?;
        let decl = self.find_enum(of)?;
        (decl.variants.iter().any(|v| v.name == variant)).then(|| Ty::Enum(of.to_string()))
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
            (self.bound(name), ty.clone(), 1)
        } else if let Some(ty) = self.types.props.get(head) {
            let at = match self.worked(head) {
                Some(true) => format!("{}.{head}", self.free("now")),
                Some(false) => head.to_string(),
                None => format!("{}.{head}", self.free("given")),
            };
            (at, ty.clone(), 1)
        } else if let (Some(_), Some(variant)) = (self.find_enum(head), segments.get(1)) {
            (format!("{head}.{variant}"), Ty::Enum(head.to_string()), 2)
        } else if let Some(e) = self.imported.enum_at(&segments) {
            let name = e.name.clone();
            (format!("{name}.{}", segments[2]), Ty::Enum(name), 3)
        } else if let Some(e) =
            (self.c.enums.iter()).find(|e| e.variants.iter().any(|v| v.name == head))
        {
            (format!("{}.{head}", e.name), Ty::Enum(e.name.clone()), 1)
        } else {
            return self.refuse(format!(
                "`{path}` names nothing here — when it is another component's, `import` that component and write `<component>.<enum>.<variant>`"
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

    /// Whether `name` is a state (`true`) or a `let` (`false`) of the component.
    fn worked(&self, name: &str) -> Option<bool> {
        if self.c.states.iter().any(|s| s.name == name) {
            return Some(true);
        }
        self.c.lets.iter().any(|l| l.name == name).then_some(false)
    }

    /// A path's value: text known now when the view names the variant itself.
    fn path(&self, path: &str) -> Result<Val> {
        let (expr, ty) = self.walk(path)?;
        let mut inner = ty;
        while let Ty::Option(t) = inner {
            inner = *t;
        }
        if let Some((of, variant)) = expr.rsplit_once('.')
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
            ["", "in"] => {
                let (value, list) = (self.walk(&words[0].value)?.0, self.walk(&words[1].value)?.0);
                format!("{value} in {list}")
            }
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
                    Ty::Enum(e) if self.is_variant(&e, &words[1].value) => {
                        self.import_of(&e);
                        format!("{expr} is {e}.{}", words[1].value)
                    }
                    Ty::Text if words[1].value.starts_with('"') => {
                        format!("{expr} is \"{}\"", quoted(unquote(&words[1].value)))
                    }
                    Ty::Int if is_number(&words[1].value) => {
                        format!("{expr} is {}", words[1].value)
                    }
                    Ty::Enum(_) | Ty::Text | Ty::Int => {
                        format!("{expr} is {}", self.walk(&words[1].value)?.0)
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
                let depth = self.bindings.len();
                let place = self.counts(el);
                self.open(format!("for each {} in {list}", self.bound(&each.value)));
                for line in place {
                    self.line(line);
                }
                let outer = self.enter(el);
                self.bindings.push((each.value.clone(), *item));
                let bare = self.work_out(el)?;
                self.children(&el.children)?;
                self.bindings.truncate(depth);
                self.bare.truncate(bare);
                self.live = outer;
                self.at = el.span;
                self.close("end");
                return Ok(());
            }
            word if self.is_content(word) => {
                let (content, _) = self.walk(word)?;
                self.pending.push(Piece::Expr(format!("{content}.html")));
                return Ok(());
            }
            word => {
                if let Some(part) = self.imported.parts.get(word) {
                    return self.part(el, part);
                }
            }
        }
        let tag = self.opening(el, None)?;
        self.rest(el, tag)
    }

    /// An element's opening tag, and its name in the markup. `more` is a text written in it.
    fn opening(&mut self, el: &Element, more: Option<&str>) -> Result<&'static str> {
        self.at = el.span;
        let word = el.tag.as_str();
        let Some(tag) = tag_for(word) else {
            return self.refuse(format!(
                "`{word}` has no markup of its own: when it is another component, write `import {word}` under this one's first line, and otherwise it is a word the element table does not have"
            ));
        };
        self.markup(&format!("<{tag}"));
        let named: Vec<&Attr> = el.attrs.iter().filter(|a| !a.name.is_empty()).collect();
        for attr in named.iter().filter(|a| a.name != "text" && a.name != EXTRA) {
            if let Some(event) = wire(&attr.name) {
                self.wire(attr, event)?;
            } else if let Some(name) = markup_on(&attr.name, tag) {
                self.attribute(attr, &name, tag)?;
            }
        }
        if let Some(extra) = el.attrs.iter().find(|a| a.name == EXTRA) {
            self.extra(el, extra)?;
        }
        if self.binding {
            self.bind_attrs(el);
        }
        if let Some(more) = more {
            self.pending.push(Piece::Expr(more.to_string()));
        }
        self.markup(">");
        Ok(tag)
    }

    /// What the app adds to an element: each attribute the component takes, and none that the
    /// element writes itself.
    fn extra(&mut self, el: &Element, extra: &Attr) -> Result<()> {
        self.at = extra.span;
        self.helpers.extend(["plain", "takes"]);
        let (given, _) = self.walk(&extra.value)?;
        let (name, takes) = (self.free("added"), self.free("takes"));
        let plain = self.free("plain");
        self.open(format!("for each {name} in {given}.keys()"));
        let own: String = (crate::render::written_on(el).iter())
            .map(|n| format!(" and {name} is not \"{n}\""))
            .collect();
        self.open(format!("when {takes}({name}){own}"));
        let value = self.free("added_value");
        self.line(format!("let {value} = {given}[{name}] otherwise \"\""));
        self.markup(" ");
        self.pending.push(Piece::Expr(name.clone()));
        self.markup("=\"");
        self.pending.push(Piece::Expr(format!("{plain}({value})")));
        self.markup("\"");
        self.close("end");
        self.close("end");
        Ok(())
    }

    /// ` data-bind="text:v.0 disabled:v.1"`: which of an element's attributes the page sets, and
    /// the place of each in [`Writer::shown`]'s values.
    fn bind_attrs(&mut self, el: &Element) {
        let bound: Vec<String> = (self.bound_attrs(el).into_iter())
            .map(|a| match a.name.as_str() {
                "text" => "text".to_string(),
                name => markup_on(name, tag_for(&el.tag).unwrap_or_default()).unwrap_or_default(),
            })
            .collect();
        if bound.is_empty() {
            return;
        }
        let at = self.free("at");
        for (i, name) in bound.iter().enumerate() {
            let lead = if i == 0 { " data-bind=\"" } else { " " };
            self.markup(&format!("{lead}{name}:v."));
            self.pending.push(Piece::Expr(match i {
                0 => at.clone(),
                i => format!("{at} + {i}"),
            }));
        }
        self.markup("\"");
        self.flush();
        self.line(format!("{at} = {at} + {}", bound.len()));
    }

    /// `tap = next`: the name of what it does, which the page's script gives back.
    fn wire(&mut self, attr: &Attr, event: &str) -> Result<()> {
        self.at = attr.span;
        let named = match self.action(&attr.value)? {
            Val::Known(name) => name,
            Val::Expr(action, _) => {
                self.helpers.insert("plain");
                let plain = self.free("plain");
                self.open(format!("when {action} is not none"));
                self.markup(&format!(" data-on-{event}=\""));
                self.pending.push(Piece::Expr(format!("{plain}({action})")));
                self.markup("\"");
                self.close("end");
                return Ok(());
            }
        };
        self.markup(&format!(" data-on-{event}=\"{named}\""));
        Ok(())
    }

    /// The name of what a wire does: a `fn`'s, an event's in a component that answers by itself,
    /// and otherwise the one the app gave the event.
    fn action(&self, written: &str) -> Result<Val> {
        let event = matches!(self.types.props.get(written), Some(Ty::Event(_)));
        if self.c.fns.iter().any(|f| f == written) || (event && self.c.is_live()) {
            return Ok(Val::Known(written.to_string()));
        }
        if event {
            let given = self.free("given");
            return Ok(Val::Expr(format!("{given}.{written}"), Ty::Text));
        }
        self.refuse(format!("`{written}` is not a `fn` or an event here"))
    }

    /// An element after its opening tag: its text, its children and its closing tag.
    fn rest(&mut self, el: &Element, tag: &str) -> Result<()> {
        if is_void(tag) {
            return match el.attrs.iter().any(|a| a.name == "text") || !el.children.is_empty() {
                false => Ok(()),
                true => {
                    self.at = el.span;
                    self.refuse(format!(
                        "`{}` is a `{tag}`, which cannot have children",
                        el.tag
                    ))
                }
            };
        }
        self.filled(el)?;
        self.markup(&format!("</{tag}>"));
        Ok(())
    }

    /// An element's text and its children.
    fn filled(&mut self, el: &Element) -> Result<()> {
        for attr in el.attrs.iter().filter(|a| a.name == "text") {
            self.chain(attr, &mut |w, written| {
                if el.tag == "style" {
                    return w.stylesheet(written);
                }
                for part in w.value(written)?.into_iter().flatten() {
                    w.write(part)?;
                }
                Ok(())
            })?;
        }
        self.children(&el.children)
    }

    /// The text of a `style`, as it is, or nothing where it would not stay in there.
    fn stylesheet(&mut self, written: &str) -> Result<()> {
        let Some(value) = self.value(written)? else {
            return Ok(());
        };
        let text = whole(&value);
        self.helpers.insert("stays");
        let stays = self.free("stays");
        self.open(format!("when {stays}({text})"));
        self.pending.push(Piece::Expr(text));
        self.close("end");
        Ok(())
    }

    /// Another component, drawn here: its props as one record, and what its `html` makes of it.
    fn part(&mut self, el: &Element, part: &Composed) -> Result<()> {
        let name = &part.component.name;
        self.drawn += 1;
        let this = self.free(&format!("part_{}", self.drawn));
        let slots = part.slots();
        let mut fields = Vec::new();
        // The events come after the values, as in the record.
        let mut events = Vec::new();
        // It is drawn again whole when what it is given changes, so nothing in it is bound.
        let binding = std::mem::replace(&mut self.binding, false);
        for (prop, ty) in &part.props {
            let attr = el.attrs.iter().find(|a| a.name == prop.name);
            if *ty == Ty::Attrs {
                let value = self.added(el, part, attr, &format!("{this}_{}", prop.name))?;
                fields.push(format!("{} = {value}", prop.name));
                continue;
            }
            if matches!(ty, Ty::Event(_)) {
                if part.component.is_live() {
                    continue;
                }
                self.at = attr.map_or(el.span, |a| a.span);
                let action = match attr.map(|a| self.action(&a.value)).transpose()? {
                    None => "none".to_string(),
                    Some(Val::Known(name)) => format!("\"{name}\""),
                    Some(Val::Expr(action, _)) => action,
                };
                events.push(format!("{} = {action}", prop.name));
                continue;
            }
            let filled: Option<&[Element]> = match slots.as_slice() {
                _ if *ty != Ty::Content || attr.is_some() => None,
                [_] => Some(&el.children),
                _ => {
                    (el.children.iter().find(|c| c.tag == prop.name)).map(|c| c.children.as_slice())
                }
            };
            self.at = attr.map_or(el.span, |a| a.span);
            if let Ty::Enum(n) = ty {
                self.import_of(n);
            }
            let value = match (attr, filled) {
                (Some(attr), _) => {
                    self.given(attr, &format!("{this}_{}", prop.name), prop, ty, name)?
                }
                (None, Some(children)) if !children.is_empty() => {
                    let html = self.free(&format!("{this}_{}", prop.name));
                    self.content(&html, children)?;
                    format!("{name}.markup(html = {html})")
                }
                _ => match omitted(prop, ty, &format!("{name}.")) {
                    Some(value) => value,
                    None => return self.refuse(format!("`{name}` needs `{}`", prop.name)),
                },
            };
            fields.push(format!("{} = {value}", prop.name));
        }
        fields.append(&mut events);
        self.at = el.span;
        self.line(format!("let {this} = {name}.props({})", fields.join(", ")));
        self.pending
            .push(Piece::Expr(format!("{name}.html({this})")));
        self.binding = binding;
        Ok(())
    }

    /// What another component's `attrs` prop is given: what this one passes on, and each attribute
    /// written on the part that is none of its props.
    fn added(
        &mut self,
        el: &Element,
        part: &Composed,
        passed: Option<&Attr>,
        named: &str,
    ) -> Result<String> {
        let passed = match passed.map(|a| a.value.as_str()) {
            None | Some("none" | "nothing") => "[]".to_string(),
            Some(path) => self.walk(path)?.0,
        };
        let own: Vec<(&Attr, String)> = (el.attrs.iter())
            .filter(|a| !a.name.is_empty() && !part.props.iter().any(|(p, _)| p.name == a.name))
            .filter_map(|a| Some((a, part.extra(&a.name)?.1)))
            .collect();
        if own.is_empty() {
            return Ok(passed);
        }
        self.flush();
        let map = self.free(named);
        self.line(format!("var {map}: map(text, text) = {passed}"));
        for (attr, name) in own {
            self.chain(attr, &mut |w, written| {
                let Some(parts) = w.value(written)? else {
                    return Ok(());
                };
                let mut text = String::new();
                for part in &parts {
                    match part {
                        Val::Known(t) => text.push_str(&quoted(t)),
                        Val::Expr(e, _) => {
                            let _ = write!(text, "{{{e}}}");
                        }
                    }
                }
                match (is_flag(&name), parts.as_slice()) {
                    (true, [Val::Known(v)]) if v != "true" => {}
                    (true, [Val::Expr(test, _)]) => {
                        w.line(format!("when {test}"));
                        w.line(format!("  {map}[\"{name}\"] = \"\""));
                        w.line("end");
                    }
                    (true, _) => w.line(format!("{map}[\"{name}\"] = \"\"")),
                    _ => w.line(format!("{map}[\"{name}\"] = \"{text}\"")),
                }
                Ok(())
            })?;
        }
        Ok(map)
    }

    /// The markup of what is inside another component, in a variable of its own.
    fn content(&mut self, html: &str, children: &[Element]) -> Result<()> {
        self.flush();
        self.line(format!("var {html} = \"\""));
        let outer = std::mem::replace(&mut self.target, html.to_string());
        self.children(children)?;
        self.flush();
        self.target = outer;
        Ok(())
    }

    /// What an attribute gives another component's prop: an expression, or a variable of its own
    /// when the attribute has conditions.
    fn given(
        &mut self,
        attr: &Attr,
        named: &str,
        prop: &PropDecl,
        ty: &Ty,
        part: &str,
    ) -> Result<String> {
        if attr.guard.is_none() {
            let value = self.prop_value(&attr.value, ty, part)?;
            // What can trap has a line of its own, which names its attribute.
            if !value.contains('(') || *ty == Ty::Content {
                return Ok(value);
            }
            let name = self.free(named);
            self.line(format!("let {name} = {value}"));
            return Ok(name);
        }
        let written = match ty {
            Ty::Content => format!("{part}.markup"),
            ty => self.ty(ty)?,
        };
        let name = self.free(named);
        let mut opens = format!("let {name}: {written} = when");
        for link in std::iter::once(attr).chain(&attr.otherwise) {
            let Some(words) = &link.guard else {
                break;
            };
            let test = self.condition(&words.iter().collect::<Vec<_>>())?;
            let value = self.prop_value(&link.value, ty, part)?;
            self.line(format!("{opens} {test}"));
            self.line(format!("  {value}"));
            opens = "else when".to_string();
        }
        let last = attr.otherwise.last().filter(|a| a.guard.is_none());
        let value = match last {
            Some(link) => self.prop_value(&link.value, ty, part)?,
            None => match omitted(prop, ty, &format!("{part}.")) {
                Some(value) => value,
                None => return self.refuse(format!("`{part}` needs `{}`", prop.name)),
            },
        };
        self.line("else");
        self.line(format!("  {value}"));
        self.line("end");
        Ok(name)
    }

    /// A value as the module writes it, for a prop of type `ty`.
    fn prop_value(&mut self, written: &str, ty: &Ty, part: &str) -> Result<String> {
        if written.starts_with('"') {
            let mut text = String::new();
            for value in self.value(written)?.into_iter().flatten() {
                match value {
                    Val::Known(t) => text.push_str(&quoted(&t)),
                    Val::Expr(expr, _) => {
                        let _ = write!(text, "{{{expr}}}");
                    }
                }
            }
            return Ok(format!("\"{text}\""));
        }
        let content = *ty == Ty::Content;
        if matches!(written, "none" | "nothing") {
            return Ok(if content {
                format!("{part}.markup(html = \"\")")
            } else {
                "none".to_string()
            });
        }
        if is_number(written) || matches!(written, "true" | "false") {
            return Ok(plain_number(written));
        }
        let (expr, got) = self.walk(written)?;
        if let Ty::Enum(n) = &got {
            self.import_of(n);
        }
        Ok(if content {
            format!("{part}.markup(html = {expr}.html)")
        } else {
            expr
        })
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
                return w.address(name, value, tag);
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

    /// A test of whether a browser opens what an attribute of a `tag` holds.
    fn opens(&mut self, name: &str, value: &str, tag: &str) -> String {
        self.helpers.extend(["opens", "plain"]);
        if name == "srcset" {
            self.helpers.insert("opens_each");
            return format!("{}({value})", self.free("opens_each"));
        }
        format!("{}({value}, {})", self.free("opens"), tag == "img")
    }

    /// An address the app passed: left out unless a browser opens it.
    fn address(&mut self, name: &str, value: Vec<Val>, tag: &str) -> Result<()> {
        let opens = self.opens(name, &whole(&value), tag);
        self.open(format!("when {opens}"));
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
                "plain" => self.renamed(PLAIN),
                "opens" => self.renamed(OPENS),
                "opens_each" => self.renamed(OPENS_EACH),
                "stays" => self.renamed(&STAYS.replace("WORDS", &fetches())),
                _ => {
                    let prop = self.c.props.iter().find(|p| p.ty == "attrs");
                    let allow = prop.map(crate::extra::allowed).unwrap_or_default();
                    self.renamed(&crate::extra::rule(&allow, "takes"))
                }
            };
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

/// A value as one expression of a module.
fn whole(value: &[Val]) -> String {
    if let [Val::Expr(e, Ty::Text)] = value {
        return e.clone();
    }
    let mut text = String::new();
    for part in value {
        match part {
            Val::Known(t) => text.push_str(&quoted(t)),
            Val::Expr(e, _) => {
                let _ = write!(text, "{{{e}}}");
            }
        }
    }
    format!("\"{text}\"")
}

/// [`FETCHES`], as a list in Mzizi.
fn fetches() -> String {
    let words: Vec<String> = (FETCHES.iter())
        .map(|w| format!("\"{}\"", quoted(w)))
        .collect();
    words.join(", ")
}

/// [`crate::render::stays`], in Mzizi.
const STAYS: &str = r#"## Whether a stylesheet stays in its element, and fetches nothing.
fn stays(rules: text): bool
  let small = rules.to_lower()
  for each word in [WORDS]
    when small.contains(word)
      return false
    end
  end
  return true
end fn stays"#;

/// [`crate::render::opens_each`], in Mzizi.
const OPENS_EACH: &str = r#"## Whether a browser opens every address of a `srcset`, each with its size after it.
fn opens_each(listed: text): bool
  var one = ""
  var size = false
  var found = false
  for each letter in "{listed} ".chars()
    when size
      size = letter is not ","
    else when not " \t\n\u{d}\u{c}".contains(letter)
      when one is not "" or letter is not ","
        one = "{one}{letter}"
      end
    else when one is not ""
      when not opens(one, true)
        return false
      end
      size = not one.ends_with(",")
      one = ""
      found = true
    end
  end
  return found
end fn opens_each"#;

/// A line of code with the prop `name` read from the props themselves: `error` is `given.error`.
/// A word after a `.`, a label (`error = …`) and what stands in a text outside `{…}` are not it,
/// and neither is `name.` where `name` is also a `module`.
fn read_from(line: &str, name: &str, given: &str, module: bool) -> String {
    if line.trim_start().starts_with("##") {
        return line.to_string();
    }
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(line.len() + given.len() + 1);
    let (mut text, mut inside, mut before) = (false, false, ' ');
    // The type of what is bound is a word of the language, whatever a prop is called.
    let binds = ["let ", "var ", "state "]
        .iter()
        .any(|w| line.trim_start().starts_with(w));
    let from = line.find('=').filter(|_| binds).unwrap_or(0);
    out.push_str(&line[..from]);
    let mut rest = &line[from..];
    while let Some(c) = rest.chars().next() {
        if is_word(c) && !is_word(before) {
            let len = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            let (word, after) = rest.split_at(len);
            let next = after.trim_start();
            let other = before == '.'
                || (text && !inside)
                || (module && after.starts_with('.'))
                || (!inside && next.starts_with('='));
            if word == name && !other {
                out.push_str(given);
                out.push('.');
            }
            out.push_str(word);
            before = word.chars().last().unwrap_or(' ');
            rest = after;
            continue;
        }
        match c {
            '\\' if text && !inside => {
                let two = rest.chars().take(2).map(char::len_utf8).sum();
                out.push_str(&rest[..two]);
                rest = &rest[two..];
                before = ' ';
                continue;
            }
            '"' if !inside => text = !text,
            '{' if text => inside = true,
            '}' if text => inside = false,
            _ => {}
        }
        out.push(c);
        before = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// `choose_again(id)`: a line of a `fn` that calls another `fn` of the component, and what is
/// passed to it.
fn own_call<'c, 's>(c: &'c Component, statement: &'s str) -> Option<(&'c str, &'s str)> {
    let (name, rest) = statement.split_once('(')?;
    let called = c.handlers.iter().find(|h| h.name == name)?;
    Some((&called.name, rest.strip_suffix(')')?.trim()))
}

/// The names a `fn`'s body gives a value itself, with what it takes.
fn bound_in(h: &Handler) -> BTreeSet<&str> {
    let mut out: BTreeSet<&str> = h.param.iter().map(|(name, _, _)| name.as_str()).collect();
    for line in &h.lines {
        let words: Vec<&str> = line.text.split_whitespace().take(3).collect();
        match words.as_slice() {
            ["let" | "var", name, ..] => out.insert(name.trim_end_matches(':')),
            ["for", "each", name] | ["case", "ok" | "error", name] => out.insert(name),
            _ => false,
        };
    }
    out
}

/// Whether a control, or a component inside this one, is wired to the event `name`.
fn wired(view: &[Element], name: &str, imported: &Imported) -> bool {
    view.iter().any(|el| {
        let part = imported.parts.contains_key(&el.tag);
        (el.attrs.iter()).any(|a| (part || wire(&a.name).is_some()) && a.value == name)
            || wired(&el.children, name, imported)
            || wired(el.else_children.as_deref().unwrap_or(&[]), name, imported)
    })
}

/// What a component's author wrote for an address is theirs; only the tests read these.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        render::{opens, opens_each},
        resolve::absence_test,
    };

    #[test]
    fn a_prop_no_binding_can_be_called_is_read_from_the_props() {
        let read = |line: &str, module| read_from(line, "icon", "given", module);
        assert_eq!(
            read(
                "  let a: text = f(icon, icon = icon) is \"icon {icon}\"",
                false
            ),
            "  let a: text = f(given.icon, icon = given.icon) is \"icon {given.icon}\""
        );
        assert_eq!(
            read("icon.of(icon) + my_icon + a.icon", true),
            "icon.of(given.icon) + my_icon + a.icon"
        );
        assert_eq!(read("## icon", false), "## icon");
    }

    #[test]
    fn a_literal_keeps_what_was_written() {
        assert_eq!(quoted("a\"b{c}\\d\n"), "a\\\"b\\{c\\}\\\\d\\n");
        assert!(needs_escape("[&_svg]:size-4") && !needs_escape("size-4"));
    }

    /// What a helper calls its own may be renamed, and a word in its texts may not be.
    #[test]
    fn what_a_stylesheet_may_not_have_is_no_name_of_a_helper() {
        for word in FETCHES
            .iter()
            .flat_map(|w| w.split(|c: char| !c.is_ascii_lowercase()))
        {
            assert!(!HELPERS.contains(&word), "{word}");
        }
    }

    /// The same sets as in `tests/live.rs`, where a built component is asked.
    #[test]
    fn a_set_of_pictures_is_opened_whole_or_left_out() {
        for (set, all) in [
            ("/a.jpg", true),
            ("/a.jpg 480w, https://x.y/b.jpg 1200w", true),
            ("\n  /a.jpg 1x,\n  /b.jpg 2x\n", true),
            ("/a,b.jpg 1x,/b.jpg 2x", true),
            ("/a.jpg, /b.jpg 2x,", true),
            ("data:image/png;base64,AA 1x, /b.jpg 2x", true),
            ("", false),
            (" , ", false),
            ("javascript:x", false),
            ("/a.jpg 1x, javascript:x 2x", false),
            ("/a.jpg 1x,javascript:x 2x", false),
            ("/a.jpg, javascript:x", false),
            ("data:text/html,x 1x", false),
            ("https://me@x.y/b.jpg 2x", false),
        ] {
            assert_eq!(opens_each(set), all, "{set:?}");
        }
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
