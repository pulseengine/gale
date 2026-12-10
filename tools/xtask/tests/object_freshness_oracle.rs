//! Planted-input oracle for the object-freshness, binary-ledger and
//! object-rebuild gates (gale#506).
//!
//! Each test clones the repository (with the working tree's uncommitted diff
//! applied), plants ONE bad input in the clone's working tree, and runs the
//! built `xtask` binary against it. Nothing is committed: both gates read
//! content, so a working-tree plant is what CI would see after a commit.
//!
//! On the date-comparing gate these went the wrong way: 13 bytes of garbage as
//! `wdg-thin-cm3.o` passed both gates, a source edit passed because the object
//! was already on the known-stale ledger, and there was no expiry to pass.

use std::path::{Path, PathBuf};
use std::process::Command;

const WDG_OBJ: &str = "drivers/wdg-thin/wdg-thin-cm3.o";
const WDG_SRC: &str = "drivers/wdg-thin/src/lib.rs";
/// A KNOWN-STALE subject, for the plants that need one. wdg-thin was rebuilt and
/// recorded fresh with the covalent 2026.11.7 pin (gale#438); gpio-thin stays
/// known-stale (synth#1746), and its object predates its source.
const STALE_OBJ: &str = "drivers/gpio-thin/gpio-thin-cm3.o";
const STALE_SRC: &str = "drivers/gpio-thin/src/lib.rs";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("repo root")
}

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    out
}

/// A clone of the repo at HEAD plus the working tree's tracked changes.
fn clone(name: &str) -> PathBuf {
    clone_with(name, false)
}

/// The same, optionally `--depth 1` (through file://, which a local clone
/// needs for --depth to apply).
fn clone_with(name: &str, shallow: bool) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("freshness-oracle-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clear old clone");
    }
    let src = repo();
    let mut cmd = Command::new("git");
    if shallow {
        cmd.args(["clone", "-q", "--depth", "1"]).arg(format!("file://{}", src.display()));
    } else {
        cmd.args(["clone", "-q", "--shared"]).arg(&src);
    }
    let out = cmd.arg(&dir).output().expect("git clone runs");
    assert!(out.status.success(), "clone failed: {}", String::from_utf8_lossy(&out.stderr));
    let diff = git(&src, &["diff", "HEAD", "--binary"]).stdout;
    if !diff.is_empty() {
        let patch = dir.join(".oracle.patch");
        std::fs::write(&patch, &diff).expect("write patch");
        git(&dir, &["apply", "--whitespace=nowarn", ".oracle.patch"]);
        std::fs::remove_file(&patch).expect("remove patch");
    }
    dir
}

fn gate(dir: &Path, name: &str) -> (i32, String) {
    gate_args(dir, &[name])
}

fn gate_args(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("check")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("xtask runs");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

/// Rewrite the lines of ONE `[[binary]]` entry of binaries.toml.
fn edit_entry(dir: &Path, path: &str, f: impl Fn(&str) -> Option<String>) {
    let p = dir.join("binaries.toml");
    let text = std::fs::read_to_string(&p).expect("binaries.toml");
    let mut inside = false;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim() == "[[binary]]" {
            inside = false;
        }
        if line.trim() == format!("path = \"{path}\"") {
            inside = true;
        }
        if inside {
            if let Some(l) = f(line) {
                out.push(l);
            }
        } else {
            out.push(line.to_string());
        }
    }
    std::fs::write(&p, out.join("\n") + "\n").expect("write binaries.toml");
}

fn plant_garbage(dir: &Path) {
    std::fs::write(dir.join(WDG_OBJ), b"13 bytes junk").expect("plant garbage");
}

fn assert_refuses(dir: &Path, name: &str, names: &str) {
    let (rc, text) = gate(dir, name);
    assert_eq!(rc, 3, "{name} must REFUSE (exit 3), got {rc}:\n{text}");
    assert!(text.contains(names), "{name} refused, but without naming `{names}`:\n{text}");
}

fn assert_fails(dir: &Path, name: &str, why: &str) {
    assert_fails_on(dir, name, "wdg-thin-cm3.o", why);
}

fn assert_fails_on(dir: &Path, name: &str, obj: &str, why: &str) {
    let (rc, text) = gate(dir, name);
    assert_eq!(rc, 1, "{name} must FAIL (exit 1), got {rc}:\n{text}");
    assert!(
        text.lines().any(|l| l.contains(obj) && l.contains(why)),
        "{name} failed, but not for `{why}` on {obj}:\n{text}"
    );
}

