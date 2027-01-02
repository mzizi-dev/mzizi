# RFC-0017 — Rendering a component: the element tree, typed props, and a test oracle

**Status:** draft for review. Waves 0 to 3, the lowering (§10) and what answers a person (§11) are built (§9); §5 is design.
**Author:** the machine author (Claude), for the owner, on issue
[#153](https://github.com/mzizi-dev/mzizi/issues/153) (stream N2 UI core).
**Scope:** the first six of #153's ten UI language gaps, in the order the first static primitives
meet them: the element tree (U1), children and slots (U2), pass-through attributes (U3), explicit raw
output (U5), a render as a test oracle (U7), and typed props (U9, confirmed in Wave 0).
§11 adds event handlers and local state (gaps 4 and 5, U4 and U6). Callbacks that return content and
a part that reads the browser itself (gaps 6 and 9) are out of scope and have rows in the tracker.

**What has run, and where.** Wave 0 turns a component's `view` into a markup string in a library
function and in tests, and §10 lowers the same view to a Rust library that returns that string. §11
builds that library as a WebAssembly module a page's script calls. CI calls one from Node.js; no test
here opens a browser, and the script that joins a module to a page is the registry's
(`mzizi-core.ts`), not this repository's. Mzizi stays labelled Phase 0 until the owner changes
`CHARTER.md`.

## 0. What is already there

A `view` is parsed into `ast::Element`s: a word, `name = value` attributes (literals, interpolated
strings `"…{state.label}"`, or a path), `text = …`, children, `when` / `else`, `nothing`. The nine
primitives in `primitives/` are written in it, and `mz contract` checks them **statically** against
their own declarations (RFC-0006 §5: "not a rendered DOM"). The gap is that nothing turns a view
into output, so no clause can be checked against output and no component can be installed from it.

## 1. The element tree is a value (U1)

`render::Node` is `Element { tag, attrs, children } | Text`. `render::tree(component, props)`
evaluates a view against prop values and returns `Vec<Node>`; `render::to_html` serialises it.

Decisions, each with the failure it removes:

1. **The view vocabulary stays semantic; one closed table maps it to markup.** `strip`, `notice`,
   `row`, `surface`, `rule`, `field` are `div`; `mark`, `busy` are `span`; `caption` is `label`;
   `figure`, `picture` (`img`), `button`. The ticket card (#153) added `feed` (`div`), `dot`, `chip`
   and `version` (`span`), `control` (`button`), `link` (`a`), `heading` (`h2`), `heading_3`,
   `heading_4`, `paragraph` (`p`), `items` (`ul`), `steps` (`ol`), `item` (`li`), `article`,
   `section`, `time`, `form`, `group` (`fieldset`), `legend`, `entry` (`input`), `drawing` (`svg`)
   and `path`. §11's work added the elements a browser gives behaviour to (`details`, `summary`,
   `dialog`, `progress`, `output`, `textarea`, `select`, `option`, `option_group`), a page's own
   (`navigation`, `header`, `footer`, `aside`, `heading_1`, `strong`, `emphasis`, `figure_caption`),
   the eight of a table (`table`, `table_row`, `table_cell`, …) and four drawings (`drawing_title`,
   `circle`, `rectangle`, `line`). A word not in the table is an error, never a guessed
   `div` (a model that invents an element word gets a refusal, not wrong markup). The table grows
   one word at a time, with a test, as components need it.
2. **Attribute names.** `slot` and `portal` are `data-slot` and `data-portal`; `source` is `src`;
   `class`, `role`, `id`, `href`, `src`, `alt`, `for`, `type`, `name`, `value`, `placeholder`,
   `title`, `lang`, `dir`, `tabindex`, `width`, `height`, `target`, `rel` pass through, as do the
   form, time and drawing names the table in `compiler/src/render.rs` lists (`action`, `method`,
   `min`, `max`, `step`, `inputmode`, `pattern`, `datetime`, `fill`, `stroke`, `d`, …), with
   `view_box` as `viewBox` and `for_id` as `for`, because `for` is a keyword; `aria_x` is
   `aria-x`; any other word is `data-<word>` with `_` as `-`. HTML has some names twice, once as an
   element, and there the attribute is `form_id`, `list_id` or `option_label`. `tap`, `change`, `input`, `submit`,
   `swipe`, `ready` and `failed` are event wires (§11). On a `picture`, which has no value of its own,
   `value` is `data-value`. An attribute whose value is an absent `option` is omitted.
3. **`text` is the element's first child**, escaped; child elements follow it.
4. **Escaping is total and happens once, at serialisation.** Text nodes and attribute values both
   escape `&`, `<`, `>`, `"` and `'` as decimal references (`&#38;` …), the form the registry's
   `html` module uses. The tree holds unescaped values, so interpolation cannot double-escape, and
   there is no node that serialises unescaped (§5 adds the one explicit exception, later).
5. **Void elements** (`img`, `input`) have no closing tag and no children.
6. **Refusals.** An event prop given a value returns `RenderError::Unsupported` naming the tracker
   row, and a word that is neither in the table nor an imported component returns
   `RenderError::UnknownElement`. Partial output is worse than none.
7. **An address is checked.** An `href`, `src`, `action`, `formaction` or `poster` whose value is
   not written out in the view came from somewhere else, and is left out unless it is relative, or
   `http`, `https`, `mailto` or `tel`, with a host and no `user@` in a web address and no space or
   control character anywhere. A `picture`'s `source` may also be `data:image/…`, and its `srcset` is
   written when each of its addresses is such a one. So `javascript:`
   never reaches the markup, and the element is still drawn. What the component's author wrote out
   is theirs and is not checked.
8. **Some attributes are there or not.** `disabled`, `checked`, `required`, `hidden`, `readonly`,
   `multiple`, `selected`, `open`, `autofocus`, `novalidate` and `inert` take a `bool` and are
   written as a bare name when it is true (`MZ0711` for any other type): `disabled="false"` is
   disabled in a browser.

## 2. Typed props and defaults (U9)

Props are supplied as `render::Value` (`Bool`, `Int`, `Text`, `Variant`, `None`) and checked against
the declared type before anything renders: a wrong type, an enum variant the enum lacks, an unknown
prop, and a missing prop with no default are each a distinct `RenderError`. Defaults are parsed from
the `prop … = default` text as written. An `option(T)` prop defaults to absent. This confirms #153's
item 10 for the forms the tracker's C-rows already cover (bool, int, text, enums with columns,
`option`). Since #153 `float`, records, `list(T)`, `content` and the public types of an imported
module (RFC-0014 §1) are supplied and checked the same way (`Value::Float`, `Record`, `List`,
`Content`), and a path may read through several of them (`screen.tiers`, `tier.at.label`).

