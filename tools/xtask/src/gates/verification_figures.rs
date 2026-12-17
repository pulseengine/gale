//! The verification figures README.md and AGENTS.md state, and the figures in
//! CI job names, are measured from the tree (gale#586 item 11).
//!
//! At 6d117064 the README said Verus ran on "39 modules" (the Verus target had
//! 56), that the 67 driver Kani harnesses "run in no CI workflow" (the "Kani BMC
//! (driver crates)" job ran 123), quoted a Verus "805 verified" no gate compares,
//! the job names said "39 modules" and "185 harnesses" (405 in compiled roots),
//! and AGENTS.md said "755 across 11 types" (`rivet stats`: 1170 across 24).
//! Each was typed by hand.
//!
//! # What is measured (the instrument, and its denominator)
//!
//! | figure | instrument |
//! |---|---|
//! | `verus-modules` | entries of `VERUS_SRCS` in `BUILD.bazel` other than `src/lib.rs` (the set `bazel test //:verus_test` is given); refused unless it equals the `pub mod` set of `src/lib.rs` |
//! | `wholly-external-body` | Verus modules in which every exec `fn` with a body inside `verus! { }` carries `#[verifier::external_body]` (so Verus checks no body in them) |
//! | `external-body`, `external-body in FILE`, `assume-specification` | `trusted_base::inventory` (the same count the honesty doc and the published JSON carry) |
//! | `vacuous-proof-fns` | `vacuous_lemmas::census`, the `vacuous:` entries |
//! | `rocq-files`, `rocq-proven`, `rocq-primitive`, `rocq-admitted` | top-level `proofs/*.v` that a `rocq_proof_test` in `proofs/BUILD.bazel` names (refused unless that is every `proofs/*.v`); proven = no line-initial `Admitted.`/`admit.` (`proof_completeness::count_admits`); primitive = proven minus `executor_proofs.v` |
//! | `lean-files` | `proofs/lean/*.lean` that a `lean_proof_test` in `proofs/lean/BUILD.bazel` names (refused unless that is every one) |
//! | `src-files`, `verus-strip-gate-files` | `src/**/*.rs` (trusted_base's scan), and the `FILES` list of `tools/verus-strip/tests/gate.rs` |
//! | `kani-main` | `#[kani::proof]`/`proof_for_contract` in the compiled roots of the root package and `ffi/` (`kani_coverage::scan`): the crates the "Kani BMC" job runs. An UPPER BOUND on what that job checks: reachability and `cfg` are not read |
//! | `kani-drivers`, `kani-driver-crates` | the same count, and the crate count, over the packages under `drivers/` |
//!
//! # Rules (each has a planted case in the self-test)
//!
//! * `stale-figure` -- a stated figure differs from the measurement.
//! * `anchor-missing` -- a claim in `CLAIMS` no longer occurs in its file. The
//!   claim table and the text move together, or the gate would pass by
//!   matching nothing.
//! * `unmeasured-figure` -- a number followed (within four words) by a
//!   verification noun in README.md or AGENTS.md that no claim covers. A new
//!   figure has to be measured here, or not written.
//! * `module-list` -- README.md's module tables plus its "Also in the Verus
//!   target, not tabulated:" line name exactly the Verus module set. A claim
//!   that lists the wholly-`external_body` modules names every measured one.
//! * `job-name-figure` -- a figure in a workflow job's `name:` differs from the
//!   measurement, or is not one this gate measures, and is not on the ledger.
//! * `ledger` -- an entry in `verification-figures.toml` without a reason, for
//!   a job name no workflow has, or for a job name whose figure is no longer
//!   wrong, fails: the exception has to be deleted when it stops being needed.
//!
//! # Why job names go through a ledger
//!
//! A required context is matched by branch protection by name, so renaming one
//! is an org-admin change made together with the branch-protection list. Until
//! then the disagreement is printed on every run and listed, with its reason, in
//! `verification-figures.toml`; deleting the entry makes the gate fail. The two
//! first entries ("Verus SMT (39 modules)", "Kani BMC (185 harnesses)") were
//! removed when the jobs were renamed to "Verus SMT" and "Kani BMC (root + ffi)".
//!
//! # What it cannot see
//!
//! Figures that need a tool run: the count Verus prints ("N verified"), what
//! `rivet stats` / `rivet validate` print. The texts do not state those; this
//! gate makes sure they do not start to (`unmeasured-figure`). It also does not
//! read figures in other documents (docs/, artifacts/). `unmeasured-figure` is a
//! heuristic: a number more than four words before its noun, or with a noun
//! not on `NOUNS`, or the word "one", is not seen.

use crate::gates::proof_completeness::count_admits;
use crate::gates::vacuous_lemmas::{find_body, strip_comments};
use crate::verdict::Verdict;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const NAME: &str = "verification-figures";
pub const LEDGER: &str = "verification-figures.toml";
const TEXTS: &[&str] = &["README.md", "AGENTS.md"];
const STRIP_GATE: &str = "tools/verus-strip/tests/gate.rs";

/// The figures this gate measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fig {
    VerusModules,
    WhollyExternalBody,
    ExternalBody,
    /// `external_body` in one file (`src/poll.rs`).
    ExternalBodyIn(&'static str),
    AssumeSpec,
    Vacuous,
    RocqFiles,
    RocqProven,
    RocqPrimitive,
    RocqAdmitted,
    LeanFiles,
    KaniMain,
    KaniDrivers,
    KaniDriverCrates,
    SrcFiles,
    StripGateFiles,
}

