//! The language harness (RFC-0012): every feature of the language, registered once.
//!
//! RFC-0012 §1 calls the language harness the spine of the language. Each feature (a type,
//! an operator, a method, a statement form, a declaration kind, a diagnostic code, a
//! command) registers one [`HarnessEntry`] here, and what an agent reads is generated from
//! those entries: `mz harness definition` and `mz harness entry <name>` today, and in time
//! the agent skills and the benchmark guides (RFC-0012 §7).
//!
//! **What is a single source, and what is a parallel copy checked by tests.** The checker
//! does not read its rules from this registry. Some facts have one source, and the rest are
//! written twice, here and in the checker, and held together by `compiler/tests/harness.rs`:
//!
//! - **Single source, read from the checker:** each operator's spelling and precedence,
//!   which operators apply to which types (asked of [`binary_type`], the checker's own
//!   typing rule), the list of operators and types (`ALL`, generated with each enum in
//!   [`crate::expr`]), and each method's signature ([`crate::numbers::method`],
//!   [`crate::text::method`]).
//! - **Single source, read by the compiler:** `mz` dispatches on [`COMMANDS`], so a command
//!   with no entry cannot run, and the program parser accepts exactly the surface types'
//!   names (`Ty::from_name`).
//! - **Parallel copies, checked by tests:** each code's severity and fix kinds, and each
//!   feature's examples. The checker emits its own diagnostics; the tests fail when the two
//!   disagree: a code the source can emit with no entry, a trigger that does not report its
//!   code at its severity with a declared fix kind, an example that does not check or run as
//!   stated. In a debug build (every `cargo test`), [`debug_assert_registered`] also checks
//!   every report against [`CODES`] and [`PENDING_CODES`], including each diagnostic's fix
//!   kind, as raised (before an overlapping `exact` fix is demoted to a `guess`).
//! - **Written by hand, not compared with the checker:** each code's `say` text and each
//!   feature's grammar and teaching text. Only a length cap on `say` is tested, and one list:
//!   each form `MZ0919`'s `say` names as not built must still report `MZ0919`. Otherwise a
//!   `say` or a `teach` can omit a case the checker reports, or describe a form a later wave
//!   changed, and no test notices.
//! - **Exhaustive matches** make a new statement, expression, operator or type fail to
//!   compile until it names its entry ([`statement_entry`], [`expression_entry`],
//!   `binop_teach`, `unop_entry`, `type_teach`).
//!
//! **Registering a feature** (RFC-0012 §1.2, the registration rule): add one entry to
//! [`FEATURES`] (or to [`COMMANDS`] for a command), and one [`Code`] to [`CODES`] for each
//! diagnostic code it emits, with a `trigger` that emits it. Each entry's examples are
//! checked, and run where they give an expected output, by `compiler/tests/harness.rs`.
//!
//! This module does not change what the language accepts. The plugin host (RFC-0012 §4) is
//! not built; when it is, a third-party plugin may add entries of its own, and never change
//! these (§4.1).

use std::fmt::Write as _;

use crate::diagnostic::{CheckReport, Confidence, Severity, json_string};
use crate::expr::{BinOp, Ty, UnOp, binary_type, has_text_form};

/// The agent protocol's version (RFC-0012 §3). It changes when the shape of anything a
/// client reads changes: the NDJSON diagnostics, the summary line, or this definition's
/// JSON. Adding an entry is not a protocol change; the definition's hash (see [`version`])
/// tells a client the content changed.
pub const PROTOCOL: u32 = 1;

/// The language's version, as the harness reports it. The crates stay at `0.0.0` and
/// releases are git tags (CLAUDE.md), so the language names its phase and the RFC-0013 waves
/// that are built. The definition's SHA-256 is what pins exact content.
pub const LANGUAGE: &str = "phase-0, RFC-0013 wave 0, wave 1 numbers, control flow, errors, collections, records and options, wave 2 text, RFC-0017 components as Rust libraries";

/// What a [`HarnessEntry`] describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A top-level declaration: `program`, `component`, `service`.
    Declaration,
    /// A type an author writes.
    Type,
    /// An operator in an expression.
    Operator,
    /// A statement form in a function body.
    Statement,
    /// A built-in function.
    Function,
    /// A method on a value: the numeric methods of RFC-0013 §4.4, the text methods of §10,
    /// and a collection's (§9).
    Method,
    /// Something the lexer reads: comments, text literals.
    Lexical,
    /// An `mz` command.
    Command,
    /// A diagnostic code.
    Diagnostic,
}

impl Kind {
    /// The kind as the definition writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Declaration => "declaration",
            Kind::Type => "type",
            Kind::Operator => "operator",
            Kind::Statement => "statement",
            Kind::Function => "function",
            Kind::Method => "method",
            Kind::Lexical => "lexical",
            Kind::Command => "command",
            Kind::Diagnostic => "diagnostic",
        }
    }
}

/// How much of a feature its entry covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// The whole feature as built: grammar, teaching, types, codes and tested examples.
    Full,
    /// The feature is named and summarised only. Its grammar and codes are in its RFCs; the
    /// entry is filled in by a later slice (component and service details, RFC-0012 §2).
    KindOnly,
}

impl Depth {
    fn as_str(self) -> &'static str {
        match self {
            Depth::Full => "full",
            Depth::KindOnly => "kind-only",
        }
    }
}

/// A runnable example: source that `mz check` accepts with no diagnostic, and, for a
/// `program`, what `mz run` prints. Both are tested by `compiler/tests/harness.rs`.
#[derive(Clone, Copy, Debug)]
pub struct Example {
    /// A whole `.mz` file.
    pub source: &'static str,
    /// Standard output of `mz run`, for a program; `None` when the example is checked only.
    pub output: Option<&'static str>,
}

/// A fix kind a diagnostic can carry, or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixKind {
    /// Some occurrences carry no fix.
    None,
    /// Some carry an `exact` fix, which `mz fix` applies.
    Exact,
    /// Some carry a `guess`, which a reader should look at.
    Guess,
}

impl FixKind {
    /// As the protocol writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            FixKind::None => "none",
            FixKind::Exact => "exact",
            FixKind::Guess => "guess",
        }
    }

    /// The kind of an optional fix's confidence.
    pub fn of(c: Option<Confidence>) -> FixKind {
        match c {
            None => FixKind::None,
            Some(Confidence::Exact) => FixKind::Exact,
            Some(Confidence::Guess) => FixKind::Guess,
        }
    }
}

/// A registered diagnostic code.
#[derive(Clone, Copy, Debug)]
pub struct Code {
    /// `MZ` and four digits.
    pub code: &'static str,
    /// Its severity, which every occurrence has.
    pub severity: Severity,
    /// The command that reports it: `mz check` (and every command that checks first) or
    /// `mz run`.
    pub tool: &'static str,
    /// What it means, for an agent with no file open.
    pub say: &'static str,
    /// The fix kinds its occurrences carry, as raised. `mz check` demotes an `exact` fix that
    /// overlaps another to a `guess` (RFC-0008 §6), so an agent can receive a `guess` on a code
    /// whose list has only `exact`.
    pub fixes: &'static [FixKind],
    /// The declaration kinds it is reported in.
    pub kinds: &'static [&'static str],
    /// The RFC section that defines it.
    pub rfc: &'static str,
    /// A file that `mz check` reports this code for, tested. `None` only for a code
    /// `mz check` cannot report (`MZ0990`, `MZ0991`), which the test names.
    pub trigger: Option<&'static str>,
}

/// A feature's registration: what it is called, how it is written, what an agent is told,
/// how it types, which codes it reports and examples that run (RFC-0012 §1.1).
#[derive(Clone, Debug)]
pub struct HarnessEntry {
    /// Unique across the registry: `int`, `let`, `is not`, `mz run`, `MZ0905`.
    pub name: &'static str,
    /// What it is.
    pub kind: Kind,
    /// How much of it the entry covers.
    pub depth: Depth,
    /// The RFC sections that design it.
    pub rfc: &'static str,
    /// Its forms, as an author writes them.
    pub grammar: Vec<&'static str>,
    /// One paragraph for an agent.
    pub teach: String,
    /// Its type rules in brief; empty where none apply.
    pub types: String,
    /// RFC-0013 §3.5's precedence level for an operator: lower binds tighter.
    pub precedence: Option<u8>,
    /// The diagnostic codes it reports, each one a registered [`Code`].
    pub codes: Vec<&'static str>,
    /// Runnable examples.
    pub examples: Vec<Example>,
    /// For a diagnostic entry, the code itself.
    pub diagnostic: Option<Code>,
}

/// A feature entry as written in [`FEATURES`]: everything but what the registry derives.
pub struct Feature {
    /// See [`HarnessEntry::name`].
    pub name: &'static str,
    /// See [`HarnessEntry::kind`].
    pub kind: Kind,
    /// See [`HarnessEntry::depth`].
    pub depth: Depth,
    /// See [`HarnessEntry::rfc`].
    pub rfc: &'static str,
    /// See [`HarnessEntry::grammar`].
    pub grammar: &'static [&'static str],
    /// See [`HarnessEntry::teach`].
    pub teach: &'static str,
    /// See [`HarnessEntry::types`].
    pub types: &'static str,
    /// See [`HarnessEntry::codes`].
    pub codes: &'static [&'static str],
    /// See [`HarnessEntry::examples`].
    pub examples: &'static [Example],
}

/// An `mz` command. `mz` dispatches on this table.
pub struct Command {
    /// The entry's name: `mz check`.
    pub name: &'static str,
    /// The subcommand: `check`, `run`.
    pub word: &'static str,
    /// Its usage line.
    pub usage: &'static str,
    /// Whether it takes exactly one `.mz` file.
    pub takes_file: bool,
    /// What it does and how it exits.
    pub teach: &'static str,
    /// The RFC sections that design it.
    pub rfc: &'static str,
}

// ------------------------------------------------------------------- examples

const HELLO: &str = include_str!("../embedded/examples/hello.mz");
const HELLO_OUT: &str = include_str!("../embedded/examples/hello.expected");
const MODULE_GEOMETRY: &str = include_str!("../embedded/examples/modules/geometry.mz");
const MODULE_MAIN: &str = include_str!("../embedded/examples/modules/main.mz");
const MODULE_MAIN_OUT: &str = include_str!("../embedded/examples/modules/main.expected");
const MODULE_EXAMPLES: &[Example] = &[checked(MODULE_GEOMETRY), run(MODULE_MAIN, MODULE_MAIN_OUT)];
const FIB: &str = include_str!("../embedded/examples/fib.mz");
const RECORDS: &str = include_str!("../embedded/examples/records.mz");
const RECORDS_OUT: &str = include_str!("../embedded/examples/records.expected");
const FN_VALUES: &str = include_str!("../embedded/examples/fn_values.mz");
const FN_VALUES_OUT: &str = include_str!("../embedded/examples/fn_values.expected");
const TEXT_OPS: &str = include_str!("../embedded/examples/text.mz");
const TEXT_OPS_OUT: &str = include_str!("../embedded/examples/text.expected");
const FIB_OUT: &str = include_str!("../embedded/examples/fib.expected");

const BINDINGS: &str = "program bindings\n\n  fn main\n    let width: int = 6\n    let height = 7\n    var area = 0\n    area = width * height\n    print(\"area {area}\")\n  end fn main\n\nend program bindings\n";
const WHEN: &str = "program sign\n\n  fn main\n    print(sign(-4))\n    print(sign(0))\n  end fn main\n\n  fn sign(n: int): text\n    when n < 0\n      return \"negative\"\n    else\n      when n is 0\n        return \"zero\"\n      end\n    end\n    return \"positive\"\n  end fn sign\n\nend program sign\n";
const ARITH: &str = "program arith\n\n  fn main\n    print(7 / 2)\n    print(-7 / 2)\n    print(-7 % 2)\n    print(1 + 2 * 3)\n    print((1 + 2) * 3)\n    print(10 - 4)\n  end fn main\n\nend program arith\n";
const ARITH_OUT: &str = "3\n-3\n-1\n7\n9\n6\n";
const LOGIC_OUT: &str = "true\ntrue\ntrue\nfalse\ntrue\n";
const LOGIC: &str = "program logic\n\n  fn main\n    let a = 3\n    print(a is 3 and not (a > 4))\n    print(a is not 3 or a <= 3)\n    print(\"apple\" < \"banana\")\n    print(true is false)\n    print(a >= 3)\n  end fn main\n\nend program logic\n";
const TEXT: &str = "program texts\n\n  fn main\n    let name = \"Mzizi\"\n    print(\"hello, {name}: {1 + 1} \\{braces\\} and \\\"quotes\\\"\")\n  end fn main\n\nend program texts\n";
const NUMBERS: &str = include_str!("../embedded/examples/numbers.mz");
const NUMBERS_OUT: &str = include_str!("../embedded/examples/numbers.expected");
const METHODS: &str = "program methods\n\n  fn main\n    let f = 2.5\n    print(f.round())\n    print(f.floor())\n    print(f.ceil())\n    print(f.to_int())\n    print(16.0.sqrt())\n    print(f.is_nan())\n    print((-3).abs())\n    print(3.max(5))\n    print(1.5.min(0.5))\n    print(2.pow(10))\n    print(4.to_float())\n  end fn main\n\nend program methods\n";
const METHODS_OUT: &str = "3.0\n2.0\n3.0\n2\n4.0\nfalse\n3\n5\n0.5\n1024\n4.0\n";
const CONTROL: &str = include_str!("../embedded/examples/control.mz");
const CONTROL_OUT: &str = include_str!("../embedded/examples/control.expected");
const ELSE_WHEN: &str = "program grades\n\n  fn main\n    print(grade(95))\n    print(grade(75))\n    print(grade(40))\n  end fn main\n\n  fn grade(n: int): text\n    when n >= 90\n      return \"A\"\n    else when n >= 70\n      return \"B\"\n    else\n      return \"C\"\n    end\n  end fn grade\n\nend program grades\n";
const ELSE_WHEN_OUT: &str = "A\nB\nC\n";
const MATCH: &str = "program shapes\n\n  enum shape\n    circle\n    square\n    triangle\n  end\n\n  fn main\n    print(corners(square))\n    print(corners(shape.triangle))\n    let day = 7\n    match day\n      case 6 7\n        print(\"weekend\")\n      else\n        print(\"weekday\")\n    end\n  end fn main\n\n  fn corners(s: shape): int\n    match s\n      case circle\n        return 0\n      case square\n        return 4\n      case triangle\n        return 3\n    end\n  end fn corners\n\nend program shapes\n";
const MATCH_OUT: &str = "4\n3\nweekend\n";
const LOOPS: &str = "program loops\n\n  fn main\n    var total = 0\n    for each i in range(0, to = 10)\n      when i % 2 is 0\n        continue\n      end\n      total = total + i\n    end\n    print(total)\n    var n = 27\n    var steps = 0\n    while n > 1\n      when n % 2 is 0\n        n = n / 2\n      else\n        n = 3 * n + 1\n      end\n      steps = steps + 1\n    end\n    print(steps)\n    var k = 0\n    while true\n      k = k + 1\n      when k * k > 50\n        break\n      end\n    end\n    print(k)\n  end fn main\n\nend program loops\n";
const LOOPS_OUT: &str = "25\n111\n8\n";
const VALUES: &str = "program values\n\n  enum light\n    red\n    amber\n    green\n  end\n\n  fn main\n    let l = amber\n    let action = match l\n      case red\n        \"stop\"\n      case amber\n        \"slow\"\n      case green\n        \"go\"\n    end\n    print(action)\n    print(sign(-3))\n  end fn main\n\n  fn sign(n: int): text\n    return when n < 0\n      \"negative\"\n    else when n is 0\n      \"zero\"\n    else\n      \"positive\"\n    end\n  end fn sign\n\nend program values\n";
const VALUES_OUT: &str = "slow\nnegative\n";
const ERRORS: &str = include_str!("../embedded/examples/errors.mz");
const ERRORS_OUT: &str = include_str!("../embedded/examples/errors.expected");
const MAIN_RESULT: &str = "program halves\n\n  fn main: result(none, text)\n    let a = try half(8)\n    print(\"half of 8 is {a}\")\n    let b = try half(a)\n    print(\"half of {a} is {b}\")\n  end fn main\n\n  fn half(n: int): result(int, text)\n    when n % 2 is 1\n      return error(\"{n} is odd\")\n    end\n    return n / 2\n  end fn half\n\nend program halves\n";
const MAIN_RESULT_OUT: &str = "half of 8 is 4\nhalf of 4 is 2\n";
const COLUMNS: &str = "program columns\n\n  enum level\n    low  say \"fine\"     rank 1\n    high say \"too much\" rank 2\n  end\n\n  fn main\n    let l = high\n    print(\"{l}: {l.say}, rank {l.rank}\")\n    match pick(3)\n      case ok v\n        print(v)\n      case error e\n        print(\"no: {e.say}\")\n    end\n  end fn main\n\n  fn pick(n: int): result(level, level)\n    when n > 2\n      return error(level.high)\n    end\n    return low\n  end fn pick\n\nend program columns\n";
const COLUMNS_OUT: &str = "high: too much, rank 2\nno: too much\n";
const COLLECTIONS: &str = include_str!("../embedded/examples/collections.mz");
const COLLECTIONS_OUT: &str = include_str!("../embedded/examples/collections.expected");
const LISTS: &str = "program lists\n\n  fn main\n    var xs: list(int) = []\n    for each n in range(0, to = 4)\n      xs.push(n * n)\n    end\n    print(xs)\n    print(xs[2] otherwise 0)\n    print(xs[7] otherwise -1)\n    xs[0] = 5\n    print(\"{xs.length()} {5 in xs} {xs is none}\")\n    for each x in xs\n      print(x)\n    end\n  end fn main\n\nend program lists\n";
const LISTS_OUT: &str = "[0, 1, 4, 9]\n4\n-1\n4 true false\n5\n1\n4\n9\n";
const MAPS: &str = "program maps\n\n  fn main\n    var stock: map(text, int) = [\"fig\": 3]\n    stock[\"pear\"] = 2\n    stock[\"fig\"] = 4\n    print(stock)\n    print(stock[\"kiwi\"] otherwise 0)\n    let tags: set(text) = [\"b\", \"a\", \"b\"]\n    print(tags)\n    for each k in stock.keys()\n      print(\"{k}: {stock[k] otherwise 0}\")\n    end\n  end fn main\n\nend program maps\n";
const MAPS_OUT: &str = "[\"fig\": 4, \"pear\": 2]\n0\n[\"a\", \"b\"]\nfig: 4\npear: 2\n";
const OPTIONS: &str = include_str!("../embedded/examples/options.mz");
const OPTIONS_OUT: &str = include_str!("../embedded/examples/options.expected");
const LIVE: &str = r#"component counter
  prop label: text
  prop on_changed: event(int)
  state count: int = 0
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
  contract
    slot is "counter"
  end
