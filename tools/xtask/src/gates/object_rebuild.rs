//! Every object binaries.toml records as fresh is rebuilt from source on the pin,
//! and the rebuild is the committed bytes (gale#506; owner decision 2026-12-04,
//! option ci-rebuild).
//!
//! object-freshness checks a RECORD: an object's bytes, its inputs and the pin
//! agree with binaries.toml. A record can be re-taken without a rebuild, and a
//! builder can stop working while the record stays true (all three os-node
//! builders had, gale#506). This gate is the other half: it runs each fresh
//! object's builder into a scratch directory and compares what it writes with
//! the committed object, byte for byte. It replaces the git-date cross-check
//! object-freshness used to run, which could not pass a byte-identical rebuild
//! (no new object commit after an input commit reads as "not rebuilt").
//!
//! The set is DERIVED, not listed: every binaries.toml entry with freshness
//! fields and no `stale_` fields. Each must have a recipe below; a fresh claim
//! without one FAILS here and in object-freshness, so no object can lose its
//! rebuild evidence and still read fresh. Gated objects with no recipe are in
//! NOT_REBUILDABLE with the reason, and must be known-stale.
//!
//! FAIL when a builder exits non-zero (other than a marked 3, below), writes no
//! object, writes bytes that differ from the committed object, changes any
//! committed binary in place (bytes or mtime of a binaries.toml path), or writes
//! into a `target/` directory under drivers/ (a builder must build in its own
//! scratch target dir: an in-tree one can feed a stale core into the output);
//! when a fresh claim has no recipe; when a KNOWN-STALE object is not listed in
//! NOT_REBUILDABLE with a reason (known-stale is not an opt-out for an object
//! that has a recipe); or when build-crate-object.sh's crate list, CRATE_RECIPES
//! and the crate-adjacent objects binaries.toml records as fresh are not one set.
//!
//! REFUSE when a builder exits 3 AND wrote the refusal marker the gate names in
//! GALE_REBUILD_REFUSAL: that is every builder's `pinned()` saying "the varve pin
//! does not resolve a tool", so the gate could not build and says nothing about
//! the object. Exit 3 alone is not enough: the builders run under `set -e`, so any
//! tool in them that exits 3 would read the same; without the marker it is a FAIL.
//! Every builder is run and every finding reported; the verdict is FAIL if any
//! failure was found, else REFUSE if any builder refused, else PASS. A refusal is
//! never a pass.
//!
//! The builders run with RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS, CARGO_BUILD_RUSTFLAGS,
//! RUSTC_WRAPPER, RUSTC_WORKSPACE_WRAPPER, CARGO_BUILD_RUSTC_WRAPPER,
//! CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR and RUSTUP_TOOLCHAIN removed from the
//! environment. Stated blind spot: cargo config files outside the crates
//! (~/.cargo/config.toml, and any .cargo/ in a parent directory) still apply. A
//! private CARGO_HOME would drop them, but it would also drop the registry cache,
//! and every run would then fetch the crates the drivers depend on from the
//! network; a byte-identical rebuild still shows that such config did not change
//! the output on the machine that ran the gate.
//!
//! `--module <path>` restricts the run to one object (the oracle tests use it).
//!
//! The builders are shell, for orchestration only (cargo, wasm-tools, wac, meld,
//! loom, synth). The verdict is here.

use super::binary_ledger::{parse, Entry};
use crate::verdict::Verdict;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

pub const NAME: &str = "object-rebuild";

const LEDGER: &str = "binaries.toml";

/// Objects with their own builder script (under drivers/): object, script, and
/// the environment variable that redirects the script's output directory.
const BUILDER_RECIPES: &[(&str, &str, &str)] = &[
    ("drivers/os-node/os-time-cm3.o", "build-os-time.sh", "OSNODE"),
    ("drivers/os-node/os-tl-cm3.o", "build-os-tl.sh", "OSNODE"),
    ("drivers/os-node/os-ts-cm3.o", "build-os-ts.sh", "OSNODE"),
    ("drivers/iso-core-fused-cm3.o", "build-iso-core.sh", "OUT"),
];

