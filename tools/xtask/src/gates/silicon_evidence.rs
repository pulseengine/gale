//! Silicon evidence names the object bytes it ran (gale#586 item 8).
//!
//! A silicon result is about the bytes that were flashed. Until this gate, no file
//! under `os/gust/silicon/` said which bytes those were, so `VER-DRV-SILICON-001`
//! stayed `verified` on a 2026-09-18 run after `wdg-thin-cm3.o` had been rebuilt
//! twice: the result had become evidence about older bytes, and nothing could see it.
//!
//! # The records
//!
//! `os/gust/silicon/evidence.toml` (the past runs, recovered from git) and every
//! tracked `os/gust/silicon/evidence/*.toml` (one per run, written by
//! `cargo xtask silicon run` and `cargo xtask silicon evidence`) hold `[[run]]`
//! tables. A run names the files that report it (`evidence`, repeatable), the board,
//! the firmware, the commit it was made from and how that commit was found
//! (`mapping`), and the bytes:
//!
//! * `object = "<path> <sha256>"`, one per object linked into the image, repeatable.
//!   `<path>` is repo-relative; `OUT_DIR/<name>` is an object build.rs derived from a
//!   committed one; `external/<name>` is an object from outside the repository.
//! * `elf_sha256` — the linked image.
//!
//! Each hash may instead be `unknown: <reason>` (the bytes cannot be derived; never a
//! guess) or `none: <reason>` (there were none: a native image links no committed
//! object, or nothing was flashed).
//!
//! # Reliance
//!
//! An artifact RELIES on a record when its status is closed (`verified`, `released`,
//! `accepted`) and its text names one of the record's evidence files: by repo path,
//! by its path below `os/gust/`, or by its file name when no other tracked file has
//! that name. The text matched is every string of the artifact's JSON, decoded,
//! so an escape (`\\n`, `\\/`, `\\uXXXX`) cannot hide a reference. The store is read through rivet with v-closure's positive control
//! (as many artifacts as `rivet stats` counts).
//!
//! A `[[baseline]]` table (`artifact`, `evidence`, `reason`) says an artifact cites a
//! file as the PRE-CHANGE baseline it compares against. A baseline is older bytes by
//! design, so it is exempt from the freshness rule; it must still name its bytes.
//!
//! # Rules (each failure names the record or file)
//!
//! * `format` — a record, baseline or exception that does not parse, lacks a required
//!   key, or carries a malformed hash, date or commit.
//! * `duplicate-id` — two runs with one id.
//! * `evidence-missing` — a run names an evidence file that is not tracked.
//! * `unrecorded-evidence` — a tracked file under `os/gust/silicon/` (other than the
//!   scripts, the README and these records) that no run names.
//! * `no-hash` — a record a closed artifact relies on does not name the bytes that ran:
//!   an object is `unknown`, or the ELF is `unknown` and no object hash is named.
//! * `stale-object` — a record a closed artifact relies on (not as a baseline) names an
//!   object whose committed bytes now hash differently, or that is no longer committed.
//! * `uncommitted-object` — such a record names an `external/` object: the evidence is
//!   about bytes the repository does not hold.
//! * `failed-run` — a closed artifact relies on a run whose recorded `verdict` is FAIL or
//!   REFUSED. No exception can cover it.
//! * `no-verdict` — a per-run sidecar record (os/gust/silicon/evidence/) carries no
//!   `verdict`. (The past runs in evidence.toml predate verdict recording; the relied-on
//!   line prints `verdict not recorded` for them.)
//! * `baseline` — a baseline with no reason, or one that is not a reliance (the artifact
//!   is not closed, or does not name the file).
//! * `baseline-only` — a closed artifact whose every silicon reliance is a baseline:
//!   a baseline is only meaningful next to a current run.
//! * `exception` — an exception with no reason, no issue, an unparseable, past, or
//!   more-than-183-days-out `expires`, or one that matches no finding (unused).
//!
//! # Exceptions
//!
//! `os/gust/silicon/evidence-exceptions.toml` holds `[[exception]]` tables for the
//! `no-hash` and `stale-object` findings ONLY: `run`, `rule`, `reason`, `issue`,
//! `expires`, and for `stale-object` also `object` and `current_sha256` (the bytes now
//! committed). A stale exception matches only while the object is exactly those bytes,
//! so a further rebuild re-opens the finding. Every excepted finding is printed, with
//! its reason, on a passing run: the gate is green WITH the stale evidence listed, not
//! green because it was not looked at. Status changes stay the owner's call; this gate
//! never edits an artifact.
//!
//! # Blind spots, stated
//!
//! * The firmware's own source is part of the image and is not compared: a record whose
//!   objects are current can still be about an older `src/bin/*.rs`. The ELF hash names
//!   those bytes, but the ELF is not committed, so there is nothing to compare it to.
//! * `OUT_DIR/` objects are named, not compared (they are not committed).
//! * Reliance is textual: an artifact that relies on a run without naming its file is
//!   not seen (VER-SILICON-MATRIX-001 names no file under `os/gust/silicon/`).
//! * Only `os/gust/silicon/` is censused; silicon results elsewhere
//!   (`targets/RESULTS-target-model.md`, `os/gust/esp32c3/RESULTS.md`) are not.

use crate::gates::criticality_axis::field;
use crate::gates::object_freshness::{is_issue_ref, parse_day, today, ymd};
use crate::verdict::Verdict;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

pub const NAME: &str = "silicon-evidence";
pub const SILICON: &str = "os/gust/silicon/";
pub const RECORDS: &str = "os/gust/silicon/evidence.toml";
pub const RECORD_DIR: &str = "os/gust/silicon/evidence/";
pub const EXCEPTIONS: &str = "os/gust/silicon/evidence-exceptions.toml";
pub const OUT_DIR_PREFIX: &str = "OUT_DIR/";
pub const EXTERNAL_PREFIX: &str = "external/";
const MAX_EXPIRY_DAYS: i64 = 183;
const CLOSED: &[&str] = &["verified", "released", "accepted"];

// ---------------------------------------------------------------------------
// the record format
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Bytes {
    Sha(String),
    Unknown(String),
    None(String),
}

