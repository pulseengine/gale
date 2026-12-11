//! Equivalence oracle for the V-closure port (gale#586 item 5).
//!
//! `tools/check-v-closure.py` is the oracle. `xtask v-closure --legacy` must
//! print the same stdout and exit with the same code, with and without
//! `--list`, on the repository's own store and on every planted fixture. A
//! mutant of the script must break that equality (a harness that cannot fail
//! proves nothing). Then the full gate (`xtask v-closure`, the link rules) runs
//! on the same fixtures through the real rivet, so the planted cases are
//! caught end to end and not only in the in-memory self-test.
//!
//! `#[ignore]`: it needs `python3` and the pinned rivet (`$RIVET`, else
//! `varve which rivet`), which the plain `cargo test` job does not install. The
//! V-closure CI job runs it with `-- --ignored`. When run, a missing python or
//! rivet FAILS the test; it never skips.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn rivet() -> PathBuf {
    if let Some(p) = std::env::var_os("RIVET") {
        return PathBuf::from(p);
    }
    let out = Command::new("varve")
        .args(["which", "rivet"])
        .current_dir(repo())
        .output()
        .expect("neither $RIVET nor varve: the oracle cannot run, and it does not skip");
    assert!(
        out.status.success(),
        "`varve which rivet` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let p = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .expect("varve printed no path")
        .to_string();
    PathBuf::from(p)
}

const RIVET_YAML: &str = "project:\n  name: fixture\n  version: 0.1.0\n  schemas:\n  - common\n  - aspice\n  - gale\nsources:\n- path: artifacts\n  format: generic-yaml\n";

/// One artifact in the store's own YAML shape (id first, status after).
fn a(id: &str, ty: &str, status: &str, verifies: &[&str]) -> String {
    let mut s =
        format!("  - id: {id}\n    type: {ty}\n    title: {id} fixture\n    status: {status}\n");
    if !verifies.is_empty() {
        s.push_str("    links:\n");
        for t in verifies {
            s.push_str(&format!("      - type: verifies\n        target: {t}\n"));
        }
    }
    s
}

/// (name, artifacts, expected full-gate exit, substrings the full gate must print)
fn fixtures() -> Vec<(&'static str, String, i32, Vec<&'static str>)> {
    let clean = [
        a("REQ-A-001", "sw-req", "verified", &[]),
        a("VER-A-001", "sw-verification", "verified", &["REQ-A-001"]),
        a("REQ-B-001", "sw-req", "approved", &[]),
        a("VER-B-001", "sw-verification", "proposed", &["REQ-B-001"]),
    ]
    .concat();
    vec![
        ("clean", clean.clone(), 0, vec!["2 REQ/VER name pairs"]),
        (
            "drift",
            [
                a("REQ-A-001", "sw-req", "implemented", &[]),
                a("VER-A-001", "sw-verification", "verified", &["REQ-A-001"]),
                a("REQ-C-001", "sw-req", "proposed", &[]),
                a("VER-C-001", "sw-verification", "verified", &["REQ-C-001"]),
                a("REQ-D-001", "sw-req", "approved", &[]),
                a(
                    "VER-ORPHAN-001",
                    "sw-verification",
                    "verified",
                    &["REQ-D-001"],
                ),
                a("SWREQ-E-001", "sw-req", "approved", &[]),
            ]
            .concat(),
            1,
            vec![
                "legacy-pair: REQ-A-001",
                "legacy-pair: REQ-C-001",
                "lags-closed-v: REQ-D-001",
            ],
        ),
        (
            "verified-no-verifier",
            [clean.clone(), a("REQ-N-001", "sw-req", "verified", &[])].concat(),
            1,
            vec!["no-verifier: REQ-N-001"],
        ),
        (
            "dangling",
            [
                clean.clone(),
                a(
                    "VER-G-001",
                    "sw-verification",
                    "verified",
                    &["REQ-NOPE-001"],
                ),
            ]
            .concat(),
            1,
            vec!["dangling: VER-G-001 verifies REQ-NOPE-001"],
        ),
        (
            "one-direction",
            [
                clean.clone(),
                a("REQ-P-001", "sw-req", "verified", &[]),
                a("VER-P-001", "sw-verification", "verified", &["REQ-A-001"]),
            ]
            .concat(),
            1,
            vec![
                "pair-unlinked: VER-P-001 pairs with REQ-P-001",
                "no-verifier: REQ-P-001",
            ],
        ),
        (
            "lag-through-links",
            [
                clean,
                a("REQ-L-001", "sw-req", "implemented", &[]),
                a(
                    "VER-OTHER-001",
                    "sw-verification",
                    "verified",
                    &["REQ-L-001"],
                ),
            ]
            .concat(),
            1,
            vec!["lags-closed-v: REQ-L-001"],
        ),
    ]
}