## 3. Children and slots, and one component inside another (U2) — built

A component needs to take content from its caller (`card`, `alert`, the shell components), and to be
made of others. Both are built (#153), in the checker, the renderer and the lowering.

### 3.1 Content

```mz
component card
  prop heading: text
  prop body: content           ## a typed child-content parameter
  view
    surface
      row
        slot = "card-header"
        text = heading
      end
      body                     ## a prop of type `content` placed by name
    end
  end
```

`content` is a new prop type: an element tree supplied by the caller. A bare word on its own line in
a view that names a `content` prop places it; this reuses the existing "a bare word opens a child"
rule, resolved against the props before the element table, so a prop can never be shadowed by a tag
or the reverse: the prop's name wins over a tag's. The unnamed form is a prop called `children`. Because
`slot = "…"` already means the `data-slot` attribute, named slots are `content` props, not a second
word. A caller supplies content as a node list in the library API, and as markup to a lowered
component. `list(content)` is as many as the app has, each placed by the name its `for each` binds, alone
on a line; the `key` of such a loop is its place (`for each one in cards at i`, `key = i`).

Where something else is the list, such as the cards of a deck, and the app may add to each, its place picks the
content: `let extra: content = more[i]` at the start of the `for each`, and then `extra` alone on a line, or
`when extra is none`. What the app gave for no such place is nothing. A host that is not Rust gives `more-1`,
`more-3` and so on, and one it leaves out keeps its place.

### 3.2 One component inside another

The owner's decision (§8, Q2): **one `import` line brings a component in, and its name draws it.**

```mz
component confirm_bar
  import alert
  import button

  prop message: text
  prop cancel_label: text = "Cancel"
  prop on_cancel: event(none)

  view
    row
      slot = "confirm-bar"
      alert
        title = "Please confirm"
        message = message
      end
      button
        variant = button.button_variant.ghost
        label = cancel_label
        on_tap = on_cancel
      end
    end
  end

end component confirm_bar
```

- **`import button`** reads `button.mz` beside the file, which holds `component button`. It is the
  line a module takes (RFC-0014 §1): flat, no cycle (`MZ1003`), and only another component may
  import a component (`MZ1007`). An imported component's name wins over an element word, so after
  `import button` a `button` is the component. A `content` prop may not have an import's name
  (`MZ0704`).
- **Attributes are its props**, and nothing else is: a name that is not a prop is `MZ0708`, with the
  nearest one. A prop takes a value of its own type; an `option(T)` also takes a `T` or `none`; an
  event takes an event of the same payload or a `fn`. Anything else is `MZ0711`, and an option read
  where a value is needed is `MZ0710`. Conditions work as on any attribute (§6), and one that gives
  nothing leaves the prop at its default. A prop that has no default and is not given is `MZ0717`.
  Attributes an app adds to a part (`class`, `id`, `aria_*`) wait for §4.
- **Its enums and records are public**, and are named in full: `button.button_variant.ghost`, as a
  module's are. The short form has an `exact` fix. They may be the types of the importer's own
  props: `prop tone: chip.chip_tone = calm`. A column that names a variant of another enum is read
  only by the component that declares it.
- **What is inside it is its content.** A component with one `content` prop takes what is written
  inside it. One with several takes blocks named after them, and nothing outside one:

  ```mz
  frame
    title = name
    foot = foot                ## this component's own content, given on
    top
      heading
        text = name
      end
    end
    main
      for each row in rows
        key = row.name
        …
      end
    end
  end
  ```

  Inside one that has no `content` prop, anything is `MZ0718`, and so is every other misplacement.

- **Its events are the outer component's to answer** (§11): `on_tap = on_send` names a `fn` or an
  event of the outer one. A component that answers a person by itself is not drawn inside another.

| Code     | Level | What                                                                                                  |
| -------- | ----- | ----------------------------------------------------------------------------------------------------- |
| `MZ0717` | error | a prop another component needs is left out, may be left out, or is given twice                        |
| `MZ0718` | error | something inside another component that it has no place for, or a module's name written as an element |

Each component is checked once, before those that draw it, and what is wrong in one is reported in
its own file. The name is the whole of the link: which version of `button.mz` a project holds is the
registry's business, as it is for a module.

## 4. Attributes an app adds (U3) — built

An app gives a part an `id` to link to, an `aria-describedby`, a `data-*` its own script reads. A
component that takes them says so, and says which:

```mz
prop more: attrs
prop rest: attrs allow "id" "aria-*" "placeholder"
```

The prop's name alone on a line inside an element adds them to that element, and to one only.

- **With no `allow`** it takes `id`, `title`, `lang`, `dir`, `aria-*` and `data-*`. A name that is
  not among those allowed is left out of the markup, as an address a browser would run is (§1.1).
- **What an app can never add**, allowed or not: a name that begins with `on`, `style`, `class`, an
  address (`href`, `src`, …), and what the page's script reads (`data-on-*`, `data-core*`,
  `data-bind`, `data-live`, `data-key`, `data-swipe`, `data-clock`). Each gives a part a behaviour or a look its
  author did not write. To name one after `allow` is `MZ0720`.
