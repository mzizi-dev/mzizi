//! Contract evaluation, measured against the repo's own `.mz` files.
//!
//! The charter's Phase 0 defect metric is "code that compiles cleanly but is behaviourally
//! wrong" (CHARTER.md §6). That sentence names two runs of the compiler, so these tests
//! check both: every mutation below must leave `mz check` reporting **zero errors** while
//! `mz contract` fails. A mutation that broke the parse would prove nothing — it would be
//! ordinary compile friction, which §6 explicitly excludes from the metric.
//!
//! The mutations are drawn from defect classes the corpus actually produced (RFC-0006 §8),
//! never invented: a size below the touch floor, an ARIA role that drifted from its
//! severity, a design token dropped out of a class string, a composed component removed.

use std::path::PathBuf;
use std::process::Command;

use mzizi_lang_compiler::contract::Tally;
use mzizi_lang_compiler::diagnostic::CheckReport;
use mzizi_lang_compiler::project::component_contract;
use mzizi_lang_compiler::{check, check_contract};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The primitives plus the examples in `examples/`, sorted for determinism.
fn corpus() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for dir in ["primitives", "examples"] {
        let path = root().join(dir);
        for entry in std::fs::read_dir(&path).unwrap_or_else(|e| panic!("{path:?}: {e}")) {
            let file = entry.expect("entry").path();
            if file.extension().and_then(|e| e.to_str()) == Some("mz") {
                // The path, not the bare name: a service reads its fixtures next to it.
                let name = file.to_string_lossy().to_string();
                let src = std::fs::read_to_string(&file).expect("readable");
                // A program's `contract` block is a later wave's (RFC-0013 §15.1), so no
                // program has clauses to evaluate yet; `tests/program.rs` checks its
                // output with `mz run` instead.
                if mzizi_lang_compiler::lex::is_program(&src) {
                    continue;
                }
                out.push((name, src));
            }
        }
    }
    out.sort();
    assert!(
        out.len() >= 10,
        "expected the primitive set plus the example, got {}",
        out.len()
    );
    out
}

fn source(name: &str) -> String {
    let dir = if name == "connectivity_bar.mz" {
        "examples"
    } else {
        "primitives"
    };
    std::fs::read_to_string(root().join(dir).join(name)).expect("readable corpus file")
}

/// Apply one textual mutation and assert it still compiles — the precondition for it
/// counting as a Phase 0 defect at all.
fn mutate(name: &str, from: &str, to: &str) -> String {
    let src = source(name);
    assert!(
        src.contains(from),
        "{name}: the text this mutation edits is gone — update the test, not the corpus:\n{from}"
    );
    let mutated = src.replacen(from, to, 1);
    let report = check(&mutated, name);
    assert_eq!(
        report.error_count(),
        0,
        "{name}: the mutation must compile cleanly or it is not a behavioural defect: {:#?}",
        report.diagnostics
    );
    mutated
}

/// A corpus file's contract, read with the files beside it when it imports.
fn contract(name: &str, src: &str) -> (CheckReport, Tally) {
    if src.contains("\n  import ") {
        component_contract(std::path::Path::new(name)).expect("a corpus file")
    } else {
        check_contract(src, name)
    }
}

fn failures(name: &str, src: &str) -> Vec<String> {
    let (report, _) = check_contract(src, name);
    report
        .diagnostics
        .iter()
        .filter(|d| d.code == "MZ0603" || d.code == "MZ0605")
        .map(|d| d.say.clone())
        .collect()
}

#[test]
fn every_corpus_contract_holds() {
    for (name, src) in corpus() {
        let (report, tally) = contract(&name, &src);
        assert_eq!(
            report.error_count(),
            0,
            "{name}: contract evaluation reported errors: {:#?}",
            report.diagnostics
        );
        assert!(
            tally.clauses >= 2,
            "{name}: only {} assertion(s) — a contract this thin is not verifying much",
            tally.clauses
        );
        assert_eq!(
            tally.failed, 0,
            "{name}: {} assertion(s) failed",
            tally.failed
        );
    }
}

