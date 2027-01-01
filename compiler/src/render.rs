//! Rendering a component's view to markup ([RFC-0017](../../design/RFC-0017-render.md)).
//!
//! A component's `view` is already a tree of elements in the AST. This module evaluates that
//! tree against a set of prop values and produces two things: the **element tree as a value**
//! ([`Node`]) and its **serialisation** to a markup string with escaping ([`to_html`]).
//!
//! What this is, and is not (tracker row U1, `LANGUAGE-TRACKER.md`):
//!
//! - It is a library function, exercised by `compiler/tests/render.rs` and by the contract
//!   evaluator's render-backed clauses (RFC-0017 §7). There is no `mz` command for it and no
//!   Workers, browser or WebAssembly target here.
//! - It renders the view grammar: elements, attributes, `text`, interpolation, `when` and
//!   `else`, `for each`, and a `content` prop where the view places it. Event wires (`tap`,
//!   `change`) are not markup and are left out. Composing another component, pass-through
//!   attributes and raw output are each a later gap (U2, U3, U5) and report an error rather
//!   than rendering something wrong.
//! - A component also lowers to a Rust library that writes the same markup
//!   ([`crate::run::component`], RFC-0017 §10). The two share this module's tables, and
//!   `compiler/tests/component_lowering.rs` holds them to the same output.
//! - Escaping is total: every text node and every attribute value is escaped when it is
//!   serialised, and there is no way to write unescaped output. An address a browser would
//!   run rather than open (`javascript:`) is left out ([`opens`]).

use std::fmt;

use crate::ast::{Attr, Component, Element, EnumDecl, PropDecl};
use crate::numbers::mz_float_text;
use crate::resolve::{Imported, Part as Composed, Tables, Ty, tables};

/// One node of an element tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// An element: a tag, its attributes in source order, and its children.
    Element {
        /// The markup tag, from [`tag_for`].
        tag: &'static str,
        /// `(name, value)` pairs, in the order the view wrote them. Values are unescaped
        /// here; [`to_html`] escapes them.
        attrs: Vec<(String, String)>,
        /// Child nodes: the element's `text` first, then its child elements.
        children: Vec<Node>,
    },
    /// A run of text. Unescaped here; [`to_html`] escapes it.
    Text(String),
}

/// A prop value supplied to [`render`], typed.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A `bool`.
    Bool(bool),
    /// An `int`.
    Int(i64),
    /// A `float`.
    Float(f64),
    /// A `text`.
    Text(String),
    /// An enum variant, by name.
    Variant(String),
    /// An `option(T)` that is absent.
    None,
    /// A record this component declares, by its fields' names.
    Record(Vec<(String, Value)>),
    /// A `list(T)`.
    List(Vec<Value>),
    /// What the caller drew, for a `content` prop.
    Content(Vec<Node>),
}

/// Why a component could not be rendered. Every case is a refusal: a render that cannot be
/// right does not produce markup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// A supplied prop the component does not declare.
    UnknownProp(String),
    /// A prop with no default that was not supplied.
    MissingProp(String),
    /// A supplied value of the wrong type.
    WrongType {
        /// The prop.
        prop: String,
        /// The declared type, as written.
        expected: String,
        /// What was supplied.
        got: String,
    },
    /// A variant the prop's enum does not have.
    UnknownVariant {
        /// The prop.
        prop: String,
        /// The variant supplied.
        variant: String,
    },
    /// An element word with no markup tag in [`tag_for`]'s table. Another component's name
    /// lands here too, until composition is rendered (tracker U2).
    UnknownElement(String),
    /// A form the static renderer does not cover yet; the message names the tracker row.
    Unsupported(String),
    /// Integer arithmetic in an interpolation failed: division by zero, overflow, or a name
    /// that is not an int.
    Arithmetic(String),
    /// A name in the view that does not resolve to a value. The checker reports these; this
    /// is the renderer refusing a tree it was handed unchecked.
    Unresolved(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownProp(p) => write!(f, "the component has no prop `{p}`"),
            Self::MissingProp(p) => write!(f, "prop `{p}` has no default and was not supplied"),
            Self::WrongType {
                prop,
                expected,
                got,
            } => write!(f, "prop `{prop}` is {expected}, but {got} was supplied"),
            Self::UnknownVariant { prop, variant } => {
                write!(f, "`{variant}` is not a variant of prop `{prop}`'s enum")
            }
            Self::UnknownElement(w) => write!(f, "element word `{w}` has no markup tag"),
            Self::Unsupported(what) => write!(f, "{what}"),
            Self::Arithmetic(what) => write!(f, "arithmetic failed in {what}"),
            Self::Unresolved(n) => write!(f, "`{n}` does not resolve to a value"),
        }
    }
}