fn assert_passes(dir: &Path, name: &str) {
    let (rc, text) = gate(dir, name);
    assert_eq!(rc, 0, "{name} must PASS (exit 0), got {rc}:\n{text}");
}

fn append(dir: &Path, rel: &str, line: &str) {
    let p = dir.join(rel);
    let mut s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{rel}: {e}"));
    s.push_str(line);
    std::fs::write(&p, s).expect("append");
}

fn strip_wdg_stale(dir: &Path) {
    strip_stale(dir, WDG_OBJ);
}

fn strip_stale(dir: &Path, obj: &str) {
    edit_entry(dir, obj, |l| (!l.starts_with("stale_")).then(|| l.to_string()));
}

/// (d) The control: the unchanged tree passes both gates. Without it, every
/// test below could pass on a gate that fails everything.
#[test]
fn control_unchanged_tree_passes() {
    let dir = clone("control");
    for g in ["object-freshness", "binary-ledger"] {
        let (rc, text) = gate(&dir, g);
        assert_eq!(rc, 0, "{g} must pass on the unchanged tree:\n{text}");
    }
}

/// (a) Garbage bytes under a gated name, with the real ledger.
#[test]
fn garbage_object_fails_with_real_ledger() {
    let dir = clone("garbage-real");
    plant_garbage(&dir);
    assert_fails(&dir, "object-freshness", "bytes hash to");
    assert_fails(&dir, "binary-ledger", "sha256");
}

/// (a) Garbage bytes with the object's KNOWN-STALE ledger lines removed.
#[test]
fn garbage_object_fails_with_emptied_ledger() {
    let dir = clone("garbage-empty");
    plant_garbage(&dir);
    edit_entry(&dir, WDG_OBJ, |l| (!l.starts_with("stale_")).then(|| l.to_string()));
    assert_fails(&dir, "object-freshness", "bytes hash to");
    assert_fails(&dir, "binary-ledger", "sha256");
}

/// (b) A one-line source edit without a rebuild. The object is on the
/// known-stale ledger, which must not excuse further drift.
#[test]
fn source_edit_without_rebuild_fails() {
    let dir = clone("source-edit");
    let p = dir.join(STALE_SRC);
    let mut src = std::fs::read_to_string(&p).expect("gpio-thin source");
    src.push_str("// one-line edit, no rebuild\n");
    std::fs::write(&p, src).expect("edit source");
    assert_fails_on(&dir, "object-freshness", "gpio-thin-cm3.o", "inputs changed");
}

/// (c) A known-stale entry whose expiry has passed.
#[test]
fn expired_ledger_entry_fails() {
    let dir = clone("expired");
    edit_entry(&dir, STALE_OBJ, |l| {
        Some(if l.starts_with("stale_expires") { "stale_expires = \"2020-01-01\"".to_string() } else { l.to_string() })
    });
    assert_fails_on(&dir, "object-freshness", "gpio-thin-cm3.o", "EXPIRED");
}

/// An untracked file in a fresh claim's input dir is an input: a new source
/// file changes the build before it is committed. (Under the date rule this
/// REFUSED for want of a commit date; the digest sees it directly.)
#[test]
fn untracked_input_of_a_fresh_claim_fails() {
    let dir = clone("untracked-input");
    strip_wdg_stale(&dir);
    std::fs::write(dir.join("drivers/wdg-thin/src/planted.rs"), "// untracked\n").expect("plant file");
    assert_fails(&dir, "object-freshness", "inputs changed");
}

/// A declared input that resolves to no file must REFUSE, naming it.
#[test]
fn input_that_does_not_exist_refuses() {
    let dir = clone("missing-input");
    let p = dir.join("drivers/build-os-ts.sh");
    let mut sh = std::fs::read_to_string(&p).expect("builder");
    sh.push_str("# planted: \"$HERE/no-such-input\"\n");
    std::fs::write(&p, sh).expect("edit builder");
    assert_refuses(&dir, "object-freshness", "drivers/no-such-input");
}

// ---- Input classes a reviewer found outside the input set (each was rc 0). ----