/// Each call gets its own directory: the tests run in parallel and each plants
/// every fixture, so a shared `v-closure-{name}` let one test delete the
/// directory another was still copying into (NotFound on CI).
static PLANTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn plant(name: &str, artifacts: &str) -> PathBuf {
    let n = PLANTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("v-closure-{}-{n}-{name}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clear old fixture");
    }
    std::fs::create_dir_all(dir.join("artifacts")).unwrap();
    std::fs::create_dir_all(dir.join("schemas")).unwrap();
    for s in ["common", "aspice", "gale"] {
        std::fs::copy(
            repo().join(format!("schemas/{s}.yaml")),
            dir.join(format!("schemas/{s}.yaml")),
        )
        .unwrap();
    }
    std::fs::write(dir.join("rivet.yaml"), RIVET_YAML).unwrap();
    std::fs::write(
        dir.join("artifacts/fixture.yaml"),
        format!("artifacts:\n{artifacts}"),
    )
    .unwrap();
    dir
}

fn run(cmd: &mut Command) -> (String, i32) {
    let out = cmd.output().expect("process runs");
    let code = out.status.code().expect("exited, not signalled");
    (String::from_utf8_lossy(&out.stdout).into_owned(), code)
}

fn python(script: &Path, dir: &Path, list: bool) -> (String, i32) {
    let mut c = Command::new("python3");
    c.arg(script).current_dir(dir);
    if list {
        c.arg("--list");
    }
    run(&mut c)
}

fn xtask(dir: &Path, args: &[&str]) -> (String, i32) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_xtask"));
    c.arg("v-closure")
        .args(args)
        .arg("--dir")
        .arg(dir)
        .env("RIVET", rivet());
    run(&mut c)
}

/// Every (store, mode) case: the repository's store plus each fixture.
fn stores() -> Vec<(String, PathBuf)> {
    let mut v = vec![("repository".to_string(), repo())];
    for (name, arts, _, _) in fixtures() {
        v.push((name.to_string(), plant(name, &arts)));
    }
    v
}

fn compare(script: &Path) -> (usize, Vec<String>) {
    let mut total = 0;
    let mut diffs = Vec::new();
    for (name, dir) in stores() {
        for list in [false, true] {
            total += 1;
            let py = python(script, &dir, list);
            let rs = xtask(
                &dir,
                if list {
                    &["--legacy", "--list"]
                } else {
                    &["--legacy"]
                },
            );
            if py != rs {
                diffs.push(format!(
                    "{name} list={list}:\n  python {py:?}\n  xtask  {rs:?}"
                ));
            }
        }
    }
    (total, diffs)
}

#[test]
#[ignore = "needs python3 and the pinned rivet; run by the V-closure CI job with --ignored"]
fn legacy_equals_the_script() {
    let script = repo().join("tools/check-v-closure.py");
    let (total, diffs) = compare(&script);
    println!(
        "v-closure equivalence: {} of {total} cases identical (stdout + exit code)",
        total - diffs.len()
    );
    assert!(
        diffs.is_empty(),
        "the port differs from the script:\n{}",
        diffs.join("\n")
    );
    // Non-vacuity: the repository case pairs something, and some fixture fails.
    let (out, _) = xtask(&repo(), &["--legacy", "--list"]);
    assert!(
        out.lines().count() >= 50,
        "the repository's store yielded {} pairs",
        out.lines().count()
    );
    let drift = plant("drift-nv", &fixtures()[1].1);
    assert_eq!(
        python(&script, &drift, false).1,
        1,
        "the drift fixture must fail the script"
    );
}

#[test]
#[ignore = "needs python3 and the pinned rivet; run by the V-closure CI job with --ignored"]
fn a_mutant_script_breaks_equivalence() {
    let src = std::fs::read_to_string(repo().join("tools/check-v-closure.py")).unwrap();
    let needle = r#"p[3] == "verified" and p[2] != "verified""#;
    assert!(
        src.contains(needle),
        "the mutation site moved; update the mutant"
    );
    let mutant = Path::new(env!("CARGO_TARGET_TMPDIR")).join("check-v-closure-mutant.py");
    std::fs::write(
        &mutant,
        src.replace(needle, r#"p[3] == "verified" and p[2] == "approved""#),
    )
    .unwrap();
    let (total, diffs) = compare(&mutant);
    println!("mutant: {} of {total} cases differ", diffs.len());
    assert!(
        !diffs.is_empty(),
        "a mutated script still matched the port on every case: the harness cannot fail"
    );
}

#[test]
#[ignore = "needs the pinned rivet; run by the V-closure CI job with --ignored"]
fn the_link_rules_catch_each_plant_through_rivet() {
    for (name, arts, want, needles) in fixtures() {
        let dir = plant(&format!("gate-{name}"), &arts);
        let (out, code) = xtask(&dir, &[]);
        assert_eq!(code, want, "{name}: exit {code}, want {want}\n{out}");
        for n in needles {
            assert!(out.contains(n), "{name}: missing {n:?}\n{out}");
        }
        assert!(
            out.contains("(= rivet stats total)"),
            "{name}: no positive control line\n{out}"
        );
    }
}