- **What the component writes wins** over the same name from an app.
- **Inside another component**, an attribute that is none of a part's props goes to its `attrs` prop
  when that takes it: `aria_label = "Close"` on `button`. `rest = rest` passes an app's on.
- Values are escaped as any other, and written in the order of their names. In a lowered component the
  prop is a map from text to text.

| Code     | Level | What                                                                                           |
| -------- | ----- | ---------------------------------------------------------------------------------------------- |
| `MZ0720` | error | an `attrs` prop placed nowhere, twice or outside an element; a second one; a name not an app's |

`compiler/src/extra.rs` holds the rule once for the checker and the renderer, and once in Mzizi for the
lowered component; a test holds the two to the same answers.

## 5. Text written as it is (U5) — built

One text in a page is not escaped, because there an escape would change what it says: the stylesheet in a
`style` element, which is how the registry's `mzizi-theme-provider` gives a page its colors.

```mz
style
  slot = "theme"
  text = rules
end
```

- **It stays in there, or is left out whole.** A stylesheet with a `<`, which could close the element, or a
  backslash, which can spell anything, is not written, and neither is one that fetches: `@import`, `url(…)`,
  `src(…)`, `image(…)` or `image-set(…)`, in any case. The element is still drawn. An app's stylesheet
  with a picture in it belongs in a file.
