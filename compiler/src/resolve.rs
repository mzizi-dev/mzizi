//! Name and type resolution: the pass that lets `mz check` say no (RFC-0008 §5).
//!
//! Before this module, `prop x: flarp`, `text = lable` and `class = "{x.nope}"` all
//! compiled with zero errors (RFC-0008 TY-1). A misspelling that costs a Rust author one
//! compile cycle cost a Mzizi author nothing until it surfaced as a behavioural defect —
//! which flatters the iterations-to-clean-compile metric and hides the cost in the defect
//! metric (TY-2).
//!
//! Three rules shape every diagnostic here:
//!
//! - **One diagnostic per real error** (RFC-0001 §4.1). A name that failed to resolve
//!   becomes [`Ty::Unknown`], which every later check accepts silently, so an unknown type
//!   is reported at its declaration and never again at its uses.
//! - **Resolution order is fixed** (RFC-0008 §5): loop binding, prop, `fn`, then a
//!   variant of exactly one local enum. Adding a declaration can create a diagnostic but
//!   can never silently change what an existing line means.
//! - **Nearest-name fixes are drawn only from candidates of the right kind**, and are
//!   `exact` only when one candidate is unambiguously nearest (RFC-0008 §5.2).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::ast::{Attr, Component, EXTRA, Element, EnumDecl, PropDecl, TypeExpr, TypeKind, Worked};
use crate::diagnostic::{Confidence, Diagnostic, Severity, Span};

/// A resolved type (RFC-0008 §1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ty {
    /// `bool`.
    Bool,
    /// `int`.
    Int,
    /// `float`.
    Float,
    /// `text`.
    Text,
    /// `content`: markup the caller drew, which a view places by the prop's name alone.
    Content,
    /// `attrs`: the attributes an app adds, which a view places in an element by the prop's name
    /// alone.
    Attrs,
    /// A declared enum, or an imported module's: `registration.news`.
    Enum(String),
    /// A declared record, or an imported module's.
    Record(String),
    /// `list(T)`.
    List(Box<Ty>),
    /// `option(T)`.
    Option(Box<Ty>),
    /// `event(T)`, or `event(none)` when the payload is `None`.
    Event(Option<Box<Ty>>),
    /// A `fn` of this component, as an event-wiring target.
    Fn,
    /// A type only a module can declare, as written there: `map(text, int)`. A view cannot
    /// show one.
    Other(String),
    /// Something that already produced a diagnostic. Accepted everywhere, so an error is
    /// reported once rather than at every use.
    Unknown,
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Bool => f.write_str("bool"),
            Ty::Int => f.write_str("int"),
            Ty::Float => f.write_str("float"),
            Ty::Text => f.write_str("text"),
            Ty::Content => f.write_str("content"),
            Ty::Attrs => f.write_str("attrs"),
            Ty::Enum(name) | Ty::Record(name) | Ty::Other(name) => f.write_str(name),
            Ty::List(t) => write!(f, "list({t})"),
            Ty::Option(t) => write!(f, "option({t})"),
            Ty::Event(None) => f.write_str("event(none)"),
            Ty::Event(Some(t)) => write!(f, "event({t})"),
            Ty::Fn => f.write_str("a fn"),
            Ty::Unknown => f.write_str("unknown"),
        }
    }
}

impl Ty {
    /// A value that can be rendered as text, compared, or used as a key.
    fn is_scalar(&self) -> bool {
        matches!(
            self,
            Ty::Bool | Ty::Int | Ty::Float | Ty::Text | Ty::Enum(_) | Ty::Unknown
        )
    }
}

const BUILTINS: &[&str] = &["bool", "int", "float", "text", "content", "attrs"];
const CONSTRUCTORS: &[&str] = &["list", "option", "event"];

/// Type names other languages use for Mzizi's built-ins. Each maps to exactly one Mzizi
/// type, so the fix is `exact`: there is nothing else it could have meant.
const ALIASES: &[(&str, &str)] = &[
    ("string", "text"),
    ("str", "text"),
    ("boolean", "bool"),
    ("number", "int"),
    ("integer", "int"),
    ("i8", "int"),
    ("i16", "int"),
    ("i32", "int"),
    ("i64", "int"),
    ("u8", "int"),
    ("u16", "int"),
    ("u32", "int"),
    ("u64", "int"),
    ("usize", "int"),
    ("isize", "int"),
    ("f32", "float"),
    ("f64", "float"),
    ("double", "float"),
];

/// What a component's imports give it: the public types of the modules and components it names,
/// and of those they name, each by its qualified name (`registration.screen`), and the
/// components it can draw.
#[derive(Debug, Default)]
pub struct Imported {
    /// The modules and components this component imports itself. Only these can be named in it.
    pub modules: BTreeSet<String>,
    /// The components among them, which its view draws by name (RFC-0017 §3).
    pub parts: BTreeMap<String, Arc<Part>>,
    /// Public enums, named `module.enum`.
    pub enums: Vec<EnumDecl>,
    /// Public records, named `module.record`, with their fields' types.
    pub records: BTreeMap<String, Vec<(String, Ty)>>,
    /// Types, and columns of an imported component, that exist and are not public, for the
    /// message that says so.
    pub private: BTreeSet<String>,
}

/// A component that another one draws: it, what it imports, and the props its caller gives.
#[derive(Debug)]
pub struct Part {
    /// The component, which has no errors.
    pub component: Component,
    /// What it imports itself.
    pub imported: Imported,
    /// Its props in declaration order, with their types as a caller names them.
    pub props: Vec<(PropDecl, Ty)>,
}

impl Part {
    /// A checked component, as something to draw.
    pub fn new(component: Component, imported: Imported) -> Self {
        let types = tables(&component, &imported).props;
        let props = (component.props.iter())
            .filter_map(|p| Some((p.clone(), qualified(types.get(&p.name)?, &component.name))))
            .collect();
        Self {
            component,
            imported,
            props,
        }
    }

    /// The name and type of each prop that is content.
    pub fn slots(&self) -> Vec<&str> {
        (self.props.iter())
            .filter(|(_, ty)| *ty == Ty::Content)
            .map(|(p, _)| p.name.as_str())
            .collect()
    }

    /// The `attrs` prop that takes an attribute which is no prop, and the attribute's name there:
    /// `aria_label = "Close"` on a part with `prop more: attrs` adds `aria-label`.
    pub fn extra(&self, attr: &str) -> Option<(&PropDecl, String)> {
        let (prop, _) = self.props.iter().find(|(_, ty)| *ty == Ty::Attrs)?;
        let name = crate::render::markup_attr(attr)?;
        let takes = crate::extra::takes(&crate::extra::allowed(prop), &name);
        takes.then_some((prop, name))
    }

    /// Whether a caller must give this prop.
    fn requires(prop: &PropDecl, ty: &Ty) -> bool {
        prop.default.is_none()
            && !matches!(
                ty,
                Ty::Option(_) | Ty::List(_) | Ty::Content | Ty::Attrs | Ty::Event(_) | Ty::Unknown
            )
    }
}

/// A component's type as another file names it: its own `button_variant` is
/// `button.button_variant`.
fn qualified(ty: &Ty, of: &str) -> Ty {
    match ty {
        Ty::Enum(n) if !n.contains('.') => Ty::Enum(format!("{of}.{n}")),
        Ty::Record(n) if !n.contains('.') => Ty::Record(format!("{of}.{n}")),
        Ty::List(t) => Ty::List(Box::new(qualified(t, of))),
        Ty::Option(t) => Ty::Option(Box::new(qualified(t, of))),
        Ty::Event(Some(t)) => Ty::Event(Some(Box::new(qualified(t, of)))),
        other => other.clone(),
    }
}

impl Imported {
    /// Add a component's enums and records, which are all public. A column that names a variant
    /// is the component's own to read, so it is left out.
    pub fn types_of(&mut self, part: &Part) {
        let name = &part.component.name;
        let types = tables(&part.component, &part.imported);
        for e in &part.component.enums {
            let mut e = e.clone();
            for v in &mut e.variants {
                v.columns.retain(|(col, _)| {
                    let column = types.columns.get(&(e.name.clone(), col.clone()));
                    let own = matches!(column, Some(Ty::Enum(_)));
                    if own {
                        self.private.insert(format!("{name}.{}.{col}", e.name));
                    }
                    !own
                });
            }
            e.name = format!("{name}.{}", e.name);
            self.enums.push(e);
        }
        for r in &part.component.records {
            let fields = types.records.get(&r.name).into_iter().flatten();
            self.records.insert(
                format!("{name}.{}", r.name),
                fields
                    .map(|(f, ty)| (f.clone(), qualified(ty, name)))
                    .collect(),
            );
        }
    }

    /// `button.button_variant.ghost`: the enum a path's first two words name, when the first
    /// is an import.
    pub fn enum_at(&self, segments: &[&str]) -> Option<&EnumDecl> {
        let [module, name, _, ..] = segments else {
            return None;
        };
        if !self.modules.contains(*module) {
            return None;
        }
        let name = format!("{module}.{name}");
        self.enums.iter().find(|e| e.name == name)
    }
}

/// Every name's type, for a pass that runs after [`resolve`] found no error: the lowering
/// and the renderer read a path with the same tables the checker did.
#[derive(Debug)]
pub struct Tables {
    /// Record name to its fields, in declaration order.
    pub records: BTreeMap<String, Vec<(String, Ty)>>,
    /// `(enum, column)` to the column's type.
    pub columns: BTreeMap<(String, String), Ty>,
    /// Prop name to its type.
    pub props: BTreeMap<String, Ty>,
}

/// Where a type is written, which decides what it may be.
#[derive(Clone, Copy, PartialEq)]
enum TyCtx {
    Prop,
    Field,
    Payload,
    Element,
    OptionArg,
}

/// What a value is for, which decides which types it may have.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// An ordinary attribute: a scalar, an event prop, or a `fn`.
    Attr,
    /// `tap = …` / `change = …`: an event prop or a `fn`.
    Wire,
    /// Inside `{...}`: a scalar.
    Interp,
    /// A `for each` key: a scalar.
    Key,
}

#[derive(Clone, Default)]
struct Scope {
    /// Loop bindings, innermost last.
    bindings: Vec<(String, Ty)>,
    /// Paths narrowed from `option(T)` to `T` by an enclosing `when … is none … else`.
    narrowed: Vec<String>,
}

/// Resolve every name and type in `component`, returning one diagnostic per problem.
///
/// Nothing is read from disk, so a component that imports a module is checked with
/// [`resolve_with`], which `mz check` does through [`crate::project::inspect_path`].
pub fn resolve(component: &Component, file: &str) -> Vec<Diagnostic> {
    let mut diags = resolve_with(component, file, &Imported::default());
    diags.extend(component.imports.iter().map(|(name, span)| {
        Diagnostic::error(
            "MZ1002",
            file,
            *span,
            format!("`import {name}` is read from `{name}.mz` beside this file, and this check was given the text of one file only"),
        )
    }));
    diags
}

/// The type a `let` in a `for each` is written with.
pub(crate) fn type_of(component: &Component, imported: &Imported, ty: &TypeExpr) -> Ty {
    Resolver::new(component, "", imported).ty_of(ty, TyCtx::Prop)
}

/// The types [`resolve_with`] gave every record field, column and prop.
pub fn tables(component: &Component, imported: &Imported) -> Tables {
    let mut r = Resolver::new(component, "", imported);
    r.record_fields();
    r.enum_columns();
    r.prop_types();
    Tables {
        records: r.records,
        columns: r.columns,
        props: r.props,
    }
}

/// [`resolve`], with the types of the modules the component imports.
pub fn resolve_with(component: &Component, file: &str, imported: &Imported) -> Vec<Diagnostic> {
    let mut r = Resolver::new(component, file, imported);
    fn collect(els: &[Element], out: &mut BTreeSet<String>) {
        for el in els {
            if el.tag == "for"
                && let Some(each) = el.attrs.first().filter(|a| a.name == "each")
            {
                out.insert(each.value.clone());
                out.extend(el.lets.iter().map(|l| l.name.clone()));
            }
            collect(&el.children, out);
            if let Some(e) = &el.else_children {
                collect(e, out);
            }
        }
    }
    if let Some(view) = &component.view {
        collect(view, &mut r.all_bindings);
    }
    r.declarations();
    r.record_fields();
    r.record_cycles();
    r.enum_columns();
    r.prop_types();
    r.handlers();
    if let Some(view) = &component.view {
        let scope = Scope::default();
        for el in view {
            r.element(el, &scope);
        }
        r.live(view);
        r.placed(view);
    }
    r.emits();
    r.diags
}

/// Every record's fields and their resolved types, for checkers outside this module (a
/// service's record literals, RFC-0011 §3). Diagnostics are [`resolve`]'s to report.
pub fn record_types(component: &Component) -> BTreeMap<String, Vec<(String, Ty)>> {
    let none = Imported::default();
    let mut r = Resolver::new(component, "", &none);
    r.record_fields();
    r.records
}

/// The built-in type another language's name stands for, else the nearest candidate.
pub fn alias_or_nearest<'b>(
    name: &str,
    candidates: impl IntoIterator<Item = &'b str>,
) -> Option<(String, Confidence)> {
    match ALIASES.iter().find(|(from, _)| *from == name) {
        Some((_, to)) => Some((to.to_string(), Confidence::Exact)),
        None => nearest(name, candidates),
    }
}