#[test]
fn every_corpus_clause_is_actually_evaluated() {
    // The property that makes the whole feature worth having: a clause the evaluator
    // cannot understand must not be able to hide inside a green run. This is the test
    // that would have caught `card_radius uses "--radius-lg"`, which named a subject that
    // did not exist anywhere in `card.mz`.
    let mut total = 0usize;
    let files = corpus();
    let count = files.len();
    for (name, src) in files {
        let (_, tally) = contract(&name, &src);
        let written = src
            .lines()
            .skip_while(|l| l.trim() != "contract")
            .skip(1)
            .take_while(|l| l.trim() != "end")
            .filter(|l| !l.trim().is_empty())
            .count();
        assert_eq!(
            tally.clauses, written,
            "{name}: {written} assertion(s) written, {} evaluated",
            tally.clauses
        );
        total += tally.clauses;
    }
    // Measured, so RFC-0006 §9 can quote a number rather than assert one.
    // The file count used to be a literal "10", which went false the day a file was added.
    println!("corpus contract coverage: {total} assertions across {count} files, all evaluated");
    assert!(total >= 30, "only {total} assertions in the whole corpus");
}

#[test]
fn a_size_below_the_touch_floor_compiles_clean_and_fails_its_contract() {
    // The corpus defect this feature exists for: a size under the 45px touch floor (the
    // components' own sizes sit above it, at 48), violated five separate times across five
    // components in the TypeScript because the height lived only in a class string.
    // The class and the height move together: a height that disagreed with its own class
    // would now be MZ0313 at compile time (FM-11), and a compile error is not a defect.
    let mutated = mutate(
        "button.mz",
        "sm        class \"h-12 gap-1.5 px-4\"   height 48",
        "sm        class \"h-10 gap-1.5 px-4\"   height 40",
    );
    let said = failures("button.mz", &mutated);
    assert_eq!(
        said.len(),
        2,
        "expected the floor and the cell to fail: {said:?}"
    );
    assert!(
        said.iter().any(|s| s.contains("`sm` is 40, below 45")),
        "the diagnostic must name the variant and both numbers: {said:?}"
    );
}

#[test]
fn an_aria_role_that_drifts_from_its_severity_is_caught() {
    // RFC-0001 §1.3's whole argument: the role and the colour are one decision per
    // severity. `alert`'s contract is what holds them together.
    let mutated = mutate(
        "alert.mz",
        "destructive  class \"bg-card text-destructive\"                        announce \"alert\"",
        "destructive  class \"bg-card text-destructive\"                        announce \"quiet\"",
    );
    let said = failures("alert.mz", &mutated);
    assert!(
        said.iter().any(|s| s.contains("in \"status\" \"alert\"")),
        "the closed-set assertion must fail: {said:?}"
    );
    assert!(
        said.iter().any(|s| s.contains("alert_variant.destructive")),
        "the exact-value assertion must fail too: {said:?}"
    );
}

#[test]
fn a_dropped_design_token_is_caught() {
    let mutated = mutate(
        "card.mz",
        "rounded-[var(--radius-lg,14px)]",
        "rounded-[14px]",
    );
    let said = failures("card.mz", &mutated);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("var(--radius-lg"), "{said:?}");
}

#[test]
fn a_component_that_stops_composing_what_it_promised_is_caught() {
    // `confirm_bar` is made of `alert` and `button`. Deleting the `alert` it draws is a silent
    // behaviour change that only its contract catches: an import nothing uses is no error.
    let src = source("confirm_bar.mz");
    let start = src
        .find("      when destructive")
        .expect("the destructive branch");
    let end = src
        .find("      when not destructive")
        .expect("the default branch");
    let mutated = format!("{}{}", &src[..start], &src[end..]);
    let branch = "      when not destructive\n        alert\n          variant = alert.alert_variant.default\n          title = \"Please confirm\"\n          message = message\n        end\n      end\n";
    // A `replace` that matches nothing is a mutation that did not happen — which is how
    // this test went quiet when RFC-0008 qualified the variant. Guard it.
    assert!(
        mutated.contains(branch),
        "the branch this mutation deletes is gone — update the test"
    );
    let mutated = mutated.replace(branch, "");
    let dir = std::env::temp_dir().join(format!("mz-composed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    for part in ["alert.mz", "button.mz"] {
        std::fs::write(dir.join(part), source(part)).expect("write");
    }
    let file = dir.join("confirm_bar.mz");
    std::fs::write(&file, &mutated).expect("write");
    let (report, _) = component_contract(&file).expect("the mutated file");
    std::fs::remove_dir_all(&dir).expect("temp dir");
    let said: Vec<&str> = (report.diagnostics.iter())
        .map(|d| d.say.as_str())
        .collect();
    // `uses alert`, and the three drawn clauses whose text or color is the alert's.
    assert!(
        said.iter()
            .any(|s| s.contains("the view has no `alert` element")),
        "{said:?}"
    );
    assert!(
        report.diagnostics.iter().all(|d| d.code == "MZ0603"),
        "{said:?}"
    );
}

#[test]
fn a_guarded_branch_that_stops_rendering_its_control_is_caught() {
    // `when offline shows button "Retry"` — the one assertion in the corpus that is about
    // the view's *shape* rather than a table cell.
    let mutated = mutate(
        "connectivity_bar.mz",
        "text = \"Retry\"",
        "text = \"Try again\"",
    );
    let said = failures("connectivity_bar.mz", &mutated);
    assert_eq!(
        said.len(),
        2,
        "the shows and the min_height clause both key off the text: {said:?}"
    );
    assert!(said.iter().any(|s| s.contains("shows button")), "{said:?}");
}

#[test]
fn a_touch_floor_dropped_from_a_class_string_is_caught() {
    let mutated = mutate("connectivity_bar.mz", "min-h-[48px]", "min-h-[44px]");
    let said = failures("connectivity_bar.mz", &mutated);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("44px"), "{said:?}");
}

