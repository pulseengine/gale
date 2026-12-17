//! Every proof has evidence that its precondition can hold (owner decision
//! D-20261217-spec-cover, pilot).
//!
//! A 2026 study of a formal-spec benchmark judged about half of its specs
//! arguably wrong. One cheap way a spec is wrong: a precondition no input
//! satisfies. A `kani::assume(x > 5 && x < 3)` or a Verus `requires` that is
//! `false` makes every later assertion pass without checking anything -- the
//! proof is green and vacuous. This gate asks for a witness that the
//! precondition is satisfiable, and makes the missing ones a ratchet.
//!
//! # Two modes
//!
//! `cargo xtask check spec-cover` (static, every PR):
//!
//! * **Kani** -- each `#[kani::proof]` / `#[kani::proof_for_contract(..)]`
//!   harness in a tracked `.rs` file (outside tools/xtask) whose body has no
//!   `kani::cover!` in code (a comment or a string does not count) is
//!   UNCOVERED.
//! * **Verus** -- each fn in `src/*.rs` with a `requires` clause other than
//!   `true` is a precondition; it is WITNESSED when the same file has a
//!   `proof fn witness_<name>` (the convention: the witness constructs
//!   concrete inputs and `assert`s the clause on them, so Verus checks the
//!   clause holds somewhere).
//! * **Rocq** -- each `Theorem`/`Lemma`/`Corollary`/`Proposition`/`Fact`/
//!   `Remark` in `proofs/*.v` whose statement has an implication (`->`, not
//!   `<->`) or a hypothesis binder `(H.. : ..)` is a precondition; WITNESSED
//!   by a declaration named `witness_<name>` in the same file.
//! * **Lean** -- each `theorem`/`lemma` in `proofs/lean/*.lean` whose statement
//!   (up to `:=`) has `→`/`->` or a binder `(h.. : ..)` is a precondition;
//!   WITNESSED by a declaration named `witness_<name>` in the same file.
//!
//! The uncovered/unwitnessed count per file is held to `spec-cover.toml`
//! (sections `[kani]`, `[verus]`, `[rocq]`, `[lean]`; `"path" = N`). Rules:
//!
//! * `over-ledger` -- a file has more than its entry (a new proof without a
//!   cover or witness);
//! * `not-on-ledger` -- a file with any is not listed;
//! * `stale-ledger` -- an entry is higher than the file's count (covers were
//!   added: lower the entry, or delete it at 0). The ledger can only shrink.
//!
//! `cargo xtask check spec-cover --kani-log FILE [--kani-log FILE]...` (in the
//! Kani CI jobs, on the `tee`d output of `cargo kani`): Kani 0.68.0 exits 0
//! when a cover is UNSATISFIABLE or UNREACHABLE (measured on a planted crate,
//! 2026-12-17; no `cargo kani` flag turns it into a failure). So the log is
//! read. Lines matched, all from that run's default output format:
//!
//! * `Checking harness NAME...` -- one per harness;
//! * `Check N: NAME.cover.K` then, on the next line, `\t - Status: S` -- a
//!   cover result; S other than `SATISFIED` fails (`UNSATISFIABLE`,
//!   `UNREACHABLE`, `UNDETERMINED`);
//! * ` ** M of T cover properties satisfied[ (U unreachable)]` -- M < T fails,
//!   and the T's must sum to the cover results read (else the parser is out
//!   of step with Kani: refused);
//! * `Complete - S successfully verified harnesses, F failures, H total.` --
//!   must be present, and H must equal the `Checking harness` lines.
//!
//! A log with no harness fails (an empty log is not a pass). CBMC's own
//! `SAT checker: instance is UNSATISFIABLE` line is NOT a cover verdict (it
//! is what a passing check prints) and is not matched.
//!
//! What it cannot see is `CANNOT_SEE`, printed on every run.

use crate::gates::lex::{cfg_attr_items, lean_code, rocq_code, rocq_sentences, rust_code, token_positions};
use crate::gates::trust_ledger::{kani_contract_proofs, kani_proofs};
use crate::gates::vacuous_lemmas::{find_body, headers};
use crate::verdict::Verdict;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NAME: &str = "spec-cover";
pub const LEDGER: &str = "spec-cover.toml";

