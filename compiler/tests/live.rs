//! What a component remembers and how it answers a person (RFC-0017 §11).
//!
//! The rule these tests hold every component to: a page that sets what `shown_at` says, where
//! the markup says it is bound, has the markup `html_at` draws for the same state. So a page
//! that only patches can never come to show something else than one drawn afresh.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.parent().expect("the repo").to_path_buf()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mz-live-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn said(out: &Output) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    text(&out.stdout) + &text(&out.stderr)
}

fn mz(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .args(args)
        .output()
        .expect("mz runs")
}

fn build(file: &Path, out: &Path) -> Output {
    let (file, out) = (file.to_str().expect("utf-8"), out.to_str().expect("utf-8"));
    mz(&["build", file, "--out", out, "--lib"])
}

fn has_cargo() -> bool {
    let there = Command::new("cargo").arg("--version").output().is_ok();
    if !there {
        eprintln!("SKIPPED: `cargo` is not on the path");
    }
    there
}

/// A set of tabs: a list that does not change, a `when` and a component that do, two events in
/// one tap, and a `fn` that calls another.
const TABS: &str = r#"component tabs
  import knob
  record tab
    field id: text
    field title: text
  end
  prop tabs: list(tab)
  prop on_open: event(text)
  prop on_close: event(none)
  prop on_send: event(none)
  state open: text = ""
  state more: bool = false
  let count: int = when more
    tabs.length()
  else
    0
  end
  view
    section
      slot = "tabs"
      aria_label = none when more else "Few"
      for each t in tabs at i
        key = t.id
        let chosen: bool = t.id is open
        button
          value = t.id
          aria_pressed = "true" when chosen else "false"
          disabled = chosen
          tap = choose
          text = "{i + 1} {t.title}"
        end
      end
      when more
        paragraph
          text = "More: {count} <{open}>"
        end
        for each n in tabs
          key = n.id
          let same: bool = n.id is open
          mark
            hidden = same
            text = n.title
          end
        end
      end
      knob
        label = "{count}"
        on_tap = on_send
      end
      link
        href = open
        text = "Go"
      end
      mark
        text = open
      end
    end
  end
  fn choose(id: text)
    put(id)
    more = id is not "a"
  end
  fn put(id: text)
    open = id
    emit on_open(id)
    when id is "a"
      emit on_close
    end
  end
  contract
    slot is "tabs"
  end
end component tabs
"#;

/// Names that the module uses itself, a loop in a loop, two loops that count beside each other,
/// a text with the words of a statement in it, and a `fn` that calls itself.
const CLASH: &str = r#"component clash
  record row_data
    field name: text
    field tags: list(text)
  end
  prop rows: list(row_data)
  prop error: text = "e"
  prop on_now: event(int)
  prop heard: event(text)
  prop shape: text = "s"
  state out: int = 0
  state at: text = "emit at ## not a note"
  state values: list(text) = []
  state held: bool = false
  let given: text = "{shape}{out}"
  let count_1: int = out * 2
  let came_2: int = count_1 + 1
  let page: text = when held
    "{error} \"q\" \{b\}"
  else
    "no"
  end
  view
    section
      slot = "clash"
      shape = shape
      ready = begin
      title = given
      for each r in rows at i
        key = r.name
        let here: text = "{i}{r.name}{out}"
        let many: int = r.tags.length()
        row
          id = here
          count = many
          for each t in r.tags at j
            key = t
            let both: int = i * 10 + j + many + count_1
            let same: bool = t in values
            button
              value = t
              label = both
              aria_pressed = "true" when same else "false"
              tap = toggle
              text = "{t} {both} {came_2}"
            end
          end
        end
      end
      for each r in rows at i
        key = r.name
        mark
          title = i
          text = at
        end
      end
      entry
        value = at
        input = typed
      end
      form
        submit = send
        button
          type = "submit"
          disabled = held
          text = page
        end
      end
    end
  end
  fn toggle(name: text)
    when name in values
      var kept: list(text) = []
      for each v in values
        when v is not name
          kept.push(v)
        end
      end
      values = kept
      bump(1)
      bump(2)
    else
      values.push(name)
      bump(0 - 1)
    end
    emit heard("emit {name}")
  end
  fn bump(by: int)
    out = out + by
    when by is 0
      return
    end
    when by > 1
      bump(by - 1)
    end
    emit on_now(out)
  end
  fn typed(words: text)
    at = words
    ## emit heard("no")
  end
  fn send
    held = not held
    emit heard("{out}")
  end
  fn begin
    send()
  end
  contract
    slot is "clash"
  end
end component clash
"#;

/// Sets of pictures, and whether a browser opens every one. The rule in the components this compiler
/// writes is held to them here, and the one in Rust where its own test is (`src/run/component.rs`).
const SETS: &[(&str, bool)] = &[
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
];