/// The builder for crate-adjacent objects: `OUT=<dir> build-crate-object.sh <crate>`
/// writes `<dir>/<crate>-cm3.o`.
pub const CRATE_BUILDER: &str = "build-crate-object.sh";

/// The crates CRATE_BUILDER has a recipe for; each builds drivers/<c>/<c>-cm3.o.
/// Must equal `build-crate-object.sh --list` (checked by run and self-test).
pub const CRATE_RECIPES: &[&str] = &[
    "dma-own",
    "hm-thin",
    "i2c-thin",
    "mpu-thin",
    "pwm-thin",
    "spi-thin",
    "switch-thin",
    "timer-thin",
    "uart-thin",
    "wdg-thin",
];

/// Gated objects nothing rebuilds, and why. Each must be KNOWN-STALE in
/// binaries.toml: object-freshness fails a fresh claim on any object without a
/// recipe. Clearing one = give it a recipe that reproduces its bytes.
pub const NOT_REBUILDABLE: &[(&str, &str)] = &[
    (
        "drivers/breadth/breadth-cm3.o",
        "build-breadth.sh cannot fuse on the pin (meld refuses the overlapping data segments, the gale#266 class; #506), and it writes its object in place",
    ),
    ("drivers/adc-thin/adc-thin-cm3.o", ADC_ETC),
    ("drivers/can-thin/can-thin-cm3.o", ADC_ETC),
    ("drivers/dac-thin/dac-thin-cm3.o", ADC_ETC),
    ("drivers/gpio-thin/gpio-thin-cm3.o", ADC_ETC),
];
const ADC_ETC: &str = "rebuilds, but synth emits one symbol per function (synth#1746) and drops the C-ABI export name os/gust links against; the committed bytes are the older build";

/// Every builder uses exit 3 for "the varve pin does not resolve a tool", and
/// then also writes the tool name to the file GALE_REBUILD_REFUSAL names.
const BUILDER_REFUSED: i32 = 3;

/// Environment the builders must not inherit: each changes what cargo or rustc
/// does without changing any recorded input.
pub const SCRUBBED_ENV: &[&str] = &[
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "RUSTUP_TOOLCHAIN",
];

/// How to rebuild one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    /// Under drivers/.
    pub script: &'static str,
    pub args: Vec<String>,
    /// The environment variable naming the output directory.
    pub out_env: &'static str,
    /// The file name the builder writes into that directory.
    pub file: String,
}

/// The recipe for a repo-relative object path, None if nothing rebuilds it.
pub fn recipe(obj: &str) -> Option<Recipe> {
    if let Some((_, s, e)) = BUILDER_RECIPES.iter().find(|(o, _, _)| *o == obj) {
        let file = obj.rsplit('/').next().unwrap_or(obj).to_string();
        return Some(Recipe { script: s, args: Vec::new(), out_env: e, file });
    }
    let rest = obj.strip_prefix("drivers/")?;
    let (krate, file) = rest.split_once('/')?;
    (CRATE_RECIPES.contains(&krate) && file == format!("{krate}-cm3.o")).then(|| Recipe {
        script: CRATE_BUILDER,
        args: vec![krate.to_string()],
        out_env: "OUT",
        file: file.to_string(),
    })
}

/// Whether a ledger entry claims its object is a build of its recorded inputs:
/// freshness fields, and no known-stale fields.
pub fn is_fresh_claim(e: &Entry) -> bool {
    (e.inputs_sha256.is_some() || e.toolchain.is_some()) && e.stale_issue.is_none() && e.stale_expires.is_none()
}

/// Where two byte strings first differ, None if they are equal. A length
/// difference with an equal prefix differs at the shorter length.
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    if let Some(i) = a.iter().zip(b).position(|(x, y)| x != y) {
        return Some(i);
    }
    (a.len() != b.len()).then(|| a.len().min(b.len()))
}

/// What a builder's exit status means for the gate.
#[derive(Debug, PartialEq, Eq)]
pub enum BuilderOutcome {
    Built,
    Refused,
    Failed(Option<i32>),
}