struct Resolver<'a> {
    c: &'a Component,
    imported: &'a Imported,
    file: String,
    diags: Vec<Diagnostic>,
    /// Record name → fields, in declaration order.
    records: BTreeMap<String, Vec<(String, Ty)>>,
    /// `(enum, column)` → the column's type.
    columns: BTreeMap<(String, String), Ty>,
    /// Prop name → type.
    props: BTreeMap<String, Ty>,
    /// Every `for each` binding anywhere in the view, so a binding used outside its block
    /// is reported as that, not mistaken for another component's enum.
    all_bindings: BTreeSet<String>,
    /// The line that places what the app adds, once there is one.
    added: Option<u32>,
}

impl<'a> Resolver<'a> {
    fn new(c: &'a Component, file: &str, imported: &'a Imported) -> Self {
        Self {
            c,
            imported,
            file: file.to_string(),
            diags: Vec::new(),
            records: imported.records.clone(),
            columns: BTreeMap::new(),
            props: BTreeMap::new(),
            added: None,
            all_bindings: BTreeSet::new(),
        }
    }

    fn err(&mut self, code: &'static str, span: Span, say: String) {
        self.diags
            .push(Diagnostic::error(code, &self.file, span, say));
    }

    fn err_fix(
        &mut self,
        code: &'static str,
        span: Span,
        say: String,
        fix: (Span, String, Confidence),
    ) {
        self.diags
            .push(Diagnostic::error(code, &self.file, span, say).with_fix(fix.0, fix.1, fix.2));
    }