end component counter
"#;

const ADDED: &str = r#"component field
  prop name: text
  prop more: attrs allow "id" "aria-*" "placeholder"
  view
    entry
      slot = "field"
      name = name
      more
    end
  end
  contract
    slot is "field"
  end
end component field
"#;

const COMPONENT: &str = include_str!("../embedded/primitives/badge.mz");
const SERVICE: &str = "service t\n  route r\n    get \"/r\"\n    respond 200\n  end\n  contract\n    example get \"/r\" status is 200\n  end\nend service t\n";

const fn run(source: &'static str, output: &'static str) -> Example {
    Example {
        source,
        output: Some(output),
    }
}

const fn checked(source: &'static str) -> Example {
    Example {
        source,
        output: None,
    }
}

// ------------------------------------------------------------------- features

/// The language's features, other than operators and types (which [`registry`] derives from
/// [`crate::expr`]) and commands ([`COMMANDS`]). A feature that lands adds its entry here.
pub const FEATURES: &[Feature] = &[
    Feature {
        name: "program",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0013 §1, §13, §18.6; RFC-0014 §1",
        grammar: &[
            "program <name>\n  fn main\n    …\n  end fn main\nend program <name>",
            "program <name>\n  enum <name>\n    …\n  end\n  fn main\n    …\n  end fn main\n  fn <name>(…): <type>\n    …\n  end fn <name>\nend program <name>",
        ],
        teach: "A program is a file that runs. Its first line is `program <name>` and its last is `end program <name>`, with snake_case names; it holds `fn`s and `enum`s, and every statement lives inside a `fn`. Exactly one `fn main`, with no parameters, is the entry point; it returns nothing, or `result(none, E)` so it can use `try` (its own entry, `main returning a result`). A program's output is what it prints. One program per file. It may import flat sibling modules before declarations; save the two module examples as geometry.mz and main.mz in the same directory. `mz run` checks the program and its import closure, lowers it to Rust and runs it; `mz build` writes the Rust package.",
        types: "",
        codes: &[
            "MZ0901", "MZ0902", "MZ0204", "MZ0205", "MZ0207", "MZ0208", "MZ0310", "MZ0411",
        ],
        examples: &[
            run(HELLO, HELLO_OUT),
            checked(MODULE_GEOMETRY),
            run(MODULE_MAIN, MODULE_MAIN_OUT),
        ],
    },
    Feature {
        name: "module",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0014 §1",
        grammar: &[
            "module <name>\n  import <sibling>\n  public fn <name>(…): <type>\n    …\n  end fn <name>\nend module <name>",
        ],
        teach: "A module is a library file named <name>.mz. It has no fn main. Its imports are flat sibling files; only top-level declarations marked public are available to other files. Save the two examples as geometry.mz and main.mz together; check a module directly, run its importing program, or build it with `mz build --lib` for Rust to call.",
        types: "A module contributes its own declarations and their types, not a value; a module's nominal types keep their defining module identity.",
        codes: &["MZ1001", "MZ1003", "MZ1007"],
        examples: MODULE_EXAMPLES,
    },
    Feature {
        name: "import",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0014 §1.2, §1.4, §8",
        grammar: &["import <sibling>"],
        teach: "Import a sibling <name>.mz before other declarations. Imports are flat, explicitly named, and cannot form a cycle; a program cannot be imported. A direct import makes public names available only as module.name. Save the examples as geometry.mz and main.mz together.",
        types: "An import introduces a module namespace, not a local binding; the name must not collide with another import or local declaration.",
        codes: &["MZ1002", "MZ1003", "MZ1006", "MZ1007", "MZ1008", "MZ1009"],
        examples: MODULE_EXAMPLES,
    },
    Feature {
        name: "public",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0014 §1.3",
        grammar: &[
            "public fn <name>(…): <type>",
            "public record <name>",
            "public enum <name>",
        ],
        teach: "Mark a top-level module declaration public to make it visible to a direct importer. Unmarked declarations are private, including multiply in geometry.mz. Programs and local bindings do not export declarations. Save the examples as geometry.mz and main.mz together.",
        types: "Public declarations cannot expose private nominal types in their signatures.",
        codes: &["MZ1004", "MZ1006"],
        examples: MODULE_EXAMPLES,
    },
    Feature {
        name: "qualified names",
        kind: Kind::Lexical,
        depth: Depth::Full,
        rfc: "RFC-0014 §1.2, §1.3",
        grammar: &[
            "<module>.<member>",
            "<module>.<record>(…)",
            "<module>.<enum>.<variant>",
        ],
        teach: "Use module.name for a function, public nominal type or other public member of a directly imported module. Do not write a private, indirectly imported or unqualified module member. Save the two examples as geometry.mz and main.mz in one directory to see a qualified record and function call.",
        types: "Qualified records and enums carry the nominal identity of the module where they are declared; arguments are checked against the actual imported signature.",
        codes: &["MZ0707", "MZ0905", "MZ1004", "MZ1005", "MZ1008"],
        examples: MODULE_EXAMPLES,
    },
    Feature {
        name: "component",
        kind: Kind::Declaration,
        depth: Depth::KindOnly,
        rfc: "RFC-0001, RFC-0006, RFC-0008, RFC-0010",
        grammar: &[
            "component <name>\n  import <component or module>\n  prop …\n  view\n    …\n  end\n  contract\n    …\n  end\nend component <name>",
            "<imported component>\n  <its prop> = <value>\n  <what fills its content prop>\nend",
        ],
        teach: "A component is a UI unit: props, records and enums, a view, and a contract block that `mz contract` evaluates against the component's own declarations. A component checks, has an outline, IR and hash (`mz outline`, `mz ir`, `mz hash`), and lowers with `mz build <file.mz> --out <dir> --lib` to a Rust library (RFC-0017 §10): `defaults(…)` takes the props an app must pass and returns the rest at their defaults, `Props::default()` leaves the first ones empty where they are texts and numbers, and `html(&props)` returns the markup, with every value escaped and an address a browser would run left out. What a component remembers and how it answers a person are the entry `state`. One component draws another: `import button` under its first line, then `button` as an element, with an attribute for each of that component's props (`label = cancel_label`, `variant = button.button_variant.ghost`) and, when it has one `content` prop, what is inside it as that content; when it has several, each child is named after the one it fills. A prop's type is checked, one left out has its default, and an attribute that is not a prop is an error. `button.mz` is beside this file and holds `component button`. An `import <module>` line right after the component's first line gives it that module's public records and enums, for props: `prop screen: registration.screen`. A `content` prop is what the caller drew, placed by its name alone on a line. `disabled`, `checked`, `required`, `hidden` and the like take a bool and are there or not. A `style` element holds a stylesheet as its `text`, the one text that is written as it is: one with a `<`, a backslash or something that fetches (`@import`, `url(…)`) is left out. A `{…}` in a view string holds a path or `int` arithmetic (`+ - * / %`, parentheses, `min`, `max`; RFC-0017 §6). An attribute may be conditional: `role = \"none\" when decorative else \"separator\"`, with `else … when …` links, and absent when no guard holds and there is no plain `else` (RFC-0017 §6, tracker U10); `none` as a value omits it. Its full harness entry, with its grammar and codes, is a later slice; its codes are on the pending list.",
        types: "A prop of an imported component takes exactly its declared type; an `option(T)` prop also takes a `T` or `none`. An imported component's own enum or record is named `<component>.<name>`.",
        codes: &["MZ0717", "MZ0718", "MZ0721"],
        examples: &[checked(COMPONENT)],
    },
    Feature {
        name: "state",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0017 §11",
        grammar: &[
            "state <name>: <type> = <expression>",
            "let <name>: <type> = <expression>",
            "fn <name>\n  <statements>\nend",
            "fn <name>(<value>: <text, int or enum>)\n  <statements>\nend",
            "tap = <fn or event>",
            "for each <item> in <list> at <place>\n  key = <item>.<field>\n  let <name>: <type> = <expression>\n  …\nend",
            "for each <item> in <list> at <place>\n  key = <item>.<field>\n  let <name>: content = <list of content>[<place>]\n  …\nend",
        ],
        teach: "A component can remember, and answer a person. `state open: int = 0` is what it remembers while it is on a page; its value starts from the props. `let next: int = open + 1` is worked out from props, states and earlier `let`s, and changes with them; a `let` at the start of a `for each`, after its `key`, is worked out for each item. There, `let extra: content = more[i]` is what the app gave for that place in a `list(content)` prop, and nothing where it gave none. Both hold an expression of a program (RFC-0013), which may take several lines and may call a public `fn` of an imported module. A `fn` changes states (`open = to`) and tells the app (`emit on_pick(name)`), with the statements of a program, and a line may call another `fn` of the component. An element is wired with `tap`, `change`, `input` or `submit`, each naming a `fn` or an event prop; a `fn` that takes a value takes what the control holds, its `value`. The first element can also have `swipe = <fn>`, which takes how far it went in pixels to the right, and `ready = <fn>`, which runs once the page can answer. A `picture` can have `failed = <fn>`, for one that does not come: a `fn` that takes a value takes the `value` written on the picture, such as its place in a list. `swiped = true` marks what moves under the finger, and `shortcut = \"ArrowLeft\"` presses a button from the keyboard. Every attribute and text that reads a state is set again after each answer, and elements are drawn again only where a `when`, a `for each` or a component inside changes. `mz build --lib` writes `start`, one function for each `fn`, `html_at` and `shown_at` for Rust, and `step` and `draw` for a page, which the crate's `page` feature builds to WebAssembly; a folder of components builds to one module for them all. A component that has a state or a `fn` is not drawn inside another: take it as `content`.",
        types: "`state` and `let` always say their type, which is any type a prop has but an event, `content` and `attrs`. Only a `let` in a `for each` may be `content`, and then it is one of a list of the app's own. What a wired `fn` takes is `text`, `int` or an enum; one that only another `fn` calls takes any type.",
        codes: &["MZ0719", "MZ0707", "MZ0711"],
        examples: &[checked(LIVE)],
    },
    Feature {
        name: "attrs",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0017 §4",
        grammar: &[
            "prop <name>: attrs",
            "prop <name>: attrs allow \"<name>\" \"<start>-*\"",
        ],
        teach: "`prop more: attrs` lets an app add attributes of its own to one element, the one in which the prop's name stands alone on a line. It takes `id`, `title`, `lang`, `dir`, `aria-*` and `data-*`, or only what stands after `allow`. Any other name an app gives is left out, and so is what would run (`onclick`), restyle (`style`) or reach the page's script (`data-on-click`). An attribute the component writes itself wins. Where this component is drawn inside another, an attribute that is none of its props goes here: `aria_label = \"Close\"` on `button`.",
        types: "A component has at most one `attrs` prop, it has no default, and it is placed once. To pass it on to a component inside, write `more = more` on that component.",
        codes: &["MZ0720"],
        examples: &[checked(ADDED)],
    },
    Feature {
        name: "service",
        kind: Kind::Declaration,
        depth: Depth::KindOnly,
        rfc: "RFC-0011, RFC-0010",
        grammar: &[
            "service <name>\n  route <name>\n    get \"/path\"\n    respond 200\n  end\n  contract\n    …\n  end\nend service <name>",
        ],
        teach: "A service is an HTTP backend: records, routes with handlers, a fallback and a contract block. `mz contract` runs it in process against its contract, and `mz build` lowers it to a local Rust + axum package. Its full harness entry is a later slice; its codes are on the pending list.",
        types: "",
        codes: &[],
        examples: &[checked(SERVICE)],
    },
    Feature {
        name: "fn",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §6",
        grammar: &[
            "fn <name>\n  …\nend fn <name>",
            "fn <name>(<param>: <type>, …): <type>\n  …\nend fn <name>",
        ],
        teach: "A function is declared with `fn`, its parameters each written `name: type`, and its return type after `:`. A function with no parameters has no parentheses, and one that returns nothing has no return type. It closes with `end fn <name>`. Calls give every argument by position, in the signature's order: there are no defaults, no named arguments and no overloading. Functions may recurse and may be called before they are declared.",
        types: "Each argument has its parameter's type. A function with a return type returns a value of that type on every path; a call to one that returns nothing has no value.",
        codes: &[
            "MZ0903", "MZ0904", "MZ0905", "MZ0906", "MZ0909", "MZ0204", "MZ0206", "MZ0207",
            "MZ0208", "MZ0306", "MZ0701",
        ],
        examples: &[run(FIB, FIB_OUT)],
    },
    Feature {
        name: "let",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §5",
        grammar: &["let <name> = <value>", "let <name>: <type> = <value>"],
        teach: "`let` binds a name that never changes. Every binding has a value. A name is visible from the line after its binding to the end of its block, and is bound at most once in a function: there is no shadowing. `const`, `val`, `auto` and Go's `:=` are not Mzizi.",
        types: "The binding has its value's type; a written type must equal it. A call that returns nothing cannot be bound.",
        codes: &["MZ0920", "MZ0921", "MZ0925", "MZ0926", "MZ0707", "MZ0711"],
        examples: &[run(BINDINGS, "area 42\n")],
    },
    Feature {
        name: "var",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §5",
        grammar: &["var <name> = <value>", "var <name>: <type> = <value>"],
        teach: "`var` binds a name that can be assigned again. It follows `let`'s rules of scope, and a `var` that is never assigned is a warning whose exact fix makes it a `let`. `let mut` and `mut` are Rust's: write `var`.",
        types: "As `let`; every later assignment has the binding's type.",
        codes: &["MZ0924", "MZ0925", "MZ0926"],
        examples: &[run(BINDINGS, "area 42\n")],
    },
    Feature {
        name: "assignment",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §5.1",
        grammar: &["<name> = <value>"],
        teach: "`name = value` assigns a `var` already bound in scope. A `let` or a parameter cannot be assigned. A first assignment with no `let` or `var` is an error whose fix inserts one. `+=`, `-=`, `*=`, `/=`, `++` and `--` are not Mzizi: write `x = x + 1`.",
        types: "The value has the binding's type.",
        codes: &["MZ0918", "MZ0922", "MZ0923", "MZ0711"],
        examples: &[run(BINDINGS, "area 42\n")],
    },
    Feature {
        name: "when",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.1",
        grammar: &[
            "when <condition>\n  …\nend",
            "when <condition>\n  …\nelse\n  …\nend",
        ],
        teach: "`when` is Mzizi's conditional statement, in a function body: a `bool` condition, a block, an optional `else` block, and a bare `end`. There is no truthiness, no trailing `:` and no braces, and `if` is not a word of the language. A three-way choice continues with `else when` (its own entry); a choice over one enum's variants is a `match`.",
        types: "The condition is a `bool`.",
        codes: &["MZ0712", "MZ0407", "MZ0937", "MZ0917"],
        examples: &[run(WHEN, "negative\nzero\n")],
    },
    Feature {
        name: "return",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §6.2",
        grammar: &["return <value>", "return"],
        teach: "`return` leaves the function, with a value when the function has a return type and without one when it has none. Every path through a function with a return type ends in `return`. A line after a `return` that every path takes can never run, and is an error whose exact fix deletes it.",
        types: "The value has the function's return type.",
        codes: &["MZ0906", "MZ0907", "MZ0908"],
        examples: &[run(WHEN, "negative\nzero\n")],
    },
    Feature {
        name: "expression statement",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §3, §16",
        grammar: &["<call>"],
        teach: "A line that is only an expression must be a call whose value, if any, is used: `print(x)` or a call to a function that returns nothing. A value nothing reads is an error: bind it, return it or print it.",
        types: "",
        codes: &["MZ0916", "MZ0917"],
        examples: &[run(HELLO, HELLO_OUT)],
    },
    Feature {
        name: "print",
        kind: Kind::Function,
        depth: Depth::Full,
        rfc: "RFC-0013 §1, §3.8",
        grammar: &["print(<value>)"],
        teach: "`print(value)` writes one value's text form and a newline to standard output. It takes exactly one value; to print several, interpolate them into one text: `print(\"{a} and {b}\")`. `console.log`, `println!`, `fmt.Println`, `puts` and `print x` are other languages', with exact fixes where one exists.",
        types: "The value is an `int`, a `float`, a `bool`, a `text` or an enum's variant, which prints as its name: each has a text form (RFC-0013 §3.8). A result has none: match it or `try` it first. `print` returns nothing.",
        codes: &["MZ0980", "MZ0905"],
        examples: &[run(HELLO, HELLO_OUT)],
    },
    Feature {
        name: "text literal",
        kind: Kind::Lexical,
        depth: Depth::Full,
        rfc: "RFC-0013 §3.1, §3.6",
        grammar: &["\"…\"", "\"… {<expr>} …\""],
        teach: "Text is written in double quotes on one line. `{expr}` interpolates a value's text form, and interpolation is the one way to build text: `+` on text is an error with a fix to interpolation. An interpolation holds one value and no string literal. The escapes are `\\n`, `\\t`, `\\\"`, `\\\\`, `\\{`, `\\}` and `\\u{…}`, a character by its number in hexadecimal: `\\u{a0}` is a space that does not break.",
        types: "A literal is `text`. An interpolated value is an `int`, a `float`, a `bool`, a `text` or an enum's variant; a result is not.",
        codes: &["MZ0102", "MZ0714", "MZ0917", "MZ0912"],
        examples: &[run(TEXT, "hello, Mzizi: 2 {braces} and \"quotes\"\n")],
    },
    Feature {
        name: "comment",
        kind: Kind::Lexical,
        depth: Depth::Full,
        rfc: "RFC-0001 §1, RFC-0013 §16",
        grammar: &["## <text>"],
        teach: "A comment is a line starting with `##`. `//` and `#` do not start a comment in a program: each is an error whose exact fix writes `##`.",
        types: "",
        codes: &["MZ0911"],
        examples: &[run(FIB, FIB_OUT)],
    },
    Feature {
        name: "names",
        kind: Kind::Lexical,
        depth: Depth::Full,
        rfc: "RFC-0001 §2, RFC-0013 §5.2, §5.3",
        grammar: &["<name>", "snake_case"],
        teach: "A name reads the binding or parameter it names, from the line after its binding to the end of its block. Every name is snake_case; a camelCase name is an error whose exact fix writes its snake_case form. A binding cannot reuse a function's name, an enum's or a variant's name, a built-in name (`int`, `bool`, `text`, `list`, `option`, `print`, `range`), a word of the language, or any name starting with `mz_`.",
        types: "",
        codes: &["MZ0101", "MZ0104", "MZ0921", "MZ0707", "MZ0920"],
        examples: &[run(BINDINGS, "area 42\n")],
    },
    Feature {
        name: "else when",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.1",
        grammar: &["when <condition>\n  …\nelse when <condition>\n  …\nelse\n  …\nend"],
        teach: "`else when <condition>` continues a `when` and shares its one `end`, as many times as needed; a final `else` takes what is left. Python's `elif` and the `else if` of TypeScript and Rust are other languages': the exact fix writes `else when`. A chain whose every condition is `<name> is <variant>` of one enum is a `match`, which checks that every variant has a case: that chain is an error whose guess fix rewrites it as one.",
        types: "Each condition is a `bool`.",
        codes: &["MZ0712", "MZ0933", "MZ0936", "MZ0937", "MZ0917"],
        examples: &[run(ELSE_WHEN, ELSE_WHEN_OUT)],
    },
    Feature {
        name: "match",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.2",
        grammar: &["match <value>\n  case <value> …\n    …\n  else\n    …\nend"],
        teach: "`match` tests one value against `case` lines, each listing one or more literals or variants separated by spaces (`case 6 7`), each followed by its block; `else`, last, takes the rest, and one `end` closes it. It takes an enum, an `int`, a `text`, a `bool` or a result (its own entry, `match on a result`). On an enum it covers every variant or ends with `else`; on an `int` or a `text` it ends with `else`. A case that can never run is an error whose exact fix deletes it. There are no guards. `switch`, `default:`, `case _` and `_ =>` are other languages': exact fixes write `match` and `else`. A `match` over a `float` is an error: compare with `when`.",
        types: "Each case value has the matched value's type; a bare variant is read against the matched enum.",
        codes: &[
            "MZ0930", "MZ0931", "MZ0933", "MZ0937", "MZ0711", "MZ0912", "MZ0708", "MZ0917",
        ],
        examples: &[run(MATCH, MATCH_OUT), run(CONTROL, CONTROL_OUT)],
    },
    Feature {
        name: "for each",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.3, §6.5",
        grammar: &[
            "for each <name> in range(<from>, to = <to>)\n  …\nend",
            "for each <name> in <list>\n  …\nend",
        ],
        teach: "`for each x in xs` runs its block once for each element of a list, in order, over the value the list had when the loop began, so changing the list in the body changes the next use of its name, not this loop. `for each i in range(a, to = b)` counts the `int`s from `a` up to but not including `b`. The name is bound in the block only and cannot be assigned. A map is iterated through `m.keys()` and a set through `s.to_list()`, both in key order: `for each k in m` is an error whose fix writes `m.keys()`. Python's `for x in xs`, TypeScript's `for (const x of xs)` and Python's `range(n)` get exact fixes; a C-style `for (…; …; …)` is an error with no fix, and so is `for each` over an `int` (its guess is `range(0, to = n)`). `to: b` is written `to = b`.",
        types: "The name has the list's element type, or `int` over a `range`.",
        codes: &[
            "MZ0934", "MZ0927", "MZ0711", "MZ0905", "MZ0920", "MZ0922", "MZ0937", "MZ0710",
        ],
        examples: &[run(LOOPS, LOOPS_OUT), run(LISTS, LISTS_OUT)],
    },
    Feature {
        name: "while",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.3",
        grammar: &["while <condition>\n  …\nend"],
        teach: "`while <condition>` runs its block for as long as the `bool` condition holds, testing it before each pass; it is Mzizi's one conditional loop. `while true` with a `break` is the loop that ends from inside; one with no `break` never ends of itself, so a function may end in it with no `return`. `loop` is Rust's (exact fix `while true`), and `do … while` has no fix.",
        types: "The condition is a `bool`.",
        codes: &["MZ0712", "MZ0934", "MZ0937"],
        examples: &[run(LOOPS, LOOPS_OUT)],
    },
    Feature {
        name: "break",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.3",
        grammar: &["break"],
        teach: "`break` leaves the innermost `for each` or `while`. Outside a loop it is an error; a line after it in the same block can never run.",
        types: "",
        codes: &["MZ0935", "MZ0907"],
        examples: &[run(LOOPS, LOOPS_OUT)],
    },
    Feature {
        name: "continue",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.3",
        grammar: &["continue"],
        teach: "`continue` starts the next pass of the innermost `for each` or `while`. Outside a loop it is an error; a line after it in the same block can never run.",
        types: "",
        codes: &["MZ0935", "MZ0907"],
        examples: &[run(LOOPS, LOOPS_OUT)],
    },
    Feature {
        name: "when or match as a value",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.4",
        grammar: &[
            "let <name> = when <condition>\n  <value>\nelse\n  <value>\nend",
            "return match <value>\n  case <value>\n    <value>\n  else\n    <value>\nend",
        ],
        teach: "A `when` or a `match` may be the whole value of a `let`, a `var`, an assignment or a `return`, and nowhere else: never inside a larger expression or as an argument. Each branch is one line, an expression, and that line is its value. It is total: a `when` has an `else`, and a `match` covers every value. Every branch has one type. There is no ternary.",
        types: "Every branch has the same type, which is the block's.",
        codes: &["MZ0932", "MZ0936"],
        examples: &[run(VALUES, VALUES_OUT)],
    },
    Feature {
        name: "enum",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0013 §1, §7.2, §18.6",
        grammar: &[
            "enum <name>\n  <variant>\n  <variant>\nend",
            "enum <name>\n  <variant> <column> <literal> …\nend",
            "<variant>",
            "<enum>.<variant>",
            "<value>.<column>",
        ],
        teach: "A program declares an enum with one snake_case variant name per line, closed by a bare `end`. A variant may carry columns, each a name and a literal (`negative say \"is below zero\"`); every variant has the same columns, each of one type, and `p.say` reads one, with no parentheses. A variant is written bare (`circle`) where the type expected settles its enum (a comparison's other side, a `case`, an annotated binding, an assignment, a `return`, an argument), and as `<enum>.<variant>` where two enums share it. Variants compare with `is` and order by declaration, and print as their names.",
        types: "Each enum is its own type; its variants are its values. A column has its literals' type.",
        codes: &[
            "MZ0921", "MZ0904", "MZ0206", "MZ0708", "MZ0711", "MZ0704", "MZ0301", "MZ0302",
            "MZ0303",
        ],
        examples: &[
            run(MATCH, MATCH_OUT),
            run(VALUES, VALUES_OUT),
            run(COLUMNS, COLUMNS_OUT),
        ],
    },
    Feature {
        name: "record",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0013 §11, §18.6",
        grammar: &[
            "record <name>\n  field <field>: <type>\n  fn <method>(<params>): <type>\n    …\n  end fn <method>\n  contract\n    always <bool>\n  end\nend",
            "<record>(<field> = <value>, …)",
            "<value> with (<field> = <value>, …)",
            "<value>.<field>",
            "<value>.<method>(<args>)",
        ],
        teach: "A program declares a record with `record <name>` and a bare `end`. Each `field <name>: <type>` line names a field, and a value is built by naming every field once, in declaration order: `point(x = 1.0, y = 2.0)`. There are no zero values: a field left out is an error, and a field that may be absent is an `option`. `p with (x = 3.0)` is a copy of `p` with `x` replaced, and `p` is unchanged. A `fn` inside the record is a method, called on a value as `p.norm()`; its receiver is `self`, always written and never declared, and a method reads `self` and returns a value, since assigning to `self` is an error (a method that changes `self` is designed, not built: it returns a changed copy with `with`). A `contract` block of `always <bool>` lines holds for every value: a value that breaks one traps when it is built or changed (exit 101), and a literal that breaks one is an error at check time. A clause reads the fields and calls nothing: a method called on a field's value (`i.dbl()`, with `i` a field) is `MZ0975`, and a bare call such as `width()` is `MZ0707`, since a clause has no implicit `self`. Records compare with `is`, print as `point(x = 1.0, y = 2.0)`, and are copied when read.",
        types: "Each record is its own type. `p.x` has the field's declared type, and `p.m()` the method's return type. A record is not a map key or a set element, and holds no record of itself except through a `list`.",
        codes: &[
            "MZ0808", "MZ0921", "MZ0904", "MZ0950", "MZ0970", "MZ0971", "MZ0974", "MZ0975",
            "MZ0708", "MZ0905", "MZ0711", "MZ0712", "MZ0707", "MZ0917", "MZ0301", "MZ0310",
            "MZ0206", "MZ0919", "MZ0960", "MZ0991",
        ],
        examples: &[run(RECORDS, RECORDS_OUT)],
    },
    Feature {
        name: "record literal",
        kind: Kind::Function,
        depth: Depth::Full,
        rfc: "RFC-0013 §11.1, §11.4",
        grammar: &["<record>(<field> = <value>, …)"],
        teach: "A record's name, called with every field by name, builds a value of it: `span(low = 2, high = 9)`. Each field is given once, in declaration order, with a value of its type; a positional value, a repeated or unknown field, and a field left out are `MZ0808`, and an unknown field's guess is its nearest name. A literal whose fields are all literals and that breaks an `always` clause is `MZ0975` at check time, as it would trap every time it ran.",
        types: "`<record>(…)` → the record's type",
        codes: &["MZ0808", "MZ0975", "MZ0991"],
        examples: &[run(RECORDS, RECORDS_OUT)],
    },
    Feature {
        name: "with",
        kind: Kind::Operator,
        depth: Depth::Full,
        rfc: "RFC-0013 §11.1, §3.5",
        grammar: &["<record> with (<field> = <value>, …)"],
        teach: "`p with (x = 3.0)` is a copy of the record `p` with the named fields replaced, and `p` itself is not changed. It is a postfix form that binds like a method call, so `p with (x = 0.0).norm()` calls `norm` on the copy. Its fields follow the record literal's rules: names of `p`'s record, at least one, each once, in declaration order, and each value of its type. Its mistakes are `MZ0974`. The copy is checked by the record's `always` clauses when it is made: a copy that breaks one traps at run time (`MZ0991`, exit 101), as a changed field does. Only a record literal whose fields are all literals is `MZ0975`, at check time.",
        types: "`<record> with (…)` → the same record's type",
        codes: &["MZ0974", "MZ0975", "MZ0991"],
        examples: &[run(RECORDS, RECORDS_OUT)],
    },
    Feature {
        name: "field",
        kind: Kind::Operator,
        depth: Depth::Full,
        rfc: "RFC-0013 §11.1, §12.1",
        grammar: &["<value>.<field>"],
        teach: "`value.name` with no parentheses reads a column of an enum value (RFC-0013 §12.1) or a field of a record (§11.1). A record's field has its declared type, and is copied out when that type is not `Copy`. A method is called with parentheses, `p.norm()`, and named without them it is `MZ0708`; a name that is no field is `MZ0708` with the nearest field's name as its guess.",
        types: "`<record>.<field>` → the field's type; `<enum>.<column>` → the column's type",
        codes: &["MZ0708", "MZ0950"],
        examples: &[run(RECORDS, RECORDS_OUT)],
    },
    Feature {
        name: "field assignment",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §11.1, §11.4",
        grammar: &["<var>.<field> = <value>"],
        teach: "`p.x = 3.0` replaces one field of a record held by a `var`, and changes that `var` only. On a `let` it is an error whose exact fix makes the binding a `var` (`MZ0960`), as for a list. The record's `always` clauses are checked after the change, at run time: a broken one traps at this line (`MZ0991`, exit 101). Assigning to a field of `self` is `MZ0971` in a method, which returns a changed copy with `with` instead.",
        types: "The value has the field's type. The record is a `var` and is changed in place.",
        codes: &["MZ0960", "MZ0711", "MZ0708", "MZ0971", "MZ0970", "MZ0991"],
        examples: &[run(RECORDS, RECORDS_OUT)],
    },
    Feature {
        name: "function values",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0018 §1, §2, §3",
        grammar: &[
            "fn <name>(<param>: fn(<type>, …): <type>, …)",
            "let <name>: fn(<type>, …): <type> = <fn name>",
            "<name>(<arguments>)",
        ],
        teach: "A parameter or a `let` or `var` may have a function type, `fn(int): bool`, or `fn(text)` for a function that returns nothing. A `fn` of the program is a value by its bare name where a function type is expected: an argument to a parameter of that type, or the value of a `let` or `var` that declares it. A function value is called like any function, `check(x)`, with the arguments its type gives by position. It carries nothing: a value is the name of one `fn`, so it reads no local of the code around it (inline functions and captures are designed, not built). A function type is not a record field, a collection element, a payload or a return type (`MZ0977`), and a bare `fn` name anywhere else, or one whose signature does not fit the type expected, is `MZ0909`. A function value has no text form and no equality. Lowers to Rust's `fn(…) -> …` pointer.",
        types: "`fn(T, …): R`: `T` and `R` any types a `fn` parameter and result have; no `R` for a function that returns nothing. Lowers to `fn(…) -> …`.",
        codes: &["MZ0909", "MZ0977", "MZ0905", "MZ0306"],
        examples: &[run(FN_VALUES, FN_VALUES_OUT)],
    },
    Feature {
        name: "result",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0013 §2, §12.1, §12.3",
        grammar: &[
            "fn <name>(…): result(<type>, <error type>)",
            "fn <name>(…): result(none, <error type>)",
        ],
        teach: "A function that can fail says so in its return type, `result(T, E)`, or `result(none, E)` when it produces nothing but can fail. `return v` returns success, `return error(e)` failure, and `return r` passes a result of the function's own type through. A caller matches the result (`match r` with `case ok v` and `case error e`) or propagates its error with `try`; any other use of a result is an error, including discarding it, printing it, comparing it, passing it or storing it in a `var`. A `let` may hold one until it is matched. A result is never a parameter, nor inside another result. There are no exceptions.",
        types: "`result(T, E)`: `T` any type or `none`, `E` any type with a text form, an enum by preference. Lowers to Rust's `Result<T, E>`.",
        codes: &["MZ0950", "MZ0306", "MZ0701"],
        examples: &[run(ERRORS, ERRORS_OUT)],
    },
    Feature {
        name: "main returning a result",
        kind: Kind::Declaration,
        depth: Depth::Full,
        rfc: "RFC-0013 §12.5, §13.1",
        grammar: &["fn main: result(none, <error type>)"],
        teach: "`fn main` may return `result(none, E)`, so `try` can be used in it. When it returns an error, the program writes `mz: error MZ0992: main returned an error: <text form>` to standard error and `mz run` exits 1; reaching `end fn main` is success, exit 0.",
        types: "",
        codes: &["MZ0902", "MZ0992"],
        examples: &[run(MAIN_RESULT, MAIN_RESULT_OUT), run(ERRORS, ERRORS_OUT)],
    },
    Feature {
        name: "match on a result",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §12.2, §7.2",
        grammar: &["match <result>\n  case ok <name>\n    …\n  case error <name>\n    …\nend"],
        teach: "A `match` on a result has exactly two cases, `case ok <name>` binding the success value and `case error <name>` binding the error, each in its own block; both are required, and there is no `else`, whose exact fix deletes it. `case ok` binds no name when the success is `none`. A `match` on a result may also be the value of a `let` or a `return`.",
        types: "The name `case ok` binds has the success type, and `case error`'s the error type.",
        codes: &["MZ0930", "MZ0931", "MZ0917", "MZ0921"],
        examples: &[run(ERRORS, ERRORS_OUT), run(COLUMNS, COLUMNS_OUT)],
    },
    Feature {
        name: "error",
        kind: Kind::Function,
        depth: Depth::Full,
        rfc: "RFC-0013 §12.1, §12.4",
        grammar: &["return error(<value>)", "let <name> = error(<value>)"],
        teach: "`error(e)` is a function's failure, of its own result type: `return error(e)` returns it. It is written only in a function that returns `result(T, E)`, with `e` of type `E`. Rust's `Ok(v)` and `Err(e)` get exact fixes (`v` and `error(e)`), and so do `throw e` and `raise e` (`return error(e)`) when `e` visibly has the error type. `.unwrap()` and `.expect(…)` have no fix: an error is never turned into a crash.",
        types: "`error(E)` → the enclosing function's `result(T, E)`.",
        codes: &["MZ0953", "MZ0952", "MZ0954", "MZ0908"],
        examples: &[run(ERRORS, ERRORS_OUT), run(MAIN_RESULT, MAIN_RESULT_OUT)],
    },
    Feature {
        name: "postfix ?",
        kind: Kind::Lexical,
        depth: Depth::Full,
        rfc: "RFC-0013 §12.2",
        grammar: &["try <result>"],
        teach: "Rust's postfix `?` is lexed in a program only to be repaired: `f(x)?` is Mzizi's prefix `try f(x)`, and `f(x)?.y` is `(try f(x)).y`, both exact fixes. A chain of them is one diagnostic. After a type (`int?`) it is still `MZ0104`: an optional type is `option(T)`.",
        types: "",
        codes: &["MZ0952", "MZ0104"],
        examples: &[run(MAIN_RESULT, MAIN_RESULT_OUT)],
    },
    Feature {
        name: "bracket literal",
        kind: Kind::Lexical,
        depth: Depth::Full,
        rfc: "RFC-0013 §3.1, §9.1",
        grammar: &["[<value>, <value>, …]", "[<key>: <value>, …]", "[]"],
        teach: "A bracket literal builds a collection. `[1, 2, 3]` is a list, or a set where a `set(K)` is expected (a repeated element keeps one); `[\"a\": 1, \"b\": 2]` is a map. `[]` is empty, and needs its type from where it stands: `let xs: list(int) = []`, a parameter, a return type. Every element has one type. With nothing to say otherwise, a literal is a list. An empty literal with no type to take, mixed element types, entries mixed with elements and a map key written twice are errors. `{\"a\": 1}` is not a form. Mzizi has no tuples: `(a, b)` is an error, and two values that travel together are a record.",
        types: "A literal's type is the collection expected where it stands, or `list(T)` of its elements' type `T`, or `map(K, V)` of its entries'.",
        codes: &["MZ0961", "MZ0963", "MZ0964", "MZ0711", "MZ0917"],
        examples: &[run(COLLECTIONS, COLLECTIONS_OUT), run(MAPS, MAPS_OUT)],
    },
    Feature {
        name: "index",
        kind: Kind::Operator,
        depth: Depth::Full,
        rfc: "RFC-0013 §3.7, §3.5",
        grammar: &["<list>[<int>]", "<text>[<int>]", "<map>[<key>]"],
        teach: "`xs[i]` is the element at position `i` of a list, counted from 0, and `m[k]` the value at key `k` of a map, each as an option: `none` when `i` is outside the list or `k` is not a key. `s[i]` on text is the one character at scalar-value position `i`, as an option of text. An option is read with `otherwise`: `xs[i] otherwise 0`, or bound to a name and asked first (see `none`). Indexing never traps. There is no `.get`: `xs.get(i)` is an error whose exact fix writes `xs[i]`. A literal negative index, Python's count from the end, is an error whose guess writes `xs[xs.length() - 1]`. A set has no index.",
        types: "list(T)[int] → option(T); text[int] → option(text); map(K, V)[K] → option(V)",
        codes: &["MZ0711", "MZ0710", "MZ0915", "MZ0917"],
        examples: &[
            run(LISTS, LISTS_OUT),
            run(MAPS, MAPS_OUT),
            run(TEXT_OPS, TEXT_OPS_OUT),
        ],
    },
    Feature {
        name: "indexed assignment",
        kind: Kind::Statement,
        depth: Depth::Full,
        rfc: "RFC-0013 §9.2, §4.3",
        grammar: &["<var>[<int>] = <value>", "<var>[<key>] = <value>"],
        teach: "`xs[i] = v` replaces a list's element, and traps (exit 101) when `i` is outside the list: a statement has no value to make an option of. `m[k] = v` inserts or replaces a map's value. Either changes a `var`: on a `let` it is an error whose exact fix makes the binding a `var`. A set has no index: `s.insert(v)` adds to one.",
        types: "The index is an `int` for a list and the key type for a map; the value is the element or value type.",
        codes: &["MZ0960", "MZ0711", "MZ0991", "MZ0917"],
        examples: &[run(LISTS, LISTS_OUT), run(MAPS, MAPS_OUT)],
    },
    Feature {
        name: "none",
        kind: Kind::Operator,
        depth: Depth::Full,
        rfc: "RFC-0013 §3.3, §3.4, §8",
        grammar: &[
            "<option or collection> is none",
            "<option or collection> is not none",
            "none",
        ],
        teach: "A collection's emptiness is `c is none`, and having elements is `c is not none`. `c is []`, `c.length() is 0` and `c.is_empty()` are other languages' spellings, each with the fix to `is none`; `when xs` is truthiness, an error whose guess asks `xs is not none`. `none` is also the missing value of an `option(T)`, wherever an option is expected: a field, an argument, a `return`, a `let` with its type. `x is none` asks whether it is missing, and from there `x` is read as its value where it is known to be there: inside `when x is not none`, in the `else` of `when x is none`, after a `when x is none` that leaves (`return`, `break`, `continue`), and on the right of `and` and `or`. It holds for a name and for a field of one (`t.left`), until something is assigned that could take it away.",
        types: "option, list, map or set `is none` → bool; `none` where an option(T) is expected → option(T)",
        codes: &["MZ0962", "MZ0912", "MZ0961", "MZ0710", "MZ0712"],
        examples: &[
            run(OPTIONS, OPTIONS_OUT),
            run(LISTS, LISTS_OUT),
            run(COLLECTIONS, COLLECTIONS_OUT),
        ],
    },
    Feature {
        name: "range",
        kind: Kind::Function,
        depth: Depth::Full,
        rfc: "RFC-0013 §7.3, §6.5",
        grammar: &["range(<from>, to = <to>)"],
        teach: "`range(a, to = b)` is the list of `int`s from `a` up to but not including `b`, empty when `b` is not above `a`. On a `for each` line it is a counted loop and builds no list; elsewhere, a list too long to hold in memory traps (exit 101). Python's `range(n)` gets the exact fix `range(0, to = n)` on a `for each` line.",
        types: "range(int, to = int) → list(int)",
        codes: &["MZ0905", "MZ0927", "MZ0934", "MZ0991"],
        examples: &[run(COLLECTIONS, COLLECTIONS_OUT), run(LOOPS, LOOPS_OUT)],
    },
];