- **A `style` holds its `text` and nothing else**, and the text does not change with a `state`, because a page
  would read the whole of it again at each answer. Both are `MZ0721`, as is a text written in the view that
  would be left out.
- **There is no raw HTML**, and no other element whose text is not escaped.

An earlier design had a word of its own for this, `raw`, and a type, `css`, that only a check could make.
Neither is needed: the rule is at the one place where the text is written, so no host can go round it, and it
is the same rule as an address has (§1 item 7).

## 6. Conditional attributes and expressions in a view

Writing `separator` against the registry's contract showed two things the view could not say:
`role="none"` versus `role="separator"` chosen by a `bool` prop (U10), and
`progress`'s `transform: translateX(-{100 - value}%)`, because an interpolation held one name and
no operators.

**Conditional attributes (U10), built.** An attribute line may carry a condition:

```mz
role = "none" when decorative else "separator"
aria_orientation = none when decorative else "vertical" when axis is vertical
```

`<value> when <condition> [else <value> when <condition>]… [else <value>]`. A condition is a `when`
element's: `<name>` (a `bool`), `not <name>`, `<name> is <variant or none>`, `<name> is <literal or
name>` for a text, an `int` or an enum, or `<name> in <list>` for a list of them. The first link
whose condition holds is the attribute's value; with no plain final `else`, the attribute is
absent when none holds, and `none` as a value omits it. `text = …` takes the same form. The checker
reads every condition and every value (`MZ0707`, `MZ0708`, `MZ0711`, `MZ0712`); an `else` with no
`when` before it, or after a plain `else`, is `MZ0404`. The chain is part of the attribute's
canonical value, so the IR hash of a component moves when a condition does and is unchanged for
every component without one. A static contract clause about a conditional attribute is
unevaluable (there is no single value), and a `render` clause tests it. `separator` is written
with it and now renders `role="none"` or `role="separator"` and an `aria-orientation` only for a
semantic vertical rule, as the registry's contract has it; `data-decorative` is gone. Since #153 a
link that tests an option narrows it in the links that follow: `none when note is none else note`. Not covered: `and` and `or` in a condition.

**Expressions in a view string (U11), built.** A `{…}` in a view attribute string holds a path, or
`int` arithmetic: integer literals, prop and enum-column paths, unary `-`, `+ - * / %` with the
usual precedence, parentheses, and `min(a, b)` and `max(a, b)` (`compiler/src/viewexpr.rs`; the
checker and the renderer read a body with the same parser, so what checks is what renders). Every
name in an expression must be an `int` (`MZ0711` otherwise); a malformed body is `MZ0714`. All
arithmetic is checked: a render that divides by zero or overflows is `RenderError::Arithmetic`,
never a wrapped number. There are no comparisons, no text operators and no other calls. `progress`
is written with it: `style = "transform: translateX(-{100 - min(max(value, 0), 100)}%);"`, and the
clamp is `min` and `max`, so an out-of-range value never renders a negative offset. `style` joins
the attributes that pass through to markup.

## 7. The render oracle (U7) — Wave 1, built

`mz contract` evaluates render-backed clauses: the component is rendered with the named props, and
the clause is tested against what came out.

```mz
render [with <prop> = <value> …] [of <attr>] <predicate>
```

- `of <attr>` reads one thing from the rendered root element, by its view name (`slot`, `role`,
  `class`, `axis`), or `text` for the root's own text. With no `of`, the predicate is tested against
  the whole markup string.
- Predicates: `is`, `contains`, `not_empty`, and the new `omits "<text>"` (absence), which only a
  `render` clause takes.
- A prop not named takes its default. A prop with no default that the clause does not supply, an
  unknown prop, a wrong-typed value, or a view the renderer refuses is **MZ0605, cannot be
  evaluated**: a contract that cannot render never passes.
- `render` opens this form only when `with`, `of`, `contains`, `omits` or `not_empty` follows, so a
  prop named `render` still reads as a name.
- A string in a component has no escape for `"`, so a clause cannot quote markup with attributes in
  it. That is why `of <attr>` exists: attribute values are asserted exactly, and `contains` is for
  class fragments and tags.