    fn find_enum(&self, name: &str) -> Option<&'a EnumDecl> {
        self.c
            .enums
            .iter()
            .chain(&self.imported.enums)
            .find(|e| e.name == name)
    }

    fn is_type_name(&self, name: &str) -> bool {
        BUILTINS.contains(&name)
            || self.find_enum(name).is_some()
            || self.c.records.iter().any(|r| r.name == name)
    }

    // -----------------------------------------------------------------------------------
    // Declarations
    // -----------------------------------------------------------------------------------

    /// Duplicate enums, records and props, and types named like a built-in.
    fn declarations(&mut self) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let decls: Vec<(String, Span, &str)> = self
            .c
            .enums
            .iter()
            .map(|e| {
                let span = e
                    .variants
                    .first()
                    .map(|v| v.span)
                    .unwrap_or(self.c.name_span);
                (e.name.clone(), span, "enum")
            })
            .chain(
                self.c
                    .records
                    .iter()
                    .map(|r| (r.name.clone(), r.span, "record")),
            )
            .collect();
        for (name, span, kind) in decls {
            if BUILTINS.contains(&name.as_str()) || CONSTRUCTORS.contains(&name.as_str()) {
                self.err(
                    "MZ0704",
                    span,
                    format!("`{kind} {name}` reuses a built-in type's name — pick another"),
                );
            } else if self.imported.modules.contains(&name) {
                self.err(
                    "MZ0704",
                    span,
                    format!("`{kind} {name}` has the name of something this component imports — call it something else"),
                );
            } else if !seen.insert(name.clone()) {
                self.err(
                    "MZ0704",
                    span,
                    format!("a type named `{name}` is already declared in this file"),
                );
            }
        }
        let mut props = BTreeSet::new();
        self.named_once();
        let mut extras = c_extras(self.c);
        if let Some(second) = extras.nth(1) {
            self.err(
                "MZ0720",
                second.span,
                "what an app adds goes on one element, so one prop is `attrs` — delete one"
                    .to_string(),
            );
        }
        for (word, span) in self.c.props.iter().flat_map(|p| &p.allow) {
            if let Some(say) = crate::extra::refused(word) {
                self.err("MZ0720", *span, say);
            }
        }
        for p in &self.c.props {
            if !props.insert(p.name.clone()) {
                self.err(
                    "MZ0704",
                    p.span,
                    format!("`prop {}` is declared twice — delete one", p.name),
                );
            }
            if self.imported.parts.contains_key(&p.name) && p.ty == "content" {
                self.err(
                    "MZ0704",
                    p.span,
                    format!("`prop {}: content` has the name of a component this one imports, and a line can place only one of them — call the prop something else", p.name),
                );
            }
        }
    }

    /// A prop, a state, a `let` and a `fn` are read by name in one place, so no two share one.
    fn named_once(&mut self) {
        let c = self.c;
        let props = c.props.iter().map(|p| ("prop", &p.name, p.span));
        let states = c.states.iter().map(|s| ("state", &s.name, s.span));
        let lets = c.lets.iter().map(|l| ("let", &l.name, l.span));
        let fns = c.handlers.iter().map(|h| ("fn", &h.name, h.span));
        let mut seen: BTreeMap<&String, &str> = BTreeMap::new();
        for (word, name, span) in props.chain(states).chain(lets).chain(fns) {
            match seen.get(name) {
                // Two props of one name are reported with the props.
                Some(first) if (*first, word) != ("prop", "prop") => self.err(
                    "MZ0719",
                    span,
                    format!("`{word} {name}` has the name of a `{first}` of this component — call it something else"),
                ),
                Some(_) => {}
                None => {
                    seen.insert(name, word);
                }
            }
        }
    }

    fn record_fields(&mut self) {
        for r in &self.c.records {
            let mut fields = Vec::new();
            let mut names = BTreeSet::new();
            for f in &r.fields {
                if !names.insert(f.name.clone()) {
                    self.err(
                        "MZ0704",
                        f.span,
                        format!("`record {}` already has a field `{}`", r.name, f.name),
                    );
                    continue;
                }
                let ty = self.ty_of(&f.ty, TyCtx::Field);
                fields.push((f.name.clone(), ty));
            }
            for name in &r.broken {
                if names.insert(name.clone()) {
                    fields.push((name.clone(), Ty::Unknown));
                }
            }
            self.records.entry(r.name.clone()).or_insert(fields);
        }
    }

    /// A record that contains itself has no finite serialised form (RFC-0008 §1).
    fn record_cycles(&mut self) {
        fn mentions(ty: &Ty, out: &mut Vec<String>) {
            match ty {
                Ty::Record(name) => out.push(name.clone()),
                Ty::List(t) | Ty::Option(t) => mentions(t, out),
                _ => {}
            }
        }
        let graph: BTreeMap<String, Vec<String>> = self
            .records
            .iter()
            .map(|(name, fields)| {
                let mut out = Vec::new();
                for (_, ty) in fields {
                    mentions(ty, &mut out);
                }
                (name.clone(), out)
            })
            .collect();
        for r in &self.c.records {
            // Is `r` reachable from itself?
            let mut stack: Vec<String> = graph.get(&r.name).cloned().unwrap_or_default();
            let mut seen = BTreeSet::new();
            let mut cyclic = false;
            while let Some(next) = stack.pop() {
                if next == r.name {
                    cyclic = true;
                    break;
                }
                if seen.insert(next.clone())
                    && let Some(more) = graph.get(&next)
                {
                    stack.extend(more.iter().cloned());
                }
            }
            if cyclic {
                self.err(
                    "MZ0705",
                    r.span,
                    format!(
                        "`record {}` contains itself, so it has no finite serialised form — recursive records are not supported yet",
                        r.name
                    ),
                );
            }
        }
    }

    /// A column's type is its first variant's value's type; every other variant must agree.
    fn enum_columns(&mut self) {
        for e in self.c.enums.iter().chain(&self.imported.enums) {
            let Some(first) = e.variants.first() else {
                continue;
            };
            for (col, value) in &first.columns {
                let ty = self.column_value_ty(e, &first.name, col, value, first.span);
                for v in e.variants.iter().skip(1) {
                    let Some((_, other)) = v.columns.iter().find(|(c, _)| c == col) else {
                        continue; // MZ0303 already reported it.
                    };
                    let other_ty = self.column_value_ty(e, &v.name, col, other, v.span);
                    if ty != Ty::Unknown && other_ty != Ty::Unknown && other_ty != ty {
                        self.err(
                            "MZ0716",
                            v.span,
                            format!(
                                "`{}.{col}` is {other_ty} but `{}.{col}` is {ty} — a column has one type",
                                v.name, first.name
                            ),
                        );
                    }
                }
                self.columns.insert((e.name.clone(), col.clone()), ty);
            }
        }
    }

    fn column_value_ty(
        &mut self,
        e: &EnumDecl,
        variant: &str,
        col: &str,
        value: &str,
        span: Span,
    ) -> Ty {
        if value.starts_with('"') {
            return Ty::Text;
        }
        if value.parse::<i64>().is_ok() {
            return Ty::Int;
        }
        if value == "true" || value == "false" {
            return Ty::Bool;
        }
        // A bare word is a variant of another local enum: `accent tanzanite`. That is
        // what lets `{n.accent.class}` resolve with columns staying static data.
        let owners: Vec<&EnumDecl> = self
            .c
            .enums
            .iter()
            .filter(|o| o.variants.iter().any(|v| v.name == value))
            .collect();
        match owners.as_slice() {
            [one] => Ty::Enum(one.name.clone()),
            [] => {
                self.err(
                    "MZ0716",
                    span,
                    format!(
                        "`{variant} {col} {value}` — `{value}` is not a string, a number, or a variant of any enum in this file"
                    ),
                );
                let _ = e;
                Ty::Unknown
            }
            many => {
                let names: Vec<&str> = many.iter().map(|o| o.name.as_str()).collect();
                self.err(
                    "MZ0716",
                    span,
                    format!(
                        "`{variant} {col} {value}` — `{value}` is a variant of {}, so the column's type is ambiguous",
                        names.join(" and ")
                    ),
                );
                Ty::Unknown
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Types
    // -----------------------------------------------------------------------------------

    fn ty_of(&mut self, t: &TypeExpr, ctx: TyCtx) -> Ty {
        match &t.kind {
            TypeKind::Name(name) => self.named_ty(name, t.span, ctx),
            TypeKind::Nothing => {
                self.err(
                    "MZ0702",
                    t.span,
                    "`none` is a type only as an event's payload, `event(none)`; absence of a value is `option(<type>)`".to_string(),
                );
                Ty::Unknown
            }
            TypeKind::Apply(ctor, arg) => match ctor.as_str() {
                "list" => {
                    // Content is a prop's, one or several: a view places each.
                    let inner = match (ctx, **arg == "content") {
                        (TyCtx::Prop, true) => Ty::Content,
                        _ => self.ty_of(arg, TyCtx::Element),
                    };
                    Ty::List(Box::new(inner))
                }
                "option" => self.option_ty(t, arg),
                "event" => {
                    if ctx != TyCtx::Prop {
                        self.event_is_not_data(t.span, ctx);
                        return Ty::Unknown;
                    }
                    if arg.kind == TypeKind::Nothing {
                        Ty::Event(None)
                    } else {
                        Ty::Event(Some(Box::new(self.ty_of(arg, TyCtx::Payload))))
                    }
                }
                other if self.is_type_name(other) => {
                    self.err_fix(
                        "MZ0702",
                        t.span,
                        format!("`{other}` takes no `(...)` — only list, option and event do"),
                        (t.span, other.to_string(), Confidence::Guess),
                    );
                    Ty::Unknown
                }
                other => {
                    let fix = nearest(other, CONSTRUCTORS.iter().copied());
                    self.unknown(
                        "MZ0701",
                        t.span,
                        format!(
                            "`{other}(...)` is not a type constructor — Mzizi has list(T), option(T) and event(T)"
                        ),
                        fix.map(|(name, c)| (t.span, format!("{name}({arg})"), c)),
                    );
                    Ty::Unknown
                }
            },
        }
    }

    fn named_ty(&mut self, name: &str, span: Span, ctx: TyCtx) -> Ty {
        match name {
            "bool" => return Ty::Bool,
            "int" => return Ty::Int,
            "float" => return Ty::Float,
            "text" => return Ty::Text,
            "content" if ctx == TyCtx::Prop => return Ty::Content,
            "attrs" if ctx == TyCtx::Prop => return Ty::Attrs,
            "content" | "attrs" => {
                let what = if name == "content" {
                    "what a caller draws"
                } else {
                    "what an app adds"
                };
                self.err(
                    "MZ0702",
                    span,
                    format!("`{name}` is the type of a prop only — {what} is placed in the view, not kept in data"),
                );
                return Ty::Unknown;
            }
            "list" | "option" => {
                self.err(
                    "MZ0702",
                    span,
                    format!("`{name}` needs a type inside it: write `{name}(<type>)`"),
                );
                return Ty::Unknown;
            }
            "event" => {
                if ctx != TyCtx::Prop {
                    self.event_is_not_data(span, ctx);
                } else {
                    self.err_fix(
                        "MZ0702",
                        span,
                        "`event` needs its payload: `event(none)` for a bare signal, `event(<type>)` otherwise".to_string(),
                        (span, "event(none)".to_string(), Confidence::Exact),
                    );
                }
                return Ty::Unknown;
            }
            _ => {}
        }
        if self.find_enum(name).is_some() {
            return Ty::Enum(name.to_string());
        }
        if self.c.records.iter().any(|r| r.name == name) {
            return Ty::Record(name.to_string());
        }
        if let Some((module, member)) = name.split_once('.') {
            return self.imported_ty(name, module, member, span);
        }
        if let Some((_, to)) = ALIASES.iter().find(|(from, _)| *from == name) {
            self.err_fix(
                "MZ0701",
                span,
                format!("`{name}` is not a Mzizi type — write `{to}`"),
                (span, to.to_string(), Confidence::Exact),
            );
            return Ty::Unknown;
        }
        let candidates: Vec<String> = BUILTINS
            .iter()
            .map(|s| s.to_string())
            .chain(self.c.enums.iter().map(|e| e.name.clone()))
            .chain(self.c.records.iter().map(|r| r.name.clone()))
            .collect();
        let fix = nearest(name, candidates.iter().map(String::as_str));
        let say = match &fix {
            Some((to, _)) => format!("`{name}` is not a type in this file; nearest is `{to}`"),
            None => format!(
                "`{name}` is not a type — types are bool, int, float, text, list(T), option(T), and this file's enums and records"
            ),
        };
        self.unknown("MZ0701", span, say, fix.map(|(to, c)| (span, to, c)));
        Ty::Unknown
    }

    /// `geometry.point`: a public type of a module this component imports.
    fn imported_ty(&mut self, name: &str, module: &str, member: &str, span: Span) -> Ty {
        if !self.c.imports.iter().any(|(m, _)| m == module) {
            self.err(
                "MZ0701",
                span,
                format!("`{name}` is a type of `{module}`, which this component does not import: add `import {module}` under its first line"),
            );
            return Ty::Unknown;
        }
        if !self.imported.modules.contains(module) {
            // The import itself is what failed, and it is reported there; without a file
            // to read beside this one ([`resolve`]) the type is unknown, not wrong.
            return Ty::Unknown;
        }
        if self.imported.records.contains_key(name) {
            return Ty::Record(name.to_string());
        }
        if self.imported.private.contains(name) {
            self.err(
                "MZ1004",
                span,
                format!("`{name}` is private to its module: write `public` before it there"),
            );
            return Ty::Unknown;
        }
        let prefix = format!("{module}.");
        let public: Vec<String> = self
            .imported
            .records
            .keys()
            .chain(self.imported.enums.iter().map(|e| &e.name))
            .filter_map(|n| n.strip_prefix(&prefix).map(str::to_string))
            .collect();
        let fix = nearest(member, public.iter().map(String::as_str));
        let say = format!(
            "`{module}` has no public record or enum `{member}`: {}",
            list_names(public.iter().map(String::as_str))
        );
        self.unknown(
            "MZ0701",
            span,
            say,
            fix.map(|(to, c)| (span, format!("{module}.{to}"), c)),
        );
        Ty::Unknown
    }

    fn option_ty(&mut self, t: &TypeExpr, arg: &TypeExpr) -> Ty {
        if let TypeKind::Apply(inner_ctor, _) = &arg.kind {
            let why = match inner_ctor.as_str() {
                "list" => Some("a list is never optional: the empty list is its absence"),
                "option" => Some("an option is never nested: there is one `none`"),
                "event" => Some("an event the caller does not bind already does nothing"),
                _ => None,
            };
            if let Some(why) = why {
                self.err_fix(
                    "MZ0703",
                    t.span,
                    format!("`{t}` — {why}; write `{arg}`"),
                    (t.span, arg.to_string(), Confidence::Exact),
                );
                return Ty::Unknown;
            }
        }
        if *arg == "content" || *arg == "attrs" {
            self.err_fix(
                "MZ0703",
                t.span,
                format!("`{t}` — {arg} is never optional: a caller who passes none leaves it empty; write `{arg}`"),
                (t.span, arg.to_string(), Confidence::Exact),
            );
            return Ty::Unknown;
        }
        if arg.kind == TypeKind::Nothing {
            self.err(
                "MZ0702",
                t.span,
                "`option(none)` holds nothing — write `option(<type>)`".to_string(),
            );
            return Ty::Unknown;
        }
        Ty::Option(Box::new(self.ty_of(arg, TyCtx::OptionArg)))
    }

    fn event_is_not_data(&mut self, span: Span, ctx: TyCtx) {
        let place = match ctx {
            TyCtx::Field => "a record field",
            TyCtx::Payload => "an event's payload",
            TyCtx::Element => "a list's element",
            TyCtx::OptionArg | TyCtx::Prop => "an option",
        };
        self.err(
            "MZ0702",
            span,
            format!("an event is not data, so it cannot be {place} — only a prop can be an event"),
        );
    }

    /// Report an unknown name, with a fix when [`nearest`] found one.
    fn unknown(
        &mut self,
        code: &'static str,
        span: Span,
        say: String,
        fix: Option<(Span, String, Confidence)>,
    ) {
        match fix {
            Some(fix) => self.err_fix(code, span, say, fix),
            None => self.err(code, span, say),
        }
    }

    // -----------------------------------------------------------------------------------
    // Props and defaults
    // -----------------------------------------------------------------------------------

    /// Every prop's type, and every state's and `let`'s: a view reads them alike.
    fn prop_types(&mut self) {
        for p in &self.c.props {
            let ty = self.ty_of(&p.ty, TyCtx::Prop);
            self.default(p, &ty);
            self.props.entry(p.name.clone()).or_insert(ty);
        }
        for (word, worked) in (self.c.states.iter().map(|s| ("state", s)))
            .chain(self.c.lets.iter().map(|l| ("let", l)))
        {
            let ty = self.held(word, worked);
            self.props.entry(worked.name.clone()).or_insert(ty);
        }
        for name in &self.c.broken {
            self.props.entry(name.clone()).or_insert(Ty::Unknown);
        }
    }

    /// The type of a `state` or a `let`.
    fn held(&mut self, word: &str, worked: &Worked) -> Ty {
        let ty = self.ty_of(&worked.ty, TyCtx::Prop);
        if !matches!(ty, Ty::Event(_) | Ty::Content | Ty::Attrs) {
            return ty;
        }
        self.err(
            "MZ0719",
            worked.ty.span,
            format!("`{word} {}` cannot be {ty} — only a prop can be: it holds a value a program can work out", worked.name),
        );
        Ty::Unknown
    }

    /// One default form per type (RFC-0008 §1.2).
    fn default(&mut self, p: &PropDecl, ty: &Ty) {
        let (Some(value), Some(span)) = (&p.default, p.default_span) else {
            return;
        };
        let value_span = Span {
            start_line: span.end_line,
            start_col: span.end_col.saturating_sub(value.chars().count() as u32),
            end_line: span.end_line,
            end_col: span.end_col,
        };
        let name = &p.name;
        let wrong =
            |what: &str| format!("`prop {name}: {ty} = {value}` — the default must be {what}");
        match ty {
            Ty::Unknown => {}
            Ty::Bool if value == "true" || value == "false" => {}
            Ty::Bool => {
                let say = wrong("`true` or `false`");
                match value.as_str() {
                    "\"true\"" | "\"false\"" => self.err_fix(
                        "MZ0706",
                        value_span,
                        say,
                        (value_span, value.trim_matches('"').to_string(), Confidence::Exact),
                    ),
                    _ => self.err("MZ0706", value_span, say),
                }
            }
            Ty::Int if value.parse::<i64>().is_ok() => {}
            Ty::Int => self.err("MZ0706", value_span, wrong("an integer")),
            Ty::Float if is_number(value) && value.contains('.') => {}
            Ty::Float => self.err("MZ0706", value_span, wrong("a number with a point, e.g. `1.0`")),
            Ty::Text if value.starts_with('"') => {}
            Ty::Text => self.err_fix(
                "MZ0706",
                value_span,
                wrong("a string"),
                (value_span, format!("\"{value}\""), Confidence::Guess),
            ),
            Ty::Enum(e) => {
                let Some(decl) = self.find_enum(e) else {
                    return;
                };
                if decl.variants.iter().any(|v| &v.name == value) {
                    return;
                }
                let fix = nearest(value, decl.variants.iter().map(|v| v.name.as_str()));
                let say = match &fix {
                    Some((to, _)) => format!(
                        "`prop {name}: {e} = {value}` — `{value}` is not a variant of `{e}`; nearest is `{to}`"
                    ),
                    None => format!(
                        "`prop {name}: {e} = {value}` — `{value}` is not a variant of `{e}`: {}",
                        list_names(decl.variants.iter().map(|v| v.name.as_str()))
                    ),
                };
                self.unknown(
                    "MZ0708",
                    value_span,
                    say,
                    fix.map(|(to, c)| (value_span, to, c)),
                );
            }
            Ty::List(_) => self.err_fix(
                "MZ0706",
                span,
                format!(
                    "`prop {name}: {ty}` is empty when the caller omits it — a list takes no default"
                ),
                (span, String::new(), Confidence::Exact),
            ),
            Ty::Option(inner) if value == "none" => {
                let _ = inner;
                self.err_fix(
                    "MZ0706",
                    span,
                    format!("`prop {name}: {ty}` is already `none` when omitted — delete `= none`"),
                    (span, String::new(), Confidence::Exact),
                );
            }
            Ty::Option(inner) => {
                let whole = Span {
                    start_line: p.ty.span.start_line,
                    start_col: p.ty.span.start_col,
                    end_line: span.end_line,
                    end_col: span.end_col,
                };
                let inner_written = match &p.ty.kind {
                    TypeKind::Apply(_, arg) => arg.to_string(),
                    _ => inner.to_string(),
                };
                self.err_fix(
                    "MZ0706",
                    whole,
                    format!(
                        "`prop {name}: {ty} = {value}` has a value when omitted, so it is not optional — write `{inner_written} = {value}`"
                    ),
                    (whole, format!("{inner_written} = {value}"), Confidence::Exact),
                );
            }
            Ty::Record(_)
            | Ty::Event(_)
            | Ty::Fn
            | Ty::Content
            | Ty::Attrs
            | Ty::Other(_) => self.err_fix(
                "MZ0706",
                span,
                format!("`prop {name}: {ty}` takes no default"),
                (span, String::new(), Confidence::Exact),
            ),
        }
    }

    // -----------------------------------------------------------------------------------
    // Names and paths
    // -----------------------------------------------------------------------------------

    /// Every name a bare word could mean here, for nearest-name suggestions.
    fn names_in_scope(&self, scope: &Scope) -> Vec<String> {
        let mut out: Vec<String> = scope.bindings.iter().map(|(n, _)| n.clone()).collect();
        out.extend(self.props.keys().cloned());
        out.extend(self.c.fns.iter().cloned());
        for e in &self.c.enums {
            out.extend(e.variants.iter().map(|v| v.name.clone()));
            out.push(e.name.clone());
        }
        out.sort();
        out.dedup();
        out
    }

    /// Resolve a dotted path to its type, reporting the first segment that does not
    /// resolve. An option is narrowed where `scope` says so; an un-narrowed option at the
    /// end of the path is returned as an option, for the caller to judge.
    fn path(&mut self, value: &str, segments: &[Span], whole: Span, scope: &Scope) -> Ty {
        let parts: Vec<&str> = value.split('.').collect();
        let seg = |i: usize| segments.get(i).copied().unwrap_or(whole);
        let upto = |i: usize| Span {
            start_line: whole.start_line,
            start_col: whole.start_col,
            end_line: seg(i).end_line,
            end_col: seg(i).end_col,
        };
        let head = parts[0];

        let (mut ty, mut next) =
            if let Some((_, ty)) = scope.bindings.iter().rev().find(|(n, _)| n == head) {
                (ty.clone(), 1)
            } else if let Some(ty) = self.props.get(head) {
                (ty.clone(), 1)
            } else if self.c.fns.iter().any(|f| f == head) {
                (Ty::Fn, 1)
            } else if let Some(decl) = self.find_enum(head).filter(|_| parts.len() > 1) {
                // `<enum>.<variant>`, then that variant's columns.
                let member = parts[1];
                if !decl.variants.iter().any(|v| v.name == member) {
                    let fix = nearest(member, decl.variants.iter().map(|v| v.name.as_str()));
                    let say = format!(
                        "`{}` — `{head}` has no variant `{member}`: {}",
                        clip(value),
                        list_names(decl.variants.iter().map(|v| v.name.as_str()))
                    );
                    self.unknown("MZ0708", seg(1), say, fix.map(|(to, c)| (seg(1), to, c)));
                    return Ty::Unknown;
                }
                (Ty::Enum(head.to_string()), 2)
            } else if let Some(decl) = self.imported.enum_at(&parts) {
                // `<import>.<enum>.<variant>`, then that variant's columns.
                let member = parts[2];
                if !decl.variants.iter().any(|v| v.name == member) {
                    let fix = nearest(member, decl.variants.iter().map(|v| v.name.as_str()));
                    let say = format!(
                        "`{}` — `{}` has no variant `{member}`: {}",
                        clip(value),
                        decl.name,
                        list_names(decl.variants.iter().map(|v| v.name.as_str()))
                    );
                    self.unknown("MZ0708", seg(2), say, fix.map(|(to, c)| (seg(2), to, c)));
                    return Ty::Unknown;
                }
                (Ty::Enum(decl.name.clone()), 3)
            } else {
                let owners: Vec<&EnumDecl> = self
                    .c
                    .enums
                    .iter()
                    .filter(|e| e.variants.iter().any(|v| v.name == head))
                    .collect();
                match owners.as_slice() {
                    [one] => (Ty::Enum(one.name.clone()), 1),
                    [] => return self.unresolved(value, parts.len(), seg(0), scope),
                    many => {
                        let names: Vec<&str> = many.iter().map(|e| e.name.as_str()).collect();
                        self.err(
                            "MZ0707",
                            seg(0),
                            format!(
                                "`{head}` is a variant of {} — qualify it: `{}.{head}`",
                                names.join(" and "),
                                names[0]
                            ),
                        );
                        return Ty::Unknown;
                    }
                }
            };

        while next < parts.len() {
            let prefix = parts[..next].join(".");
            ty = narrow(ty, &prefix, scope);
            let member = parts[next];
            ty = match ty {
                Ty::Unknown => return Ty::Unknown,
                Ty::Option(_) => {
                    self.unnarrowed(&prefix, &ty, upto(next - 1));
                    return Ty::Unknown;
                }
                Ty::Enum(ref e) => match self.columns.get(&(e.clone(), member.to_string())) {
                    Some(col) => col.clone(),
                    None if self.imported.private.contains(&format!("{e}.{member}")) => {
                        self.err(
                            "MZ0708",
                            seg(next),
                            format!(
                                "`{}` — `{member}` names a variant of another enum, and only the component that declares `{e}` can read such a column",
                                clip(value)
                            ),
                        );
                        return Ty::Unknown;
                    }
                    None => {
                        let cols: Vec<String> = self
                            .columns
                            .keys()
                            .filter(|(owner, _)| owner == e)
                            .map(|(_, c)| c.clone())
                            .collect();
                        let fix = nearest(member, cols.iter().map(String::as_str));
                        let say = format!(
                            "`{}` — `{prefix}` is `{e}`, which has no column `{member}`: {}",
                            clip(value),
                            list_names(cols.iter().map(String::as_str))
                        );
                        self.unknown(
                            "MZ0708",
                            seg(next),
                            say,
                            fix.map(|(to, c)| (seg(next), to, c)),
                        );
                        return Ty::Unknown;
                    }
                },
                Ty::Record(ref r) => {
                    let fields = self.records.get(r).cloned().unwrap_or_default();
                    match fields.iter().find(|(f, _)| f == member) {
                        Some((_, fty)) => fty.clone(),
                        None => {
                            let fix = nearest(member, fields.iter().map(|(f, _)| f.as_str()));
                            let say = format!(
                                "`{}` — `{prefix}` is `{r}`, which has no field `{member}`: {}",
                                clip(value),
                                list_names(fields.iter().map(|(f, _)| f.as_str()))
                            );
                            self.unknown(
                                "MZ0708",
                                seg(next),
                                say,
                                fix.map(|(to, c)| (seg(next), to, c)),
                            );
                            return Ty::Unknown;
                        }
                    }
                }
                Ty::List(_) => {
                    self.err(
                        "MZ0709",
                        seg(next),
                        format!(
                            "`{}` — `{prefix}` is {ty}, and a list has no fields: iterate it with `for each`",
                            clip(value)
                        ),
                    );
                    return Ty::Unknown;
                }
                other => {
                    self.err(
                        "MZ0709",
                        seg(next),
                        format!(
                            "`{}` — `{prefix}` is {other}, which has no `.{member}`",
                            clip(value)
                        ),
                    );
                    return Ty::Unknown;
                }
            };
            next += 1;
        }
        narrow(ty, value, scope)
    }

    /// A path whose head names nothing here.
    fn unresolved(&mut self, value: &str, parts: usize, head_span: Span, scope: &Scope) -> Ty {
        let head = value.split('.').next().unwrap_or(value);
        if self.all_bindings.contains(head) {
            self.err(
                "MZ0707",
                head_span,
                format!("`{head}` is a `for each` binding, and this line is outside its block"),
            );
            return Ty::Unknown;
        }
        if self.c.records.iter().any(|r| r.name == head) {
            self.err(
                "MZ0707",
                head_span,
                format!(
                    "`{head}` is a record type, not a value — reach a field through a prop or a `for each` binding"
                ),
            );
            return Ty::Unknown;
        }
        if self.imported.modules.contains(head) {
            let prefix = format!("{head}.");
            let enums: Vec<&str> = (self.imported.enums.iter())
                .filter_map(|e| e.name.strip_prefix(&prefix))
                .collect();
            self.err(
                "MZ0707",
                head_span,
                format!(
                    "`{}` is not a value: `{head}` is imported, and what a view reads from it is a variant, `{head}.<enum>.<variant>` — its enums: {}",
                    clip(value),
                    list_names(enums.into_iter())
                ),
            );
            return Ty::Unknown;
        }
        // `button_variant.ghost`, with `button` imported: the enum's whole name is known.
        let owners: Vec<&str> = (self.imported.enums.iter())
            .filter(|e| {
                (e.name.split_once('.'))
                    .is_some_and(|(m, n)| n == head && self.imported.modules.contains(m))
            })
            .map(|e| e.name.as_str())
            .collect();
        if parts > 1
            && let Some(first) = owners.first()
        {
            let say = format!(
                "`{head}` belongs to what this component imports — write {}",
                owners
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join(" or ")
            );
            let only = owners.len() == 1;
            let fix = only.then(|| (head_span, first.to_string(), Confidence::Exact));
            self.unknown("MZ0707", head_span, say, fix);
            return Ty::Unknown;
        }
        let names = self.names_in_scope(scope);
        let fix = nearest(head, names.iter().map(String::as_str));
        if parts > 1 {
            // Another component's enum, which this one does not import, so it is not checked,
            // and saying so beats pretending it was. A local name that is merely close
            // (`tones` for `tone`) does not make it an error: the local name is offered as a
            // `guess` only.
            let mut d = Diagnostic::warning(
                "MZ0502",
                &self.file,
                head_span,
                match &fix {
                    Some((to, _)) => format!(
                        "`{}` names no enum in this file, so it is read as another component's and not checked — `import` that component and write `<component>.<enum>.<variant>`; if you meant the local `{to}`, that is a guess",
                        clip(value)
                    ),
                    None => format!(
                        "`{}` names no enum in this file, so it is read as another component's and not checked — `import` that component and write `<component>.<enum>.<variant>`",
                        clip(value)
                    ),
                },
            );
            if let Some((to, _)) = fix {
                d = d.with_fix(head_span, to, Confidence::Guess);
            }
            self.diags.push(d);
            return Ty::Unknown;
        }
        let say = match &fix {
            Some((to, _)) => {
                format!(
                    "`{head}` is not a prop, loop binding, fn or variant here; nearest is `{to}`"
                )
            }
            None => format!(
                "`{head}` is not a prop, loop binding, fn or variant in this file; an imported component's variant is written `<component>.<enum>.<variant>`"
            ),
        };
        self.unknown(
            "MZ0707",
            head_span,
            say,
            fix.map(|(to, c)| (head_span, to, c)),
        );
        Ty::Unknown
    }

    fn unnarrowed(&mut self, path: &str, ty: &Ty, span: Span) {
        self.err(
            "MZ0710",
            span,
            format!(
                "`{}` is {ty} and may be absent — use it inside the `else` of `when {} is none … else … end`",
                clip(path),
                clip(path)
            ),
        );
    }

    /// Check a resolved value against what its position needs.
    fn fits(&mut self, ty: &Ty, use_: Use, path: &str, span: Span) {
        let shown = clip(path);
        match (ty, use_) {
            (Ty::Unknown, _) => {}
            (Ty::Option(_), _) => self.unnarrowed(path, ty, span),
            (Ty::Event(_) | Ty::Fn, Use::Attr | Use::Wire) => {}
            (_, Use::Wire) => self.err(
                "MZ0711",
                span,
                format!("`{shown}` is {ty} — an event attribute takes an event prop or a fn"),
            ),
            (Ty::List(_), _) => self.err(
                "MZ0711",
                span,
                format!(
                    "`{shown}` is {ty} — a list is rendered with `for each`, it is not a value"
                ),
            ),
            (Ty::Record(r), _) => {
                let fields = self.records.get(r).cloned().unwrap_or_default();
                self.err(
                    "MZ0711",
                    span,
                    format!(
                        "`{shown}` is a `{r}` record — name one of its fields: {}",
                        list_names(fields.iter().map(|(f, _)| f.as_str()))
                    ),
                );
            }
            (Ty::Event(_) | Ty::Fn, _) => self.err(
                "MZ0711",
                span,
                format!("`{shown}` is {ty} — it can be wired to `tap`, not rendered"),
            ),
            (Ty::Content, _) => self.err(
                "MZ0711",
                span,
                format!("`{shown}` is content, which is not a value — place it by writing `{shown}` alone on a line"),
            ),
            (Ty::Attrs, _) => self.err(
                "MZ0711",
                span,
                format!("`{shown}` is attributes, not a value — add them to an element by writing `{shown}` alone on a line inside it"),
            ),
            (Ty::Other(_), _) => self.err(
                "MZ0711",
                span,
                format!("`{shown}` is {ty}, which a view cannot show — have the module work out the text or list it stands for"),
            ),
            _ => {}
        }
    }

    // -----------------------------------------------------------------------------------
    // The view
    // -----------------------------------------------------------------------------------

    /// Whether a word places content: a prop, or what a `for each` over a list of it binds.
    fn is_content(&self, word: &str, scope: &Scope) -> bool {
        let bound = scope.bindings.iter().rev().find(|(n, _)| n == word);
        bound.map(|(_, ty)| ty).or_else(|| self.props.get(word)) == Some(&Ty::Content)
    }

    fn element(&mut self, el: &Element, scope: &Scope) {
        match el.tag.as_str() {
            "nothing" => {}
            "when" => self.when(el, scope),
            "for" => self.for_each(el, scope),
            word if self.imported.parts.contains_key(word) && !self.is_content(word, scope) => {
                let part = Arc::clone(&self.imported.parts[word]);
                self.part(el, &part, scope);
            }
            word if self.imported.modules.contains(word)
                && !self.is_content(word, scope)
                && crate::render::tag_for(word).is_none() =>
            {
                self.err(
                    "MZ0718",
                    el.span,
                    format!("`{word}` is a module, which draws nothing — only an imported component is drawn by its name"),
                );
            }
            _ => {
                if self.is_content(&el.tag, scope) && !el.attrs.is_empty() {
                    self.err(
                        "MZ0711",
                        el.span,
                        format!("`{}` is content, which is placed as it is — write its name alone, with no attributes and no `end`", el.tag),
                    );
                    return;
                }
                if self.props.get(&el.tag) == Some(&Ty::Attrs) {
                    self.err(
                        "MZ0720",
                        el.span,
                        format!(
                            "`{}` is attributes, so it stands inside the element it adds them to",
                            el.tag
                        ),
                    );
                    return;
                }
                if el.tag == "style" {
                    self.stylesheet(el);
                }
                for attr in &el.attrs {
                    if attr.name == EXTRA {
                        self.adds(attr);
                        continue;
                    }
                    // An unnamed attr is a word left on the element line itself; the view
                    // grammar has never given those a meaning, and they stay unchecked.
                    if attr.name.is_empty() || !is_ident(&attr.name) {
                        continue;
                    }
                    let use_ = match crate::live::wire(&attr.name) {
                        Some(_) => Use::Wire,
                        None => Use::Attr,
                    };
                    self.attribute(attr, use_, None, scope);
                    if use_ == Use::Wire {
                        self.wired(el, attr);
                    }
                }
                for child in &el.children {
                    self.element(child, scope);
                }
            }
        }
    }

    /// A `style` element holds its `text`, which is written as it is, and nothing else.
    fn stylesheet(&mut self, el: &Element) {
        let live = crate::live::Live::of(self.c, self.imported);
        let text = el.attrs.iter().find(|a| a.name == "text");
        let say = match text {
            _ if !el.children.is_empty() => {
                "a `style` holds a stylesheet and no elements: write `text = rules` in it, and nothing else inside"
            }
            None => "a `style` with no `text` is an empty stylesheet: write `text = rules` in it",
            Some(text) if live.attr(text) => {
                "this stylesheet changes with a `state`, and a page would read all of it again at each answer: bind a `class`, a `data_…` or a `style` of an element instead"
            }
            Some(text) => {
                let links = std::iter::once(text).chain(&text.otherwise);
                let refused = |a: &Attr| {
                    a.value.starts_with('"')
                        && !crate::render::stays(crate::render::unquote(&a.value))
                };
                match links.into_iter().any(refused) {
                    false => return,
                    true => {
                        "a stylesheet in a view has no `<`, no backslash, and nothing that fetches, such as `@import` or `url(…)`: it would be left out"
                    }
                }
            }
        };
        self.err("MZ0721", text.map_or(el.span, |a| a.span), say.to_string());
    }

    /// A line that puts what the app adds on an element. The same attributes on two elements
    /// would be two elements with one `id`.
    fn adds(&mut self, attr: &Attr) {
        if let Some(line) = self.added {
            self.err(
                "MZ0720",
                attr.span,
                format!("`{}` is on line {line} already, and what an app adds goes on one element — keep one", attr.value),
            );
        }
        self.added = Some(attr.span.start_line);
    }

    /// An attribute's value, its conditions and its alternatives (RFC-0017 §6, tracker U10):
    /// each condition is `<name>`, `not <name>` `<name> is <value or none>` or `<name> in <list>`, and each
    /// later value is checked as the first is. After a link whose condition is `<path> is
    /// none`, the path holds a value: `helped_by = none when hint is none else hint`.
    ///
    /// `of` is the part and the prop the attribute gives, when the element is another component.
    fn attribute(&mut self, attr: &Attr, use_: Use, of: Option<(&str, &Ty)>, scope: &Scope) {
        if attr.guard.is_none() && attr.otherwise.is_empty() {
            self.value_for(attr, use_, of, scope);
            return;
        }
        if use_ == Use::Wire {
            self.err(
                "MZ0712",
                attr.span,
                format!(
                    "`{} = …` is an event attribute, which takes no `when`",
                    attr.name
                ),
            );
            return;
        }
        let mut links: Vec<&Attr> = vec![attr];
        links.extend(attr.otherwise.iter());
        let mut scope = scope.clone();
        for link in &links {
            self.value_for(link, use_, of, &scope);
            if let Some(words) = &link.guard {
                self.attr_condition(words, link.span, &scope);
                if let Some(path) = absence_test(words) {
                    scope.narrowed.push(path.to_string());
                }
            }
        }
        // `when` on the last alternative is fine (the attribute is absent when none holds),
        // and a plain `else` must be last: a guard-less link followed by more is dead text.
        for pair in links.windows(2) {
            if pair[0].guard.is_none() {
                self.err(
                    "MZ0712",
                    pair[1].span,
                    format!(
                        "`{} = … else` follows a value with no `when`, so it can never be reached",
                        attr.name
                    ),
                );
            }
        }
    }

    /// One attribute condition. The shapes are a `when` element's; `is some` is not offered.
    fn attr_condition(&mut self, words: &[Attr], at: Span, scope: &Scope) {
        let shape: Vec<&str> = words.iter().map(|a| a.name.as_str()).collect();
        match shape.as_slice() {
            [""] | ["not"] if !is_literal(&words[0].value) => {
                let p = &words[0];
                let ty = self.path(&p.value, &p.segments, p.span, scope);
                self.truth_test(&ty, p, shape[0] == "not");
            }
            ["", "in"] if !is_literal(&words[0].value) => {
                let (v, xs) = (&words[0], &words[1]);
                let ty = self.path(&v.value, &v.segments, v.span, scope);
                let of = self.path(&xs.value, &xs.segments, xs.span, scope);
                self.in_test(&ty, v, &of, xs);
            }
            ["", "is"] if !is_literal(&words[0].value) => {
                let (p, v) = (&words[0], &words[1]);
                let ty = self.path(&p.value, &p.segments, p.span, scope);
                match &ty {
                    Ty::Enum(e) => {
                        let variants: Vec<String> = self
                            .find_enum(e)
                            .map(|d| d.variants.iter().map(|x| x.name.clone()).collect())
                            .unwrap_or_default();
                        if v.value == "none" {
                            self.err(
                                "MZ0712",
                                v.span,
                                format!("`{}` is a `{e}`, which is never none", p.value),
                            );
                        } else if !variants.contains(&v.value) && !self.equal_to(&ty, v, scope) {
                            let fix = nearest(&v.value, variants.iter().map(String::as_str));
                            let say = format!(
                                "`when {} is {}` — `{}` is not a variant of `{e}`: {}",
                                p.value,
                                clip(&v.value),
                                clip(&v.value),
                                list_names(variants.iter().map(String::as_str))
                            );
                            self.unknown("MZ0708", v.span, say, fix.map(|(to, c)| (v.span, to, c)));
                        }
                    }
                    Ty::Option(_) | Ty::List(_) | Ty::Content if v.value == "none" => {}
                    Ty::Unknown => {}
                    other if self.equal_to(other, v, scope) => {}
                    other => self.err(
                        "MZ0712",
                        v.span,
                        format!(
                            "`when {} is {}` — `{}` is {other}; a condition tests an enum, a text or a whole number against a value of its type, or `none` on an option, a list or content",
                            p.value,
                            clip(&v.value),
                            p.value
                        ),
                    ),
                }
            }
            _ => self.err(
                "MZ0712",
                at,
                "an attribute's `when` condition is `<name>`, `not <name>`, `<name> is <value or none>` or `<name> in <list>`"
                    .to_string(),
            ),
        }
    }

    // -----------------------------------------------------------------------------------
    // One component inside another (RFC-0017 §3)
    // -----------------------------------------------------------------------------------

    /// An element that is an imported component: its attributes are that component's props, and
    /// what is inside it is that component's content.
    fn part(&mut self, el: &Element, part: &Part, scope: &Scope) {
        let name = &part.component.name;
        let slots = part.slots();
        let mut given: BTreeSet<&str> = BTreeSet::new();
        for attr in &el.attrs {
            if attr.name == EXTRA {
                let to = (part.props.iter().find(|(_, ty)| *ty == Ty::Attrs))
                    .map_or("attributes", |(p, _)| p.name.as_str());
                self.err(
                    "MZ0720",
                    attr.span,
                    format!("`{name}` is another component — to pass what the app adds on to it, write `{to} = {}`", attr.value),
                );
                continue;
            }
            if attr.name.is_empty() || !is_ident(&attr.name) {
                continue;
            }
            let Some((prop, ty)) = part.props.iter().find(|(p, _)| p.name == attr.name) else {
                if part.extra(&attr.name).is_some() {
                    if !given.insert(&attr.name) {
                        self.err(
                            "MZ0717",
                            attr.span,
                            format!("`{}` is given to `{name}` twice — delete one", attr.name),
                        );
                    }
                    self.attribute(attr, Use::Attr, None, scope);
                    continue;
                }
                let props = || part.props.iter().map(|(p, _)| p.name.as_str());
                let close = nearest(&attr.name, props())
                    .map_or(String::new(), |(to, _)| format!("; nearest is `{to}`"));
                self.err(
                    "MZ0708",
                    attr.span,
                    format!(
                        "`{name}` has no prop `{}`{close} — its props: {}",
                        attr.name,
                        list_names(props())
                    ),
                );
                continue;
            };
            if !given.insert(&prop.name) {
                self.err(
                    "MZ0717",
                    attr.span,
                    format!("`{}` is given to `{name}` twice — delete one", attr.name),
                );
                continue;
            }
            let use_ = if matches!(ty, Ty::Event(_)) {
                Use::Wire
            } else {
                Use::Attr
            };
            self.attribute(attr, use_, Some((name, ty)), scope);
            let last = attr.otherwise.last().unwrap_or(attr);
            if last.guard.is_some() && Part::requires(prop, ty) {
                self.err(
                    "MZ0717",
                    attr.span,
                    format!(
                        "`{name}` needs `{}: {ty}`, and this gives none when no condition holds — end it with `else <value>`",
                        prop.name
                    ),
                );
            }
        }
        for (prop, ty) in &part.props {
            if Part::requires(prop, ty) && !given.contains(prop.name.as_str()) {
                self.err(
                    "MZ0717",
                    el.span,
                    format!(
                        "`{name}` needs `{}: {ty}` — add `{} = <value>`",
                        prop.name, prop.name
                    ),
                );
            }
        }
        match slots.as_slice() {
            [] => {
                if let Some(first) = el.children.first() {
                    self.err(
                        "MZ0718",
                        first.span,
                        format!("`{name}` has no `content` prop, so nothing can be written inside it — give it attributes only"),
                    );
                }
            }
            [only] => {
                if let Some(first) = el.children.first().filter(|_| given.contains(only)) {
                    self.twice(first.span, name, only);
                }
                for child in &el.children {
                    if child.tag == *only
                        && self.props.get(*only) != Some(&Ty::Content)
                        && !self.imported.parts.contains_key(*only)
                        && crate::render::tag_for(only).is_none()
                    {
                        self.err(
                            "MZ0718",
                            child.span,
                            format!("`{only}` is the one `content` prop of `{name}`, so what is inside `{name}` is already it — take the `{only}` line and its `end` away"),
                        );
                        continue;
                    }
                    self.element(child, scope);
                }
            }
            _ => {
                for child in &el.children {
                    self.slot(child, name, &slots, &mut given, scope);
                }
            }
        }
    }

    fn twice(&mut self, at: Span, part: &str, slot: &str) {
        self.err(
            "MZ0718",
            at,
            format!("`{slot}` is given to `{part}` twice — keep one"),
        );
    }

    /// Inside a part with several `content` props: each child is one of them, and holds it.
    fn slot<'s>(
        &mut self,
        child: &Element,
        part: &str,
        slots: &[&'s str],
        given: &mut BTreeSet<&'s str>,
        scope: &Scope,
    ) {
        if child.tag == "nothing" {
            return;
        }
        let Some(slot) = slots.iter().find(|s| **s == child.tag) else {
            self.err(
                "MZ0718",
                child.span,
                format!(
                    "`{part}` has more than one `content` prop, so what is inside it says which it is: {} — put `{}` inside one of them",
                    list_names(slots.iter().copied()),
                    child.tag
                ),
            );
            return;
        };
        if self.props.get(*slot) == Some(&Ty::Content) {
            // The parser read the line as this component's own content, placed here.
            self.err(
                "MZ0718",
                child.span,
                format!("`{slot}` is this component's own content — to give it to `{part}`, write `{slot} = {slot}`"),
            );
            return;
        }
        if let Some(attr) = child.attrs.first() {
            self.err(
                "MZ0718",
                attr.span,
                format!("`{slot}` is the content of `{part}`, not an element, so it has no attributes — put them on an element inside it"),
            );
        }
        if !given.insert(slot) {
            self.twice(child.span, part, slot);
        }
        for inner in &child.children {
            self.element(inner, scope);
        }
    }

    fn value_for(&mut self, attr: &Attr, use_: Use, of: Option<(&str, &Ty)>, scope: &Scope) {
        match of {
            None => self.value(attr, use_, scope),
            Some((part, want)) => self.prop_value(attr, part, want, scope),
        }
    }

    /// What an attribute gives another component's prop, which has that prop's type.
    fn prop_value(&mut self, attr: &Attr, part: &str, want: &Ty, scope: &Scope) {
        let v = attr.value.as_str();
        let inner = match want {
            Ty::Option(t) => t,
            other => other,
        };
        let wrong = |got: &str| {
            format!(
                "`{} = {}` — `{part}` takes {want} here, and this is {got}",
                attr.name,
                clip(v)
            )
        };
        if v.is_empty() || *want == Ty::Unknown {
            return;
        }
        if v.starts_with('"') {
            if *inner == Ty::Text {
                self.interpolations(attr, scope);
            } else {
                self.err("MZ0711", attr.span, wrong("a string"));
            }
            return;
        }
        if is_number(v) {
            let ty = if v.contains('.') { Ty::Float } else { Ty::Int };
            if *inner != ty {
                self.err("MZ0711", attr.span, wrong(&format!("the {ty} {v}")));
            }
            return;
        }
        if matches!(v, "true" | "false") {
            if *inner != Ty::Bool {
                self.err("MZ0711", attr.span, wrong("a bool"));
            }
            return;
        }
        if matches!(v, "none" | "nothing") {
            if !matches!(want, Ty::Option(_) | Ty::Content) {
                self.err(
                    "MZ0711",
                    attr.span,
                    format!(
                        "`{} = {v}` — `{part}` takes {want} here, which is never none",
                        attr.name
                    ),
                );
            }
            return;
        }
        // `variant = button_variant.ghost`: an enum of that name, and this prop says which.
        if let (Ty::Enum(e), Some((head, _))) = (inner, v.split_once('.'))
            && e.split_once('.').is_some_and(|(_, n)| n == head)
            && !self.names_in_scope(scope).iter().any(|n| n == head)
            && !self.imported.modules.contains(head)
        {
            let at = attr.segments.first().copied().unwrap_or(attr.span);
            self.err_fix(
                "MZ0707",
                at,
                format!("`{head}` belongs to what this component imports — write `{e}`"),
                (at, e.clone(), Confidence::Exact),
            );
            return;
        }
        // `variant = ghost`: the one thing it can mean, when nothing here has that name.
        if let Ty::Enum(e) = inner
            && !v.contains('.')
            && !self.names_in_scope(scope).iter().any(|n| n == v)
            && (self.find_enum(e)).is_some_and(|d| d.variants.iter().any(|x| x.name == v))
        {
            self.err_fix(
                "MZ0707",
                attr.span,
                format!("`{v}` is a variant of `{e}` — write `{e}.{v}`"),
                (attr.span, format!("{e}.{v}"), Confidence::Exact),
            );
            return;
        }
        let got = self.path(v, &attr.segments, attr.span, scope);
        match (&got, want) {
            (Ty::Unknown, _) => {}
            (Ty::Fn, Ty::Event(payload)) => {
                let takes = self.takes(v);
                if takes.as_ref() != payload.as_deref() && takes != Some(Ty::Unknown) {
                    let takes = takes.map_or("nothing".to_string(), |t| t.to_string());
                    self.err(
                        "MZ0711",
                        attr.span,
                        format!(
                            "`{} = {v}` — `{part}` gives this {want}, and `fn {v}` takes {takes}",
                            attr.name
                        ),
                    );
                }
            }
            _ if got == *want || got == *inner => {}
            (Ty::Option(t), _) if **t == *want => self.unnarrowed(v, &got, attr.span),
            _ => self.err("MZ0711", attr.span, wrong(&got.to_string())),
        }
    }

    /// An attribute's value: a literal, an interpolated string, or a path.
    fn value(&mut self, attr: &Attr, use_: Use, scope: &Scope) {
        let v = attr.value.as_str();
        if v.starts_with('"') {
            if use_ == Use::Wire {
                self.err(
                    "MZ0711",
                    attr.span,
                    format!(
                        "`{} = {}` — an event attribute takes an event prop or a fn, not a string",
                        attr.name,
                        clip(v)
                    ),
                );
                return;
            }
            if crate::render::is_flag(&attr.name) {
                self.flag(attr, "a string");
                return;
            }
            self.interpolations(attr, scope);
            return;
        }
        if v.is_empty() || is_number(v) || matches!(v, "true" | "false" | "none" | "nothing") {
            if is_number(v) && crate::render::is_flag(&attr.name) {
                self.flag(attr, "a number");
            }
            if use_ == Use::Wire {
                self.err(
                    "MZ0711",
                    attr.span,
                    format!(
                        "`{} = {v}` — an event attribute takes an event prop or a fn",
                        attr.name
                    ),
                );
            }
            return;
        }
        let ty = self.path(v, &attr.segments, attr.span, scope);
        if crate::render::is_flag(&attr.name)
            && ty.is_scalar()
            && ty != Ty::Bool
            && ty != Ty::Unknown
        {
            self.flag(attr, &ty.to_string());
            return;
        }
        self.fits(&ty, use_, v, attr.span);
    }

    /// `disabled = "yes"`: an attribute that is there or not takes a bool.
    fn flag(&mut self, attr: &Attr, got: &str) {
        self.err(
            "MZ0711",
            attr.span,
            format!(
                "`{} = {}` — `{}` is either there or not, so it takes a bool, and this is {got}",
                attr.name,
                clip(&attr.value),
                attr.name
            ),
        );
    }

    /// Every `{...}` inside a string attribute (RFC-0008 §5).
    fn interpolations(&mut self, attr: &Attr, scope: &Scope) {
        let inner: Vec<char> = attr
            .value
            .trim_start_matches('"')
            .trim_end_matches('"')
            .chars()
            .collect();
        // Column of inner[k]: one past the opening quote.
        let col_of = |k: usize| attr.span.start_col + 1 + k as u32;
        let line = attr.span.start_line;
        let mut k = 0;
        while k < inner.len() {
            if inner[k] != '{' {
                k += 1;
                continue;
            }
            let open = k;
            let Some(close) = inner[open..]
                .iter()
                .position(|c| *c == '}')
                .map(|p| p + open)
            else {
                self.err(
                    "MZ0714",
                    Span::single(line, col_of(open), 1),
                    format!("`{}` has a `{{` that is never closed", clip(&attr.value)),
                );
                return;
            };
            let body: String = inner[open + 1..close].iter().collect();
            let span = Span::single(line, col_of(open), (close - open + 1) as u32);
            k = close + 1;

            let valid = !body.is_empty()
                && body.split('.').all(|seg| {
                    !seg.is_empty()
                        && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && !seg.starts_with(|c: char| c.is_ascii_digit())
                });
            if !valid {
                match crate::viewexpr::parse(&body) {
                    Ok(expr) if !body.is_empty() => {
                        // Integer arithmetic (RFC-0017 §6): every name it reads is an int.
                        for path in expr.paths() {
                            let segs = vec![span; path.split('.').count()];
                            let ty = self.path(path, &segs, span, scope);
                            if !matches!(ty, Ty::Int | Ty::Unknown) {
                                self.err(
                                    "MZ0711",
                                    span,
                                    format!(
                                        "`{path}` is {ty} — arithmetic in a view takes `int` values"
                                    ),
                                );
                            }
                        }
                    }
                    Ok(_) | Err(_) => {
                        let why = crate::viewexpr::parse(&body)
                            .err()
                            .map_or_else(|| "it is empty".to_string(), |e| e.say);
                        self.err(
                            "MZ0714",
                            span,
                            format!(
                                "`{{{body}}}` — {why}; an interpolation holds one name or dotted path, e.g. `{{state.label}}`, or `int` arithmetic such as `{{100 - value}}`"
                            ),
                        );
                    }
                }
                continue;
            }
            // Segment spans, from offsets within the string.
            let mut segments = Vec::new();
            let mut offset = open + 1;
            for seg in body.split('.') {
                let len = seg.chars().count();
                segments.push(Span::single(line, col_of(offset), len as u32));
                offset += len + 1;
            }
            let whole = Span::single(line, col_of(open + 1), body.chars().count() as u32);
            if !body.chars().any(|c| c.is_ascii_uppercase()) {
                let ty = self.path(&body, &segments, whole, scope);
                self.fits(&ty, Use::Interp, &body, whole);
                continue;
            }
            // Snake-case each segment on its own: `item.Version` is `item.version`, not the
            // whole string's `item._version`.
            let snake = body
                .split('.')
                .map(crate::lex::to_snake_case)
                .collect::<Vec<_>>()
                .join(".");
            // One mistake, one diagnostic: resolve the corrected path quietly. If it
            // resolves, the case is the only mistake and its fix is exact. If it does not,
            // the fix is only a guess, and the path's own error is not reported on top.
            let before = self.diags.len();
            let ty = self.path(&snake, &segments, whole, scope);
            let resolves = self.diags[before..]
                .iter()
                .all(|d| d.severity != Severity::Error);
            let (confidence, tail) = if resolves {
                (Confidence::Exact, String::new())
            } else {
                self.diags.truncate(before);
                (
                    Confidence::Guess,
                    format!(", though `{}` does not resolve either", clip(&snake)),
                )
            };
            self.err_fix(
                "MZ0101",
                whole,
                format!("`{body}` is not snake_case — Mzizi names are snake_case, so write `{snake}`{tail}"),
                (whole, snake.clone(), confidence),
            );
            if resolves {
                self.fits(&ty, Use::Interp, &snake, whole);
            }
        }
    }

    /// `when` — its condition, its branches, and option narrowing (RFC-0008 §4).
    fn when(&mut self, el: &Element, scope: &Scope) {
        // Attributes written straight into a `when` (the 7B model's `asChild` branches put
        // six in each) are one mistake, so one diagnostic names the first and counts the
        // rest, rather than one per line.
        let misplaced: Vec<&Attr> = el
            .attrs
            .iter()
            .filter(|a| !a.name.is_empty() && !matches!(a.name.as_str(), "not" | "is" | "in"))
            .collect();
        if let (Some(first), Some(last)) = (misplaced.first(), misplaced.last()) {
            let shown = format!("`{} = {}`", first.name, clip(&first.value));
            let say = if misplaced.len() == 1 {
                format!(
                    "{shown} is inside a `when`, which holds elements only — move it onto an element"
                )
            } else {
                format!(
                    "{shown} and {} more attributes (lines {}–{}) are inside a `when`, which holds elements only — move them onto an element",
                    misplaced.len() - 1,
                    first.span.start_line,
                    last.span.start_line
                )
            };
            self.err("MZ0712", first.span, say);
        }
        let cond: Vec<&Attr> = el
            .attrs
            .iter()
            .filter(|a| a.name.is_empty() || matches!(a.name.as_str(), "not" | "is" | "in"))
            .collect();
        let mut narrowed_else: Option<String> = None;
        // After `is some`'s rewrite the branch is the narrowed one; checking it as
        // un-narrowed would report the same mistake a second time.
        let mut narrowed_then: Option<String> = None;
        let shape: Vec<&str> = cond.iter().map(|a| a.name.as_str()).collect();
        match shape.as_slice() {
            [""] | ["not"] => {
                let p = cond[0];
                if is_literal(&p.value) {
                    self.bad_condition(el, p.span);
                } else {
                    let ty = self.path(&p.value, &p.segments, p.span, scope);
                    self.truth_test(&ty, p, shape[0] == "not");
                }
            }
            ["", "in"] if !is_literal(&cond[0].value) => {
                let (v, xs) = (cond[0], cond[1]);
                let ty = self.path(&v.value, &v.segments, v.span, scope);
                let of = self.path(&xs.value, &xs.segments, xs.span, scope);
                self.in_test(&ty, v, &of, xs);
            }
            ["", "is"] => {
                let (p, v) = (cond[0], cond[1]);
                if is_literal(&p.value) {
                    self.bad_condition(el, p.span);
                } else {
                    let ty = self.path(&p.value, &p.segments, p.span, scope);
                    if self.is_test(el, &ty, p, v, scope) {
                        narrowed_else = Some(p.value.clone());
                    } else if v.value == "some" {
                        narrowed_then = Some(p.value.clone());
                    }
                }
            }
            ["not", "is"] => {
                let p = cond[0];
                self.err(
                    "MZ0712",
                    p.span,
                    format!(
                        "`when not {} is …` has no meaning — write `when {} is none … else … end` and use the `else`",
                        p.value, p.value
                    ),
                );
            }
            _ => self.bad_condition(el, el.span),
        }

        let mut then_scope = scope.clone();
        if let Some(path) = narrowed_then {
            then_scope.narrowed.push(path);
        }
        for child in &el.children {
            self.element(child, &then_scope);
        }
        if let Some(otherwise) = &el.else_children {
            let mut inner = scope.clone();
            if let Some(path) = narrowed_else {
                inner.narrowed.push(path);
            }
            for child in otherwise {
                self.element(child, &inner);
            }
        }
    }

    fn bad_condition(&mut self, el: &Element, span: Span) {
        let _ = el;
        self.err(
            "MZ0712",
            span,
            "a `when` condition is `<name>`, `not <name>`, `<name> is <value or none>` or `<name> in <list>`"
                .to_string(),
        );
    }

    /// `when p` / `when not p`: only a bool has a truth value.
    fn truth_test(&mut self, ty: &Ty, p: &Attr, negated: bool) {
        let written = if negated {
            format!("when not {}", p.value)
        } else {
            format!("when {}", p.value)
        };
        match ty {
            Ty::Bool | Ty::Unknown => {}
            Ty::Option(_) => self.err(
                "MZ0712",
                p.span,
                format!(
                    "`{written}` — `{}` is {ty}, not a bool: test presence with `when {} is none … else … end`",
                    p.value, p.value
                ),
            ),
            Ty::List(_) => self.err(
                "MZ0712",
                p.span,
                format!(
                    "`{written}` — `{}` is {ty}, not a bool: test emptiness with `when {} is none … else … end`",
                    p.value, p.value
                ),
            ),
            other => self.err(
                "MZ0712",
                p.span,
                format!("`{written}` needs a bool, but `{}` is {other}", p.value),
            ),
        }
    }

    /// `when v in xs`: a text, a whole number or an enum, and a list of the same.
    fn in_test(&mut self, ty: &Ty, v: &Attr, of: &Ty, xs: &Attr) {
        let say = match (ty, of) {
            (Ty::Unknown, _) | (_, Ty::Unknown) => return,
            (Ty::Text | Ty::Int | Ty::Enum(_), Ty::List(t)) if **t == *ty => return,
            (Ty::Text | Ty::Int | Ty::Enum(_), Ty::List(t)) => {
                format!("`{}` is {ty}, and `{}` is a list of {t}", v.value, xs.value)
            }
            (_, Ty::List(_)) => format!(
                "`{}` is {ty} — `in` looks for a text, a whole number or an enum's variant",
                v.value
            ),
            _ => format!("`in` looks in a list, and `{}` is {of}", xs.value),
        };
        self.err(
            "MZ0712",
            xs.span,
            format!("`when {} in {}` — {say}", v.value, xs.value),
        );
    }

    /// Whether `v`, after an `is`, is a value of the type on its left: a literal, or the name of
    /// one. A name of another type, or of nothing, is left to what the caller says of it.
    fn equal_to(&mut self, ty: &Ty, v: &Attr, scope: &Scope) -> bool {
        match ty {
            Ty::Text if v.value.starts_with('"') => return !v.value.contains('{'),
            Ty::Int if is_number(&v.value) => return !v.value.contains('.'),
            Ty::Text | Ty::Int | Ty::Enum(_) if !is_literal(&v.value) => {}
            _ => return false,
        }
        let before = self.diags.len();
        let other = self.path(&v.value, &v.segments, v.span, scope);
        let same = other == *ty;
        if !same {
            self.diags.truncate(before);
        }
        same
    }

    /// `when p is v`. Returns whether this is an option's `is none`, which narrows `p` in
    /// the `else` branch.
    fn is_test(&mut self, el: &Element, ty: &Ty, p: &Attr, v: &Attr, scope: &Scope) -> bool {
        let whole = Span {
            start_line: p.span.start_line,
            start_col: p.span.start_col,
            end_line: v.span.end_line,
            end_col: v.span.end_col,
        };
        match ty {
            Ty::Unknown => false,
            Ty::Text | Ty::Int if self.equal_to(ty, v, scope) => false,
            Ty::Enum(e) => {
                if v.value == "none" {
                    self.err(
                        "MZ0712",
                        v.span,
                        format!("`{}` is a `{e}`, which is never none", p.value),
                    );
                    return false;
                }
                let Some(decl) = self.find_enum(e) else {
                    return false;
                };
                let decl = decl.clone();
                if !decl.variants.iter().any(|x| x.name == v.value) && !self.equal_to(ty, v, scope)
                {
                    let fix = nearest(&v.value, decl.variants.iter().map(|x| x.name.as_str()));
                    let say = format!(
                        "`when {} is {}` — `{}` is not a variant of `{e}`: {}",
                        p.value,
                        clip(&v.value),
                        clip(&v.value),
                        list_names(decl.variants.iter().map(|x| x.name.as_str()))
                    );
                    self.unknown("MZ0708", v.span, say, fix.map(|(to, c)| (v.span, to, c)));
                }
                false
            }
            Ty::Option(_) | Ty::List(_) | Ty::Content => {
                if v.value == "none" {
                    return matches!(ty, Ty::Option(_));
                }
                if v.value == "some" && matches!(ty, Ty::Option(_)) && el.else_children.is_some() {
                    // With an `else` already there, the repair swaps the two branches: not
                    // one span, so no fix — only what to write.
                    self.err(
                        "MZ0712",
                        whole,
                        format!(
                            "`when {} is some` — Mzizi has no `some`: write `when {} is none`, and swap this branch with the `else`",
                            p.value, p.value
                        ),
                    );
                    return false;
                }
                if v.value == "some" && matches!(ty, Ty::Option(_)) {
                    // What `avatar.mz` wrote. The repair is mechanical: the presence branch
                    // becomes the `else` of an absence test with an empty first branch.
                    let indent = " ".repeat(el.span.start_col.saturating_sub(1) as usize);
                    let from = Span {
                        start_line: el.span.start_line,
                        start_col: el.span.start_col,
                        end_line: whole.end_line,
                        end_col: whole.end_col,
                    };
                    self.err_fix(
                        "MZ0712",
                        whole,
                        format!(
                            "`when {} is some` — Mzizi has no `some`: write `when {} is none`, `nothing`, `else`, then this branch",
                            p.value, p.value
                        ),
                        (
                            from,
                            format!("when {} is none\n{indent}  nothing\n{indent}else", p.value),
                            Confidence::Exact,
                        ),
                    );
                    return false;
                }
                self.err(
                    "MZ0712",
                    v.span,
                    format!(
                        "`{}` is {ty}, so the only test is `when {} is none`",
                        p.value, p.value
                    ),
                );
                false
            }
            Ty::Bool if v.value == "true" || v.value == "false" => {
                let fixed = if v.value == "true" {
                    p.value.clone()
                } else {
                    format!("not {}", p.value)
                };
                self.err_fix(
                    "MZ0712",
                    whole,
                    format!(
                        "`when {} is {}` — a bool is tested one way: `when {fixed}`",
                        p.value, v.value
                    ),
                    (whole, fixed, Confidence::Exact),
                );
                false
            }
            other if v.value == "none" || v.value == "some" => {
                self.err(
                    "MZ0712",
                    v.span,
                    format!(
                        "`when {} is {}` — `{}` is {other}, which is never absent; declare it `option({other})` if it can be",
                        p.value, v.value, p.value
                    ),
                );
                false
            }
            other => {
                self.err(
                    "MZ0712",
                    v.span,
                    format!(
                        "`when {} is {}` — `is` tests an enum, a text or a whole number against a value of its type, or `none`, and `{}` is {other}",
                        p.value,
                        clip(&v.value),
                        p.value
                    ),
                );
                false
            }
        }
    }

    /// `for each <name> in <list>` with its `key` (RFC-0008 §3).
    fn for_each(&mut self, el: &Element, scope: &Scope) {
        let (Some(each), Some(source)) = (
            el.attrs.first().filter(|a| a.name == "each"),
            el.attrs.get(1).filter(|a| a.name == "in"),
        ) else {
            self.err(
                "MZ0713",
                el.span,
                "a `for` line is `for each <name> in <list>`".to_string(),
            );
            return;
        };
        let binding = each.value.clone();
        let mut ok = true;
        if each.segments.len() != 1 || binding.contains('.') {
            self.err(
                "MZ0713",
                each.span,
                format!(
                    "`for each {}` binds one plain name, e.g. `for each entry in entries`",
                    clip(&binding)
                ),
            );
            ok = false;
        } else if scope.bindings.iter().any(|(n, _)| *n == binding)
            || self.props.contains_key(&binding)
            || self.c.fns.contains(&binding)
        {
            self.err(
                "MZ0713",
                each.span,
                format!("`for each {binding}` reuses a name already in scope — pick another, so `{binding}` means one thing"),
            );
            // Still bind it, so its uses inside the block are not a second diagnostic.
        }

        let source_ty = if is_literal(&source.value) {
            Ty::Text
        } else {
            self.path(&source.value, &source.segments, source.span, scope)
        };
        let elem = match &source_ty {
            Ty::List(t) => (**t).clone(),
            Ty::Unknown => Ty::Unknown,
            Ty::Option(_) => {
                self.unnarrowed(&source.value, &source_ty, source.span);
                Ty::Unknown
            }
            other => {
                self.err(
                    "MZ0711",
                    source.span,
                    format!(
                        "`for each {binding} in {}` — `{}` is {other}, and `for each` iterates a list",
                        clip(&source.value),
                        clip(&source.value)
                    ),
                );
                Ty::Unknown
            }
        };

        let mut inner = scope.clone();
        if ok {
            inner.bindings.push((binding.clone(), elem.clone()));
        }
        // `at i`: where it stands in the list, from 0.
        let place = el.attrs.get(2).filter(|a| a.name == "at");
        if let Some(place) = place {
            let name = &place.value;
            if !is_ident(name)
                || self.names_in_scope(&inner).iter().any(|n| n == name)
                || self.c.fns.contains(name)
            {
                self.err(
                    "MZ0713",
                    place.span,
                    format!("`at {}` names the place of each item, with a name that nothing here has yet", clip(name)),
                );
            } else {
                inner.bindings.push((name.clone(), Ty::Int));
            }
        }

        let mut keys = Vec::new();
        for attr in el.attrs.iter().skip(2) {
            match attr.name.as_str() {
                "key" => keys.push(attr),
                "at" if place.is_some_and(|p| p.span == attr.span) => {}
                _ => self.err(
                    "MZ0713",
                    attr.span,
                    format!(
                        "`{} = {}` is inside a `for each`, which holds its `key` and elements only",
                        attr.name,
                        clip(&attr.value)
                    ),
                ),
            }
        }
        match keys.as_slice() {
            [] => {
                let say = format!(
                    "`for each {binding}` needs `key = {binding}…` on its first line, so each item keeps its identity"
                );
                if elem.is_scalar() && elem != Ty::Unknown {
                    let indent = " ".repeat(el.span.start_col.saturating_sub(1) as usize + 2);
                    self.err_fix(
                        "MZ0713",
                        el.span,
                        say,
                        (
                            Span::single(el.span.start_line + 1, 1, 0),
                            format!("{indent}key = {binding}\n"),
                            Confidence::Guess,
                        ),
                    );
                } else {
                    self.err("MZ0713", el.span, say);
                }
            }
            [key, rest @ ..] => {
                for extra in rest {
                    self.err(
                        "MZ0713",
                        extra.span,
                        format!(
                            "`for each {binding}` already has a key — one `key` per `for each`"
                        ),
                    );
                }
                // Content has no name of its own, so its place is its key.
                let by_place = elem == Ty::Content && place.is_some_and(|p| p.value == key.value);
                if !by_place {
                    self.key(key, &binding, &inner);
                }
            }
        }

        for worked in &el.lets {
            let name = &worked.name;
            if self.names_in_scope(&inner).iter().any(|n| n == name) {
                self.err(
                    "MZ0713",
                    worked.span,
                    format!("`let {name}` reuses a name already in scope — pick another, so `{name}` means one thing"),
                );
            }
            let ty = match worked.content() {
                Some(one) => {
                    self.one_content(worked, one, &inner);
                    Ty::Content
                }
                None => self.held("let", worked),
            };
            inner.bindings.push((name.clone(), ty));
        }
        for child in &el.children {
            self.element(child, &inner);
        }
    }

    /// `let extra: content = more[i]`, where `more` is a list of the app's own contents and `i` a
    /// whole number: what the app gave for this item, and nothing where it gave none.
    fn one_content(&mut self, worked: &Worked, one: Option<(&str, &str)>, scope: &Scope) {
        let whole = |name: &str| {
            let bound = scope.bindings.iter().rev().find(|(n, _)| n == name);
            bound.map(|(_, ty)| ty).or_else(|| self.props.get(name)) == Some(&Ty::Int)
        };
        let contents = Ty::List(Box::new(Ty::Content));
        if one.is_some_and(|(list, at)| self.props.get(list) == Some(&contents) && whole(at)) {
            return;
        }
        self.err(
            "MZ0719",
            worked.span,
            format!("`let {}: content` is one of a list of the app's own contents, by its place — write `let {}: content = more[i]`, where `more` is a `list(content)` prop and `i` an int", worked.name, worked.name),
        );
    }

    fn key(&mut self, key: &Attr, binding: &str, scope: &Scope) {
        let v = key.value.as_str();
        if let Some(inner) = v
            .strip_prefix("\"{")
            .and_then(|s| s.strip_suffix("}\""))
            .filter(|s| !s.contains('{') && !s.contains('}'))
        {
            self.err_fix(
                "MZ0713",
                key.span,
                format!("`key = {v}` — a key is written as a path, not a string: `key = {inner}`"),
                (key.span, inner.to_string(), Confidence::Exact),
            );
            return;
        }
        if is_literal(v) {
            self.err(
                "MZ0713",
                key.span,
                format!(
                    "`key = {}` is the same for every item — use a path from `{binding}`",
                    clip(v)
                ),
            );
            return;
        }
        if v.split('.').next() != Some(binding) {
            self.err(
                "MZ0713",
                key.span,
                format!(
                    "`key = {}` does not use `{binding}`, so every item gets the same key",
                    clip(v)
                ),
            );
            return;
        }
        let ty = self.path(v, &key.segments, key.span, scope);
        self.fits(&ty, Use::Key, v, key.span);
    }

    // -----------------------------------------------------------------------------------
    // What answers a person (RFC-0017 §11)
    // -----------------------------------------------------------------------------------

    /// What a `fn` takes, or `None` when it takes nothing.
    fn takes(&mut self, name: &str) -> Option<Ty> {
        let c = self.c;
        let handler = c.handlers.iter().find(|h| h.name == name)?;
        let (_, _, ty) = handler.param.as_ref()?;
        let before = self.diags.len();
        let ty = self.ty_of(ty, TyCtx::Prop);
        self.diags.truncate(before);
        Some(ty)
    }

    /// What each `fn` takes is a type.
    fn handlers(&mut self) {
        for h in &self.c.handlers {
            if let Some((_, _, written)) = &h.param {
                self.ty_of(written, TyCtx::Prop);
            }
        }
    }

    /// `tap = next`: whether this element has what the `fn` takes.
    fn wired(&mut self, el: &Element, attr: &Attr) {
        let wire = attr.name.as_str();
        if !self.c.fns.contains(&attr.value) {
            return;
        }
        let (name, takes) = (&attr.value, self.takes(&attr.value));
        if wire == "failed" && el.tag != "picture" {
            self.err(
                "MZ0719",
                attr.span,
                format!("`failed = {name}` — only a `picture` is fetched on its own, and can fail to come: put it on the picture"),
            );
            return;
        }
        let say = match (wire, &takes) {
            (_, Some(Ty::Unknown)) => return,
            ("swipe", Some(Ty::Int)) => return,
            (_, Some(ty)) if !matches!(ty, Ty::Text | Ty::Int | Ty::Enum(_)) => format!(
                "`{wire} = {name}` — a control holds text, so the `fn` it is wired to takes `text`, an `int`, or one of an enum's names, and `fn {name}` takes `{ty}`: only another `fn` can call it"
            ),
            ("ready", None) => return,
            ("ready", _) => format!(
                "`ready = {name}` — what the page does once its script is there holds nothing, so `fn {name}` takes nothing"
            ),
            ("swipe", _) => format!(
                "`swipe = {name}` — a swipe says how far it went, in pixels to the right, so write `fn {name}(by: int)`"
            ),
            ("submit", Some(_)) => format!(
                "`submit = {name}` — a form holds no one value, so `fn {name}` takes nothing: each of its controls gives its own as it changes"
            ),
            ("tap" | "failed", Some(_)) if !el.attrs.iter().any(|a| a.name == "value") => format!(
                "`{wire} = {name}` — `fn {name}` takes what this holds, and it holds nothing: give it a `value = …`"
            ),
            _ => return,
        };
        self.err("MZ0719", attr.span, say);
    }

    /// An `attrs` prop that no element places would leave out all that an app adds, unsaid.
    fn placed(&mut self, view: &[Element]) {
        fn names(el: &Element, name: &str) -> bool {
            el.attrs.iter().any(|a| a.value == name)
                || (el.children.iter().chain(el.else_children.iter().flatten()))
                    .any(|inner| names(inner, name))
        }
        for p in &self.c.props {
            let name = &p.name;
            if p.ty == "attrs" && !view.iter().any(|el| names(el, name)) {
                self.err(
                    "MZ0720",
                    p.span,
                    format!("no element places `{name}`, so what an app adds would go nowhere — write `{name}` alone on a line in the element it is for"),
                );
            }
        }
    }

    /// What can change, and what a page cannot change.
    fn live(&mut self, view: &[Element]) {
        let c = self.c;
        let imported = self.imported;
        let live = crate::live::Live::of(c, imported);
        let roots: Vec<&Element> = view.iter().filter(|el| el.tag != "nothing").collect();
        if !c.states.is_empty() {
            let one = matches!(roots.as_slice(), [el] if !matches!(el.tag.as_str(), "when" | "for") && !imported.parts.contains_key(&el.tag));
            if let Some(el) = roots.iter().find(|_| !one) {
                self.err(
                    "MZ0719",
                    el.span,
                    format!("`{}` has a `state`, so its view is one element with everything inside it, and no `when`, `for each` or other component around it", c.name),
                );
                return;
            }
        }
        for el in &roots {
            self.changes(el, &live);
            let inside = el.children.iter().chain(el.else_children.iter().flatten());
            for inner in inside {
                self.outermost(inner);
            }
        }
        let reshaped = roots.iter().any(|el| live.reshapes(el));
        let content = c
            .props
            .iter()
            .find(|p| p.ty == "content" || p.ty == "list(content)");
        if let (true, Some(content)) = (reshaped, content) {
            self.err(
                "MZ0719",
                content.span,
                format!("`{}` is the app's own content, which is not in the page a second time, and a `when`, `for each` or component in this view changes with a `state` — draw both and set `hidden` on the one that is not shown", content.name),
            );
        }
    }

    /// `swipe` and `ready` are the whole component's, so they stand on its first element.
    fn outermost(&mut self, el: &Element) {
        for attr in &el.attrs {
            let word = attr.name.as_str();
            if matches!(word, "swipe" | "ready") && !self.imported.parts.contains_key(&el.tag) {
                self.err(
                    "MZ0719",
                    attr.span,
                    format!("`{word} = {}` is for the whole of `{}` — put it on the first element of the view", attr.value, self.c.name),
                );
            }
        }
        for inner in el.children.iter().chain(el.else_children.iter().flatten()) {
            self.outermost(inner);
        }
    }

    /// The parts of a view that change, each checked for what the page can do about it.
    fn changes(&mut self, el: &Element, live: &crate::live::Live) {
        let part = self.imported.parts.get(&el.tag);
        if let Some(part) = part.filter(|p| p.component.is_live()) {
            let name = &part.component.name;
            self.err(
                "MZ0719",
                el.span,
                format!("`{name}` answers a person by itself, and only the app knows where its rules are — take it as a `content` prop, which the app fills with it, or give `{name}` no `state` and no `fn`, and its events to `{}`", self.c.name),
            );
        }
        let text = el.attrs.iter().find(|a| a.name == "text");
        if let Some(text) = text.filter(|a| !el.children.is_empty() && live.attr(a)) {
            self.err(
                "MZ0719",
                text.span,
                format!("this text changes, and setting it takes away what else is in `{}` — put the text in an element of its own, such as a `mark`", el.tag),
            );
        }
        let inner = live.inside(el);
        for child in el.children.iter().chain(el.else_children.iter().flatten()) {
            self.changes(child, &inner);
        }
    }

    // -----------------------------------------------------------------------------------
    // `emit`
    // -----------------------------------------------------------------------------------

    fn emits(&mut self) {
        for e in &self.c.emits {
            let written = match &e.arg {
                Some((arg, _)) => format!("emit {}({arg})", e.target),
                None => format!("emit {}", e.target),
            };
            let payload = match self.props.get(&e.target) {
                Some(Ty::Event(payload)) => payload.clone(),
                Some(Ty::Unknown) => continue,
                Some(other) => {
                    let other = other.clone();
                    self.err(
                        "MZ0715",
                        e.target_span,
                        format!("`{written}` — `{}` is {other}, not an event", e.target),
                    );
                    continue;
                }
                None => {
                    let events: Vec<String> = self
                        .props
                        .iter()
                        .filter(|(_, t)| matches!(t, Ty::Event(_)))
                        .map(|(n, _)| n.clone())
                        .collect();
                    let fix = nearest(&e.target, events.iter().map(String::as_str));
                    let say = match &fix {
                        Some((to, _)) => format!(
                            "`{written}` — `{}` is not an event prop; nearest is `{to}`",
                            e.target
                        ),
                        None => format!(
                            "`{written}` — `{}` is not an event prop of this component",
                            e.target
                        ),
                    };
                    self.unknown(
                        "MZ0715",
                        e.target_span,
                        say,
                        fix.map(|(to, c)| (e.target_span, to, c)),
                    );
                    continue;
                }
            };
            // An expression, or a name the `fn` gives a value itself, is the module's to check.
            let given = e
                .arg
                .as_ref()
                .map(|(arg, _)| arg.split('.').next().unwrap_or(arg));
            if payload.is_some()
                && (e.worked_out || given.is_some_and(|name| self.own_name(&e.in_fn, name)))
            {
                continue;
            }
            match (payload, &e.arg) {
                (None, None) if e.worked_out => self.err(
                    "MZ0715",
                    e.target_span,
                    format!(
                        "`emit {}(…)` — `{}` is event(none) and carries no value",
                        e.target, e.target
                    ),
                ),
                (None, None) => {}
                (None, Some((_, span))) => {
                    let whole = Span {
                        start_line: e.target_span.end_line,
                        start_col: e.target_span.end_col,
                        end_line: span.end_line,
                        end_col: span.end_col + 1,
                    };
                    self.err_fix(
                        "MZ0715",
                        *span,
                        format!(
                            "`{written}` — `{}` is event(none) and carries no value",
                            e.target
                        ),
                        (whole, String::new(), Confidence::Exact),
                    );
                }
                (Some(t), None) => self.err(
                    "MZ0715",
                    e.target_span,
                    format!(
                        "`{written}` — `{}` is event({t}), so it needs a value: `emit {}(<{t}>)`",
                        e.target, e.target
                    ),
                ),
                (Some(t), Some((arg, span))) => self.payload(&written, &t, &t, arg, *span),
            }
        }
    }

    /// Whether `name` is what a `fn` takes or one its body binds.
    fn own_name(&self, in_fn: &str, name: &str) -> bool {
        (self.c.handlers.iter())
            .filter(|h| h.name == in_fn)
            .any(|h| {
                h.param.as_ref().is_some_and(|(p, _, _)| p == name)
                    || h.lines.iter().any(|l| {
                        let words: Vec<&str> = l.text.split_whitespace().take(3).collect();
                        matches!(words.as_slice(), ["let" | "var", bound, ..] if bound.trim_end_matches(':') == name)
                            || matches!(words.as_slice(), ["for", "each", bound] if *bound == name)
                            || matches!(words.as_slice(), ["case", "ok" | "error", bound] if *bound == name)
                    })
            })
    }

    /// Check an `emit` argument against the event's payload type `want`; `carries` is the
    /// payload type as declared, for the message. An `option(T)` payload takes `none` or
    /// any value of type `T`, wrapped implicitly (RFC-0008 §4.2).
    fn payload(&mut self, written: &str, carries: &Ty, want: &Ty, arg: &str, span: Span) {
        if let Ty::Option(inner) = want {
            if arg == "none" {
                return;
            }
            // An `option(T)` value as is — a prop or a dotted path. Resolved quietly: if it
            // is not an option, the check against `T` below reports what is wrong.
            if !is_literal(arg) {
                let before = self.diags.len();
                let got = self.path(arg, &[span], span, &Scope::default());
                self.diags.truncate(before);
                if got == *want {
                    return;
                }
            }
            return self.payload(written, carries, inner, arg, span);
        }
        let got = if arg.starts_with('"') {
            Ty::Text
        } else if arg.parse::<i64>().is_ok() {
            Ty::Int
        } else if arg == "true" || arg == "false" {
            Ty::Bool
        } else if let Ty::Enum(e) = want
            && self
                .find_enum(e)
                .is_some_and(|d| d.variants.iter().any(|v| v.name == arg))
        {
            return;
        } else if let Some(t) = self.props.get(arg) {
            t.clone()
        } else if let Ty::Enum(e) = want {
            // RFC-0001 §4.2's own example: a misspelt variant, fixed from that enum alone.
            let Some(decl) = self.find_enum(e) else {
                return;
            };
            let fix = nearest(arg, decl.variants.iter().map(|v| v.name.as_str()));
            let say = match &fix {
                Some((to, _)) => {
                    format!("`{written}` — `{arg}` is not a variant of `{e}`; nearest is `{to}`")
                }
                None => format!(
                    "`{written}` — `{arg}` is not a variant of `{e}`: {}",
                    list_names(decl.variants.iter().map(|v| v.name.as_str()))
                ),
            };
            self.unknown("MZ0708", span, say, fix.map(|(to, c)| (span, to, c)));
            return;
        } else {
            let scope = Scope::default();
            self.path(arg, &[span], span, &scope)
        };
        if got != *want && got != Ty::Unknown && *want != Ty::Unknown {
            self.err(
                "MZ0715",
                span,
                format!(
                    "`{written}` — the event carries {carries}, but `{}` is {got}",
                    clip(arg)
                ),
            );
        }
    }
}

/// Narrow `ty` if `path` is narrowed in `scope`.
fn narrow(ty: Ty, path: &str, scope: &Scope) -> Ty {
    match ty {
        Ty::Option(inner) if scope.narrowed.iter().any(|p| p == path) => *inner,
        other => other,
    }
}

fn is_ident(s: &str) -> bool {
    s.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The props that are what an app adds.
fn c_extras(c: &Component) -> impl Iterator<Item = &PropDecl> {
    c.props.iter().filter(|p| p.ty == "attrs")
}

fn is_literal(v: &str) -> bool {
    v.is_empty()
        || v.starts_with('"')
        || is_number(v)
        || matches!(v, "true" | "false" | "none" | "nothing")
}

/// Whether `v` is a number as written: digits, a sign, one point.
pub(crate) fn is_number(v: &str) -> bool {
    v.starts_with(|c: char| c.is_ascii_digit() || c == '-') && v.parse::<f64>().is_ok()
}

/// The path an attribute condition tests for absence: `hint` in `hint is none`.
pub(crate) fn absence_test(words: &[Attr]) -> Option<&str> {
    match words {
        [path, none] if path.name.is_empty() && none.name == "is" && none.value == "none" => {
            Some(&path.value)
        }
        _ => None,
    }
}

/// Quote long source briefly, so `say` stays inside RFC-0001 §4.2's 200-character budget.
fn clip(s: &str) -> String {
    if s.chars().count() <= 48 {
        s.to_string()
    } else {
        let head: String = s.chars().take(45).collect();
        format!("{head}…")
    }
}

/// A short list of names for a `say`: at most six, then a count.
fn list_names<'b>(names: impl Iterator<Item = &'b str>) -> String {
    let all: Vec<&str> = names.collect();
    if all.is_empty() {
        return "it has none".to_string();
    }
    let shown: Vec<String> = all.iter().take(6).map(|n| format!("`{n}`")).collect();
    if all.len() > 6 {
        format!("{} and {} more", shown.join(", "), all.len() - 6)
    } else {
        shown.join(", ")
    }
}

/// The nearest candidate to `word`, and how far to trust it (RFC-0008 §5.2).
///
/// Distance is optimal-string-alignment edit distance, so a transposition (`lable`) costs
/// one. A candidate that `word` is a prefix of (`sync` → `syncing`) counts as one edit,
/// because a truncated name is the commonest shape of this mistake. Within reach means at
/// most two edits and at most half the word's length. `Exact` when one candidate is
/// strictly nearest; `Guess` on a tie.
pub fn nearest<'b>(
    word: &str,
    candidates: impl IntoIterator<Item = &'b str>,
) -> Option<(String, Confidence)> {
    let len = word.chars().count();
    let mut scored: Vec<(usize, &str)> = candidates
        .into_iter()
        .filter(|c| *c != word)
        .map(|c| {
            let d = if len >= 3 && c.starts_with(word) {
                1
            } else {
                osa_distance(word, c)
            };
            (d, c)
        })
        .filter(|(d, _)| *d <= 2 && *d * 2 <= len.max(2))
        .collect();
    scored.sort();
    scored.dedup();
    let (best, name) = *scored.first()?;
    let tied = scored.iter().filter(|(d, _)| *d == best).count();
    let confidence = if tied == 1 {
        Confidence::Exact
    } else {
        Confidence::Guess
    };
    Some((name.to_string(), confidence))
}

fn osa_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transposition_is_one_edit() {
        assert_eq!(osa_distance("lable", "label"), 1);
        assert_eq!(osa_distance("versoin", "version"), 1);
    }

    #[test]
    fn a_unique_nearest_name_is_exact_and_a_tie_is_a_guess() {
        assert_eq!(
            nearest("lable", ["label", "title"]),
            Some(("label".to_string(), Confidence::Exact))
        );
        assert_eq!(
            nearest("cat", ["bat", "hat"]).map(|(_, c)| c),
            Some(Confidence::Guess)
        );
    }

    #[test]
    fn a_truncated_name_reaches_its_full_form() {
        // RFC-0001 §4.2's worked example: `sync` → `syncing`.
        assert_eq!(
            nearest("sync", ["online", "syncing", "cached", "offline"]),
            Some(("syncing".to_string(), Confidence::Exact))
        );
    }

    #[test]
    fn nothing_close_means_no_fix() {
        assert_eq!(nearest("flarp", ["bool", "int", "text"]), None);
    }
}
