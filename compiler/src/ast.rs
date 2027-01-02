//! The AST. Deliberately shallow: the prototype's job is to prove the grammar and the
//! diagnostic loop, not to lower anything yet (lowering waits on the IR — RFC-0002 §2.1).

use crate::contract::Contract;
use crate::diagnostic::Span;

/// A whole `.mz` file: exactly one component (RFC-0001 §7.4 — one component, one file).
#[derive(Debug, PartialEq)]
pub struct Component {
    /// The component's name, `snake_case`.
    pub name: String,
    /// Where the name appears, for diagnostics that point at identity.
    pub name_span: Span,
    /// Doc lines (`##`), in order.
    pub docs: Vec<String>,
    /// Modules this component imports, in order, each with where its name is written. Only a
    /// module's types are read: a component draws what a module worked out.
    pub imports: Vec<(String, Span)>,
    /// Declared capabilities (`use net`), in order.
    pub uses: Vec<String>,
    /// Enum declarations.
    pub enums: Vec<EnumDecl>,
    /// Record declarations (RFC-0008 §2).
    pub records: Vec<RecordDecl>,
    /// Prop declarations.
    pub props: Vec<PropDecl>,
    /// The view tree, if a `view` block was present.
    pub view: Option<Vec<Element>>,
    /// Function names declared. Bodies are not modelled beyond `emit` (RFC-0008 §5).
    pub fns: Vec<String>,
    /// Every `emit` statement in every `fn` body, in source order.
    pub emits: Vec<Emit>,
    /// What the component remembers while it is on a page (RFC-0017 §11), in order.
    pub states: Vec<Worked>,
    /// What it works out from its props and its state (RFC-0017 §11), in order.
    pub lets: Vec<Worked>,
    /// The `fn`s with their bodies as written, in order: what answers a tap.
    pub handlers: Vec<Handler>,
    /// Names declared by lines that failed to parse. The resolver treats them as known
    /// with an unknown type, so one broken `prop` line is one diagnostic rather than one
    /// per use of the prop (RFC-0001 §4.1).
    pub broken: Vec<String>,
    /// The `contract` block, when one was present — its absence is a warning
    /// (RFC-0001 §1.6).
    ///
    /// The body used to be parsed and thrown away behind a `has_contract: bool`, which
    /// made the charter's defect metric unmeasurable: a presence flag cannot tell you
    /// whether the behaviour a component promises is the behaviour it has. Retaining the
    /// assertions is what `mz contract` evaluates (RFC-0006).
    pub contract: Option<Contract>,
}

impl Component {
    /// Whether a `contract` block was present at all.
    pub fn has_contract(&self) -> bool {
        self.contract.is_some()
    }

    /// Whether it answers a person: it remembers something, or has a `fn`. What draws one
    /// draws it at its start, and [`crate::run::component`] writes a step for it.
    pub fn is_live(&self) -> bool {
        !self.states.is_empty() || !self.fns.is_empty()
    }

    /// Whether it holds code that only a module's check reads: a value worked out, or a `fn`
    /// that does more than `emit`.
    pub fn has_code(&self) -> bool {
        !self.states.is_empty()
            || !self.lets.is_empty()
            || (self.handlers.iter()).any(|h| h.param.is_some() || !h.only_emits)
            || self.view.iter().flatten().any(Element::works_out)
    }
}

/// `state front: int = 0` or `let shown: text = "{front}"`: a name, its type, and the value as
/// written, which is an expression of a program (RFC-0013 §3) that may take several lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Worked {
    /// The name.
    pub name: String,
    /// Where the name is.
    pub span: Span,
    /// Its type, which is always written.
    pub ty: TypeExpr,
    /// The value as written, from the line of the name to its last.
    pub lines: Vec<CodeLine>,
}

