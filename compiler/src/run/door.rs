//! A component's library for a host that is not Rust (RFC-0017 §11.7).
//!
//! Beside the lowered modules the library has `draw`, `step` and `page`, which take and give
//! JSON: the props an app passes, what the component remembers, and what a person did. A page
//! calls `step` as a WebAssembly module (the `page` feature), with the script it already has
//! for the components written in Rust.
//!
//! The JSON is read and written by [`RUNTIME`], which the library carries: it has no
//! dependencies, like the rest of it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::control;
use crate::expr::Ty;
use crate::program::{Program, RecordDecl};

const RUNTIME: &str = include_str!("door/runtime.rs");
const FLOAT: &str = include_str!("door/float.rs");
const PAGE: &str = include_str!("door/page.rs");
const MEMORY: &str = include_str!("door/memory.rs");

/// The generated file, in the library's `src`.
pub(super) const FILE: &str = "mz_door";

/// What the door needs to know of a component that its module does not say.
#[derive(Clone, Debug, Default)]
pub struct Door {
    /// The props an app has to give.
    pub needed: BTreeSet<String>,
    /// The functions a control is wired to, each with what the page calls it: its own name, or
    /// the event's.
    pub hears: BTreeMap<String, String>,
    /// Whether what elements it has can change while it is on a page.
    pub reshapes: bool,
}

/// The door of a library: its files, and what the library's root says of them.
pub(super) struct Made {
    pub(super) files: Vec<(String, String)>,
    pub(super) exports: String,
    /// Whether a page can call it.
    pub(super) answers: bool,
}

/// A component with its module, for a door.
#[derive(Clone, Copy)]
pub(super) struct Part<'a> {
    pub(super) module: &'a Program,
    pub(super) door: &'a Door,
}

struct Maker<'a> {
    /// Every module, by its name.
    modules: BTreeMap<&'a str, &'a Program>,
    /// The component's own.
    own: &'a Program,
    door: &'a Door,
    /// The types read and written so far, and those still to do.
    done: BTreeSet<(String, String)>,
    todo: Vec<(String, String)>,
    float: bool,
    /// What several components can need, and the door has once.
    shared: BTreeSet<&'static str>,
}

