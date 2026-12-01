//! The os-node builders still build, and their output is the committed bytes
//! (gale#506).
//!
//! object-freshness checks a RECORD: an object's bytes, its inputs and the pin
//! agree with binaries.toml. It never rebuilds, so it cannot see the failure
//! that gale#506 found: all three os-node builders had stopped working on the
//! pin, and the objects sat on the known-stale ledger because nothing could
//! regenerate them. This gate runs each builder into a scratch directory and
//! compares what it writes with the committed object, byte for byte.
//!
//! FAIL when a builder exits non-zero (other than 3), writes no object, or
//! writes bytes that differ from the committed object. REFUSE when varve is
//! not installed or a builder exits 3, which is lib-os-node.sh's "the pin does
//! not resolve a tool": the gate could not build, so it says nothing about the
//! objects.
//!
//! The builders are shell, for orchestration only (cargo, wasm-tools, wac,
//! meld, loom, synth). The verdict is here.

use crate::verdict::Verdict;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const NAME: &str = "os-node-rebuild";

/// Builder (under drivers/) -> the committed object it writes (under drivers/os-node/).
const NODES: &[(&str, &str)] = &[
    ("build-os-time.sh", "os-time-cm3.o"),
    ("build-os-tl.sh", "os-tl-cm3.o"),
    ("build-os-ts.sh", "os-ts-cm3.o"),
];

/// lib-os-node.sh exits 3 when `varve which` cannot resolve a tool.
const BUILDER_REFUSED: i32 = 3;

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

pub fn classify(code: Option<i32>) -> BuilderOutcome {
    match code {
        Some(0) => BuilderOutcome::Built,
        Some(BUILDER_REFUSED) => BuilderOutcome::Refused,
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

fn scratch() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("gale-os-node-rebuild-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    match Command::new("varve").arg("--version").output() {
        Ok(o) if o.status.success() => {}
        _ => return Verdict::Refused("varve is not installed: the builders take every tool from the varve pin".into()),
    }
    let out = match scratch() {
        Ok(d) => d,
        Err(m) => return Verdict::Refused(format!("cannot make a scratch directory: {m}")),
    };
    let mut lines = Vec::new();
    let mut fails = Vec::new();
    for (script, obj) in NODES {
        let builder = repo.join("drivers").join(script);
        if !builder.is_file() {
            let _ = std::fs::remove_dir_all(&out);
            return Verdict::Refused(format!("drivers/{script} is missing"));
        }
        // Inherited stdout/stderr: the builders are loud on purpose.
        let status = Command::new("bash").arg(&builder).env("OSNODE", &out).current_dir(repo).status();
        let code = match status {
            Ok(s) => s.code(),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&out);
                return Verdict::Refused(format!("cannot run bash drivers/{script}: {e}"));
            }
        };
        match classify(code) {
            BuilderOutcome::Built => {}
            BuilderOutcome::Refused => {
                let _ = std::fs::remove_dir_all(&out);
                return Verdict::Refused(format!("drivers/{script} could not resolve a pinned tool (exit 3)"));
            }
            BuilderOutcome::Failed(c) => {
                let how = c.map_or_else(|| "killed by a signal".to_string(), |c| format!("exit {c}"));
                fails.push(format!("drivers/{script} no longer builds {obj} on the pin ({how})"));
                continue;
            }
        }
        let committed = match std::fs::read(repo.join("drivers/os-node").join(obj)) {
            Ok(b) => b,
            Err(e) => {
                fails.push(format!("drivers/os-node/{obj}: cannot read the committed object: {e}"));
                continue;
            }
        };
        let rebuilt = match std::fs::read(out.join(obj)) {
            Ok(b) => b,
            Err(_) => {
                fails.push(format!("drivers/{script} exited 0 but wrote no {obj}"));
                continue;
            }
        };
        match compare(obj, &committed, &rebuilt) {
            None => lines.push(format!("{obj}: rebuilt, byte-identical ({} B, sha256 {})", rebuilt.len(), crate::sha256::hex(&rebuilt))),
            Some(f) => fails.push(f),
        }
    }
    let _ = std::fs::remove_dir_all(&out);
    if fails.is_empty() {
        lines.push(format!("{} os-node object(s) rebuilt from source on the pin and identical to the committed bytes", NODES.len()));
        Verdict::Pass(lines)
    } else {
        lines.push(format!("FAIL: {} problem(s):", fails.len()));
        lines.extend(fails.into_iter().map(|f| format!("  {f}")));
        Verdict::Fail(lines)
    }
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
    ck("builder exit 0 is a build", classify(Some(0)) == BuilderOutcome::Built);
    ck("builder exit 3 is a refusal, not a pass", classify(Some(3)) == BuilderOutcome::Refused);
    ck("builder exit 1 is a failure", classify(Some(1)) == BuilderOutcome::Failed(Some(1)));
    ck("a builder killed by a signal is a failure", classify(None) == BuilderOutcome::Failed(None));
    ck("every listed builder exists", NODES.iter().all(|(s, _)| repo.join("drivers").join(s).is_file()));
    if broken {
        lines.push("SELF-TEST BROKEN: a rule did not fire, or fired on its control".into());
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}