#[test]
fn a_file_that_does_not_compile_has_its_contract_skipped_not_failed() {
    // CHARTER.md §6 separates the two metrics: a compile error is friction, not a defect.
    // Evaluating assertions against a tree the parser had to guess at would blur that line.
    let (report, tally) = check_contract(
        "component a\n  enum e\n    one k \"1\"\n  end\n  contract\n    every e k not_empty\n  end\n",
        "a.mz",
    );
    assert!(report.error_count() > 0, "the fixture must not compile");
    assert_eq!(
        tally,
        Tally::default(),
        "no assertion may run on a broken tree"
    );
    assert!(
        !report.diagnostics.iter().any(|d| d.code == "MZ0603"),
        "a compile failure must not be reported as a behavioural defect"
    );
}

#[test]
fn evaluating_the_whole_corpus_stays_inside_the_loop_budget() {
    // Compile speed is a Phase 0 success metric (RFC-0001 §4.6), and the benchmark will run
    // `mz contract` once per iteration on top of `mz check`. If it is not cheap it changes
    // the number it is supposed to be measuring.
    let all = corpus();
    let started = std::time::Instant::now();
    for (name, src) in &all {
        let _ = check_contract(src, name);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_millis() < 250,
        "parse + evaluate of {} files took {elapsed:?}, over the 250ms budget",
        all.len()
    );
    println!("parse+evaluate of {} files: {elapsed:?}", all.len());
}

#[test]
fn the_shipped_binary_exits_zero_on_a_holding_contract_and_one_on_a_broken_one() {
    // The binary, not the harness. CI's `mz check` steps exist for the same reason: the
    // claim the charter makes is about the thing this project ships.
    let ok = Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .arg("contract")
        .arg(root().join("primitives/button.mz"))
        .output()
        .expect("mz runs");
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    // Unique per process: two `cargo test` runs on one machine used to share one fixed
    // `$TMPDIR/mz-contract-broken.mz` and overwrite each other's file mid-test.
    let broken = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("mz-contract-broken-{}.mz", std::process::id()));
    std::fs::write(
        &broken,
        mutate(
            "button.mz",
            "sm        class \"h-12 gap-1.5 px-4\"   height 48",
            "sm        class \"h-10 gap-1.5 px-4\"   height 40",
        ),
    )
    .expect("writable temp file");

    let checked = Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .arg("check")
        .arg(&broken)
        .output()
        .expect("mz runs");
    assert_eq!(
        checked.status.code(),
        Some(0),
        "the defect must compile cleanly: {}",
        String::from_utf8_lossy(&checked.stdout)
    );

    let failed = Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .arg("contract")
        .arg(&broken)
        .output()
        .expect("mz runs");
    assert_eq!(failed.status.code(), Some(1));
    let _ = std::fs::remove_file(&broken);
}

