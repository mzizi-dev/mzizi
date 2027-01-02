# AGENTS.md — mzizi

> Vendor-neutral instructions for any AI agent working in this repository. For deeper
> conventions see [`CONTRIBUTING.md`](./CONTRIBUTING.md) (the RFC process, the six CI gates,
> commit style) and [`MIGRATION.md`](./MIGRATION.md) (org history, settings, work queue).
> [`CHARTER.md`](./CHARTER.md) is the thesis and is load-bearing — read it first.

## What this repo is

**`mzizi-dev/mzizi` is the language** — Mzizi, a general-purpose programming language, and
its compiler (`mz`, written in Rust), a research prototype in Phase 0 of the Mzizi research
charter. Its one goal is building Mzizi as a language that stands against the best existing
language for each kind of task ([`CHARTER.md`](./CHARTER.md) §1, v0.4). "Compiles to Rust" is
the design, not the state: `mz build` lowers a `service` to a local Rust + axum package, and `mz build` and `mz run` lower a `program` with Tier 1 as built (C1–C10 in [`LANGUAGE-TRACKER.md`](./LANGUAGE-TRACKER.md): `int`, `float`, `bool` and `text`, `list`, `map` and `set`, `option` read with `otherwise`, records with methods, enums with columns, functions, `let` / `var`, `when` / `else when`, `match`, `for each`, `while`, `break`, `continue`, `result(T, E)`, `return error(e)`, `try`, and the number and text methods; not RFC-0013 §18.2's unbuilt follow-ups, such as `try … via`) to a dependency-free Rust package. `mz build --lib` lowers a `module` or a `component` to a Rust library, and a component's returns its markup as text, with the other components it draws, what it remembers and what answers a person; a folder of components is one library, which a page can load as one WebAssembly module (RFC-0017 §11). There is no Workers or Containers target, and Cargo, not `mz`, builds the WebAssembly. The harness is the core of the language
([RFC-0012](./design/RFC-0012-harness.md), a draft). `benchmarks/harness/` is a different
thing, always called "the benchmark harness". It is **not** the component registry
(`mzizi-dev/mzizi-registry`) and does not depend on it or any other repo in the org: this
repo's CI must stay green with no secrets and no other repository checked out. The only
network access its builds need is to crates.io, for the index, the benchmark runner's two pinned
crates, and the pinned `axum` and `tokio` that CI's `lowering` job builds a generated service
against (see "Build, test, run"). Two CI tools also come from GitHub releases: gitleaks for
the `secret scan` job, and cargo-deny with the RustSec advisory database for `supply chain`. See "Repo boundaries" below before adding any dependency that would break that.

## The one rule that overrides the others

**Nothing in this repository has been measured against the charter's kill criterion.** Two
Phase 0 pilots ran on 2026-09-27, and neither showed an advantage for Mzizi: the frontier model
tied the arms, and the ~7B open-weight model did worse in Mzizi on all three metrics
([`benchmarks/results/`](./benchmarks/results/)). Neither is the kill-criterion run, and that
run has not happened; [`benchmarks/READINESS.md`](./benchmarks/READINESS.md) says what it still
waits on. Report results as they fell. "Designed for" is fine; "faster" or "better" is not.
Do not write or accept a commit message, PR description, or comment that implies otherwise — "compiles to Rust" (only a
`service`, a `program`, a `module` and a `component` lower, each in the narrow form the tracker gives: a component to a library that returns markup and answers what a person did; and most of Tier 2 and Tier 3 does not exist: modules only in RFC-0014's Wave 1 form, and no standard library or concurrency), "the benchmark shows", "production
ready" are all false today and this project treats overclaiming as a defect class, not a
style nit. State what is tested (`cargo test`, gated in CI) separately from what is designed
(the RFCs). Where an RFC and the code disagree, **the code is the fact** — see
[RFC-0003](./design/RFC-0003-ir.md) §7.1 for a worked example of that rule in practice.

## Build, test, run

The compiler crate (`mzizi-lang-compiler`, in `compiler/`) has zero dependencies, and so does
`benchmarks/harness`. The workspace as a whole does not: `benchmarks/runner` (`mzbench`)
depends on `ureq` and `serde_json`, each pinned to an exact version in its `Cargo.toml` (its
comments say why). `Cargo.lock` is gitignored, so those two crates' own dependencies are not
locked. Because the compiler is a workspace member, every `cargo` command resolves the whole
workspace. On a cold cache, `cargo test -p mzizi-lang-compiler --offline` fails with "no
matching package named `serde_json`", even though it never builds that crate. The first run
needs network access to the crates.io index (it downloads no crates for the compiler).
After that, `--offline` works. Do not add a dependency to the compiler crate without arguing
for it in the commit message against that standing decision.

```bash
cd compiler
cargo test                                                              # 772 tests (906 in the workspace)
cargo run --features driver --bin mz-driver -- check          ../primitives/button.mz
cargo run --features driver --bin mz-driver -- check --agent  ../examples/connectivity_bar.mz    # NDJSON for an agent
cargo run --features driver --bin mz-driver -- check --agent  ../primitives                      # every .mz under a directory, one summary line
cargo run --features driver --bin mz-driver -- fix            path/to/file.mz                    # apply every exact fix in place
cargo run --features driver --bin mz-driver -- contract       ../primitives/button.mz            # evaluate the contract block
cargo run --features driver --bin mz-driver -- outline        ../primitives/alert.mz
cargo run --features driver --bin mz-driver -- ir              ../primitives/card.mz
cargo run --features driver --bin mz-driver -- contract       ../examples/registry.mz            # run a service in process
cargo run --features driver --bin mz-driver -- build          ../examples/registry.mz --out ../target/mz-build/registry
cargo run --features driver --bin mz-driver -- run            ../examples/fib.mz                  # lower a program, build it, run it
cargo run --features driver --bin mz-driver -- harness version                                  # protocol 1, the language version, the definition's SHA-256
cargo run --features driver --bin mz-driver -- harness definition --agent                       # every language-harness entry, as one line of JSON
cargo run --features driver --bin mz-driver -- harness entry let                                # one entry
cd .. && benchmarks/perf/run.sh                                         # perf suite: Mzizi vs hand-written Rust, measured
benchmarks/perf/run.sh --check-only                                     # what CI runs: build and compare output, no timing
```

`benchmarks/perf/` times lowered programs against hand-written Rust on the machine it runs
on ([`benchmarks/perf/README.md`](./benchmarks/perf/README.md)). Its numbers describe that
machine only and are never a claim that Mzizi is faster; CI gates its correctness, never its
timing.

Run before every push. These are the commands in
[`.github/workflows/ci.yml`](./.github/workflows/ci.yml), job by job. The `mz` loops are copied
from it, because `mz` takes exactly one file and `mz check ../primitives/*.mz` exits 2 (usage).
The `secret scan` job (gitleaks), the `lowering` job (`mz build` of `examples/registry.mz`,
then `cargo test` and one request over a socket against the generated package, and
`mzprobe verify` of the backend tasks B1 to B5 against their references, and `mz run`
of every example program with its output diffed against `examples/<name>.expected`, and
a component built for WebAssembly and called by
`scripts/part-in-a-page.mjs`, and `benchmarks/perf/run.sh --check-only`; it fetches `axum` and `tokio` from crates.io), the `supply chain` workflow (`supply-chain.yml`:
`cargo deny check` against [`deny.toml`](./deny.toml), and zizmor over the workflows), the org's required workflows (Semgrep,
dependency review, a lockfile audit and a release version check, which run on every pull
request from outside this repo), and the lint gate (`lint.yml`: actionlint, JSON validity, prettier, markdownlint,
yamllint) are not listed here.

```bash
# job `compiler` — run from compiler/
cd compiler
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
for f in ../examples/*.mz ../examples/components/*.mz ../examples/components/*/*.mz; do
  echo "checking $f"
  cargo run --quiet --features driver --bin mz-driver -- check "$f"
done
for f in ../primitives/*.mz; do
  echo "checking $f"
  cargo run --quiet --features driver --bin mz-driver -- check "$f"
done
for f in ../examples/*.mz $(grep -l '^component ' ../examples/components/*/*.mz) ../primitives/*.mz; do
  echo "evaluating $f"
  cargo run --quiet --features driver --bin mz-driver -- contract "$f"
done
cd ..

# job `benchmarks` — run from the repo root
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p mzizi-benchmark-harness -p mzizi-benchmark-runner -p mzizi-benchmark-probe
```

Run the block as a script with `bash -e` (from the repo root), which is how CI runs every
step. In a shell without `-e`, a primitive that fails in the middle of a loop does not stop the
run, and the loop's exit status comes only from its last iteration. Do not paste `set -e` into
an interactive shell, because the first failure closes it.

`mz check` and `mz contract` are not redundant with `cargo test`: `cargo test` proves the
test harness parses the repo's `.mz` files, `mz check`/`mz contract` prove the binary this project ships
does — that second claim is the one the charter makes. `mz check --agent` is the interface
an agent consuming this compiler should target: whole-program NDJSON, deterministic order,
one diagnostic per real error, fixes tagged `exact` or `guess` — see RFC-0001 §4. `mz fix`
applies every `exact` fix in one pass. The `file` key is the path `mz` was given; the benchmark
runner normalises it to the bare file name before a model sees it.

**Exit status is the interface.** `mz check`, `mz contract` and the other subcommands exit 0
clean (warnings allowed), 1 for errors or a failed contract assertion, and 2 for a usage or I/O
problem. `mz` takes exactly one file. `mz run` is the exception, because 1 belongs to the program
it runs: it exits with the program's own status, which is 0, 101 for a trap (`MZ0991`) or a panic
on `main`'s thread, 141 when standard output is closed, or 128 plus the signal that ended it; 1
when `main` returns an error (`MZ0992`); 3 when the check failed and nothing ran, or the lowered
Rust did not compile (`MZ0990`); and 2 for a usage, environment or I/O problem (`--agent`, a file
that is not a `program`, a `cargo` failure that is not `rustc` rejecting the lowered code).

The benchmark's kill-criterion driver (`benchmarks/kill-criterion/run.sh`) needs a model
endpoint, and CI does not run it. `benchmarks/kill-criterion/check-task.sh <task dir>` is
the offline check a task author runs.

## Commit and merge conventions

- **Write commit messages for a future reader, not a changelog.** State what you measured —
  which command you ran, which number came back — not just what you changed. This repo's
  commit history is the research record; a vague message throws that away.
- **Squash merges through the merge queue**: `gh pr merge <n> --squash --auto`. Never
  `--admin`. The squash commit keeps every commit message in its body (`COMMIT_MESSAGES`),
  so the per-commit reasoning this project depends on is preserved. Rebase and merge commits
  are disabled (repo settings and rulesets, 2026-10-21). [`CONTRIBUTING.md`](./CONTRIBUTING.md)
  says why the reasoning matters. [`MIGRATION.md`](./MIGRATION.md) §1.1's settings table is
  the original _plan_ ("merge commits only, squash and rebase both disabled"), and a note
  under it points to CONTRIBUTING.md. Updating a branch with the base (GitHub's "Update
  branch") is fine; the squash makes `main` linear. The merge queue tests each PR against the
  latest base.
- Proposing a language change means writing an RFC. Read the existing RFCs in
  [`design/`](./design/) before you draft one. RFC-0005's number is reserved (drafted as
  `mzizi-dev/agent-tools#76`, private) and is not in this repo. Take the next number that is
  not already used on `main` or claimed by an open PR. Other RFCs may be in flight on branches.
- A PR that changes what the language can do updates the matching row in `LANGUAGE-TRACKER.md` in the same PR.
- A PR that adds or changes a language feature adds or updates its harness entry in the same PR (`compiler/src/harness.rs`, [RFC-0012](./design/RFC-0012-harness.md) §1.2). What is enforced, exactly: `mz`'s command dispatch, each operator's spelling, precedence and operand types, the operator and type lists, the numeric methods' signatures and the parser's type names come from one source. Each code's severity and fix kinds, and each feature's examples, are a parallel copy that `compiler/tests/harness.rs` (part of `cargo test` in CI's `compiler` job) holds to the checker: it fails on a code the source can emit with no entry and not on the frozen pending list, on a code a program can raise (any code written in the files a program passes through) that is not registered for a program, on a trigger that does not report its code at its severity with a declared fix kind, on an example that does not check or run as stated, and on a lexed operator with no entry; in a debug build every report is checked against the registry, fix kinds included. Exhaustive matches make a new statement, expression, operator or type fail to compile until it names its entry. Each code's `say` text and each feature's grammar and teaching text are written by hand and not compared with the checker (one exception: every form `MZ0919`'s `say` names as not built must still report `MZ0919`), so keep them true by reading the code.

## Site and docs freshness (hard rule)

_Owner rule, 2026-09-30._ mzizi.dev (`mzizi-dev/mzizi-site`) and docs.mzizi.dev
(`mzizi-dev/mzizi-docs`) must never lag this repository. Any change here to the language
changes what they must say: its syntax, diagnostics, commands, test counts, RFCs, charter,
or benchmark status and results. Two standing freshness agents keep both sites current.

Every pull request here that changes something user-visible has a **Site/docs impact**
heading in its body. It lists what changed, so the freshness agents pick it up. A PR that
changes nothing user-visible says `None.` under it.

This is a rule about what a PR says, not a dependency. Nothing in this repository reads,
builds or calls either site, and CI stays self-contained (see "Repo boundaries").

## Repo boundaries

> Everything else consumes Mzizi. Mzizi consumes nothing else. — RFC-0004 §3, applied to
> code as well as tests.

This repo's own CI must pass with zero access to any other repository. The held-out Phase 0
benchmark set follows the same rule in the other direction: private consumes public, public
never consumes private, and a missing private result reports `neutral`, never `failure`.
Do not wire a build step, test, or script here that reaches out to `mzizi-registry`,
`agent-tools`, or any other sibling repo.

## Changelog

_Owner rule, 2026-09-30: changelogs are super important._ [`CHANGELOG.md`](./CHANGELOG.md)
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), in dated sections
because the compiler has no releases. Every pull request adds an entry under
`## [Unreleased]`:

- Put it under `### Added`, `### Changed`, `### Fixed`, `### Removed` or `### Security`.
- Say what changed, and name the diagnostic codes and commands. Keep what is tested apart
  from what is designed: an RFC is design, and says so.
- The one rule that overrides the others applies here too. An entry never implies a
  measured result that does not exist.
- Whoever merges moves the `[Unreleased]` entries into a section dated with the merge day.

_Owner rule, 2026-10-07: "Change log in every PR that we are doing."_ The `changelog / entry
required` CI job fails every pull request that does not touch `CHANGELOG.md`, CI and lint
configuration included. Only two are let through: one labelled `no-changelog` (a person's
explicit call that there is nothing to record) and a Dependabot version bump. The job is not
a required check in branch protection.

**A merge to `main` makes no release.** Releases, version 5's included, are started by hand when the
owner says so: GitHub, Actions, "Main release", Run workflow on `main` (`main-release.yml`; owner,
2027-01-01). The crate is a second step by hand, `publish-compiler.yml`.

**Release notes come from these entries.** When a release to `main` is tagged
(`main-release.yml`), its GitHub release notes are every `CHANGELOG.md` entry added since the
previous `main` release, under its heading (`.github/scripts/release_notes.py`), followed by
GitHub's list of the merged pull requests. So an entry is written for a reader of the
release, not only for the next contributor.