/// hm/mpu/switch-thin `generate!` against a local `wit/` world; iso-core fuses hm-thin.
#[test]
fn crate_local_wit_edit_fails() {
    let dir = clone("local-wit");
    append(&dir, "drivers/hm-thin/wit/gust-hm.wit", "// planted\n");
    assert_fails_on(&dir, "object-freshness", "hm-thin-cm3.o", "inputs changed");
    assert_fails_on(&dir, "object-freshness", "iso-core-fused-cm3.o", "inputs changed");
}

/// exec-provider compiles plain/src/executor.rs through `#[path]`; os-ts links it.
#[test]
fn path_included_file_edit_fails() {
    let dir = clone("path-include");
    append(&dir, "plain/src/executor.rs", "// planted\n");
    assert_fails_on(&dir, "object-freshness", "os-ts-cm3.o", "inputs changed");
}

/// time-provider depends on os-time-math through `path =`.
#[test]
fn path_dependency_edit_fails() {
    let dir = clone("path-dep");
    append(&dir, "drivers/os-time-math/src/lib.rs", "// planted\n");
    assert_fails_on(&dir, "object-freshness", "os-time-cm3.o", "inputs changed");
}

/// mpu-thin depends on the root gale crate (`path = "../.."`).
#[test]
fn root_crate_edit_fails() {
    let dir = clone("root-crate");
    append(&dir, "src/lib.rs", "// planted\n");
    assert_fails_on(&dir, "object-freshness", "mpu-thin-cm3.o", "inputs changed");
}

/// stage-crate.sh is sourced, not run, by the crate builder and by
/// build-reloc-cores.sh, and it sets mpu-thin's crate hash (gale#583). An edit to
/// it must make both the crate object and the fused core stale: the input scan
/// follows sibling scripts transitively.
#[test]
fn sourced_helper_edit_fails() {
    let dir = clone("sourced-helper");
    append(&dir, "drivers/stage-crate.sh", "# planted\n");
    assert_fails_on(&dir, "object-freshness", "mpu-thin-cm3.o", "inputs changed");
    assert_fails_on(&dir, "object-freshness", "iso-core-fused-cm3.o", "inputs changed");
    assert_fails_on(&dir, "object-freshness", "hm-thin-cm3.o", "inputs changed");
}

/// A thin driver with no builder recipe (gpio-thin) keeps its synth flags only in
/// RESULTS.md: a flag edit is an input change.
#[test]
fn results_md_flag_edit_fails() {
    let dir = clone("flags");
    let p = dir.join("drivers/gpio-thin/RESULTS.md");
    let text = std::fs::read_to_string(&p).expect("RESULTS.md");
    assert!(text.contains("--all-exports --relocatable"), "the plant needs the flag text");
    std::fs::write(&p, text.replacen("--all-exports --relocatable", "--all-exports --relocatable --no-optimize", 1)).expect("edit");
    assert_fails_on(&dir, "object-freshness", "gpio-thin-cm3.o", "inputs changed");
}

/// The control for the one above: prose in RESULTS.md is not an input.
#[test]
fn results_md_prose_edit_passes() {
    let dir = clone("prose");
    append(&dir, "drivers/gpio-thin/RESULTS.md", "\nA planted paragraph of prose.\n");
    append(&dir, "drivers/wdg-thin/RESULTS.md", "\nA planted paragraph of prose.\n");
    assert_passes(&dir, "object-freshness");
}

/// The ten crate-adjacent objects with a recipe are built by one script: an edit
/// to it is an input change of every one of them.
#[test]
fn crate_builder_edit_fails() {
    let dir = clone("crate-builder");
    append(&dir, "drivers/build-crate-object.sh", "# planted\n");
    for obj in ["wdg-thin-cm3.o", "mpu-thin-cm3.o", "dma-own-cm3.o"] {
        assert_fails_on(&dir, "object-freshness", obj, "inputs changed");
    }
}

/// rust-toolchain.toml beyond its channel.
#[test]
fn rust_toolchain_components_edit_fails() {
    let dir = clone("components");
    let p = dir.join("rust-toolchain.toml");
    let text = std::fs::read_to_string(&p).expect("rust-toolchain.toml");
    assert!(text.contains("\"clippy\"]"), "the plant needs the components list");
    std::fs::write(&p, text.replacen("\"clippy\"]", "\"clippy\", \"rust-src\"]", 1)).expect("edit");
    assert_fails(&dir, "object-freshness", "toolchain pin changed");
}

/// The control for the one above: a comment in the pin file is not a setting.
#[test]
fn varve_comment_edit_passes() {
    let dir = clone("varve-comment");
    append(&dir, "varve.toml", "# a planted comment\n");
    assert_passes(&dir, "object-freshness");
}