/// The door to these components, whose types may be in any of `modules`. A library of one
/// component answers for it, and the library of a `folder` is told which one is meant.
pub(super) fn door<'a>(
    parts: &[Part<'a>],
    modules: impl Iterator<Item = &'a Program>,
    folder: bool,
    no_std: impl FnOnce(&str) -> bool,
) -> Option<Made> {
    let first = parts.first()?;
    let mut m = Maker {
        modules: modules.map(|p| (p.name.as_str(), p)).collect(),
        own: first.module,
        door: first.door,
        done: BTreeSet::new(),
        todo: Vec::new(),
        float: false,
        shared: BTreeSet::new(),
    };
    let mut files = Vec::new();
    let (mut types, mut mods) = (String::new(), String::new());
    let (mut draws, mut steps, mut names) = (String::new(), String::new(), Vec::new());
    for part in parts {
        (m.own, m.door) = (part.module, part.door);
        let props = m.record("props")?;
        let live = m.record("answer").is_some();
        let name = part.module.name.replace('_', "-");
        let rust = super::ident(&part.module.name);
        let mut code = format!(
            "//! `{}` for a host that is not Rust: JSON goes in and comes out.\nuse super::*;\n",
            part.module.name
        );
        if live {
            let _ = write!(
                code,
                "\n/// What a page calls the component.\nconst NAME: &str = {name:?};\n"
            );
            let _ = writeln!(steps, "        {name:?} => {rust}::step(input),");
        }
        let _ = writeln!(draws, "        {name:?} => {rust}::draw(input),");
        code.push_str(&m.props(props));
        if live {
            code.push_str(&m.answers()?);
        }
        code.push_str(&m.draw(props, live));
        let file = format!("{FILE}_{}.rs", part.module.name);
        let _ = writeln!(mods, "#[path = {file:?}]\npub mod {rust};");
        files.push((format!("src/{file}"), code));
        names.push((name, live));
        while let Some((module, name)) = m.todo.pop() {
            if m.done.insert((module.clone(), name.clone())) {
                types.push_str(&m.convert(&module, &name)?);
            }
        }
    }
    let answers = !steps.is_empty();
    let mut out = format!(
        "//! What a host that is not Rust calls: JSON goes in and comes out.\nuse crate::*;\n\n{mods}\n{RUNTIME}{}",
        if m.float { FLOAT } else { "" }
    );
    out.extend(m.shared.iter().copied());
    out.push_str(&types);
    if folder {
        let names: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
        let _ = write!(
            out,
            "\n/// Every component here, by the name `draw` and `step` take.\npub const PARTS: &[&str] = &{names:?};\n\n/// The component called `part` as HTML: `draw` in its own module.\npub fn draw(part: &str, input: &str) -> String {{\n    match part {{\n{draws}        _ => no_part(part),\n    }}\n}}\n"
        );
    }
    if answers {
        let _ = write!(
            out,
            "\n/// One step of the component called `part`: `step` in its own module.\npub fn step(part: &str, input: &str) -> String {{\n    match part {{\n{steps}        _ => no_part(part),\n    }}\n}}\n"
        );
    }
    if folder || answers {
        out.push_str(NO_PART);
    }
    if answers {
        out.push_str(PAGE);
        if no_std(&out) {
            out.push_str(MEMORY);
        }
    }
    files.push((format!("src/{FILE}.rs"), out));
    let exports = match (folder, answers) {
        (true, true) => "{PARTS, draw, step}".to_string(),
        (true, false) => "{PARTS, draw}".to_string(),
        (false, true) => format!("{}::{{draw, page, step}}", super::ident(&first.module.name)),
        (false, false) => format!("{}::draw", super::ident(&first.module.name)),
    };
    Some(Made {
        files,
        exports,
        answers,
    })
}