impl Fig {
    fn key(self) -> String {
        match self {
            Fig::VerusModules => "verus-modules".into(),
            Fig::WhollyExternalBody => "wholly-external-body".into(),
            Fig::ExternalBody => "external-body".into(),
            Fig::ExternalBodyIn(f) => format!("external-body in {f}"),
            Fig::AssumeSpec => "assume-specification".into(),
            Fig::Vacuous => "vacuous-proof-fns".into(),
            Fig::RocqFiles => "rocq-files".into(),
            Fig::RocqProven => "rocq-proven".into(),
            Fig::RocqPrimitive => "rocq-primitive".into(),
            Fig::RocqAdmitted => "rocq-admitted".into(),
            Fig::LeanFiles => "lean-files".into(),
            Fig::KaniMain => "kani-main".into(),
            Fig::KaniDrivers => "kani-drivers".into(),
            Fig::KaniDriverCrates => "kani-driver-crates".into(),
            Fig::SrcFiles => "src-files".into(),
            Fig::StripGateFiles => "verus-strip-gate-files".into(),
        }
    }
}

/// A stated figure: the literal text around it, with `{N}` where each number
/// stands (in order, one `Fig` per `{N}`). A number may be digits or a word
/// (`five`).
pub struct Claim {
    pub file: &'static str,
    pub template: &'static str,
    pub figs: &'static [Fig],
}

const fn c(file: &'static str, template: &'static str, figs: &'static [Fig]) -> Claim {
    Claim { file, template, figs }
}

const R: &str = "README.md";
const POLL: &str = "src/poll.rs";
const SCHED: &str = "src/sched.rs";

/// Every figure README.md states. Editing a figure's sentence means editing
/// its line here (`anchor-missing` fails otherwise). AGENTS.md states none.
pub const CLAIMS: &[Claim] = &[
    c(R, "Verus (SMT/Z3) contracts on {N} modules", &[Fig::VerusModules]),
    c(R, "{N} fully proven Rocq files", &[Fig::RocqProven]),
    c(R, "Verus SMT on {N} modules", &[Fig::VerusModules]),
    c(R, "{N} named `external_body` trust units", &[Fig::ExternalBody]),
    c(R, "{N} modules -- ipc, net_buf, pm, mmu,\n> usage -- are wholly `external_body`", &[Fig::WhollyExternalBody]),
    c(R, "{N} Rocq abstract-model invariant proofs", &[Fig::RocqProven]),
    c(R, "{N} Rust modules in the Verus target", &[Fig::VerusModules]),
    c(R, "{N} modules (ipc, net_buf, pm, mmu, usage) are wholly `external_body`", &[Fig::WhollyExternalBody]),
    c(R, "That count includes {N} vacuous proof fns", &[Fig::Vacuous]),
    c(R, "Trusted-base inventory ({N} `#[verifier::external_body]`", &[Fig::ExternalBody]),
    c(R, "shims + {N} `assume_specification` calls)", &[Fig::AssumeSpec]),
    c(R, "Partial: {N} array helpers are `external_body`", &[Fig::ExternalBodyIn(POLL)]),
    c(R, "Partial: {N} functions are `external_body` (`RunQueue::add`", &[Fig::ExternalBodyIn(SCHED)]),
    c(R, "Verus-annotated Rust ({N} modules,", &[Fig::VerusModules]),
    c(R, "Verus verification ({N} modules, SMT/Z3; {N} wholly external_body)", &[Fig::VerusModules, Fig::WhollyExternalBody]),
    c(R, "Rocq proofs ({N} primitive files)", &[Fig::RocqPrimitive]),
    c(R, "Lean 4 proofs ({N} files)", &[Fig::LeanFiles]),
    c(R, "checks the contracts on {N} modules", &[Fig::VerusModules]),
    c(R, "That count includes {N} vacuous proof fns, and {N} functions are `external_body`", &[Fig::Vacuous, Fig::ExternalBody]),
    c(R, "**Rocq:** {N} files under `proofs/`", &[Fig::RocqFiles]),
    c(R, "; {N} of them with no `Admitted.`: {N} over Z-valued math", &[Fig::RocqProven, Fig::RocqPrimitive]),
    c(R, "The other {N} (poll, sched, thread_lifecycle)", &[Fig::RocqAdmitted]),
    c(R, "**Lean 4:** {N} files, each a `lean_proof_test`", &[Fig::LeanFiles]),
    c(R, "up to {N} harnesses in the root package and `ffi/`", &[Fig::KaniMain]),
    c(R, "the {N} harnesses in the {N} crates under `drivers/`", &[Fig::KaniDrivers, Fig::KaniDriverCrates]),
    c(R, "its file list covers {N} of the {N} src/ files", &[Fig::StripGateFiles, Fig::SrcFiles]),
];

/// Job-name figures the gate knows how to measure: (text around `{N}`, figure).
pub const JOB_CLAIMS: &[(&str, Fig)] = &[
    ("Verus SMT ({N} modules)", Fig::VerusModules),
    ("Kani BMC ({N} harnesses)", Fig::KaniMain),
];

/// Nouns that make a number a verification figure when one follows it within
/// four words. Tool names are not on it ("three engines -- Verus, Rocq, Lean"
/// names the tracks; it counts nothing that changes).
const NOUNS: &[&str] = &[
    "module", "modules", "harness", "harnesses", "artifact", "artifacts", "verified", "proof", "proofs",
    "theorem", "theorems", "lemma", "lemmas", "fn", "fns", "function", "functions", "helpers",
    "external_body", "assume_specification", "admitted", "sorry", "file", "files", "error", "errors",
    "warning", "warnings", "gap", "gaps", "orphan", "orphans", "obligations", "contracts", "vacuous", "types",
];

/// A number right after one of these words is a name or a quantifier, not a
/// count: "Lean 4", "Phase 2", "step 4", "any two artifacts".
const NOT_A_COUNT_AFTER: &[&str] = &["lean", "phase", "step", "item", "bet", "round", "any", "between", "v", "kani"];

/// "one" is left out: as a pronoun ("when one differs") it is far more common than as a count.
const NUMBER_WORDS: &[(&str, usize)] = &[
    ("zero", 0), ("two", 2), ("three", 3), ("four", 4), ("five", 5), ("six", 6),
    ("seven", 7), ("eight", 8), ("nine", 9), ("ten", 10), ("eleven", 11), ("twelve", 12),
];