/// `marked`: the builder wrote the refusal marker. Exit 3 without it is a
/// failure (some tool exited 3 under `set -e`), not a refusal.
pub fn classify(code: Option<i32>, marked: bool) -> BuilderOutcome {
    match code {
        Some(0) => BuilderOutcome::Built,
        Some(BUILDER_REFUSED) if marked => BuilderOutcome::Refused,
        c => BuilderOutcome::Failed(c),
    }
}

/// The verdict line for one object, None when it reproduces.
pub fn compare(name: &str, committed: &[u8], rebuilt: &[u8]) -> Option<String> {
    first_difference(committed, rebuilt).map(|at| {
        format!(
            "{name}: the rebuild differs from the committed object at byte {at:#x} ({} B committed, sha256 {}; {} B rebuilt, sha256 {})",
            committed.len(),
            crate::sha256::hex(committed),
            rebuilt.len(),
            crate::sha256::hex(rebuilt)
        )
    })
}

/// A committed binary as seen on disk: its hash and modification time. None
/// when it cannot be read.
type Stamp = Option<(String, Option<SystemTime>)>;

fn stamp(p: &Path) -> Stamp {
    let bytes = std::fs::read(p).ok()?;
    let mtime = std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    Some((crate::sha256::hex(&bytes), mtime))
}

/// Every binaries.toml path whose bytes or mtime differ between two snapshots:
/// a builder wrote a committed file in place. The mtime catches a builder that
/// rewrites identical bytes, which the hash alone cannot see.
pub fn moved_in_place(before: &BTreeMap<String, Stamp>, after: &BTreeMap<String, Stamp>) -> Vec<String> {
    before.iter().filter(|(p, s)| after.get(*p) != Some(*s)).map(|(p, _)| p.clone()).collect()
}

fn snapshot(repo: &Path, entries: &[Entry]) -> BTreeMap<String, Stamp> {
    entries.iter().map(|e| (e.path.clone(), stamp(&repo.join(&e.path)))).collect()
}

/// The crate list build-crate-object.sh reports. It prints it before resolving
/// any tool, so this needs bash and nothing else.
fn script_crates(repo: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("bash")
        .arg(repo.join("drivers").join(CRATE_BUILDER))
        .arg("--list")
        .current_dir(repo)
        .output()
        .map_err(|e| format!("cannot run bash drivers/{CRATE_BUILDER} --list: {e}"))?;
    if !out.status.success() {
        return Err(format!("drivers/{CRATE_BUILDER} --list exited {:?}", out.status.code()));
    }
    let mut v: Vec<String> = String::from_utf8_lossy(&out.stdout).split_whitespace().map(String::from).collect();
    v.sort();
    Ok(v)
}

/// Why CRATE_RECIPES and the script's own list disagree, if they do.
pub fn crate_list_mismatch(script: &[String]) -> Option<String> {
    let mut ours: Vec<String> = CRATE_RECIPES.iter().map(|s| s.to_string()).collect();
    ours.sort();
    let mut theirs = script.to_vec();
    theirs.sort();
    (ours != theirs).then(|| {
        format!(
            "drivers/{CRATE_BUILDER} --list says [{}] but CRATE_RECIPES says [{}]",
            theirs.join(" "),
            ours.join(" ")
        )
    })
}

fn is_known_stale(e: &Entry) -> bool {
    e.stale_issue.is_some() || e.stale_expires.is_some()
}

/// The crate of a crate-adjacent object path `drivers/<c>/<c>-cm3.o`.
fn crate_of(path: &str) -> Option<&str> {
    let (krate, file) = path.strip_prefix("drivers/")?.split_once('/')?;
    (file == format!("{krate}-cm3.o")).then_some(krate)
}