impl std::error::Error for RenderError {}

/// The markup tag for a view element word, or `None` for a word the table does not know.
///
/// The view vocabulary is semantic (`strip`, `notice`, `rule`), not markup. This table is the
/// one place the two meet. It is closed: a word that is not here is
/// [`RenderError::UnknownElement`], never a guessed `div`.
pub fn tag_for(word: &str) -> Option<&'static str> {
    Some(match word {
        "strip" | "notice" | "row" | "surface" | "rule" | "field" | "feed" => "div",
        "mark" | "busy" | "dot" | "chip" | "version" => "span",
        "caption" => "label",
        "figure" => "figure",
        "picture" => "img",
        "button" | "control" => "button",
        "link" => "a",
        "heading" => "h2",
        "heading_3" => "h3",
        "heading_4" => "h4",
        "paragraph" => "p",
        "items" => "ul",
        "steps" => "ol",
        "item" => "li",
        "article" => "article",
        "section" => "section",
        "time" => "time",
        "form" => "form",
        "group" => "fieldset",
        "legend" => "legend",
        "entry" => "input",
        "drawing" => "svg",
        "path" => "path",
        _ => return None,
    })
}

/// Tags that have no closing tag and no children.
pub fn is_void(tag: &str) -> bool {
    matches!(tag, "img" | "input" | "br" | "hr")
}

/// An attribute that is there or not, and has no value of its own. It takes a `bool`: `true`
/// writes it empty (`disabled=""`) and `false` leaves it out.
pub fn is_flag(name: &str) -> bool {
    matches!(
        name,
        "disabled"
            | "checked"
            | "required"
            | "hidden"
            | "readonly"
            | "multiple"
            | "selected"
            | "open"
            | "autofocus"
            | "novalidate"
            | "inert"
    )
}

/// An attribute a browser opens, loads or sends to. One that is not written out in the view
/// is checked with [`opens`] and left out when it does not pass.
pub fn is_address(markup: &str) -> bool {
    matches!(markup, "href" | "src" | "action" | "formaction" | "poster")
}

/// Whether `address` is one a browser opens: no scheme, or `http`, `https`, `mailto` or `tel`,
/// with a host and no `user@` in a web address, and no space or control character. A `picture`
/// may also hold its own image (`data:image/…`). Anything else, `javascript:` above all, is
/// not. The lowered component has the same rule in Mzizi (`run/component.rs`).
pub fn opens(address: &str, picture: bool) -> bool {
    if address.is_empty() || address.chars().any(|c| c <= ' ' || c == '\u{7f}') {
        return false;
    }
    let end = address
        .find([':', '/', '\\', '?', '#'])
        .unwrap_or(address.len());
    let (before, rest) = address.split_at(end);
    let slash = |c: Option<char>| matches!(c, Some('/' | '\\'));
    if !rest.starts_with(':') {
        let mut two = rest.chars();
        return !(slash(two.next()) && slash(two.next())) || names_a_host(rest);
    }
    match before.to_ascii_lowercase().as_str() {
        "http" | "https" => names_a_host(&rest[1..]),
        "mailto" | "tel" => true,
        "data" => picture && rest.starts_with(":image/"),
        _ => false,
    }
}

/// `//host…`, either way the slashes lean, with no `user@` before the host.
fn names_a_host(rest: &str) -> bool {
    let after = rest.trim_start_matches(['/', '\\']);
    let host = after
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    rest.len() - after.len() == 2 && !host.is_empty() && !host.contains('@')
}

