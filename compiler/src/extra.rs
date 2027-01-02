//! The attributes an app adds to a component (RFC-0017 §4): `prop more: attrs`.
//!
//! A component that takes them says so, and says which: the usual ones, or those it names after
//! `allow`. An app cannot add a name that is not among them, so there is no way in for `onclick`
//! or `style`, and it cannot add what the page's script reads, so it cannot make a part do
//! something its author did not write. What is not taken is left out of the markup, as an address
//! a browser would run is.
//!
//! [`takes`] is the rule, and [`rule`] is the same one in Mzizi, for the lowered component.

use std::fmt::Write as _;

use crate::ast::PropDecl;
use crate::render::is_address;

/// What an `attrs` prop takes when it does not say: who the element is, what it is called, and
/// what assistive technology and scripts read.
pub const USUAL: &[&str] = &["id", "title", "lang", "dir", "aria-*", "data-*"];

/// The names the page's script reads (`mzizi-core.ts` in the registry), which only a component
/// writes.
const PAGE: &[&str] = &[
    "data-bind",
    "data-live",
    "data-key",
    "data-swipe",
    "data-clock",
];
const PAGE_STARTS: &[&str] = &["data-on-", "data-core"];

const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz0123456789-";

/// What an `attrs` prop takes.
pub fn allowed(prop: &PropDecl) -> Vec<&str> {
    if prop.allow.is_empty() {
        return USUAL.to_vec();
    }
    prop.allow.iter().map(|(name, _)| name.as_str()).collect()
}

/// Whether an app can add the attribute `name` where `allow` says what it can.
pub fn takes(allow: &[&str], name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| LETTERS.contains(c))
        && !PAGE.contains(&name)
        && !PAGE_STARTS.iter().any(|p| name.starts_with(p))
        && allow.iter().any(|a| match a.strip_suffix('*') {
            Some(start) => name.starts_with(start) && name.len() > start.len(),
            None => *a == name,
        })
}

/// What is wrong with a word after `allow`, when something is.
pub fn refused(word: &str) -> Option<String> {
    let name = word.strip_suffix('*').unwrap_or(word);
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| LETTERS.contains(c));
    if !plain || (word.ends_with('*') && !name.ends_with('-')) {
        return Some(format!(
            "`\"{word}\"` is not an attribute's name — write one as HTML does, `\"id\"`, or all that start the same way, `\"aria-*\"`"
        ));
    }
    if name.starts_with("on") || matches!(name, "style" | "srcdoc" | "class") {
        return Some(format!(
            "`{word}` is not an app's to add: it changes what the component does or how it looks — give it a prop of its own"
        ));
    }
    if is_address(name) {
        return Some(format!(
            "`{word}` is an address, which is checked before a browser opens it — take it as a prop and write `{word} = <the prop>`"
        ));
    }
    let page = PAGE.contains(&name) || PAGE_STARTS.iter().any(|p| name.starts_with(p));
    page.then(|| {
        format!("`{word}` is what the page's script reads, and only the component writes it")
    })
}

/// [`takes`] as a Mzizi function called `called`.
pub(crate) fn rule(allow: &[&str], called: &str) -> String {
    let is = |names: &[&str]| -> Vec<String> {
        names.iter().map(|n| format!("wanted is \"{n}\"")).collect()
    };
    let starts = |names: &[&str]| -> Vec<String> {
        (names.iter())
            .map(|n| format!("wanted.starts_with(\"{n}\")"))
            .collect()
    };
    let (mut whole, mut start) = (Vec::new(), Vec::new());
    for a in allow {
        match a.strip_suffix('*') {
            Some(s) => start.push(s),
            None => whole.push(*a),
        }
    }
    let yes = [is(&whole), starts(&start)].concat().join(" or ");
    let no = [starts(PAGE_STARTS), is(PAGE)].concat().join(" or ");
    let mut out = String::new();
    let _ = write!(
        out,
        "## Whether an app can add the attribute: one this component takes, and none that the page's script reads.\nfn {called}(wanted: text): bool\n  for each letter in wanted.chars()\n    when not \"{LETTERS}\".contains(letter)\n      return false\n    end\n  end\n  when {no}\n    return false\n  end\n  return {yes}\nend fn {called}"
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_adds_the_usual_ones_and_nothing_that_runs() {
        for yes in ["id", "aria-label", "data-testid", "dir"] {
            assert!(takes(USUAL, yes), "{yes}");
        }
        for no in [
            "",
            "onclick",
            "style",
            "class",
            "href",
            "aria-",
            "ID",
            "data-on-click",
            "data-core-props",
            "data-bind",
            "data-x y",
            "data-x=\"1",
        ] {
            assert!(!takes(USUAL, no), "{no}");
        }
        assert!(takes(&["name"], "name") && !takes(&["name"], "id"));
    }

    #[test]
    fn allow_names_attributes_and_not_ways_to_run_something() {
        assert_eq!(refused("id"), None);
        assert_eq!(refused("aria-*"), None);
        for no in [
            "*",
            "ar*",
            "onclick",
            "on*",
            "on-*",
            "style",
            "href",
            "data-bind",
            "data-on-*",
            "Id",
        ] {
            assert!(refused(no).is_some(), "{no}");
        }
    }
}
