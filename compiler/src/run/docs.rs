//! What an author wrote above a declaration, kept in the library it lowers to (RFC-0014 §6.7).
//!
//! A `##` line above a `public` declaration, a field or a component's prop is a `///` line above
//! the Rust one, so an app's editor shows it. Every such item has its place in the source before it
//! (`// @mz toggle.mz:24:8`), and what stands above that place is what it says.

/// The generated file with the notes of `source` above its public items. What a component has and
/// its author did not write, such as `Props`, says what it is.
pub(super) fn documented(rust: &str, source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let out: Vec<&str> = rust.lines().collect();
    let mut notes: Vec<Vec<String>> = vec![Vec::new(); out.len()];
    for (i, line) in out.iter().enumerate() {
        let Some(place) = place(line) else {
            continue;
        };
        // The item itself, and the line its attributes start on.
        let mut at = i + 1;
        while out.get(at).is_some_and(|l| {
            let l = l.trim_start();
            l.is_empty() || (l.starts_with("//") && self::place(l).is_none())
        }) {
            at += 1;
        }
        let item = (out.iter().skip(at)).find(|l| !l.trim_start().starts_with("#["));
        let Some(item) = item.filter(|l| l.trim_start().starts_with("pub ")) else {
            continue;
        };
        let own = lines
            .get(place.wrapping_sub(1))
            .and_then(|l| l.trim_start().strip_prefix("component "));
        let said = match own {
            Some(name) => of_component(item, name.trim()),
            None => above(&lines, place),
        };
        if let Some(notes) = notes.get_mut(at) {
            *notes = said;
        }
    }
    let mut made = String::with_capacity(rust.len());
    for (line, notes) in out.iter().zip(notes) {
        let indent = &line[..line.len() - line.trim_start().len()];
        for note in notes {
            made.push_str(format!("{indent}/// {note}").trim_end());
            made.push('\n');
        }
        made.push_str(line);
        made.push('\n');
    }
    made
}

/// The line a marker names.
fn place(line: &str) -> Option<usize> {
    let marker = line.trim_start().strip_prefix("// @mz ")?;
    marker.rsplit(':').nth(1)?.parse().ok()
}

/// The `##` lines right above a line of the source.
fn above(lines: &[&str], place: usize) -> Vec<String> {
    let before = lines.get(..place.wrapping_sub(1)).unwrap_or(&[]);
    let mut notes: Vec<String> = (before.iter().rev())
        .map_while(|l| l.trim_start().strip_prefix("##"))
        .map(|l| plain(l.trim()))
        .collect();
    notes.reverse();
    notes
}

/// What a component's library has besides what its author wrote.
fn of_component(item: &str, name: &str) -> Vec<String> {
    let item = item.trim_start();
    let named = |what: &str| {
        (item.strip_prefix(what))
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    let say = if named("pub struct Props") {
        format!("What `{name}` takes.")
    } else if named("pub struct State") {
        format!("What `{name}` remembers while it is on a page.")
    } else if named("pub struct Markup") {
        "HTML of the app's own. It is written as it is.".to_string()
    } else if named("pub html") {
        "The HTML.".to_string()
    } else if named("pub fn defaults") {
        "The props an app has to give, and the rest as they are when it gives none.".to_string()
    } else if named("pub fn html") {
        format!("`{name}` as HTML.")
    } else if named("pub fn start") {
        "What it remembers before anybody touches it.".to_string()
    } else if named("pub fn html_at") {
        "It as HTML, with what it remembers now.".to_string()
    } else {
        return Vec::new();
    };
    vec![say]
}

/// A note as Rust's own documentation reads it: outside `code`, a `[` is no link and a `<` no HTML.
fn plain(note: &str) -> String {
    let mut out = String::with_capacity(note.len());
    let mut code = false;
    for c in note.chars() {
        code ^= c == '`';
        if !code && matches!(c, '[' | '<') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_above_a_field_is_the_fields() {
        let source = "module a\n  ## Two lines,\n  ## a [b] and `[c]` <d>.\n  public record r\n    ## Far.\n\n    field x: int\n    ## Near.\n    field y: int\n  end\nend module a";
        let rust = "// @mz a.mz:4:17\n\n// record r\n#[derive(Clone)]\npub struct R {\n    // @mz a.mz:7:11\n    pub x: i64,\n    // @mz a.mz:9:11\n    pub y: i64,\n}\n";
        assert_eq!(
            documented(rust, source),
            "// @mz a.mz:4:17\n\n// record r\n/// Two lines,\n/// a \\[b] and `[c]` \\<d>.\n#[derive(Clone)]\npub struct R {\n    // @mz a.mz:7:11\n    pub x: i64,\n    // @mz a.mz:9:11\n    /// Near.\n    pub y: i64,\n}\n"
        );
    }
}