/// The markup attribute name for a view attribute, or `None` when the attribute is not
/// markup (an event wire).
pub fn markup_attr(name: &str) -> Option<String> {
    Some(match name {
        "tap" | "change" => return None,
        "slot" => "data-slot".to_string(),
        "portal" => "data-portal".to_string(),
        "source" => "src".to_string(),
        "for_id" => "for".to_string(),
        "view_box" => "viewBox".to_string(),
        n if is_flag(n) => n.to_string(),
        "class" | "id" | "role" | "href" | "src" | "alt" | "for" | "type" | "name" | "value"
        | "placeholder" | "style" | "title" | "lang" | "dir" | "tabindex" | "width" | "height"
        | "target" | "rel" | "action" | "method" | "min" | "max" | "step" | "inputmode"
        | "autocomplete" | "pattern" | "maxlength" | "datetime" | "loading" | "fill" | "stroke"
        | "d" => name.to_string(),
        "stroke_width" | "stroke_linecap" | "stroke_linejoin" => name.replace('_', "-"),
        n if n.starts_with("aria_") => n.replace('_', "-"),
        n => format!("data-{}", n.replace('_', "-")),
    })
}

/// Escape `value` for text and double-quoted attribute values: `&`, `<`, `>`, `"` and `'`
/// become decimal references; everything else, including non-ASCII, is written unchanged.
/// The same five, in the same form, as the registry's `html` module.
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&#38;"),
            '<' => out.push_str("&#60;"),
            '>' => out.push_str("&#62;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Serialise a node list to markup. Attributes are written in order, double-quoted, and
/// every text node and attribute value is escaped.
pub fn to_html(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        write_node(&mut out, node);
    }
    out
}