impl<'a> Maker<'a> {
    fn record(&self, name: &str) -> Option<&'a RecordDecl> {
        self.own.records.iter().find(|r| r.name == name)
    }

    /// What each prop is called, the events too.
    fn own_props(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        let of = |name: &str| self.record(name).into_iter().flat_map(|r| &r.fields);
        of("props").chain(of("answer")).map(|f| f.name.as_str())
    }

    /// Whether a type is the content an app puts inside the component, one or several.
    fn is_content(&self, ty: Ty) -> bool {
        matches!(ty, Ty::Record("markup")) || Self::is_contents(ty)
    }

    fn is_contents(ty: Ty) -> bool {
        matches!(ty, Ty::List(Ty::Record("markup")))
    }

    /// Note that values of this type pass through, seen from `module`.
    fn reach(&mut self, module: &str, ty: Ty) {
        match ty {
            Ty::Float => self.float = true,
            Ty::List(t) | Ty::Option(t) => self.reach(module, *t),
            Ty::Enum(n) | Ty::Record(n) => {
                let (module, name) = n.split_once('.').unwrap_or((module, n));
                self.todo.push((module.to_string(), name.to_string()));
            }
            _ => {}
        }
    }

    /// The Rust name of an enum or a record, and of an enum's variants.
    fn rust(&self, module: &str, name: &str) -> Option<(String, BTreeMap<String, String>)> {
        let p = self.modules.get(module)?;
        let mut names = control::rust_enum_names(&p.enums, &p.records);
        let (rust, variants) = names.remove(name)?;
        Some((format!("crate::{}::{rust}", super::ident(module)), variants))
    }

    /// A type of the component's own module, as Rust.
    fn own_type(&self, name: &str) -> String {
        self.rust(&self.own.name, name)
            .map_or_else(String::new, |(rust, _)| rust)
    }

    /// Any type, seen from the component's own module, as Rust.
    fn type_of(&self, ty: Ty) -> String {
        match ty {
            Ty::Int => "i64".to_string(),
            Ty::Float => "f64".to_string(),
            Ty::Bool => "bool".to_string(),
            Ty::List(t) => format!("Vec<{}>", self.type_of(*t)),
            Ty::Option(t) => format!("Option<{}>", self.type_of(*t)),
            Ty::Enum(n) | Ty::Record(n) => {
                let (module, name) = n.split_once('.').unwrap_or((&self.own.name, n));
                self.rust(module, name)
                    .map_or_else(String::new, |(rust, _)| rust)
            }
            Ty::Map(_) => "std::collections::BTreeMap<String, String>".to_string(),
            _ => "String".to_string(),
        }
    }

    fn call(&self, name: &str) -> String {
        format!(
            "crate::{}::{}",
            super::ident(&self.own.name),
            super::ident(name)
        )
    }

    /// Reading and writing one enum or record.
    fn convert(&mut self, module: &str, name: &str) -> Option<String> {
        let (rust, variants) = self.rust(module, name)?;
        let p = *self.modules.get(module)?;
        let mut out = String::new();
        if let Some(e) = p.enums.iter().find(|e| e.name == name) {
            let words: Vec<&str> = e.variants.iter().map(|v| v.name.as_str()).collect();
            let ours: Vec<String> = (words.iter())
                .map(|w| format!("{rust}::{}", variants.get(*w).map_or("", String::as_str)))
                .collect();
            let _ = write!(
                out,
                "\nimpl Given for {rust} {{\n    fn given(v: &Json<'_>, at: &At<'_>) -> Result<Self, String> {{\n        let n = one_of(v, at, &{words:?})?;\n        Ok([{}][n])\n    }}\n}}\n\nimpl Told for {rust} {{\n    fn told(&self, out: &mut String) {{\n        quoted(&self.mz_text(), out);\n    }}\n}}\n",
                ours.join(", ")
            );
            return Some(out);
        }
        let r = p.records.iter().find(|r| r.name == name)?;
        let (mut given, mut told) = (String::new(), String::new());
        for f in &r.fields {
            self.reach(module, f.ty.ty);
            let (field, key) = (super::ident(&f.name), camel(&f.name));
            let _ = writeln!(given, "            {field}: field(v, {key:?}, at)?,");
            let _ = writeln!(told, "        tell(out, {key:?}, &self.{field});");
        }
        let _ = write!(
            out,
            "\nimpl Given for {rust} {{\n    fn given(v: &Json<'_>, at: &At<'_>) -> Result<Self, String> {{\n        object(v, at)?;\n        Ok(Self {{\n{given}        }})\n    }}\n}}\n\nimpl Told for {rust} {{\n    fn told(&self, out: &mut String) {{\n        out.push('{{');\n{told}        out.push('}}');\n    }}\n}}\n"
        );
        Some(out)
    }

    /// The props an app gives: a prop that is left out has the value the component gives it.
    fn props(&mut self, props: &RecordDecl) -> String {
        let (rust, defaults) = (self.own_type("props"), self.call("defaults"));
        self.done
            .insert((self.own.name.clone(), "props".to_string()));
        let mut out = format!(
            "\n/// The props, and a place for each slot the host has content for.\nfn props(input: &Json<'_>) -> Result<{rust}, String> {{\n    let (v, slots) = (input.get(\"props\"), input.get(\"slots\"));\n    if !v.is_null() {{\n        object(v, &At::Name(\"props\"))?;\n    }}\n"
        );
        let mut args = Vec::new();
        for f in &props.fields {
            let ty = f.ty.ty;
            if !self.is_content(ty) {
                self.reach(&self.own.name.clone(), ty);
            }
            if self.door.needed.contains(&f.name) {
                let _ = writeln!(
                    out,
                    "    let given_{}: {} = field(v, {:?}, &At::Name(\"\"))?;",
                    f.name,
                    self.type_of(ty),
                    camel(&f.name)
                );
                let lent = if super::by_value(ty) { "" } else { "&" };
                args.push(format!("{lent}given_{}", f.name));
            }
        }
        let changes = args.len() < props.fields.len();
        let _ = writeln!(
            out,
            "    let {}props = {defaults}({});",
            if changes { "mut " } else { "" },
            args.join(", ")
        );
        let names: Vec<String> = (self.own_props()).map(camel).collect();
        for f in &props.fields {
            if self.door.needed.contains(&f.name) {
                continue;
            }
            let field = super::ident(&f.name);
            if matches!(f.ty.ty, Ty::Map(_)) {
                // A host that is not Rust writes them beside the props, as it does on an element.
                let _ = write!(
                    out,
                    "    props.{field} = field(v, {:?}, &At::Name(\"\"))?;\n    if let Json::Object(given) = v {{\n        for (name, value) in given {{\n            if {names:?}.iter().any(|own| same_name(name, own)) {{\n                continue;\n            }}\n            if let Some(value) = attribute_value(name, value) {{\n                props.{field}.insert(name.clone(), value);\n            }}\n        }}\n    }}\n",
                    camel(&f.name)
                );
                continue;
            }
            if Self::is_contents(f.ty.ty) {
                let _ = writeln!(
                    out,
                    "    for html in contents(v, slots, {:?})? {{\n        props.{field}.push({} {{ html }});\n    }}",
                    camel(&f.name),
                    self.own_type("markup")
                );
            } else if self.is_content(f.ty.ty) {
                let _ = writeln!(
                    out,
                    "    if let Some(html) = content(v, slots, {:?})? {{\n        props.{field}.html = html;\n    }}",
                    camel(&f.name)
                );
            } else {
                let _ = writeln!(
                    out,
                    "    if !v.get({:?}).is_null() {{\n        props.{field} = field(v, {:?}, &At::Name(\"\"))?;\n    }}",
                    camel(&f.name),
                    camel(&f.name)
                );
            }
        }
        out.push_str("    Ok(props)\n}\n");
        if props.fields.iter().any(|f| self.is_content(f.ty.ty)) {
            self.shared.insert(CONTENT);
        }
        if props.fields.iter().any(|f| Self::is_contents(f.ty.ty)) {
            self.shared.insert(CONTENTS);
        }
        out
    }

    /// `draw`, and for a component that answers a person `page`, which says on its first
    /// element where its rules are.
    fn draw(&mut self, props: &RecordDecl, live: bool) -> String {
        let html = self.call("html");
        if !live {
            return format!(
                "{DRAW}fn drawn(input: &str) -> Result<String, String> {{\n    let input = Reader::read(input)?;\n    Ok({html}(&props(&input)?))\n}}\n"
            );
        }
        let (rust, drawn) = (self.own_type("props"), self.call("drawn_at"));
        let now = if self.record("state").is_some() {
            format!("&{}(given), ", self.call("start"))
        } else {
            String::new()
        };
        let mut told = String::new();
        for f in &props.fields {
            let (key, field) = (camel(&f.name), super::ident(&f.name));
            // Content is in the page already, and a rule reads only whether there is any.
            let _ = if Self::is_contents(f.ty.ty) {
                self.shared.insert(THERE);
                writeln!(
                    told,
                    "    let there: Vec<There> = given.{field}.iter().map(|c| There(!c.html.is_empty())).collect();\n    tell(&mut props, {key:?}, &there);"
                )
            } else if self.is_content(f.ty.ty) {
                self.shared.insert(THERE);
                writeln!(
                    told,
                    "    if !given.{field}.html.is_empty() {{\n        tell(&mut props, {key:?}, &There(true));\n    }}"
                )
            } else {
                writeln!(told, "    tell(&mut props, {key:?}, &given.{field});")
            };
        }
        self.shared.insert(ATTRIBUTE);
        format!(
            "{DRAW}fn drawn(input: &str) -> Result<String, String> {{\n    let input = Reader::read(input)?;\n    let given = props(&input)?;\n    Ok(match input.get(\"src\") {{\n        Json::Null => {html}(&given),\n        src => page(&given, &String::given(src, &At::Name(\"src\"))?),\n    }})\n}}\n\n/// The component, drawn for a page where its rules are at `src`, as this library is when it is\n/// built with its `page` feature for WebAssembly.\npub fn page(given: &{rust}, src: &str) -> String {{\n    let mut props = String::from(\"{{\");\n{told}    props.push('}}');\n    let on_root = [\n        \" data-core=\\\"\",\n        NAME,\n        \"\\\" data-core-src=\\\"\",\n        &attribute(src),\n        \"\\\" data-core-props=\\\"\",\n        &attribute(&props),\n        \"\\\"\",\n    ]\n    .concat();\n    {drawn}(given, {now}&on_root)\n}}\n"
        )
    }

    /// `step`: what a person did, answered.
    fn answers(&mut self) -> Option<String> {
        let own = self.own.name.clone();
        let (props, answer) = (self.own_type("props"), self.record("answer")?);
        let remembers = self.record("state").is_some();
        if remembers {
            self.todo.push((own.clone(), "state".to_string()));
        }
        let (mut acts, mut heard) = (String::new(), String::new());
        for f in &self.own.fns {
            let takes: Vec<Ty> = f.params.iter().map(|p| p.ty.ty).collect();
            let rest = match (takes.as_slice(), remembers) {
                ([Ty::Record("props"), Ty::Record("state"), rest @ ..], true)
                | ([Ty::Record("props"), rest @ ..], false) => rest,
                _ => continue,
            };
            // A `fn` that only another one calls is not for a page to call.
            let Some(name) = self.door.hears.get(&f.name) else {
                continue;
            };
            let now = if remembers { ", now" } else { "" };
            let call = self.call(&f.name);
            let _ = match rest {
                [] => writeln!(acts, "        {name:?} => {call}(given{now}),"),
                [ty] => {
                    self.reach(&own, *ty);
                    let lent = if super::by_value(*ty) { "" } else { "&" };
                    // What a person typed can be no number, and that is no mistake of the page's.
                    writeln!(
                        acts,
                        "        {name:?} => match <{ty} as Given>::held(value, &At::Name(\"value\")) {{\n            Ok(held) => {call}(given{now}, {lent}held),\n            Err(_) => return Ok(None),\n        }},",
                        ty = self.type_of(*ty),
                    )
                }
                _ => continue,
            };
        }
        for f in &answer.fields {
            let field = super::ident(&f.name);
            let event = (f.name.strip_prefix("on_").unwrap_or(&f.name)).replace('_', "-");
            match f.ty.ty {
                Ty::Record("state") => {}
                Ty::Bool => {
                    let _ = writeln!(
                        heard,
                        "    if answer.{field} {{\n        heard.push(({event:?}, String::from(\"null\")));\n    }}"
                    );
                }
                ty => {
                    self.reach(&own, ty);
                    let _ = writeln!(
                        heard,
                        "    if let Some(with) = &answer.{field} {{\n        let mut told = String::new();\n        with.told(&mut told);\n        heard.push(({event:?}, told));\n    }}"
                    );
                }
            }
        }
        self.done.insert((own, "answer".to_string()));
        let answer = self.own_type("answer");
        let state = self.own_type("state");
        let (now, next, shown) = if remembers {
            (
                format!(
                    "    let now: {state} = match input.get(\"state\") {{\n        Json::Null => {}(&given),\n        v => Given::given(v, &At::Name(\"state\"))?,\n    }};\n",
                    self.call("start")
                ),
                ", &now",
                true,
            )
        } else {
            (String::new(), "", false)
        };
        let now_param = if remembers {
            format!(", now: &{state}")
        } else {
            String::new()
        };
        let mut out = format!(
            "{STEP}fn stepped(input: &str) -> Result<String, String> {{\n    let input = Reader::read(input)?;\n    let given = props(&input)?;\n{now}    let action = input.get(\"action\");\n    let answer = match action {{\n        Json::Null => None,\n        _ => act(&String::given(action.get(\"do\"), &At::Name(\"action.do\"))?, action.get(\"value\"), &given{next})?,\n    }};\n    let mut heard: Vec<(&str, String)> = Vec::new();\n    if let Some(answer) = &answer {{\n        hear(answer, &mut heard);\n    }}\n    let mut out = String::from(\"{{\\\"view\\\":{{\");\n"
        );
        if shown {
            let (at, inside) = (self.call("shown_at"), self.call("inside_at"));
            let _ = write!(
                out,
                "    let before = now;\n    let now = answer.map_or_else(|| before.clone(), |a| a.now);\n    let shown = {at}(&given, &now);\n    out.push_str(\"\\\"v\\\":[\");\n    for (i, value) in shown.values.iter().enumerate() {{\n        out.push_str(if i > 0 {{ \",\" }} else {{ \"\" }});\n        show(value, &mut out);\n    }}\n    out.push_str(\"]}},\\\"state\\\":\");\n    now.told(&mut out);\n"
            );
            if self.door.reshapes {
                let _ = write!(
                    out,
                    "    if {at}(&given, &before).shape != shown.shape {{\n        out.push_str(\",\\\"html\\\":\");\n        quoted(&{inside}(&given, &now), &mut out);\n    }}\n"
                );
            }
        } else {
            out.push_str("    out.push_str(\"},\\\"state\\\":{}\");\n");
        }
        let _ = write!(
            out,
            "{HEARD}\n/// What the action with this name does, or nothing where what it was given is not what it takes.\nfn act(\n    name: &str,\n    value: &Json<'_>,\n    given: &{props}{now_param},\n) -> Result<Option<{answer}>, String> {{\n    Ok(Some(match name {{\n{acts}        _ => return Err([NAME, \" does not know the action `\", name, \"`\"].concat()),\n    }}))\n}}\n\n/// What the app hears, each with what it is told.\nfn hear(answer: &{answer}, heard: &mut Vec<(&str, String)>) {{\n{heard}}}\n"
        );
        if shown {
            self.shared.insert(SHOW);
        }
        Some(out)
    }
}