/// A `#[path]` leaving the crate that PATH_INCLUDES does not list.
#[test]
fn unlisted_path_include_refuses() {
    let dir = clone("unlisted-path");
    append(&dir, WDG_SRC, "#[path = \"../../uart-thin/src/lib.rs\"]\nmod planted;\n");
    assert_refuses(&dir, "object-freshness", "drivers/uart-thin/src/lib.rs");
}

/// A fresh claim on an object nothing can rebuild (gpio-thin's stale lines
/// removed): no recipe, so no rebuild can back the claim. Both gates fail it.
#[test]
fn fresh_claim_without_a_recipe_fails() {
    let dir = clone("fresh-claim");
    strip_stale(&dir, STALE_OBJ);
    assert_fails_on(&dir, "object-freshness", "gpio-thin-cm3.o", "no recipe");
    assert_fails_on(&dir, "object-rebuild", "gpio-thin-cm3.o", "no rebuild recipe");
}

/// The same fresh claim in a `--depth 1` clone: the gate no longer reads git
/// dates, so a shallow clone answers -- and still fails the claim.
#[test]
fn fresh_claim_in_shallow_clone_still_fails() {
    let dir = clone_with("shallow", true);
    strip_stale(&dir, STALE_OBJ);
    assert_fails_on(&dir, "object-freshness", "gpio-thin-cm3.o", "no recipe");
}

/// The control for the one above: an unchanged shallow clone passes. The date
/// rule REFUSED here (exit 3), which is why CI needed fetch-depth: 0.
#[test]
fn shallow_clone_answers() {
    let dir = clone_with("shallow-control", true);
    assert_passes(&dir, "object-freshness");
}

/// Garbage whose hash was re-recorded matches its record; it is still not an object.
#[test]
fn garbage_with_rerecorded_hash_fails() {
    let dir = clone("rerecorded");
    plant_garbage(&dir);
    let h = {
        // sha256 of the planted bytes, computed by the xtask under test.
        let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["freshness-record"])
            .current_dir(&dir)
            .output()
            .expect("xtask runs");
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let mut lines = text.lines().skip_while(|l| *l != format!("path = \"{WDG_OBJ}\""));
        lines.nth(1).expect("sha256 line").to_string()
    };
    edit_entry(&dir, WDG_OBJ, |l| Some(if l.starts_with("sha256 = ") { h.clone() } else { l.to_string() }));
    assert_fails(&dir, "object-freshness", "not a relocatable object");
    assert_fails(&dir, "binary-ledger", "not a relocatable object");
}

// ---- The os-node objects, recorded fresh after the builder repair (gale#506). ----

const OS_TIME_OBJ: &str = "drivers/os-node/os-time-cm3.o";
const OS_TL_OBJ: &str = "drivers/os-node/os-tl-cm3.o";

/// One flipped byte in a rebuilt object no longer matches its record. The byte
/// lies past the ELF header (inside .text when this was written), so the planted
/// object still reads as a relocatable ARM ELF: only the hash can catch it.
#[test]
fn one_byte_change_to_rebuilt_os_node_fails() {
    let dir = clone("os-node-byte");
    let p = dir.join(OS_TIME_OBJ);
    let mut bytes = std::fs::read(&p).expect("os-time object");
    let at = 0x200;
    assert!(bytes.len() > at, "the plant needs a byte at {at:#x}");
    bytes[at] ^= 0x01;
    std::fs::write(&p, bytes).expect("plant byte");
    assert_fails_on(&dir, "object-freshness", "os-time-cm3.o", "bytes hash to");
    assert_fails_on(&dir, "binary-ledger", "os-time-cm3.o", "sha256");
}

/// A recorded inputs digest that does not match the tree: the record is stale.
#[test]
fn stale_inputs_digest_for_os_node_fails() {
    let dir = clone("os-node-inputs");
    edit_entry(&dir, OS_TL_OBJ, |l| {
        Some(if l.starts_with("inputs_sha256") { format!("inputs_sha256 = \"{}\"", "0".repeat(64)) } else { l.to_string() })
    });
    assert_fails_on(&dir, "object-freshness", "os-tl-cm3.o", "inputs changed");
}