pub const CANNOT_SEE: &[&str] = &[
    "whether a SATISFIED cover covers the right thing: it proves one path reaches that point under the assumptions, not that the spec is right, complete, or the property the harness claims",
    "a `kani::cover!` in a helper the harness calls (counted as uncovered), or one that is never reached at runtime (that needs a Kani log: `--kani-log`)",
    "whether a Verus/Rocq/Lean witness states the SAME predicate as the precondition it is named for: the static mode matches names, not formulas; and it does not run Verus, Rocq or Lean (the proof jobs do)",
    "preconditions written another way: a Verus `requires` reached through a spec fn is counted once per fn, not per clause; a Rocq/Lean premise inside a definition, a `Section` hypothesis or a type class is not seen; an arrow in a Rocq/Lean statement that is a function type, not an implication, is counted",
    "an `assume` inside a Kani harness that is satisfiable only on some paths: a single SATISFIED cover at the end shows one path, not every branch",
    "harnesses produced by macros",
];

static KANI_LOGS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// `--kani-log` paths; set once by main.
pub fn set_kani_logs(p: Vec<PathBuf>) {
    let _ = KANI_LOGS.set(p);
}

// ------------------------------------------------------------------ Kani (static)

/// One harness: its name and whether its body has a `kani::cover!` in code.
#[derive(Debug, Clone, PartialEq)]
pub struct Harness {
    pub name: String,
    pub covered: bool,
}

fn is_harness_attr(content: &str) -> bool {
    let t: String = content.chars().filter(|c| !c.is_whitespace()).collect();
    if t == "kani::proof" || t.starts_with("kani::proof_for_contract(") {
        return true;
    }
    t.starts_with("cfg_attr(")
        && cfg_attr_items(&format!("#[{t}]")).iter().any(|i| i == "kani::proof" || i.starts_with("kani::proof_for_contract("))
}