/// Why CRATE_RECIPES differs from the crate-adjacent objects the ledger records
/// as fresh, if it does. build-crate-object.sh's header promises they are equal:
/// a crate with a recipe whose object went known-stale, or a fresh crate object
/// built some other way, is a drift.
pub fn fresh_crate_mismatch(entries: &[Entry]) -> Option<String> {
    let mut fresh: Vec<&str> = entries
        .iter()
        .filter(|e| is_fresh_claim(e) && !BUILDER_RECIPES.iter().any(|(o, _, _)| *o == e.path))
        .filter_map(|e| crate_of(&e.path))
        .collect();
    fresh.sort();
    let mut ours: Vec<&str> = CRATE_RECIPES.to_vec();
    ours.sort();
    (fresh != ours).then(|| {
        format!(
            "CRATE_RECIPES [{}] is not the set of fresh crate-adjacent objects in {LEDGER} [{}]",
            ours.join(" "),
            fresh.join(" ")
        )
    })
}

/// The objects to rebuild: every fresh claim, restricted to `only` if given.
/// Err lists every fresh claim with no recipe, every known-stale entry that is
/// not listed NOT_REBUILDABLE, and a crate-set drift.
pub fn plan(entries: &[Entry], only: Option<&str>) -> Result<Vec<(String, Recipe)>, Vec<String>> {
    let mut todo = Vec::new();
    let mut missing = Vec::new();
    for e in entries.iter().filter(|e| is_known_stale(e)) {
        if !NOT_REBUILDABLE.iter().any(|(o, _)| *o == e.path) {
            missing.push(format!(
                "{}: known-stale, but not listed in NOT_REBUILDABLE with a reason — known-stale is not an opt-out from the rebuild",
                e.path
            ));
        }
    }
    missing.extend(fresh_crate_mismatch(entries));
    for e in entries.iter().filter(|e| is_fresh_claim(e)) {
        if only.is_some_and(|o| o != e.path) {
            continue;
        }
        match recipe(&e.path) {
            Some(r) => todo.push((e.path.clone(), r)),
            None => missing.push(format!(
                "{}: recorded fresh, but no rebuild recipe exists — give it one, or mark it known-stale",
                e.path
            )),
        }
    }
    if missing.is_empty() {
        Ok(todo)
    } else {
        Err(missing)
    }
}