#[test]
fn the_agent_summary_carries_the_contract_counts() {
    // RFC-0001 §4.4 fixed the summary line as carrying contract results from the start.
    let out = Command::new(env!("CARGO_BIN_EXE_mz-driver"))
        .args(["contract", "--agent"])
        .arg(root().join("primitives/alert.mz"))
        .output()
        .expect("mz runs");
    let text = String::from_utf8_lossy(&out.stdout);
    let summary = text.lines().last().expect("a summary line");
    assert!(
        summary.contains(r#""contract_clauses":6"#),
        "summary was: {summary}"
    );
    assert!(summary.contains(r#""contract_failures":0"#), "{summary}");
}

#[test]
fn an_element_subject_with_nothing_after_it_names_the_predicate_it_takes() {
    // Pilot 2, frontier button seed 3: `control "Button"` alone got the generic MZ0602 and
    // no fix, which RUN.md read as RFC-0006 §8.2 broken. There is no operand for `is`, so
    // there is no fix; the diagnostic says which predicate applies instead.
    let src = "component b\n  view\n    control\n      slot = \"b\"\n      text = \"Button\"\n    end\n  end\n  contract\n    control \"Button\"\n  end\nend component b\n";
    let report = mzizi_lang_compiler::check(src, "b.mz");
    let d: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "MZ0602")
        .collect();
    assert_eq!(d.len(), 1, "{:#?}", report.diagnostics);
    assert!(d[0].say.contains("`min_height <n>`"), "{}", d[0].say);
    assert!(
        d[0].say.contains("shows control \"Button\""),
        "{}",
        d[0].say
    );
    assert!(d[0].fix.is_none());
    assert_eq!(report.error_count(), 1);
}

// ---------------------------------------------------------------------------------------
// FM-11 in the variant table (pilot 2): the height is written once, in the class.
// ---------------------------------------------------------------------------------------

fn sizes(rows: &str, clauses: &str) -> String {
    format!(
        "component b\n  enum b_size\n{rows}\n  end\n  prop size: b_size = default\n  view\n    control\n      slot = \"b\"\n      class = \"{{size.class}}\"\n    end\n  end\n  contract\n{clauses}\n  end\nend component b\n"
    )
}

#[test]
fn a_height_that_disagrees_with_its_class_is_a_compile_error_with_the_rendered_number() {
    // Both clean 7B buttons in pilot 2: `size-14` renders 56px and the row said 48, and
    // `mz contract` passed, because it treated `size-14` as unevaluable.
    let src = sizes(
        "    default class \"h-14\" height 56\n    icon class \"size-14\" height 48",
        "    every b_size height at_least 48",
    );
    let report = check(&src, "b.mz");
    let d: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "MZ0313")
        .collect();
    assert_eq!(d.len(), 1, "{:#?}", report.diagnostics);
    assert!(d[0].say.contains("`size-14` renders 56px"), "{}", d[0].say);
    let fix = d[0].fix.as_ref().unwrap();
    assert_eq!(fix.replace, "56");
    let fixed = mzizi_lang_compiler::apply_exact_fixes(&src, &report);
    assert!(
        fixed.contains("icon class \"size-14\" height 56"),
        "{fixed}"
    );
    assert_eq!(check(&fixed, "b.mz").error_count(), 0);
}

#[test]
fn a_size_table_without_a_height_column_is_checked_on_the_height_its_class_renders() {
    let src = sizes(
        "    default class \"h-14 px-5\"\n    sm class \"h-12 px-4\"\n    icon class \"size-14\"",
        "    every b_size height at_least 48\n    b_size.sm height is 48\n    b_size.icon height is 56",
    );
    let (report, tally) = check_contract(&src, "b.mz");
    assert_eq!(report.error_count(), 0, "{:#?}", report.diagnostics);
    assert_eq!((tally.clauses, tally.failed), (3, 0));

    let low = sizes(
        "    default class \"h-14 px-5\"\n    sm class \"h-11 px-4\"",
        "    every b_size height at_least 48",
    );
    let (report, tally) = check_contract(&low, "b.mz");
    assert_eq!(tally.failed, 1, "{:#?}", report.diagnostics);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.say.contains("`sm` is 44, below 48")),
        "{:#?}",
        report.diagnostics
    );
}

#[test]
fn a_row_whose_class_has_no_scale_height_has_no_derived_height() {
    let src = sizes(
        "    default class \"min-h-[48px] px-5\"",
        "    every b_size height at_least 48",
    );
    let (report, tally) = check_contract(&src, "b.mz");
    assert_eq!(
        tally.failed, 1,
        "unevaluable is a failure: {:#?}",
        report.diagnostics
    );
    assert!(report.diagnostics.iter().any(|d| d.code == "MZ0605"));
}

#[test]
fn the_scale_rule_matches_the_harness_on_the_same_examples() {
    // The same table is in `benchmarks/harness/src/lib.rs`'s tests: the compiler and the
    // scorer must read a class the same way, or FM-11 comes back between them.
    use mzizi_lang_compiler::contract::scale_height;
    for (class, want) in [
        ("h-14 gap-2 px-5", Some(56)),
        ("size-12", Some(48)),
        ("gap-2 h-9", Some(36)),
        ("h-1.5", None),
        ("h-[56px]", None),
        ("md:h-10", None),
        ("[&>svg]:size-3!", None),
        ("min-h-12", None),
    ] {
        assert_eq!(scale_height(class).map(|(_, px)| px), want, "{class}");
    }
}