fn write_node(out: &mut String, node: &Node) {
    match node {
        Node::Text(t) => out.push_str(&escape(t)),
        Node::Element {
            tag,
            attrs,
            children,
        } => {
            out.push('<');
            out.push_str(tag);
            for (name, value) in attrs {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                out.push_str(&escape(value));
                out.push('"');
            }
            out.push('>');
            if is_void(tag) {
                return;
            }
            for child in children {
                write_node(out, child);
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
    }
}

/// Render a component's view with the given prop values to markup.
///
/// Props not supplied take their declared default. See [`tree`] for the element tree.
pub fn render(component: &Component, props: &[(&str, Value)]) -> Result<String, RenderError> {
    Ok(to_html(&tree(component, props)?))
}

/// Evaluate a component's view with the given prop values to an element tree.
pub fn tree(component: &Component, props: &[(&str, Value)]) -> Result<Vec<Node>, RenderError> {
    tree_with(component, &Imported::default(), props)
}

/// [`tree`], for a component with imports: an element that is an imported component is that
/// component, drawn with the attributes as its props.
pub fn tree_with(
    component: &Component,
    imported: &Imported,
    props: &[(&str, Value)],
) -> Result<Vec<Node>, RenderError> {
    let types = tables(component, imported);
    let mut env = Env {
        values: bind(component, imported, &types, props)?,
        c: component,
        imported,
        types,
    };
    let mut out = Vec::new();
    for el in component.view.as_deref().unwrap_or(&[]) {
        element(&mut env, el, &mut out)?;
    }
    Ok(out)
}

/// What the view's names mean: each prop and each `for each` binding, innermost last, with
/// its type and value.
struct Env<'a> {
    c: &'a Component,
    imported: &'a Imported,
    types: Tables,
    values: Vec<(String, Ty, Value)>,
}

fn describe(v: &Value) -> String {
    match v {
        Value::Bool(b) => format!("the bool `{b}`"),
        Value::Int(i) => format!("the int `{i}`"),
        Value::Float(x) => format!("the float `{}`", mz_float_text(*x)),
        Value::Text(t) => format!("the text \"{t}\""),
        Value::Variant(n) => format!("the variant `{n}`"),
        Value::None => "none".to_string(),
        Value::Record(_) => "a record".to_string(),
        Value::List(_) => "a list".to_string(),
        Value::Content(_) => "content".to_string(),
    }
}

fn find_enum<'a>(c: &'a Component, imported: &'a Imported, name: &str) -> Option<&'a EnumDecl> {
    (c.enums.iter().chain(&imported.enums)).find(|e| e.name == name)
}

/// Check one supplied value against a declared type.
fn check_value(
    c: &Component,
    imported: &Imported,
    types: &Tables,
    prop: &PropDecl,
    ty: &Ty,
    v: &Value,
) -> Result<(), RenderError> {
    let wrong = || RenderError::WrongType {
        prop: prop.name.clone(),
        expected: prop.ty.to_string(),
        got: describe(v),
    };
    match (ty, v) {
        (Ty::Option(_), Value::None) => Ok(()),
        (Ty::Option(inner), _) => check_value(c, imported, types, prop, inner, v),
        (Ty::Bool, Value::Bool(_))
        | (Ty::Int, Value::Int(_))
        | (Ty::Float, Value::Float(_))
        | (Ty::Text, Value::Text(_))
        | (Ty::Content, Value::Content(_)) => Ok(()),
        (Ty::List(inner), Value::List(items)) => items
            .iter()
            .try_for_each(|item| check_value(c, imported, types, prop, inner, item)),
        (Ty::Record(name), Value::Record(given)) => {
            let fields = types.records.get(name).ok_or_else(wrong)?;
            if given.len() != fields.len() {
                return Err(wrong());
            }
            fields.iter().try_for_each(|(field, ty)| {
                let (_, v) = given.iter().find(|(n, _)| n == field).ok_or_else(wrong)?;
                check_value(c, imported, types, prop, ty, v)
            })
        }
        (Ty::Enum(name), Value::Variant(variant)) => match find_enum(c, imported, name) {
            Some(decl) if decl.variants.iter().any(|x| &x.name == variant) => Ok(()),
            _ => Err(RenderError::UnknownVariant {
                prop: prop.name.clone(),
                variant: variant.clone(),
            }),
        },
        (Ty::Event(_) | Ty::Fn | Ty::Other(_) | Ty::Unknown, _) => {
            Err(RenderError::Unsupported(format!(
                "prop `{}` has type {}, which the static renderer cannot take a value for",
                prop.name, prop.ty
            )))
        }
        _ => Err(wrong()),
    }
}

/// Parse a default as written into a value of the declared type.
fn parse_default(prop: &PropDecl, ty: &Ty, written: &str) -> Result<Value, RenderError> {
    let unsupported = || {
        RenderError::Unsupported(format!(
            "prop `{}` has a default the static renderer cannot read: `{written}`",
            prop.name
        ))
    };
    Ok(match ty {
        Ty::Option(_) if written == "none" => Value::None,
        Ty::Option(inner) => return parse_default(prop, inner, written),
        Ty::Bool => Value::Bool(written.parse().map_err(|_| unsupported())?),
        Ty::Int => Value::Int(written.parse().map_err(|_| unsupported())?),
        Ty::Float => Value::Float(written.parse().map_err(|_| unsupported())?),
        Ty::Text if written.starts_with('"') => Value::Text(unquote(written).to_string()),
        Ty::Enum(_) => Value::Variant(written.to_string()),
        _ => return Err(unsupported()),
    })
}

fn bind(
    c: &Component,
    imported: &Imported,
    types: &Tables,
    supplied: &[(&str, Value)],
) -> Result<Vec<(String, Ty, Value)>, RenderError> {
    for (name, _) in supplied {
        if !c.props.iter().any(|p| p.name == *name) {
            return Err(RenderError::UnknownProp((*name).to_string()));
        }
    }
    let mut env = Vec::new();
    for prop in &c.props {
        let ty = types.props.get(&prop.name).cloned().unwrap_or(Ty::Unknown);
        let given = supplied.iter().find(|(n, _)| *n == prop.name);
        // An event prop is not a value: it has no entry, and nothing may be supplied for it.
        if matches!(ty, Ty::Event(_)) {
            if given.is_some() {
                return Err(RenderError::Unsupported(format!(
                    "prop `{}` is an event; handlers are not rendered (tracker U4)",
                    prop.name
                )));
            }
            continue;
        }
        let value = match (given, &prop.default, &ty) {
            (Some((_, v)), _, _) => v.clone(),
            (None, Some(written), _) => parse_default(prop, &ty, written)?,
            (None, None, Ty::Option(_)) => Value::None,
            (None, None, Ty::List(_)) => Value::List(Vec::new()),
            (None, None, Ty::Content) => Value::Content(Vec::new()),
            (None, None, _) => return Err(RenderError::MissingProp(prop.name.clone())),
        };
        check_value(c, imported, types, prop, &ty, &value)?;
        env.push((prop.name.clone(), ty, value));
    }
    Ok(env)
}

/// A dotted path's type and value: a prop or binding, then record fields and enum columns. A
/// variant named in the view (`button_variant.ghost`) is a path too.
fn lookup(env: &Env, path: &str) -> Result<(Ty, Value), RenderError> {
    let unresolved = || RenderError::Unresolved(path.to_string());
    let segments: Vec<&str> = path.split('.').collect();
    let head = segments[0];
    let (mut ty, mut value, mut next) = if let Some((_, ty, v)) =
        env.values.iter().rev().find(|(n, _, _)| n == head)
    {
        (ty.clone(), v.clone(), 1)
    } else if let (Some(e), Some(variant)) = (find_enum(env.c, env.imported, head), segments.get(1))
    {
        let variant = Value::Variant((*variant).to_string());
        (Ty::Enum(e.name.clone()), variant, 2)
    } else if let Some(e) = env.imported.enum_at(&segments) {
        let variant = Value::Variant(segments[2].to_string());
        (Ty::Enum(e.name.clone()), variant, 3)
    } else if let Some(e) = env
        .c
        .enums
        .iter()
        .find(|e| e.variants.iter().any(|v| v.name == head))
    {
        (
            Ty::Enum(e.name.clone()),
            Value::Variant(head.to_string()),
            1,
        )
    } else {
        return Err(unresolved());
    };
    while next < segments.len() {
        let member = segments[next];
        while let Ty::Option(inner) = ty {
            ty = *inner;
        }
        (ty, value) = match (&ty, &value) {
            (_, Value::None) => return Ok((ty, Value::None)),
            (Ty::Record(name), Value::Record(fields)) => {
                let declared = env.types.records.get(name).ok_or_else(unresolved)?;
                let (_, ty) = declared
                    .iter()
                    .find(|(n, _)| n == member)
                    .ok_or_else(unresolved)?;
                let (_, v) = fields
                    .iter()
                    .find(|(n, _)| n == member)
                    .ok_or_else(unresolved)?;
                (ty.clone(), v.clone())
            }
            (Ty::Enum(name), Value::Variant(variant)) => {
                let ty = env
                    .types
                    .columns
                    .get(&(name.clone(), member.to_string()))
                    .ok_or_else(unresolved)?;
                let written = find_enum(env.c, env.imported, name)
                    .and_then(|d| d.variants.iter().find(|v| &v.name == variant))
                    .and_then(|v| v.columns.iter().find(|(n, _)| n == member))
                    .map(|(_, written)| written.as_str())
                    .ok_or_else(unresolved)?;
                let v = match ty {
                    Ty::Int => Value::Int(written.parse().map_err(|_| unresolved())?),
                    Ty::Bool => Value::Bool(written == "true"),
                    Ty::Enum(_) => Value::Variant(written.to_string()),
                    _ => Value::Text(unquote(written).to_string()),
                };
                (ty.clone(), v)
            }
            _ => return Err(unresolved()),
        };
        next += 1;
    }
    Ok((ty, value))
}

/// A resolved path's value as text, or `None` for an absent option.
fn path_text(env: &Env, path: &str) -> Result<Option<String>, RenderError> {
    Ok(Some(match lookup(env, path)?.1 {
        Value::None => return Ok(None),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(x) => mz_float_text(x),
        Value::Text(t) => t,
        Value::Variant(v) => v,
        Value::Record(_) | Value::List(_) | Value::Content(_) => {
            return Err(RenderError::Unresolved(path.to_string()));
        }
    }))
}

/// A string as written, without its quotes.
pub(crate) fn unquote(written: &str) -> &str {
    written
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(written)
}

/// One `{…}` body: a plain path, or integer arithmetic (RFC-0017 §6).
fn interpolated(env: &Env, body: &str) -> Result<String, RenderError> {
    let expr = crate::viewexpr::parse(body)
        .map_err(|e| RenderError::Unresolved(format!("{{{body}}}: {}", e.say)))?;
    if expr.is_path() {
        return path_text(env, body)?
            .ok_or_else(|| RenderError::Unresolved(format!("{body} (absent)")));
    }
    let get = |path: &str| -> Result<i64, String> {
        match lookup(env, path) {
            Ok((_, Value::Int(i))) => Ok(i),
            Ok((_, Value::None)) => Err(format!("`{path}` is absent")),
            Ok(_) => Err(format!("`{path}` is not an int")),
            Err(e) => Err(e.to_string()),
        }
    };
    expr.eval(&get)
        .map(|n| n.to_string())
        .map_err(|e| RenderError::Arithmetic(format!("{{{body}}}: {e:?}")))
}

/// One part of a string attribute: text as written, or the body of a `{…}`.
pub(crate) enum Part<'a> {
    Text(&'a str),
    Body(&'a str),
}

/// A string's parts, or `None` when a `{` is never closed.
pub(crate) fn parts(inner: &str) -> Option<Vec<Part<'_>>> {
    let mut out = Vec::new();
    let mut rest = inner;
    while let Some(open) = rest.find('{') {
        out.push(Part::Text(&rest[..open]));
        let close = open + rest[open..].find('}')?;
        out.push(Part::Body(&rest[open + 1..close]));
        rest = &rest[close + 1..];
    }
    out.push(Part::Text(rest));
    Some(out)
}

/// An attribute's value, interpolated, or `None` when it is an absent option.
fn attr_value(env: &Env, attr: &Attr) -> Result<Option<String>, RenderError> {
    let v = attr.value.as_str();
    if v.starts_with('"') {
        let mut out = String::new();
        for part in parts(unquote(v)).ok_or_else(|| RenderError::Unresolved(v.to_string()))? {
            match part {
                Part::Text(t) => out.push_str(t),
                Part::Body(b) => out.push_str(&interpolated(env, b)?),
            }
        }
        return Ok(Some(out));
    }
    if crate::resolve::is_number(v) || matches!(v, "true" | "false") {
        return Ok(Some(v.to_string()));
    }
    if v == "none" || v == "nothing" {
        return Ok(None);
    }
    path_text(env, v)
}

/// Whether a `when` element's condition holds.
fn holds(env: &Env, el: &Element) -> Result<bool, RenderError> {
    holds_words(env, &condition(el))
}

/// A `when` element's condition words, without attributes misplaced in it.
pub(crate) fn condition(el: &Element) -> Vec<&Attr> {
    el.attrs
        .iter()
        .filter(|a| a.name.is_empty() || matches!(a.name.as_str(), "not" | "is"))
        .collect()
}

/// Whether a condition holds, from its words: `<name>`, `not <name>`, `<name> is <v>`.
fn holds_words(env: &Env, cond: &[&Attr]) -> Result<bool, RenderError> {
    let shape: Vec<&str> = cond.iter().map(|a| a.name.as_str()).collect();
    match shape.as_slice() {
        [""] | ["not"] => {
            let negated = shape[0] == "not";
            match lookup(env, &cond[0].value)?.1 {
                Value::Bool(b) => Ok(b != negated),
                _ => Err(RenderError::Unsupported(format!(
                    "`when {}` tests something that is not a bool",
                    cond[0].value
                ))),
            }
        }
        ["", "is"] => {
            let (subject, want) = (cond[0], cond[1].value.as_str());
            Ok(match (lookup(env, &subject.value)?.1, want) {
                (Value::None, "none") => true,
                (Value::List(items), "none") => items.is_empty(),
                (Value::Content(nodes), "none") => nodes.is_empty(),
                (Value::Variant(v), w) => v == w,
                _ => false,
            })
        }
        _ => Err(RenderError::Unsupported(
            "a `when` condition this renderer does not read".to_string(),
        )),
    }
}

/// The alternative of a conditional attribute that applies, or `None` when no guard holds
/// and there is no plain `else` (RFC-0017 §6).
fn chosen<'a>(env: &Env, attr: &'a Attr) -> Result<Option<&'a Attr>, RenderError> {
    for link in std::iter::once(attr).chain(&attr.otherwise) {
        let Some(words) = &link.guard else {
            return Ok(Some(link));
        };
        if holds_words(env, &words.iter().collect::<Vec<_>>())? {
            return Ok(Some(link));
        }
    }
    Ok(None)
}