The same rule runs locally, before CI sees anything. _Owner rule, 2026-10-07: "We need to
always have change log updates."_ Run `scripts/install-hooks.sh` once per clone (one run
covers every worktree of that clone); **an agent runs it before its first commit**. It sets
`core.hooksPath` to [`.githooks/`](./.githooks/), whose `pre-commit` refuses a commit unless
`CHANGELOG.md` is staged or already changed on the branch since it left `origin/staging` or
`origin/main` (whichever is nearer; with neither, the staged changes alone). It trusts those
local refs: when they are stale, or the branch is stacked on another unmerged branch, other
people's entries count as the branch's, so fetch first; CI checks the real base. The hook has no path
exemptions: every change needs an entry. `MZ_NO_CHANGELOG=1 git commit ...` skips it and
says so; the pull request then needs the `no-changelog` label. When a staged file is Rust
under `compiler/` or `benchmarks/`, the hook also runs `cargo fmt --all -- --check`. Nothing
slower runs there, so the block in "Build, test, run" is still for before you push.
`scripts/test-pre-commit.sh` tests the hook in a throwaway repository, and CI's `compiler`
job runs it.

The hook runs whatever `.githooks/pre-commit` says in the checked-out branch, so committing on
someone else's branch (a fork's pull request included) runs their code. Read any change under
`.githooks/` before committing there, or commit with `--no-verify`. `core.hooksPath` sits in
the clone's shared config, which is one more reason each agent works in a clone of its own.