// ---------------------------------------------------------------------------------------
// `render` clauses: the contract checked against rendered markup (RFC-0017 §7)
// ---------------------------------------------------------------------------------------

const RENDERED: &str = "component chip\n  enum chip_tone\n    calm  class \"bg-muted\"\n    loud  class \"bg-destructive\"\n  end\n  prop tone: chip_tone = calm\n  prop label: text\n  view\n    mark\n      slot = \"chip\"\n      class = \"px-2 {tone.class}\"\n      text = label\n    end\n  end\n  contract\n";

fn rendered(clauses: &str) -> (usize, usize, Vec<String>) {
    let src = format!("{RENDERED}{clauses}  end\nend component chip\n");
    let (report, tally) = check_contract(&src, "chip.mz");
    let say = report
        .diagnostics
        .iter()
        .map(|d| format!("[{}] {}", d.code, d.say))
        .collect();
    (tally.clauses, tally.failed, say)
}

#[test]
fn a_render_clause_is_checked_against_the_rendered_markup() {
    let (n, failed, say) = rendered(
        "    render with label = \"Hi\" of text is \"Hi\"\n    render with label = \"Hi\" of slot is \"chip\"\n    render with label = \"Hi\" contains \"bg-muted\"\n    render with label = \"Hi\" tone = loud of class contains \"bg-destructive\"\n    render with label = \"Hi\" omits \"bg-destructive\"\n    render with label = \"Hi\" not_empty\n",
    );
    assert_eq!((n, failed), (6, 0), "{say:#?}");
}

#[test]
fn a_render_clause_that_does_not_hold_fails_and_says_what_rendered() {
    let (_, failed, say) =
        rendered("    render with label = \"Hi\" tone = loud of class contains \"bg-muted\"\n");
    assert_eq!(failed, 1);
    assert!(
        say[0].contains("[MZ0603]") && say[0].contains("bg-muted"),
        "{say:?}"
    );
    let (_, failed, say) = rendered("    render with label = \"Hi\" omits \"bg-muted\"\n");
    assert_eq!(failed, 1);
    assert!(say[0].contains("[MZ0603]"), "{say:?}");
}

#[test]
fn a_render_clause_that_cannot_render_is_unevaluable_never_a_pass() {
    // `label` has no default, so a render that does not supply it cannot happen.
    let (_, failed, say) = rendered("    render contains \"chip\"\n");
    assert_eq!(failed, 1);
    assert!(
        say[0].contains("[MZ0605]") && say[0].contains("label"),
        "{say:?}"
    );
    // A prop the component lacks, a variant the enum lacks, a wrong type.
    for clause in [
        "render with colour = loud contains \"x\"",
        "render with label = \"a\" tone = shouting contains \"x\"",
        "render with label = 3 contains \"x\"",
        "render with label = \"a\" of nothing_here is \"x\"",
    ] {
        let (_, failed, say) = rendered(&format!("    {clause}\n"));
        assert_eq!(failed, 1, "{clause}: {say:?}");
        assert!(
            say[0].contains("[MZ0605]") || say[0].contains("[MZ0603]"),
            "{clause}: {say:?}"
        );
    }
}

#[test]
fn a_prop_named_render_still_reads_as_a_name() {
    let src = "component r\n  prop render: text = \"x\"\n  view\n    mark\n      text = render\n    end\n  end\n  contract\n    render is \"x\"\n  end\nend component r\n";
    let (report, tally) = check_contract(src, "r.mz");
    assert_eq!(
        (tally.clauses, tally.failed),
        (1, 0),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn omits_is_not_a_predicate_for_anything_but_render() {
    let src = "component r\n  prop a: text = \"x\"\n  view\n    mark\n      text = a\n    end\n  end\n  contract\n    a omits \"y\"\n  end\nend component r\n";
    let (_, tally) = check_contract(src, "r.mz");
    assert_eq!(tally.failed, 1);
}

#[test]
fn a_malformed_render_clause_is_one_diagnostic() {
    for clause in [
        "render with contains \"x\"",
        "render with label \"Hi\" contains \"x\"",
        "render with label = contains \"x\"",
    ] {
        let (report, _) = check_contract(
            &format!("{RENDERED}    {clause}\n  end\nend component chip\n"),
            "chip.mz",
        );
        let errors: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == mzizi_lang_compiler::diagnostic::Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{clause}: {errors:?}");
        assert!(
            matches!(errors[0].code, "MZ0601" | "MZ0602"),
            "{clause}: {errors:?}"
        );
    }
}