/// Pictures that may not come, several sizes of each, and what an app adds: to some of them, and
/// once for them all.
const PHOTOS: &str = r#"component photos
  record photo
    field id: text
    field src: text
    field sizes: option(text)
  end
  prop photos: list(photo)
  ## What the app adds under each picture, in the same order.
  prop under: list(content)
  prop foot: content
  prop on_gone: event(text)
  ## The pictures that did not come.
  state gone: list(int) = []
  let all: int = photos.length()
  let left: int = all - gone.length()
  view
    section
      slot = "photos"
      for each one in photos at i
        key = one.id
        let extra: content = under[i]
        let lost: bool = i in gone
        figure
          look = "plain" when lost else "covered"
          picture
            src = one.src
            srcset = none when one.sizes is none else one.sizes
            alt = one.id
            hidden = lost
            value = i
            failed = missing
          end
          when extra is none
            nothing
          else
            figure_caption
              extra
              mark
                text = "{left} of {all}"
              end
            end
          end
        end
      end
      when foot is none
        paragraph
          text = "{left} left"
        end
      else
        row
          foot
          mark
            text = "{left} left, and more"
          end
        end
      end
      paragraph
        text = left
      end
    end
  end
  fn missing(at: int)
    when not (at in gone)
      gone.push(at)
      let one = photos[at]
      when one is not none
        emit on_gone(one.id)
      end
    end
  end
  contract
    slot is "photos"
  end
end component photos
"#;

const SHEET: &str = "component sheet\n  prop rules: text\n  view\n    style\n      slot = \"sheet\"\n      text = rules\n    end\n  end\n  contract\n    slot is \"sheet\"\n  end\nend component sheet\n";

const KNOB: &str = "component knob\n  prop label: text\n  prop on_tap: event(none)\n  prop more: attrs\n  view\n    button\n      slot = \"knob\"\n      tap = on_tap\n      more\n      text = label\n    end\n  end\n  contract\n    slot is \"knob\"\n  end\nend component knob\n";

/// A page, as far as a test needs one: it reads the markup these components write, and sets each
/// bound value as the page's script does.
const PAGE: &str = r##"#![allow(unused_assignments)]
fn attrs(tag: &str) -> (String, Vec<(String, String)>) {
    let mut rest = tag;
    let end = rest.find(' ').unwrap_or(rest.len());
    let name = rest[..end].to_string();
    rest = &rest[end..];
    let mut out = Vec::new();
    while let Some(at) = rest.find("=\"") {
        let stop = at + 2 + rest[at + 2..].find('"').unwrap();
        out.push((rest[..at].trim().to_string(), rest[at + 2..stop].to_string()));
        rest = &rest[stop + 1..];
    }
    (name, out)
}

fn escaped(text: &str) -> String {
    text.replace('&', "&#38;").replace('<', "&#60;").replace('>', "&#62;")
        .replace('"', "&#34;").replace('\'', "&#39;")
}

/// The markup with each bound value set, and its attributes in the order of their names.
fn patched(html: &str, values: &[String]) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let end = at + rest[at..].find('>').unwrap();
        let tag = &rest[at + 1..end];
        rest = &rest[end + 1..];
        if tag.starts_with('/') || tag.starts_with('!') {
            out.push_str(&format!("<{tag}>"));
            continue;
        }
        let (name, mut all) = attrs(tag);
        let bound = all.iter().find(|(n, _)| n == "data-bind").map(|(_, v)| v.clone());
        let mut text = None;
        for bind in bound.iter().flat_map(|b| b.split(' ')) {
            let (what, at) = bind.split_once(":v.").unwrap();
            let value = &values[at.parse::<usize>().unwrap()];
            if what == "text" {
                text = Some(escaped(&value[1..]));
                continue;
            }
            all.retain(|(n, _)| n != what);
            match value.as_bytes()[0] {
                b't' => all.push((what.to_string(), escaped(&value[1..]))),
                b'1' => all.push((what.to_string(), String::new())),
                _ => {}
            }
        }
        all.sort();
        out.push_str(&format!("<{name}"));
        for (n, v) in all {
            out.push_str(&format!(" {n}=\"{v}\""));
        }
        out.push('>');
        if let Some(text) = text {
            out.push_str(&text);
            rest = &rest[rest.find('<').unwrap()..];
        }
    }
    out + rest
}
"##;

/// What each component is taken through, after `PAGE`.
const HANDS: &str = r##"
macro_rules! walk {
    ($name:literal, $part:path, $props:expr, $start:expr, [$($does:expr),* $(,)?]) => {{
        use $part as part;
        let props = $props;
        let mut now = $start(&props);
        let mut html = part::html(&props);
        let mut shape = part::shown_at(&props, &now).shape;
        assert_eq!(html, part::html_at(&props, &now));
        $(
            let does: &dyn Fn(&part::Props, &part::State) -> part::Answer = &$does;
            now = does(&props, &now).now;
            let shown = part::shown_at(&props, &now);
            let fresh = part::html_at(&props, &now);
            if shown.shape == shape {
                html = patched(&html, &shown.values);
            } else {
                html = fresh.clone();
                shape = shown.shape.clone();
            }
            assert_eq!(patched(&html, &shown.values), patched(&fresh, &shown.values), $name);
            assert_eq!(html_sorted(&html), html_sorted(&fresh), $name);
        )*
    }};
}