/// The three builders source one shared script; an edit to it is an input change
/// of every object they build.
#[test]
fn shared_builder_library_edit_fails() {
    let dir = clone("os-node-lib");
    append(&dir, "drivers/lib-os-node.sh", "# planted\n");
    for obj in ["os-time-cm3.o", "os-tl-cm3.o", "os-ts-cm3.o"] {
        assert_fails_on(&dir, "object-freshness", obj, "inputs changed");
    }
}

// ---- object-rebuild, with planted builders (gale#506, ci-rebuild). ----
//
// The plants replace drivers/build-crate-object.sh in the clone with a fake that
// keeps its `--list` answer and, for the build, copies a PREPARED object into
// $OUT (or somewhere else). No toolchain is needed, so these run wherever the
// rest of the oracle runs. `--module` aims the gate at wdg-thin alone.

const CRATES: &str = "dma-own hm-thin i2c-thin mpu-thin pwm-thin spi-thin switch-thin timer-thin uart-thin wdg-thin";

/// Replace the crate builder in `dir` with `body` (bash, after `--list` is handled;
/// `$HERE` is drivers/, `$1` the crate), and put `planted` at drivers/.planted.o.
fn plant_builder(dir: &Path, body: &str, planted: Option<&[u8]>) {
    let script = format!(
        "#!/usr/bin/env bash\nset -euo pipefail\nHERE=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\n\
         if [ \"${{1:-}}\" = --list ]; then printf '%s\\n' {CRATES}; exit 0; fi\n{body}\n"
    );
    std::fs::write(dir.join("drivers/build-crate-object.sh"), script).expect("plant builder");
    if let Some(b) = planted {
        std::fs::write(dir.join("drivers/.planted.o"), b).expect("plant object");
    }
}

fn rebuild_wdg(dir: &Path) -> (i32, String) {
    gate_args(dir, &["object-rebuild", "--module", WDG_OBJ])
}

fn wdg_bytes() -> Vec<u8> {
    std::fs::read(repo().join(WDG_OBJ)).expect("wdg-thin object")
}

/// The control: a builder that writes the committed bytes into $OUT passes.
#[test]
fn rebuild_control_identical_bytes_pass() {
    let dir = clone("rebuild-control");
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"", Some(&wdg_bytes()));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 0, "identical bytes must PASS:\n{text}");
    assert!(text.contains("byte-identical"), "{text}");
}

#[test]
fn rebuild_flipped_byte_fails_at_its_offset() {
    let dir = clone("rebuild-flip");
    let mut b = wdg_bytes();
    assert!(b.len() > 0x100);
    b[0x100] ^= 1;
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"", Some(&b));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "a flipped byte must FAIL:\n{text}");
    assert!(text.contains("differs from the committed object at byte 0x100"), "{text}");
}

#[test]
fn rebuild_appended_byte_fails_at_the_old_length() {
    let dir = clone("rebuild-append");
    let mut b = wdg_bytes();
    let len = b.len();
    b.push(0);
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"", Some(&b));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "an appended byte must FAIL:\n{text}");
    assert!(text.contains(&format!("at byte {len:#x}")), "{text}");
}

#[test]
fn rebuild_missing_byte_fails() {
    let dir = clone("rebuild-truncate");
    let b = wdg_bytes();
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"", Some(&b[..b.len() - 1]));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "a missing byte must FAIL:\n{text}");
    assert!(text.contains(&format!("at byte {:#x}", b.len() - 1)), "{text}");
}

#[test]
fn rebuild_that_writes_nothing_fails() {
    let dir = clone("rebuild-nothing");
    plant_builder(&dir, "exit 0", None);
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "exit 0 with no object must FAIL:\n{text}");
    assert!(text.contains("wrote no wdg-thin-cm3.o"), "{text}");
}

/// A builder that ignores $OUT and writes the committed object in place: the
/// object it leaves is even the right bytes, so only the in-place check sees it.
#[test]
fn rebuild_that_writes_in_place_fails() {
    let dir = clone("rebuild-in-place");
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$HERE/$1/$1-cm3.o\"", Some(&wdg_bytes()));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "an in-place write must FAIL:\n{text}");
    assert!(text.contains("wrote the committed drivers/wdg-thin/wdg-thin-cm3.o in place"), "{text}");
}

