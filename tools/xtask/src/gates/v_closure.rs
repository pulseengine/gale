//! V-closure: a requirement's status and its verification agree, through the
//! links, in both directions (gale#586 item 5).
//!
//! Ported from `tools/check-v-closure.py` (v0.6.0 / D3). That script paired a
//! requirement with its verification by NAME (`REQ-FOO-001` <-> `VER-FOO-001`)
//! and checked one direction: a `verified` VER whose REQ is not `verified` is
//! drift. It never looked at a link, so it could not see a requirement marked
//! `verified` with no verification at all (REQ-HONESTY-TCB-001 and
//! DD-OS-DELIVERY-001 were exactly that), nor a VER whose `verifies` link
//! points somewhere other than the REQ its name pairs it with.
//!
//! The store is read through rivet (`rivet query --format json --limit`), never
//! by parsing the YAML here. rivet paginates silently at 100, so the query
//! passes a limit far above the store and the gate REFUSES unless the number of
//! artifacts read equals `rivet stats`' total (the positive control: a short
//! read cannot pass as a clean one). The rivet binary is `$RIVET` if set, else
//! `varve which rivet`; there is no PATH fallback, because the bare `rivet` on a
//! developer's PATH can be any version.
//!
//! # Terms (from the schemas: aspice.yaml's verification measures and its
//! `verifies` link, common.yaml's statuses)
//!
//! * A SPECIFICATION is an artifact of a type the schema gives a verification
//!   measure for: `sw-req` (sw-verification), `system-req` (sys-verification,
//!   sys-integration-verification), `sw-arch-component`
//!   (sw-integration-verification), `sw-detail-design` (unit-verification).
//!   `stakeholder-req` is not one: no measure in the schema verifies it.
//! * A VERIFIER of X is an artifact of one of the five verification-measure
//!   types (`unit-verification`, `sw-integration-verification`,
//!   `sw-verification`, `sys-integration-verification`, `sys-verification`)
//!   with a `verifies` link to X. Other artifacts that carry a `verifies` link
//!   (a `finding`, today) are not verifiers: a finding is not a measure.
//! * X's V is CLOSED when X has at least one verifier and every verifier of X
//!   is closed (`verified`, `released` or `accepted`).
//!
//! # Rules (each failure names the artifact(s))
//!
//! * `legacy-pair` -- the old script's rule, unchanged: if `REQ-X` and `VER-X`
//!   both exist and `VER-X` is `verified`, `REQ-X` must be `verified`. Kept
//!   verbatim (and held equal to the script by the equivalence test) so the
//!   port cannot pass anything the script failed.
//! * `pair-unlinked` -- if `REQ-X` and `VER-X` both exist, `VER-X` must carry
//!   `verifies -> REQ-X`. A name pairing the links do not back is the
//!   one-direction check the script accepted.
//! * `no-verifier` (requirement -> verification) -- a specification whose
//!   status is `implemented` or `verified` has at least one verifier.
//! * `no-closed-verifier` -- a `verified` specification has at least one
//!   verifier that is closed: `verified`, `released` or `accepted` (the set
//!   `rivet verify` counts).
//! * `lags-closed-v` (verification -> requirement) -- a specification whose V is
//!   closed is itself `verified`. The old rule, through links rather than names.
//! * `dangling` -- every `verifies` link from a verifier targets an artifact
//!   that exists.
//! * `not-a-specification` -- and that artifact is a specification.
//! * `verified-against-unapproved` -- a closed verifier does not target a
//!   specification that is still `draft` or `proposed`: verification closed
//!   against a requirement nobody has approved contradicts it.
//!
//! A deliberate difference from `rivet verify`: rivet also accepts a
//! `// rivet: verifies <ID>` source marker as evidence. This gate does not. A
//! marker names a test function; it has no status, method or description a
//! reviewer can hold against the requirement. The store's own pattern is a
//! marker on the gate pointing at a VER artifact, and the VER artifact
//! verifying the requirement (VER-HONESTY-LEDGER-GATE-001 and its siblings).
//!
//! What this does NOT check: whether a verifier's evidence is real (that is
//! each gate's own job), link-type/target-type agreement beyond the above
//! (`rivet validate` does), or anything about `verified-on`. Nor whether the
//! verifiers cover every clause of a requirement: `lags-closed-v` sees only the
//! measures that are linked, so a clause no measure verifies leaves the V
//! looking closed. The remedy is to record that clause's measure, open.
//!
//! `cargo xtask v-closure --legacy [--list] [--dir DIR]` prints exactly what
//! the old script prints (same text, same exit codes 0/1), for the equivalence
//! test (tests/v_closure_equivalence.rs). `--dir` runs on a store other than
//! the repository's (a fixture).