## 8. Open questions for the owner

**Q1 is accepted** (owner, recorded on #153, comment 6703585202, 2026-11-07): the closed
element-to-tag table of §1.1 stands. **Q2 is decided** (owner, 2027-01-01, for #153): a component uses
another **by its name**, after one `import` line. §3.2 is what that became.

- **Q1.** Is the closed element table (§1.1) the right shape, or should an element word carry its tag
  in the component (a `tag = "section"` attribute)? The table keeps generation from picking an
  unlisted tag; it costs one table edit per new word.
- **Q2.** Answered, above: call-site syntax for composing one component inside another.
- **Q3.** Answered by U10: `separator` reproduces the registry's `role` rule.

## 9. Waves

| Wave | Adds                                                                                 | Tracker    | State                                                                      |
| ---- | ------------------------------------------------------------------------------------ | ---------- | -------------------------------------------------------------------------- |
| 0    | Element tree, serialiser, escaping, typed props, `when`/`else`, the closed tag table | U1, U9     | built, `compiler/tests/render.rs`                                          |
| 1    | Render-backed contract clauses                                                       | U7         | built, `compiler/tests/contracts.rs`                                       |
| 1c   | Conditional attributes (`value when c else value`)                                   | U10        | built, `primitives/separator.mz`                                           |
| 1b   | Integer arithmetic in a view string                                                  | U11        | built, `compiler/src/viewexpr.rs`, `primitives/progress.mz`                |
| 2    | `content` props, named placement                                                     | U2         | built, `compiler/tests/component_lowering.rs`                              |
| 2d   | One component inside another, by its name (§3.2)                                     | U2         | built, `compiler/tests/component_lowering.rs`, `primitives/confirm_bar.mz` |
| 2b   | `for each`, record, list and float props, flags, checked addresses                   | U1, U8, U9 | built, `compiler/tests/component_lowering.rs`                              |
| 2c   | Lowering to a Rust library (§10)                                                     | P3         | built, `compiler/src/run/component.rs`                                     |
| 3    | `attrs`: what an app adds (§4)                                                       | U3         | built, `compiler/src/extra.rs`, `compiler/tests/live.rs`                   |
| 5    | `state`, `let`, `fn` and what wires them (§11)                                       | U4, U6     | built, `compiler/src/live.rs`, `compiler/tests/live.rs`                    |
| 4    | a stylesheet as the `text` of `style`                                                | U5         | built, `compiler/tests/live.rs`                                            |

## 10. Lowering a component

`mz build <component.mz> --out <dir> --lib` writes a dependency-free Rust library that draws the
component. Built for #153, whose ticket card is the first component to need it.

**A component lowers through a module.** `compiler/src/run/component.rs` writes the component as the
source of a Mzizi `module` (RFC-0014 §1), and that module is checked and lowered as any other is. A
component therefore has no second checker and no second code generator: narrowing, lending, text and
traps are the ones a program has. Each line of the module remembers the component's line it came
from, so a trap and a diagnostic name the component's file and line, never the module's.

The module holds the component's enums and records, and three public names:

```mz
public record props                      ## a field for each prop that is not an event
public fn defaults(screen: registration.screen): props
public fn html(given: props): text
```

- `defaults` takes the props that have no default, in order, and returns the rest at their defaults,
  so adding a prop with a default does not break a caller. The caller then sets what it wants:

  ```rust
  let mut card = registration_card::defaults(&screen);
  card.title = "Your tickets".to_string();
  let markup: String = registration_card::html(&card);
  ```

- `Props::default()` is `defaults` with the texts and numbers an app has to give left empty, for Rust's
  `..Props::default()`. A component that has to be given a record or a variant has none.
- `html` returns what §1's renderer returns for the same props, byte for byte: the two share the
  element, attribute, flag and address tables, and `compiler/tests/component_lowering.rs` draws each
  of its components both ways.
- A `content` prop is a `markup` record with one field, `html`. What it holds is placed as it is, so
  only what a lowered component or the app's own drawing returned belongs in it.
- A module the component imports is lowered beside it, and its types are the ones the app passes.
- A component it imports is lowered beside it the same way, once, however many draw it. Where the view
  names one, the module makes its `props` record and adds what its `html` returns; content written
  inside it is drawn first, into a `markup` record of its own.

**Names.** A prop, a field or a variant may be called what a program's word or built-in is called:
`prop error: text` is the field `error`, and `list` may be a variant. Where a parameter cannot have a
prop's name, `defaults` calls it `<name>_given`, and every private name of the module gives way to
the component's.

**Refused, with the line, and exit 1:** an element word that is neither in the table nor imported; a
type, a variant or an import named like one of the module's public names (`props`, `markup`, `html`, `defaults`); a
variant that is a word a program reads first (`and`, `or`, `try`, `let`, …); and a prop called `self`. What a component with a `state` or a `fn` has
besides is §11.

**A checked component can trap** only where a program can: an `int` that overflows or divides by
zero in a view's arithmetic panics in the caller's process, naming the component's line.

**What this does not claim.** None of these is installed from the registry, and no comparison here is
the charter's measurement.

## 11. What answers a person (U4, U6) — built

A component can remember, and answer a tap, a key, a typed value or a swipe. Three words do it, and
what stands after each is a program's (RFC-0013), checked and lowered as one.

```mz
component counter
  prop label: text
  prop on_changed: event(int)

  ## What it remembers while it is on a page.
  state count: int = 0
  ## Worked out again when what it reads changes.
  let words: text = "{label}: {count}"

  view
    row
      slot = "counter"
      button
        tap = add
        text = "One more"
      end
      paragraph
        aria_live = "polite"
        text = words
      end
    end
  end

  fn add
    count = count + 1
    emit on_changed(count)
  end
end component counter
```

- **`state <name>: <type> = <expression>`** starts from the props, or from a `let` that reads only those.
- **`let <name>: <type> = <expression>`** is worked out from props, states and the `let`s before it. An
  expression may take several lines and may call a public `fn` of an imported module, which is where a
  component's rules belong. At the start of a `for each`, after its `key`, a `let` is worked out for
  each item.
- **`fn`** holds statements. It changes states and tells the app with `emit`. It may take one value: what
  the control holds, as `text`, an `int` or one of an enum's names. What is not such a value, a letter in
  a number field, is no answer and changes nothing. A line may call another `fn` of the component; one
  that only others call takes any type, and a page cannot call it.
- **`for each c in cards at i`** gives each item's place, from 0.

**Wires.** `tap`, `change`, `input` and `submit` on an element name a `fn`, or an event of the component
that the app then hears. `swipe` and `ready` stand on the first element: how far a finger went, in pixels
to the right, and that the page can answer now. Without a script a component is what its states start as,
so `ready` is where a part leaves the form that works without one. `swiped = true` marks what moves under the
finger, and `shortcut = "ArrowLeft"` presses a button from the keyboard.

`failed` stands on a `picture`, and is what happens when the picture does not come (`data-on-error`). Where a
list has many, the picture's `value` says which: `value = i` and `failed = gone`, with `fn gone(at: int)`. A
browser says so once, and may have said so before the script was there, so a page's script also asks each such
picture when it starts, and counts one with no address, or with one a browser would not open, as not come.

**What the page does.** It never works out markup. Every attribute and text that reads a state is
**bound**: after each answer the page sets those values again, in the order the markup has them, and touches
nothing else, so a person's focus and what they were typing stay. Where a `when`, a `for each` or a
component inside reads a state, what elements there are can change, and then, only when they do, what is
inside the first element is drawn again. `compiler/tests/live.rs` holds every component it has to one rule: the
markup a page patches is the markup drawn afresh for the same state.

**What is refused**, as `MZ0719`, because a page could not do it: a view of several elements, or a
`when` round them, in a component with a state; the app's own `content` beside elements that come and go,
since the page does not have that content a second time; a text that changes in an element with other
elements in it; and a component that answers by itself drawn inside another, because only the app knows
where its rules are. Take that one as `content`.

**Lowered (§10)**, a component with a state has, besides `defaults` and `html`:

| For Rust                                 | Gives                                                           |
| ---------------------------------------- | --------------------------------------------------------------- |
| `start(&props) -> State`                 | what it remembers before anybody touches it                     |
| a function for each `fn` and wired event | an `Answer`: the state now, and each event with what it tells   |
| `html_at(&props, &state)`                | the markup for a state                                          |
| `shown_at(&props, &state)`               | the bound values, and a text that differs where the elements do |

**For a page**, the library also has `draw` and `step`, which take and give JSON, and with the feature
`page` it is a WebAssembly module of its own, with no import, that exports `alloc`, `step` and `done`:

```sh
mz build card_deck.mz --out card_deck --lib
cd card_deck
cargo rustc --release --features page --crate-type cdylib --target wasm32-unknown-unknown
```

`step` takes `{"props", "state", "action": {"do", "value"}}`, where no `state` means the start and no
`action` means only to look, and answers `{"view": {"v": […]}, "state", "html"?, "event", "with", "then"?,
"say"}`. `html` is there when elements changed, `then` when one tap told the app several things. `draw`
with `"src"`, the module's address, writes on the first element what a script needs to begin
(`data-core`, `data-core-src`, `data-core-props`). Props have their names as JavaScript writes them, and a
prop that is not the component's goes to its `attrs` prop.

**In that module there is no formatting of Rust's.** A component's library without a float or `print` is
`no_std`, and a page's has a small allocator that gives everything back when `done` is called. A trap there
stops the module without words, and the page carries on with the markup it has.

### 11.1 A folder of components

```sh
mz build parts --out parts-lib --lib
```

lowers every `component` of one folder to one library, called what the folder is called (`mz-parts`). Each
module is in it once, however many components import it, and so is what reads and writes JSON, so a page
that has several of them loads one module instead of one for each. Everything of a single component's library is there under
the component's own module, `mz_door::card_deck` too. What a host calls takes the component's name first:

| Call                | Gives                                                              |
| ------------------- | ------------------------------------------------------------------ |
| `PARTS`             | the names, as `data-core` has them: `"card-deck"`                  |
| `draw(part, input)` | `draw` of that component                                           |
| `step(part, input)` | `step` of that component, and an error for one that answers nobody |

Only what answers a person is in the WebAssembly module, since nothing there calls the rest. A `module` in the
folder that no component imports is left out, and a `program` is too. Two files that hold a component of the
same name are refused.

| After brotli, 2027-01-02, Rust 1.100 | Bytes  |
| ------------------------------------ | ------ |
| `card_deck.mz`                       | 8,184  |
| `registration_card.mz`               | 15,654 |
| both, as one module                  | 17,822 |

**Compared with the registry, on 2027-01-02 and not kept here:** thirteen parts written in Mzizi drew what
their Rust versions draw, 400 random sets of props each, but for what ties a part to its script and three
differences that are known (the ticket card's total is there from the start, its hidden buttons start
switched off where they should be, and a deck with nothing to say is an empty hidden element). The card
deck and the ticket card were then taken through 1,040 steps beside the registry's own, with the registry's page
script changed to take `with`, `then`, `html` and `ready`, in jsdom, which is not a browser: the markup,
the fields and what the app heard were the same after each. Ten of them are in `examples/components/`.

**Open.** The registry's script does not take those four yet. A `render` clause draws a component as it
starts, and is `MZ0605` where a `state` or a `let` calls a function. Nothing here reads the time, asks a server or
calls a browser's own interface (K6, P9, U12).