## Naming and ownership

- The language repo is plain `mzizi`. The org's other product repositories are
  `mzizi-`-prefixed, with `agent-tools` the one exception.
- Mzizi owns and operates the language, its toolchain, the registry, the design system, the
  docs and the API. Nyuchi operates the console (`app.mzizi.dev`) and the revenue products.
  Copyright notices name the Bundu Foundation as the parent copyright holder; Mzizi is not a
  separate legal entity. Keep that line — CHARTER.md draws it deliberately.
- Write the wordmark as `Mzizi`, capitalised, never "Mzizi™". The other wordmarks stay
  lowercase in prose: `nyuchi`, `mukoko`, `shamwari`, `bundu`. Code identifiers,
  such as this repo's name, stay as they are.
- **Mzizi Roots** is the name for Mzizi's own components in Rust: UI and server components
  for the agentic web. React/TSX components keep working but are deprioritised; where a
  Rust implementation exists, present it first.
- **The design system** is published as the "Design System" artifact,
  <https://claude.ai/artifact/G8CCtAbZ8w717uQ3R5itCc>: the brand book, voice, visual foundations, marks and component previews for
  `mzizi` and the `bundu` ecosystem. Its source of truth is `design-system/` in
  `mzizi-dev/mzizi-registry` (landing with registry PR #418). That folder's `PUBLISHING.md`
  says the artifact is built from the folder, file for file, and is never edited on the
  artifact page, so change the design system there, not in the artifact or in this repo.
  Nothing in this repository reads it (see "Repo boundaries").
- The rest of the ecosystem, for reference. There are four API gateways, and they are separate
  services:
  - **Mzizi API**, `api.mzizi.dev`: `mzizi-dev/mzizi-api` (formerly `mzizi-api-gateway`), the free,
    public registry API. A Hono Worker in TypeScript today, it serves the registry's files bundled
    at a pinned commit, with no origin and no database.
  - **Nyuchi API (B2B)**, `api.nyuchi.com`: `nyuchi/nyuchi-api` (formerly `nyuchi/api-gateway`),
    for external customers with scoped `nyk_` keys. FastAPI on Fly today; decided: rebuilt in Rust.
  - **Mukoko API (consumer)**, `api.mukoko.com` (no DNS yet): `mukoko-dev/mukoko-api`, the
    person-facing app surfaces. Being built on Workers; decided: a switch to a Rust build.
  - **Nyuchi Servers API (internal)**, `api.nyuchiservers.com`: `nyuchi/nyuchi-servers-api`
    (formerly `nyuchi/data-gateway`). Internal only, and not built yet.

  `mcp.mzizi.dev` is `agent-tools` (`mzizi-mcp`). The registry holds no database; its files are
  the data layer. `app.mzizi.dev` (`mzizi-dev/mzizi-console`) keeps no database of its own today; its data comes from the public `api.mzizi.dev` and sign-in is WorkOS AuthKit. It is decided that any state the console keeps goes in Cloudflare D1 (`mzizi-dev/mzizi-console#34`).

- Security reports: GitHub private reporting first, then `security@nyuchi.com` (see
  [`SECURITY.md`](./SECURITY.md)), the same address as the console's.

## Further reading

- [`CHARTER.md`](./CHARTER.md) — thesis, phasing, non-goals, kill criterion.
- [`CONTRIBUTING.md`](./CONTRIBUTING.md) — full RFC process, the six CI gates in detail.
- [`MIGRATION.md`](./MIGRATION.md) — org history, the settings table, the work queue.
- [`design/ROADMAP.md`](./design/ROADMAP.md) — index of every plan in the ecosystem, and
  what has/hasn't been measured. Holds pointers, not work items.

## Track big work in GitHub issues

Any substantial build, migration, investigation or multi-step task gets a GitHub issue in the repo that owns it — before or as work starts — so another session, agent or person can pick it up.

- The issue holds the goal, the owner's decisions (verbatim where given), the plan, acceptance criteria, owner-only steps and links.
- Every PR references its issue (`Refs #n`; `Fixes #n` only when the merge completes it).
- Post progress, decisions and a hand-off note (what's done, what's left, branch names) as issue comments — at each merge and before a session or agent finishes.
- Work spanning repos gets a tracking issue that links the per-repo issues.
- Never put secrets, credential status or exploitable detail in issues on public repos.

## Dev skills, progress reports and the merge gate

Load the Mzizi **dev skills** before starting work: `mzizi_get_skills category=dev` on the Mzizi MCP (`mcp.mzizi.dev`), or `@nyuchi/mzizi-skills` from npm. They are `digital-hygiene` and `progress-report`.

- **Digital hygiene.** Check free disk before starting, clone only under `$TMPDIR`, share build caches, and audit, then delete, your clones once the work merges (`digital-hygiene` skill).
- **Clone isolation.** Clone only into a directory unique to you; never touch another agent's.
- **Progress reports.** All dev work runs on a 10-minute progress-report loop (`progress-report` skill): measured bars, what changed, and a final "Needs you:" line. Report ticks never release a major without the owner's go-ahead. The owner approves major releases only. Minor and patch releases (every merge to `main`, tagged from its PR title), and merges of green PRs that have passed review, are done by agents following the repo's playbook, without asking the owner (owner, 2026-11-02).
- **Merge gate.** Merge only when the work is complete, CI is green, it's verified at runtime, and `/code-review` has run with findings resolved.