/// The same, but it ALSO writes the right bytes to $OUT and only touches the
/// committed file: the mtime is the only evidence.
#[test]
fn rebuild_that_touches_in_place_fails() {
    let dir = clone("rebuild-touch");
    plant_builder(
        &dir,
        "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"; touch -t 203001010000 \"$HERE/$1/$1-cm3.o\"",
        Some(&wdg_bytes()),
    );
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "an in-place touch must FAIL:\n{text}");
    assert!(text.contains("in place"), "{text}");
}

/// Builder exit 3 with the refusal marker (the pin does not resolve a tool) is
/// REFUSE, never a pass.
#[test]
fn rebuild_refusal_is_refuse_not_pass() {
    let dir = clone("rebuild-refuse");
    plant_builder(
        &dir,
        "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"; echo synth >> \"$GALE_REBUILD_REFUSAL\"; exit 3",
        Some(&wdg_bytes()),
    );
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 3, "builder exit 3 with the marker must REFUSE (exit 3):\n{text}");
    assert!(text.contains("could not resolve a pinned tool (synth)"), "{text}");
}

/// Exit 3 WITHOUT the marker is some tool under `set -e` exiting 3: FAIL.
#[test]
fn rebuild_unmarked_exit_3_fails() {
    let dir = clone("rebuild-exit3");
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"; exit 3", Some(&wdg_bytes()));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "an unmarked exit 3 must FAIL:\n{text}");
    assert!(text.contains("without the refusal marker"), "{text}");
}

/// A builder that writes into an in-tree target/ dir (even with the right bytes
/// in $OUT) is caught.
#[test]
fn rebuild_into_an_in_tree_target_dir_fails() {
    let dir = clone("rebuild-target");
    plant_builder(
        &dir,
        "mkdir -p \"$HERE/$1/target/wasm32-unknown-unknown/release\"; echo x > \"$HERE/$1/target/wasm32-unknown-unknown/release/core.wasm\"; cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"",
        Some(&wdg_bytes()),
    );
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "an in-tree target/ write must FAIL:\n{text}");
    assert!(text.contains("into a target/ dir under drivers/"), "{text}");
}

/// Every builder runs and every finding is reported: one crate fails, the other
/// crates and the four builder objects refuse. FAIL, and the refusals are listed.
#[test]
fn rebuild_reports_failures_and_refusals_together() {
    let dir = clone("rebuild-mixed");
    plant_builder(
        &dir,
        "if [ \"$1\" = wdg-thin ]; then exit 1; fi; echo wac >> \"$GALE_REBUILD_REFUSAL\"; exit 3",
        None,
    );
    for b in ["build-os-time.sh", "build-os-tl.sh", "build-os-ts.sh", "build-iso-core.sh"] {
        std::fs::write(dir.join("drivers").join(b), "echo meld >> \"$GALE_REBUILD_REFUSAL\"; exit 3\n").expect("plant");
    }
    let (rc, text) = gate(&dir, "object-rebuild");
    assert_eq!(rc, 1, "a failure among refusals must FAIL:\n{text}");
    assert!(text.contains("wdg-thin-cm3.o: drivers/build-crate-object.sh wdg-thin no longer builds it"), "{text}");
    assert!(text.contains("13 object(s) not judged (refused)"), "{text}");
}

/// --module on an object the ledger does not record as fresh: nothing to
/// rebuild, so REFUSE rather than pass vacuously.
#[test]
fn rebuild_module_not_fresh_refuses() {
    let dir = clone("rebuild-not-fresh");
    for m in [STALE_OBJ, "drivers/no-such-object.o"] {
        let (rc, text) = gate_args(&dir, &["object-rebuild", "--module", m]);
        assert_eq!(rc, 3, "--module {m} must REFUSE:\n{text}");
        assert!(text.contains("nothing to rebuild"), "{text}");
    }
}

/// Two stale_ lines on an object that HAS a recipe (os-ts) are not a way out
/// of its rebuild: both gates fail it.
#[test]
fn known_stale_with_a_recipe_fails() {
    let dir = clone("stale-opt-out");
    edit_entry(&dir, "drivers/os-node/os-ts-cm3.o", |l| {
        Some(if l.starts_with("toolchain = ") {
            format!("{l}\nstale_issue = \"#506\"\nstale_expires = \"2027-01-31\"")
        } else {
            l.to_string()
        })
    });
    assert_fails_on(&dir, "object-freshness", "os-ts-cm3.o", "not an opt-out");
    assert_fails_on(&dir, "object-rebuild", "os-ts-cm3.o", "not an opt-out");
}