/// The `mz` commands. `mz` dispatches on this table, so a command runs only once it is
/// registered here.
pub const COMMANDS: &[Command] = &[
    Command {
        name: "mz check",
        word: "check",
        usage: "mz check [--agent] <file.mz | dir>",
        takes_file: true,
        teach: "Check one file: every diagnostic, in source order, one per true error. `--agent` prints RFC-0001 §4's NDJSON, one diagnostic per line and then a summary line. Exits 0 with no errors (warnings allowed), 1 with errors, 2 for a usage or I/O problem. Given a directory, it checks every `.mz` file under it, recursively, in sorted path order (hidden directories and `target` are skipped): the diagnostics of each file in turn, each with its own `file` path, and one summary line at the end that adds a `files` count and sums the rest. An unreadable file or a directory with no `.mz` file exits 2, after every readable file has been checked.",
        rfc: "RFC-0001 §4",
    },
    Command {
        name: "mz fix",
        word: "fix",
        usage: "mz fix [--agent] <file.mz>",
        takes_file: true,
        teach: "Apply every `exact` fix in one pass, write the file, and check it again; `guess` fixes are never applied. Exits as `mz check` does on the result.",
        rfc: "RFC-0001 §4.3",
    },
    Command {
        name: "mz contract",
        word: "contract",
        usage: "mz contract [--agent] <file.mz | dir>",
        takes_file: true,
        teach: "Check the file, then evaluate its `contract` block: a component's against its own declarations, a service's by running it in process. A failed assertion exits 1, as an error does. A program's contract block is not built. Given a directory, it does this for every `.mz` file under it, as `mz check` does, and the one summary line sums `contract_clauses` and `contract_failures` over the files.",
        rfc: "RFC-0006, RFC-0010, RFC-0011 §7",
    },
    Command {
        name: "mz outline",
        word: "outline",
        usage: "mz outline <file.mz>",
        takes_file: true,
        teach: "Print a component's interface only, as valid Mzizi. Services and programs are not covered yet (exit 2).",
        rfc: "RFC-0003 §4",
    },
    Command {
        name: "mz hash",
        word: "hash",
        usage: "mz hash <file.mz>",
        takes_file: true,
        teach: "Print a component's root hash in the content-addressed IR and its stored node count. Services and programs are not covered yet (exit 2).",
        rfc: "RFC-0003",
    },
    Command {
        name: "mz ir",
        word: "ir",
        usage: "mz ir <file.mz>",
        takes_file: true,
        teach: "Print every node of a component's IR with its hash and structural path. Services and programs are not covered yet (exit 2).",
        rfc: "RFC-0003",
    },
    Command {
        name: "mz build",
        word: "build",
        usage: "mz build <file.mz> --out <dir> [--lib], or a folder of components with --lib",
        takes_file: true,
        teach: "Check, then lower a service to a local Rust + axum package, or a program to a dependency-free Rust package, in `<dir>`. With `--lib`, lower a module or a component, and what it imports, to a dependency-free Rust library: each module is a `pub mod`, each `public` declaration is `pub`, a parameter of text, a record or a collection is passed by reference, and a trap is a panic. Without a float or `print` the library is `no_std`, for WebAssembly and phones. A component's library has `defaults` and `html` (the `component` entry), and what it draws or imports beside it. A folder with `--lib` is one library of every component in it, with what they share once: `PARTS` has their names, and `draw(part, input)` and `step(part, input)` take one. A file with errors is not lowered (exit 1).",
        rfc: "RFC-0011 §8, RFC-0013 §14, RFC-0014 §6.7",
    },
    Command {
        name: "mz run",
        word: "run",
        usage: "mz run [--release] <program.mz>",
        takes_file: true,
        teach: "Check a program, lower it, build it with `cargo build --offline` and run it, with `mz`'s own messages on standard error. It exits with the program's status: 0, 101 for a trap or a panic, 141 for a closed standard output, or 128 plus the signal that ended it; 3 when the check failed and nothing ran, or the lowered Rust did not compile (`MZ0990`); 2 for a usage, environment or I/O problem.",
        rfc: "RFC-0013 §13.1",
    },
    Command {
        name: "mz harness",
        word: "harness",
        usage: "mz harness version | definition [--agent] | entry <name> [--agent]",
        takes_file: false,
        teach: "Read the language harness. `version` prints the protocol version, the language version and the definition's SHA-256. `definition` prints every entry as JSON, indented, or on one line with `--agent`. `entry <name>` prints one entry. Exits 0, or 2 for a usage problem or an unknown name.",
        rfc: "RFC-0012 §5",
    },
];

