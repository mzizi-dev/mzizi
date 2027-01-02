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

use crate::ast::{Attr, Component, EXTRA, Element, EnumDecl, PropDecl, Worked};
use crate::live::{Live, wire};
use crate::numbers::mz_float_text;
use crate::resolve::{Imported, Part as Composed, Tables, Ty, tables, type_of};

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
    /// The attributes the caller adds, for an `attrs` prop: each name once, in the order of the
    /// names, as the lowered component has them.
    Attrs(std::collections::BTreeMap<String, String>),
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
        "heading_1" => "h1",
        "heading" => "h2",
        "heading_3" => "h3",
        "heading_4" => "h4",
        "paragraph" => "p",
        "items" => "ul",
        "steps" => "ol",
        "item" => "li",
        "article" => "article",
        "section" => "section",
        "navigation" => "nav",
        "header" => "header",
        "footer" => "footer",
        "aside" => "aside",
        "strong" => "strong",
        "emphasis" => "em",
        "figure_caption" => "figcaption",
        "details" => "details",
        "summary" => "summary",
        "dialog" => "dialog",
        "progress" => "progress",
        "output" => "output",
        "textarea" => "textarea",
        "select" => "select",
        "option" => "option",
        "option_group" => "optgroup",
        "table" => "table",
        "table_caption" => "caption",
        "table_head" => "thead",
        "table_body" => "tbody",
        "table_foot" => "tfoot",
        "table_row" => "tr",
        "table_heading" => "th",
        "table_cell" => "td",
        "time" => "time",
        "form" => "form",
        "group" => "fieldset",
        "legend" => "legend",
        "entry" => "input",
        "drawing" => "svg",
        "style" => "style",
        "drawing_title" => "title",
        "path" => "path",
        "circle" => "circle",
        "rectangle" => "rect",
        "line" => "line",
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
            | "swiped"
            | "data-swipe"
    )
}

/// An attribute a browser opens, loads or sends to. One that is not written out in the view
/// is checked with [`opens`] and left out when it does not pass.
pub fn is_address(markup: &str) -> bool {
    matches!(
        markup,
        "href" | "src" | "srcset" | "action" | "formaction" | "poster"
    )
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

/// Whether a browser opens every address in a `srcset`: `small.jpg 480w, large.jpg 1200w`. Each runs
/// to a space or the comma at its end, and what follows it, to the next comma, is its size.
pub fn opens_each(set: &str) -> bool {
    let (mut one, mut size, mut found) = (String::new(), false, false);
    for c in set.chars().chain([' ']) {
        let gap = matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}');
        if size {
            size = c != ',';
        } else if !gap {
            if !one.is_empty() || c != ',' {
                one.push(c);
            }
        } else if !one.is_empty() {
            if !opens(&one, true) {
                return false;
            }
            size = !one.ends_with(',');
            one.clear();
            found = true;
        }
    }
    found
}