use crate::gates::criticality_axis::{field, objects};
use crate::verdict::{Verdict, EXIT_FAIL, EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const NAME: &str = "v-closure";

/// Far above the store (1,168 artifacts at the port); a read of exactly this
/// many is refused as possibly truncated.
const QUERY_LIMIT: usize = 1_000_000;

const VERIFIER_TYPES: &[&str] = &[
    "unit-verification",
    "sw-integration-verification",
    "sw-verification",
    "sys-integration-verification",
    "sys-verification",
];
const SPEC_TYPES: &[&str] = &[
    "sw-req",
    "system-req",
    "sw-arch-component",
    "sw-detail-design",
];
/// Statuses that claim the work is done, so a verifier must exist.
const CLAIMS_DONE: &[&str] = &["implemented", "verified"];
const UNAPPROVED: &[&str] = &["draft", "proposed"];
/// A verifier in one of these states counts as closed evidence: the set `rivet
/// verify` counts (verified, or released/accepted).
const CLOSED: &[&str] = &["verified", "released", "accepted"];
fn closed(a: &Art) -> bool {
    CLOSED.contains(&a.status.as_str())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Art {
    pub id: String,
    pub ty: String,
    pub status: String,
    /// (link type, target id)
    pub links: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// reading the store through rivet
// ---------------------------------------------------------------------------

/// `$RIVET`, else the varve pin (resolved in the repository). No PATH fallback.
fn rivet_bin() -> Result<(PathBuf, String), String> {
    if let Some(p) = std::env::var_os("RIVET") {
        let p = PathBuf::from(p);
        if !p.is_file() {
            return Err(format!("$RIVET is {}, which is not a file", p.display()));
        }
        let v = Command::new(&p)
            .arg("--version")
            .output()
            .map_err(|e| format!("{}: {e}", p.display()))?;
        let first = String::from_utf8_lossy(&v.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if !v.status.success() || !first.starts_with("rivet") {
            return Err(format!(
                "$RIVET ({}) does not answer --version as rivet (got {first:?})",
                p.display()
            ));
        }
        return Ok((p, first));
    }
    let root = crate::repo_root().ok_or("not a git repository, and $RIVET is not set")?;
    crate::two_tenant::pinned(&root, "rivet")
}

fn rivet(bin: &Path, dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("cannot run rivet: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`rivet {}` failed ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A top-level scalar (number, bool, null) of one JSON object, as raw text.
/// `field` returns strings and containers only.
fn top_scalar(obj: &str, key: &str) -> Option<String> {
    let b = obj.as_bytes();
    let (mut depth, mut i) = (0usize, 0usize);
    let (mut in_str, mut esc, mut start) = (false, false, 0usize);
    while i < b.len() {
        let c = b[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
                let rest = obj[i + 1..].trim_start();
                if depth == 1 && rest.starts_with(':') && &obj[start + 1..i] == key {
                    let v = rest[1..].trim_start();
                    let end = v.find([',', '}', ']', '\n']).unwrap_or(v.len());
                    return Some(v[..end].trim().to_string());
                }
            }
        } else {
            match c {
                b'"' => {
                    in_str = true;
                    start = i;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Artifacts out of `rivet query --format json`.
pub fn parse_query(json: &str) -> Result<Vec<Art>, String> {
    if top_scalar(json, "truncated").as_deref() != Some("false") {
        return Err(
            "rivet query did not report `truncated: false` -- the read may be short".into(),
        );
    }
    let arts: Vec<Art> = objects(&field(json, "artifacts"))
        .iter()
        .map(|o| Art {
            id: field(o, "id"),
            ty: field(o, "type"),
            status: field(o, "status"),
            links: objects(&field(o, "links"))
                .iter()
                .map(|l| (field(l, "type"), field(l, "target")))
                .collect(),
        })
        .collect();
    if let Some(a) = arts.iter().find(|a| a.id.is_empty()) {
        return Err(format!("an artifact with no id in rivet's output ({a:?})"));
    }
    Ok(arts)
}

/// The whole store, with the positive control: as many artifacts as
/// `rivet stats` counts, and not zero.
pub fn load(dir: &Path) -> Result<(Vec<Art>, String), String> {
    let (q, total, version) = query_store(dir)?;
    let arts = parse_query(&q)?;
    whole_store(arts.len(), total)?;
    Ok((arts, version))
}

/// Every artifact as its raw JSON object (description, fields and all), under the
/// same positive control as [`load`]. For gates that read an artifact's text, not
/// only its links (silicon-evidence).
pub(crate) fn load_objects(dir: &Path) -> Result<(Vec<String>, String), String> {
    let (q, total, version) = query_store(dir)?;
    if top_scalar(&q, "truncated").as_deref() != Some("false") {
        return Err(
            "rivet query did not report `truncated: false` -- the read may be short".into(),
        );
    }
    let objs = objects(&field(&q, "artifacts"));
    if let Some(o) = objs.iter().find(|o| field(o, "id").is_empty()) {
        return Err(format!("an artifact with no id in rivet's output ({o})"));
    }
    whole_store(objs.len(), total)?;
    Ok((objs, version))
}

/// (`rivet query` JSON, `rivet stats` total, rivet version).
fn query_store(dir: &Path) -> Result<(String, usize, String), String> {
    let (bin, version) = rivet_bin()?;
    let limit = QUERY_LIMIT.to_string();
    let q = rivet(
        &bin,
        dir,
        &[
            "query",
            r#"(!= id "")"#,
            "--format",
            "json",
            "--limit",
            &limit,
        ],
    )?;
    let s = rivet(&bin, dir, &["stats", "--format", "json"])?;
    let total: usize = top_scalar(&s, "total")
        .and_then(|t| t.parse().ok())
        .ok_or("`rivet stats --format json` has no numeric total")?;
    Ok((q, total, version))
}

/// The positive control: a read of zero, of the limit, or of other than the
/// store's total is not the store.
fn whole_store(read: usize, total: usize) -> Result<(), String> {
    if read == 0 {
        return Err("rivet returned no artifacts -- the check would be vacuous".into());
    }
    if read >= QUERY_LIMIT || read != total {
        return Err(format!(
            "rivet query returned {read} artifacts but rivet stats counts {total} -- the read is not the store"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// the old rule, verbatim (the equivalence oracle's subject)
// ---------------------------------------------------------------------------

/// (req, ver, req status, ver status) for every REQ-* with a same-named VER-*,
/// sorted by req id -- the script's `pairs`.
pub fn legacy_pairs(arts: &[Art]) -> Vec<(String, String, String, String)> {
    let status: BTreeMap<&str, &str> = arts
        .iter()
        .map(|a| (a.id.as_str(), a.status.as_str()))
        .collect();
    let mut out = Vec::new();
    for (id, st) in &status {
        if let Some(rest) = id.strip_prefix("REQ-") {
            let ver = format!("VER-{rest}");
            if let Some(vs) = status.get(ver.as_str()) {
                out.push((id.to_string(), ver, st.to_string(), vs.to_string()));
            }
        }
    }
    out
}

/// The script's stdout and exit code, for `--list` or the gate.
pub fn legacy_render(arts: &[Art], list: bool) -> (String, i32) {
    let listed = legacy_pairs(arts);
    let mut s = String::new();
    if list {
        for (r, v, rs, vs) in &listed {
            s.push_str(&format!("{rs:12} {r:26} <- {vs:12} {v}\n"));
        }
        return (s, EXIT_PASS);
    }
    let drift: Vec<_> = listed
        .iter()
        .filter(|p| p.3 == "verified" && p.2 != "verified")
        .collect();
    if !drift.is_empty() {
        s.push_str("Traceability drift — requirement status lags its closed V:\n\n");
        for (r, v, rs, _) in &drift {
            s.push_str(&format!("  {r:26} is '{rs}' but {v} is 'verified'\n"));
        }
        s.push_str(&format!(
            "\n{} requirement(s) whose V is closed still read as not-done, so the\n\
             release-completeness gate misreports them. Promote each to 'verified' (or, if the\n\
             V should not have been closed, fix the VER artifact instead).\n",
            drift.len()
        ));
        return (s, EXIT_FAIL);
    }
    s.push_str(&format!(
        "V-closure traceability: OK — {} REQ/VER pairs, no requirement lags its closed V.\n",
        listed.len()
    ));
    (s, EXIT_PASS)
}

// ---------------------------------------------------------------------------
// the rules, through links
// ---------------------------------------------------------------------------

pub struct Report {
    pub failures: Vec<String>,
    pub pairs: usize,
    pub verifiers: usize,
    pub verifies_links: usize,
    pub done_specs: usize,
}

pub fn judge(arts: &[Art]) -> Report {
    let by: BTreeMap<&str, &Art> = arts.iter().map(|a| (a.id.as_str(), a)).collect();
    let is_spec = |a: &Art| SPEC_TYPES.contains(&a.ty.as_str());
    let is_verifier = |a: &Art| VERIFIER_TYPES.contains(&a.ty.as_str());
    let mut fails: Vec<String> = Vec::new();

    // target id -> verifiers of it
    let mut verifiers_of: BTreeMap<&str, Vec<&Art>> = BTreeMap::new();
    let mut n_links = 0usize;
    let mut n_verifiers = 0usize;
    for v in arts.iter().filter(|a| is_verifier(a)) {
        n_verifiers += 1;
        let mut seen = BTreeSet::new();
        for (lt, tgt) in &v.links {
            if lt != "verifies" || !seen.insert(tgt.as_str()) {
                continue;
            }
            n_links += 1;
            verifiers_of.entry(tgt.as_str()).or_default().push(v);
            match by.get(tgt.as_str()) {
                None => fails.push(format!(
                    "dangling: {} verifies {tgt}, which does not exist",
                    v.id
                )),
                Some(t) if !is_spec(t) => fails.push(format!(
                    "not-a-specification: {} verifies {tgt}, a '{}' (verifiable types: {})",
                    v.id,
                    t.ty,
                    SPEC_TYPES.join(", ")
                )),
                Some(t) => {
                    if closed(v) && UNAPPROVED.contains(&t.status.as_str()) {
                        fails.push(format!(
                            "verified-against-unapproved: {} is '{}' but the {tgt} it verifies is '{}'",
                            v.id, v.status, t.status
                        ));
                    }
                }
            }
        }
    }

    let mut n_done = 0usize;
    for s in arts.iter().filter(|a| is_spec(a)) {
        let vs: &[&Art] = verifiers_of
            .get(s.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let names = || {
            vs.iter()
                .map(|v| format!("{} '{}'", v.id, v.status))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if CLAIMS_DONE.contains(&s.status.as_str()) {
            n_done += 1;
            if vs.is_empty() {
                fails.push(format!(
                    "no-verifier: {} ({}) is '{}' but no verification measure links `verifies` to it",
                    s.id, s.ty, s.status
                ));
                continue;
            }
        }
        if s.status == "verified" && !vs.iter().any(|v| closed(v)) {
            fails.push(format!(
                "no-closed-verifier: {} is 'verified' but none of its verifiers is verified, released or accepted: {}",
                s.id,
                names()
            ));
        }
        if s.status != "verified" && !vs.is_empty() && vs.iter().all(|v| closed(v)) {
            fails.push(format!(
                "lags-closed-v: {} is '{}' but every verifier of it is closed: {} (promote it, or link the measure for the part still open)",
                s.id,
                s.status,
                names()
            ));
        }
    }

    let pairs = legacy_pairs(arts);
    for (r, v, rs, vs) in &pairs {
        if vs == "verified" && rs != "verified" {
            fails.push(format!("legacy-pair: {r} is '{rs}' but {v} is 'verified'"));
        }
        let linked = by
            .get(v.as_str())
            .is_some_and(|va| va.links.iter().any(|(lt, t)| lt == "verifies" && t == r));
        if !linked {
            fails.push(format!(
                "pair-unlinked: {v} pairs with {r} by name but has no `verifies -> {r}` link"
            ));
        }
    }

    Report {
        failures: fails,
        pairs: pairs.len(),
        verifiers: n_verifiers,
        verifies_links: n_links,
        done_specs: n_done,
    }
}

fn verdict_of(arts: &[Art], header: Vec<String>) -> Verdict {
    let r = judge(arts);
    let mut lines = header;
    lines.push(format!(
        "{} verification measures, {} `verifies` links, {} specifications claiming implemented/verified, {} REQ/VER name pairs",
        r.verifiers, r.verifies_links, r.done_specs, r.pairs
    ));
    if r.failures.is_empty() {
        lines.push("every claimed-done specification has a verifier, every closed V has a verified specification, every link lands".into());
        Verdict::Pass(lines)
    } else {
        let n = r.failures.len();
        lines.extend(r.failures.into_iter().map(|f| format!("FAIL {f}")));
        lines.push(format!("{n} V-closure finding(s)"));
        lines.push("each finding is fixed in the store: link the existing verifier, record the missing measure, or state the status the evidence supports (rules: tools/xtask/src/gates/v_closure.rs)".into());
        Verdict::Fail(lines)
    }
}

pub fn run_dir(dir: &Path) -> Verdict {
    match load(dir) {
        Ok((arts, version)) => verdict_of(
            &arts,
            vec![format!(
                "{} artifacts read through {version} (= rivet stats total)",
                arts.len()
            )],
        ),
        Err(e) => Verdict::Refused(e),
    }
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    run_dir(repo)
}

/// `xtask v-closure [--legacy [--list]] [--dir DIR]`.
pub fn cmd(args: &[String]) -> i32 {
    let (mut legacy, mut list, mut dir) = (false, false, None::<PathBuf>);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--legacy" => legacy = true,
            "--list" => list = true,
            "--dir" => match it.next() {
                Some(d) => dir = Some(PathBuf::from(d)),
                None => {
                    eprintln!("xtask: --dir needs a path");
                    return EXIT_USAGE;
                }
            },
            other => {
                eprintln!(
                    "xtask: unknown argument '{other}' to v-closure (--legacy, --list, --dir DIR)"
                );
                return EXIT_USAGE;
            }
        }
    }
    if list && !legacy {
        eprintln!("xtask: --list is the old script's listing; it needs --legacy");
        return EXIT_USAGE;
    }
    let Some(dir) = dir.or_else(crate::repo_root) else {
        eprintln!("xtask: not a git repository (pass --dir)");
        return EXIT_USAGE;
    };
    if legacy {
        return match load(&dir) {
            Ok((arts, _)) => {
                let (out, code) = legacy_render(&arts, list);
                print!("{out}");
                code
            }
            Err(e) => {
                eprintln!("xtask: {e}");
                EXIT_REFUSED
            }
        };
    }
    let v = run_dir(&dir);
    println!("{NAME} gate:");
    println!("{v}");
    v.code()
}

// ---------------------------------------------------------------------------
// self-test: planted stores, in memory
// ---------------------------------------------------------------------------

fn art(id: &str, ty: &str, status: &str, verifies: &[&str]) -> Art {
    Art {
        id: id.into(),
        ty: ty.into(),
        status: status.into(),
        links: verifies
            .iter()
            .map(|t| ("verifies".to_string(), t.to_string()))
            .collect(),
    }
}

/// A clean store: every rule satisfied, including an honest partial V.
fn clean() -> Vec<Art> {
    vec![
        art("REQ-A-001", "sw-req", "verified", &[]),
        art("VER-A-001", "sw-verification", "verified", &["REQ-A-001"]),
        // implemented, V partly closed: honest, passes. (Not named VER-B-001:
        // the old name rule would call this drift, and the port keeps it.)
        art("REQ-B-001", "sw-req", "implemented", &[]),
        art("SWV-B-001", "sw-verification", "verified", &["REQ-B-001"]),
        art("SWV-B-002", "sw-verification", "proposed", &["REQ-B-001"]),
        // approved with no verifier: not claimed done, passes.
        art("REQ-C-001", "sw-req", "approved", &[]),
        art("DD-C-001", "sw-detail-design", "verified", &[]),
        art("UV-C-001", "unit-verification", "verified", &["DD-C-001"]),
        // a finding's `verifies` is not a verifier, and is not checked as one.
        art("FND-1", "finding", "active", &["REQ-C-001"]),
        art("STKH-1", "stakeholder-req", "verified", &[]),
    ]
}

fn fails_with(arts: &[Art], needles: &[&str]) -> bool {
    let r = judge(arts);
    !r.failures.is_empty()
        && needles
            .iter()
            .all(|n| r.failures.iter().any(|f| f.contains(n)))
}

fn legacy_passes(arts: &[Art]) -> bool {
    legacy_render(arts, false).1 == EXIT_PASS
}

pub fn self_test(_repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        if !got {
            broken = true;
        }
    };

    let c = clean();
    let r = judge(&c);
    ck(
        "clean control passes (and the old rule passes it)",
        r.failures.is_empty() && legacy_passes(&c),
    );
    ck(
        "the clean control is not vacuous (4 verifiers, 4 links, 3 claimed-done specs, 1 pair)",
        (r.verifiers, r.verifies_links, r.done_specs, r.pairs) == (4, 4, 3, 1),
    );

    let mut s = clean();
    s.push(art("REQ-NOV-001", "sw-req", "verified", &[]));
    ck(
        "a verified requirement with no verifier fails, named",
        fails_with(&s, &["no-verifier: REQ-NOV-001"]),
    );
    ck("... and the old rule accepted it", legacy_passes(&s));

    let mut s = clean();
    s.push(art("DD-NOV-001", "sw-detail-design", "implemented", &[]));
    ck(
        "an implemented design with no verifier fails, named",
        fails_with(&s, &["no-verifier: DD-NOV-001"]),
    );

    let mut s = clean();
    s.push(art(
        "VER-GHOST-001",
        "sw-verification",
        "verified",
        &["REQ-NOPE-001"],
    ));
    ck(
        "a verifier linking a nonexistent requirement fails, named",
        fails_with(&s, &["dangling: VER-GHOST-001 verifies REQ-NOPE-001"]),
    );
    ck("... and the old rule accepted it", legacy_passes(&s));

    let mut s = clean();
    s.push(art("VER-X-001", "sw-verification", "verified", &["STKH-1"]));
    ck(
        "a verifier linking a non-specification fails",
        fails_with(&s, &["not-a-specification: VER-X-001"]),
    );

    // The script's one direction: REQ-P/VER-P pair by name, both verified, so
    // the script is satisfied. But VER-P verifies REQ-A, not REQ-P: REQ-P has
    // no verification at all.
    let mut s = clean();
    s.push(art("REQ-P-001", "sw-req", "verified", &[]));
    s.push(art(
        "VER-P-001",
        "sw-verification",
        "verified",
        &["REQ-A-001"],
    ));
    ck(
        "a name pairing the links contradict: the old rule accepted it",
        legacy_passes(&s),
    );
    ck(
        "... and it fails, naming the pair and the unverified requirement",
        fails_with(
            &s,
            &[
                "pair-unlinked: VER-P-001 pairs with REQ-P-001",
                "no-verifier: REQ-P-001",
            ],
        ),
    );

    // The old rule, through links: a closed V under a different name.
    let mut s = clean();
    s.push(art("REQ-L-001", "sw-req", "implemented", &[]));
    s.push(art(
        "VER-OTHER-001",
        "sw-verification",
        "verified",
        &["REQ-L-001"],
    ));
    ck(
        "a closed V the name pairing cannot see: the old rule accepted it",
        legacy_passes(&s),
    );
    ck(
        "... and it fails as lagging",
        fails_with(&s, &["lags-closed-v: REQ-L-001"]),
    );

    let mut s = clean();
    s.push(art("REQ-O-001", "sw-req", "verified", &[]));
    s.push(art(
        "VER-O-001",
        "sw-verification",
        "proposed",
        &["REQ-O-001"],
    ));
    ck(
        "a verified requirement whose only verifier is open fails",
        fails_with(&s, &["no-closed-verifier: REQ-O-001"]),
    );

    let mut s = clean();
    s.push(art("REQ-R-001", "sw-req", "verified", &[]));
    s.push(art(
        "SWV-R-001",
        "sw-verification",
        "released",
        &["REQ-R-001"],
    ));
    ck(
        "a released verifier counts as closed evidence (rivet verify's set)",
        judge(&s).failures.is_empty(),
    );

    let mut s = clean();
    s.push(art("REQ-D-001", "sw-req", "draft", &[]));
    s.push(art(
        "VER-D-001",
        "sw-verification",
        "verified",
        &["REQ-D-001"],
    ));
    s.push(art(
        "VER-D-002",
        "sw-verification",
        "proposed",
        &["REQ-D-001"],
    ));
    ck(
        "verification closed against a draft requirement fails",
        fails_with(&s, &["verified-against-unapproved: VER-D-001"]),
    );

    // The old rule is still enforced (the port cannot weaken it).
    let mut s = clean();
    s.push(art("REQ-G-001", "sw-req", "implemented", &[]));
    s.push(art(
        "VER-G-001",
        "sw-verification",
        "verified",
        &["REQ-G-001"],
    ));
    s.push(art(
        "VER-G-002",
        "sw-verification",
        "proposed",
        &["REQ-G-001"],
    ));
    ck(
        "the old rule's drift fails in the port's legacy rule and in the script's text",
        fails_with(&s, &["legacy-pair: REQ-G-001"])
            && !legacy_passes(&s)
            && legacy_render(&s, false).0.contains("REQ-G-001"),
    );

    // The rivet reader: the shape rivet emits, and its refusals.
    let q = r#"{
  "artifacts": [
    {"description": "a \"quoted\" {brace} [x]", "id": "REQ-J-001", "links": [], "status": "verified", "tags": [], "title": "t", "type": "sw-req"},
    {"description": "", "id": "VER-J-001", "links": [{"target": "REQ-J-001", "type": "verifies"}, {"target": "SYS-1", "type": "related-to"}], "status": "verified", "tags": ["a"], "title": "v", "type": "sw-verification"}
  ],
  "command": "query", "count": 2, "filter": "x", "total": 2, "truncated": false
}"#;
    let parsed = parse_query(q);
    ck(
        "the reader reads rivet's query JSON (links, quoted braces in a description)",
        parsed.as_ref().is_ok_and(|a| {
            a.len() == 2
                && a[1].links
                    == vec![
                        ("verifies".to_string(), "REQ-J-001".to_string()),
                        ("related-to".to_string(), "SYS-1".to_string()),
                    ]
                && a[0].status == "verified"
                && a[0].ty == "sw-req"
        }),
    );
    ck(
        "a truncated query is refused",
        parse_query(&q.replace("\"truncated\": false", "\"truncated\": true")).is_err(),
    );
    ck(
        "a query with no truncated field is refused",
        parse_query(&q.replace("\"truncated\": false", "\"x\": 1")).is_err(),
    );
    ck(
        "top-level scalars are read at depth 1 only",
        top_scalar(r#"{"a": {"total": 9}, "total": 3}"#, "total").as_deref() == Some("3"),
    );

    if broken {
        lines.push("the V-closure rules or the rivet reader are broken".into());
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