/// A name as JavaScript writes it.
fn camel(name: &str) -> String {
    let mut parts = name.split('_').filter(|p| !p.is_empty());
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let mut c = part.chars();
        out.extend(c.next().map(|f| f.to_ascii_uppercase()));
        out.push_str(c.as_str());
    }
    out
}

const DRAW: &str = r#"
/// The component as HTML. In goes `{"props": {…}, "slots": ["name"], "src": "/….wasm"}`, and out
/// comes `{"html": "…"}` or `{"error": "…"}`. A slot is content of the host's own: where it goes
/// stands `<!--mzizi-slot:name-->`. With `src`, its first element says where its rules are.
pub fn draw(input: &str) -> String {
    match drawn(input) {
        Ok(html) => {
            let mut out = String::from("{\"html\":");
            quoted(&html, &mut out);
            out.push('}');
            out
        }
        Err(say) => refused(&say),
    }
}

"#;

const NO_PART: &str = r#"
#[cold]
fn no_part(part: &str) -> String {
    refused(&["there is no `", part, "` here"].concat())
}
"#;

const CONTENT: &str = r#"
/// What goes in a slot: its place, for the host to fill, or the HTML the host gives as
/// `{"html": "…"}`, which stands as it is.
fn content(v: &Json<'_>, slots: &Json<'_>, name: &str) -> Result<Option<String>, String> {
    if let Json::List(slots) = slots {
        for slot in slots {
            match slot {
                Json::Text(slot) if same_name(slot, name) => {
                    return Ok(Some(["<!--mzizi-slot:", slot, "-->"].concat()));
                }
                _ => {}
            }
        }
    }
    match v.get(name) {
        Json::Null => Ok(None),
        v => field(v, "html", &At::Name(name)).map(Some),
    }
}
"#;