/// The index just past the `]` closing the attribute that opens at `at` (`#[`).
fn attr_end(b: &[u8], at: usize) -> Option<usize> {
    let mut d = 0i32;
    for (k, &ch) in b.iter().enumerate().skip(at + 1) {
        match ch {
            b'[' => d += 1,
            b']' => {
                d -= 1;
                if d == 0 {
                    return Some(k + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn block_end(b: &[u8], open: usize) -> Option<usize> {
    let mut d = 0i32;
    for (k, &ch) in b.iter().enumerate().skip(open) {
        match ch {
            b'{' => d += 1,
            b'}' => {
                d -= 1;
                if d == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// Harnesses in one Rust file. Err when a harness attribute is not followed by
/// a fn with a body the scanner can find, or when the count disagrees with
/// trust-ledger's attribute count (the two scanners must agree).
pub fn harnesses(text: &str) -> Result<Vec<Harness>, String> {
    let code = rust_code(text);
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = code[from..].find("#[") {
        let at = from + i;
        let Some(end) = attr_end(b, at) else { break };
        from = end;
        if !is_harness_attr(&code[at + 2..end - 1]) {
            continue;
        }
        let Some(&fpos) = token_positions(&code[end..], "fn").first() else {
            return Err(format!("a harness attribute at byte {at} with no fn after it"));
        };
        let name_start = end + fpos + 2;
        let name: String = code[name_start..].trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let name_at = name_start + code[name_start..].find(&name).unwrap_or(0);
        let open = find_body(b, name_at + name.len()).ok_or(format!("harness `{name}`: no body found"))?;
        let close = block_end(b, open).ok_or(format!("harness `{name}`: unbalanced body"))?;
        let body: String = code[open..close].chars().filter(|c| !c.is_whitespace()).collect();
        out.push(Harness { name, covered: body.contains("kani::cover!(") });
    }
    let expect = kani_proofs(text) + kani_contract_proofs(text);
    if out.len() != expect {
        return Err(format!("found {} harness fn(s) but {expect} harness attribute(s) -- the scanners disagree", out.len()));
    }
    Ok(out)
}

// ------------------------------------------------------------------ witnesses

/// A precondition-bearing declaration and whether it has a witness.
#[derive(Debug, Clone, PartialEq)]
pub struct Pre {
    pub name: String,
    pub witnessed: bool,
}

/// Verus: fns with a `requires` other than `true`; witness = `proof fn witness_<name>`.
pub fn verus_pres(text: &str) -> Vec<Pre> {
    let hs = headers(text);
    let wit: BTreeSet<String> = hs.iter().filter(|h| h.is_proof).filter_map(|h| h.name.strip_prefix("witness_").map(String::from)).collect();
    hs.iter()
        .filter(|h| !h.name.starts_with("witness_"))
        .filter(|h| {
            let r = h.requires.trim().strip_prefix("requires").unwrap_or("").split_whitespace().collect::<String>();
            let r = r.trim_end_matches(',');
            !r.is_empty() && r != "true"
        })
        .map(|h| Pre { name: h.name.clone(), witnessed: wit.contains(&h.name) })
        .collect()
}

/// Does a statement have a hypothesis binder `(h.. :` / `(H.. :`?
fn hyp_binder(stmt: &str) -> bool {
    let c: Vec<char> = stmt.chars().collect();
    for i in 0..c.len() {
        if c[i] != '(' {
            continue;
        }
        let mut j = i + 1;
        while j < c.len() && c[j] == ' ' {
            j += 1;
        }
        if !matches!(c.get(j), Some('h') | Some('H')) {
            continue;
        }
        let mut k = j + 1;
        while k < c.len() && (c[k].is_alphanumeric() || c[k] == '_' || c[k] == '\'' || c[k] == ' ') {
            k += 1;
        }
        if c.get(k) == Some(&':') && c.get(k + 1) != Some(&'=') {
            return true;
        }
    }
    false
}

const ROCQ_THM: &[&str] = &["Theorem", "Lemma", "Corollary", "Proposition", "Fact", "Remark"];
const ROCQ_DECL: &[&str] = &["Theorem", "Lemma", "Corollary", "Proposition", "Fact", "Remark", "Example", "Definition", "Goal"];

fn rocq_decl(s: &str) -> Option<(&str, &str, &str)> {
    let mut s = s.trim_start_matches(|c: char| c.is_whitespace() || "-+*{}".contains(c)).trim();
    while s.starts_with("#[") {
        s = s.find(']').map_or("", |e| s[e + 1..].trim_start());
    }
    for m in ["Local ", "Global ", "Polymorphic ", "Monomorphic ", "Program "] {
        s = s.strip_prefix(m).unwrap_or(s).trim_start();
    }
    let (kw, rest) = s.split_once(char::is_whitespace)?;
    if !ROCQ_DECL.contains(&kw) {
        return None;
    }
    let rest = rest.trim_start();
    let n = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\'')).unwrap_or(rest.len());
    Some((kw, &rest[..n], &rest[n..]))
}

/// Rocq: theorems whose statement has `->` (not `<->`) or a hypothesis binder.
pub fn rocq_pres(text: &str) -> Vec<Pre> {
    let sents = rocq_sentences(&rocq_code(text));
    let decls: Vec<(&str, &str, &str)> = sents.iter().filter_map(|s| rocq_decl(s)).collect();
    let wit: BTreeSet<&str> = decls.iter().filter_map(|(_, n, _)| n.strip_prefix("witness_")).collect();
    decls
        .iter()
        .filter(|(kw, n, _)| ROCQ_THM.contains(kw) && !n.starts_with("witness_"))
        .filter(|(_, _, st)| st.replace("<->", " ").contains("->") || hyp_binder(st))
        .map(|(_, n, _)| Pre { name: n.to_string(), witnessed: wit.contains(n) })
        .collect()
}

/// Lean: `theorem`/`lemma` whose statement (to `:=`) has an arrow or a `(h.. :` binder.
pub fn lean_pres(text: &str) -> Vec<Pre> {
    let code = lean_code(text);
    let mut decls: Vec<(String, bool, String)> = Vec::new(); // (name, is_thm, statement)
    let kws = ["theorem", "lemma", "def", "example", "abbrev", "instance"];
    let mut starts: Vec<(usize, &str)> = kws.iter().flat_map(|k| token_positions(&code, k).into_iter().map(move |p| (p, *k))).collect();
    starts.sort();
    for (idx, (p, kw)) in starts.iter().enumerate() {
        let rest = &code[p + kw.len()..];
        let r = rest.trim_start();
        let n = r.find(|c: char| c.is_whitespace() || "(:{[".contains(c)).unwrap_or(r.len());
        let name = r[..n].to_string();
        let limit = starts.get(idx + 1).map_or(code.len(), |(q, _)| *q) - (p + kw.len());
        let st = &rest[..limit];
        let st = st.find(":=").map_or(st, |e| &st[..e]);
        decls.push((name, matches!(*kw, "theorem" | "lemma"), st.to_string()));
    }
    let wit: BTreeSet<String> = decls.iter().filter_map(|(n, _, _)| n.strip_prefix("witness_").map(String::from)).collect();
    decls
        .iter()
        .filter(|(n, thm, _)| *thm && !n.is_empty() && !n.starts_with("witness_"))
        .filter(|(_, _, st)| st.contains('→') || st.contains("->") || hyp_binder(st))
        .map(|(n, _, _)| Pre { name: n.clone(), witnessed: wit.contains(n) })
        .collect()
}

// ------------------------------------------------------------------ ledger

pub const TOOLS: &[&str] = &["kani", "verus", "rocq", "lean"];

/// Per tool, per file: the ledgered uncovered/unwitnessed count.
pub type Ledger = BTreeMap<String, BTreeMap<String, usize>>;

pub fn parse_ledger(text: &str) -> Result<Ledger, String> {
    let mut out: Ledger = BTreeMap::new();
    let mut cur: Option<String> = None;
    for (i, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some(s) = l.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            if !TOOLS.contains(&s) {
                return Err(format!("{LEDGER}:{}: unknown section [{s}] (one of {})", i + 1, TOOLS.join(", ")));
            }
            if out.contains_key(s) {
                return Err(format!("{LEDGER}:{}: section [{s}] twice", i + 1));
            }
            out.insert(s.to_string(), BTreeMap::new());
            cur = Some(s.to_string());
            continue;
        }
        let Some(sec) = cur.as_ref() else {
            return Err(format!("{LEDGER}:{}: entry outside a section", i + 1));
        };
        let (k, v) = l.split_once('=').ok_or(format!("{LEDGER}:{}: cannot read `{l}`", i + 1))?;
        let k = k.trim().strip_prefix('"').and_then(|x| x.strip_suffix('"')).ok_or(format!("{LEDGER}:{}: the path must be a \"string\"", i + 1))?;
        let n: usize = v.trim().parse().map_err(|_| format!("{LEDGER}:{}: `{}` is not a count", i + 1, v.trim()))?;
        let m = out.get_mut(sec).ok_or("section vanished")?;
        if m.insert(k.to_string(), n).is_some() {
            return Err(format!("{LEDGER}:{}: `{k}` twice in [{sec}]", i + 1));
        }
    }
    Ok(out)
}

/// Compare one tool's measured per-file gaps with its ledger section.
pub fn check_tool(tool: &str, gaps: &BTreeMap<String, usize>, ledger: &BTreeMap<String, usize>) -> Vec<String> {
    let mut fails = Vec::new();
    for (f, &n) in gaps.iter().filter(|(_, n)| **n > 0) {
        match ledger.get(f) {
            None => fails.push(format!("not-on-ledger: [{tool}] {f}: {n} without a {} and no entry in {LEDGER}", what(tool))),
            Some(&l) if n > l => fails.push(format!("over-ledger: [{tool}] {f}: {n} without a {}, the ledger allows {l}", what(tool))),
            _ => {}
        }
    }
    for (f, &l) in ledger {
        let n = gaps.get(f).copied().unwrap_or(0);
        if l > n {
            let fix = if n == 0 { "delete the entry".to_string() } else { format!("lower it to {n}") };
            fails.push(format!("stale-ledger: [{tool}] {f}: the ledger says {l}, the tree has {n} -- {fix}"));
        }
    }
    fails
}

fn what(tool: &str) -> &'static str {
    if tool == "kani" {
        "kani::cover!"
    } else {
        "witness"
    }
}

// ------------------------------------------------------------------ measuring

#[derive(Debug, Default)]
pub struct Census {
    /// tool -> file -> (total, gaps)
    pub by_tool: BTreeMap<String, BTreeMap<String, (usize, usize)>>,
}

impl Census {
    fn add(&mut self, tool: &str, file: &str, total: usize, gaps: usize) {
        if total > 0 {
            self.by_tool.entry(tool.into()).or_default().insert(file.into(), (total, gaps));
        }
    }
    pub fn gaps(&self, tool: &str) -> BTreeMap<String, usize> {
        self.by_tool.get(tool).map(|m| m.iter().map(|(f, (_, g))| (f.clone(), *g)).collect()).unwrap_or_default()
    }
    pub fn totals(&self, tool: &str) -> (usize, usize) {
        self.by_tool.get(tool).map_or((0, 0), |m| m.values().fold((0, 0), |a, (t, g)| (a.0 + t, a.1 + g)))
    }
}

fn tracked(repo: &Path, pats: &[&str]) -> Result<Vec<String>, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["ls-files", "-z", "--"])
        .args(pats)
        .output()
        .map_err(|e| format!("git ls-files: {e}"))?;
    if !out.status.success() {
        return Err("git ls-files failed".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()).map(String::from).collect())
}

pub fn measure(repo: &Path) -> Result<Census, String> {
    let mut c = Census::default();
    let read = |p: &str| std::fs::read_to_string(repo.join(p)).map_err(|e| format!("{p}: {e}"));
    for p in tracked(repo, &["*.rs"])?.iter().filter(|p| !p.starts_with("tools/xtask/")) {
        let t = read(p)?;
        if !t.contains("kani") {
            continue;
        }
        let h = harnesses(&t).map_err(|e| format!("{p}: {e}"))?;
        c.add("kani", p, h.len(), h.iter().filter(|h| !h.covered).count());
    }
    let top = |p: &String, dir: &str, ext: &str| p.strip_prefix(dir).is_some_and(|r| !r.contains('/') && r.ends_with(ext));
    for p in tracked(repo, &["src"])?.iter().filter(|p| top(p, "src/", ".rs")) {
        let v = verus_pres(&read(p)?);
        c.add("verus", p, v.len(), v.iter().filter(|x| !x.witnessed).count());
    }
    for p in tracked(repo, &["proofs"])?.iter().filter(|p| top(p, "proofs/", ".v")) {
        let v = rocq_pres(&read(p)?);
        c.add("rocq", p, v.len(), v.iter().filter(|x| !x.witnessed).count());
    }
    for p in tracked(repo, &["proofs/lean"])?.iter().filter(|p| top(p, "proofs/lean/", ".lean")) {
        let v = lean_pres(&read(p)?);
        c.add("lean", p, v.len(), v.iter().filter(|x| !x.witnessed).count());
    }
    if c.totals("kani").0 == 0 {
        return Err("found no Kani harness -- an empty scan is not coverage".into());
    }
    Ok(c)
}

// ------------------------------------------------------------------ Kani logs

#[derive(Debug, Default, PartialEq)]
pub struct LogReport {
    pub harnesses: usize,
    pub covers: BTreeMap<String, usize>,
    pub bad: Vec<String>,
}

/// Read one `cargo kani` log (default output format). Ok(report) or Err(why
/// the log cannot be read as a complete run -- refused, not passed).
pub fn read_kani_log(text: &str) -> Result<LogReport, String> {
    let mut r = LogReport::default();
    let mut summary_total = 0usize;
    let mut summary_unmet = Vec::new();
    let mut complete: Option<usize> = None;
    let lines: Vec<&str> = text.lines().collect();
    let mut cur = String::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if let Some(h) = t.strip_prefix("Checking harness ") {
            r.harnesses += 1;
            cur = h.trim_end_matches("...").to_string();
        } else if let Some(rest) = t.strip_prefix("Check ") {
            let Some((_, prop)) = rest.split_once(": ") else { continue };
            if !prop.contains(".cover.") {
                continue;
            }
            let st = lines
                .get(i + 1)
                .and_then(|n| n.trim().strip_prefix("- Status: "))
                .ok_or(format!("line {}: `{t}` is not followed by a `- Status:` line", i + 1))?
                .trim()
                .to_string();
            *r.covers.entry(st.clone()).or_default() += 1;
            if st != "SATISFIED" {
                r.bad.push(format!("{prop} (harness {cur}): cover {st}"));
            }
        } else if let Some(rest) = t.strip_prefix("** ") {
            // `** M of T cover properties satisfied[ (U unreachable)]`
            if let Some((m, rest)) = rest.split_once(" of ") {
                if let Some((tot, tail)) = rest.split_once(' ') {
                    if tail.starts_with("cover properties satisfied") {
                        let m: usize = m.trim().parse().map_err(|_| format!("line {}: cannot read `{t}`", i + 1))?;
                        let tot: usize = tot.parse().map_err(|_| format!("line {}: cannot read `{t}`", i + 1))?;
                        summary_total += tot;
                        if m < tot {
                            summary_unmet.push(format!("harness {cur}: {t}"));
                        }
                    }
                }
            }
        } else if let Some(rest) = t.strip_prefix("Complete - ") {
            let tot = rest
                .rsplit_once(',')
                .and_then(|(_, x)| x.trim().strip_suffix(" total."))
                .and_then(|x| x.trim().parse::<usize>().ok())
                .ok_or(format!("line {}: cannot read `{t}`", i + 1))?;
            complete = Some(complete.unwrap_or(0) + tot);
        }
    }
    let read: usize = r.covers.values().sum();
    if read != summary_total {
        return Err(format!("{read} cover result(s) read but the summaries total {summary_total} -- the parser is out of step with Kani's output"));
    }
    match complete {
        None if r.harnesses > 0 => return Err("no `Complete - ... total.` line: the run did not finish".into()),
        Some(n) if n != r.harnesses => return Err(format!("{} `Checking harness` line(s) but the summary says {n} total", r.harnesses)),
        _ => {}
    }
    // M < T without a per-check status line should not happen; keep it as a failure.
    if r.bad.is_empty() {
        r.bad.extend(summary_unmet);
    }
    Ok(r)
}

/// The `--kani-log` verdict over several logs.
pub fn check_logs(logs: &[(String, String)]) -> Verdict {
    let mut lines = Vec::new();
    let mut fails = Vec::new();
    for (name, text) in logs {
        match read_kani_log(text) {
            Err(e) => return Verdict::Refused(format!("{name}: {e}")),
            Ok(r) => {
                lines.push(format!(
                    "{name}: {} harness(es), cover results {}",
                    r.harnesses,
                    if r.covers.is_empty() { "none".to_string() } else { r.covers.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ") }
                ));
                if r.harnesses == 0 {
                    fails.push(format!("{name}: no harness result -- an empty log is not a pass"));
                }
                fails.extend(r.bad.iter().map(|b| format!("{name}: {b}")));
            }
        }
    }
    if logs.is_empty() {
        return Verdict::Refused("no --kani-log given".into());
    }
    if fails.is_empty() {
        Verdict::Pass(lines)
    } else {
        lines.extend(fails);
        Verdict::Fail(lines)
    }
}

// ------------------------------------------------------------------ the gate

fn evaluate(c: &Census, ledger: &Ledger) -> (Vec<String>, Vec<String>) {
    let mut notes = Vec::new();
    let mut fails = Vec::new();
    let empty = BTreeMap::new();
    for tool in TOOLS {
        let (t, g) = c.totals(tool);
        let unit = if *tool == "kani" { "harness(es) without a kani::cover!" } else { "precondition(s) without a witness" };
        notes.push(format!("{tool}: {g} of {t} {unit}, in {} file(s)", c.by_tool.get(*tool).map_or(0, |m| m.len())));
        fails.extend(check_tool(tool, &c.gaps(tool), ledger.get(*tool).unwrap_or(&empty)));
    }
    (notes, fails)
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    if let Some(paths) = KANI_LOGS.get() {
        let mut logs = Vec::new();
        for p in paths {
            match std::fs::read_to_string(p) {
                Ok(t) => logs.push((p.display().to_string(), t)),
                Err(e) => return Verdict::Refused(format!("cannot read {}: {e}", p.display())),
            }
        }
        return check_logs(&logs);
    }
    let c = match measure(repo) {
        Ok(c) => c,
        Err(e) => return Verdict::Refused(e),
    };
    let ledger = match std::fs::read_to_string(repo.join(LEDGER)) {
        Ok(t) => match parse_ledger(&t) {
            Ok(l) => l,
            Err(e) => return Verdict::Fail(vec![format!("ledger: {e}")]),
        },
        Err(e) => return Verdict::Refused(format!("cannot read {LEDGER}: {e}; the tree today needs:\n{}", render_ledger(&c))),
    };
    let (mut lines, fails) = evaluate(&c, &ledger);
    lines.push("cannot see:".into());
    lines.extend(CANNOT_SEE.iter().map(|s| format!("  - {s}")));
    if fails.is_empty() {
        Verdict::Pass(lines)
    } else {
        lines.extend(fails);
        Verdict::Fail(lines)
    }
}

/// The ledger the tree would need now (for writing spec-cover.toml by hand).
pub fn render_ledger(c: &Census) -> String {
    let mut s = String::new();
    for tool in TOOLS {
        s.push_str(&format!("\n[{tool}]\n"));
        for (f, g) in c.gaps(tool).iter().filter(|(_, g)| **g > 0) {
            s.push_str(&format!("\"{f}\" = {g}\n"));
        }
    }
    s
}

// rivet: verifies VER-HONESTY-SPEC-COVER-001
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

    // --- harness scanning
    let f = "#[cfg(kani)]\nmod p {\n    #[kani::proof]\n    fn covered() {\n        let x: u8 = kani::any();\n        kani::assume(x > 3);\n        kani::cover!(x == 4, \"reach\");\n    }\n    #[kani::proof]\n    #[kani::unwind(3)]\n    fn bare() { let y: u8 = kani::any(); if y > 1 { assert!(y > 0); } }\n    #[kani::proof]\n    fn commented() {\n        // kani::cover!(true);\n        let s = \"kani::cover!(true)\";\n    }\n    #[cfg_attr(kani, kani::proof)]\n    fn via_cfg_attr() { kani::cover!(true); }\n    #[kani::proof_for_contract(g)]\n    fn contract() { g(kani::any()); }\n    fn helper() { kani::cover!(true); }\n}\n";
    let h = harnesses(f);
    ck("five harnesses found (proof, proof+unwind, cfg_attr, proof_for_contract)", h.as_ref().is_ok_and(|h| h.len() == 5));
    let cov = |n: &str| h.as_ref().ok().and_then(|h| h.iter().find(|x| x.name == n).map(|x| x.covered));
    ck("a harness with kani::cover! in code is covered", cov("covered") == Some(true));
    ck("PLANTED a harness with no cover is uncovered", cov("bare") == Some(false));
    ck("PLANTED a cover in a comment or a string does not count", cov("commented") == Some(false));
    ck("a cfg_attr harness with a cover is covered", cov("via_cfg_attr") == Some(true));
    ck("a cover in a non-harness fn does not cover the harness before it", cov("contract") == Some(false));
    ck("PLANTED an attribute with no fn after it is an error, not a pass", harnesses("#[kani::proof]\n").is_err());

    // --- ledger rules
    let gaps: BTreeMap<String, usize> = [("a.rs".to_string(), 3), ("b.rs".to_string(), 0)].into();
    let l = |v: &[(&str, usize)]| -> BTreeMap<String, usize> { v.iter().map(|(f, n)| (f.to_string(), *n)).collect() };
    ck("a ledger equal to the tree passes", check_tool("kani", &gaps, &l(&[("a.rs", 3)])).is_empty());
    ck("PLANTED ledger too low (a new uncovered harness) fails: over-ledger", check_tool("kani", &gaps, &l(&[("a.rs", 2)])).iter().any(|x| x.starts_with("over-ledger")));
    ck("PLANTED ledger too high (covers were added) fails: stale-ledger", check_tool("kani", &gaps, &l(&[("a.rs", 4)])).iter().any(|x| x.starts_with("stale-ledger") && x.contains("lower it to 3")));
    ck("PLANTED a missing file entry fails: not-on-ledger", check_tool("kani", &gaps, &l(&[])).iter().any(|x| x.starts_with("not-on-ledger")));
    ck("PLANTED an entry for a fully covered file fails (delete it)", check_tool("kani", &gaps, &l(&[("a.rs", 3), ("b.rs", 1)])).iter().any(|x| x.contains("delete the entry")));
    ck("PLANTED an entry for a file that no longer exists fails", check_tool("kani", &gaps, &l(&[("a.rs", 3), ("gone.rs", 2)])).iter().any(|x| x.contains("gone.rs")));
    let led = parse_ledger("# x\n[kani]\n\"a.rs\" = 3\n[verus]\n\"src/sem.rs\" = 2\n");
    ck("the ledger parses", led.as_ref().is_ok_and(|l| l["kani"]["a.rs"] == 3 && l["verus"]["src/sem.rs"] == 2));
    ck("ledger: an unknown section is an error", parse_ledger("[dafny]\n\"a\" = 1\n").is_err());
    ck("ledger: a duplicate entry is an error", parse_ledger("[kani]\n\"a\" = 1\n\"a\" = 2\n").is_err());
    ck("ledger: a non-count is an error", parse_ledger("[kani]\n\"a\" = many\n").is_err());

    // --- witnesses
    let v = "verus! {\npub fn give_decide(count: u32, limit: u32) -> (r: u8)\n    requires\n        limit > 0,\n        count <= limit,\n{ 0 }\npub fn take_decide(count: u32) -> (r: u8)\n    requires\n        true,\n{ 0 }\npub fn free(x: u8) -> (r: u8) ensures r == x, { x }\npub fn other(x: u8) requires x > 0, { }\npub proof fn witness_give_decide() {\n    let count: u32 = 0;\n    let limit: u32 = 1;\n    assert(limit > 0 && count <= limit);\n}\n}\n";
    let p = verus_pres(v);
    ck("Verus: `requires true` and no requires are not preconditions; witness_ fns are not counted", p.len() == 2);
    ck("Verus: a fn with a `proof fn witness_<name>` is witnessed", p.iter().any(|x| x.name == "give_decide" && x.witnessed));
    ck("PLANTED Verus: a fn with requires and no witness is missing one", p.iter().any(|x| x.name == "other" && !x.witnessed));
    let exec_named = v.replace("pub proof fn witness_give_decide", "pub fn witness_give_decide");
    ck("Verus: an exec fn named witness_ is not a witness", verus_pres(&exec_named).iter().all(|x| !x.witnessed));
    let r = "Definition inv (c l : Z) : Prop := 0 <= c <= l.\nTheorem t1 : forall c l : Z, inv c l -> c < l -> inv (c + 1) l.\nProof. intros. unfold inv in *. lia. Qed.\nTheorem t2 : forall c, c + 0 = c.\nProof. lia. Qed.\nLemma t3 (H : 0 < 1) : True.\nProof. auto. Qed.\nTheorem t4 : forall a b : Prop, a <-> a.\nProof. tauto. Qed.\n(* Theorem t5 : 1 = 1 -> True. *)\nExample witness_t1 : inv 0 1 /\\ 0 < 1.\nProof. unfold inv. lia. Qed.\n";
    let rp = rocq_pres(r);
    ck("Rocq: `->` and `(H : ..)` are preconditions; `<->`, none, and a commented theorem are not", rp.iter().map(|x| x.name.as_str()).collect::<Vec<_>>() == ["t1", "t3"]);
    ck("Rocq: an Example witness_t1 witnesses t1; PLANTED t3 has none", rp.iter().any(|x| x.name == "t1" && x.witnessed) && rp.iter().any(|x| x.name == "t3" && !x.witnessed));
    let ln = "theorem a (n : Nat) (hn : n > 0) : n ≥ 1 := by omega\ntheorem b (n : Nat) : n + 0 = n := by simp\nlemma c (q : List Nat) : ∀ x, x ∈ q → x ≥ 0 := by simp\n-- theorem d (h : False) : True := trivial\nexample : True := trivial\ntheorem witness_a : (1 : Nat) > 0 := by decide\n";
    let lp = lean_pres(ln);
    ck("Lean: a `(hn : ..)` binder and a `→` are preconditions; none and a commented theorem are not", lp.iter().map(|x| x.name.as_str()).collect::<Vec<_>>() == ["a", "c"]);
    ck("Lean: witness_a witnesses a; PLANTED c has none", lp.iter().any(|x| x.name == "a" && x.witnessed) && lp.iter().any(|x| x.name == "c" && !x.witnessed));

    // --- Kani logs (lines copied from a Kani 0.68.0 run on a planted crate, 2026-12-17)
    let sat = "Kani Rust Verifier 0.68.0 (cargo plugin)\nChecking harness proofs::sat_pre...\nSAT checker: instance is UNSATISFIABLE\nRESULTS:\nCheck 1: proofs::sat_pre.cover.1\n\t - Status: SATISFIED\n\t - Description: \"cover condition: true\"\n\nCheck 2: proofs::sat_pre.assertion.1\n\t - Status: SUCCESS\n\nSUMMARY:\n ** 0 of 1 failed\n\n ** 1 of 1 cover properties satisfied\n\n\nVERIFICATION:- SUCCESSFUL\n\nManual Harness Summary:\nComplete - 1 successfully verified harnesses, 0 failures, 1 total.\n";
    let lg = |t: &str| check_logs(&[("k.log".to_string(), t.to_string())]);
    ck("a log whose covers are all SATISFIED passes (CBMC's `instance is UNSATISFIABLE` is not a cover verdict)", matches!(lg(sat), Verdict::Pass(_)));
    let unsat = "Checking harness proofs2::unsat_cover...\nRESULTS:\nCheck 1: proofs2::unsat_cover.cover.1\n\t - Status: UNSATISFIABLE\n\t - Description: \"never true\"\n\nSUMMARY:\n ** 0 of 0 failed\n\n ** 0 of 1 cover properties satisfied\n\n\nVERIFICATION:- SUCCESSFUL\nComplete - 1 successfully verified harnesses, 0 failures, 1 total.\n";
    ck("PLANTED a log with an UNSATISFIABLE cover fails", matches!(lg(unsat), Verdict::Fail(ref l) if l.iter().any(|x| x.contains("cover UNSATISFIABLE"))));
    let unreach = "Checking harness proofs::unsat_pre...\nRESULTS:\nCheck 1: proofs::unsat_pre.cover.1\n\t - Status: UNREACHABLE\n\t - Description: \"cover condition: true\"\n\nCheck 2: proofs::unsat_pre.assertion.1\n\t - Status: UNREACHABLE\n\nSUMMARY:\n ** 0 of 1 failed (1 unreachable)\n\n ** 0 of 1 cover properties satisfied (1 unreachable)\n\n\nVERIFICATION:- SUCCESSFUL\nComplete - 1 successfully verified harnesses, 0 failures, 1 total.\n";
    ck("PLANTED a log with an UNREACHABLE cover fails", matches!(lg(unreach), Verdict::Fail(ref l) if l.iter().any(|x| x.contains("cover UNREACHABLE"))));
    ck("PLANTED an empty log fails", matches!(lg(""), Verdict::Fail(ref l) if l.iter().any(|x| x.contains("empty log"))));
    ck("PLANTED a log cut off before `Complete -` is refused", matches!(lg(&sat.replace("Complete - 1 successfully verified harnesses, 0 failures, 1 total.\n", "")), Verdict::Refused(_)));
    ck("PLANTED a summary that counts a cover the parser did not read is refused", matches!(lg(&sat.replace("Check 1: proofs::sat_pre.cover.1", "Check 1: proofs::sat_pre.covr.1")), Verdict::Refused(_)));
    ck("PLANTED a harness count that disagrees with `Complete -` is refused", matches!(lg(&sat.replace("1 total.", "2 total.")), Verdict::Refused(_)));
    ck("no --kani-log at all is refused, not passed", matches!(check_logs(&[]), Verdict::Refused(_)));
    let two = check_logs(&[("a".into(), sat.into()), ("b".into(), unreach.into())]);
    ck("one bad log among several fails the run", matches!(two, Verdict::Fail(_)));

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
