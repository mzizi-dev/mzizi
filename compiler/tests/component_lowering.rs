//! A component lowered to a Rust library (RFC-0017 §10) draws what the renderer draws.
//!
//! Each component here is drawn twice with the same props, by `render::render` in the
//! compiler and by the crate `mz build <component.mz> --out <dir> --lib` wrote, and the two
//! are compared byte for byte. The ticket card's own test holds it to the registry's Rust
//! card, whose markup is written out in `examples/components/registration/registration_card.expected`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use mzizi_lang_compiler::ast::Component;
use mzizi_lang_compiler::check_with_ast;
use mzizi_lang_compiler::project::component_part;
use mzizi_lang_compiler::render::{Node, Value, to_html, tree_with};
use mzizi_lang_compiler::resolve::{Part, Tables, Ty, tables};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the repo")
        .to_path_buf()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mz-component-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn mz(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .args(args)
        .output()
        .expect("mz runs")
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn build(file: &Path, out: &Path) -> Output {
    let (file, out) = (file.to_str().expect("utf-8"), out.to_str().expect("utf-8"));
    mz(&["build", file, "--out", out, "--lib"])
}

fn write(dir: &Path, name: &str, source: &str) -> PathBuf {
    let file = dir.join(name);
    std::fs::write(&file, source).expect("write");
    file
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn var(s: &str) -> Value {
    Value::Variant(s.to_string())
}

/// Every form a view has: each condition, each kind of value, an enum's column that names
/// another enum, arithmetic, a list in a list, an address, a flag, and the caller's content.
const EVERYTHING: &str = r#"## Every form a view has.
component everything
  enum tone
    calm  class "bg-muted [&_svg]:size-4"  loud false
    loud  class "bg-primary"               loud true
  end
  enum kind
    a  number 1  tone calm  say "A & B"
    b  number 2  tone loud  say "{b} \"
  end
  record line_data
    field name: text
    field kind: kind
    field note: option(text)
    field tags: list(text)
    field score: float
  end
  prop lines: list(line_data)
  prop heading: text = "He's <here>"
  prop link: option(text)
  prop image: option(text)
  prop mood: tone = loud
  prop open: bool = true
  prop count: int = 7
  prop ratio: float = 0.05
  prop body: content
  prop on_pick: event(text)
  view
    section
      slot = "every{mood}"
      class = "x {mood.class}"
      mood = mood
      loud = mood.loud
      fixed = tone.calm.class
      kind = b
      role = "a" when mood is calm else "b" when open else "c"
      aria_label = none when link is none else "to {link}"
      offset = "{count * 2 - min(count, 4) % 3} of {max(count, 0)} at {ratio}"
      hidden = false when open else true
      inert = open
      on_click = "pick"
      tap = on_pick
      heading
        text = heading
      end
      when link is none
        nothing
      else
        link
          href = link
          text = "Go" when open else link
        end
        link
          href = "/to/{link}?n={count}"
        end
        link
          href = "/fixed"
        end
      end
      when image is none
        nothing
      else
        picture
          source = image
          alt = ""
        end
      end
      when lines is none
        paragraph
          text = "None"
        end
      else
        items
          for each line in lines
            key = line.name
            item
              id = "line-{line.kind.number}"
              class = line.kind.tone.class
              text = "{line.name}: {line.kind.say} {line.score}"
              when line.kind is a
                mark
                  text = line.kind
                end
              end
              when line.note is none
                nothing
              else
                mark
                  text = line.note
                end
              end
              for each tag in line.tags
                key = tag
                mark
                  text = tag
                end
              end
            end
          end
        end
      end
      when body is none
        nothing
      else
        row
          body
        end
      end
      entry
        type = "text"
        required = true
        readonly = false
        value = heading
      end
    end
  end
  contract
    slot is "every{mood}"
    render of role is "b"
    render with mood = calm of role is "a"
    render with open = false contains "hidden"
  end
end component everything
"#;

/// Props, variants and bindings called what a program's words, its built-ins and the lowered
/// module's own names are called.
const NAMES: &str = r#"## Names that mean something elsewhere.
component names
  enum small
    out    class "a"
    list   class "b"
    value  class "c"
    plain  class "d"
  end
  enum rest
    safe
    text
    given
  end
  prop error: text
  prop text: text
  prop plain: text
  prop try: option(text)
  prop map: small = list
  prop given: rest = text
  view
    link
      href = text
      class = map.class
      data_rest = given
      title = none when try is none else try
      mark
        text = plain
      end
      when given is text
        mark
          text = error
        end
      end
    end
  end
end component names
"#;

/// What a component remembers, works out and lets an app add, drawn as it starts.
const KNOB: &str = r#"component knob
  prop label: text
  prop off: bool = false
  prop on_tap: event(none)
  prop more: attrs
  view
    button
      slot = "knob"
      type = "button"
      aria_label = label when off
      tap = on_tap
      more
      text = label
    end
  end
  contract
    slot is "knob"
    render with label = "x" contains "data-slot"
  end
end component knob
"#;

/// The elements a browser gives behaviour to, and the names their attributes have in HTML.
const WORDS: &str = r#"component words
  prop wide: int = 3
  prop on: bool = true
  view
    section
      navigation
        aria_label = "Main"
      end
      header
        heading_1
          text = "One"
        end
      end
      aside
        strong
          text = "a"
        end
        emphasis
          text = "b"
        end
      end
      details
        open = on
        summary
          text = "More"
        end
      end
      button
        command = "show-modal"
        command_for = "sure"
        popover_target = "menu"
        popover_action = "toggle"
        text = "Open"
      end
      row
        id = "menu"
        popover = "auto"
      end
      dialog
        id = "sure"
        closed_by = "any"
        open = false when on else true
      end
      progress
        value = wide
        max = 10
      end
      output
        for_id = "x"
      end
      textarea
        rows = wide
        cols = 20
        minlength = 1
        spellcheck = "false"
        text = "a<b"
      end
      select
        name = "pick"
        multiple = on
        form_id = "f"
        option_group
          option_label = "Group"
          option
            value = wide
            selected = on
            text = "Three"
          end
        end
      end
      entry
        list_id = "l"
        enterkeyhint = "go"
        accept = "image/*"
      end
      table
        table_caption
          text = "T"
        end
        table_head
          table_row
            table_heading
              scope = "col"
              colspan = wide
              text = "H"
            end
          end
        end
        table_body
          table_row
            table_cell
              rowspan = 2
              text = "C"
            end
          end
        end
        table_foot
        end
      end
      figure
        figure_caption
          text = "F"
        end
      end
      drawing
        drawing_title
          text = "A chart"
        end
        circle
          cx = 1
          cy = 2
          r = wide
          fill_opacity = 0.5
        end
        rectangle
          x = 1
          y = 2
          rx = 3
          ry = 4
          transform = "rotate(45)"
        end
        line
          x1 = 1
          y1 = 2
          x2 = 3
          y2 = 4
          opacity = 0.5
          stroke_dasharray = "1 2"
        end
      end
      button
        shortcut = "Escape"
        swiped = on
        data_x_y = "z"
        text = "Close"
      end
      footer
      end
    end
  end
end component words
"#;

/// It is drawn by both, and `knob` in it takes what it does not know as an attribute.
const LIVING: &str = r#"component living
  import knob
  record card
    field name: text
    field size: int
  end
  prop cards: list(card)
  prop marked: list(text)
  prop panel: list(content)
  prop rest: attrs allow "id" "title" "data-*"
  prop most: int = 2
  prop on_send: event(none)
  state front: int = 0
  state said: text = "He's <here>"
  state wanted: text = ""
  let next: int = front + 1
  let words: text = "{next} of {most}"
  let first: bool = front is 0
  view
    section
      slot = "living"
      swipe = by
      title = "mine"
      rest
      for each c in cards at i
        key = c.name
        let place: text = "{i + 1}. {c.name}"
        knob
          label = place
          aria_controls = "panel-{i}"
          data_marked = "yes" when c.name in marked else "no"
          off = true when c.size is most
        end
        button
          value = c.name
          aria_pressed = "true" when c.name is wanted else "false"
          data_same = "" when c.size is most
          tap = choose
          text = place
        end
        style
          media = "print"
          text = c.name
        end
      end
      for each one in panel at i
        key = i
        let shown: bool = i is front
        row
          id = "panel-{i}"
          hidden = false when shown else true
          one
        end
      end
      for each c in cards at i
        key = c.name
        let extra: content = panel[i]
        picture
          src = c.name
          srcset = "{c.name} 2x"
          value = i
          failed = lost
        end
        when extra is none
          nothing
        else
          extra
        end
      end
      paragraph
        aria_live = "polite"
        text = words
      end
      mark
        text = said
      end
      knob
        label = "Send"
        on_tap = on_send
      end
    end
  end
  fn choose(name: text)
    wanted = name
  end
  fn by(pixels: int)
    front = front + pixels
  end
  fn lost(at: int)
    front = at
  end
  contract
    slot is "living"
  end
end component living
"#;

/// Components made of others, in the order they use each other. One is called what the lowered
/// module calls a value of its own.
const PARTS: [(&str, &str); 6] = [
    (
        "shop",
        r#"module shop
  public enum stock
    plenty  say "In stock"
    few     say "A <few> left"
  end
  public record product
    field name: text
    field stock: stock
  end
end module shop
"#,
    ),
    (
        "chip",
        r#"## Every type a prop can have that is not content.
component chip
  import shop
  enum chip_tone
    calm  class "a & b"  next loud
    loud  class "c"      next calm
  end
  record chip_row
    field name: text
    field tone: chip_tone
  end
  prop label: text
  prop tone: chip_tone = calm
  prop note: option(text)
  prop count: int = 7
  prop share: float = 1.5
  prop on: bool = false
  prop rows: list(chip_row)
  prop product: option(shop.product)
  prop on_pick: event(text)
  view
    mark
      class = tone.class
      next = tone.next.class
      title = none when note is none else note
      count = count
      share = share
      hidden = on
      text = label
      for each row in rows
        key = row.name
        mark
          class = row.tone.class
          text = row.name
        end
      end
      when product is none
        nothing
      else
        mark
          text = "{product.name}: {product.stock.say}"
        end
      end
    end
  end
end component chip
"#,
    ),
    (
        "given",
        r#"component given
  prop inside: content
  view
    section
      inside
      when inside is none
        paragraph
          text = "Empty"
        end
      end
    end
  end
end component given
"#,
    ),
    (
        "frame",
        r#"component frame
  import chip
  import given
  prop title: text
  prop tone: chip.chip_tone = loud
  prop top: content
  prop main: content
  prop foot: content
  view
    row
      chip
        label = title
        tone = tone
      end
      top
      given
        main
      end
      when foot is none
        nothing
      else
        row
          foot
        end
      end
    end
  end
end component frame
"#,
    ),
    (
        "whole",
        r#"## Every way one component gives another something.
component whole
  import chip
  import frame
  import given
  import shop
  prop name: text = "He's <here>"
  prop note: option(text)
  prop open: bool = true
  prop count: int = 4
  prop share: float = 0.25
  prop tone: chip.chip_tone = calm
  prop rows: list(chip.chip_row)
  prop product: option(shop.product)
  prop stock: shop.stock = few
  prop foot: content
  prop on_pick: event(text)
  view
    row
      class = "x {chip.chip_tone.calm.class}"
      tone = tone
      frame
        title = "{name} {stock.say} {100 - count}% {tone}"
        tone = chip.chip_tone.calm when open else tone
        foot = foot
        top
          heading
            text = name
          end
          chip
            label = "one"
            note = note
            on = open
            count = count
            share = share
            rows = rows
            product = product
            on_pick = on_pick
          end
        end
        main
          for each row in rows
            key = row.name
            chip
              label = row.name
              tone = row.tone
              note = "a \ <{row.name}>" when open
              count = 12 when row.tone is calm else 13 when open
              share = 2.0
            end
            given
              when row.tone is loud
                given
                  paragraph
                    text = "deep"
                  end
                end
              end
            end
          end
        end
      end
      chip
        label = "gone" when note is none else note
        note = none when open else note
        on = false
      end
      given
      end
      given
        inside = foot when open
      end
      frame
        title = "bare"
      end
    end
  end
  contract
    uses frame
    render contains "one"
    render contains "Empty"
  end
end component whole
"#,
    ),
    (
        "outer",
        r#"## A type it reaches only through what it imports, and names its module has too.
component outer
  import frame
  import given
  import price
  enum kind
    one    class "a"
    two    class "b"
    three  class "c"
  end
  prop given: kind = one
  prop label: text
  prop kinds: list(kind)
  view
    row
      title = label
      tone = given
      frame
        title = label
      end
      for each row in kinds
        key = row
        price
          share = 0.00000001 when row is one else 2.5 when row is two else 3.0
        end
        mark
          title = "1" when row is one else "2" when row is two else "{label}"
        end
      end
      given
        when given is two
          nothing
        end
      end
    end
  end
end component outer
"#,
    ),
];

/// Drawn by `outer` only, so that what it takes is said nowhere else.
const PRICE: (&str, &str) = (
    "price",
    "component price\n  prop share: float = 0.00000002\n  view\n    mark\n      share = share\n    end\n  end\nend component price\n",
);

/// A value as the Rust that makes it.
fn rust(krate: &str, types: &Tables, ty: &Ty, v: &Value) -> String {
    let named = |name: &str| {
        name.split('_')
            .map(|w| w[..1].to_uppercase() + &w[1..])
            .collect::<String>()
    };
    // `chip.chip_tone` is in the crate's `chip`, beside the component's own module.
    let typed = |name: &str| match name.split_once('.') {
        Some((module, name)) => {
            let (krate, _) = krate.split_once("::").expect("crate::module");
            format!("{krate}::{module}::{}", named(name))
        }
        None => format!("{krate}::{}", named(name)),
    };
    match (ty, v) {
        (Ty::Option(_), Value::None) => "None".to_string(),
        (Ty::Option(t), v) => format!("Some({})", rust(krate, types, t, v)),
        (Ty::List(t), Value::List(items)) => format!(
            "vec![{}]",
            items
                .iter()
                .map(|i| rust(krate, types, t, i))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (Ty::Record(name), Value::Record(fields)) => {
            let declared = &types.records[name];
            let fields: Vec<String> = fields
                .iter()
                .map(|(f, v)| {
                    let (_, ty) = declared.iter().find(|(n, _)| n == f).expect("a field");
                    format!("{f}: {}", rust(krate, types, ty, v))
                })
                .collect();
            format!("{} {{ {} }}", typed(name), fields.join(", "))
        }
        (Ty::Enum(name), Value::Variant(v)) => format!("{}::{}", typed(name), named(v)),
        (Ty::Attrs, Value::Attrs(given)) => {
            let given: Vec<String> = (given.iter())
                .map(|(n, v)| format!("({n:?}.to_string(), {v:?}.to_string())"))
                .collect();
            format!("[{}].into_iter().collect()", given.join(", "))
        }
        (Ty::Content, Value::Content(nodes)) => {
            format!("{krate}::Markup {{ html: {:?}.into() }}", to_html(nodes))
        }
        (_, Value::Text(t)) => format!("{t:?}.to_string()"),
        (_, Value::Bool(b)) => b.to_string(),
        (_, Value::Int(i)) => format!("{i}i64"),
        (_, Value::Float(x)) => format!("{x:?}f64"),
        other => panic!("{other:?}"),
    }
}

/// The props an app must pass, as the arguments of `defaults`.
fn required(c: &Component, types: &Tables) -> Vec<(String, Ty)> {
    c.props
        .iter()
        .filter(|p| p.default.is_none())
        .map(|p| (p.name.clone(), types.props[&p.name].clone()))
        .filter(|(_, ty)| {
            !matches!(
                ty,
                Ty::Option(_) | Ty::List(_) | Ty::Content | Ty::Event(_) | Ty::Attrs
            )
        })
        .collect()
}

type Props = Vec<(&'static str, Value)>;

fn line(name: &str, kind: &str, note: Value, tags: &[&str], score: f64) -> Value {
    Value::Record(vec![
        ("name".into(), text(name)),
        ("kind".into(), var(kind)),
        ("note".into(), note),
        (
            "tags".into(),
            Value::List(tags.iter().map(|t| text(t)).collect()),
        ),
        ("score".into(), Value::Float(score)),
    ])
}

fn cases() -> Vec<(&'static str, Vec<Props>)> {
    let hostile = "\"><script>alert('x')</script>&";
    let drawn = Node::Element {
        tag: "span",
        attrs: vec![("title".into(), "a\"b".into())],
        children: vec![Node::Text("<drawn>".into())],
    };
    let card = |name: &str, size| {
        Value::Record(vec![
            ("name".into(), text(name)),
            ("size".into(), Value::Int(size)),
        ])
    };
    let added = [
        ("title", "theirs"),
        ("data-x", hostile),
        ("id", "me"),
        ("onclick", "alert(1)"),
        ("style", "x"),
        ("data-on-click", "choose"),
        ("data-bind", "text:v.0"),
        ("data-core-src", "/x"),
        ("lang", "sn"),
    ];
    let added = added.map(|(n, v)| (n.to_string(), v.to_string()));
    let living = vec![
        vec![],
        vec![
            ("cards", Value::List(vec![card(hostile, 2), card("b", 3)])),
            ("marked", Value::List(vec![text("b"), text("z")])),
            (
                "panel",
                Value::List(vec![
                    Value::Content(vec![drawn.clone()]),
                    Value::Content(vec![Node::Text("two".into())]),
                ]),
            ),
            ("rest", Value::Attrs(added.into_iter().collect())),
            ("most", Value::Int(3)),
        ],
    ];
    let mut everything: Vec<Props> = vec![
        vec![],
        vec![
            ("mood", var("calm")),
            ("open", Value::Bool(false)),
            ("count", Value::Int(-3)),
        ],
        vec![
            ("heading", text(hostile)),
            ("ratio", Value::Float(1e21)),
            ("body", Value::Content(vec![drawn.clone(), drawn])),
            (
                "lines",
                Value::List(vec![
                    line(hostile, "a", text("n"), &["x", hostile], 1.0),
                    line("", "b", Value::None, &[], -0.25),
                ]),
            ),
        ],
    ];
    for address in [
        "/a",
        "a/b?c=d&e",
        "#top",
        "?q",
        "",
        "https://mzizi.dev/a@b",
        "HTTPS://x",
        "mailto:a@b.c",
        "tel:+263",
        "//host/x",
        "javascript:alert(1)",
        "JaVaScript:x",
        " javascript:x",
        "java\tscript:x",
        "https:x",
        "https://",
        "https://u@h",
        "//u@h",
        "///h",
        "\\\\u@h",
        "/\\h",
        "data:image/png;base64,x",
        "data:text/html,x",
        "vbscript:x",
        "ünï",
        "a:b",
        "/a:b",
        "http://h\u{7f}",
    ] {
        everything.push(vec![("link", text(address)), ("image", text(address))]);
    }
    let product = Value::Record(vec![
        ("name".into(), text(hostile)),
        ("stock".into(), var("few")),
    ]);
    let row = |name: &str, tone: &str| {
        Value::Record(vec![
            ("name".into(), text(name)),
            ("tone".into(), var(tone)),
        ])
    };
    let whole: Vec<Props> = vec![
        vec![],
        vec![
            ("name", text(hostile)),
            ("note", text(hostile)),
            ("open", Value::Bool(false)),
            ("tone", var("loud")),
            ("share", Value::Float(1e21)),
            (
                "rows",
                Value::List(vec![row("r", "calm"), row(hostile, "loud")]),
            ),
            ("product", product.clone()),
        ],
        vec![
            ("note", text("n")),
            (
                "rows",
                Value::List(vec![row("r", "calm"), row("s", "loud")]),
            ),
            ("product", product),
            ("stock", var("plenty")),
            ("foot", Value::Content(vec![Node::Text("<foot>".into())])),
        ],
    ];
    let named = |name: &str, nodes: &[&str], added: &[&str]| {
        let list = |xs: &[&str]| Value::List(xs.iter().map(|x| text(x)).collect());
        Value::Record(vec![
            ("version".into(), text(name)),
            ("title".into(), text("T & t")),
            ("description".into(), text("D")),
            ("date".into(), text("2027-01-01")),
            (
                "nodes_affected".into(),
                Value::List(nodes.iter().map(|n| var(n)).collect()),
            ),
            ("components_added".into(), list(added)),
            ("components_modified".into(), list(&["m"])),
            ("components_deprecated".into(), list(&[])),
        ])
    };
    vec![
        ("everything", everything),
        ("whole", whole),
        (
            "outer",
            vec![
                vec![("label", text(hostile))],
                vec![
                    ("label", text("x")),
                    ("given", var("two")),
                    (
                        "kinds",
                        Value::List(vec![var("one"), var("two"), var("three")]),
                    ),
                ],
            ],
        ),
        (
            "examples/changelog_renderer.mz",
            vec![
                vec![],
                vec![(
                    "entries",
                    Value::List(vec![
                        named("1.0", &["n1", "n8", "n12"], &["a", "<b>"]),
                        named("2.0", &[], &[]),
                    ]),
                )],
            ],
        ),
        (
            "examples/connectivity_bar.mz",
            vec![
                vec![("state", var("offline"))],
                vec![("state", var("online")), ("visible", Value::Bool(false))],
            ],
        ),
        (
            "primitives/alert.mz",
            vec![
                vec![("title", text("t")), ("message", text(hostile))],
                vec![
                    ("title", text("t")),
                    ("message", text("m")),
                    ("variant", var("destructive")),
                ],
            ],
        ),
        (
            "primitives/avatar.mz",
            vec![
                vec![("initials", text("NK")), ("alt", text("N"))],
                vec![
                    ("initials", text("NK")),
                    ("alt", text("N")),
                    ("image", text("/n.png")),
                ],
            ],
        ),
        ("primitives/badge.mz", vec![vec![("label", text("New"))]]),
        (
            "primitives/button.mz",
            vec![
                vec![("label", text("Go"))],
                vec![
                    ("label", text("Go")),
                    ("disabled", Value::Bool(true)),
                    ("size", var("icon_sm")),
                ],
            ],
        ),
        (
            "primitives/card.mz",
            vec![vec![("heading", text("h")), ("body", text("b"))]],
        ),
        (
            "primitives/confirm_bar.mz",
            vec![
                vec![("message", text(hostile))],
                vec![
                    ("message", text("Delete it?")),
                    ("destructive", Value::Bool(true)),
                    ("confirm_label", text(hostile)),
                ],
            ],
        ),
        (
            "primitives/input.mz",
            vec![vec![("value", text("v")), ("placeholder", text("p"))]],
        ),
        ("primitives/label.mz", vec![vec![("text", text("Name"))]]),
        (
            "primitives/progress.mz",
            vec![
                vec![],
                vec![("value", Value::Int(40))],
                vec![("value", Value::Int(150))],
            ],
        ),
        (
            "primitives/separator.mz",
            vec![
                vec![],
                vec![
                    ("axis", var("vertical")),
                    ("decorative", Value::Bool(false)),
                ],
                vec![("decorative", Value::Bool(false))],
            ],
        ),
        ("primitives/skeleton.mz", vec![vec![]]),
        (
            "names",
            vec![
                vec![
                    ("error", text(hostile)),
                    ("text", text("/a")),
                    ("plain", text("p")),
                ],
                vec![
                    ("error", text("e")),
                    ("text", text("javascript:x")),
                    ("plain", text(hostile)),
                    ("try", text(hostile)),
                    ("map", var("plain")),
                    ("given", var("safe")),
                ],
            ],
        ),
        ("living", living),
        ("words", vec![vec![], vec![("on", Value::Bool(false))]]),
        (
            "primitives/spinner.mz",
            vec![vec![("announce", text(hostile))]],
        ),
    ]
}

/// Build and run a program beside the crates it uses, or `None` without `cargo`.
fn app(dir: &Path, deps: &str, main: &str) -> Option<Output> {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("SKIPPED: `cargo` is not on the path");
        return None;
    }
    let app = dir.join("app");
    std::fs::create_dir_all(app.join("src")).expect("app");
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\n{deps}"
    );
    write(&app, "Cargo.toml", &manifest);
    write(
        &app,
        "src/main.rs",
        &format!("#![allow(unused_mut)]\n{main}"),
    );
    let run = Command::new("cargo")
        .args(["run", "--quiet", "--offline"])
        .current_dir(&app)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("cargo runs");
    assert!(run.status.success(), "{}", said(&run));
    Some(run)
}

#[test]
fn a_lowered_component_draws_what_the_renderer_draws() {
    let dir = temp("same");
    let inline = [
        ("everything", EVERYTHING),
        ("names", NAMES),
        ("knob", KNOB),
        ("living", LIVING),
        ("words", WORDS),
    ];
    let inline: Vec<(&str, &str)> = inline.into_iter().chain(PARTS).chain([PRICE]).collect();
    for (name, source) in &inline {
        write(&dir, &format!("{name}.mz"), source);
    }
    let (mut deps, mut main) = (String::new(), String::from("fn main() {\n"));
    let mut expected: Vec<(String, String)> = Vec::new();
    for (file, draws) in cases() {
        let path = if inline.iter().any(|(name, _)| *name == file) {
            dir.join(format!("{file}.mz"))
        } else {
            root().join(file)
        };
        let (part, report) = component_part(&path).expect("a file");
        assert_eq!(report.error_count(), 0, "{file}: {:#?}", report.diagnostics);
        let Part {
            component: c,
            imported,
            ..
        } = part.expect("a component");
        let types = tables(&c, &imported);
        let out = build(&path, &dir.join(&c.name));
        assert!(out.status.success(), "{file}: {}", said(&out));
        let package = format!("mz-{}", c.name.replace('_', "-"));
        let _ = writeln!(deps, "{package} = {{ path = \"../{}\" }}", c.name);
        let krate = format!("mz_{0}::{0}", c.name);
        for props in draws {
            let given: BTreeMap<&str, &Value> = props.iter().map(|(n, v)| (*n, v)).collect();
            let arg = |(name, ty): (String, Ty)| {
                let value = rust(&krate, &types, &ty, given[name.as_str()]);
                match ty {
                    Ty::Bool | Ty::Int | Ty::Float | Ty::Enum(_) => value,
                    _ => format!("&{value}"),
                }
            };
            let args: Vec<String> = required(&c, &types).into_iter().map(arg).collect();
            let _ = writeln!(
                main,
                "    let mut p = {krate}::defaults({});",
                args.join(", ")
            );
            for (name, value) in &props {
                let value = rust(&krate, &types, &types.props[*name], value);
                let field = if *name == "try" { "r#try" } else { name };
                let _ = writeln!(main, "    p.{field} = {value};");
            }
            let _ = writeln!(main, "    print!(\"{{}}\\0\", {krate}::html(&p));");
            let html = tree_with(&c, &imported, &props).unwrap_or_else(|e| panic!("{file}: {e}"));
            let html = to_html(&html);
            expected.push((format!("{file} {props:?}"), html));
        }
    }
    main.push_str("}\n");
    let Some(run) = app(&dir, &deps, &main) else {
        return;
    };
    let drawn = String::from_utf8(run.stdout).expect("utf-8");
    let drawn: Vec<&str> = drawn.split_terminator('\0').collect();
    assert_eq!(drawn.len(), expected.len());
    for ((what, want), got) in expected.iter().zip(drawn) {
        assert_eq!(got, want, "{what}");
    }
}

/// What each of those words is in a page.
#[test]
fn the_words_for_a_browsers_own_elements_are_html() {
    let dir = temp("words");
    let file = write(&dir, "words.mz", WORDS);
    let (part, _) = component_part(&file).expect("a file");
    let part = part.expect("a component");
    let html = to_html(&tree_with(&part.component, &part.imported, &[]).expect("it draws"));
    for want in [
        "<nav aria-label=\"Main\"></nav><header><h1>One</h1></header><aside><strong>a</strong><em>b</em></aside>",
        "<details open=\"\"><summary>More</summary></details>",
        "<button command=\"show-modal\" commandfor=\"sure\" popovertarget=\"menu\" popovertargetaction=\"toggle\">",
        "<div id=\"menu\" popover=\"auto\"></div><dialog id=\"sure\" closedby=\"any\"></dialog>",
        "<progress value=\"3\" max=\"10\"></progress><output for=\"x\"></output>",
        "<textarea rows=\"3\" cols=\"20\" minlength=\"1\" spellcheck=\"false\">a&#60;b</textarea>",
        "<select name=\"pick\" multiple=\"\" form=\"f\"><optgroup label=\"Group\"><option value=\"3\" selected=\"\">Three</option></optgroup></select>",
        "<input list=\"l\" enterkeyhint=\"go\" accept=\"image/*\">",
        "<table><caption>T</caption><thead><tr><th scope=\"col\" colspan=\"3\">H</th></tr></thead><tbody><tr><td rowspan=\"2\">C</td></tr></tbody><tfoot></tfoot></table>",
        "<figcaption>F</figcaption>",
        "<svg><title>A chart</title><circle cx=\"1\" cy=\"2\" r=\"3\" fill-opacity=\"0.5\"></circle><rect x=\"1\" y=\"2\" rx=\"3\" ry=\"4\" transform=\"rotate(45)\"></rect><line x1=\"1\" y1=\"2\" x2=\"3\" y2=\"4\" opacity=\"0.5\" stroke-dasharray=\"1 2\"></line></svg>",
        "<button data-key=\"Escape\" data-swipe=\"\" data-x-y=\"z\">Close</button><footer></footer>",
    ] {
        assert!(html.contains(want), "{want}\n{html}");
    }
}

/// The first whole component written in Mzizi: its rules, which are a module, and its drawing.
/// The registry's Rust card writes the same for the same tickets, but for what ties it to the
/// page's script and the total, which this one has from the start.
#[test]
fn the_ticket_card_is_the_registrys_card() {
    let dir = temp("card");
    let of = root().join("examples/components/registration");
    let card = of.join("registration_card.mz");
    let out = build(&card, &dir.join("card"));
    assert!(out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("component `registration_card`"));
    let crate_root = std::fs::read_to_string(dir.join("card/src/lib.rs")).expect("lib.rs");
    let safe = "#![no_std]\n#![cfg_attr(not(feature = \"page\"), forbid(unsafe_code))]";
    // A screen is a record, which has no empty value to choose.
    let drawn = std::fs::read_to_string(dir.join("card/src/registration_card.rs")).expect("card");
    assert!(!drawn.contains("impl Default for Props"));
    assert!(crate_root.contains(safe));
    // A page calls it with no `unsafe` block, and none of Rust's own formatting, which would be
    // a third of what the page downloads.
    let door = std::fs::read_to_string(dir.join("card/src/mz_door.rs")).expect("mz_door.rs");
    assert!(!door.contains("unsafe {") && !door.contains("format!"));
    let main = r##"use mz_registration_card::{money::Money, registration as rules, registration_card as card};

fn main() {
    let tier = |id: &str, name: &str, minor, note: Option<&str>, remaining| rules::Tier {
        id: id.into(), name: name.into(), amount: Some(Money { minor, currency: "USD".into() }),
        words: String::new(), note: note.map(Into::into), remaining, sold_out: false,
    };
    let given = rules::Props {
        tiers: vec![
            tier("ga", "General admission", 1000, None, None),
            tier("front", "Front <row> & \"more\"", 2550, None, Some(3)),
            tier("early", "Early bird", 500, Some("Ends 'soon'"), Some(0)),
        ],
        locale: "en-ZW".into(), min: 1, max: 10, disabled: false, sending: false,
        words: rules::english(),
    };
    let mut props = card::defaults(&given);
    props.selected = Some("front".into());
    props.quantity = Some(2);
    props.helper = "Doors open at six".into();
    props.action = "/register".into();
    println!("{}", card::html(&props));
}
"##;
    let Some(run) = app(
        &dir,
        "mz-registration-card = { path = \"../card\" }\n",
        main,
    ) else {
        return;
    };
    let expected = std::fs::read_to_string(of.join("registration_card.expected")).expect("card");
    assert_eq!(String::from_utf8_lossy(&run.stdout), expected);

    let (card, folder) = (card.to_str().expect("utf-8"), of.to_str().expect("utf-8"));
    let contract = mz(&["contract", card]);
    assert!(
        contract.status.success() && said(&contract).contains("4 contract clauses, 0 failed"),
        "{}",
        said(&contract)
    );
    let check = mz(&["check", "--agent", card]);
    assert!(check.status.success() && said(&check).contains("\"errors\":0"));
    let all = mz(&["check", folder]);
    assert!(all.status.success(), "{}", said(&all));
}

#[test]
fn an_import_is_read_and_its_mistakes_are_named() {
    let dir = temp("imports");
    write(
        &dir,
        "shop.mz",
        "module shop\n  public enum stock\n    plenty  say \"In stock\"\n    few     say \"A few left\"\n  end\n  public record product\n    field name: text\n    field stock: stock\n    field sizes: map(text, int)\n  end\n  record secret\n    field key: text\n  end\nend module shop\n",
    );
    let component = |imports: &str, ty: &str, view: &str| {
        write(
            &dir,
            "tile.mz",
            &format!(
                "component tile\n{imports}  prop product: {ty}\n  view\n    row\n{view}    end\n  end\n  contract\n    slot is \"tile\"\n  end\nend component tile\n"
            ),
        )
    };
    let check = |file: &Path| said(&mz(&["check", file.to_str().expect("utf-8")]));
    let import = "  import shop\n";
    let slot = "      slot = \"tile\"\n";

    // A record, an enum and its column, and the enum's variant in a condition.
    let good = component(
        import,
        "shop.product",
        &format!(
            "{slot}      stock = product.stock\n      text = \"{{product.name}}: {{product.stock.say}}\"\n      when product.stock is few\n        mark\n          text = \"Hurry\"\n        end\n      end\n"
        ),
    );
    assert!(check(&good).contains("0 errors"), "{}", check(&good));
    let built = build(&good, &dir.join("out"));
    assert!(built.status.success(), "{}", said(&built));

    // An option of an imported enum, asked whether it is one of its variants.
    let maybe = component(
        import,
        "option(shop.stock)",
        &format!(
            "{slot}      when product is none\n        nothing\n      else\n        mark\n          class = \"hurry\" when product is few else \"calm\"\n        end\n      end\n"
        ),
    );
    let built = build(&maybe, &dir.join("maybe"));
    assert!(built.status.success(), "{}", said(&built));

    // Every command that reads a component reads one that imports.
    let good = maybe;
    let path = good.to_str().expect("utf-8");
    let outline = mz(&["outline", path]);
    assert!(
        outline.status.success() && said(&outline).contains("  import shop\n"),
        "{}",
        said(&outline)
    );
    for command in ["hash", "ir"] {
        assert!(mz(&[command, path]).status.success(), "{command}");
    }
    let source = std::fs::read_to_string(&good).expect("tile");
    std::fs::write(
        &good,
        source.replace("  view\n", "  prop as: string\n  view\n"),
    )
    .expect("write");
    let fixed = mz(&["fix", path]);
    assert!(
        fixed.status.success() && said(&fixed).contains("applied 1 exact"),
        "{}",
        said(&fixed)
    );
    assert!(
        std::fs::read_to_string(&good)
            .expect("tile")
            .contains("prop as: text\n")
    );

    for (imports, ty, view, code, words) in [
        ("", "shop.product", "", "MZ0701", "does not import"),
        (import, "shop.secret", "", "MZ1004", "private"),
        (
            import,
            "shop.produce",
            "",
            "MZ0701",
            "no public record or enum `produce`",
        ),
        (
            import,
            "shop.product",
            "      text = product.nam\n",
            "MZ0708",
            "`product.nam`",
        ),
        (
            import,
            "shop.product",
            "      text = product.sizes\n",
            "MZ0711",
            "a view cannot show",
        ),
        ("  import shopp\n", "shop.product", "", "MZ1002", "shopp"),
    ] {
        let said = check(&component(imports, ty, &format!("{slot}{view}")));
        assert!(said.contains(code) && said.contains(words), "{ty}: {said}");
    }
    // The text alone is not enough to check a component that imports.
    let (_, report) = check_with_ast(&std::fs::read_to_string(&good).expect("tile"), "tile.mz");
    assert!(report.diagnostics.iter().any(|d| d.code == "MZ1002"));
}

/// One component inside another: each mistake is named once, where it is written.
#[test]
fn a_component_inside_another_is_checked_against_its_props() {
    let dir = temp("parts");
    for (name, source) in PARTS.into_iter().chain([PRICE]) {
        write(&dir, &format!("{name}.mz"), source);
    }
    let with = |lines: &str, view: &str| {
        let source = format!(
            "component user\n  import chip\n  import frame\n  import given\n  import shop\n  prop body: content\n  prop ghost: bool\n  prop maybe: option(text)\n  prop on_x: event(none)\n{lines}  view\n    row\n      slot = \"user\"\n{view}    end\n  end\n  contract\n    slot is \"user\"\n  end\nend component user\n"
        );
        write(&dir, "user.mz", &source)
    };
    let check = |file: &Path| said(&mz(&["check", "--agent", file.to_str().expect("utf-8")]));
    let chip = |attrs: &str| format!("      chip\n        label = \"x\"\n{attrs}      end\n");
    let frame = |inside: &str| format!("      frame\n        title = \"x\"\n{inside}      end\n");
    let errors = |out: &str| out.matches("\"severity\":\"error\"").count();

    for (view, code, words) in [
        (
            chip("        lable = \"x\"\n"),
            "MZ0708",
            "no prop `lable`; nearest is `label`",
        ),
        (
            chip("        class = \"x\"\n"),
            "MZ0708",
            "its props: `label`, `tone`",
        ),
        (
            "      chip\n      end\n".to_string(),
            "MZ0717",
            "`chip` needs `label: text` — add `label = <value>`",
        ),
        (
            "      chip\n        label = \"x\" when ghost\n      end\n".to_string(),
            "MZ0717",
            "end it with `else <value>`",
        ),
        (chip("        label = \"y\"\n"), "MZ0717", "twice"),
        (
            chip("        count = \"7\"\n"),
            "MZ0711",
            "takes int here, and this is a string",
        ),
        (
            chip("        count = 7.5\n"),
            "MZ0711",
            "takes int here, and this is the float 7.5",
        ),
        (
            chip("        share = 7\n"),
            "MZ0711",
            "takes float here, and this is the int 7",
        ),
        (
            chip("        count = ghost\n"),
            "MZ0711",
            "takes int here, and this is bool",
        ),
        (chip("        on = none\n"), "MZ0711", "which is never none"),
        (
            chip("        note = body\n"),
            "MZ0711",
            "and this is content",
        ),
        (
            chip("        tone = calm\n"),
            "MZ0707",
            "write `chip.chip_tone.calm`",
        ),
        (
            chip("        tone = chip_tone.calm\n"),
            "MZ0707",
            "write `chip.chip_tone`",
        ),
        (
            chip("        tone = chip.chip_tone.clam\n"),
            "MZ0708",
            "has no variant `clam`",
        ),
        (
            chip("        tone = chip.tone\n"),
            "MZ0707",
            "its enums: `chip_tone`",
        ),
        (
            chip("        tone = shop.stock.few\n"),
            "MZ0711",
            "takes chip.chip_tone here",
        ),
        (
            chip("        on_pick = \"x\"\n"),
            "MZ0711",
            "this is a string",
        ),
        (
            chip("        on_pick = on_x\n"),
            "MZ0711",
            "takes event(text) here",
        ),
        (
            "      chip\n        label = maybe\n      end\n".to_string(),
            "MZ0710",
            "may be absent",
        ),
        (
            chip("        row\n        end\n"),
            "MZ0718",
            "has no `content` prop",
        ),
        (
            "      given\n        inside = body\n        body\n      end\n".to_string(),
            "MZ0718",
            "`inside` is given to `given` twice",
        ),
        (
            frame("        row\n        end\n"),
            "MZ0718",
            "more than one `content` prop",
        ),
        (
            frame("        main\n          class = \"x\"\n        end\n"),
            "MZ0718",
            "has no attributes",
        ),
        (
            frame("        main\n        end\n        main\n        end\n"),
            "MZ0718",
            "twice",
        ),
        (
            frame(
                "        main\n          row\n            text = nope\n          end\n        end\n",
            ),
            "MZ0707",
            "`nope`",
        ),
        (
            chip("        note = \"{chip.chip_tone.calm.next.class}\"\n"),
            "MZ0708",
            "only the component that declares `chip.chip_tone`",
        ),
        (
            "      given\n        inside\n        end\n      end\n".to_string(),
            "MZ0718",
            "take the `inside` line",
        ),
        (
            "      shop\n      end\n".to_string(),
            "MZ0718",
            "is a module, which draws nothing",
        ),
    ] {
        let out = check(&with("", &view));
        assert!(
            errors(&out) == 1 && out.contains(code) && out.contains(words),
            "{view}: {out}"
        );
    }
    let out = check(&with("  prop given: content\n", ""));
    assert!(errors(&out) == 1 && out.contains("MZ0704"), "{out}");
    let out = check(&with("  enum given\n    x\n  end\n", ""));
    assert!(errors(&out) == 1 && out.contains("MZ0704"), "{out}");
    let out = check(&with("  prop main: content\n", &frame("        main\n")));
    assert!(out.contains("write `main = main`"), "{out}");

    // An exact fix writes the whole name.
    let user = with("", &chip("        tone = calm\n"));
    let fixed = mz(&["fix", user.to_str().expect("utf-8")]);
    assert!(fixed.status.success(), "{}", said(&fixed));
    assert!(
        std::fs::read_to_string(&user)
            .expect("user")
            .contains("tone = chip.chip_tone.calm\n")
    );

    // What is wrong in a component is said there, and once, whoever draws it.
    let broken = PARTS[1].1.replace("text = label", "text = lable");
    write(&dir, "chip.mz", &broken);
    let out = check(&dir.join("whole.mz"));
    assert!(
        errors(&out) == 1 && out.contains("\"file\":\"chip.mz\"") && out.contains("lable"),
        "{out}"
    );

    // A folder's check says it once too, though two files there draw `chip`.
    let out = said(&mz(&["check", "--agent", dir.to_str().expect("utf-8")]));
    assert!(errors(&out) == 1, "{out}");
    write(&dir, "chip.mz", PARTS[1].1);

    // Two imports with an enum of one name: the prop says which, and nothing else does.
    write(
        &dir,
        "other.mz",
        "component other\n  enum chip_tone\n    calm  class \"x\"\n  end\n  view\n    row\n    end\n  end\nend component other\n",
    );
    let user = |line: &str| {
        write(
            &dir,
            "two.mz",
            &format!(
                "component two\n  import chip\n  import other\n  view\n    row\n{line}      chip\n        label = \"x\"\n        tone = chip_tone.loud\n      end\n    end\n  end\nend component two\n"
            ),
        )
    };
    let out = check(&user(""));
    assert!(
        errors(&out) == 1 && out.contains("write `chip.chip_tone`"),
        "{out}"
    );
    let out = check(&user("      class = chip_tone.calm.class\n"));
    assert!(
        out.contains("`chip.chip_tone` or `other.chip_tone`")
            && errors(&out) == 2
            && out.contains("\"exact_fixable\":1"),
        "{out}"
    );

    // A trap in what is given names that line.
    let odd = write(
        &dir,
        "odd.mz",
        "component traps\n  import chip\n  prop n: int\n  view\n    chip\n      count = 1\n      label = \"{100 / n}\"\n    end\n  end\nend component traps\n",
    );
    let out = build(&odd, &dir.join("odd"));
    assert!(out.status.success(), "{}", said(&out));
    let code = std::fs::read_to_string(dir.join("odd/src/traps.rs")).expect("traps.rs");
    assert!(code.contains(r#"file: "odd.mz", line: 7,"#), "{code}");

    // Only a component draws a component, and none draws itself.
    let file = write(&dir, "m.mz", "module m\n  import given\nend module m\n");
    assert!(check(&file).contains("only another component can draw it"));
    write(
        &dir,
        "b.mz",
        "component b\n  import c\n  view\n    c\n    end\n  end\nend component b\n",
    );
    let c = write(
        &dir,
        "c.mz",
        "component c\n  import b\n  view\n    b\n    end\n  end\nend component c\n",
    );
    let out = check(&c);
    assert!(
        errors(&out) == 1 && out.contains("MZ1003") && out.contains("b -> c -> b"),
        "{out}"
    );
    write(
        &dir,
        "b.mz",
        "component bb\n  view\n    row\n    end\n  end\nend component bb\n",
    );
    let out = check(&c);
    assert!(errors(&out) == 1 && out.contains("MZ1001"), "{out}");
}

#[test]
fn what_does_not_lower_is_said_and_a_trap_names_the_component() {
    let dir = temp("refused");
    for (kind, name) in [("enum", "props"), ("record", "markup")] {
        let inside = if kind == "enum" { "x" } else { "field x: int" };
        let own = write(
            &dir,
            "own.mz",
            &format!(
                "component own\n  {kind} {name}\n    {inside}\n  end\n  view\n    row\n      slot = \"own\"\n    end\n  end\nend component own\n"
            ),
        );
        let out = build(&own, &dir.join("own"));
        assert_eq!(out.status.code(), Some(1));
        assert!(
            said(&out).contains(&format!("`{name}` is a name the lowered component")),
            "{}",
            said(&out)
        );
    }
    let bar = write(
        &dir,
        "bar.mz",
        "component bar\n  view\n    row\n      slot = \"bar\"\n      alert\n        title = \"x\"\n      end\n    end\n  end\nend component bar\n",
    );
    let out = build(&bar, &dir.join("bar"));
    assert_eq!(out.status.code(), Some(1));
    let text = said(&out);
    assert!(
        text.contains("bar.mz:5:7") && text.contains("write `import alert` under"),
        "{text}"
    );
    assert!(!dir.join("bar").exists(), "nothing is written");

    let half = write(
        &dir,
        "half.mz",
        "component half\n  prop of: int\n  view\n    row\n      slot = \"half\"\n      part = \"{100 / of}\"\n    end\n  end\n  contract\n    slot is \"half\"\n  end\nend component half\n",
    );
    let out = build(&half, &dir.join("half"));
    assert!(out.status.success(), "{}", said(&out));
    let code = std::fs::read_to_string(dir.join("half/src/half.rs")).expect("half.rs");
    assert!(
        code.contains(r#"MzAt { file: "half.mz", line: 6, col: 14, text: "100 / given.of" }"#),
        "{code}"
    );
}

/// What the checker asks of the forms that lower.
#[test]
fn the_checker_reads_flags_numbers_content_and_absence() {
    let check = |props: &str, view: &str| {
        let source = format!(
            "component a\n{props}  view\n    row\n      slot = \"a\"\n{view}    end\n  end\n  contract\n    slot is \"a\"\n  end\nend component a\n"
        );
        let (_, report) = check_with_ast(&source, "a.mz");
        report
            .diagnostics
            .iter()
            .map(|d| format!("{} {}", d.code, d.say))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for (props, view) in [
        (
            "  prop hint: option(text)\n",
            "      title = none when hint is none else hint\n",
        ),
        (
            "  prop hint: option(text)\n",
            "      title = \"-\" when hint is none else \"{hint}!\"\n",
        ),
        (
            "  prop on: bool\n",
            "      disabled = on\n      hidden = false when on else true\n",
        ),
        (
            "  prop share: float = 0.5\n",
            "      share = share\n      weight = 1.25\n",
        ),
        (
            "  prop body: content\n",
            "      body\n      when body is none\n        nothing\n      end\n",
        ),
    ] {
        assert_eq!(check(props, view), "", "{view}");
    }
    for (props, view, want) in [
        (
            "",
            "      disabled = \"yes\"\n",
            "MZ0711 `disabled = \"yes\"`",
        ),
        (
            "  prop n: int\n",
            "      hidden = n\n",
            "MZ0711 `hidden = n`",
        ),
        (
            "  prop hint: option(text)\n",
            "      title = hint\n",
            "MZ0710",
        ),
        (
            "  prop hint: option(text)\n",
            "      title = hint when hint is none else \"x\"\n",
            "MZ0710",
        ),
        (
            "  prop share: float = 1\n",
            "      share = share\n",
            "MZ0706",
        ),
        (
            "  prop body: content\n",
            "      text = body\n",
            "MZ0711 `body` is content",
        ),
        ("  prop body: option(content)\n", "", "MZ0703"),
        (
            "  prop body: list(list(content))\n",
            "",
            "MZ0702 `content` is the type of a prop only",
        ),
        ("  prop body: content = none\n", "", "MZ0706"),
    ] {
        let said = check(props, view);
        assert!(said.contains(want), "{view}: {said}");
    }
}