/// The same markup with the attributes of each element in order.
fn html_sorted(html: &str) -> String {
    patched(&html.replace(" data-bind=\"", " data-was=\""), &[])
}

fn tabs() {
    use mz_tabs::tabs as it;
    let tab = |id: &str, title: &str| it::Tab { id: id.into(), title: title.into() };
    let mut props = it::defaults();
    props.tabs = vec![tab("a", "A <b>"), tab("b", "B & \"c\""), tab("javascript:x", "'")];
    let pick = |id: &'static str| move |p: &it::Props, s: &it::State| it::choose(p, s, id);
    walk!("tabs", mz_tabs::tabs, props.clone(), it::start,
        [pick("a"), pick("b"), pick("javascript:x"), pick("b"), pick("a"), pick("zz"), pick("a")]);
    // A `fn` that calls another has what that one changed, and what it told the app.
    let now = it::start(&props);
    let came = it::choose(&props, &now, "a");
    assert_eq!((came.now.open.as_str(), came.now.more), ("a", false));
    assert_eq!((came.on_open.as_deref(), came.on_close, came.on_send), (Some("a"), true, false));
    let came = it::choose(&props, &now, "b");
    assert_eq!((came.now.more, came.on_open.as_deref(), came.on_close), (true, Some("b"), false));
}

fn deck() {
    use mz_card_deck::card_deck as it;
    for many in 0..6 {
        let card = |i| it::Markup { html: format!("<p>{i}</p>") };
        let mut props = it::defaults("Cities");
        props.card = (0..many).map(card).collect();
        walk!("deck", mz_card_deck::card_deck, props, it::start,
            [it::stack, it::forward, it::forward, it::forward, it::back, it::back,
             |p, s| it::swiped(p, s, -40), |p, s| it::swiped(p, s, 39), |p, s| it::swiped(p, s, 99)]);
    }
    let mut props = it::Props { label: "Cities".to_string(), ..it::Props::default() };
    assert_eq!(props, it::defaults("Cities"));
    props.card = (0..3).map(|i| it::Markup { html: i.to_string() }).collect();
    let now = it::stack(&props, &it::start(&props)).now;
    let back = it::back(&props, &now);
    assert_eq!((back.now.front, back.on_changed), (2, Some(2)));
    let still = it::swiped(&props, &back.now, 12);
    assert_eq!((still.now.front, still.on_changed), (2, None));
    // Before the page can answer the cards are a row, with every one of them in reach.
    let (before, after) = (it::html(&props), it::html_at(&props, &now));
    assert!(!before.contains("data-place=\"") && !before.contains(" inert="));
    assert!(after.contains("data-place=\"front\"") && after.matches(" inert=").count() == 2);
}

fn clash() {
    use mz_clash::clash as it;
    let row = |name: &str, tags: &[&str]| it::RowData {
        name: name.into(), tags: tags.iter().map(|t| t.to_string()).collect(),
    };
    let mut props = it::defaults();
    props.rows = vec![row("a", &["x", "y"]), row("b<", &["z", "'x"]), row("c", &[])];
    let tap = |t: &'static str| move |p: &it::Props, s: &it::State| it::toggle(p, s, t);
    walk!("clash", mz_clash::clash, props.clone(), it::start,
        [it::begin, tap("x"), tap("z"), tap("x"), |p, s| it::typed(p, s, "\"<&"), it::send, tap("'x"), tap("x")]);
    // Twice, so that it is taken out again and both calls of `bump` count.
    let once = it::toggle(&props, &it::start(&props), "x").now;
    let came = it::toggle(&props, &once, "x");
    assert_eq!((came.now.out, came.now.values.len()), (3, 0));
    assert_eq!((came.on_now, came.heard.as_deref()), (Some(3), Some("emit x")));
}