impl Bytes {
    pub fn parse(v: &str) -> Result<Bytes, String> {
        for (p, mk) in [
            ("unknown:", Bytes::Unknown as fn(String) -> Bytes),
            ("none:", Bytes::None as fn(String) -> Bytes),
        ] {
            if let Some(r) = v.strip_prefix(p) {
                let r = r.trim();
                if r.is_empty() {
                    return Err(format!("`{p}` needs a reason after it"));
                }
                return Ok(mk(r.to_string()));
            }
        }
        if super::binary_ledger::is_sha256_hex(v) {
            Ok(Bytes::Sha(v.to_string()))
        } else {
            Err(format!(
                "`{v}` is neither 64 lower-case hex digits nor `unknown: <reason>` / `none: <reason>`"
            ))
        }
    }
    fn render(&self) -> String {
        match self {
            Bytes::Sha(s) => s.clone(),
            Bytes::Unknown(r) => format!("unknown: {r}"),
            Bytes::None(r) => format!("none: {r}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub path: String,
    pub bytes: Bytes,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    pub id: String,
    pub evidence: Vec<String>,
    pub date: String,
    pub board: String,
    pub bin: String,
    pub commit: String,
    pub mapping: String,
    pub objects: Vec<Object>,
    pub elf: Option<Bytes>,
    /// PASS, FAIL or REFUSED, when the record carries one.
    pub verdict: Option<String>,
    /// The record came from a per-run sidecar under RECORD_DIR, which must carry a verdict.
    pub sidecar: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Baseline {
    pub artifact: String,
    pub evidence: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Exception {
    pub run: String,
    pub rule: String,
    pub object: Option<String>,
    pub current_sha256: Option<String>,
    pub reason: String,
    pub issue: String,
    pub expires: String,
}

/// One `[[kind]]` table: its header line and `(key, value, line)` rows.
struct Table {
    kind: String,
    line: usize,
    kv: Vec<(String, String, usize)>,
}

/// The restricted TOML subset (as binaries.toml): `[[kind]]` headers, `key = "string"`
/// lines, comments, blank lines. Anything else is an error, so the file cannot drift
/// into syntax this parser silently skips.
fn tables(text: &str, kinds: &[&str]) -> Result<Vec<Table>, String> {
    let mut out: Vec<Table> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(k) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            if !kinds.contains(&k) {
                return Err(format!("line {n}: unknown table `[[{k}]]` (want one of {kinds:?})"));
            }
            out.push(Table { kind: k.to_string(), line: n, kv: Vec::new() });
            continue;
        }
        let Some((k, v)) = line.split_once(" = ") else {
            return Err(format!("line {n}: expected `key = \"value\"`, got `{line}`"));
        };
        let v = v.trim();
        if !(v.len() >= 2 && v.starts_with('"') && v.ends_with('"')) {
            return Err(format!("line {n}: value must be a double-quoted string"));
        }
        let v = v[1..v.len() - 1].replace("\\\"", "\"");
        let Some(t) = out.last_mut() else {
            return Err(format!("line {n}: key before the first table"));
        };
        t.kv.push((k.trim().to_string(), v, n));
    }
    Ok(out)
}

/// Look up keys of one table, refusing unknown keys and repeats of a single key.
fn keyed<'a>(
    t: &'a Table,
    allowed: &[&str],
    repeatable: &[&str],
) -> Result<Vec<(&'a str, &'a str, usize)>, String> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    for (k, v, n) in &t.kv {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("line {n}: unknown key `{k}` in [[{}]]", t.kind));
        }
        if !repeatable.contains(&k.as_str()) && !seen.insert(k.as_str()) {
            return Err(format!("line {n}: key `{k}` repeated in one [[{}]]", t.kind));
        }
        out.push((k.as_str(), v.as_str(), *n));
    }
    Ok(out)
}

fn one(kv: &[(&str, &str, usize)], key: &str) -> Option<String> {
    kv.iter().find(|(k, _, _)| *k == key).map(|(_, v, _)| v.to_string())
}

fn is_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `[[run]]` and `[[baseline]]` tables of one records file.
pub fn parse_records(text: &str) -> Result<(Vec<Run>, Vec<Baseline>), String> {
    let mut runs = Vec::new();
    let mut baselines = Vec::new();
    for t in tables(text, &["run", "baseline"])? {
        let at = format!("[[{}]] at line {}", t.kind, t.line);
        if t.kind == "baseline" {
            let kv = keyed(&t, &["artifact", "evidence", "reason"], &[])?;
            let b = Baseline {
                artifact: one(&kv, "artifact").unwrap_or_default(),
                evidence: one(&kv, "evidence").unwrap_or_default(),
                reason: one(&kv, "reason").unwrap_or_default(),
            };
            if b.artifact.is_empty() || b.evidence.is_empty() {
                return Err(format!("{at}: needs `artifact` and `evidence`"));
            }
            baselines.push(b);
            continue;
        }
        let kv = keyed(
            &t,
            &[
                "id", "evidence", "date", "board", "bin", "features", "runner", "commit",
                "mapping", "object", "elf_sha256", "hex_sha256", "verdict", "note",
            ],
            &["evidence", "object", "note"],
        )?;
        let mut r = Run {
            id: one(&kv, "id").unwrap_or_default(),
            date: one(&kv, "date").unwrap_or_default(),
            board: one(&kv, "board").unwrap_or_default(),
            bin: one(&kv, "bin").unwrap_or_default(),
            commit: one(&kv, "commit").unwrap_or_default(),
            mapping: one(&kv, "mapping").unwrap_or_default(),
            ..Run::default()
        };
        let at = format!("{at} ({})", r.id);
        for (k, v, n) in &kv {
            match *k {
                "evidence" => r.evidence.push(v.to_string()),
                "object" => {
                    let o = match v.split_once(' ') {
                        Some((p, b)) if !p.is_empty() && !p.contains(':') => {
                            let bytes = Bytes::parse(b.trim()).map_err(|e| format!("line {n}: object: {e}"))?;
                            // `none:` means the image links no object; beside a named path it
                            // would let a named object carry no hash and still pass no-hash.
                            if let Bytes::None(_) = bytes {
                                return Err(format!(
                                    "line {n}: object {p}: a named object takes a sha256 or `unknown: <reason>`, not `none:`"
                                ));
                            }
                            Object { path: p.to_string(), bytes }
                        }
                        _ => match Bytes::parse(v) {
                            // `object = "none: <reason>"`: the image links no committed object.
                            Ok(b @ Bytes::None(_)) => Object { path: String::new(), bytes: b },
                            _ => {
                                return Err(format!(
                                    "line {n}: object must be `<path> <sha256|unknown: why>` or `none: <why>`"
                                ))
                            }
                        },
                    };
                    r.objects.push(o);
                }
                "elf_sha256" => {
                    r.elf = Some(Bytes::parse(v).map_err(|e| format!("line {n}: elf_sha256: {e}"))?)
                }
                "hex_sha256" => {
                    Bytes::parse(v).map_err(|e| format!("line {n}: hex_sha256: {e}"))?;
                }
                "verdict" => {
                    if !["PASS", "FAIL", "REFUSED"].contains(v) {
                        return Err(format!("line {n}: verdict must be PASS, FAIL or REFUSED"));
                    }
                    r.verdict = Some(v.to_string());
                }
                _ => {}
            }
        }
        for (key, empty) in [
            ("id", r.id.is_empty()),
            ("evidence", r.evidence.is_empty()),
            ("date", r.date.is_empty()),
            ("board", r.board.is_empty()),
            ("bin", r.bin.is_empty()),
            ("commit", r.commit.is_empty()),
            ("mapping", r.mapping.is_empty()),
            ("object", r.objects.is_empty()),
            ("elf_sha256", r.elf.is_none()),
        ] {
            if empty {
                return Err(format!("{at}: missing `{key}`"));
            }
        }
        if parse_day(&r.date).is_none() {
            return Err(format!("{at}: date `{}` is not YYYY-MM-DD", r.date));
        }
        let unknown_commit = r
            .commit
            .strip_prefix("unknown:")
            .is_some_and(|w| !w.trim().is_empty());
        if !is_commit(&r.commit) && !unknown_commit {
            return Err(format!(
                "{at}: commit must be a full 40-hex SHA or `unknown: <reason>`"
            ));
        }
        let nones = r.objects.iter().filter(|o| o.path.is_empty()).count();
        if nones > 0 && r.objects.len() > 1 {
            return Err(format!("{at}: `object = \"none: ...\"` cannot sit beside named objects"));
        }
        runs.push(r);
    }
    Ok((runs, baselines))
}