const CONTENTS: &str = r#"
/// Each of a list of slots: `name-1`, `name-2` and so on up to the last the host has, or a list of
/// `{"html": "…"}`. One the host leaves out, or with nothing in it, keeps its place.
fn contents(v: &Json<'_>, slots: &Json<'_>, name: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    if let Json::List(slots) = slots {
        for slot in slots {
            let Json::Text(slot) = slot else { continue };
            let Some((of, place)) = slot.rsplit_once('-') else { continue };
            match place.parse::<usize>() {
                Ok(place @ 1..=1000) if same_name(of, name) => {
                    if out.len() < place {
                        out.resize(place, String::new());
                    }
                    if let Some(at) = out.get_mut(place - 1) {
                        *at = ["<!--mzizi-slot:", slot, "-->"].concat();
                    }
                }
                _ => {}
            }
        }
    }
    match v.get(name) {
        Json::List(items) if out.is_empty() => {
            for (i, item) in items.iter().enumerate() {
                let at = At::Name(name);
                let at = At::Item(&at, i);
                object(item, &at)?;
                out.push(field::<Option<String>>(item, "html", &at)?.unwrap_or_default());
            }
        }
        _ => {}
    }
    Ok(out)
}
"#;

const THERE: &str = r#"
/// Whether an app's own content is there, without what it is.
struct There(bool);

