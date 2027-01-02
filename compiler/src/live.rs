//! What in a component's view changes while it is on a page (RFC-0017 §11).
//!
//! A component remembers its `state`s, and a `let` that reads one changes with it. Every
//! attribute and text that reads either is **bound**: the page's script sets it again after
//! each tap, and nothing else is touched. A `when`, a `for each` or a part that reads one
//! changes what elements there are, so what is inside the component is drawn again when it
//! comes out different.
//!
//! The checker and the lowering ask the same questions here, so what checks is what lowers.

use std::collections::BTreeSet;

use crate::ast::{Attr, CodeLine, Component, Element};
use crate::diagnostic::Diagnostic;
use crate::render::{Part, condition, parts, unquote};
use crate::resolve::Imported;
use crate::run::component::Refusal;

/// The attributes that say what answers a person, each with the event it is in a page.
pub const WIRES: &[(&str, &str)] = &[
    ("tap", "click"),
    ("change", "change"),
    ("input", "input"),
    ("submit", "submit"),
    ("swipe", "swipe"),
    ("ready", "ready"),
    ("failed", "error"),
];

/// The event of a wire attribute, when `name` is one.
pub fn wire(name: &str) -> Option<&'static str> {
    WIRES.iter().find(|(n, _)| *n == name).map(|(_, e)| *e)
}

/// The names read in a piece of a program: each word that does not follow a `.`. A word in a
/// text literal counts, because `"{front}"` reads `front`; one that only happens to be written
/// there costs a binding and nothing else.
pub fn words(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = None;
    let mut before = ' ';
    for (i, c) in code.char_indices().chain([(code.len(), ' ')]) {
        let part = c.is_ascii_alphanumeric() || c == '_';
        match from {
            None if part => from = Some((i, before)),
            Some((start, led)) if !part => {
                let word = &code[start..i];
                if led != '.' && !word.starts_with(|c: char| c.is_ascii_digit()) {
                    out.push(word);
                }
                from = None;
            }
            _ => {}
        }
        before = c;
    }
    out
}

/// Whether any of `lines` reads one of `names`.
pub fn reads(lines: &[CodeLine], names: &BTreeSet<String>) -> bool {
    (lines.iter()).any(|l| words(code_of(&l.text)).iter().any(|w| names.contains(*w)))
}

/// A line of a program without the note after it.
fn code_of(line: &str) -> &str {
    if line.trim_start().starts_with("##") {
        ""
    } else {
        line
    }
}

/// The names whose value changes: each state, and each `let` that reads one.
pub fn live_names(c: &Component) -> BTreeSet<String> {
    let mut live: BTreeSet<String> = c.states.iter().map(|s| s.name.clone()).collect();
    for worked in &c.lets {
        if reads(&worked.lines, &live) {
            live.insert(worked.name.clone());
        }
    }
    live
}

/// The view of a component, asked what changes in it.
#[derive(Clone, Debug)]
pub struct Live<'a> {
    names: BTreeSet<String>,
    imported: &'a Imported,
}

impl<'a> Live<'a> {
    /// The component's own names.
    pub fn of(c: &Component, imported: &'a Imported) -> Self {
        Self {
            names: live_names(c),
            imported,
        }
    }

    fn path(&self, value: &str) -> bool {
        let head = value.split('.').next().unwrap_or(value);
        self.names.contains(head)
    }

    fn value(&self, value: &str) -> bool {
        if !value.starts_with('"') {
            return self.path(value);
        }
        parts(unquote(value))
            .into_iter()
            .flatten()
            .any(|p| match p {
                Part::Text(_) => false,
                Part::Body(body) => words(body).iter().any(|w| self.names.contains(*w)),
            })
    }

    /// Whether an attribute's value can change: it, a later one, or a condition among them.
    pub fn attr(&self, attr: &Attr) -> bool {
        std::iter::once(attr).chain(&attr.otherwise).any(|link| {
            self.value(&link.value)
                || (link.guard.iter().flatten()).any(|word| self.path(&word.value))
        })
    }

    /// Whether what a `when`, a `for each` or a part draws can change.
    pub fn shape(&self, el: &Element) -> bool {
        match el.tag.as_str() {
            "when" => condition(el).iter().any(|a| self.path(&a.value)),
            "for" => el.attrs.get(1).is_some_and(|a| self.path(&a.value)),
            word if self.imported.parts.contains_key(word) => {
                el.attrs.iter().any(|a| self.attr(a))
                    || el.children.iter().any(|child| self.within(child))
            }
            _ => false,
        }
    }

    /// Whether anything at all in an element can change.
    pub fn within(&self, el: &Element) -> bool {
        if self.shape(el) {
            return true;
        }
        if matches!(el.tag.as_str(), "when" | "for") {
            let inner = self.inside(el);
            return self.children(el).any(|child| inner.within(child));
        }
        el.attrs.iter().any(|a| self.attr(a)) || el.children.iter().any(|c| self.within(c))
    }

    /// Whether the elements there are can change, in `el` or under it.
    pub fn reshapes(&self, el: &Element) -> bool {
        self.shape(el) || {
            let inner = self.inside(el);
            self.children(el).any(|child| inner.reshapes(child))
        }
    }

    fn children<'e>(&self, el: &'e Element) -> impl Iterator<Item = &'e Element> + use<'e> {
        (el.children.iter()).chain(el.else_children.iter().flatten())
    }

    /// The same questions inside `el`: what a `for each` names changes when its list does.
    #[must_use]
    pub fn inside(&self, el: &Element) -> Self {
        let mut inner = self.clone();
        if el.tag == "for"
            && let (Some(each), Some(list)) = (el.attrs.first(), el.attrs.get(1))
        {
            if self.path(&list.value) {
                inner.names.insert(each.value.clone());
            } else {
                inner.names.remove(&each.value);
            }
            for worked in &el.lets {
                if reads(&worked.lines, &inner.names) {
                    inner.names.insert(worked.name.clone());
                } else {
                    inner.names.remove(&worked.name);
                }
            }
        }
        inner
    }
}

/// What stops a component with code from becoming a module, as a check says it: nothing else
/// has checked that code.
pub(crate) fn unchecked(refused: &Refusal, file: &str) -> Diagnostic {
    Diagnostic::error("MZ0719", file, refused.span, refused.say.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_after_a_point_is_not_a_name() {
        assert_eq!(
            words("(front + 1) % cards.length() is \"{at} of\""),
            ["front", "cards", "is", "at", "of"]
        );
    }

    #[test]
    fn a_let_changes_with_the_state_it_reads() {
        let src = "component c\n  prop n: int\n  state at: int = 0\n  let twice: int = at * 2\n  let more: int = twice + n\n  let still: int = n + 1\n  view\n    row\n      slot = \"c\"\n    end\n  end\nend component c\n";
        let (c, _) = crate::parse::parse(src, "c.mz");
        let live = live_names(&c.expect("parses"));
        assert_eq!(
            live.iter().map(String::as_str).collect::<Vec<_>>(),
            ["at", "more", "twice"]
        );
    }
}