pub fn parse_exceptions(text: &str) -> Result<Vec<Exception>, String> {
    let mut out = Vec::new();
    for t in tables(text, &["exception"])? {
        let kv = keyed(
            &t,
            &["run", "rule", "object", "current_sha256", "reason", "issue", "expires"],
            &[],
        )?;
        out.push(Exception {
            run: one(&kv, "run").unwrap_or_default(),
            rule: one(&kv, "rule").unwrap_or_default(),
            object: one(&kv, "object"),
            current_sha256: one(&kv, "current_sha256"),
            reason: one(&kv, "reason").unwrap_or_default(),
            issue: one(&kv, "issue").unwrap_or_default(),
            expires: one(&kv, "expires").unwrap_or_default(),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// reliance
// ---------------------------------------------------------------------------

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// The spellings an artifact may use for `path`: the repo path, the path below
/// `os/gust/`, and the bare file name when no other tracked file has it.
pub fn spellings(path: &str, tracked: &[String]) -> Vec<String> {
    let mut v = vec![path.to_string()];
    if let Some(r) = path.strip_prefix("os/gust/") {
        v.push(r.to_string());
    }
    let b = basename(path);
    if b != path && tracked.iter().filter(|t| basename(t) == b).count() == 1 {
        v.push(b.to_string());
    }
    v
}

/// `needle` occurs in `text` as a whole path: not preceded by a character that could
/// continue a file name (`/` may precede it: an old or longer path still names the
/// file), and not followed by one (a trailing `.` ends a sentence).
pub fn mentions(text: &str, needle: &str) -> bool {
    let cont = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    text.match_indices(needle).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + needle.len()..].chars().next();
        before.is_none_or(|c| !(cont(c) || c == '.')) && after.is_none_or(|c| !cont(c))
    })
}

/// Every string in a JSON text, DECODED, one per line. Matching raw JSON let an escape
/// hide a reference: `\nRESULTS-a.md` is preceded by `n` in the raw text, which the
/// boundary check reads as part of a longer name. (criticality_axis's read_str maps
/// `\n` to `n` for the same reason, so it cannot be used here.) An escape this does not
/// know, or a lone surrogate, decodes to U+FFFD rather than to a letter.
pub fn json_strings(json: &str) -> String {
    let mut out = String::new();
    let mut it = json.chars().peekable();
    while let Some(c) = it.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = it.next() {
            match c {
                '"' => break,
                '\\' => match it.next() {
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('r') => s.push('\r'),
                    Some('b') => s.push('\u{8}'),
                    Some('f') => s.push('\u{c}'),
                    Some('/') => s.push('/'),
                    Some('\\') => s.push('\\'),
                    Some('"') => s.push('"'),
                    Some('u') => {
                        let hex4 = |it: &mut std::iter::Peekable<std::str::Chars>| -> Option<u32> {
                            let h: String = (0..4).filter_map(|_| it.next()).collect();
                            (h.len() == 4).then(|| u32::from_str_radix(&h, 16).ok()).flatten()
                        };
                        let ch = match hex4(&mut it) {
                            Some(hi @ 0xD800..=0xDBFF) => {
                                let lo = if it.peek() == Some(&'\\') {
                                    it.next();
                                    if it.next() == Some('u') { hex4(&mut it) } else { None }
                                } else {
                                    None
                                };
                                match lo {
                                    Some(lo @ 0xDC00..=0xDFFF) => {
                                        char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))
                                    }
                                    _ => None,
                                }
                            }
                            Some(u) => char::from_u32(u),
                            None => None,
                        };
                        s.push(ch.unwrap_or('\u{FFFD}'));
                    }
                    _ => s.push('\u{FFFD}'),
                },
                c => s.push(c),
            }
        }
        out.push_str(&s);
        out.push('\n');
    }
    out
}

/// One artifact of `rivet query --format json`, as the gate reads it: its id and status,
/// and the DECODED text of every string in it.
pub fn art_from_json(obj: &str) -> Art {
    Art { id: field(obj, "id"), status: field(obj, "status"), text: json_strings(obj) }
}

// ---------------------------------------------------------------------------
// the decision
// ---------------------------------------------------------------------------

/// A closed or open artifact as the gate sees it: id, status, and all of its text.
#[derive(Debug, Clone)]
pub struct Art {
    pub id: String,
    pub status: String,
    pub text: String,
}

pub struct Input<'a> {
    pub runs: &'a [Run],
    pub baselines: &'a [Baseline],
    pub exceptions: &'a [Exception],
    pub tracked: &'a [String],
    /// sha256 of a tracked file's current bytes.
    pub sha_of: &'a dyn Fn(&str) -> Option<String>,
    pub artifacts: &'a [Art],
    pub today: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub rule: &'static str,
    pub run: String,
    pub object: Option<String>,
    pub current: Option<String>,
    pub msg: String,
}

#[derive(Debug, Default)]
pub struct Report {
    /// Findings no exception covers: the gate fails on any.
    pub fails: Vec<Finding>,
    /// Findings an exception covers, with the exception's reason: printed on a pass.
    pub excepted: Vec<String>,
    /// One line per relied-on record.
    pub relied: Vec<String>,
    /// Records no closed artifact relies on whose named objects are no longer committed.
    pub unrelied_stale: Vec<String>,
}