// ------------------------------------------------------------------- codes

const PROGRAM: &[&str] = &["program"];
const ALL_KINDS: &[&str] = &["program", "component", "service"];
const PROGRAM_SERVICE: &[&str] = &["program", "service"];
const NONE: &[FixKind] = &[FixKind::None];
const EXACT: &[FixKind] = &[FixKind::Exact];
const NONE_EXACT: &[FixKind] = &[FixKind::None, FixKind::Exact];
const NONE_GUESS: &[FixKind] = &[FixKind::None, FixKind::Guess];
const ALL_FIXES: &[FixKind] = &[FixKind::None, FixKind::Exact, FixKind::Guess];
const EXACT_GUESS: &[FixKind] = &[FixKind::Exact, FixKind::Guess];
const GUESS: &[FixKind] = &[FixKind::Guess];

const fn code(
    code: &'static str,
    rfc: &'static str,
    fixes: &'static [FixKind],
    kinds: &'static [&'static str],
    say: &'static str,
    trigger: &'static str,
) -> Code {
    Code {
        code,
        severity: Severity::Error,
        tool: "mz check",
        say,
        fixes,
        kinds,
        rfc,
        trigger: Some(trigger),
    }
}

/// Every registered diagnostic code, in code order. A code a feature emits is registered
/// here, with a trigger that emits it; component and service codes not yet registered are
/// on [`PENDING_CODES`].
pub const CODES: &[Code] = &[
    code(
        "MZ0101",
        "RFC-0001 §2, RFC-0008 §1",
        ALL_FIXES,
        ALL_KINDS,
        "a name that is not snake_case; the fix writes its snake_case form (a guess where the resolver picks the nearest name it could mean)",
        "program t\n  fn main\n    let myName = 1\n    print(myName)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0102",
        "RFC-0001 §2, §4",
        EXACT_GUESS,
        ALL_KINDS,
        "a string that is not closed on its line; strings cannot span lines, and the fix closes it at the line's end (a guess when it holds an escaped quote)",
        "program t\n  fn main\n    print(\"open)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0103",
        "RFC-0013 §3.1",
        NONE,
        ALL_KINDS,
        "an integer literal that does not fit in an `int`. The one that is the minimum, `9223372036854775808`, is read as the value only under a unary `-` (`-9223372036854775808`); any other use of it is this code",
        "program t\n  fn main\n    print(99999999999999999999)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0104",
        "RFC-0001 §2, RFC-0013 §16",
        NONE,
        ALL_KINDS,
        "a character Mzizi does not use",
        "program t\n  fn main\n    print(1 @ 2)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0105",
        "RFC-0008 §1, §6",
        EXACT,
        ALL_KINDS,
        "a type spelt with symbols, such as `list<text>`, `text[]` or `[text]`; the exact fix writes `list(text)` (in a program the type parser reports `[T]` and `T[]`, since `[` is also a list literal)",
        "component a\n  prop xs: list<text>\nend component a\n",
    ),
    code(
        "MZ0106",
        "RFC-0001 §4, RFC-0013 §16",
        EXACT,
        ALL_KINDS,
        "a spread (`...props`): Mzizi has none, and the exact fix deletes it",
        "component a\n  view\n    mark\n      ...rest\n    end\n  end\nend component a\n",
    ),
    code(
        "MZ0204",
        "RFC-0001 §1.1, §4",
        ALL_FIXES,
        ALL_KINDS,
        "a block that is never closed; the fix inserts its `end`",
        "program t\n  fn main\n    print(1)\nend program t\n",
    ),
    code(
        "MZ0205",
        "RFC-0001 §1.1, §4",
        EXACT,
        ALL_KINDS,
        "an `end` with nothing open to close; the exact fix deletes its line",
        "program t\n  fn main\n    print(1)\n  end fn main\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0206",
        "RFC-0001 §1.1, §4",
        EXACT,
        ALL_KINDS,
        "an `end` that closes the wrong kind of block, such as `end when` for a `when`, which closes with a bare `end`; the exact fix writes the right closer",
        "program t\n  fn main\n    when true\n      print(1)\n    end when\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0207",
        "RFC-0001 §1.1, RFC-0013 §16",
        EXACT,
        ALL_KINDS,
        "an `end` whose name does not match the block it closes; the exact fix writes the right name",
        "program t\n  fn main\n    print(1)\n  end fn mian\nend program t\n",
    ),
    code(
        "MZ0208",
        "RFC-0001 §1.1, RFC-0013 §16",
        EXACT,
        ALL_KINDS,
        "a bare `end` closing a named block (a `fn` or the program); the exact fix adds its name",
        "program t\n  fn main\n    print(1)\n  end\nend program t\n",
    ),
    code(
        "MZ0301",
        "RFC-0001 §1.3, RFC-0013 §7.2, §18.6",
        NONE,
        ALL_KINDS,
        "a line in an enum that is not a variant name, or, in a program, an `enum` line with no name",
        "program t\n  enum e\n    a\n    1\n  end\n  fn main\n    print(a)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0302",
        "RFC-0001 §1.3, RFC-0013 §16, §18.6",
        NONE,
        ALL_KINDS,
        "a variant's column with no value; in a program a column's value is a literal: a text with no `{…}`, an `int` or a `bool`",
        "program t\n  enum e\n    a say x\n    b say \"y\"\n  end\n  fn main\n    print(a.say)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0303",
        "RFC-0001 §1.3, RFC-0013 §16, §18.6",
        NONE,
        ALL_KINDS,
        "a variant missing a column another variant of its enum has (in a component or service, one its first variant has): every variant has every column",
        "program t\n  enum e\n    a say \"x\"\n    b\n  end\n  fn main\n    print(a.say)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0306",
        "RFC-0001 §4",
        NONE,
        ALL_KINDS,
        "a type expected and something else found",
        "program t\n  fn main\n  end fn main\n  fn f(n: 1): int\n    return 1\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0310",
        "RFC-0008 §2",
        NONE,
        ALL_KINDS,
        "tokens left over after a declaration line: one declaration per line",
        "program t extra\n  fn main\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0407",
        "RFC-0001 §1.2, §4",
        EXACT,
        ALL_KINDS,
        "`if`, which is not a word of the language; the exact fix writes `when`",
        "program t\n  fn main\n    if true\n      print(1)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0411",
        "RFC-0001 §4.7, RFC-0013 §18.6",
        NONE,
        ALL_KINDS,
        "blocks or expressions nested past the cap (32 levels in a program); reported once per file",
        "program t\n  fn main\n    print(((((((((((((((((((((((((((((((((((1)))))))))))))))))))))))))))))))))))\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0701",
        "RFC-0008 §6",
        ALL_FIXES,
        ALL_KINDS,
        "an unknown type; the fix names the nearest one",
        "program t\n  fn main\n  end fn main\n  fn f(n: integer): int\n    return 1\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0704",
        "RFC-0008 §6, RFC-0013 §16, §18.6",
        NONE_EXACT,
        ALL_KINDS,
        "a name declared twice: in a program, an enum, a variant of one enum (the exact fix deletes its line) or a column of one variant; in a component or service, a type, a `prop` or a record field, or a type named like a built-in",
        "program t\n  enum e\n    a\n    a\n  end\n  fn main\n    print(a)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0707",
        "RFC-0008 §5.2, §6",
        ALL_FIXES,
        ALL_KINDS,
        "a name bound nowhere in scope, or a function that does not exist; the fix names the nearest (`exact` or a guess, as the checker judges)",
        "program t\n  fn main\n    let count = 1\n    print(cuont)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0708",
        "RFC-0008 §6, RFC-0013 §16",
        ALL_FIXES,
        ALL_KINDS,
        "no such field, variant or method: in a program, a number's, a text's or a collection's method, an enum's variant or column, or a bare variant two enums share; in a component or service, a field, variant or column; the fix names the nearest, or the enum (`exact` or a guess)",
        "program t\n  fn main\n    let f = 2.0\n    print(f.sqrt2())\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0710",
        "RFC-0008 §4, RFC-0013 §8, §3.7",
        NONE,
        ALL_KINDS,
        "an option used where its value is meant: in a program, give it a default with `otherwise` or ask `is not none` first; also an assignment that could take the value away where it is read as there. In a component or service, an option read outside the `else` of `when x is none`",
        "program t\n  fn main\n    let xs = [1, 2]\n    print(xs[0] + 1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0711",
        "RFC-0008 §6, RFC-0013 §7.3, §9",
        ALL_FIXES,
        ALL_KINDS,
        "a value of the wrong kind: a declared type, an assignment, a call to a binding, an interpolation with no text form, a column's type, a `match` over a `float`, a collection's element, index or key, or `for each` over an `int` (guess) or a map or set (fix `m.keys()`, `s.to_list()`)",
        "program t\n  fn main\n    let n: int = \"one\"\n    print(n)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0712",
        "RFC-0008 §4, §6",
        ALL_FIXES,
        ALL_KINDS,
        "a condition that is not a `bool`: Mzizi has no truthiness",
        "program t\n  fn main\n    let n = 1\n    when n\n      print(n)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0714",
        "RFC-0008 §6, RFC-0013 §3.6",
        NONE_EXACT,
        ALL_KINDS,
        "a malformed `{…}` in text: empty, unclosed, a stray `}`, or more than one value",
        "program t\n  fn main\n    print(\"{}\")\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0717",
        "RFC-0017 §3",
        NONE,
        &["component"],
        "another component drawn with its props wrong: one it needs is left out, or may be (a last `when` with no `else`), or one is given twice",
        "component t\n  import part\n  view\n    part\n    end\n  end\nend component t\n",
    ),
    code(
        "MZ0718",
        "RFC-0017 §3",
        NONE,
        &["component"],
        "something inside another component that it has no place for: it has no `content` prop, or has several and the line does not name one; also a module written as an element",
        "component t\n  import part\n  view\n    part\n      label = \"x\"\n      row\n      end\n    end\n  end\nend component t\n",
    ),
    code(
        "MZ0719",
        "RFC-0017 §11",
        NONE,
        &["component"],
        "a `state`, `let`, `fn` or wire that a page cannot do: no type or value, a `fn` that takes what its control does not hold, `swipe` or `ready` not on the first element, `failed` not on a `picture`, a `content` `let` that is not one of a list, or a component that answers inside another",
        "component t\n  state open = 0\n  view\n    row\n    end\n  end\nend component t\n",
    ),
    code(
        "MZ0720",
        "RFC-0017 §4",
        NONE,
        &["component"],
        "the attributes an app adds: an `attrs` prop that no element places or more than one does, a second one, or a name after `allow` that is not an app's to add",
        "component t\n  prop more: attrs allow \"style\"\n  view\n    row\n      more\n    end\n  end\nend component t\n",
    ),
    code(
        "MZ0721",
        "RFC-0017 §5",
        NONE,
        &["component"],
        "a `style` element with no `text`, with elements in it, with a text that changes with a `state`, or with one written in the view that has a `<`, a backslash or something that fetches, such as `url(…)`",
        "component t\n  view\n    style\n      text = \"a < b\"\n    end\n  end\nend component t\n",
    ),
    code(
        "MZ0808",
        "RFC-0011 §3, RFC-0013 §11.1, §16",
        NONE_GUESS,
        PROGRAM_SERVICE,
        "a record built wrong: a positional value, a field the record lacks (its nearest name is the guess), a field given twice, fields out of order, a field left out, or a value of the wrong type; a service's record literal with a field that has no value",
        "program t\n  record point\n    field x: float\n    field y: float\n  end\n  fn main\n    print(point(x = 1.0))\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0901",
        "RFC-0013 §1, §16",
        NONE,
        PROGRAM,
        "a `program` line without a name, statements outside every `fn`, a block a program cannot hold (`view`, `prop`, `route`, …), or anything after `end program`",
        "program t\n  print(1)\n  fn main\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0902",
        "RFC-0013 §1, §13, §16",
        NONE,
        PROGRAM,
        "no `fn main`, a second one, or `main` with parameters or with a return type other than `result(none, E)`",
        "program t\n  fn helper\n    print(1)\n  end fn helper\nend program t\n",
    ),
    code(
        "MZ0903",
        "RFC-0013 §6.1, §16",
        NONE_EXACT,
        PROGRAM,
        "a malformed signature: `def` / `function` / `func` (exact `fn`), `->` (exact `:`), `()` on no parameters (exact delete), `: none` / `: void` (exact delete), an untyped parameter, a default value, a keyword as a name",
        "program t\n  fn main()\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0904",
        "RFC-0013 §6.1, §16",
        NONE,
        PROGRAM,
        "two `fn`s with one name, a `fn` and an `enum` with one name, a `fn` named like a built-in function, or a parameter named twice",
        "program t\n  fn main\n    print(1)\n  end fn main\n  fn f\n    print(1)\n  end fn f\n  fn f\n    print(2)\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0905",
        "RFC-0013 §6.3, §16",
        NONE_GUESS,
        PROGRAM,
        "a call or method with the wrong number of arguments or an argument of the wrong type, or a named argument; the say quotes the signature. A `float` exponent to `pow` gets a guess (`2.0` to `2`, `0.5` to `x.sqrt()`)",
        "program t\n  fn main\n    print(twice(1, 2))\n  end fn main\n  fn twice(n: int): int\n    return n * 2\n  end fn twice\nend program t\n",
    ),
    code(
        "MZ0906",
        "RFC-0013 §6.2, §16",
        NONE_EXACT,
        PROGRAM,
        "a path through a function with a return type that reaches `end fn` without `return`; exact fix when the last line is a value of that type",
        "program t\n  fn main\n    print(one())\n  end fn main\n  fn one: int\n    let n = 1\n  end fn one\nend program t\n",
    ),
    code(
        "MZ0907",
        "RFC-0013 §6.2, §16",
        EXACT,
        PROGRAM,
        "a statement after a `return`, `break` or `continue` that every path takes, which can never run; the exact fix deletes it",
        "program t\n  fn main\n    print(one())\n  end fn main\n  fn one: int\n    return 1\n    print(2)\n  end fn one\nend program t\n",
    ),
    code(
        "MZ0908",
        "RFC-0013 §6.2, §16",
        NONE,
        PROGRAM,
        "a `return` that does not fit its function: a value where none is returned, none where one is, or the wrong type",
        "program t\n  fn main\n    print(one())\n  end fn main\n  fn one: int\n    return \"one\"\n  end fn one\nend program t\n",
    ),
    code(
        "MZ0909",
        "RFC-0013 §6.4, §16",
        NONE_EXACT,
        PROGRAM,
        "a `fn` used as a value where no function type is expected (exact fix `()` when it takes no parameters), a function argument that is not a named `fn` or whose signature does not fit (the say quotes both), or a lambda",
        "program t\n  fn main\n    print(one)\n  end fn main\n  fn one: int\n    return 1\n  end fn one\nend program t\n",
    ),
    code(
        "MZ0910",
        "RFC-0013 §3.3, §3.4, §16",
        ALL_FIXES,
        PROGRAM,
        "an operator spelt from another language: `==` `===` `!=` `!==` `&&` `||` `!` (exact), `not a is b` without parentheses (exact), Python's `x not in xs` (exact `not x in xs`), a contract predicate in an expression (exact), or `**` (guess `x.pow(n)`; no fix when an operand could not be read)",
        "program t\n  fn main\n    print(1 == 1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0911",
        "RFC-0013 §16",
        ALL_FIXES,
        PROGRAM,
        "a comment Mzizi lacks: a line starting with `//` or `#` (exact `##`; a guess when code follows the marker with no space), `/* … */`, or a comment after code (guess: move it to its own line above); `/* … */` on a line of its own, or an unclosed `/*`, has no fix",
        "program t\n  // hello\n  fn main\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0912",
        "RFC-0013 §3.2, §3.6, §16",
        ALL_FIXES,
        PROGRAM,
        "operands of the wrong type: `int` with `float` (exact on an `int` literal), `+` on text (fix to interpolation), unlike types compared, `not` or `-` on the wrong type, `in` on another type than the collection holds, `otherwise` on a non-option, `is none` on what is neither an option nor a collection",
        "program t\n  fn main\n    let a = \"x\"\n    print(a + \"y\")\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0913",
        "RFC-0013 §3.3, §3.4, §16",
        EXACT_GUESS,
        PROGRAM,
        "`and` mixed with `or` without parentheses (the exact fix writes the parentheses the precedence implies), or a chained comparison `a < b < c` (guess: split it with `and`)",
        "program t\n  fn main\n    let a = true\n    let b = false\n    print(a and b or a)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0914",
        "RFC-0013 §3.1, §16",
        NONE_EXACT,
        PROGRAM,
        "a malformed number: `1.` or `.5` (exact: add the `0`), `1_000` (exact `1000`), `0x10`, `1e3`, or a float literal too large for a `float`",
        "program t\n  fn main\n    print(1.)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0915",
        "RFC-0013 §3.7, §4.1, §4.4, §16",
        NONE_GUESS,
        PROGRAM,
        "a fault visible in constants: division by a literal `0`, a literal negative `int` exponent or `repeat` count, a constant `int` overflow, a literal negative index (guess `xs[xs.length() - 1]`), or a literal empty `split` separator (guess `s.chars()`)",
        "program t\n  fn main\n    print(1 / 0)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0916",
        "RFC-0013 §16",
        NONE,
        PROGRAM,
        "an expression statement whose value nothing reads",
        "program t\n  fn main\n    print(1)\n    one()\n  end fn main\n  fn one: int\n    return 1\n  end fn one\nend program t\n",
    ),
    code(
        "MZ0917",
        "RFC-0013 §16",
        NONE,
        PROGRAM,
        "a line a function body cannot read: a value expected and something else found, a missing `)`, an unknown escape, a `\\u{…}` that is no character, a second `else`, a Rust macro, or tokens left over",
        "program t\n  fn main\n    print(1) print(2)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0918",
        "RFC-0013 §5.1, §9.2, §16",
        ALL_FIXES,
        PROGRAM,
        "`+=`, `-=`, `*=`, `/=`, `++` or `--`; the exact fix writes `x = x + 1`. On `xs[i]`, an option, the fix is a guess, `xs[i] = (xs[i] otherwise 0) + 1`, and there is none when no default can be guessed",
        "program t\n  fn main\n    var n = 1\n    n += 1\n    print(n)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0919",
        "RFC-0013 §16, §18",
        NONE,
        PROGRAM,
        "not built yet (RFC-0013), reported once: a method that changes `self`; a record that holds itself; a `use` line; a `test` block; a `contract` block",
        "program t\n  fn main\n    print(1)\n  end fn main\n  contract\n    example 1\n  end\nend program t\n",
    ),
    code(
        "MZ0920",
        "RFC-0013 §5.2, §16",
        NONE_GUESS,
        PROGRAM,
        "a name used before its binding, or after its block ended; the guess declares a `var` before the block",
        "program t\n  fn main\n    print(n)\n    let n = 1\n    print(n)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0921",
        "RFC-0013 §5.3, §16",
        NONE_GUESS,
        PROGRAM,
        "a name a program reserves: a word of the language, a built-in name, a name starting with `mz_`, a binding named like a function, an enum or a variant, a `fn` named like a variant, or a name already bound in the function (no shadowing)",
        "program t\n  fn main\n    let print = 1\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0922",
        "RFC-0013 §5.1, §16",
        NONE_EXACT,
        PROGRAM,
        "assignment to a `let` (exact fix `var`), to a parameter, to a method's `self` (a method cannot reassign its receiver: it returns `self with (…)`), or to a `for each` binding",
        "program t\n  fn main\n    let n = 1\n    n = 2\n    print(n)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0923",
        "RFC-0013 §5.1, §16",
        EXACT_GUESS,
        PROGRAM,
        "assignment to an unbound name; the fix inserts `let` or `var`",
        "program t\n  fn main\n    n = 2\n    print(n)\n  end fn main\nend program t\n",
    ),
    Code {
        code: "MZ0924",
        rfc: "RFC-0013 §5.1, §16",
        severity: Severity::Warning,
        tool: "mz check",
        say: "a warning: a `var` never assigned again; the exact fix writes `let`",
        fixes: EXACT,
        kinds: PROGRAM,
        trigger: Some(
            "program t\n  fn main\n    var n = 1\n    print(n)\n  end fn main\nend program t\n",
        ),
    },
    code(
        "MZ0925",
        "RFC-0013 §5.1, §16",
        EXACT,
        PROGRAM,
        "a binding form from another language: `const` `val` `auto` (exact `let`), `let mut` `mut` (exact `var`), `x := e`, or a type on an assignment",
        "program t\n  fn main\n    const n = 1\n    print(n)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0926",
        "RFC-0013 §5.1, §16",
        NONE,
        PROGRAM,
        "a binding with no value",
        "program t\n  fn main\n    let n\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0927",
        "RFC-0013 §6.5, §16",
        EXACT,
        PROGRAM,
        "a call's label written another way: `range(a, to: b)` (exact `to = b`), or `s.replace(a, b)`, `s.replace(a, by: b)` or `s.replace(a, with = b)` (exact `by = b`); §6.5's other labels are not built",
        "program t\n  fn main\n    for each i in range(0, to: 3)\n      print(i)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0930",
        "RFC-0013 §7.2, §16",
        NONE,
        PROGRAM,
        "a `match` that misses a case: the enum variants it misses, named, or `else` on an `int` or a `text`",
        "program t\n  enum e\n    a\n    b\n  end\n  fn main\n    let x = a\n    match x\n      case a\n        print(1)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0931",
        "RFC-0013 §7.2, §16",
        EXACT,
        PROGRAM,
        "a case that can never run: a value listed twice, a case after `else`, or an `else` when every value has a case; the exact fix deletes it",
        "program t\n  fn main\n    let n = 1\n    match n\n      case 1\n        print(1)\n      case 1\n        print(2)\n      else\n        print(3)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0932",
        "RFC-0013 §7.4, §16",
        NONE,
        PROGRAM,
        "a `when` or `match` used as a value where it cannot be (inside a larger expression or an argument), without `else` or a case for every value, with a branch that is not one value line, or with branches of different types",
        "program t\n  fn main\n    let n = when true\n      1\n    end\n    print(n)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0933",
        "RFC-0013 §7.1, §7.2, §16",
        EXACT,
        PROGRAM,
        "a conditional spelt from another language: `elif`, `else if` (exact `else when`), `switch` (exact `match`), `default:`, `case _`, `_ =>` (exact `else`)",
        "program t\n  fn main\n    when 1 < 2\n      print(1)\n    elif 2 < 3\n      print(2)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0934",
        "RFC-0013 §7.3, §16",
        ALL_FIXES,
        PROGRAM,
        "a loop spelt from another language: `for x in xs`, `for (const x of xs)`, `loop`, `range(n)` (exact), TypeScript's `for (… in …)` (a guess: it iterates keys), a C-style `for` and `do … while` (no fix)",
        "program t\n  fn main\n    loop\n      break\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0935",
        "RFC-0013 §7.3, §16",
        NONE,
        PROGRAM,
        "`break` or `continue` outside a loop",
        "program t\n  fn main\n    break\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0936",
        "RFC-0013 §7.1, §7.4, §16",
        GUESS,
        PROGRAM,
        "an `else when` chain whose every condition is `<name> is <variant>` of one enum, as statements or as a value: a `match`, which checks every variant has a case; the guess rewrites it as one",
        "program t\n  enum e\n    a\n    b\n  end\n  fn main\n    let x = a\n    when x is a\n      print(1)\n    else when x is b\n      print(2)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0937",
        "RFC-0013 §7.1, §16",
        EXACT,
        PROGRAM,
        "a trailing `:` on a block line; the exact fix deletes it",
        "program t\n  fn main\n    when true:\n      print(1)\n    end\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0950",
        "RFC-0013 §12.3, §16",
        ALL_FIXES,
        PROGRAM,
        "a result nothing matches or propagates: discarded, used as its success value, printed, compared, passed, assigned, held by a `var`, returned where the type differs, a parameter, or inside a result; the guess inserts `try`, and `try f(x).y` gets the exact `(try f(x)).y`",
        "program t\n  fn main\n    f(1)\n  end fn main\n  fn f(n: int): result(int, text)\n    return n\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0951",
        "RFC-0013 §12.2, §16",
        NONE,
        PROGRAM,
        "a `try` that cannot propagate: on a value that is not a result, in a function that does not return a result, or with another error type",
        "program t\n  fn main\n    let v = try f(1)\n    print(v)\n  end fn main\n  fn f(n: int): result(int, text)\n    return n\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0952",
        "RFC-0013 §12.1, §12.2, §16",
        ALL_FIXES,
        PROGRAM,
        "an error idiom from another language: `Ok(v)` (exact `v`), `Err(e)` (exact `error(e)`), postfix `?` (exact prefix `try`), `throw e` or `raise e` (`return error(e)`, exact when `e` visibly has the error type); a `try` block, `.unwrap()` and `.expect()` have no fix",
        "program t\n  fn main\n    print(1)\n  end fn main\n  fn f(n: int): result(int, text)\n    return Ok(n)\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0953",
        "RFC-0013 §12.4, §1, §16",
        NONE_EXACT,
        PROGRAM,
        "`error(e)` outside a function that returns a result, or with an `e` of another type; a bare `ok` or `error` variant in a function that returns a result (exact: name its enum)",
        "program t\n  fn main\n    print(error(1))\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0954",
        "RFC-0013 §12.1, §16",
        EXACT,
        PROGRAM,
        "`return try r` with `r` of the function's own result type, which unwraps only to wrap again; the exact fix deletes `try`",
        "program t\n  fn main\n    print(1)\n  end fn main\n  fn f(n: int): result(int, text)\n    return try g(n)\n  end fn f\n  fn g(n: int): result(int, text)\n    return n\n  end fn g\nend program t\n",
    ),
    code(
        "MZ0960",
        "RFC-0013 §9.2, §16",
        NONE_EXACT,
        PROGRAM,
        "a mutation (`push`, `insert`, `remove`, `xs[i] = v`) of something that is not a `var`: a `let` (exact fix `var`), a parameter, a loop binding, or a value no name holds",
        "program t\n  fn main\n    let xs = [1]\n    xs.push(2)\n    print(xs)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0961",
        "RFC-0013 §9.1, §16",
        NONE,
        PROGRAM,
        "a bracket literal that cannot be typed: `[]` with nothing to say what it holds, elements of different types, `key: value` entries mixed with elements, or a map key written twice",
        "program t\n  fn main\n    print([1, \"two\"])\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0962",
        "RFC-0013 §3.3, §3.7, §3.8, §4.4, §9.2, §9.4, §10, §16",
        ALL_FIXES,
        PROGRAM,
        "an operation spelt another way: `str(x)`, `len(x)`, `s.strip()`, a method without `()`; `int(s)` and `float(s)` on text (guess `s.parse_int()`); on a list `.size()`, `.append`, `.get(i)`, `is []`, `find`, `sorted`; `t in s` on text (`exact` `s.contains(t)`); a guess where meanings differ",
        "program t\n  fn main\n    let n = 2\n    print(str(n))\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0963",
        "RFC-0013 §2, §16",
        NONE,
        PROGRAM,
        "a tuple, `(a, b)`: Mzizi has none, and two values that travel together are a record with named fields, which only the author can name",
        "program t\n  fn main\n    let p = (1, 2)\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0964",
        "RFC-0013 §2, §9.4, §16",
        NONE,
        PROGRAM,
        "a map key, set element or `sort_by` / `group_by` key whose type has no order: a `float`, a collection, an option",
        "program t\n  fn main\n    print(1)\n  end fn main\n  fn f(s: set(float)): int\n    return 1\n  end fn f\nend program t\n",
    ),
    code(
        "MZ0970",
        "RFC-0013 §11.2, §16",
        NONE,
        PROGRAM,
        "`self` where it is not a method's receiver: as a parameter (`fn norm(self)`, delete it), or read outside a method. A method's receiver is written `self` and never declared, and a method's name cannot be a field's",
        "program t\n  fn main\n    print(self)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0971",
        "RFC-0013 §11.2, §16",
        NONE,
        PROGRAM,
        "a method assigns to `self` or one of its fields. A method reads its receiver: it returns a changed copy with `with`. A method that changes `self` (`changes self`) is designed but not built (MZ0919)",
        "program t\n  record counter\n    field count: int\n    fn bump\n      self.count = self.count + 1\n    end fn bump\n  end\n  fn main\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0974",
        "RFC-0013 §11.1, §16",
        NONE_GUESS,
        PROGRAM,
        "a `with` that cannot copy a record: on a value that is not a record, with no fields, a field the record does not have (the nearest name is its guess), a field replaced twice, fields out of declaration order, or a value of the wrong type",
        "program t\n  record point\n    field x: float\n    field y: float\n  end\n  fn main\n    let p = point(x = 1.0, y = 2.0)\n    print(p with (z = 3.0))\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0975",
        "RFC-0013 §11.4, §16",
        NONE,
        PROGRAM,
        "an `always` clause that cannot hold or cannot be checked: a literal record that breaks it (it traps every time it runs), or a clause that calls a `fn` or a method, builds or copies a record, or uses `try`",
        "program t\n  record span\n    field low: int\n    field high: int\n    contract\n      always low <= high\n    end\n  end\n  fn main\n    print(span(low = 3, high = 1))\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0977",
        "RFC-0018 §1, §4",
        NONE,
        PROGRAM,
        "a function type where it is not allowed yet (as a record's field, a collection's element, the payload of a result, or the return type of a `fn`; it is the type of a parameter or of a `let`), or a function value compared with `is` or an ordering operator",
        "program t\n  fn make: fn(int): int\n    return 1\n  end fn make\n  fn main\n    print(1)\n  end fn main\nend program t\n",
    ),
    code(
        "MZ0980",
        "RFC-0013 §1, §16",
        NONE_EXACT,
        PROGRAM,
        "a print spelt from another language: `print(a, b)` (exact, to one interpolated text), `console.log`, `println!`, `fmt.Println`, `puts`, `print x`",
        "program t\n  fn main\n    console.log(1)\n  end fn main\nend program t\n",
    ),
    Code {
        code: "MZ0990",
        rfc: "RFC-0013 §13.1, §16",
        severity: Severity::Error,
        tool: "mz run",
        say: "the Rust lowered from a program did not compile: a bug in mz, not in the program. For generated project files a source marker names the original .mz position; otherwise it names the entry. It quotes rustc's first message; exit 3",
        fixes: NONE,
        kinds: PROGRAM,
        trigger: None,
    },
    Code {
        code: "MZ0991",
        rfc: "RFC-0013 §4.3, §16",
        severity: Severity::Error,
        tool: "mz run",
        say: "a trap while the program ran: integer overflow (including `pow` and `abs`), `int` division or remainder by zero, a negative `int` exponent or `repeat` count, a `repeat` or a `range` list too long to hold, or `to_int()` on a float out of range. The line names the `.mz` position and the expression; exit 101",
        fixes: NONE,
        kinds: PROGRAM,
        trigger: None,
    },
    Code {
        code: "MZ0992",
        rfc: "RFC-0013 §12.5, §16",
        severity: Severity::Error,
        tool: "mz run",
        say: "`fn main` returned an error: the program writes `mz: error MZ0992: main returned an error: <its text form>` to standard error and exits 1",
        fixes: NONE,
        kinds: PROGRAM,
        trigger: None,
    },
    code(
        "MZ1001",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "declaration does not match permitted file name",
        "module wrong\nend module wrong\n",
    ),
    code(
        "MZ1002",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "missing or invalid flat sibling import",
        "program t\n import missing\n fn main\n end fn main\nend program t\n",
    ),
    code(
        "MZ1003",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "a cycle in the import closure",
        "program t\n import cycle\n fn main\n end fn main\nend program t\n",
    ),
    code(
        "MZ1004",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "a qualified name or type is private",
        "program t\n import lib\n fn main\n print(lib.hidden())\n end fn main\nend program t\n",
    ),
    code(
        "MZ1005",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "qualified name not declared",
        "program t\n import lib\n fn main\n print(lib.absent())\n end fn main\nend program t\n",
    ),
    code(
        "MZ1006",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "misplaced import or public",
        "program t\n public fn main\n end fn main\nend program t\n",
    ),
    code(
        "MZ1007",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "a program imported, `main` in a module, a module run as a program, or `mz build --lib` on a program",
        "program t\n import executable\n fn main\n end fn main\nend program t\n",
    ),
    code(
        "MZ1008",
        "RFC-0014 §1, §10",
        ALL_FIXES,
        &["program", "module"],
        "duplicate import or imported module name conflicts with local",
        "program t\n import lib\n import lib\n fn main\n end fn main\nend program t\n",
    ),
    code(
        "MZ1009",
        "RFC-0014 §8, §10",
        ALL_FIXES,
        &["program", "module"],
        "foreign module spelling; use import and public",
        "program t\n import lib;\n fn main\n end fn main\nend program t\n",
    ),
];