#[derive(Debug, Default, Clone)]
pub struct Measured {
    pub figs: BTreeMap<Fig, usize>,
    pub wholly: BTreeSet<String>,
    /// The Verus module set.
    pub modules: BTreeSet<String>,
    /// `external_body` per file (trusted_base::inventory).
    pub external_body_by_file: BTreeMap<String, usize>,
}

impl Measured {
    fn get(&self, f: Fig) -> usize {
        match f {
            Fig::ExternalBodyIn(file) => self.external_body_by_file.get(file).copied().unwrap_or(0),
            _ => self.figs.get(&f).copied().unwrap_or(0),
        }
    }
}

// ---------------------------------------------------------------- measuring

/// The quoted entries of `NAME = [ ... ]` in a Starlark file.
fn starlark_list(text: &str, name: &str) -> Result<Vec<String>, String> {
    let head = format!("{name} = [");
    let at = text.find(&head).ok_or(format!("no `{head}` list"))?;
    let rest = &text[at + head.len()..];
    let end = rest.find(']').ok_or(format!("`{head}` is not closed"))?;
    Ok(rest[..end]
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim().trim_end_matches(',').trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.trim_matches('"').to_string())
        .collect())
}

/// `srcs` of every `KIND(` rule in a BUILD file.
fn rule_srcs(build: &str, kind: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let head = format!("{kind}(");
    let mut from = 0;
    while let Some(i) = build[from..].find(&head) {
        let at = from + i;
        from = at + head.len();
        // `load(..., "rocq_proof_test")` mentions the kind quoted; a rule is line-initial.
        if at > 0 && build.as_bytes()[at - 1] != b'\n' {
            continue;
        }
        let body = &build[from..];
        let end = body.find("\n)").unwrap_or(body.len());
        if let Some(s) = body[..end].find("srcs = [") {
            let r = &body[s + 8..end];
            let e = r.find(']').unwrap_or(r.len());
            for x in r[..e].split(',') {
                let x = x.trim().trim_matches('"');
                if !x.is_empty() {
                    out.insert(x.to_string());
                }
            }
        }
    }
    out
}

/// How many `"..."` strings a Rust `HEAD ... ];` array holds.
fn rust_str_array(text: &str, head: &str) -> Option<usize> {
    let at = text.find(head)? + head.len();
    let end = text[at..].find("];")?;
    let body = strip_comments(&text[at..at + end]);
    Some(body.matches('"').count() / 2)
}

/// `pub mod x;` in lib.rs.
fn lib_mods(lib: &str) -> BTreeSet<String> {
    strip_comments(lib)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pub mod ").and_then(|r| r.strip_suffix(';')))
        .map(|m| m.trim().to_string())
        .collect()
}