fn element(env: &mut Env, el: &Element, out: &mut Vec<Node>) -> Result<(), RenderError> {
    match el.tag.as_str() {
        "nothing" => return Ok(()),
        "when" => {
            let branch = if holds(env, el)? {
                Some(el.children.as_slice())
            } else {
                el.else_children.as_deref()
            };
            for child in branch.unwrap_or(&[]) {
                element(env, child, out)?;
            }
            return Ok(());
        }
        "for" => {
            let (Some(each), Some(source)) = (el.attrs.first(), el.attrs.get(1)) else {
                return Err(RenderError::Unsupported("a `for` with no list".to_string()));
            };
            let (Ty::List(ty), Value::List(items)) = lookup(env, &source.value)? else {
                return Err(RenderError::Unresolved(source.value.clone()));
            };
            for item in items {
                env.values.push((each.value.clone(), (*ty).clone(), item));
                for child in &el.children {
                    element(env, child, out)?;
                }
                env.values.pop();
            }
            return Ok(());
        }
        _ => {}
    }
    if env.types.props.get(&el.tag) == Some(&Ty::Content) {
        if let (_, Value::Content(nodes)) = lookup(env, &el.tag)? {
            out.extend(nodes);
        }
        return Ok(());
    }
    let word = el.tag.as_str();
    if let Some(part) = env.imported.parts.get(word) {
        out.extend(draw(env, el, part)?);
        return Ok(());
    }
    let tag = tag_for(word).ok_or_else(|| RenderError::UnknownElement(word.to_string()))?;
    let mut attrs = Vec::new();
    let mut children = Vec::new();
    for attr in el.attrs.iter().filter(|a| !a.name.is_empty()) {
        // `text` is the element's first child; an event wire is not markup.
        let name = match attr.name.as_str() {
            "text" => None,
            n => match markup_attr(n) {
                Some(name) => Some(name),
                None => continue,
            },
        };
        let Some(attr) = chosen(env, attr)? else {
            continue;
        };
        let Some(value) = attr_value(env, attr)? else {
            continue;
        };
        let Some(name) = name else {
            children.push(Node::Text(value));
            continue;
        };
        if is_flag(&name) {
            if value == "true" {
                attrs.push((name, String::new()));
            }
        } else if !is_address(&name) || is_written_out(&attr.value) || opens(&value, tag == "img") {
            attrs.push((name, value));
        }
    }
    if is_void(tag) && !(el.children.is_empty() && children.is_empty()) {
        return Err(RenderError::Unsupported(format!(
            "`{word}` is a `{tag}`, which cannot have children"
        )));
    }
    for child in &el.children {
        element(env, child, &mut children)?;
    }
    out.push(Node::Element {
        tag,
        attrs,
        children,
    });
    Ok(())
}