fn card() {
    use mz_registration_card::{money::Money, registration as rules, registration_card as it};
    let tier = |id: &str, minor: Option<i64>, remaining| rules::Tier {
        id: id.into(), name: format!("<{id}>"), amount: minor.map(|minor| Money { minor, currency: "USD".into() }),
        words: "Separate".into(), note: None, remaining, sold_out: false,
    };
    let given = rules::Props {
        tiers: vec![tier("a", Some(500), None), tier("b", Some(0), Some(3)), tier("c", None, None), tier("d", Some(1), Some(0))],
        locale: "en-ZW".into(), min: 1, max: 5, disabled: false, sending: false, words: rules::english(),
    };
    let pick = |id: &'static str| move |p: &it::Props, s: &it::State| it::choose(p, s, id);
    let typed = |n: &'static str| move |p: &it::Props, s: &it::State| it::set_to(p, s, n);
    walk!("card", mz_registration_card::registration_card, it::defaults(&given), it::start,
        [it::add, it::add, pick("b"), it::add, it::add, pick("d"), pick("c"), typed("4"), typed("x"),
         typed("99999999999999999999"), it::take, it::send, pick("a")]);
    let props = it::defaults(&given);
    let came = it::add(&props, &it::start(&props));
    assert_eq!(came.now.said, "Quantity 2, US$10.00");
    assert_eq!(came.on_change.map(|c| (c.tier, c.quantity)), Some((Some("a".into()), 2)));
    assert!(it::send(&props, &came.now).on_send.is_some());
    let mut none = given.clone();
    none.tiers.clear();
    let props = it::defaults(&none);
    assert!(it::html(&props).contains("No tickets yet"));
    assert!(it::send(&props, &it::start(&props)).on_send.is_none());
}