impl Worked {
    /// `let extra: content = more[i]`: the list and the place, of a `let` that is one of an app's
    /// own contents and no value of a program. `None` inside when it is written another way.
    pub fn content(&self) -> Option<Option<(&str, &str)>> {
        if self.ty != "content" {
            return None;
        }
        let [line] = self.lines.as_slice() else {
            return Some(None);
        };
        let word = |w: &str| {
            !w.starts_with(|c: char| c.is_ascii_digit())
                && !w.is_empty()
                && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        let value = line.text.split_once('=').map_or("", |(_, v)| v.trim());
        let one = (value.strip_suffix(']')).and_then(|v| v.split_once('['));
        Some(one.filter(|(list, at)| word(list) && word(at)))
    }
}

/// A `fn` of a component: what a tap, a typed value or a swipe does.
#[derive(Clone, Debug, PartialEq)]
pub struct Handler {
    /// The name.
    pub name: String,
    /// Where the name is.
    pub span: Span,
    /// What the control holds, for a `fn` that takes it: its name, where that is, its type.
    pub param: Option<(String, Span, TypeExpr)>,
    /// The body, without the closing `end`.
    pub lines: Vec<CodeLine>,
    /// Whether the body holds nothing but `emit` lines.
    pub only_emits: bool,
}

/// A line of a program inside a component, whole, so that a column in it is a column of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeLine {
    /// Its number in the file.
    pub number: u32,
    /// The line, with its indentation.
    pub text: String,
}

/// An enum whose variants carry data columns (RFC-0001 §1.3).
#[derive(Clone, Debug, PartialEq)]
pub struct EnumDecl {
    /// Enum name.
    pub name: String,
    /// Variants in declaration order.
    pub variants: Vec<Variant>,
}

/// One enum variant and its column values.
#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    /// Variant name.
    pub name: String,
    /// Where the variant name is, for the missing-column diagnostic.
    pub span: Span,
    /// `(column, value)` pairs in declaration order.
    pub columns: Vec<(String, String)>,
}

/// A record declaration: named fields, closed with a bare `end` (RFC-0008 §2).
#[derive(Clone, Debug, PartialEq)]
pub struct RecordDecl {
    /// Record name.
    pub name: String,
    /// Where the name is.
    pub span: Span,
    /// Fields in declaration order — order is meaning, because it is the layout a
    /// serialiser and an FFI binding emit.
    pub fields: Vec<FieldDecl>,
    /// Field names declared by `field` lines whose type failed to parse. As with
    /// [`Component::broken`], the resolver treats them as known with an unknown type, so
    /// one broken line is one diagnostic, not one more per use of the field.
    pub broken: Vec<String>,
}

/// One `field <name>: <type>` line.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldDecl {
    /// Field name.
    pub name: String,
    /// Where the name is.
    pub span: Span,
    /// Declared type.
    pub ty: TypeExpr,
}

/// A type as written: a name, or a constructor applied to one argument (RFC-0008 §1).
///
/// Names are resolved by the checker, not the parser, because a name may be a built-in
/// (`text`), an enum or a record declared later in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeExpr {
    /// What was written.
    pub kind: TypeKind,
    /// Where it was written, the whole expression.
    pub span: Span,
}

/// The shape of a [`TypeExpr`].
#[derive(Clone, Debug, PartialEq)]
pub enum TypeKind {
    /// `bool`, `int`, `float`, `text`, `content`, or a declared enum or record, `geometry.point`
    /// for an imported module's — or an unknown name.
    Name(String),
    /// `none`, legal only as the payload of `event(none)`.
    Nothing,
    /// `list(T)`, `option(T)`, `event(T)` — or any other word followed by `(...)`, which
    /// the checker rejects with a precise diagnostic.
    Apply(String, Box<TypeExpr>),
}

impl std::fmt::Display for TypeExpr {
    /// The canonical spelling, independent of source whitespace. This is what the IR
    /// hashes and what `mz outline` prints.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            TypeKind::Name(name) => f.write_str(name),
            TypeKind::Nothing => f.write_str("none"),
            TypeKind::Apply(ctor, arg) => write!(f, "{ctor}({arg})"),
        }
    }
}

impl PartialEq<&str> for TypeExpr {
    /// Compare against a canonical spelling, structurally, without rendering.
    fn eq(&self, other: &&str) -> bool {
        match &self.kind {
            TypeKind::Name(name) => name == other,
            TypeKind::Nothing => *other == "none",
            TypeKind::Apply(ctor, arg) => other
                .strip_prefix(ctor.as_str())
                .and_then(|rest| rest.strip_prefix('('))
                .and_then(|rest| rest.strip_suffix(')'))
                .is_some_and(|inner| **arg == inner),
        }
    }
}