/// A recipe crate whose object goes known-stale breaks build-crate-object.sh's
/// promise that its crate list is the fresh crate-adjacent set.
#[test]
fn crate_list_must_equal_the_fresh_crate_objects() {
    let dir = clone("crate-set");
    edit_entry(&dir, WDG_OBJ, |l| {
        Some(if l.starts_with("toolchain = ") {
            format!("{l}\nstale_issue = \"#506\"\nstale_expires = \"2027-01-31\"")
        } else {
            l.to_string()
        })
    });
    let (rc, text) = gate(&dir, "object-rebuild");
    assert_eq!(rc, 1, "a crate-set drift must FAIL:\n{text}");
    assert!(text.contains("is not the set of fresh crate-adjacent objects"), "{text}");
}

/// Any other non-zero exit is a FAIL, even with the right bytes in $OUT.
#[test]
fn rebuild_failure_exit_fails() {
    let dir = clone("rebuild-exit1");
    plant_builder(&dir, "cp \"$HERE/.planted.o\" \"$OUT/$1-cm3.o\"; exit 1", Some(&wdg_bytes()));
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "builder exit 1 must FAIL:\n{text}");
    assert!(text.contains("no longer builds it"), "{text}");
}

/// A builder whose crate list drifts from the gate's: FAIL, so a crate cannot
/// be dropped from the script while the gate still believes it is rebuilt.
#[test]
fn rebuild_crate_list_drift_fails() {
    let dir = clone("rebuild-list");
    let p = dir.join("drivers/build-crate-object.sh");
    let text = std::fs::read_to_string(&p).expect("builder");
    assert!(text.contains(" wdg-thin\""), "the plant needs the CRATES line");
    std::fs::write(&p, text.replacen(" wdg-thin\"", "\"", 1)).expect("edit");
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "a crate-list drift must FAIL:\n{text}");
    assert!(text.contains("--list says"), "{text}");
}

// ---- object-rebuild with the real toolchain. Needs varve and the pinned layer;
// run by the object-rebuild CI job (`cargo test ... -- --ignored`), not skipped there.

/// The real wdg-thin builder reproduces the committed bytes.
#[test]
#[ignore = "needs varve + the pinned layer; run by the object-freshness CI job"]
fn real_rebuild_of_wdg_thin_passes() {
    let dir = clone("real-wdg");
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 0, "the real wdg-thin rebuild must PASS:\n{text}");
}

/// A stale core wasm left in an in-tree target/ must not reach the output.
/// build-reloc-cores.sh used to `find <crate>/target` for the core, and picked a
/// pre-existing one up when cargo built elsewhere. Garbage there now changes
/// nothing: iso-core still rebuilds byte-identical, and the plant is untouched.
#[test]
#[ignore = "needs varve + the pinned layer; run by the object-freshness CI job"]
fn stale_in_tree_core_does_not_reach_the_output() {
    let dir = clone("real-stale-core");
    let rel = dir.join("drivers/hm-thin/target/wasm32-unknown-unknown/release");
    std::fs::create_dir_all(&rel).expect("plant dir");
    let planted = rel.join("gust_hm_thin.wasm");
    std::fs::write(&planted, b"\0asm stale core").expect("plant wasm");
    let ok = Command::new("touch").args(["-t", "202001010000"]).arg(&planted).status().expect("touch");
    assert!(ok.success());
    let before = std::fs::metadata(&planted).and_then(|m| m.modified()).expect("mtime");
    let (rc, text) = gate_args(&dir, &["object-rebuild", "--module", "drivers/iso-core-fused-cm3.o"]);
    assert_eq!(rc, 0, "iso-core must rebuild byte-identical despite the stale core:\n{text}");
    assert_eq!(std::fs::metadata(&planted).and_then(|m| m.modified()).expect("mtime"), before, "the plant was touched");
}