/// Codes the compiler emits that have no entry yet: the component and service codes of
/// RFC-0001, RFC-0006, RFC-0008, RFC-0010 and RFC-0011. They are pending, not exempt: the
/// slice that gives `component` and `service` their full entries moves each one into
/// [`CODES`], and the drift test fails on any code that is on neither list. Kept sorted, and
/// frozen: `compiler/tests/harness.rs` holds a snapshot it may only shrink from.
pub const PENDING_CODES: &[&str] = &[
    "MZ0201", "MZ0202", "MZ0203", "MZ0209", "MZ0304", "MZ0305", "MZ0307", "MZ0308", "MZ0309",
    "MZ0312", "MZ0313", "MZ0401", "MZ0402", "MZ0403", "MZ0404", "MZ0405", "MZ0406", "MZ0408",
    "MZ0409", "MZ0410", "MZ0501", "MZ0502", "MZ0601", "MZ0602", "MZ0603", "MZ0605", "MZ0606",
    "MZ0611", "MZ0612", "MZ0613", "MZ0702", "MZ0703", "MZ0705", "MZ0706", "MZ0709", "MZ0713",
    "MZ0715", "MZ0716", "MZ0801", "MZ0802", "MZ0803", "MZ0804", "MZ0805", "MZ0806", "MZ0807",
    "MZ0809", "MZ0810", "MZ0811", "MZ0812",
];