/// Whether what an attribute of a `tag` holds is an address, or several, that a browser opens.
fn opens_in(markup: &str, value: &str, tag: &str) -> bool {
    match markup {
        "srcset" => opens_each(value),
        _ => opens(value, tag == "img"),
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

/// [`markup_attr`] for an attribute of a `tag`. A picture has no `value` of its own, so what it gives
/// a `fn` is beside it.
pub fn markup_on(name: &str, tag: &str) -> Option<String> {
    match (name, tag) {
        ("value", "img") => Some("data-value".to_string()),
        _ => markup_attr(name),
    }
}

/// The markup attribute name for a view attribute, or `None` when the attribute is not
/// markup (an event wire).
pub fn markup_attr(name: &str) -> Option<String> {
    Some(match name {
        n if crate::live::wire(n).is_some() => return None,
        // What moves under the finger, and the key that does what a press of this does.
        "swiped" => "data-swipe".to_string(),
        "shortcut" => "data-key".to_string(),
        "slot" => "data-slot".to_string(),
        "portal" => "data-portal".to_string(),
        "source" => "src".to_string(),
        "for_id" => "for".to_string(),
        "form_id" => "form".to_string(),
        "list_id" => "list".to_string(),
        "option_label" => "label".to_string(),
        "popover_target" => "popovertarget".to_string(),
        "popover_action" => "popovertargetaction".to_string(),
        "command_for" => "commandfor".to_string(),
        "closed_by" => "closedby".to_string(),
        "view_box" => "viewBox".to_string(),
        n if is_flag(n) => n.to_string(),
        "class" | "id" | "role" | "href" | "src" | "srcset" | "alt" | "for" | "type" | "name"
        | "value" | "placeholder" | "style" | "title" | "lang" | "dir" | "tabindex" | "width"
        | "height" | "target" | "rel" | "action" | "method" | "min" | "max" | "step"
        | "inputmode" | "autocomplete" | "pattern" | "maxlength" | "datetime" | "loading"
        | "fill" | "stroke" | "d" | "cx" | "cy" | "r" | "x" | "y" | "rx" | "ry" | "x1" | "y1"
        | "x2" | "y2" | "opacity" | "transform" | "rows" | "cols" | "colspan" | "rowspan"
        | "scope" | "minlength" | "enterkeyhint" | "spellcheck" | "autocapitalize" | "decoding"
        | "fetchpriority" | "sizes" | "download" | "hreflang" | "accept" | "popover"
        | "command" => name.to_string(),
        "stroke_width" | "stroke_linecap" | "stroke_linejoin" | "stroke_dasharray"
        | "stroke_dashoffset" | "stroke_opacity" | "fill_opacity" | "fill_rule" | "clip_rule" => {
            name.replace('_', "-")
        }
        n if n.starts_with("aria_") => n.replace('_', "-"),
        n if n.starts_with("data_") => n.replace('_', "-"),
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

/// Whether a stylesheet stays in its `style` element and fetches nothing: no `<`, which could close
/// the element, no backslash, which can spell anything, and no `@import`, `url(…)` or other function
/// that takes an address. It is the one text written as it is (RFC-0017 §5), and one that does not
/// pass is left out whole.
pub fn stays(rules: &str) -> bool {
    let small = rules.to_ascii_lowercase();
    !FETCHES.iter().any(|word| small.contains(word))
}

/// What a stylesheet that came from somewhere else may not have.
pub const FETCHES: [&str; 7] = ["<", "\\", "@import", "url(", "src(", "image(", "image-set("];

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
                match child {
                    Node::Text(rules) if *tag == "style" => {
                        out.push_str(if stays(rules) { rules } else { "" });
                    }
                    child => write_node(out, child),
                }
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
    tree_heard(component, imported, props, Vec::new())
}

/// [`tree_with`], for a component inside another that gives the events in `heard` the names of
/// what they do. One with a state is drawn as it starts.
fn tree_heard(
    component: &Component,
    imported: &Imported,
    props: &[(&str, Value)],
    heard: Vec<(String, String)>,
) -> Result<Vec<Node>, RenderError> {
    let types = tables(component, imported);
    let mut env = Env {
        values: bind(component, imported, &types, props)?,
        c: component,
        imported,
        types,
        unread: Vec::new(),
        live: Live::of(component, imported),
        binding: !component.states.is_empty(),
        bound: 0,
        heard,
    };
    for worked in component.states.iter().chain(&component.lets) {
        let ty = (env.types.props.get(&worked.name).cloned()).unwrap_or(Ty::Unknown);
        match start(&env, worked, &ty) {
            Ok(value) => env.values.push((worked.name.clone(), ty, value)),
            Err(e) => env.unread.push((worked.name.clone(), e.to_string())),
        }
    }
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
    /// Each `state` and `let` whose program this renderer does not work out, and why.
    unread: Vec<(String, String)>,
    /// What in the view changes, where the cursor stands.
    live: Live<'a>,
    /// Whether an element says which of its attributes change, and how many have so far.
    binding: bool,
    bound: usize,
    /// What the component outside calls each event it listens to.
    heard: Vec<(String, String)>,
}

/// What a `state` or a `let` is when nobody has touched the component. This renderer reads what a
/// component usually starts with: a literal, a name, a text with values in it, whole-number
/// arithmetic and one comparison. A program that says more is the lowered component's to run.
fn start(env: &Env, worked: &Worked, ty: &Ty) -> Result<Value, RenderError> {
    let more = || {
        RenderError::Unsupported(format!(
            "`{}` is worked out by a program, which only the built component runs",
            worked.name
        ))
    };
    let [line] = worked.lines.as_slice() else {
        return Err(more());
    };
    let written = (line.text.split_once('=')).map_or("", |(_, v)| v.trim());
    let inner = match ty {
        Ty::Option(inner) if written != "none" => inner,
        ty => ty,
    };
    let path = |p: &str| !p.is_empty() && crate::viewexpr::parse(p).is_ok_and(|e| e.is_path());
    Ok(match (inner, written) {
        (_, "none") => Value::None,
        (Ty::List(_), "[]") => Value::List(Vec::new()),
        (Ty::Bool, "true" | "false") => Value::Bool(written == "true"),
        (Ty::Bool, w) if !path(w) => {
            let (subject, want) = w.split_once(" is ").ok_or_else(more)?;
            let (want, negated) = match want.strip_prefix("not ") {
                Some(want) => (want, true),
                None => (want, false),
            };
            let literal = want.starts_with('"') && want[1..].find('"') == Some(want.len() - 2)
                || crate::resolve::is_number(want);
            if !path(subject) || !(literal || path(want)) {
                return Err(more());
            }
            let word = |name: &str, value: &str| Attr {
                name: name.to_string(),
                value: value.to_string(),
                span: worked.span,
                segments: Vec::new(),
                guard: None,
                otherwise: Vec::new(),
            };
            let words = [word("", subject), word("is", want)];
            Value::Bool(holds_words(env, &words.iter().collect::<Vec<_>>())? != negated)
        }
        (Ty::Float, w) if crate::resolve::is_number(w) => {
            Value::Float(w.parse().map_err(|_| more())?)
        }
        (Ty::Int, w) if !path(w) => match crate::viewexpr::parse(w) {
            Ok(_) => Value::Int(interpolated(env, w)?.parse().map_err(|_| more())?),
            Err(_) => return Err(more()),
        },
        (Ty::Text, w) if w.starts_with('"') => {
            // One literal and nothing after it, with no escape in it.
            if w[1..].find('"') != Some(w.len() - 2) || w.contains('\\') {
                return Err(more());
            }
            let mut out = String::new();
            for part in parts(unquote(w)).ok_or_else(more)? {
                match part {
                    Part::Text(t) => out.push_str(t),
                    Part::Body(b) if crate::viewexpr::parse(b).is_ok() => {
                        out.push_str(&interpolated(env, b)?);
                    }
                    Part::Body(_) => return Err(more()),
                }
            }
            Value::Text(out)
        }
        (_, w) if path(w) => lookup(env, w)?.1,
        _ => return Err(more()),
    })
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
        Value::Attrs(_) => "attributes".to_string(),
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
        | (Ty::Content, Value::Content(_))
        | (Ty::Attrs, Value::Attrs(_)) => Ok(()),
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
            (None, None, Ty::Attrs) => Value::Attrs(Default::default()),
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
    if let Some((_, why)) = env.unread.iter().find(|(n, _)| n == head)
        && !env.values.iter().any(|(n, _, _)| n == head)
    {
        return Err(RenderError::Unsupported(why.clone()));
    }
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
        Value::Record(_) | Value::List(_) | Value::Content(_) | Value::Attrs(_) => {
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
        .filter(|a| a.name.is_empty() || matches!(a.name.as_str(), "not" | "is" | "in"))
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
        ["", "in"] => {
            let value = lookup(env, &cond[0].value)?.1;
            match lookup(env, &cond[1].value)?.1 {
                Value::List(items) => Ok(items.contains(&value)),
                _ => Err(RenderError::Unresolved(cond[1].value.clone())),
            }
        }
        ["", "is"] => {
            let (subject, want) = (cond[0], cond[1].value.as_str());
            let (mut ty, have) = lookup(env, &subject.value)?;
            while let Ty::Option(inner) = ty {
                ty = *inner;
            }
            Ok(match (have, want) {
                (Value::None, "none") => true,
                (Value::List(items), "none") => items.is_empty(),
                (Value::Content(nodes), "none") => nodes.is_empty(),
                (_, "none") | (Value::None, _) => false,
                (Value::Variant(v), w) if has_variant(env, &ty, w) => v == w,
                (Value::Text(a), w) if w.starts_with('"') => a == unquote(w),
                (Value::Int(a), w) if crate::resolve::is_number(w) => w.parse() == Ok(a),
                (have @ (Value::Text(_) | Value::Int(_) | Value::Variant(_)), w) => {
                    have == lookup(env, w)?.1
                }
                _ => false,
            })
        }
        _ => Err(RenderError::Unsupported(
            "a `when` condition this renderer does not read".to_string(),
        )),
    }
}

fn has_variant(env: &Env, ty: &Ty, name: &str) -> bool {
    let Ty::Enum(e) = ty else { return false };
    find_enum(env.c, env.imported, e).is_some_and(|e| e.variants.iter().any(|v| v.name == name))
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
            let inner = env.live.inside(el);
            let outer = std::mem::replace(&mut env.live, inner);
            let place = el.attrs.get(2).filter(|a| a.name == "at");
            for (i, item) in items.into_iter().enumerate() {
                let depth = env.values.len();
                if let Some(place) = place {
                    let i = Value::Int(i64::try_from(i).unwrap_or(i64::MAX));
                    env.values.push((place.value.clone(), Ty::Int, i));
                }
                env.values.push((each.value.clone(), (*ty).clone(), item));
                for worked in &el.lets {
                    let ty = type_of(env.c, env.imported, &worked.ty);
                    let value = match worked.content().flatten() {
                        Some((list, at)) => match (lookup(env, list)?, lookup(env, at)?) {
                            ((_, Value::List(all)), (_, Value::Int(at))) => usize::try_from(at)
                                .ok()
                                .and_then(|at| all.into_iter().nth(at))
                                .unwrap_or(Value::Content(Vec::new())),
                            _ => return Err(RenderError::Unresolved(list.to_string())),
                        },
                        None => start(env, worked, &ty)?,
                    };
                    env.values.push((worked.name.clone(), ty, value));
                }
                for child in &el.children {
                    element(env, child, out)?;
                }
                env.values.truncate(depth);
            }
            env.live = outer;
            return Ok(());
        }
        _ => {}
    }
    let bound = env.values.iter().rev().find(|(n, _, _)| *n == el.tag);
    if matches!(bound, Some((_, Ty::Content, _))) {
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
    let mut changes = Vec::new();
    for attr in el.attrs.iter().filter(|a| !a.name.is_empty()) {
        if attr.name == EXTRA {
            continue;
        }
        if let Some(event) = wire(&attr.name) {
            if let Some(action) = action(env, &attr.value) {
                attrs.push((format!("data-on-{event}"), action));
            }
            continue;
        }
        if env.binding && env.live.attr(attr) {
            let name = match attr.name.as_str() {
                "text" => "text".to_string(),
                n => markup_on(n, tag).unwrap_or_default(),
            };
            changes.push(format!("{name}:v.{}", env.bound + changes.len()));
        }
        // `text` is the element's first child.
        let name = match attr.name.as_str() {
            "text" => None,
            n => match markup_on(n, tag) {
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
        } else if !is_address(&name) || is_written_out(&attr.value) || opens_in(&name, &value, tag)
        {
            attrs.push((name, value));
        }
    }
    if let Some(extra) = el.attrs.iter().find(|a| a.name == EXTRA)
        && let (_, Value::Attrs(given)) = lookup(env, &extra.value)?
    {
        let own = written_on(el);
        let prop = env.c.props.iter().find(|p| p.name == extra.value);
        let allow = prop.map(crate::extra::allowed).unwrap_or_default();
        attrs.extend(
            given
                .into_iter()
                .filter(|(name, _)| crate::extra::takes(&allow, name) && !own.contains(name)),
        );
    }
    env.bound += changes.len();
    if !changes.is_empty() {
        attrs.push(("data-bind".to_string(), changes.join(" ")));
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

/// The names an element writes itself, whether or not each is there each time. What an app adds
/// never takes the place of one: a browser would keep the first and drop the other.
pub(crate) fn written_on(el: &Element) -> Vec<String> {
    (el.attrs.iter())
        .filter(|a| !a.name.is_empty() && a.name != EXTRA && a.name != "text")
        .filter_map(|a| markup_attr(&a.name))
        .collect()
}

/// The name of what a wire does, which the page's script gives back: a `fn`'s, an event's in a
/// component that answers by itself, and otherwise the one the component outside gave the event.
fn action(env: &Env, written: &str) -> Option<String> {
    if env.c.is_live() {
        return Some(written.to_string());
    }
    (env.heard.iter().find(|(n, _)| n == written)).map(|(_, action)| action.clone())
}

/// Another component, drawn where this one names it (RFC-0017 §3).
fn draw(env: &mut Env, el: &Element, part: &Composed) -> Result<Vec<Node>, RenderError> {
    let mut props = Vec::new();
    let mut heard = Vec::new();
    let mut extra = std::collections::BTreeMap::new();
    // It is drawn again whole when what it is given changes, so nothing in it is bound.
    let binding = std::mem::replace(&mut env.binding, false);
    for attr in &el.attrs {
        let Some((prop, ty)) = part.props.iter().find(|(p, _)| p.name == attr.name) else {
            if let Some((_, name)) = part.extra(&attr.name) {
                if let Some(attr) = chosen(env, attr)?
                    && let Some(value) = attr_value(env, attr)?
                    && !(is_flag(&name) && value == "false")
                {
                    let value = if is_flag(&name) { String::new() } else { value };
                    extra.insert(name, value);
                }
                continue;
            }
            return Err(RenderError::UnknownProp(attr.name.clone()));
        };
        if matches!(ty, Ty::Event(_)) {
            heard.extend(action(env, &attr.value).map(|a| (prop.name.clone(), a)));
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
    env.binding = binding;
    if let Some((prop, _)) = part.props.iter().find(|(_, ty)| *ty == Ty::Attrs) {
        let passed = props.iter().position(|(name, _)| *name == prop.name);
        let mut all = match passed.map(|i| props.remove(i)) {
            Some((_, Value::Attrs(all))) => all,
            _ => Default::default(),
        };
        all.extend(extra);
        props.push((&prop.name, Value::Attrs(all)));
    }
    tree_heard(&part.component, &part.imported, &props, heard)
}

/// The value an attribute gives a prop of type `ty`.
fn given(env: &Env, attr: &Attr, ty: &Ty) -> Result<Value, RenderError> {
    let v = attr.value.as_str();
    let ty = match ty {
        Ty::Option(inner) => inner,
        other => other,
    };
    Ok(match v {
        "none" | "nothing" if *ty == Ty::Attrs => Value::Attrs(Default::default()),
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