/// The negative control for dropping the date rule: a code change to wdg-thin
/// with the record RE-TAKEN but no rebuild. object-freshness cannot see it (the
/// record matches the tree; this is its stated blind spot) and passes;
/// object-rebuild builds different bytes and fails.
#[test]
#[ignore = "needs varve + the pinned layer; run by the object-freshness CI job"]
fn rerecorded_without_rebuild_is_caught_by_the_rebuild() {
    let dir = clone("real-rerecord");
    let p = dir.join(WDG_SRC);
    let src = std::fs::read_to_string(&p).expect("wdg-thin source");
    std::fs::write(&p, format!("{src}\n#[no_mangle]\npub extern \"C\" fn planted_export(x: u32) -> u32 {{ x.wrapping_mul(2654435761) }}\n"))
        .expect("edit source");
    let out = Command::new(env!("CARGO_BIN_EXE_xtask")).arg("freshness-record").current_dir(&dir).output().expect("xtask runs");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut lines = text.lines().skip_while(|l| *l != format!("path = \"{WDG_OBJ}\""));
    let rec = lines.nth(2).expect("inputs_sha256 line").split("  #").next().expect("line").to_string();
    edit_entry(&dir, WDG_OBJ, |l| Some(if l.starts_with("inputs_sha256 = ") { rec.clone() } else { l.to_string() }));
    assert_passes(&dir, "object-freshness");
    let (rc, text) = rebuild_wdg(&dir);
    assert_eq!(rc, 1, "the rebuild must FAIL on the unrebuilt object:\n{text}");
    assert!(text.contains("differs from the committed object"), "{text}");
}

/// The environment the object-rebuild gate scrubs before it runs a builder.
const SCRUBBED: &[&str] = &[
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

/// Run the three os-node builders in `dir` with their intermediates kept, and
/// return every guest core wasm cargo wrote and every object, by
/// `<builder>/<file>`.
fn os_node_outputs(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut got = std::collections::BTreeMap::new();
    let out = dir.join(".osnode-out");
    for b in ["build-os-time.sh", "build-os-tl.sh", "build-os-ts.sh"] {
        let mut cmd = Command::new("bash");
        cmd.arg(dir.join("drivers").join(b)).env("OSNODE", &out).env("OSNODE_KEEP", "1").current_dir(dir);
        for v in SCRUBBED {
            cmd.env_remove(v);
        }
        let o = cmd.output().expect("bash runs");
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let kept = text
            .lines()
            .find_map(|l| l.strip_prefix("intermediates kept in "))
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("{b} named no intermediates dir:\n{text}"));
        assert!(o.status.success(), "{b} failed in {}:\n{text}", dir.display());
        let rel = kept.join("target/wasm32-unknown-unknown/release");
        let mut cores = 0;
        for e in std::fs::read_dir(&rel).expect("release dir") {
            let p = e.expect("entry").path();
            if p.extension().is_some_and(|x| x == "wasm") {
                let f = p.file_name().expect("name").to_string_lossy().to_string();
                got.insert(format!("{b}/{f}"), std::fs::read(&p).expect("core wasm"));
                cores += 1;
            }
        }
        assert!(cores >= 2, "{b}: expected at least an app and a provider core, found {cores}");
        std::fs::remove_dir_all(&kept).expect("remove intermediates");
    }
    for e in std::fs::read_dir(&out).expect("object dir") {
        let p = e.expect("entry").path();
        got.insert(format!("objects/{}", p.file_name().expect("name").to_string_lossy()), std::fs::read(&p).expect("object"));
    }
    got
}

/// gale#586: the os-node guests are built from two checkouts of one tree at two
/// paths, and every core wasm and every object must be the same bytes.
/// time-provider depends on `../os-time-math`, outside its workspace; built in
/// place, cargo hashed that dependency by its absolute path, so the crate hash in
/// time-provider's mangled names changed with the checkout path and its core wasm
/// differed (the objects happened to agree: loom drops the names). Staged through
/// stage-crate.sh, the hash is the same from every path.
#[test]
#[ignore = "needs varve + the pinned layer; run by the object-freshness CI job"]
fn os_node_cores_do_not_depend_on_the_checkout_path() {
    let a = os_node_outputs(&clone("osnode-path-a"));
    let b = os_node_outputs(&clone("osnode-path-b-a-longer-and-different-path"));
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "the two checkouts built different file sets");
    assert!(a.keys().any(|k| k.ends_with("/gust_time_provider.wasm")), "time-provider's core is the subject: {:?}", a.keys());
    let differ: Vec<String> = a
        .iter()
        .filter(|(k, v)| b[*k] != **v)
        .map(|(k, v)| {
            let w = &b[k];
            let at = v.iter().zip(w.iter()).position(|(x, y)| x != y).unwrap_or(v.len().min(w.len()));
            format!("{k}: {} vs {} bytes, first difference at {at:#x}", v.len(), w.len())
        })
        .collect();
    assert!(differ.is_empty(), "built bytes depend on the checkout path:\n{}", differ.join("\n"));
}