/// The registered code, if any.
pub fn code_entry(code: &str) -> Option<&'static Code> {
    CODES.iter().find(|c| c.code == code)
}

/// Whether a code is registered or pending.
pub fn is_known(code: &str) -> bool {
    code_entry(code).is_some() || PENDING_CODES.contains(&code)
}

/// The registration rule at the protocol boundary: in a debug build (every `cargo test`),
/// a report that carries a code with no entry, or a registered code at another severity or
/// with a fix kind its entry does not declare, panics. A release `mz` does not pay for the check.
pub fn debug_assert_registered(report: &CheckReport) {
    if cfg!(debug_assertions) {
        for d in &report.diagnostics {
            assert!(
                is_known(d.code),
                "{} has no language-harness entry: register it in compiler/src/harness.rs (RFC-0012 §1.2)",
                d.code
            );
            if let Some(c) = code_entry(d.code) {
                assert_eq!(
                    c.severity, d.severity,
                    "{}'s harness entry gives another severity",
                    d.code
                );
                let kind = FixKind::of(d.fix.as_ref().map(|f| f.confidence));
                assert!(
                    c.fixes.contains(&kind),
                    "{} carried a `{}` fix, and its harness entry declares {:?}: {}",
                    d.code,
                    kind.as_str(),
                    c.fixes,
                    d.say
                );
            }
        }
    }
}

// ------------------------------------------------------------------- derived entries

/// An operator's teaching text and its RFC section. Matched on every variant: a new
/// operator in [`crate::expr`] does not compile until it is taught here.
fn binop_teach(op: BinOp) -> (&'static str, &'static str) {
    match op {
        BinOp::Add => (
            "Addition of two `int`s (trapping on overflow, exit 101) or two `float`s (IEEE 754, never a trap). An `int` and a `float` do not mix: convert with `to_float()` or `to_int()`. `+` does not join text: interpolate instead, `\"{a}{b}\"`.",
            "RFC-0013 §3.2, §4.1",
        ),
        BinOp::Sub => (
            "Subtraction of two `int`s (trapping on overflow) or two `float`s.",
            "RFC-0013 §3.2, §4.1",
        ),
        BinOp::Mul => (
            "Multiplication of two `int`s (trapping on overflow) or two `float`s.",
            "RFC-0013 §3.2, §4.1",
        ),
        BinOp::Div => (
            "Division. On `int` it truncates toward zero (`-7 / 2` is `-3`) and division by zero traps; by a literal `0` it is an error at check time. On `float` it is IEEE 754: `1.0 / 0.0` is `inf`, and nothing traps.",
            "RFC-0013 §3.2, §4.1",
        ),
        BinOp::Rem => (
            "Remainder, with the dividend's sign: `-7 % 2` is `-1`, `5.0 % 3.0` is `2.0`. A zero `int` divisor traps.",
            "RFC-0013 §3.2, §4.1",
        ),
        BinOp::Is => (
            "Equality of two values of one type. `==` and `===` are other languages': the exact fix writes `is`.",
            "RFC-0013 §3.3",
        ),
        BinOp::IsNot => (
            "Inequality of two values of one type. `!=` and `!==` are other languages': the exact fix writes `is not`.",
            "RFC-0013 §3.3",
        ),
        BinOp::Lt => (
            "Less than. Comparisons do not chain: write `a < b and b < c`.",
            "RFC-0013 §3.3",
        ),
        BinOp::Le => (
            "Less than or equal. Comparisons do not chain.",
            "RFC-0013 §3.3",
        ),
        BinOp::Gt => ("Greater than. Comparisons do not chain.", "RFC-0013 §3.3"),
        BinOp::Ge => (
            "Greater than or equal. Comparisons do not chain.",
            "RFC-0013 §3.3",
        ),
        BinOp::In => (
            "Membership: `x in xs` asks whether `x` is an element of a list or a set, or a key of a map. It is a comparison, so it does not chain, and `not x in xs` reads `not (x in xs)`: Python's `x not in xs` gets that exact fix. On text a substring is the method `s.contains(t)`, and `.contains(x)`, `.includes(x)` and `.has(x)` on a collection get the exact fix `x in xs`.",
            "RFC-0013 §3.3, §9.2",
        ),
        BinOp::Otherwise => (
            "`x otherwise d` is the value of the option `x` when it is there, and `d` when it is `none`; `d` runs only then. It binds below arithmetic and above comparison, and to the right, so `a otherwise b otherwise 0` is a chain of fallbacks. On a value that is not an option it is an error.",
            "RFC-0013 §8.1, §3.5",
        ),
        BinOp::And => (
            "Logical and, short-circuit. `&&` is another language's: the exact fix writes `and`.",
            "RFC-0013 §3.4",
        ),
        BinOp::Or => (
            "Logical or, short-circuit. `||` is another language's: the exact fix writes `or`.",
            "RFC-0013 §3.4",
        ),
    }
}