impl Told for There {
    fn told(&self, out: &mut String) {
        out.push_str(if self.0 { "{\"html\":\" \"}" } else { "{}" });
    }
}
"#;

const ATTRIBUTE: &str = r#"
/// A text inside the quotes of an attribute.
fn attribute(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&#38;"),
            '<' => out.push_str("&#60;"),
            '>' => out.push_str("&#62;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
"#;

const STEP: &str = r#"
/// One step: what a person did, answered. In goes `{"props": {…}, "state": {…}, "action": {"do":
/// "name", "value": …}}`, without `state` the first time and without `action` only to ask what to
/// show. Out comes `{"view": {…}, "state": {…}, "event": "name", "with": …, "say": null}`, or
/// `{"error": "…"}`. Where the elements themselves are different now, `html` is what goes inside
/// the first one. Nothing is kept between two steps.
pub fn step(input: &str) -> String {
    stepped(input).unwrap_or_else(|say| refused(&say))
}

"#;

const HEARD: &str = r#"    let (event, with) = match heard.split_first() {
        Some(((event, with), _)) => (Some(String::from(*event)), with.as_str()),
        None => (None, "null"),
    };
    out.push_str(",\"event\":");
    event.told(&mut out);
    out.push_str(",\"with\":");
    out.push_str(with);
    if heard.len() > 1 {
        out.push_str(",\"then\":[");
        for (i, (event, with)) in heard.iter().skip(1).enumerate() {
            out.push_str(if i > 0 { ",{\"event\":" } else { "{\"event\":" });
            quoted(event, &mut out);
            out.push_str(",\"with\":");
            out.push_str(with);
            out.push('}');
        }
        out.push(']');
    }
    out.push_str(",\"say\":null}");
    Ok(out)
}
"#;

const SHOW: &str = r#"
/// A value the page shows: a text, whether something is so, or nothing at all.
fn show(value: &str, out: &mut String) {
    match value.split_at_checked(1) {
        Some(("t", text)) => quoted(text, out),
        Some(("1", _)) => out.push_str("true"),
        Some(("0", _)) => out.push_str("false"),
        _ => out.push_str("null"),
    }
}
"#;