/// An `emit` statement inside a `fn` body: `emit <event>` or `emit <event>(<value>)`.
#[derive(Debug, PartialEq)]
pub struct Emit {
    /// The `fn` it appears in.
    pub in_fn: String,
    /// The event prop named.
    pub target: String,
    /// Where the event name is.
    pub target_span: Span,
    /// The payload as written, and where, when one value was given.
    pub arg: Option<(String, Span)>,
    /// Whether the payload is an expression, which is checked as a program's is.
    pub worked_out: bool,
}

/// A prop declaration: `prop name: type [= default]`.
#[derive(Clone, Debug, PartialEq)]
pub struct PropDecl {
    /// Prop name.
    pub name: String,
    /// Where the name is.
    pub span: Span,
    /// Declared type.
    pub ty: TypeExpr,
    /// Whether a default was supplied.
    pub has_default: bool,
    /// The default value as written, when there is one. Part of the interface: a caller
    /// needs to know what happens when the prop is omitted.
    pub default: Option<String>,
    /// From the `=` through the end of the default, for fixes that delete or rewrite it.
    pub default_span: Option<Span>,
    /// What an `attrs` prop takes, as written after `allow`: `"id"`, `"aria-*"`. Empty where it
    /// is not written, which is [`crate::extra::USUAL`].
    pub allow: Vec<(String, Span)>,
}

/// The name of the [`Attr`] that stands for the line that places an `attrs` prop: its value is
/// the prop's name. No attribute has this name, so nothing else reads it as one.
pub const EXTRA: &str = "*";

/// A view element: a word, its attributes, and its children.
#[derive(Debug, PartialEq)]
pub struct Element {
    /// Element word (`strip`, `button`, `text`, `when`, …).
    pub tag: String,
    /// Where the tag is.
    pub span: Span,
    /// Attributes, and the condition words of a `when` / `for` line, in source order.
    pub attrs: Vec<Attr>,
    /// Nested children.
    pub children: Vec<Element>,
    /// The `else` branch of a `when`, when it has one (RFC-0008 §4).
    pub else_children: Option<Vec<Element>>,
    /// What a `for each` works out for each item: its `let` lines (RFC-0017 §11).
    pub lets: Vec<Worked>,
}

impl Element {
    /// Whether a `for each` in it, or it itself, has a `let`.
    fn works_out(&self) -> bool {
        let inside = self
            .children
            .iter()
            .chain(self.else_children.iter().flatten());
        !self.lets.is_empty() || inside.into_iter().any(Self::works_out)
    }
}

/// One attribute: `name = value`, or one word of a condition tail (`is offline`), whose
/// name is the keyword before it or empty for the leading operand.
#[derive(Clone, Debug, PartialEq)]
pub struct Attr {
    /// Attribute name, condition keyword, or empty.
    pub name: String,
    /// The value as written: a string keeps its quotes, a dotted path its dots.
    pub value: String,
    /// Where the value is.
    pub span: Span,
    /// Each dotted segment's span, for a path; empty for a literal.
    pub segments: Vec<Span>,
    /// For a view attribute written `value when <condition>`: the condition's words, as a
    /// `when` element's attributes are (RFC-0017 §6, tracker U10). `None` for an
    /// unconditional attribute, which is every attribute but those.
    pub guard: Option<Vec<Attr>>,
    /// The attribute's later alternatives, in source order: `value when <c> else <value>
    /// when <c> else <value>`. Each is an [`Attr`] with the same name; the last has no
    /// guard when the chain ends in a plain `else <value>`. Empty for an attribute with no
    /// `else`. With no final `else`, the attribute is absent when no guard holds.
    pub otherwise: Vec<Attr>,
}

impl Attr {
    /// The value in one canonical spelling, conditions included. Equal to [`Attr::value`]
    /// for an unconditional attribute, so existing hashes do not move.
    pub fn canonical_value(&self) -> String {
        fn guard_text(out: &mut String, guard: &Option<Vec<Attr>>) {
            if let Some(words) = guard {
                out.push_str(" when");
                for word in words {
                    if !word.name.is_empty() {
                        out.push(' ');
                        out.push_str(&word.name);
                    }
                    out.push(' ');
                    out.push_str(&word.value);
                }
            }
        }
        let mut out = self.value.clone();
        guard_text(&mut out, &self.guard);
        for alt in &self.otherwise {
            out.push_str(" else ");
            out.push_str(&alt.value);
            guard_text(&mut out, &alt.guard);
        }
        out
    }
}