/// The byte ranges inside `verus! { ... }` in comment-stripped text.
fn verus_spans(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = s[from..].find("verus!") {
        let at = from + i + "verus!".len();
        let Some(o) = s[at..].find('{').map(|o| at + o) else { break };
        let mut depth = 0i32;
        let mut j = o;
        while j < b.len() {
            match b[j] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        out.push((o + 1, j));
        from = j.max(at);
    }
    out
}

/// (exec fns with a body inside `verus!`, of those `external_body`).
pub fn exec_fns(src: &str) -> (usize, usize) {
    let s = strip_comments(src);
    let b = s.as_bytes();
    let (mut exec, mut eb) = (0, 0);
    for (lo, hi) in verus_spans(&s) {
        let mut from = lo;
        while let Some(i) = s[from..hi].find("fn ") {
            let at = from + i;
            from = at + 3;
            if at > 0 && !(b[at - 1] as char).is_whitespace() {
                continue;
            }
            let name_end = at + 3 + s[at + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').count();
            if name_end == at + 3 {
                continue;
            }
            let lead_from = s[..at].rfind(['}', ';', '{']).map(|i| i + 1).unwrap_or(0);
            let lead = &s[lead_from..at];
            let words: Vec<&str> = lead.split_whitespace().collect();
            if words.iter().any(|w| *w == "spec" || *w == "proof") {
                continue;
            }
            let Some(body) = find_body(b, name_end) else { continue };
            exec += 1;
            if lead.chars().filter(|c| !c.is_whitespace()).collect::<String>().contains("verifier::external_body")
                || lead.contains("verifier(external_body)")
            {
                eb += 1;
            }
            // skip the body
            let mut depth = 0i32;
            let mut j = body;
            while j < hi {
                match b[j] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            from = j.max(from);
        }
    }
    (exec, eb)
}

/// None when equal, else what only each side has.
fn differ(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Option<String> {
    (a != b).then(|| {
        let x: Vec<_> = a.difference(b).collect();
        let y: Vec<_> = b.difference(a).collect();
        format!("only the first: {x:?}; only the second: {y:?}")
    })
}

/// The `*.EXT` files directly in `dir` are exactly the ones a `KIND` names: the
/// README counts proof files AND says each is a test, so both must hold.
fn same_files(repo: &Path, dir: &str, ext: &str, named: &BTreeSet<String>, kind: &str) -> Result<(), String> {
    let on_disk: BTreeSet<String> = std::fs::read_dir(repo.join(dir))
        .map_err(|e| format!("cannot read {dir}: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some(ext))
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    match differ(&on_disk, named) {
        Some(d) => Err(format!("{dir}: the *.{ext} files and the {kind} targets differ ({d}) -- the file count is ambiguous")),
        None => Ok(()),
    }
}

pub fn measure(repo: &Path) -> Result<Measured, String> {
    let read = |p: &str| std::fs::read_to_string(repo.join(p)).map_err(|e| format!("cannot read {p}: {e}"));
    let mut m = Measured::default();

    // Verus modules.
    let srcs = starlark_list(&read("BUILD.bazel")?, "VERUS_SRCS").map_err(|e| format!("BUILD.bazel: {e}"))?;
    let verus: BTreeSet<String> = srcs
        .iter()
        .filter(|s| *s != "src/lib.rs")
        .map(|s| s.trim_start_matches("src/").trim_end_matches(".rs").to_string())
        .collect();
    let mods = lib_mods(&read("src/lib.rs")?);
    if verus.is_empty() {
        return Err("VERUS_SRCS names no module -- an empty scan is not a count".into());
    }
    if let Some(d) = differ(&verus, &mods) {
        return Err(format!("VERUS_SRCS and the `pub mod`s of src/lib.rs differ ({d}) -- the module count is ambiguous"));
    }
    m.figs.insert(Fig::VerusModules, verus.len());
    m.modules = verus.clone();
    for v in &verus {
        let (exec, eb) = exec_fns(&read(&format!("src/{v}.rs"))?);
        if exec > 0 && exec == eb {
            m.wholly.insert(v.clone());
        }
    }
    m.figs.insert(Fig::WhollyExternalBody, m.wholly.len());

    let inv = crate::gates::trusted_base::inventory(repo)?;
    m.figs.insert(Fig::ExternalBody, inv.external_body.values().sum());
    m.figs.insert(Fig::AssumeSpec, inv.assume_specification.values().sum());
    m.external_body_by_file = inv.external_body.clone();
    m.figs.insert(Fig::SrcFiles, inv.rust_files);

    let census = crate::gates::vacuous_lemmas::census(repo)?;
    m.figs.insert(Fig::Vacuous, census.iter().filter(|k| k.starts_with("vacuous:")).count());

    // Rocq.
    let rocq_tests = rule_srcs(&read("proofs/BUILD.bazel")?, "rocq_proof_test");
    same_files(repo, "proofs", "v", &rocq_tests, "rocq_proof_test")?;
    let (mut files, mut proven, mut admitted, mut executor) = (0, 0, 0, false);
    for f in &rocq_tests {
        let t = read(&format!("proofs/{f}"))?;
        files += 1;
        if count_admits(&t) == 0 {
            proven += 1;
            executor |= f == "executor_proofs.v";
        } else {
            admitted += 1;
        }
    }
    if files == 0 {
        return Err("proofs/BUILD.bazel names no rocq_proof_test -- an empty scan is not a count".into());
    }
    m.figs.insert(Fig::RocqFiles, files);
    m.figs.insert(Fig::RocqProven, proven);
    m.figs.insert(Fig::RocqAdmitted, admitted);
    m.figs.insert(Fig::RocqPrimitive, proven - usize::from(executor));

    let lean = rule_srcs(&read("proofs/lean/BUILD.bazel")?, "lean_proof_test");
    same_files(repo, "proofs/lean", "lean", &lean, "lean_proof_test")?;
    for f in &lean {
        read(&format!("proofs/lean/{f}"))?;
    }
    m.figs.insert(Fig::LeanFiles, lean.len());

    // Kani.
    let (crates, _) = crate::gates::kani_coverage::scan(repo)?;
    let main: usize = crates.iter().filter(|(k, _)| k.is_empty() || *k == "ffi").map(|(_, c)| c.compiled).sum();
    let drivers: Vec<_> = crates.iter().filter(|(k, _)| k.starts_with("drivers/")).collect();
    if main == 0 || drivers.is_empty() {
        return Err("found no Kani harness at the root, in ffi/ or under drivers/ -- an empty scan is not a count".into());
    }
    m.figs.insert(Fig::KaniMain, main);
    m.figs.insert(Fig::KaniDrivers, drivers.iter().map(|(_, c)| c.compiled).sum());
    m.figs.insert(Fig::KaniDriverCrates, drivers.len());

    // The verus-strip gate's file list (tools/verus-strip/tests/gate.rs `FILES`).
    let gate = read(STRIP_GATE)?;
    let files = rust_str_array(&gate, "const FILES: &[&str] = &[").ok_or(format!("{STRIP_GATE}: no `const FILES` list"))?;
    m.figs.insert(Fig::StripGateFiles, files);
    Ok(m)
}

// ---------------------------------------------------------------- reading the texts

fn number_at(s: &str) -> Option<(usize, usize)> {
    let d: String = s.chars().take_while(char::is_ascii_digit).collect();
    if !d.is_empty() {
        return d.parse().ok().map(|n| (n, d.len()));
    }
    let w: String = s.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let lw = w.to_ascii_lowercase();
    NUMBER_WORDS.iter().find(|(x, _)| *x == lw).map(|(_, n)| (*n, w.len()))
}

/// One match of a template: (start, end, numbers in order).
fn matches(text: &str, template: &str) -> Vec<(usize, usize, Vec<usize>)> {
    // Split on the placeholders.
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = template;
    loop {
        let n = rest.find("{N}");
        let m = rest.find("{M}");
        let p = match (n, m) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match p {
            Some(p) => {
                parts.push(&rest[..p]);
                rest = &rest[p + 3..];
            }
            None => {
                parts.push(rest);
                break;
            }
        }
    }
    let mut out = Vec::new();
    let mut from = 0;
    while from <= text.len() {
        let Some(i) = text[from..].find(parts[0]) else { break };
        let start = from + i;
        let mut pos = start + parts[0].len();
        let mut nums = Vec::new();
        let mut ok = true;
        for lit in &parts[1..] {
            // a number starts at a word boundary: "56" must not also match as "6"
            if text[..pos].ends_with(|c: char| c.is_ascii_alphanumeric()) {
                ok = false;
                break;
            }
            match number_at(&text[pos..]) {
                Some((n, len)) => {
                    nums.push(n);
                    pos += len;
                }
                None => {
                    ok = false;
                    break;
                }
            }
            if !text[pos..].starts_with(lit) {
                ok = false;
                break;
            }
            pos += lit.len();
        }
        if ok && !nums.is_empty() {
            out.push((start, pos, nums));
        }
        from = start + parts[0].len().max(1);
        while from < text.len() && !text.is_char_boundary(from) {
            from += 1;
        }
    }
    out
}

/// Every number-then-noun figure in `text`: (byte offset, the number's text, line).
pub fn figures(text: &str) -> Vec<(usize, String, usize)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let prev = if i == 0 { b' ' } else { b[i - 1] };
        let word_start = !(prev.is_ascii_alphanumeric() || b"._-/#$:".contains(&prev));
        if !word_start || !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let Some((_, len)) = number_at(&text[i..]) else {
            i += 1;
            continue;
        };
        let after = b.get(i + len).copied().unwrap_or(b' ');
        // version strings, ranges, identifiers, percentages, list labels `(2)`: not a count
        let is_word_number = !b[i].is_ascii_digit();
        let label = prev == b'(' && after == b')';
        let prev_word = text[..i]
            .split_whitespace()
            .next_back()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase())
            .unwrap_or_default();
        if after.is_ascii_alphanumeric()
            || after == b'_'
            || after == b'%'
            || (after == b'.' && b.get(i + len + 1).is_some_and(u8::is_ascii_digit))
            || (after == b'-' && !is_word_number)
            || label
            || NOT_A_COUNT_AFTER.contains(&prev_word.as_str())
        {
            i += len;
            continue;
        }
        let tail: Vec<String> = text[i + len..]
            .split_whitespace()
            .take(4)
            .map(|w| w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_')).to_ascii_lowercase())
            .collect();
        if tail.iter().any(|w| NOUNS.contains(&w.as_str())) {
            let line = text[..i].matches('\n').count() + 1;
            out.push((i, text[i..i + len].to_string(), line));
        }
        i += len;
    }
    out
}

/// Is `name` a whole word in `text`?
fn has_word(text: &str, name: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(is_ident) && !text[i + name.len()..].chars().next().is_some_and(is_ident)
    })
}

/// Check one text against the claims for it.
pub fn check_text(file: &str, text: &str, claims: &[Claim], m: &Measured) -> Vec<String> {
    let mut fails = Vec::new();
    let mut covered: Vec<(usize, usize)> = Vec::new();
    for cl in claims.iter().filter(|c| c.file == file) {
        let keys: Vec<String> = cl.figs.iter().map(|f| f.key()).collect();
        let hits = matches(text, cl.template);
        if hits.is_empty() {
            fails.push(format!(
                "anchor-missing: {file} no longer says `{}` ({}) -- edit CLAIMS in verification_figures.rs with the text",
                cl.template.replace('\n', "\\n"),
                keys.join(", ")
            ));
        }
        for (s, e, nums) in hits {
            covered.push((s, e));
            let line = text[..s].matches('\n').count() + 1;
            let said = text[s..e].replace('\n', " ");
            if nums.len() != cl.figs.len() {
                fails.push(format!("stale-figure: {file}:{line}: `{said}` has {} number(s), the claim measures {}", nums.len(), cl.figs.len()));
                continue;
            }
            for (n, f) in nums.iter().zip(cl.figs) {
                let want = m.get(*f);
                if *n != want {
                    fails.push(format!("stale-figure: {file}:{line}: `{said}` states {n}, the tree has {want} ({})", f.key()));
                }
                // a figure that names its members names the measured ones
                if *f == Fig::WhollyExternalBody {
                    let span = &text[s..e];
                    if let Some(miss) = m.wholly.iter().find(|w| !has_word(span, w)) {
                        if m.wholly.iter().any(|w| has_word(span, w)) {
                            fails.push(format!("stale-figure: {file}:{line}: `{said}` does not name `{miss}`, which is wholly external_body"));
                        }
                    }
                }
            }
        }
    }
    for (at, num, line) in figures(text) {
        if !covered.iter().any(|(s, e)| *s <= at && at < *e) {
            let ctx: String = text[at..].chars().take(60).collect::<String>().replace('\n', " ");
            fails.push(format!(
                "unmeasured-figure: {file}:{line}: `{num}` in `{ctx}` -- no claim measures it; measure it here (CLAIMS) or do not state it"
            ));
        }
    }
    fails
}

/// The module names README.md's `## Modules` section lists: the first cell of
/// each table row, and the backticked names on the "Also in the Verus target"
/// line. `module-list` fails unless they are exactly the Verus module set.
pub fn listed_modules(text: &str) -> Result<BTreeSet<String>, String> {
    let s = text.find("\n## Modules").ok_or("README.md has no `## Modules` section")?;
    let rest = &text[s + 1..];
    let e = rest[3..].find("\n## ").map_or(rest.len(), |e| e + 3);
    let sec = &rest[..e];
    let mut out = BTreeSet::new();
    let mut also = false;
    for l in sec.lines() {
        if let Some(r) = l.strip_prefix("| ") {
            let cell = r.split('|').next().unwrap_or("").trim();
            let name = cell.split_whitespace().next().unwrap_or("").trim_matches('`');
            if !name.is_empty() && name != "Module" && !name.starts_with('-') {
                out.insert(name.to_string());
            }
        } else if let Some(r) = l.strip_prefix("Also in the Verus target, not tabulated:") {
            also = true;
            for n in r.split(',') {
                let n = n.trim().trim_end_matches('.').trim_matches('`');
                if !n.is_empty() {
                    out.insert(n.to_string());
                }
            }
        }
    }
    if !also {
        return Err("README.md's `## Modules` has no \"Also in the Verus target, not tabulated:\" line".into());
    }
    Ok(out)
}

pub fn check_module_list(text: &str, m: &Measured) -> Vec<String> {
    match listed_modules(text) {
        Err(e) => vec![format!("module-list: {e}")],
        Ok(listed) => {
            let mut f = Vec::new();
            for x in listed.difference(&m.modules) {
                f.push(format!("module-list: README.md lists `{x}`, which is not in the Verus target"));
            }
            for x in m.modules.difference(&listed) {
                f.push(format!("module-list: README.md does not list `{x}`, which is in the Verus target"));
            }
            f
        }
    }
}

// ---------------------------------------------------------------- job names

/// (workflow, job id, name) for every job with a `name:`.
pub fn job_names(file: &str, text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut in_jobs = false;
    let mut job = String::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let t = line.trim();
        if indent == 0 {
            in_jobs = t == "jobs:";
            continue;
        }
        if !in_jobs {
            continue;
        }
        if indent == 2 && t.ends_with(':') {
            job = t.trim_end_matches(':').to_string();
        } else if indent == 4 {
            if let Some(v) = t.strip_prefix("name:") {
                let v = v.trim();
                let v = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))).unwrap_or(v);
                out.push((file.to_string(), job.clone(), v.to_string()));
            }
        }
    }
    out
}