/// Another component, drawn where this one names it (RFC-0017 §3).
fn draw(env: &mut Env, el: &Element, part: &Composed) -> Result<Vec<Node>, RenderError> {
    let mut props = Vec::new();
    for attr in &el.attrs {
        let Some((prop, ty)) = part.props.iter().find(|(p, _)| p.name == attr.name) else {
            return Err(RenderError::UnknownProp(attr.name.clone()));
        };
        // A wired event is not markup.
        if matches!(ty, Ty::Event(_)) {
            continue;
        }
        if let Some(attr) = chosen(env, attr)? {
            props.push((prop.name.as_str(), given(env, attr, ty)?));
        }
    }
    let slots = part.slots();
    let filled: Vec<(&str, &[Element])> = match slots.as_slice() {
        _ if el.children.is_empty() => Vec::new(),
        [only] => vec![(only, &el.children)],
        _ => (el.children.iter())
            .filter(|c| c.tag != "nothing")
            .map(|c| (c.tag.as_str(), c.children.as_slice()))
            .collect(),
    };
    for (slot, children) in filled {
        let mut nodes = Vec::new();
        for child in children {
            element(env, child, &mut nodes)?;
        }
        props.push((slot, Value::Content(nodes)));
    }
    tree_with(&part.component, &part.imported, &props)
}

/// The value an attribute gives a prop of type `ty`.
fn given(env: &Env, attr: &Attr, ty: &Ty) -> Result<Value, RenderError> {
    let v = attr.value.as_str();
    let ty = match ty {
        Ty::Option(inner) => inner,
        other => other,
    };
    Ok(match v {
        "none" | "nothing" if *ty == Ty::Content => Value::Content(Vec::new()),
        "none" | "nothing" => Value::None,
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ if v.starts_with('"') => Value::Text(attr_value(env, attr)?.unwrap_or_default()),
        _ if crate::resolve::is_number(v) => {
            let unread = || RenderError::Unresolved(v.to_string());
            if *ty == Ty::Float {
                Value::Float(v.parse().map_err(|_| unread())?)
            } else {
                Value::Int(v.parse().map_err(|_| unread())?)
            }
        }
        _ => lookup(env, v)?.1,
    })
}

/// Whether a value is a string with nothing worked out in it, so the component's author wrote
/// all of it.
pub(crate) fn is_written_out(value: &str) -> bool {
    value.starts_with('"') && !value.contains('{')
}