/// What a page that has only the markup works out, from the props on it, is what is worked out from
/// the whole of them: what the app added is there, or it is not.
fn photos() {
    use mz_photos::photos as it;
    let photo = |id: &str, src: &str, sizes: Option<&str>| it::Photo {
        id: id.into(), src: src.into(), sizes: sizes.map(str::to_owned),
    };
    let content = |html: &str| it::Markup { html: html.into() };
    for foot in ["", "<b>\"foot\"</b>"] {
        let mut props = it::defaults();
        props.photos = vec![photo("a", "/a.jpg", None), photo("b", "/b.jpg", Some("/b.jpg 2x")), photo("c", "javascript:x", None)];
        props.under = vec![content(""), content("<i>under b</i>")];
        props.foot = content(foot);
        let gone = |i: i64| move |p: &it::Props, s: &it::State| it::missing(p, s, i);
        walk!("photos", mz_photos::photos, props.clone(), it::start, [gone(1), gone(1), gone(0), gone(9)]);
        let came = it::missing(&props, &it::start(&props), 1);
        assert_eq!((came.now.gone.as_slice(), came.on_gone.as_deref()), ([1].as_slice(), Some("b")));
        let html = mz_photos::page(&props, "/p.wasm");
        assert!(html.contains("<i>under b</i>") && html.contains("data-value=\"1\" data-on-error=\"missing\""), "{html}");
        assert!(!html.contains("javascript:x\" alt"), "{html}");
        let told = html.split("data-core-props=\"").nth(1).unwrap().split('"').next().unwrap();
        let told = told.replace("&#34;", "\"").replace("&#60;", "<").replace("&#62;", ">").replace("&#39;", "'").replace("&#38;", "&");
        assert!(!told.contains("under b") && !told.contains("foot\\"), "{told}");
        let said = mz_photos::step(&format!(r#"{{"props":{told},"action":{{"do":"missing","value":"1"}}}}"#));
        let values: Vec<String> = it::shown_at(&props, &came.now).values.iter().map(|v| match v.as_bytes()[0] {
            b't' => format!("\"{}\"", &v[1..]),
            b'1' => "true".into(),
            b'0' => "false".into(),
            _ => "null".into(),
        }).collect();
        assert!(said.starts_with(&format!(r#"{{"view":{{"v":[{}]}}"#, values.join(","))), "{said}\n{values:?}");
    }
    // Where a host has a place for some of them only, each is still beside its own picture.
    let drawn = mz_photos::draw(r#"{"props":{"photos":[{"id":"a","src":"/a"},{"id":"b","src":"/b"},{"id":"c","src":"/c"}]},"slots":["under-3","under-1","under-0","under-x","other-2"]}"#);
    let places: Vec<&str> = drawn.split("<figure").skip(1).map(|f| if f.contains("slot:under-1") { "1" } else if f.contains("slot:under-3") { "3" } else if f.contains("mzizi-slot") { "?" } else { "-" }).collect();
    assert_eq!(places, ["1", "-", "3"], "{drawn}");
    // Every address of a set is one a browser opens, or none of them is written.
    let mut props = it::defaults();
    for (set, opens) in SETS {
        props.photos = vec![photo("a", "/a.jpg", Some(set))];
        assert_eq!(it::html(&props).contains(" srcset=\""), *opens, "{set:?}");
    }
}

/// A stylesheet is written as it is, or left out whole where it could leave its element or fetch.
fn sheet() {
    use mz_sheet::sheet as it;
    for (rules, whole) in [
        (":root > a{--x:'1';content:\"&\"}", true),
        ("a{overscroll-behavior:none}", true),
        ("a{}</style><script>x()</script>", false),
        ("<!-- a{}", false),
        ("a{b:URL(//x)}", false),
        ("@Import 'x';", false),
        ("a{b:-webkit-image-set('x' 1x)}", false),
        ("a{b:\\75rl(x)}", false),
    ] {
        let inside = if whole { rules } else { "" };
        assert_eq!(it::html(&it::defaults(rules)), format!("<style data-slot=\"sheet\">{inside}</style>"), "{rules}");
    }
}

/// What a page's script says to a component and hears back, both of them JSON.
fn door() {
    let given = r#"{"label":"Cities","card":[{},{}]}"#;
    let step = |rest: &str| mz_card_deck::step(&format!(r#"{{"props":{given}{rest}}}"#));
    assert_eq!(
        step(""),
        r#"{"view":{"v":[null,false,null,false,"1 of 2"]},"state":{"front":0,"stacked":false},"event":null,"with":null,"say":null}"#
    );
    let now = r#","state":{"front":0,"stacked":true}"#;
    assert_eq!(
        step(&format!(r#"{now},"action":{{"do":"forward"}}"#)),
        r#"{"view":{"v":["next",true,"front",false,"2 of 2"]},"state":{"front":1,"stacked":true},"event":"changed","with":1,"say":null}"#
    );
    // What is no number is not taken, and nothing changes.
    let unread = step(&format!(r#"{now},"action":{{"do":"swiped","value":"far"}}"#));
    assert!(unread.contains(r#""front":0"#) && unread.contains(r#""event":null"#), "{unread}");
    for wrong in [
        step(r#","action":{"do":"erase"}"#),
        // One that only another `fn` calls is not a page's to call.
        step(r#","action":{"do":"turn","value":"1"}"#),
        mz_card_deck::step("{"),
        mz_card_deck::step("{}"),
        step(r#","state":{"front":"x"}"#),
    ] {
        assert!(wrong.starts_with(r#"{"error":""#), "{wrong}");
    }
    // Two events in one tap, and new elements where there are others now.
    let tabs = r#"{"props":{"tabs":[{"id":"a","title":"A"},{"id":"b","title":"B"}]},"action":{"do":"choose","value":"a"}}"#;
    let said = mz_tabs::step(tabs);
    assert!(said.contains(r#""event":"open","with":"a","then":[{"event":"close","with":null}]"#), "{said}");
    assert!(!said.contains(r#""html""#), "{said}");
    let said = mz_tabs::step(&tabs.replace(r#""value":"a""#, r#""value":"b""#));
    assert!(said.contains(r#""html":"<button"#), "{said}");

    // A place for what the app draws, and the props the page's script needs again.
    let drawn = mz_card_deck::draw(r#"{"props":{"label":"\"C\" \u003cb>"},"slots":["card-1","card-2"],"src":"/deck.wasm"}"#);
    for part in [
        "<!--mzizi-slot:card-1-->", "<!--mzizi-slot:card-2-->",
        r#"data-core=\"card-deck\" data-core-src=\"/deck.wasm\""#,
        r#"aria-label=\"&#34;C&#34; &#60;b&#62;\""#,
        "&#34;card&#34;:[{&#34;html&#34;:&#34; &#34;},{&#34;html&#34;:&#34; &#34;}]",
    ] {
        assert!(drawn.contains(part), "{part}: {drawn}");
    }
    // What an app adds goes on the element, and what would run or restyle does not.
    let added = mz_input::draw(r#"{"props":{"type":"email","required":true,"disabled":false,"data-x":"\"'<","onfocus":"x()","style":"x","data-on-click":"x","data-bind":"x","formaction":"javascript:x"}}"#);
    assert_eq!(
        added,
        r#"{"html":"<input data-slot=\"input\" data-portal=\"https://mzizi.dev/components/input\" data-x=\"&#34;&#39;&#60;\" required=\"\" type=\"email\">"}"#
    );
}

fn main() {
    tabs();
    deck();
    clash();
    card();
    photos();
    sheet();
    door();
}
"##;

#[test]
fn a_page_that_sets_what_changed_shows_what_is_drawn_afresh() {
    if !has_cargo() {
        return;
    }
    let dir = temp("hands");
    std::fs::write(dir.join("tabs.mz"), TABS).expect("write");
    std::fs::write(dir.join("knob.mz"), KNOB).expect("write");
    std::fs::write(dir.join("clash.mz"), CLASH).expect("write");
    std::fs::write(dir.join("photos.mz"), PHOTOS).expect("write");
    std::fs::write(dir.join("sheet.mz"), SHEET).expect("write");
    let parts = root().join("examples/components");
    let mut deps = String::new();
    for (name, file) in [
        ("tabs", dir.join("tabs.mz")),
        ("clash", dir.join("clash.mz")),
        ("photos", dir.join("photos.mz")),
        ("sheet", dir.join("sheet.mz")),
        ("card_deck", parts.join("parts/card_deck.mz")),
        ("input", parts.join("parts/input.mz")),
        (
            "registration_card",
            parts.join("registration/registration_card.mz"),
        ),
    ] {
        let out = build(&file, &dir.join(name));
        assert!(out.status.success(), "{}", said(&out));
        // A crate that takes this one in may promise Rust 1.85, which has no `if let … && …`.
        for rust in std::fs::read_dir(dir.join(name).join("src")).expect("its source") {
            let rust = std::fs::read_to_string(rust.expect("a file").path()).expect("text");
            assert!(!rust.contains("&& let "), "{name}: a chain of `let`s");
        }
        let package = name.replace('_', "-");
        deps.push_str(&format!("mz-{package} = {{ path = \"../{name}\" }}\n"));
    }
    let app = dir.join("app");
    std::fs::create_dir_all(app.join("src")).expect("app");
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\n{deps}"
    );
    std::fs::write(app.join("Cargo.toml"), manifest).expect("write");
    std::fs::write(
        app.join("src/main.rs"),
        format!("{PAGE}{HANDS}\nconst SETS: &[(&str, bool)] = &{SETS:?};\n"),
    )
    .expect("write");
    let cargo = |args: &[&str], at: &Path| {
        Command::new("cargo")
            .args(args)
            .current_dir(at)
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .expect("cargo runs")
    };
    let run = cargo(&["run", "--quiet", "--offline"], &app);
    assert!(run.status.success(), "{}", said(&run));
    // What a page loads is built from the same crate. CI builds it for a page and calls it.
    let page = cargo(
        &["check", "--quiet", "--offline", "--features", "page"],
        &dir.join("card_deck"),
    );
    assert!(page.status.success(), "{}", said(&page));
}

/// A component with a `state`, a `let` and a `fn`, and one thing in it changed.
fn checked(change_number: usize, change: (&str, &str)) -> String {
    let good = r#"component a
  prop names: list(text)
  prop parts: list(content)
  prop more: attrs
  prop on_pick: event(text)
  state open: int = 0
  let next: int = open + 1
  view
    section
      slot = "a"
      swipe = by
      ready = begin
      more
      for each n in names at i
        key = n
        let here: bool = i is open
        button
          value = n
          hidden = here
          tap = pick
          text = n
        end
      end
      mark
        text = "{next}"
      end
      entry
        value = open
        change = go
      end
    end
  end
  fn pick(name: text)
    emit on_pick(name)
    go(0)
  end
  fn go(to: int)
    open = to
  end
  fn by(pixels: int)
    go(open + pixels)
  end
  fn begin
    open = 1
  end
  contract
    slot is "a"
  end
end component a
"#;
    assert!(good.contains(change.0), "{}", change.0);
    let source = good.replacen(change.0, change.1, 1);
    let file = temp(&format!("checked-{change_number}")).join("a.mz");
    std::fs::write(&file, source).expect("write");
    let out = said(&mz(&["check", file.to_str().expect("utf-8")]));
    let _ = std::fs::remove_dir_all(file.parent().expect("a folder"));
    out
}

#[test]
fn what_a_component_remembers_and_does_is_checked() {
    let right = checked(0, ("component a", "component a"));
    assert!(right.contains("0 errors"), "{right}");
    let wrong = [
        // What a page cannot do.
        (
            "    section\n      slot",
            "    when names is none\n      nothing\n    else\n    section\n      slot",
            "[MZ02",
        ),
        (
            "      mark\n        text = \"{next}\"\n      end",
            "      mark\n        swipe = by\n        text = \"{next}\"\n      end",
            "[MZ0719] `swipe = by` is for the whole of `a`",
        ),
        (
            "      mark\n        text = \"{next}\"\n      end",
            "      mark\n        ready = begin\n      end",
            "[MZ0719] `ready = begin` is for the whole of `a`",
        ),
        ("ready = begin", "ready = go", "[MZ0719] `ready = go`"),
        (
            "fn by(pixels: int)",
            "fn by(pixels: text)",
            "[MZ0719] `swipe = by`",
        ),
        ("          value = n\n", "", "[MZ0719] `tap = pick`"),
        (
            "fn go(to: int)",
            "fn go(to: list(int))",
            "a control holds text, so the `fn` it is wired to",
        ),
        // What is written wrong.
        (
            "state open: int = 0",
            "state open = 0",
            "[MZ0719] `state open` needs its type",
        ),
        (
            "state open: int = 0",
            "state open: int",
            "[MZ0719] `state open: int` needs a value",
        ),
        (
            "state open: int = 0",
            "state open: content = 0",
            "[MZ0719] `state open` cannot be content",
        ),
        (
            "state open: int = 0",
            "state open: int = next",
            "[MZ0719] a `state` starts from the props",
        ),
        ("state open: int = 0", "state open: int = \"0\"", "MZ0711"),
        (
            "let next: int = open + 1",
            "let next: int = opne + 1",
            "error [MZ0707] `opne`",
        ),
        ("    open = to\n", "    opne = to\n", "MZ0923"),
        ("    open = to\n", "    next = to\n", "MZ0922"),
        (
            "fn go(to: int)",
            "fn go(to: int, by: int)",
            "[MZ0719] `fn go` takes what its control holds",
        ),
        ("    emit on_pick(name)", "    emit on_pick(open)", "MZ0715"),
        // A `for each`.
        ("names at i", "names at names", "[MZ0713] `at names`"),
        (
            "let here: bool = i is open",
            "let n: bool = i is open",
            "[MZ0713] `let n` reuses a name",
        ),
        (
            "let here: bool = i is open",
            "let here: bool = i is \"x\"",
            "[MZ0",
        ),
        (
            "          text = n\n        end\n",
            "          text = n\n        end\n        let late: int = i\n",
            "[MZ0719] `let late` comes before the elements",
        ),
        (
            "let here: bool = i is open",
            "let here: bool = i is open\n        let part: content = parts[n]",
            "[MZ0719] `let part: content` is one of a list",
        ),
        (
            "let here: bool = i is open",
            "let here: bool = i is open\n        let part: content = names[i]",
            "[MZ0719] `let part: content` is one of a list",
        ),
        (
            "let here: bool = i is open",
            "let here: bool = i is open\n        let part: content = parts[i + 1]",
            "[MZ0719] `let part: content` is one of a list",
        ),
        (
            "let next: int = open + 1",
            "let next: content = parts[0]",
            "[MZ0719] `let next` cannot be content",
        ),
        // A picture that does not come.
        (
            "tap = pick",
            "failed = pick",
            "[MZ0719] `failed = pick` — only a `picture`",
        ),
        (
            "      mark\n        text = \"{next}\"\n      end",
            "      picture\n        src = \"/a\"\n        failed = go\n      end",
            "[MZ0719] `failed = go` — `fn go` takes what this holds",
        ),
        // A stylesheet.
        (
            "      mark\n        text = \"{next}\"\n      end",
            "      style\n        text = \"{next}\"\n      end",
            "[MZ0721] this stylesheet changes with a `state`",
        ),
        (
            "      mark\n        text = \"{next}\"\n      end",
            "      style\n        slot = \"x\"\n      end",
            "[MZ0721] a `style` with no `text`",
        ),
        (
            "      mark\n        text = \"{next}\"\n      end",
            "      style\n        text = \"a\"\n        mark\n          text = \"b\"\n        end\n      end",
            "[MZ0721] a `style` holds a stylesheet and no elements",
        ),
        // What an app adds.
        (
            "prop more: attrs",
            "prop more: attrs allow \"onclick\"",
            "MZ0720",
        ),
        (
            "prop more: attrs",
            "prop more: attrs allow \"style\"",
            "MZ0720",
        ),
        (
            "prop more: attrs",
            "prop more: attrs allow \"data-on-*\"",
            "MZ0720",
        ),
        ("      more\n", "", "MZ0720"),
        ("      more\n", "      more\n      more\n", "MZ0720"),
        (
            "prop more: attrs",
            "prop more: attrs\n  prop other: attrs",
            "MZ0720",
        ),
    ];
    let mut missed = Vec::new();
    for (i, (from, to, want)) in wrong.into_iter().enumerate() {
        let said = checked(i + 1, (from, to));
        if !said.contains(want) {
            missed.push(format!("{to}\nwants {want}\nhas {said}"));
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

#[test]
fn a_component_that_answers_is_not_drawn_inside_another() {
    let dir = temp("inside");
    std::fs::write(dir.join("tabs.mz"), TABS).expect("write");
    std::fs::write(dir.join("knob.mz"), KNOB).expect("write");
    let outer = |view: &str| {
        let file = dir.join("outer.mz");
        let source = format!(
            "component outer\n  import tabs\n  import knob\n  prop body: content\n  view\n    row\n      slot = \"outer\"\n{view}    end\n  end\n  contract\n    slot is \"outer\"\n  end\nend component outer\n"
        );
        std::fs::write(&file, source).expect("write");
        said(&mz(&["check", file.to_str().expect("utf-8")]))
    };
    let wrong = outer("      tabs\n      end\n");
    assert!(
        wrong.contains("MZ0719") && wrong.contains("take it as a `content` prop"),
        "{wrong}"
    );
    // One that only tells the app is, and takes what it has no prop for as an attribute.
    let right =
        outer("      body\n      knob\n        label = \"x\"\n        data_x = \"1\"\n      end\n");
    assert!(right.contains("0 errors"), "{right}");
    let refused = outer("      knob\n        label = \"x\"\n        style = \"1\"\n      end\n");
    assert!(refused.contains("MZ0708"), "{refused}");
}

/// A folder of components is one library, where each answers as it does in a library of its own.
#[test]
fn a_folder_of_components_is_one_library() {
    let dir = temp("folder");
    let (one, two) = (dir.join("One of 2"), dir.join("wrong"));
    for d in [&one, &two] {
        std::fs::create_dir_all(d).expect("dir");
    }
    let of = root().join("examples/components");
    for file in [
        "parts/card_deck.mz",
        "parts/deck.mz",
        "parts/icon.mz",
        "parts/icons.mz",
        "parts/checkbox.mz",
        "parts/texts.mz",
    ] {
        let to = one.join(Path::new(file).file_name().expect("name"));
        std::fs::copy(of.join(file), to).expect("copy");
    }
    std::fs::write(one.join("tabs.mz"), TABS).expect("write");
    std::fs::write(one.join("knob.mz"), KNOB).expect("write");
    let out = build(&one, &dir.join("all"));
    assert!(out.status.success(), "{}", said(&out));
    assert!(
        said(&out).contains("built 5 components of `one_of_2`"),
        "{}",
        said(&out)
    );

    // Nothing is built from a folder with a mistake, and one that two files reach is said once.
    let empty = build(&two, &dir.join("no"));
    assert_eq!(empty.status.code(), Some(2), "{}", said(&empty));
    let badge = |name: &str, class: &str| {
        let source = format!(
            "component badge\n  view\n    mark\n      slot = \"badge\"\n      class = \"{class}\"\n    end\n  end\n  contract\n    slot is \"badge\"\n  end\nend component badge\n"
        );
        std::fs::write(two.join(name), source).expect("write");
    };
    badge("badge.mz", "a");
    badge("other.mz", "b");
    let twice = build(&two, &dir.join("no"));
    assert_eq!(twice.status.code(), Some(1));
    assert!(
        said(&twice).contains("two files in") && said(&twice).contains("are `badge`"),
        "{}",
        said(&twice)
    );
    std::fs::write(
        two.join("words.mz"),
        "module words\n  public fn a(): int\n    return \"x\"\n  end fn a\nend module words\n",
    )
    .expect("write");
    for (file, name) in [("one.mz", "one"), ("two.mz", "two")] {
        let source = format!(
            "component {name}\n  import words\n  view\n    mark\n      slot = \"{name}\"\n    end\n  end\n  contract\n    slot is \"{name}\"\n  end\nend component {name}\n"
        );
        std::fs::write(two.join(file), source).expect("write");
    }
    let wrong = said(&build(&two, &dir.join("no")));
    assert_eq!(wrong.matches("words.mz:").count(), 1, "{wrong}");
    assert!(
        wrong.contains("1 project errors") && !dir.join("no").exists(),
        "{wrong}"
    );

    if !has_cargo() {
        return;
    }
    let mut deps = String::from("mz-one-of-2 = { path = \"../all\" }\n");
    for name in ["card_deck", "tabs"] {
        let out = build(&one.join(format!("{name}.mz")), &dir.join(name));
        assert!(out.status.success(), "{}", said(&out));
        let package = name.replace('_', "-");
        deps.push_str(&format!("mz-{package} = {{ path = \"../{name}\" }}\n"));
    }
    let app = dir.join("app");
    std::fs::create_dir_all(app.join("src")).expect("app");
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\n{deps}"
    );
    std::fs::write(app.join("Cargo.toml"), manifest).expect("write");
    std::fs::write(app.join("src/main.rs"), FOLDER).expect("write");
    let run = Command::new("cargo")
        .args(["run", "--quiet", "--offline"])
        .current_dir(&app)
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("cargo runs");
    assert!(run.status.success(), "{}", said(&run));
}

const FOLDER: &str = r##"use mz_one_of_2 as all;

fn main() {
    assert_eq!(all::PARTS, ["card-deck", "checkbox", "icon", "knob", "tabs"]);
    let deck = r#"{"props":{"label":"Cities","card":[{},{}]},"slots":["card"],"src":"/all.wasm"}"#;
    assert_eq!(all::draw("card-deck", deck), mz_card_deck::draw(deck));
    let next = r#"{"props":{"label":"Cities","card":[{},{}]},"action":{"do":"next"}}"#;
    assert_eq!(all::step("card-deck", next), mz_card_deck::step(next));
    let tabs = r#"{"props":{"tabs":[{"id":"a","title":"A <b>"},{"id":"b","title":"B"}]}}"#;
    assert!(all::draw("tabs", tabs).starts_with("{\"html\":\"<"), "{}", all::draw("tabs", tabs));
    assert_eq!(all::draw("tabs", tabs), mz_tabs::draw(tabs));
    assert_eq!(all::step("tabs", tabs), mz_tabs::step(tabs));
    // One that answers nobody has no step, and neither has one that is not there.
    assert!(all::draw("checkbox", r#"{"props":{"label":"Yes","name":"yes"}}"#).starts_with("{\"html\":\"<"));
    for (part, said) in [("checkbox", all::step("checkbox", "{}")), ("nope", all::draw("nope", "{}"))] {
        assert_eq!(said, format!("{{\"error\":\"there is no `{part}` here\"}}"));
    }
}
"##;