fn f(rule: &'static str, run: &str, msg: String) -> Finding {
    Finding { rule, run: run.to_string(), object: None, current: None, msg }
}

fn excluded_from_census(p: &str) -> bool {
    p == format!("{SILICON}README.md")
        || p.ends_with(".sh")
        || p == RECORDS
        || p == EXCEPTIONS
        || (p.starts_with(RECORD_DIR) && p.ends_with(".toml"))
}

pub fn judge(i: &Input) -> Report {
    let mut rep = Report::default();
    let mut found: Vec<Finding> = Vec::new();

    // duplicate ids, evidence that is not tracked
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for r in i.runs {
        if !ids.insert(&r.id) {
            found.push(f("duplicate-id", &r.id, format!("run id `{}` appears twice", r.id)));
        }
        for e in &r.evidence {
            if !i.tracked.iter().any(|t| t == e) {
                found.push(f("evidence-missing", &r.id, format!("{}: names evidence {e}, which is not tracked", r.id)));
            }
        }
    }
    // census
    for t in i.tracked.iter().filter(|t| t.starts_with(SILICON) && !excluded_from_census(t)) {
        if !i.runs.iter().any(|r| r.evidence.contains(t)) {
            found.push(f(
                "unrecorded-evidence",
                "",
                format!("{t}: silicon evidence that no [[run]] names -- record which bytes it ran (or `unknown: <why>`)"),
            ));
        }
    }

    // reliance: (artifact id, evidence path)
    let paths: BTreeSet<&str> = i.runs.iter().flat_map(|r| r.evidence.iter().map(String::as_str)).collect();
    let mut reliance: Vec<(&str, &str)> = Vec::new();
    for a in i.artifacts.iter().filter(|a| CLOSED.contains(&a.status.as_str())) {
        for p in &paths {
            if spellings(p, i.tracked).iter().any(|s| mentions(&a.text, s)) {
                reliance.push((&a.id, p));
            }
        }
    }
    let is_baseline = |a: &str, p: &str| i.baselines.iter().any(|b| b.artifact == a && b.evidence == p);

    for b in i.baselines {
        if b.reason.trim().is_empty() {
            found.push(f("baseline", "", format!("baseline {} -> {}: no reason", b.artifact, b.evidence)));
        }
        if !reliance.iter().any(|(a, p)| *a == b.artifact && *p == b.evidence) {
            found.push(f(
                "baseline",
                "",
                format!(
                    "baseline {} -> {}: not a reliance (the artifact is not closed, or does not name the file) -- remove it",
                    b.artifact, b.evidence
                ),
            ));
        }
    }
    let relying: BTreeSet<&str> = reliance.iter().map(|(a, _)| *a).collect();
    for a in relying {
        if reliance.iter().filter(|(x, _)| *x == a).all(|(x, p)| is_baseline(x, p)) {
            found.push(f(
                "baseline-only",
                "",
                format!("{a}: every silicon file it relies on is declared a baseline; a baseline means nothing without a current run"),
            ));
        }
    }

    for r in i.runs {
        let by: Vec<(&str, &str)> = reliance
            .iter()
            .filter(|(_, p)| r.evidence.iter().any(|e| e == p))
            .copied()
            .collect();
        let stale_objects: Vec<String> = r
            .objects
            .iter()
            .filter_map(|o| match &o.bytes {
                Bytes::Sha(h) if !o.path.starts_with(OUT_DIR_PREFIX) && !o.path.starts_with(EXTERNAL_PREFIX) => {
                    match (i.sha_of)(&o.path) {
                        Some(c) if &c == h => None,
                        Some(_) => Some(o.path.clone()),
                        None => Some(format!("{} (no longer committed)", o.path)),
                    }
                }
                _ => None,
            })
            .collect();
        if r.sidecar && r.verdict.is_none() {
            found.push(f(
                "no-verdict",
                &r.id,
                format!("{}: a per-run record with no `verdict` -- the runner records PASS, FAIL or REFUSED; set it from the firmware's own line", r.id),
            ));
        }
        if by.is_empty() {
            if !stale_objects.is_empty() {
                rep.unrelied_stale.push(format!("{} ({}): {}", r.id, r.date, stale_objects.join(", ")));
            }
            continue;
        }
        let current_needed = by.iter().any(|(a, p)| !is_baseline(a, p));
        let mut who: Vec<String> = by
            .iter()
            .map(|(a, p)| if is_baseline(a, p) { format!("{a} (baseline)") } else { a.to_string() })
            .collect();
        who.dedup();
        let before = found.len();
        if let Some(v @ ("FAIL" | "REFUSED")) = r.verdict.as_deref() {
            found.push(f(
                "failed-run",
                &r.id,
                format!("{} ({} {} {}), relied on by {}: the run's recorded verdict is {v} -- a closed artifact cannot stand on it", r.id, r.board, r.bin, r.date, who.join(", ")),
            ));
        }

        let unknown: Vec<String> = r
            .objects
            .iter()
            .filter_map(|o| match &o.bytes {
                Bytes::Unknown(w) => Some(format!("{}: unknown ({w})", o.path)),
                _ => None,
            })
            .collect();
        let named_object = r.objects.iter().any(|o| matches!(o.bytes, Bytes::Sha(_)));
        let elf_unknown = matches!(r.elf, Some(Bytes::Unknown(_)));
        if !unknown.is_empty() || (elf_unknown && !named_object) {
            let what = if unknown.is_empty() {
                format!(
                    "links no committed object and its image is {}",
                    r.elf.as_ref().map(Bytes::render).unwrap_or_default()
                )
            } else {
                unknown.join("; ")
            };
            found.push(f(
                "no-hash",
                &r.id,
                format!("{} ({} {} {}), relied on by {}: names no hash for the bytes that ran -- {what}", r.id, r.board, r.bin, r.date, who.join(", ")),
            ));
        }
        if current_needed {
            for o in &r.objects {
                if o.path.starts_with(EXTERNAL_PREFIX) {
                    found.push(f(
                        "uncommitted-object",
                        &r.id,
                        format!("{}, relied on by {}: ran {}, which the repository does not hold", r.id, who.join(", "), o.path),
                    ));
                    continue;
                }
                let Bytes::Sha(h) = &o.bytes else { continue };
                if o.path.starts_with(OUT_DIR_PREFIX) {
                    continue;
                }
                let cur = (i.sha_of)(&o.path);
                if cur.as_deref() != Some(h.as_str()) {
                    found.push(Finding {
                        rule: "stale-object",
                        run: r.id.clone(),
                        object: Some(o.path.clone()),
                        current: cur.clone(),
                        msg: format!(
                            "{} ({} {} {}), relied on by {}: ran {} at sha256 {h}; the committed object is {} -- the evidence is about older bytes",
                            r.id,
                            r.board,
                            r.bin,
                            r.date,
                            who.join(", "),
                            o.path,
                            cur.as_deref().unwrap_or("gone")
                        ),
                    });
                }
            }
        }
        let state = if found.len() > before {
            "FINDING"
        } else if current_needed {
            "current"
        } else {
            "baseline, bytes named"
        };
        let verdict = r.verdict.as_deref().unwrap_or("not recorded");
        rep.relied.push(format!(
            "{} ({} {} {}, verdict {verdict}) <- {}: {state}",
            r.id,
            r.board,
            r.bin,
            r.date,
            who.join(", ")
        ));
    }

    // exceptions
    let mut used = vec![false; i.exceptions.len()];
    let mut valid = vec![true; i.exceptions.len()];
    for (k, e) in i.exceptions.iter().enumerate() {
        let at = format!("exception {} / {}", e.run, e.rule);
        let mut bad = |m: String| {
            valid[k] = false;
            found.push(f("exception", &e.run, format!("{at}: {m}")));
        };
        if !["stale-object", "no-hash"].contains(&e.rule.as_str()) {
            bad(format!("rule `{}` cannot be excepted (only stale-object and no-hash)", e.rule));
        }
        if e.rule == "stale-object" && (e.object.is_none() || !e.current_sha256.as_deref().is_some_and(super::binary_ledger::is_sha256_hex)) {
            bad("a stale-object exception needs `object` and the 64-hex `current_sha256` it accepts".into());
        }
        if e.rule == "no-hash" && (e.object.is_some() || e.current_sha256.is_some()) {
            bad("a no-hash exception takes no `object` / `current_sha256`".into());
        }
        if e.reason.trim().is_empty() {
            bad("no reason".into());
        }
        if !is_issue_ref(&e.issue) {
            bad(format!("issue `{}` is not `#N` or `owner/repo#N`", e.issue));
        }
        match parse_day(&e.expires) {
            None => bad(format!("expires `{}` is not YYYY-MM-DD", e.expires)),
            Some(d) if i.today > d => bad(format!("expired on {} -- decide the evidence, do not extend by habit", e.expires)),
            Some(d) if d - i.today > MAX_EXPIRY_DAYS => {
                bad(format!("expires {} is more than {MAX_EXPIRY_DAYS} days out -- a permanent excuse", e.expires))
            }
            Some(_) => {}
        }
    }
    let mut fails = Vec::new();
    for x in found {
        let hit = i.exceptions.iter().enumerate().find(|(k, e)| {
            valid[*k]
                && e.rule == x.rule
                && e.run == x.run
                && (x.rule != "stale-object"
                    || (e.object == x.object && e.current_sha256.is_some() && e.current_sha256 == x.current))
        });
        match hit {
            Some((k, e)) => {
                used[k] = true;
                rep.excepted.push(format!(
                    "EXCEPTED {}: {} -- reason: {} ({}, expires {})",
                    x.rule, x.msg, e.reason, e.issue, e.expires
                ));
            }
            None => fails.push(x),
        }
    }
    for (k, e) in i.exceptions.iter().enumerate() {
        if valid[k] && !used[k] {
            fails.push(f(
                "exception",
                &e.run,
                format!(
                    "exception {} / {}{}: matches no finding -- remove it (a stale exception names exactly the bytes it accepts)",
                    e.run,
                    e.rule,
                    e.object.as_deref().map(|o| format!(" / {o}")).unwrap_or_default()
                ),
            ));
        }
    }
    rep.fails = fails;
    rep
}