/// Files under any `target/` directory below `root` modified at or after
/// `since`: a builder that built in the source tree instead of its scratch dir.
/// Symlinks are not followed.
pub fn in_tree_target_writes(root: &Path, since: SystemTime) -> Vec<String> {
    fn newer(dir: &Path, since: SystemTime, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(m) = e.path().symlink_metadata() else { continue };
            if m.is_dir() {
                newer(&e.path(), since, out);
            } else if m.modified().is_ok_and(|t| t >= since) {
                out.push(e.path().display().to_string());
            }
        }
    }
    fn walk(dir: &Path, since: SystemTime, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(m) = e.path().symlink_metadata() else { continue };
            if !m.is_dir() {
                continue;
            }
            if e.file_name() == "target" {
                newer(&e.path(), since, out);
            } else {
                walk(&e.path(), since, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, since, &mut out);
    out.sort();
    out
}

fn scratch() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("gale-object-rebuild-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

pub fn run(repo: &Path, only: Option<&str>) -> Verdict {
    let Ok(text) = std::fs::read_to_string(repo.join(LEDGER)) else {
        return Verdict::Refused(format!("{LEDGER} is missing — the gate cannot answer"));
    };
    let entries = match parse(&text) {
        Ok(e) => e,
        Err(m) => return Verdict::Refused(format!("{LEDGER}: {m}")),
    };
    let mut fails = Vec::new();
    match script_crates(repo) {
        Ok(s) => fails.extend(crate_list_mismatch(&s)),
        Err(m) => return Verdict::Refused(m),
    }
    let todo = match plan(&entries, only) {
        Ok(t) => t,
        Err(missing) => {
            fails.extend(missing);
            Vec::new()
        }
    };
    if todo.is_empty() && fails.is_empty() {
        return Verdict::Refused(match only {
            Some(o) => format!("{o} is not an object {LEDGER} records as fresh — nothing to rebuild"),
            None => format!("{LEDGER} records no fresh object — the sweep would be vacuous"),
        });
    }
    let out = match scratch() {
        Ok(d) => d,
        Err(m) => return Verdict::Refused(format!("cannot make a scratch directory: {m}")),
    };
    let mut lines = Vec::new();
    let mut refusals: Vec<String> = Vec::new();
    let mut before = snapshot(repo, &entries);
    let drivers = repo.join("drivers");
    for (i, (obj, r)) in todo.iter().enumerate() {
        // A directory per object: a builder that writes some other object's
        // name, or nothing, cannot be satisfied by an earlier one's output.
        let dir = out.join(format!("{i:02}"));
        let marker = out.join(format!("{i:02}.refused"));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            refusals.push(format!("{obj}: cannot make {}: {e}", dir.display()));
            continue;
        }
        let builder = drivers.join(r.script);
        if !builder.is_file() {
            fails.push(format!("{obj}: its builder drivers/{} is missing", r.script));
            continue;
        }
        let what = format!("drivers/{}{}", r.script, r.args.iter().map(|a| format!(" {a}")).collect::<String>());
        // A second's margin below the start: some filesystems keep mtimes in
        // whole seconds, and a write in the same second must still count.
        let start = SystemTime::now() - std::time::Duration::from_secs(1);
        let mut cmd = Command::new("bash");
        cmd.arg(&builder).args(&r.args).env(r.out_env, &dir).env("GALE_REBUILD_REFUSAL", &marker).current_dir(repo);
        for v in SCRUBBED_ENV {
            cmd.env_remove(v);
        }
        // Inherited stdout/stderr: the builders are loud on purpose.
        let code = match cmd.status() {
            Ok(s) => s.code(),
            Err(e) => {
                refusals.push(format!("cannot run bash {what}: {e}"));
                continue;
            }
        };
        let after = snapshot(repo, &entries);
        for p in moved_in_place(&before, &after) {
            fails.push(format!("{what} wrote the committed {p} in place (it must write only to ${})", r.out_env));
        }
        before = after;
        let strays = in_tree_target_writes(&drivers, start);
        if !strays.is_empty() {
            fails.push(format!(
                "{what} wrote {} file(s) into a target/ dir under drivers/ (first: {}) — a builder must use a private target dir",
                strays.len(),
                strays[0]
            ));
        }
        match classify(code, marker.is_file()) {
            BuilderOutcome::Built => {}
            BuilderOutcome::Refused => {
                let tool = std::fs::read_to_string(&marker).unwrap_or_default();
                refusals.push(format!("{obj}: {what} could not resolve a pinned tool ({}) — not judged", tool.trim()));
                continue;
            }
            BuilderOutcome::Failed(c) => {
                let how = c.map_or_else(|| "killed by a signal".to_string(), |c| format!("exit {c}"));
                let unmarked = if c == Some(BUILDER_REFUSED) { ", without the refusal marker" } else { "" };
                fails.push(format!("{obj}: {what} no longer builds it on the pin ({how}{unmarked})"));
                continue;
            }
        }
        let committed = match std::fs::read(repo.join(obj)) {
            Ok(b) => b,
            Err(e) => {
                fails.push(format!("{obj}: cannot read the committed object: {e}"));
                continue;
            }
        };
        let rebuilt = match std::fs::read(dir.join(&r.file)) {
            Ok(b) => b,
            Err(_) => {
                fails.push(format!("{obj}: {what} exited 0 but wrote no {} into ${}", r.file, r.out_env));
                continue;
            }
        };
        match compare(obj, &committed, &rebuilt) {
            None => lines.push(format!("{obj}: rebuilt, byte-identical ({} B, sha256 {})", rebuilt.len(), crate::sha256::hex(&rebuilt))),
            Some(f) => {
                // The rebuilt bytes, base64 on one line: a differing rebuild on CI
                // hands over its exact object (gale#580: the reference host is CI's
                // Linux x64, and a developer Mac cannot produce those bytes).
                println!("rebuilt-b64 {obj} sha256 {}: {}", crate::sha256::hex(&rebuilt), base64(&rebuilt));
                fails.push(f)
            }
        }
    }
    let _ = std::fs::remove_dir_all(&out);
    if only.is_none() {
        for (o, why) in NOT_REBUILDABLE {
            lines.push(format!("{o}: not rebuilt (known-stale; {why})"));
        }
    }
    verdict(lines, fails, refusals, todo.len(), only.is_some())
}

/// FAIL if anything failed (refusals are listed too), else REFUSE if any builder
/// refused, else PASS.
pub fn verdict(mut lines: Vec<String>, fails: Vec<String>, refusals: Vec<String>, n: usize, restricted: bool) -> Verdict {
    if !fails.is_empty() {
        lines.push(format!("FAIL: {} problem(s):", fails.len()));
        lines.extend(fails.into_iter().map(|f| format!("  {f}")));
        if !refusals.is_empty() {
            lines.push(format!("and {} object(s) not judged (refused):", refusals.len()));
            lines.extend(refusals.into_iter().map(|f| format!("  {f}")));
        }
        return Verdict::Fail(lines);
    }
    if !refusals.is_empty() {
        return Verdict::Refused(format!("{} object(s) not judged: {}", refusals.len(), refusals.join("; ")));
    }
    lines.push(format!(
        "{n} fresh object(s) rebuilt from source on the pin, all identical to the committed bytes{}",
        if restricted { " (restricted by --module)" } else { "" }
    ));
    Verdict::Pass(lines)
}

/// Each rule must fire on a planted input and stay quiet on its control.
pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        broken |= !got;
    };
    let obj = match std::fs::read(repo.join("drivers/os-node/os-time-cm3.o")) {
        Ok(b) if b.len() > 0x200 => b,
        _ => return Verdict::Refused("drivers/os-node/os-time-cm3.o is missing or too short for the plants".into()),
    };
    ck("control: the committed object equals itself", compare("x", &obj, &obj).is_none());
    let mut flipped = obj.clone();
    flipped[0x200] ^= 1;
    ck("one flipped byte is found at its offset", first_difference(&obj, &flipped) == Some(0x200));
    ck("one flipped byte fails the comparison", compare("x", &obj, &flipped).is_some());
    let mut longer = obj.clone();
    longer.push(0);
    ck("one appended byte is found at the old length", first_difference(&obj, &longer) == Some(obj.len()));
    ck("a truncated object is found at the new length", first_difference(&obj, &obj[..obj.len() - 1]) == Some(obj.len() - 1));
    ck("an empty rebuild fails", compare("x", &obj, &[]).is_some());
    ck("builder exit 0 is a build", classify(Some(0), false) == BuilderOutcome::Built);
    ck("builder exit 3 with the marker is a refusal, not a pass", classify(Some(3), true) == BuilderOutcome::Refused);
    ck("builder exit 3 WITHOUT the marker (a tool under set -e) is a failure", classify(Some(3), false) == BuilderOutcome::Failed(Some(3)));
    ck("builder exit 1 is a failure, marker or not", classify(Some(1), true) == BuilderOutcome::Failed(Some(1)));
    ck("builder exit 2 (no recipe) is a failure", classify(Some(2), false) == BuilderOutcome::Failed(Some(2)));
    ck("a builder killed by a signal is a failure", classify(None, false) == BuilderOutcome::Failed(None));
    let is_fail = |v: &Verdict| matches!(v, Verdict::Fail(_));
    let is_refused = |v: &Verdict| matches!(v, Verdict::Refused(_));
    ck("verdict: a failure and a refusal together is FAIL", is_fail(&verdict(vec![], vec!["f".into()], vec!["r".into()], 2, false)));
    ck(
        "verdict: the FAIL still lists the refusal",
        matches!(verdict(vec![], vec!["f".into()], vec!["r-listed".into()], 2, false), Verdict::Fail(l) if l.iter().any(|x| x.contains("r-listed"))),
    );
    ck("verdict: only a refusal is REFUSE", is_refused(&verdict(vec![], vec![], vec!["r".into()], 2, false)));
    ck("verdict: neither is PASS", matches!(verdict(vec![], vec![], vec![], 2, false), Verdict::Pass(_)));
    ck("the scrubbed environment covers RUSTFLAGS, the wrappers, the target dir and RUSTUP_TOOLCHAIN",
        ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTFLAGS", "CARGO_TARGET_DIR", "RUSTUP_TOOLCHAIN"]
            .iter().all(|v| SCRUBBED_ENV.contains(v)));

    // In-place writes: bytes, or the same bytes rewritten (mtime only).
    let t0 = SystemTime::UNIX_EPOCH;
    let t1 = t0 + std::time::Duration::from_secs(1);
    let snap = |h: &str, t: SystemTime| -> BTreeMap<String, Stamp> {
        [("drivers/x/x-cm3.o".to_string(), Some((h.to_string(), Some(t))))].into_iter().collect()
    };
    ck("control: an untouched committed object is not flagged", moved_in_place(&snap("a", t0), &snap("a", t0)).is_empty());
    ck("a committed object whose bytes changed is flagged", moved_in_place(&snap("a", t0), &snap("b", t0)).len() == 1);
    ck("a committed object rewritten with the same bytes is flagged (mtime)", moved_in_place(&snap("a", t0), &snap("a", t1)).len() == 1);
    let gone: BTreeMap<String, Stamp> = [("drivers/x/x-cm3.o".to_string(), None)].into_iter().collect();
    ck("a committed object deleted by a builder is flagged", moved_in_place(&snap("a", t0), &gone).len() == 1);

    // The plan: derived from the ledger, a fresh claim needs a recipe.
    let e = |p: &str, stale: bool| Entry {
        path: p.into(),
        inputs_sha256: Some("i".into()),
        toolchain: Some("t".into()),
        stale_issue: stale.then(|| "#506".into()),
        stale_expires: stale.then(|| "2027-01-31".into()),
        ..Entry::default()
    };
    let plain = Entry { path: "os/y.o".into(), ..Entry::default() };
    // A ledger with every recipe crate fresh, plus one builder object.
    let full = |extra: Vec<Entry>| -> Vec<Entry> {
        let mut v: Vec<Entry> = CRATE_RECIPES.iter().map(|c| e(&format!("drivers/{c}/{c}-cm3.o"), false)).collect();
        v.push(e("drivers/iso-core-fused-cm3.o", false));
        v.extend(extra);
        v
    };
    ck("control: every fresh crate object and a fresh builder object are planned", plan(&full(vec![]), None).is_ok_and(|p| p.len() == CRATE_RECIPES.len() + 1));
    ck(
        "a known-stale object listed NOT_REBUILDABLE is not rebuilt",
        plan(&full(vec![e("drivers/gpio-thin/gpio-thin-cm3.o", true)]), None).is_ok_and(|p| p.len() == CRATE_RECIPES.len() + 1),
    );
    ck(
        "a known-stale object NOT listed NOT_REBUILDABLE FAILS (os-ts with stale lines added)",
        plan(&full(vec![e("drivers/os-node/os-ts-cm3.o", true)]), None).is_err_and(|m| m.iter().any(|x| x.contains("os-ts-cm3.o") && x.contains("not an opt-out"))),
    );
    ck(
        "a recipe crate whose object went known-stale FAILS the crate-set check",
        fresh_crate_mismatch(&{
            let mut v = full(vec![]);
            v[0].stale_issue = Some("#1".into());
            v[0].stale_expires = Some("2027-01-31".into());
            v
        })
        .is_some(),
    );
    ck("control: the full crate set matches", fresh_crate_mismatch(&full(vec![])).is_none());
    ck("an entry with no freshness fields is not rebuilt", plan(&full(vec![plain]), None).is_ok_and(|p| p.len() == CRATE_RECIPES.len() + 1));
    ck(
        "a fresh claim with no recipe FAILS (gpio-thin with its stale lines removed)",
        plan(&full(vec![e("drivers/gpio-thin/gpio-thin-cm3.o", false)]), None).is_err_and(|m| m.iter().any(|x| x.contains("no rebuild recipe"))),
    );
    ck(
        "--module restricts the plan to one object",
        plan(&full(vec![]), Some("drivers/wdg-thin/wdg-thin-cm3.o")).is_ok_and(|p| p.len() == 1),
    );
    // In-tree target writes.
    let tmp = std::env::temp_dir().join(format!("gale-object-rebuild-selftest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let deep = tmp.join("x-thin/target/wasm32-unknown-unknown/release");
    if std::fs::create_dir_all(&deep).is_ok() && std::fs::write(deep.join("old.wasm"), b"x").is_ok() {
        let later = SystemTime::now() + std::time::Duration::from_secs(3600);
        ck("control: an in-tree target/ with no new file is not flagged", in_tree_target_writes(&tmp, later).is_empty());
        ck("a file written into an in-tree target/ is flagged", in_tree_target_writes(&tmp, SystemTime::UNIX_EPOCH).len() == 1);
        let _ = std::fs::write(tmp.join("x-thin/src.rs"), b"y");
        ck("a new file outside target/ is not flagged", in_tree_target_writes(&tmp, SystemTime::UNIX_EPOCH).len() == 1);
    } else {
        ck("the in-tree target plant could not be written", false);
    }
    let _ = std::fs::remove_dir_all(&tmp);
    ck(
        "a crate recipe passes the crate and redirects OUT",
        recipe("drivers/wdg-thin/wdg-thin-cm3.o")
            == Some(Recipe { script: CRATE_BUILDER, args: vec!["wdg-thin".into()], out_env: "OUT", file: "wdg-thin-cm3.o".into() }),
    );
    ck("an object not named <crate>-cm3.o gets no crate recipe", recipe("drivers/wdg-thin/other.o").is_none());
    ck("an os-node object redirects OSNODE", recipe("drivers/os-node/os-ts-cm3.o").is_some_and(|r| r.out_env == "OSNODE"));
    ck(
        "the crate list check fires on a missing crate",
        crate_list_mismatch(&CRATE_RECIPES[1..].iter().map(|s| s.to_string()).collect::<Vec<_>>()).is_some(),
    );

    // Against the real tree.
    ck("every builder script exists", BUILDER_RECIPES.iter().all(|(_, s, _)| repo.join("drivers").join(s).is_file()) && repo.join("drivers").join(CRATE_BUILDER).is_file());
    match script_crates(repo) {
        Ok(s) => ck("build-crate-object.sh --list equals CRATE_RECIPES", crate_list_mismatch(&s).is_none()),
        Err(_) => ck("build-crate-object.sh --list could not run", false),
    }
    ck(
        "no object is both rebuildable and listed NOT_REBUILDABLE",
        NOT_REBUILDABLE.iter().all(|(o, _)| recipe(o).is_none()),
    );
    match std::fs::read_to_string(repo.join(LEDGER)).map_err(|e| e.to_string()).and_then(|t| parse(&t)) {
        Ok(entries) => {
            ck("the real ledger: every fresh claim has a recipe, every stale one a listed reason", plan(&entries, None).is_ok_and(|p| !p.is_empty()));
            ck("the real ledger: CRATE_RECIPES is the fresh crate-adjacent set", fresh_crate_mismatch(&entries).is_none());
            ck(
                "the real ledger: every NOT_REBUILDABLE object is known-stale",
                NOT_REBUILDABLE.iter().all(|(o, _)| entries.iter().any(|e| e.path == *o && e.stale_issue.is_some())),
            );
        }
        Err(_) => ck("binaries.toml could not be read", false),
    }
    if broken {
        lines.push("SELF-TEST BROKEN: a rule did not fire, or fired on its control".into());
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}

/// Standard base64 (RFC 4648, with padding), so a CI transcript can carry a
/// rebuilt object's exact bytes. No dependency: the lockfile stays as it is.
pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        s.push(A[(n >> 18) as usize & 63] as char);
        s.push(A[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    s
}

#[cfg(test)]
mod base64_tests {
    use super::base64;
    #[test]
    fn rfc4648_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o, "base64({i:?})");
        }
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
    }
}