/// A job name's figure verdict: None = no figure, Some(Ok) = agrees, Some(Err) = why not.
pub fn job_figure(name: &str, m: &Measured) -> Option<Result<String, String>> {
    for (tpl, f) in JOB_CLAIMS {
        if let Some((s, e, nums)) = matches(name, tpl).into_iter().next() {
            if s == 0 && e == name.len() {
                let want = m.get(*f);
                return Some(if nums[0] == want {
                    Ok(format!("`{name}` agrees ({} = {want})", f.key()))
                } else {
                    Err(format!("`{name}` states {}, the tree has {want} ({})", nums[0], f.key()))
                });
            }
        }
    }
    let figs = figures(name);
    if figs.is_empty() {
        None
    } else {
        Some(Err(format!("`{name}` carries a figure this gate does not measure")))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Exception {
    pub job: String,
    pub reason: String,
}

/// `[[job_name]]` tables with `job = "..."` and `reason = "..."`; `#` comments.
pub fn parse_ledger(text: &str) -> Result<Vec<Exception>, String> {
    let mut out: Vec<Exception> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l == "[[job_name]]" {
            out.push(Exception { job: String::new(), reason: String::new() });
            continue;
        }
        let Some((k, v)) = l.split_once('=') else {
            return Err(format!("{LEDGER}:{}: cannot read `{l}`", i + 1));
        };
        let v = v.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .ok_or(format!("{LEDGER}:{}: `{}` must be a one-line \"string\"", i + 1, k.trim()))?;
        let Some(e) = out.last_mut() else {
            return Err(format!("{LEDGER}:{}: key outside a [[job_name]] table", i + 1));
        };
        match k.trim() {
            "job" => e.job = v.to_string(),
            "reason" => e.reason = v.to_string(),
            other => return Err(format!("{LEDGER}:{}: unknown key `{other}`", i + 1)),
        }
    }
    Ok(out)
}

/// Check job names against the measurement and the ledger: (notes, fails).
pub fn check_jobs(jobs: &[(String, String, String)], ledger: &[Exception], required: &BTreeSet<String>, m: &Measured) -> (Vec<String>, Vec<String>) {
    let (mut notes, mut fails) = (Vec::new(), Vec::new());
    let mut used = BTreeSet::new();
    for (wf, id, name) in jobs {
        let Some(v) = job_figure(name, m) else { continue };
        match v {
            Ok(n) => notes.push(format!("{wf}:{id}: {n}")),
            Err(why) => {
                let req = if required.contains(name) { " [required context: the rename is an org-admin change]" } else { "" };
                match ledger.iter().find(|e| e.job == *name) {
                    Some(e) if !e.reason.trim().is_empty() => {
                        used.insert(name.clone());
                        notes.push(format!("KNOWN DISAGREEMENT {wf}:{id}: {why}{req} -- listed in {LEDGER}: {}", e.reason));
                    }
                    Some(_) => fails.push(format!("ledger: {LEDGER} lists `{name}` with no reason -- an exception needs one")),
                    None => fails.push(format!("job-name-figure: {wf}:{id}: {why}{req}")),
                }
            }
        }
    }
    for e in ledger {
        if !used.contains(&e.job) && !e.reason.trim().is_empty() {
            if jobs.iter().any(|(_, _, n)| *n == e.job) {
                fails.push(format!("ledger: `{}` is listed in {LEDGER} but its figure is no longer wrong -- delete the entry", e.job));
            } else {
                fails.push(format!("ledger: `{}` is listed in {LEDGER} but no workflow has that job name -- delete the entry", e.job));
            }
        }
    }
    (notes, fails)
}

// ---------------------------------------------------------------- the gate

fn summary(m: &Measured) -> String {
    let parts: Vec<String> = m.figs.iter().map(|(f, n)| format!("{}={n}", f.key())).collect();
    format!("measured: {} (wholly external_body: {})", parts.join(", "), m.wholly.iter().cloned().collect::<Vec<_>>().join(", "))
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    let m = match measure(repo) {
        Ok(m) => m,
        Err(e) => return Verdict::Refused(e),
    };
    let mut fails = Vec::new();
    for f in TEXTS {
        match std::fs::read_to_string(repo.join(f)) {
            Ok(t) => {
                fails.extend(check_text(f, &t, CLAIMS, &m));
                if *f == R {
                    fails.extend(check_module_list(&t, &m));
                }
            }
            Err(e) => return Verdict::Refused(format!("cannot read {f}: {e}")),
        }
    }
    let wfdir = repo.join(".github/workflows");
    let mut names: Vec<_> = match std::fs::read_dir(&wfdir) {
        Ok(rd) => rd.flatten().map(|e| e.path()).filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("yml" | "yaml"))).collect(),
        Err(e) => return Verdict::Refused(format!("cannot read .github/workflows: {e}")),
    };
    names.sort();
    let mut jobs = Vec::new();
    for p in names {
        let t = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) => return Verdict::Refused(format!("cannot read {}: {e}", p.display())),
        };
        jobs.extend(job_names(&p.file_name().unwrap_or_default().to_string_lossy(), &t));
    }
    if jobs.is_empty() {
        return Verdict::Refused("read no job name in .github/workflows -- an empty scan is not agreement".into());
    }
    let ledger = match std::fs::read_to_string(repo.join(LEDGER)) {
        Ok(t) => match parse_ledger(&t) {
            Ok(l) => l,
            Err(e) => return Verdict::Fail(vec![format!("ledger: {e}")]),
        },
        Err(_) => Vec::new(),
    };
    let required: BTreeSet<String> = std::fs::read_to_string(repo.join(".github/required-contexts.txt"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let (notes, jfails) = check_jobs(&jobs, &ledger, &required, &m);
    fails.extend(jfails);
    let mut lines = vec![summary(&m), format!("{} claim(s) over {}; {} job name(s) read", CLAIMS.len(), TEXTS.join(", "), jobs.len())];
    lines.extend(notes);
    if fails.is_empty() {
        Verdict::Pass(lines)
    } else {
        lines.extend(fails);
        Verdict::Fail(lines)
    }
}

// rivet: verifies VER-HONESTY-FIGURES-001
/// Every rule, with a planted input that must make it fail.
pub fn self_test(_repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        if !got {
            broken = true;
        }
    };

    let mut m = Measured::default();
    m.figs.insert(Fig::VerusModules, 56);
    m.figs.insert(Fig::KaniMain, 405);
    m.figs.insert(Fig::KaniDrivers, 120);
    m.figs.insert(Fig::KaniDriverCrates, 16);
    m.figs.insert(Fig::Vacuous, 72);

    m.figs.insert(Fig::WhollyExternalBody, 2);
    m.wholly = ["ipc".to_string(), "pm".to_string()].into();
    m.modules = ["ipc".to_string(), "pm".to_string(), "sem".to_string(), "stack".to_string()].into();
    m.external_body_by_file.insert("src/poll.rs".into(), 2);

    const T: &[Claim] = &[
        c("R", "Verus on {N} modules", &[Fig::VerusModules]),
        c("R", "the {N} harnesses in the {N} crates under `drivers/`", &[Fig::KaniDrivers, Fig::KaniDriverCrates]),
        c("R", "{N} modules (ipc, pm) are wholly", &[Fig::WhollyExternalBody]),
        c("R", "Partial: {N} array helpers", &[Fig::ExternalBodyIn("src/poll.rs")]),
    ];
    let good = "Verus on 56 modules.\nAnd the 120 harnesses in the 16 crates under `drivers/` run.\n2 modules (ipc, pm) are wholly trusted. Partial: 2 array helpers.\nRust 1.100.0, SC1-SC3, gale#509, M01-M11, Lean 4 proofs, **(2)** the artifact, any two artifacts.\n";
    ck("a text whose figures equal the tree passes", check_text("R", good, T, &m).is_empty());

    // stale-figure
    let stale = good.replace("56 modules", "39 modules");
    let f = check_text("R", &stale, T, &m);
    ck("stale-figure: 39 modules against 56 fails", stale != good && f.iter().any(|l| l.starts_with("stale-figure")));
    let stale2 = good.replace("16 crates", "15 crates");
    ck(
        "stale-figure: the second number of a claim is checked too",
        check_text("R", &stale2, T, &m).iter().any(|l| l.starts_with("stale-figure") && l.contains("kani-driver-crates")),
    );
    let word = good.replace("56 modules", "five modules");
    ck("stale-figure: a spelled number is read", check_text("R", &word, T, &m).iter().any(|l| l.contains("states 5,")));

    // anchor-missing
    let gone = good.replace("Verus on 56 modules.", "Verus runs.");
    ck("anchor-missing: a claim the text dropped fails", check_text("R", &gone, T, &m).iter().any(|l| l.starts_with("anchor-missing")));

    // unmeasured-figure
    let extra = format!("{good}Verus reports 805 verified.\n");
    ck(
        "unmeasured-figure: `805 verified` that no claim measures fails",
        check_text("R", &extra, T, &m).iter().any(|l| l.starts_with("unmeasured-figure") && l.contains("`805`")),
    );
    let art = format!("{good}- Artifacts: 755 across 11 types\n");
    let fa = check_text("R", &art, T, &m);
    ck("unmeasured-figure: `755 across 11 types` fails, both numbers", fa.iter().filter(|l| l.starts_with("unmeasured-figure")).count() == 2);
    let drv = format!("{good}The 67 harnesses under drivers/ run in no CI workflow.\n");
    ck("unmeasured-figure: `67 harnesses` fails", check_text("R", &drv, T, &m).iter().any(|l| l.contains("`67`")));
    let poll = good.replace("Partial: 2 array", "Partial: two array");
    ck("stale-figure: a per-file external_body count is checked (two = 2 passes)", check_text("R", &poll, T, &m).is_empty());
    let poll3 = good.replace("Partial: 2 array", "Partial: 3 array");
    ck("stale-figure: a per-file external_body count off by one fails", check_text("R", &poll3, T, &m).iter().any(|l| l.contains("external-body in src/poll.rs")));
    let mut m3 = m.clone();
    m3.wholly.insert("usage".into());
    m3.figs.insert(Fig::WhollyExternalBody, 3);
    let three = good.replace("2 modules (ipc, pm)", "3 modules (ipc, pm)");
    ck("stale-figure: a member list missing a measured member fails", check_text("R", &three, T, &m3).iter().any(|l| l.contains("does not name `usage`")));
    ck("unmeasured-figure: `three helpers` (a spelled count) fails", check_text("R", &format!("{good}and three helpers are trusted\n"), T, &m).iter().any(|l| l.contains("`three`")));
    // module-list
    let ml = "# x\n\n## Modules\n\n| Module | Src |\n|---|---|\n| sem | a |\n| stack (k_stack) | b |\n\nAlso in the Verus target, not tabulated: `ipc`, `pm`.\n\n## Architecture\n| zzz | not a module row |\n";
    ck("module-list: tables plus the not-tabulated line equal to the Verus set pass", check_module_list(ml, &m).is_empty());
    let ml_missing = ml.replace(", `pm`", "");
    ck("module-list: a Verus module listed nowhere fails", check_module_list(&ml_missing, &m).iter().any(|l| l.contains("does not list `pm`")));
    let ml_extra = ml.replace("| sem | a |", "| sem | a |\n| heapx | c |");
    ck("module-list: a row naming no Verus module fails", check_module_list(&ml_extra, &m).iter().any(|l| l.contains("lists `heapx`")));
    let ml_noalso = ml.replace("Also in the Verus target", "Also");
    ck("module-list: dropping the not-tabulated line fails", !check_module_list(&ml_noalso, &m).is_empty());
    ck("not a figure: versions, ranges, issue numbers, identifiers", figures("Rust 1.100.0, SC1-SC3, gale#509, P01-P10 modules, x86-64, M33 kani").is_empty());

    // job names
    let wf = "on: push\njobs:\n  verus:\n    name: Verus SMT (39 modules)\n    runs-on: x\n  kani:\n    name: \"Kani BMC (405 harnesses)\"\n  other:\n    name: Rocq Proofs\n";
    let jobs = job_names("fv.yml", wf);
    ck("job names are read (quoted and bare)", jobs.len() == 3 && jobs[1].2 == "Kani BMC (405 harnesses)");
    let req: BTreeSet<String> = ["Verus SMT (39 modules)".to_string()].into();
    let (_, jf) = check_jobs(&jobs, &[], &req, &m);
    ck(
        "job-name-figure: a stale job-name figure with no ledger entry fails, marked required",
        jf.len() == 1 && jf[0].starts_with("job-name-figure") && jf[0].contains("required context"),
    );
    let led = parse_ledger("# why\n[[job_name]]\njob = \"Verus SMT (39 modules)\"\nreason = \"required context; owner renames\"\n").unwrap_or_default();
    let (notes, jf) = check_jobs(&jobs, &led, &req, &m);
    ck("a listed disagreement with a reason passes and is printed", jf.is_empty() && notes.iter().any(|n| n.starts_with("KNOWN DISAGREEMENT")));
    let noreason = parse_ledger("[[job_name]]\njob = \"Verus SMT (39 modules)\"\nreason = \"\"\n").unwrap_or_default();
    ck("ledger: an entry with its reason removed bites", check_jobs(&jobs, &noreason, &req, &m).1.iter().any(|l| l.contains("no reason")));
    let mut m39 = m.clone();
    m39.figs.insert(Fig::VerusModules, 39);
    ck("ledger: an entry for a name the tree now agrees with fails (delete it)", check_jobs(&jobs, &led, &req, &m39).1.iter().any(|l| l.contains("no longer wrong")));
    let renamed = job_names("fv.yml", &wf.replace("Verus SMT (39 modules)", "Verus SMT"));
    let (_, rf) = check_jobs(&renamed, &led, &req, &m);
    ck("ledger: an entry for a job name no workflow has fails", rf.iter().any(|l| l.contains("no workflow has")));
    let unknown = job_names("x.yml", "jobs:\n  a:\n    name: Lean (8 proofs)\n");
    ck("job-name-figure: a figure the gate cannot measure fails", check_jobs(&unknown, &[], &req, &m).1.len() == 1);
    ck("ledger: an unknown key is an error", parse_ledger("[[job_name]]\njob = \"a\"\nwhy = \"b\"\n").is_err());

    // measuring
    let v = "use x;\nverus! {\n#[verifier::external_body]\npub fn a() {}\npub open spec fn s() -> bool { true }\nproof fn p() {}\n#[verifier::external_body]\nfn b(x: u8) -> u8 { x }\n}\n#[cfg(kani)]\nmod h { fn harness() {} }\n";
    ck("exec fns in verus!: spec/proof and code outside the block not counted", exec_fns(v) == (2, 2));
    let partly = v.replace("#[verifier::external_body]\nfn b", "fn b");
    ck("a module with one checked body is not wholly external_body", exec_fns(&partly) == (2, 1));
    let build = "load(\"@r//:d.bzl\", \"rocq_proof_test\")\nrocq_proof_test(\n    name = \"a_test\",\n    srcs = [\"a.v\"],\n)\nrocq_library(\n    name = \"b\",\n    srcs = [\"b.v\"],\n)\n";
    ck("rule srcs: only the named rule kind, not the load line", rule_srcs(build, "rocq_proof_test") == ["a.v".to_string()].into());
    let bl = "X = [\n    \"src/lib.rs\",\n    \"src/a.rs\",  # note\n]\n";
    ck("VERUS_SRCS-style list read", starlark_list(bl, "X").map(|v| v.len()) == Ok(2));
    let s = |v: &[&str]| -> BTreeSet<String> { v.iter().map(|x| x.to_string()).collect() };
    ck("a Verus target and lib.rs that agree measure", differ(&s(&["a", "b"]), &s(&["b", "a"])).is_none());
    ck("a module in VERUS_SRCS but not lib.rs (or a proof file no test names) refuses", differ(&s(&["a", "b"]), &s(&["a"])).is_some_and(|d| d.contains("\"b\"")));
    ck("lib.rs pub mods read, comments not", lib_mods("pub mod a;\n// pub mod b;\n#[allow(x)]\npub mod c;\n") == ["a".to_string(), "c".to_string()].into());

    if broken {
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_test_passes() {
        let v = self_test(Path::new("."), None);
        assert!(matches!(v, Verdict::Pass(_)), "{v}");
    }
}