// ---------------------------------------------------------------------------
// I/O
// ---------------------------------------------------------------------------

fn tracked(repo: &Path) -> Option<Vec<String>> {
    let out = Command::new("git").arg("-C").arg(repo).args(["ls-files", "-z"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        out.stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect(),
    )
}

/// Every record file: evidence.toml and the tracked per-run sidecars.
pub fn load_records(repo: &Path, tracked: &[String]) -> Result<(Vec<Run>, Vec<Baseline>, usize), String> {
    let mut files = vec![RECORDS.to_string()];
    files.extend(tracked.iter().filter(|t| t.starts_with(RECORD_DIR) && t.ends_with(".toml")).cloned());
    let mut runs = Vec::new();
    let mut baselines = Vec::new();
    for p in &files {
        let text = std::fs::read_to_string(repo.join(p)).map_err(|e| format!("{p}: {e}"))?;
        let (mut r, b) = parse_records(&text).map_err(|e| format!("{p}: {e}"))?;
        let sidecar = p.starts_with(RECORD_DIR);
        r.iter_mut().for_each(|x| x.sidecar = sidecar);
        runs.extend(r);
        baselines.extend(b);
    }
    Ok((runs, baselines, files.len()))
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    let Some(tracked) = tracked(repo) else {
        return Verdict::Refused("git ls-files failed -- the gate cannot answer".into());
    };
    if !repo.join(RECORDS).is_file() {
        return Verdict::Refused(format!("{RECORDS} is missing -- the gate cannot answer"));
    }
    let (runs, baselines, nfiles) = match load_records(repo, &tracked) {
        Ok(x) => x,
        Err(m) => return Verdict::Fail(vec![format!("format: {m}")]),
    };
    if runs.is_empty() {
        return Verdict::Refused(format!("{RECORDS} has no [[run]] -- the check would be vacuous"));
    }
    let exceptions = match std::fs::read_to_string(repo.join(EXCEPTIONS)) {
        Ok(t) => match parse_exceptions(&t) {
            Ok(e) => e,
            Err(m) => return Verdict::Fail(vec![format!("format: {EXCEPTIONS}: {m}")]),
        },
        Err(_) => Vec::new(),
    };
    let (objs, version) = match super::v_closure::load_objects(repo) {
        Ok(x) => x,
        Err(m) => return Verdict::Refused(format!("the artifact store could not be read: {m}")),
    };
    let artifacts: Vec<Art> = objs
        .iter()
        .map(|o| art_from_json(o))
        .collect();
    let sha_of = |p: &str| -> Option<String> {
        if !tracked.iter().any(|t| t == p) {
            return None;
        }
        std::fs::read(repo.join(p)).ok().map(|b| crate::sha256::hex(&b))
    };
    let today = today();
    let rep = judge(&Input {
        runs: &runs,
        baselines: &baselines,
        exceptions: &exceptions,
        tracked: &tracked,
        sha_of: &sha_of,
        artifacts: &artifacts,
        today,
    });
    let mut lines = vec![
        format!("{version}; {} artifacts read, today (UTC) {}", artifacts.len(), ymd(today * 86_400)),
        format!(
            "{} run record(s) in {nfiles} file(s), {} baseline(s), {} exception(s)",
            runs.len(),
            baselines.len(),
            exceptions.len()
        ),
        format!("records a closed artifact relies on: {}", rep.relied.len()),
    ];
    lines.extend(rep.relied.iter().map(|l| format!("  {l}")));
    if !rep.excepted.is_empty() {
        lines.push(format!(
            "STALE OR UNNAMED EVIDENCE, accepted by {EXCEPTIONS} until each expiry ({}):",
            rep.excepted.len()
        ));
        lines.extend(rep.excepted.iter().map(|l| format!("  {l}")));
    }
    if !rep.unrelied_stale.is_empty() {
        lines.push(format!(
            "records about bytes no longer committed, relied on by no closed artifact ({}; not a failure):",
            rep.unrelied_stale.len()
        ));
        lines.extend(rep.unrelied_stale.iter().map(|l| format!("  {l}")));
    }
    if rep.fails.is_empty() {
        lines.push("PASS".into());
        Verdict::Pass(lines)
    } else {
        lines.push(format!("FAIL: {} finding(s):", rep.fails.len()));
        lines.extend(rep.fails.iter().map(|x| format!("  [{}] {}", x.rule, x.msg)));
        Verdict::Fail(lines)
    }
}

// ---------------------------------------------------------------------------
// self-test: a planted bad input for every rule
// ---------------------------------------------------------------------------

pub fn self_test(_repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut ok = true;
    let mut ck = |what: &str, got: bool| {
        ok &= got;
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
    };
    checks(&mut ck);
    if ok {
        lines.push("PASS".into());
        Verdict::Pass(lines)
    } else {
        Verdict::Fail(lines)
    }
}

const H_OLD: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const H_NEW: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const H_ADC: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn checks(ck: &mut dyn FnMut(&str, bool)) {
    let tracked: Vec<String> = [
        "os/gust/silicon/RESULTS-a.md",
        "os/gust/silicon/RESULTS-b.md",
        "os/gust/silicon/run.sh",
        "os/gust/silicon/README.md",
        "os/gust/silicon/cap/README.md",
        "os/gust/silicon/evidence.toml",
        "drivers/w/w.o",
        "drivers/a/a.o",
        "docs/README.md",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let sha_of = |p: &str| -> Option<String> {
        match p {
            "drivers/w/w.o" => Some(H_NEW.into()),
            "drivers/a/a.o" => Some(H_ADC.into()),
            _ => None,
        }
    };
    let run = |id: &str, ev: &str, objs: Vec<Object>, elf: Bytes| Run {
        id: id.into(),
        evidence: vec![ev.into()],
        date: "2026-09-18".into(),
        board: "f100".into(),
        bin: "gust_x".into(),
        commit: COMMIT.into(),
        mapping: "m".into(),
        objects: objs,
        elf: Some(elf),
        verdict: None,
        sidecar: false,
    };
    let obj = |p: &str, h: &str| Object { path: p.into(), bytes: Bytes::Sha(h.into()) };
    let unk = || Bytes::Unknown("not recorded".into());
    let art = |id: &str, st: &str, text: &str| Art { id: id.into(), status: st.into(), text: text.into() };
    // The clean world: A relies on RESULTS-a (current), cites RESULTS-b as baseline.
    let base_runs = vec![
        run("a", "os/gust/silicon/RESULTS-a.md", vec![obj("drivers/w/w.o", H_NEW), obj("drivers/a/a.o", H_ADC)], unk()),
        run("b", "os/gust/silicon/RESULTS-b.md", vec![obj("drivers/w/w.o", H_OLD)], unk()),
        run("c", "os/gust/silicon/cap/README.md", vec![Object { path: String::new(), bytes: Bytes::None("native".into()) }], unk()),
    ];
    let base_arts = vec![art("VER-A", "verified", "see os/gust/silicon/RESULTS-a.md against RESULTS-b.md.")];
    let base_bl = vec![Baseline { artifact: "VER-A".into(), evidence: "os/gust/silicon/RESULTS-b.md".into(), reason: "pre-change".into() }];
    let today = parse_day("2026-12-12").unwrap_or(0);
    let j = |runs: &[Run], bl: &[Baseline], ex: &[Exception], arts: &[Art], tr: &[String]| {
        judge(&Input { runs, baselines: bl, exceptions: ex, tracked: tr, sha_of: &sha_of, artifacts: arts, today })
    };
    let rules = |r: &Report| r.fails.iter().map(|x| x.rule).collect::<Vec<_>>();

    let clean = j(&base_runs, &base_bl, &[], &base_arts, &tracked);
    ck("clean records: pass", clean.fails.is_empty());
    ck("clean records: the current run and the baseline are both listed as relied on", clean.relied.len() == 2);
    ck("a baseline with older bytes is not stale (b names H_OLD)", !rules(&clean).contains(&"stale-object"));

    // stale-object: the committed object moved on after the run (the VER-DRV-SILICON-001 shape).
    let mut stale = base_runs.clone();
    stale[0].objects[0] = obj("drivers/w/w.o", H_OLD);
    let r = j(&stale, &base_bl, &[], &base_arts, &tracked);
    ck("stale-object: run on older bytes than committed: fail", rules(&r) == vec!["stale-object"]);
    let mut gone = base_runs.clone();
    gone[0].objects.push(obj("drivers/gone.o", H_OLD));
    ck("stale-object: an object no longer committed: fail", rules(&j(&gone, &base_bl, &[], &base_arts, &tracked)) == vec!["stale-object"]);
    // ... and the same stale run relied on by NO closed artifact is not a failure.
    let open = vec![art("VER-A", "proposed", "see os/gust/silicon/RESULTS-a.md")];
    let r = j(&stale, &[], &[], &open, &tracked);
    ck("a stale run no closed artifact relies on: not a failure, but listed", r.fails.is_empty() && r.unrelied_stale.len() == 2);

    // no-hash: an unknown object, or a native image with an unknown ELF.
    let mut nohash = base_runs.clone();
    nohash[0].objects[1] = Object { path: "drivers/a/a.o".into(), bytes: unk() };
    ck("no-hash: a relied record with an unknown object: fail", rules(&j(&nohash, &base_bl, &[], &base_arts, &tracked)) == vec!["no-hash"]);
    let arts_c = vec![art("VER-C", "verified", "os/gust/silicon/cap/README.md"), base_arts[0].clone()];
    ck("no-hash: a relied native image whose ELF is unknown: fail", rules(&j(&base_runs, &base_bl, &[], &arts_c, &tracked)) == vec!["no-hash"]);
    let mut named_elf = base_runs.clone();
    named_elf[2].elf = Some(Bytes::Sha(H_OLD.into()));
    ck("the same native record naming its ELF: pass", j(&named_elf, &base_bl, &[], &arts_c, &tracked).fails.is_empty());
    let mut nobl = base_runs.clone();
    nobl[1].objects[0] = Object { path: "drivers/w/w.o".into(), bytes: unk() };
    ck("no-hash applies to a baseline too", rules(&j(&nobl, &base_bl, &[], &base_arts, &tracked)) == vec!["no-hash"]);

    // uncommitted-object
    let mut ext = base_runs.clone();
    ext[0].objects.push(obj("external/flag-on.o", H_OLD));
    ck("uncommitted-object: a relied run on an external object: fail", rules(&j(&ext, &base_bl, &[], &base_arts, &tracked)) == vec!["uncommitted-object"]);
    let mut od = base_runs.clone();
    od[0].objects.push(obj("OUT_DIR/x-placed.o", H_OLD));
    ck("an OUT_DIR object is named, not compared: pass", j(&od, &base_bl, &[], &base_arts, &tracked).fails.is_empty());

    // census / evidence-missing / duplicate-id
    let mut more = tracked.clone();
    more.push("os/gust/silicon/RESULTS-new.md".into());
    ck("unrecorded-evidence: a silicon results file no run names: fail", rules(&j(&base_runs, &base_bl, &[], &base_arts, &more)) == vec!["unrecorded-evidence"]);
    more.pop();
    more.push("os/gust/silicon/evidence/2026-12-12-f100-gust_x.toml".into());
    ck("records, scripts and the README are not evidence", j(&base_runs, &base_bl, &[], &base_arts, &more).fails.is_empty());
    let mut miss = base_runs.clone();
    miss[0].evidence.push("os/gust/silicon/RESULTS-gone.md".into());
    ck("evidence-missing: a run names an untracked file: fail", rules(&j(&miss, &base_bl, &[], &base_arts, &tracked)) == vec!["evidence-missing"]);
    let mut dup = base_runs.clone();
    dup[1].id = "a".into();
    ck("duplicate-id: fail", rules(&j(&dup, &base_bl, &[], &base_arts, &tracked)).contains(&"duplicate-id"));

    // baselines
    let bl_noreason = vec![Baseline { reason: " ".into(), ..base_bl[0].clone() }];
    ck("baseline: no reason: fail", rules(&j(&base_runs, &bl_noreason, &[], &base_arts, &tracked)) == vec!["baseline"]);
    let bl_unused = vec![base_bl[0].clone(), Baseline { artifact: "VER-Z".into(), evidence: "os/gust/silicon/RESULTS-b.md".into(), reason: "r".into() }];
    ck("baseline: not a reliance: fail", rules(&j(&base_runs, &bl_unused, &[], &base_arts, &tracked)) == vec!["baseline"]);
    let only_b = vec![art("VER-B", "verified", "baseline RESULTS-b.md")];
    let bl_b = vec![Baseline { artifact: "VER-B".into(), ..base_bl[0].clone() }];
    ck("baseline-only: an artifact standing on baselines alone: fail", rules(&j(&base_runs, &bl_b, &[], &only_b, &tracked)) == vec!["baseline-only"]);
    // Without the baseline declaration, citing RESULTS-b makes it a current reliance: stale.
    ck("an undeclared baseline is held to the current bytes: fail", rules(&j(&base_runs, &[], &[], &base_arts, &tracked)) == vec!["stale-object"]);

    // exceptions
    let exc = |rule: &str, cur: Option<&str>, expires: &str| Exception {
        run: "a".into(),
        rule: rule.into(),
        object: (rule == "stale-object").then(|| "drivers/w/w.o".into()),
        current_sha256: cur.map(String::from),
        reason: "owner decides".into(),
        issue: "pulseengine/gale#586".into(),
        expires: expires.into(),
    };
    let r = j(&stale, &base_bl, &[exc("stale-object", Some(H_NEW), "2027-01-31")], &base_arts, &tracked);
    ck("a matching stale exception: pass, and the stale run is printed", r.fails.is_empty() && r.excepted.len() == 1 && r.excepted[0].contains("EXCEPTED stale-object"));
    let r = j(&stale, &base_bl, &[exc("stale-object", Some(H_ADC), "2027-01-31")], &base_arts, &tracked);
    ck("exception: accepted bytes moved again (current_sha256 differs): finding + unused exception", rules(&r) == vec!["stale-object", "exception"]);
    let r = j(&stale, &base_bl, &[exc("stale-object", Some(H_NEW), "2026-12-11")], &base_arts, &tracked);
    ck("exception: expired: fail (and the finding stands)", rules(&r).contains(&"exception") && rules(&r).contains(&"stale-object"));
    let r = j(&stale, &base_bl, &[exc("stale-object", Some(H_NEW), "2027-06-14")], &base_arts, &tracked);
    ck("exception: more than 183 days out: fail", rules(&r).contains(&"exception"));
    let r = j(&stale, &base_bl, &[exc("stale-object", Some(H_NEW), "2027-06-13")], &base_arts, &tracked);
    ck("exception: exactly 183 days out: accepted", r.fails.is_empty());
    let mut noreason = exc("stale-object", Some(H_NEW), "2027-01-31");
    noreason.reason = String::new();
    ck("exception: no reason: fail", rules(&j(&stale, &base_bl, &[noreason], &base_arts, &tracked)).contains(&"exception"));
    let mut noissue = exc("stale-object", Some(H_NEW), "2027-01-31");
    noissue.issue = "soon".into();
    ck("exception: no issue: fail", rules(&j(&stale, &base_bl, &[noissue], &base_arts, &tracked)).contains(&"exception"));
    let r = j(&base_runs, &base_bl, &[exc("stale-object", Some(H_NEW), "2027-01-31")], &base_arts, &tracked);
    ck("exception: unused (nothing is stale): fail", rules(&r) == vec!["exception"]);
    let mut other_rule = exc("no-hash", None, "2027-01-31");
    other_rule.rule = "unrecorded-evidence".into();
    ck("exception: a rule that cannot be excepted: fail", rules(&j(&base_runs, &base_bl, &[other_rule], &base_arts, &tracked)).contains(&"exception"));
    let r = j(&nohash, &base_bl, &[exc("no-hash", None, "2027-01-31")], &base_arts, &tracked);
    ck("a matching no-hash exception: pass, printed", r.fails.is_empty() && r.excepted.len() == 1);

    // reliance spelling
    ck("mentions: a whole path", mentions("see os/gust/silicon/RESULTS-a.md.", "os/gust/silicon/RESULTS-a.md"));
    ck("mentions: a longer (old) path still names the file", mentions("benches/gust/silicon/RESULTS-a.md", "silicon/RESULTS-a.md"));
    ck("mentions: not a longer file name", !mentions("RESULTS-wdg-f100.md", "f100.md") && !mentions("RESULTS-f100.md.bak2", "RESULTS-f100.md.bak"));
    ck("mentions: not a prefix of a longer name", !mentions("xRESULTS-a.md", "RESULTS-a.md"));
    ck("spellings: a shared file name is not a spelling", !spellings("os/gust/silicon/cap/README.md", &tracked).contains(&"README.md".to_string()));
    ck("spellings: a unique file name is", spellings("os/gust/silicon/RESULTS-a.md", &tracked).contains(&"RESULTS-a.md".to_string()));
    let not_closed = vec![art("VER-A", "implemented", "os/gust/silicon/RESULTS-a.md")];
    ck("an artifact that is not closed relies on nothing", j(&stale, &[], &[], &not_closed, &tracked).relied.is_empty());

    // An escaped reference in the store's JSON still names the file (review finding 1):
    // through art_from_json, the same path run() takes.
    for (what, raw) in [
        ("\\n", r#"{"id":"VER-A","status":"verified","description":"line one\nRESULTS-a.md"}"#),
        ("\\t", r#"{"id":"VER-A","status":"verified","description":"x\tos/gust/silicon/RESULTS-a.md"}"#),
        ("\\/", r#"{"id":"VER-A","status":"verified","description":"os\/gust\/silicon\/RESULTS-a.md"}"#),
        ("\\u", r#"{"id":"VER-A","status":"verified","description":"RESULTS-a.md and RESULTS-a.md"}"#),
    ] {
        let arts = vec![art_from_json(raw)];
        ck(
            &format!("an artifact naming RESULTS-a.md behind a JSON {what} escape relies on it (stale: fail)"),
            arts[0].id == "VER-A" && rules(&j(&stale, &[], &[], &arts, &tracked)).contains(&"stale-object"),
        );
    }
    ck("json_strings: a surrogate pair decodes", json_strings(r#""😀""#) == "\u{1F600}\n");
    ck("json_strings: a lone surrogate is not a letter", json_strings(r#""\ud800x""#) == "\u{FFFD}x\n");

    // verdicts (review finding 3): a closed artifact on a FAIL or REFUSED run fails, with
    // current hashes, and no exception can cover it.
    for v in ["FAIL", "REFUSED"] {
        let mut failed = base_runs.clone();
        failed[0].verdict = Some(v.into());
        ck(&format!("failed-run: a relied run whose verdict is {v}: fail"), rules(&j(&failed, &base_bl, &[], &base_arts, &tracked)) == vec!["failed-run"]);
        let mut ex = exc("no-hash", None, "2027-01-31");
        ex.rule = "failed-run".into();
        ck(&format!("failed-run ({v}) cannot be excepted"), rules(&j(&failed, &base_bl, &[ex], &base_arts, &tracked)).contains(&"failed-run"));
        let mut bl_failed = base_runs.clone();
        bl_failed[1].verdict = Some(v.into());
        ck(&format!("failed-run: a relied BASELINE whose verdict is {v}: fail"), rules(&j(&bl_failed, &base_bl, &[], &base_arts, &tracked)) == vec!["failed-run"]);
    }
    let mut passed = base_runs.clone();
    passed[0].verdict = Some("PASS".into());
    let r = j(&passed, &base_bl, &[], &base_arts, &tracked);
    ck("a relied PASS run: pass, verdict printed", r.fails.is_empty() && r.relied.iter().any(|l| l.contains("verdict PASS")));
    let mut side = base_runs.clone();
    side[2].sidecar = true;
    ck("no-verdict: a per-run sidecar record with no verdict: fail", rules(&j(&side, &base_bl, &[], &base_arts, &tracked)) == vec!["no-verdict"]);
    side[2].verdict = Some("PASS".into());
    ck("the same sidecar with a verdict: pass", j(&side, &base_bl, &[], &base_arts, &tracked).fails.is_empty());

    // parser
    let good = format!(
        "[[run]]\nid = \"x\"\nevidence = \"e\"\ndate = \"2026-09-18\"\nboard = \"f100\"\nbin = \"b\"\ncommit = \"{COMMIT}\"\nmapping = \"m\"\nobject = \"drivers/w/w.o {H_OLD}\"\nelf_sha256 = \"unknown: not recorded\"\n"
    );
    ck("parser: well-formed", parse_records(&good).map(|(r, _)| r.len()) == Ok(1));
    ck("parser: missing key refused", parse_records(&good.replace("mapping = \"m\"\n", "")).is_err());
    ck("parser: unknown key refused", parse_records(&format!("{good}bogus = \"1\"\n")).is_err());
    ck("parser: repeated single key refused", parse_records(&format!("{good}date = \"2026-09-19\"\n")).is_err());
    ck("parser: repeated object accepted", parse_records(&format!("{good}object = \"drivers/a/a.o {H_ADC}\"\n")).is_ok());
    ck("parser: malformed hash refused", parse_records(&good.replace(H_OLD, "abc")).is_err());
    ck("parser: `unknown:` without a reason refused", parse_records(&good.replace("unknown: not recorded", "unknown:")).is_err());
    ck("parser: short commit refused", parse_records(&good.replace(COMMIT, "0123456")).is_err());
    ck("parser: `unknown: why` commit accepted", parse_records(&good.replace(COMMIT, "unknown: no record")).is_ok());
    ck("parser: impossible date refused", parse_records(&good.replace("2026-09-18", "2026-02-30")).is_err());
    ck(
        "parser: a named object with `none:` refused (review finding 2)",
        parse_records(&good.replace(&format!("drivers/w/w.o {H_OLD}"), "drivers/w/w.o none: x")).is_err(),
    );
    ck("parser: `none:` beside a named object refused", parse_records(&format!("{good}object = \"none: native\"\n")).is_err());
    ck("parser: unknown table refused", parse_records("[[runs]]\n").is_err());
    ck("parser: unquoted value refused", parse_records("[[run]]\nid = x\n").is_err());
    ck(
        "parser: exceptions",
        parse_exceptions("[[exception]]\nrun = \"a\"\nrule = \"no-hash\"\nreason = \"r\"\nissue = \"#1\"\nexpires = \"2027-01-01\"\n").map(|v| v.len()) == Ok(1),
    );
    ck("sha256 implementation matches FIPS 180-4 vectors", crate::sha256::self_check());
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_planted_case_is_caught() {
        let mut wrong = Vec::new();
        super::checks(&mut |what: &str, got: bool| {
            if !got {
                wrong.push(what.to_string());
            }
        });
        assert!(wrong.is_empty(), "self-test cases wrong: {wrong:?}");
    }
}
