# RFC-0017 — Rendering a component: the element tree, typed props, and a test oracle

**Status:** draft for review. Waves 0 to 2 and the lowering (§10) are built (§9); every other wave is design.
**Author:** the machine author (Claude), for the owner, on issue
[#153](https://github.com/mzizi-dev/mzizi/issues/153) (stream N2 UI core).
**Scope:** the first six of #153's ten UI language gaps, in the order the first static primitives
meet them: the element tree (U1), children and slots (U2), pass-through attributes (U3), explicit raw
output (U5), a render as a test oracle (U7), and typed props (U9, confirmed in Wave 0).
Event handlers, local state, callbacks that return content and the browser attach point (#153 gaps
4, 5, 6 and 9) are out of scope and have rows in the tracker.

**Nothing here is a claim that a component runs in a browser.** Wave 0 turns a component's `view`
into a markup string in a library function and in tests, and §10 lowers the same view to a Rust
library that returns that string. There is no Workers, browser or WebAssembly target of Mzizi's own:
a Rust program compiles the library for where it runs. Mzizi stays labelled Phase 0
until the owner changes `CHARTER.md`.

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
   and `path`. A word not in the table is an error, never a guessed
   `div` (a model that invents an element word gets a refusal, not wrong markup). The table grows
   one word at a time, with a test, as components need it.
2. **Attribute names.** `slot` and `portal` are `data-slot` and `data-portal`; `source` is `src`;
   `class`, `role`, `id`, `href`, `src`, `alt`, `for`, `type`, `name`, `value`, `placeholder`,
   `title`, `lang`, `dir`, `tabindex`, `width`, `height`, `target`, `rel` pass through, as do the
   form, time and drawing names the table in `compiler/src/render.rs` lists (`action`, `method`,
   `min`, `max`, `step`, `inputmode`, `pattern`, `datetime`, `fill`, `stroke`, `d`, …), with
   `view_box` as `viewBox` and `for_id` as `for`, because `for` is a keyword; `aria_x` is
   `aria-x`; any other word is `data-<word>` with `_` as `-`. `tap` and `change` are event wires,
   not markup, and are left out (U4). An attribute whose value is an absent `option` is omitted.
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
   control character anywhere. A `picture`'s `source` may also be `data:image/…`. So `javascript:`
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
component.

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

- **Its events are left out of the markup**, as `tap` is (U4).

| Code     | Level | What                                                                                                  |
| -------- | ----- | ----------------------------------------------------------------------------------------------------- |
| `MZ0717` | error | a prop another component needs is left out, may be left out, or is given twice                        |
| `MZ0718` | error | something inside another component that it has no place for, or a module's name written as an element |

Each component is checked once, before those that draw it, and what is wrong in one is reported in
its own file. The name is the whole of the link: which version of `button.mz` a project holds is the
registry's business, as it is for a module.

## 4. Pass-through attributes (U3) — designed, not built

RFC-roots-renderer's rule is that the render path takes the contract's props only. Proposal,
contract first: a component that accepts extra attributes declares it, and the contract then lists
what is allowed: `prop attributes: attrs allow "aria-*" "data-*" "id"`. A name outside the allow
list is a render error, so a pass-through is never an open door for `onclick` or `style`. Values are
escaped like any other attribute. Without the declaration, extra attributes are
`RenderError::UnknownProp`, as in Wave 0.

## 5. Explicit raw output (U5) — designed, not built

One narrow door, for a pre-sanitised CSS string in a `<style>` element (`mzizi-theme-provider`), and
nothing else: a `raw` text attribute, legal only on the `style` element word, whose value must come
from a prop of type `css` — a newtype that only a sanitising constructor makes. A `raw` anywhere
else is a diagnostic. There is no raw HTML, so `markdown-renderer`, which has none by design, cannot
acquire one. The renderer has no code path from `text` to unescaped output.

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
element's: `<name>` (a `bool`), `not <name>`, or `<name> is <variant or none>`. The first link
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
| 3    | `attrs` pass-through with an allow list                                              | U3         | designed                                                                   |
| 4    | `raw` on `style`, from a `css` value                                                 | U5         | designed                                                                   |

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
variant that is a word a program reads first (`and`, `or`, `try`, `let`, …); and a prop called `self`. **Left out without a word, as the renderer
leaves them out:** event wires (`tap`, `change`) and a component's `fn`s (U4). A component library is
markup: what answers a tap is still written in the app.

**A checked component can trap** only where a program can: an `int` that overflows or divides by
zero in a view's arithmetic panics in the caller's process, naming the component's line.

**What this does not claim.** No component runs in a browser by itself, none is installed from the
registry, and no comparison here is the charter's measurement.