/// A prefix operator's name, grammar, teaching text and types. Matched on every variant. Its
/// precedence level is [`UnOp::level`], the checker's own.
fn unop_entry(op: UnOp) -> (&'static str, &'static str, &'static str, &'static str) {
    match op {
        UnOp::Neg => (
            "prefix -",
            "-<number>",
            "Negation of an `int` (negating `int`'s minimum traps) or a `float`.",
            "int → int; float → float",
        ),
        UnOp::Not => (
            "not",
            "not <bool>",
            "Logical not. It binds looser than comparison, so `not a is 3` is `not (a is 3)`. `!` is another language's: the exact fix writes `not`.",
            "bool → bool",
        ),
        UnOp::Try => (
            "try",
            "try <result>",
            "`try r` is `r`'s success value; when `r` is an error, the enclosing function returns that error at once. The function must return a result with the same error type. It binds tighter than arithmetic and looser than a dot: `try f(a) + 1` is `(try f(a)) + 1`, and a column of the success value is `(try f(a)).say`. `return try r` with `r` of the function's own result type is `return r`.",
            "result(T, E) → T, in a function returning result(_, E)",
        ),
    }
}

/// A type's grammar, teaching text and RFC section. Matched on every variant, so a new type
/// does not compile until it has an arm here; `compiler/tests/harness.rs` fails unless the
/// arm is `Some` for exactly the surface types ([`Ty::is_surface`]).
fn type_teach(t: Ty) -> Option<(&'static [&'static str], &'static str, &'static str)> {
    match t {
        Ty::Int => Some((
            &["int", "42", "-7", "-9223372036854775808"],
            "A signed 64-bit integer. Overflow and division by zero trap when the program runs (exit 101, a line naming the `.mz` position); a constant one is an error at check time. An `int` never mixes with a `float`: `i.to_float()` converts. The minimum is written `-9223372036854775808`: a unary `-` on that literal is its value, and the literal alone or under any other operator or method is `MZ0103` (RFC-0013 §3.1).",
            "RFC-0013 §4.1, §4.3",
        )),
        Ty::Float => Some((
            &["float", "1.5", "0.25", "3.0"],
            "An IEEE 754 binary64 number, written with a digit on both sides of the point (`1.` and `.5` are `MZ0914`). Float arithmetic never traps: `1.0 / 0.0` is `inf`, `0.0 / 0.0` is `nan`, and `nan is nan` is `false`, so ask `f.is_nan()`. A float never mixes with an `int`: `f.to_int()` converts, and traps on `nan` or out of range. Its text form is the shortest that reads back exactly, such as `0.30000000000000004` and `1.0e21`.",
            "RFC-0013 §3.1, §3.8, §4.2",
        )),
        Ty::Bool => Some((
            &["bool", "true", "false"],
            "`true` or `false`. Conditions take a `bool` and nothing else: Mzizi has no truthiness.",
            "RFC-0013 §3.4",
        )),
        Ty::Text => Some((
            &["text", "\"hello\"", "\"{name}\""],
            "UTF-8 text. It is built by interpolation, not by `+`, and ordered by Unicode scalar value. Its methods count and cut by Unicode scalar value, never by byte; it is empty when it `is \"\"`.",
            "RFC-0013 §3.6, §3.8, §10",
        )),
        // An enum is the program's own type, registered as the `enum` entry, a result is
        // built from two types, registered as the `result` entry, and the collections and
        // the option are built from their element types, registered by
        // [`constructor_teach`].
        Ty::Nothing
        | Ty::Error
        | Ty::Enum(_)
        | Ty::Result(_)
        | Ty::List(_)
        | Ty::Option(_)
        | Ty::Map(_)
        | Ty::Set(_)
        | Ty::Record(_)
        | Ty::Func(_) => None,
    }
}

/// A type constructor's entry name, written with its parameters (`map(K, V)`), so it is
/// told apart from a method of the same name (`xs.map(f)`).
pub fn constructor_entry(name: &str) -> &'static str {
    match name {
        "list" => "list(T)",
        "option" => "option(T)",
        "map" => "map(K, V)",
        "set" => "set(K)",
        _ => "unknown",
    }
}

/// A type constructor's entry: its grammar, teaching text, types, codes and example.
type ConstructorTeach = (
    &'static [&'static str],
    &'static str,
    &'static str,
    Vec<&'static str>,
    Example,
);

/// A type constructor's grammar, teaching text, types, codes and examples, for each name in
/// [`Ty::CONSTRUCTORS`], the names the program parser reads.
fn constructor_teach(name: &str) -> Option<ConstructorTeach> {
    Some(match name {
        "list" => (
            &["list(<type>)", "[1, 2, 3]"],
            "An ordered sequence of values of one type, built with a bracket literal and changed only through a `var` (`push`, `xs[i] = v`). A value: assigning or passing a list copies it, so a change through one name is never seen through another. Indexing gives an option. Equality is element by element. Its text form is `[1, 2, 3]`, with text inside quoted. `[int]` and `int[]` are other languages' spellings: the exact fix writes `list(int)`.",
            "Methods: `length`, `slice`, `map`, `filter`, `join`, `push`, and the named folds `count`, `sum`, `any`, `all`, `first`, `fold`, `sort_by`, `group_by`. `is`, `is not` and `in` apply. Lowers to `Vec<T>`.",
            vec!["MZ0105", "MZ0961", "MZ0960", "MZ0711", "MZ0950"],
            run(LISTS, LISTS_OUT),
        ),
        "map" => (
            &["map(<key>, <type>)", "[\"a\": 1]"],
            "Keys of one type, each with a value of one type, kept and iterated in key order (never insertion or hash order), so a printed map is the same on every run. A key is an `int`, a `text`, a `bool` or an enum: a `float` has no total order. `m[k]` gives an option; `m[k] = v` inserts or replaces on a `var`. Its text form is `[\"a\": 1, \"b\": 2]`. A map is never optional: the empty map is its absence.",
            "Methods: `length`, `keys`, `values`, `remove`. `k in m` asks for a key. Lowers to `BTreeMap<K, V>`.",
            vec!["MZ0964", "MZ0961", "MZ0960", "MZ0711"],
            run(MAPS, MAPS_OUT),
        ),
        "set" => (
            &["set(<key>)", "[1, 2, 3]"],
            "Distinct values of one key type, kept and iterated in key order. A bracket literal is a set where a `set` is expected, and a value written twice is kept once. It has no index: ask `x in s`.",
            "Methods: `length`, `to_list`, `insert`, `remove`. Lowers to `BTreeSet<K>`.",
            vec!["MZ0964", "MZ0960", "MZ0711"],
            run(MAPS, MAPS_OUT),
        ),
        "option" => (
            &[
                "option(<type>)",
                "<list>[<int>]",
                "<value> otherwise <default>",
            ],
            "A value that may be missing: a field, a parameter, a return type, a `var`, an element, and what indexing, `first` and `slice` give. Where one is expected, write the value itself or `none`; there is no wrapper to write. It is never used as its value directly (that is `MZ0710`): read it with `otherwise`, or ask `when x is not none` first, and inside it `x` is the value. Inside a collection it prints as its value or `none`.",
            "`option(T) otherwise T` → T; `option(T) otherwise option(T)` → option(T). Lowers to `Option<T>`.",
            vec!["MZ0710", "MZ0961", "MZ0912"],
            run(OPTIONS, OPTIONS_OUT),
        ),
        _ => return None,
    })
}

const TYPE_CODES: &[&str] = &["MZ0701", "MZ0711", "MZ0912"];

/// A numeric method's grammar, teaching text and RFC section, for each name in
/// [`crate::numbers::METHODS`], the table the checker types methods with.
/// `compiler/tests/harness.rs` fails when a method there has no text here.
fn method_teach(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "to_float" => (
            "i.to_float()",
            "The nearest `float` to an `int`; exact up to 2^53.",
        ),
        "to_int" => (
            "f.to_int()",
            "A `float` truncated toward zero, as an `int`. It traps (exit 101) on `nan`, an infinity, or a value outside `int`.",
        ),
        "round" => (
            "f.round()",
            "The nearest whole `float`, with halves away from zero: `2.5.round()` is `3.0`. Python's `round(x)` is `MZ0962` with a guess fix, because it rounds halves to even.",
        ),
        "floor" => ("f.floor()", "The largest whole `float` not above `f`."),
        "ceil" => ("f.ceil()", "The smallest whole `float` not below `f`."),
        "sqrt" => (
            "f.sqrt()",
            "The square root; `nan` below zero, as IEEE 754 says.",
        ),
        "is_nan" => (
            "f.is_nan()",
            "Whether `f` is `nan`: the only way to ask, since `nan is nan` is `false`.",
        ),
        "abs" => (
            "x.abs()",
            "The absolute value of an `int` or a `float`. On `int` it traps on `int`'s minimum.",
        ),
        "min" => (
            "x.min(y)",
            "The smaller of two values of one numeric type. On floats it is Rust's `f64::min`, so `nan.min(1.0)` is `1.0`.",
        ),
        "max" => (
            "x.max(y)",
            "The larger of two values of one numeric type. On floats it is Rust's `f64::max`.",
        ),
        "pow" => (
            "x.pow(n)",
            "`x` to the power `n`, an `int`. On `int` it traps on overflow and on a negative `n` (a literal negative `n` is `MZ0915`); on `float` it is `x.powf(n.to_float())`. `**` is `MZ0910`, with the guess fix `x.pow(n)`.",
        ),
        _ => return None,
    })
}

/// A text method's grammar and teaching text, for each name in [`crate::text::METHODS`],
/// the table the checker types text methods with. `compiler/tests/harness.rs` fails when a
/// method there has no text here.
fn text_method_teach(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "length" => (
            "s.length()",
            "How many Unicode scalar values `s` holds, not bytes: `\"héllo\".length()` is `5`. `len(s)` gets the exact fix `s.length()`; `s.len()`, `s.size()` and `s.length` get it as a guess, since Rust's `len` counts bytes and JavaScript's `length` UTF-16 units. Emptiness is `s is \"\"`, never `s.length() is 0` or `s.is_empty()`, whose exact fixes write it.",
        ),
        "contains" => (
            "s.contains(t)",
            "Whether `t` occurs in `s`; `\"\"` occurs in every text. JavaScript's `includes` gets the exact fix. `t in s` on text is `MZ0962`, with the exact fix `s.contains(t)`: `in` takes a collection on its right, never text (RFC-0013 §3.3).",
        ),
        "starts_with" => (
            "s.starts_with(t)",
            "Whether `s` begins with `t`. Python's `startswith` gets the exact fix.",
        ),
        "ends_with" => (
            "s.ends_with(t)",
            "Whether `s` ends with `t`. Python's `endswith` gets the exact fix.",
        ),
        "trim" => (
            "s.trim()",
            "`s` without Unicode whitespace at either end. Python's `strip()` gets the fix as a guess, since it also strips U+001C to U+001F; there is no one-sided trim.",
        ),
        "to_upper" => (
            "s.to_upper()",
            "`s` in upper case, by Unicode's full case mapping, so a character may become two: `\"straße\"` is `\"STRASSE\"`. `upper()`, `toUpperCase()` and `to_uppercase()` get the exact fix.",
        ),
        "to_lower" => (
            "s.to_lower()",
            "`s` in lower case, by Unicode's full case mapping. `lower()`, `toLowerCase()` and `to_lowercase()` get the exact fix.",
        ),
        "replace" => (
            "s.replace(old, by = new)",
            "`s` with every occurrence of `old` replaced by `new`; the second argument is labelled `by`, and an unlabelled one gets the exact fix. An empty `old` inserts `new` between every character and at both ends, as Python does. JavaScript's `replaceAll(a, b)` gets the exact fix.",
        ),
        "repeat" => (
            "s.repeat(n)",
            "`s` written `n` times; `\"\"` when `n` is `0`. A negative `n` traps (exit 101; a literal one is `MZ0915`), and so does a result too long for a text to hold.",
        ),
        "chars" => (
            "s.chars()",
            "One text per Unicode scalar value of `s`, in order, as a `list(text)`: `\"héllo\".chars()` has five elements. Java's `toCharArray()` gets the guess `s.chars()`, since Java counts UTF-16 units.",
        ),
        "find" => (
            "s.find(t)",
            "The scalar-value index of the first occurrence of `t` in `s`, as an option: `none` when `t` does not occur, and `0` for `\"\"`. `indexOf` and `index` get the fix as a guess, since they answer `-1`, not `none`.",
        ),
        "slice" => (
            "s.slice(a, to = b)",
            "The scalar values from `a` up to, not including, `b`, as an option: `none` when either end is negative or past the end, or `a` is past `b`; a slice from the end to the end is `\"\"`. `substring(a, b)` gets the fix as a guess, since JavaScript clamps its ends and swaps them. `s[i]` is the one character at `i`, as an option of text (§3.7).",
        ),
        "split" => (
            "s.split(sep)",
            "The pieces of `s` between each occurrence of `sep`, as a `list(text)`, empty pieces kept: `\"a,,b\".split(\",\")` has three. An empty `sep` traps (exit 101) when it is empty at run time; a literal one is `MZ0915`, with the guess `s.chars()`.",
        ),
        "parse_int" => (
            "s.parse_int()",
            "`s` as an `int`, as an option, by the query-parameter rule (RFC-0011 §4.2): an optional `-`, then ASCII digits that fit an `int`. `\"0x10\"`, `\"1e2\"`, `\" 7 \"`, `\"1.5\"` and `\"+1\"` are `none`. `int(s)` and `parseInt(s)` get the guess `s.parse_int()`.",
        ),
        "parse_float" => (
            "s.parse_float()",
            "`s` as a `float`, as an option: an optional `-`, digits, and an optional `.` followed by digits. No exponent, no leading `+`, no `inf` or `nan`; `\"1.\"` and `\".5\"` are `none`, and so is a number too large for a `float`. `float(s)` and `parseFloat(s)` get the guess `s.parse_float()`.",
        ),
        _ => return None,
    })
}

/// The whole registry, in a stable order: kind by kind, and within a kind in the order the
/// tables above give.
pub fn registry() -> Vec<HarnessEntry> {
    let mut out = Vec::new();
    for f in FEATURES {
        out.push(HarnessEntry {
            name: f.name,
            kind: f.kind,
            depth: f.depth,
            rfc: f.rfc,
            grammar: f.grammar.to_vec(),
            teach: f.teach.to_string(),
            types: f.types.to_string(),
            precedence: None,
            codes: f.codes.to_vec(),
            examples: f.examples.to_vec(),
            diagnostic: None,
        });
    }
    for t in Ty::surface() {
        // `None` for a surface type fails `compiler/tests/harness.rs`; it is never skipped
        // silently there.
        let Some((grammar, teach, rfc)) = type_teach(t) else {
            continue;
        };
        let ops: Vec<&str> = BinOp::ALL
            .iter()
            .filter(|op| binary_type(**op, t, t).is_ok())
            .map(|op| op.text())
            .collect();
        let text_form = if has_text_form(t) {
            "has a text form, so it can be printed and interpolated"
        } else {
            "has no text form"
        };
        out.push(HarnessEntry {
            name: t.name(),
            kind: Kind::Type,
            depth: Depth::Full,
            rfc,
            grammar: grammar.to_vec(),
            teach: teach.to_string(),
            types: {
                let mut methods = crate::numbers::methods_of(t);
                if t == Ty::Text {
                    methods.extend(crate::text::METHODS);
                }
                let methods = if methods.is_empty() {
                    String::new()
                } else {
                    format!(
                        " Methods: {}.",
                        methods
                            .iter()
                            .map(|m| format!("`{m}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                format!(
                    "Binary operators on two `{}`s: {}. It {text_form}.{methods}",
                    t.name(),
                    ops.iter()
                        .map(|o| format!("`{o}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            },
            precedence: None,
            codes: match t {
                Ty::Int => vec!["MZ0701", "MZ0711", "MZ0912", "MZ0103", "MZ0915", "MZ0991"],
                Ty::Float => vec!["MZ0701", "MZ0711", "MZ0912", "MZ0914", "MZ0991"],
                Ty::Text => vec!["MZ0701", "MZ0711", "MZ0912", "MZ0962", "MZ0915", "MZ0991"],
                _ => TYPE_CODES.to_vec(),
            },
            examples: vec![match t {
                Ty::Int => run(ARITH, ARITH_OUT),
                Ty::Float => run(NUMBERS, NUMBERS_OUT),
                Ty::Bool => run(LOGIC, LOGIC_OUT),
                _ => run(TEXT, "hello, Mzizi: 2 {braces} and \"quotes\"\n"),
            }],
            diagnostic: None,
        });
    }
    for name in Ty::CONSTRUCTORS {
        // `None` for a constructor fails `compiler/tests/harness.rs`.
        let Some((grammar, teach, types, codes, example)) = constructor_teach(name) else {
            continue;
        };
        out.push(HarnessEntry {
            name: constructor_entry(name),
            kind: Kind::Type,
            depth: Depth::Full,
            rfc: "RFC-0013 §2, §3.7, §8, §9",
            grammar: grammar.to_vec(),
            teach: teach.to_string(),
            types: types.to_string(),
            precedence: None,
            codes,
            examples: vec![example],
            diagnostic: None,
        });
    }
    for &op in BinOp::ALL {
        let (teach, rfc) = binop_teach(op);
        let operands: Vec<String> = Ty::surface()
            .filter_map(|t| {
                binary_type(op, t, t)
                    .ok()
                    .map(|r| format!("{0} {1} {0} → {2}", t.name(), op.text(), r.name()))
            })
            .collect();
        let mut codes = vec!["MZ0912"];
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                codes.extend(["MZ0915", "MZ0991"])
            }
            BinOp::Is | BinOp::IsNot | BinOp::And | BinOp::Or => codes.push("MZ0910"),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => codes.push("MZ0913"),
            BinOp::In => codes.extend(["MZ0910", "MZ0962", "MZ0710"]),
            BinOp::Otherwise => codes.push("MZ0710"),
        }
        if matches!(op, BinOp::And | BinOp::Or) {
            codes.push("MZ0913");
        }
        out.push(HarnessEntry {
            name: op.text(),
            kind: Kind::Operator,
            depth: Depth::Full,
            rfc,
            grammar: vec![op_grammar(op)],
            teach: teach.to_string(),
            types: operands.join("; "),
            precedence: Some(op.level()),
            codes,
            examples: vec![match op {
                BinOp::In | BinOp::Otherwise => run(LISTS, LISTS_OUT),
                _ if op.is_arithmetic() => run(ARITH, ARITH_OUT),
                _ => run(LOGIC, LOGIC_OUT),
            }],
            diagnostic: None,
        });
    }
    for &op in UnOp::ALL {
        let (name, grammar, teach, types) = unop_entry(op);
        out.push(HarnessEntry {
            name,
            kind: Kind::Operator,
            depth: Depth::Full,
            rfc: "RFC-0013 §3.2, §3.4, §3.5",
            grammar: vec![grammar],
            teach: teach.to_string(),
            types: types.to_string(),
            precedence: Some(op.level()),
            codes: match op {
                UnOp::Not => vec!["MZ0912", "MZ0910"],
                UnOp::Neg => vec!["MZ0912", "MZ0915", "MZ0991"],
                UnOp::Try => vec!["MZ0951", "MZ0950", "MZ0954", "MZ0952"],
            },
            examples: vec![match op {
                UnOp::Not => run(LOGIC, LOGIC_OUT),
                UnOp::Neg => run(ARITH, ARITH_OUT),
                UnOp::Try => run(ERRORS, ERRORS_OUT),
            }],
            diagnostic: None,
        });
    }
    for name in crate::numbers::METHODS {
        let Some((grammar, teach)) = method_teach(name) else {
            continue;
        };
        let sigs: Vec<String> = Ty::surface()
            .filter_map(|t| {
                crate::numbers::method(t, name).map(|(params, ret)| {
                    let params: Vec<&str> = params.iter().map(|p| p.name()).collect();
                    format!(
                        "{}.{name}({}) → {}",
                        t.name(),
                        params.join(", "),
                        ret.name()
                    )
                })
            })
            .collect();
        out.push(HarnessEntry {
            name,
            kind: Kind::Method,
            depth: Depth::Full,
            rfc: "RFC-0013 §3.7, §4.4",
            grammar: vec![grammar],
            teach: teach.to_string(),
            types: sigs.join("; "),
            precedence: Some(2),
            codes: vec!["MZ0708", "MZ0905", "MZ0915", "MZ0991"],
            examples: vec![run(METHODS, METHODS_OUT)],
            diagnostic: None,
        });
    }
    for name in crate::text::METHODS {
        let Some((grammar, teach)) = text_method_teach(name) else {
            continue;
        };
        let types = crate::text::method(Ty::Text, name).map_or(String::new(), |(params, ret)| {
            let params: Vec<&str> = params.iter().map(|p| p.name()).collect();
            format!("text.{name}({}) → {}", params.join(", "), ret.name())
        });
        let mut codes = vec!["MZ0708", "MZ0905", "MZ0962"];
        match *name {
            "repeat" => codes.extend(["MZ0915", "MZ0991"]),
            "split" => codes.extend(["MZ0915", "MZ0991"]),
            "replace" | "slice" => codes.push("MZ0927"),
            _ => {}
        }
        out.push(HarnessEntry {
            name,
            kind: Kind::Method,
            depth: Depth::Full,
            rfc: "RFC-0013 §3.7, §10",
            grammar: vec![grammar],
            teach: teach.to_string(),
            types,
            precedence: Some(2),
            codes,
            examples: vec![run(TEXT_OPS, TEXT_OPS_OUT)],
            diagnostic: None,
        });
    }
    for m in crate::collections::METHODS {
        out.push(HarnessEntry {
            // Text's `length` and `slice` have the entries `length` and `slice`; a
            // collection's are its own.
            name: match m.name {
                "length" => "collection length",
                "slice" => "collection slice",
                name => name,
            },
            kind: Kind::Method,
            depth: Depth::Full,
            rfc: "RFC-0013 §3.7, §9.2, §9.3, §9.4",
            grammar: vec![m.grammar],
            teach: m.teach.to_string(),
            types: m.types.to_string(),
            precedence: Some(2),
            codes: {
                let mut codes = vec!["MZ0708", "MZ0905", "MZ0962", "MZ0710"];
                if m.takes_fn {
                    codes.push("MZ0909");
                }
                if m.mutates {
                    codes.push("MZ0960");
                }
                if matches!(m.name, "sort_by" | "group_by") {
                    codes.push("MZ0964");
                }
                if m.name == "sum" {
                    codes.push("MZ0991");
                }
                codes
            },
            examples: vec![run(COLLECTIONS, COLLECTIONS_OUT)],
            diagnostic: None,
        });
    }
    for c in COMMANDS {
        out.push(HarnessEntry {
            name: c.name,
            kind: Kind::Command,
            depth: Depth::Full,
            rfc: c.rfc,
            grammar: vec![c.usage],
            teach: c.teach.to_string(),
            types: String::new(),
            precedence: None,
            codes: if c.word == "run" {
                vec!["MZ0990", "MZ0991"]
            } else {
                Vec::new()
            },
            examples: Vec::new(),
            diagnostic: None,
        });
    }
    for c in CODES {
        out.push(HarnessEntry {
            name: c.code,
            kind: Kind::Diagnostic,
            depth: Depth::Full,
            rfc: c.rfc,
            grammar: Vec::new(),
            teach: c.say.to_string(),
            types: String::new(),
            precedence: None,
            codes: vec![c.code],
            examples: Vec::new(),
            diagnostic: Some(*c),
        });
    }
    // Kind by kind; a stable sort keeps each table's own order within a kind.
    out.sort_by_key(|e| e.kind);
    out
}

fn op_grammar(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "<a> + <b>",
        BinOp::Sub => "<a> - <b>",
        BinOp::Mul => "<a> * <b>",
        BinOp::Div => "<a> / <b>",
        BinOp::Rem => "<a> % <b>",
        BinOp::Is => "<a> is <b>",
        BinOp::IsNot => "<a> is not <b>",
        BinOp::Lt => "<a> < <b>",
        BinOp::Le => "<a> <= <b>",
        BinOp::Gt => "<a> > <b>",
        BinOp::Ge => "<a> >= <b>",
        BinOp::In => "<value> in <collection>",
        BinOp::Otherwise => "<option> otherwise <default>",
        BinOp::And => "<a> and <b>",
        BinOp::Or => "<a> or <b>",
    }
}

/// The entry that registers a statement form. Matched on every variant, so a statement the
/// parser can build does not compile until it names its entry; `compiler/tests/harness.rs`
/// checks the name is registered.
pub fn statement_entry(kind: &crate::program::StmtKind) -> &'static str {
    use crate::program::StmtKind;
    match kind {
        StmtKind::Bind { mutable: false, .. } => "let",
        StmtKind::Bind { mutable: true, .. } => "var",
        StmtKind::Assign { .. } => "assignment",
        StmtKind::Return(_) => "return",
        StmtKind::When { else_whens, .. } if !else_whens.is_empty() => "else when",
        StmtKind::When { .. } => "when",
        StmtKind::Expr(_) => "expression statement",
        StmtKind::Match { arms, .. } if arms.iter().any(|a| a.binding.is_some()) => {
            "match on a result"
        }
        StmtKind::Match { .. } => "match",
        StmtKind::For { .. } => "for each",
        StmtKind::While { .. } => "while",
        StmtKind::Break => "break",
        StmtKind::Continue => "continue",
        StmtKind::IndexAssign { .. } => "indexed assignment",
        StmtKind::FieldAssign { .. } => "field assignment",
    }
}

/// The entry that registers an expression form, as [`statement_entry`] does for statements.
/// Each form names its own entry: a literal its type's (or `text literal`), a name `names`,
/// a call `print` or `fn`, an operator or a method its own, and a method the checker does not
/// know `MZ0708`, the code that rejects it.
pub fn expression_entry(kind: &crate::expr::ExprKind) -> &'static str {
    use crate::expr::ExprKind;
    match kind {
        ExprKind::Int(_) => "int",
        ExprKind::Float(_) => "float",
        ExprKind::Bool(_) => "bool",
        ExprKind::Text(_) => "text literal",
        ExprKind::Name(_) => "names",
        ExprKind::Method { name, .. } => crate::numbers::METHODS
            .iter()
            .chain(crate::text::METHODS)
            .copied()
            .chain(crate::collections::METHODS.iter().map(|m| m.name))
            .find(|m| m == name)
            .unwrap_or("MZ0708"),
        ExprKind::Call { name, .. } if name == "print" => "print",
        ExprKind::Call { name, .. } if name == "range" => "range",
        ExprKind::Call { name, .. } if name == "error" => "error",
        ExprKind::Call { .. } => "fn",
        ExprKind::Unary { op, .. } => unop_entry(*op).0,
        ExprKind::Binary { op, .. } => op.text(),
        ExprKind::Variant { .. } => "enum",
        ExprKind::Field { .. } => "field",
        ExprKind::Record { .. } => "record literal",
        ExprKind::With { .. } => "with",
        ExprKind::When { .. } | ExprKind::Match { .. } => "when or match as a value",
        ExprKind::List(_) | ExprKind::MapLit(_) => "bracket literal",
        ExprKind::Index { .. } => "index",
        ExprKind::None => "none",
        ExprKind::Error => "MZ0917",
    }
}

/// Every operator spelling a program's lexer reads ([`crate::lex::OPERATORS`]), and the
/// entry an agent reads for it: the operator's own, or the code that rejects a spelling from
/// another language. `compiler/tests/harness.rs` checks that the two lists match, that each
/// entry exists, and that each rejected spelling is reported with its code.
pub const LEXED_OPERATORS: &[(&str, &str)] = &[
    ("===", "MZ0910"),
    ("!==", "MZ0910"),
    ("==", "MZ0910"),
    ("!=", "MZ0910"),
    ("<=", "<="),
    (">=", ">="),
    ("->", "MZ0903"),
    ("=>", "MZ0917"),
    ("&&", "MZ0910"),
    ("||", "MZ0910"),
    ("+=", "MZ0918"),
    ("-=", "MZ0918"),
    ("*=", "MZ0918"),
    ("/=", "MZ0918"),
    ("++", "MZ0918"),
    ("--", "MZ0918"),
    ("**", "MZ0910"),
    ("+", "+"),
    ("-", "-"),
    ("*", "*"),
    ("/", "/"),
    ("%", "%"),
    ("<", "<"),
    (">", ">"),
    ("!", "MZ0910"),
    ("?", "postfix ?"),
];

/// One entry by name.
pub fn entry(name: &str) -> Option<HarnessEntry> {
    registry().into_iter().find(|e| e.name == name)
}

/// Whether `mz <word> <file>` is a registered command.
pub fn takes_file(word: &str) -> bool {
    COMMANDS.iter().any(|c| c.word == word && c.takes_file)
}

// ------------------------------------------------------------------- JSON

/// A JSON value, rendered by hand: the crate has no dependencies.
enum J {
    S(String),
    N(u64),
    A(Vec<J>),
    O(Vec<(&'static str, J)>),
}

fn s(v: &str) -> J {
    J::S(v.to_string())
}

/// Write `j` to `out`: on one line, or with `indent` spaces per level and a space after
/// each `:`.
fn render(j: &J, out: &mut String, indent: Option<usize>, depth: usize) {
    let pad = |out: &mut String, depth: usize| {
        if let Some(n) = indent {
            out.push('\n');
            out.push_str(&" ".repeat(n * depth));
        }
    };
    match j {
        J::S(v) => out.push_str(&json_string(v)),
        J::N(n) => write!(out, "{n}").unwrap(),
        J::A(items) if items.is_empty() => out.push_str("[]"),
        J::A(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pad(out, depth + 1);
                render(item, out, indent, depth + 1);
            }
            pad(out, depth);
            out.push(']');
        }
        J::O(fields) => {
            out.push('{');
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pad(out, depth + 1);
                out.push_str(&json_string(k));
                out.push_str(if indent.is_some() { ": " } else { ":" });
                render(v, out, indent, depth + 1);
            }
            pad(out, depth);
            out.push('}');
        }
    }
}

fn code_json(c: &Code) -> J {
    let mut f = vec![
        ("code", s(c.code)),
        (
            "severity",
            s(match c.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            }),
        ),
        ("tool", s(c.tool)),
        ("say", s(c.say)),
        (
            "fixes",
            J::A(c.fixes.iter().map(|k| s(k.as_str())).collect()),
        ),
        ("kinds", J::A(c.kinds.iter().map(|k| s(k)).collect())),
    ];
    if let Some(t) = c.trigger {
        f.push(("trigger", s(t)));
    }
    J::O(f)
}

fn entry_json(e: &HarnessEntry) -> J {
    let mut f = vec![
        ("name", s(e.name)),
        ("kind", s(e.kind.as_str())),
        ("depth", s(e.depth.as_str())),
        ("rfc", s(e.rfc)),
        ("teach", s(&e.teach)),
    ];
    if !e.grammar.is_empty() {
        f.push(("grammar", J::A(e.grammar.iter().map(|g| s(g)).collect())));
    }
    if !e.types.is_empty() {
        f.push(("types", s(&e.types)));
    }
    if let Some(p) = e.precedence {
        f.push(("precedence", J::N(u64::from(p))));
    }
    if let Some(c) = &e.diagnostic {
        f.push(("diagnostic", code_json(c)));
    } else if !e.codes.is_empty() {
        f.push((
            "codes",
            J::A(
                e.codes
                    .iter()
                    .map(|code| match code_entry(code) {
                        Some(c) => J::O(vec![
                            ("code", s(c.code)),
                            ("say", s(c.say)),
                            (
                                "fixes",
                                J::A(c.fixes.iter().map(|k| s(k.as_str())).collect()),
                            ),
                        ]),
                        None => J::O(vec![("code", s(code))]),
                    })
                    .collect(),
            ),
        ));
    }
    if !e.examples.is_empty() {
        f.push((
            "examples",
            J::A(
                e.examples
                    .iter()
                    .map(|x| {
                        let mut o = vec![("source", s(x.source))];
                        if let Some(out) = x.output {
                            o.push(("output", s(out)));
                        }
                        J::O(o)
                    })
                    .collect(),
            ),
        ));
    }
    J::O(f)
}

fn to_text(j: &J, pretty: bool) -> String {
    let mut out = String::new();
    render(j, &mut out, pretty.then_some(2), 0);
    out.push('\n');
    out
}

/// The language as an agent reads it (RFC-0012 §1, §5): every entry, and the pending
/// codes, as deterministic JSON. `pretty` indents it; otherwise it is one line.
pub fn definition(pretty: bool) -> String {
    let doc = J::O(vec![
        ("protocol", J::N(u64::from(PROTOCOL))),
        ("language", s(LANGUAGE)),
        ("entries", J::A(registry().iter().map(entry_json).collect())),
        (
            "pending_codes",
            J::A(PENDING_CODES.iter().map(|c| s(c)).collect()),
        ),
    ]);
    to_text(&doc, pretty)
}

/// One entry as JSON, or `None` for an unknown name.
pub fn entry_text(name: &str, pretty: bool) -> Option<String> {
    entry(name).map(|e| to_text(&entry_json(&e), pretty))
}

/// `mz harness version`: one JSON line with the protocol version, the language version and
/// the SHA-256 of the one-line definition, which changes whenever any entry does.
pub fn version() -> String {
    let hash = crate::hash::sha256(definition(false).as_bytes()).to_hex();
    format!(
        "{{\"protocol\":{PROTOCOL},\"language\":{},\"definition_sha256\":\"{hash}\"}}\n",
        json_string(LANGUAGE)
    )
}
