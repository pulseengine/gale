//! The Renode reference for gust_two_tenant (REQ-OS-MPU-001's kill-criterion):
//! `cargo xtask renode-two-tenant {build|run|check|self-test}`.
//!
//! Until this existed the reference was reachable only by hand, through
//! drivers/run-two-tenant.sh and a locally edited memory map, so "the hosted
//! verdict equals the Renode verdict" had nothing recorded to equal. Now:
//!
//! - `build` compiles os/gust/renode-test/two_tenant.wat with the PINNED synth
//!   (`varve which synth`, no fallback), refuses an object without synth's
//!   region table, and links both arms of gust_two_tenant against
//!   two_tenant_memory.x: `gust_two_tenant.elf` (regions programmed) and
//!   `gust_two_tenant_noregions.elf` (feature `no-regions`).
//! - The two renode_test targets in os/gust/renode-test/BUILD.bazel run them.
//!   The robot decides nothing: it writes the image's eight REPORT words to
//!   `two_tenant_<arm>.record`.
//! - `check` compares those records against os/gust/renode-test/two_tenant.expected.
//!   The verdict is here, in Rust, and nowhere else.
//! - `run` is the local equivalent of the Bazel targets (renode-test directly,
//!   for hosts the hermetic Linux Renode does not run on), followed by `check`.
//!
//! REPORT layout, from os/gust/src/bin/gust_two_tenant.rs:
//!   [0] verdict word   [1] step marker   [2] memory 0 base
//!   [3] memory 1 base, overwritten with b_load(0) if the escape did not fault
//!   [4] CONTROL read back after the privilege drop (bit 0 = nPRIV)
//!   [5..7] MPU diagnostics (TYPE, CTRL, RASR of region 1)

use crate::verdict::{Verdict, EXIT_FAIL, EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const GUST: &str = "os/gust";
const RENODE: &str = "os/gust/renode-test";
const WAT: &str = "os/gust/renode-test/two_tenant.wat";
const MEMORY_MAP: &str = "os/gust/renode-test/two_tenant_memory.x";
const ROBOT: &str = "os/gust/renode-test/gust_two_tenant.robot";
const REPL: &str = "os/gust/renode-test/gust_two_tenant.repl";
pub const EXPECTED: &str = "os/gust/renode-test/two_tenant.expected";
/// The gate name: `cargo xtask check renode-two-tenant` reads the Bazel run's records.
pub const NAME: &str = "renode-two-tenant";
/// Relative to os/gust (cargo's cwd for the build).
const TARGET_DIR: &str = "target/renode-two-tenant";
const TRIPLE: &str = "thumbv7m-none-eabi";
const BIN: &str = "gust_two_tenant";

/// One arm of the matched pair.
pub struct Arm {
    /// The key in two_tenant.expected and the robot's ARM variable.
    pub key: &'static str,
    /// The image stem, as BUILD.bazel names it (`":<stem>.elf"`).
    pub stem: &'static str,
    /// Cargo features on top of the defaults.
    pub features: &'static [&'static str],
    /// The renode_test target that runs it.
    pub target: &'static str,
}

pub const ARMS: [Arm; 2] = [
    Arm { key: "on", stem: "gust_two_tenant", features: &[], target: "gust-two-tenant-renode" },
    Arm {
        key: "off",
        stem: "gust_two_tenant_noregions",
        features: &["no-regions"],
        target: "gust-two-tenant-noregions-renode",
    },
];

/// Images this module builds; `renode-elfs` leaves them alone (they need the
/// pinned synth and their own memory map).
pub fn owns(stem: &str) -> bool {
    ARMS.iter().any(|a| a.stem == stem)
}

/// Where a Bazel run leaves an arm's record (run with --nozip_undeclared_test_outputs).
fn bazel_record(repo: &Path, a: &Arm) -> PathBuf {
    repo.join(RENODE)
        .join("bazel-testlogs")
        .join(a.target)
        .join("test.outputs")
        .join(format!("two_tenant_{}.record", a.key))
}

pub fn main(repo: &Path, args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("build") if args.len() == 1 => build(repo),
        Some("check") => match parse_check_args(repo, &args[1..]) {
            Ok((on, off, exp)) => report(check_files(&on, &off, &exp)),
            Err(m) => {
                eprintln!("renode-two-tenant check: {m}");
                EXIT_USAGE
            }
        },
        Some("run") => run(repo, &args[1..]),
        Some("self-test") if args.len() == 1 => report(self_test(repo, None)),
        _ => {
            eprintln!(
                "usage:\n  \
                 cargo xtask renode-two-tenant build\n  \
                 cargo xtask renode-two-tenant check [--records DIR | --on FILE --off FILE] [--expected FILE]\n  \
                 cargo xtask renode-two-tenant run [--renode-test PATH]\n  \
                 cargo xtask renode-two-tenant self-test"
            );
            EXIT_USAGE
        }
    }
}

fn report(v: Verdict) -> i32 {
    println!("renode-two-tenant:");
    println!("{v}");
    v.code()
}

// ---------------------------------------------------------------------------
// check: the verdict
// ---------------------------------------------------------------------------

fn parse_check_args(repo: &Path, args: &[String]) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let mut on = None;
    let mut off = None;
    let mut records = None;
    let mut exp = repo.join(EXPECTED);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a path"))?;
        match a.as_str() {
            "--on" => on = Some(PathBuf::from(v)),
            "--off" => off = Some(PathBuf::from(v)),
            "--records" => records = Some(PathBuf::from(v)),
            "--expected" => exp = PathBuf::from(v),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let (on, off) = match (records, on, off) {
        (Some(d), None, None) => (d.join("two_tenant_on.record"), d.join("two_tenant_off.record")),
        (None, Some(a), Some(b)) => (a, b),
        (None, None, None) => (bazel_record(repo, &ARMS[0]), bazel_record(repo, &ARMS[1])),
        _ => return Err("give --records DIR, or both --on and --off, or neither (Bazel's outputs)".into()),
    };
    Ok((on, off, exp))
}

/// `cargo xtask check renode-two-tenant`: the records a Bazel run of both targets left.
pub fn gate_run(repo: &Path, _t: Option<&str>) -> Verdict {
    check_files(&bazel_record(repo, &ARMS[0]), &bazel_record(repo, &ARMS[1]), &repo.join(EXPECTED))
}

fn check_files(on: &Path, off: &Path, exp: &Path) -> Verdict {
    let read = |p: &Path| fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let (e, a, b) = match (read(exp), read(on), read(off)) {
        (Ok(e), Ok(a), Ok(b)) => (e, a, b),
        (Err(m), _, _) | (_, Err(m), _) | (_, _, Err(m)) => return Verdict::Refused(m),
    };
    let mut v = judge(&e, &a, &b);
    if let Verdict::Pass(l) | Verdict::Fail(l) = &mut v {
        l.insert(0, format!("expected: {}", exp.display()));
        l.insert(1, format!("on  record: {}", on.display()));
        l.insert(2, format!("off record: {}", off.display()));
    }
    v
}

/// two_tenant.expected: `key 0xHHHHHHHH` lines, `#` comments. Keys: `on`, `off`
/// (the verdict word each arm must leave in REPORT[0]), `step` (the marker both
/// arms must have reached: the escape was issued), `landed` (what tenant B must
/// read at offset 0 when the escape was not contained).
pub(crate) fn parse_words(text: &str, what: &str, sep: char) -> Result<BTreeMap<String, u32>, String> {
    let mut m = BTreeMap::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (k, v) = match sep {
            '=' => line.split_once('='),
            _ => line.split_once(char::is_whitespace),
        }
        .ok_or(format!("{what} line {}: not `key{sep}value`: {raw:?}", i + 1))?;
        let (k, v) = (k.trim(), v.trim());
        if k == "arm" {
            // One record, one arm: a record naming two arms (or one twice) is two runs
            // concatenated, and whichever label was checked would be the wrong half.
            if m.keys().any(|k: &String| k.starts_with("arm:")) {
                return Err(format!("{what} line {}: a second `arm=` label ({v}): one record must name one arm", i + 1));
            }
            m.insert(format!("arm:{v}"), 0);
            continue;
        }
        let hex = v
            .strip_prefix("0x")
            .or_else(|| v.strip_prefix("0X"))
            .ok_or(format!("{what} line {}: {k} is not a 0x word: {v:?}", i + 1))?;
        let w = u32::from_str_radix(hex, 16).map_err(|e| format!("{what} line {}: {k}: {e}", i + 1))?;
        if m.insert(k.to_string(), w).is_some() {
            return Err(format!("{what}: {k} appears twice"));
        }
    }
    Ok(m)
}

/// The record of one arm: REPORT[0..8], and the arm it says it ran.
fn parse_record(text: &str, arm: &str) -> Result<[u32; 8], String> {
    let m = parse_words(text, &format!("{arm} record"), '=')?;
    if !m.contains_key(&format!("arm:{arm}")) {
        return Err(format!("the {arm} record does not say arm={arm} (records swapped or mislabelled)"));
    }
    let mut r = [0u32; 8];
    for (i, w) in r.iter_mut().enumerate() {
        *w = *m
            .get(&format!("report{i}"))
            .ok_or(format!("the {arm} record has no report{i} (truncated run)"))?;
    }
    Ok(r)
}

pub fn judge(expected: &str, on: &str, off: &str) -> Verdict {
    let e = match parse_words(expected, "two_tenant.expected", ' ') {
        Ok(e) => e,
        Err(m) => return Verdict::Refused(m),
    };
    let mut want = BTreeMap::new();
    for k in ["on", "off", "step", "landed"] {
        match e.get(k) {
            Some(w) => {
                want.insert(k, *w);
            }
            None => return Verdict::Refused(format!("two_tenant.expected has no `{k}` word")),
        }
    }
    if want["on"] == want["off"] {
        return Verdict::Refused(format!(
            "two_tenant.expected records the same word 0x{:08X} for both arms: the pair cannot discriminate",
            want["on"]
        ));
    }
    let (r_on, r_off) = match (parse_record(on, "on"), parse_record(off, "off")) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(m), _) | (_, Err(m)) => return Verdict::Refused(m),
    };
    let mut lines = Vec::new();
    let mut bad = Vec::new();
    for (arm, r) in [("on", &r_on), ("off", &r_off)] {
        lines.push(format!(
            "{arm:>3}: REPORT[0]=0x{:08X} step=0x{:08X} mem0=0x{:08X} [3]=0x{:08X} CONTROL=0x{:08X}",
            r[0], r[1], r[2], r[3], r[4]
        ));
        if r[0] != want[arm] {
            bad.push(format!(
                "{arm}: REPORT[0] is 0x{:08X}, two_tenant.expected records 0x{:08X}",
                r[0], want[arm]
            ));
        }
        if r[1] != want["step"] {
            bad.push(format!(
                "{arm}: step marker 0x{:08X}, not 0x{:08X}: the escape was not issued, so the verdict says nothing",
                r[1], want["step"]
            ));
        }
        if r[4] & 1 != 1 {
            bad.push(format!(
                "{arm}: CONTROL read back 0x{:08X}, nPRIV not set: Renode grants a privileged escape, so this run proves nothing",
                r[4]
            ));
        }
    }
    // The off arm is the negative control: the escape must be OBSERVED in tenant B.
    if r_off[3] != want["landed"] {
        bad.push(format!(
            "off: tenant B reads 0x{:08X} at offset 0, not 0x{:08X}: the escape did not land, so the control does not discriminate",
            r_off[3], want["landed"]
        ));
    }
    // And with regions programmed it must not have.
    if r_on[3] == want["landed"] {
        bad.push(format!("on: REPORT[3] holds the escape word 0x{:08X}: tenant B was written", want["landed"]));
    }
    if bad.is_empty() {
        lines.push(format!(
            "both arms equal the recorded reference (on 0x{:08X}, off 0x{:08X} with the write landing in B)",
            want["on"], want["off"]
        ));
        Verdict::Pass(lines)
    } else {
        lines.extend(bad.into_iter().map(|b| format!("FAIL: {b}")));
        Verdict::Fail(lines)
    }
}

// ---------------------------------------------------------------------------
// build: object from the pinned synth, then both arms
// ---------------------------------------------------------------------------

/// `varve which <tool>`, run in the repo: the pinned binary or an error. No PATH
/// fallback, because a bare `synth` on PATH can be any version.
fn pinned(repo: &Path, tool: &str) -> Result<(PathBuf, String), String> {
    let out = Command::new("varve")
        .args(["which", tool])
        .current_dir(repo)
        .output()
        .map_err(|e| format!("cannot run `varve which {tool}` ({e}); install varve: there is no fallback"))?;
    if !out.status.success() {
        return Err(format!(
            "`varve which {tool}` failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let bin = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string();
    let bin = PathBuf::from(bin);
    if !bin.is_file() {
        return Err(format!("`varve which {tool}` gave {}, which is not a file", bin.display()));
    }
    let v = Command::new(&bin).arg("--version").output().map_err(|e| format!("{}: {e}", bin.display()))?;
    let first = String::from_utf8_lossy(&v.stdout).lines().next().unwrap_or("").trim().to_string();
    if !v.status.success() || !first.starts_with(tool) {
        return Err(format!("{} does not answer --version as {tool} (got {first:?})", bin.display()));
    }
    Ok((bin, first))
}

fn run_ok(c: &mut Command, what: &str) -> Result<(), String> {
    let out = c.output().map_err(|e| format!("{what}: cannot run: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let so = String::from_utf8_lossy(&out.stdout);
    let tail: Vec<&str> = err.lines().chain(so.lines()).filter(|l| !l.trim().is_empty()).rev().take(8).collect();
    Err(format!("{what} failed ({}): {}", out.status, tail.into_iter().rev().collect::<Vec<_>>().join(" | ")))
}

/// Restores os/gust/memory.x however the build ends (the pattern silicon.rs uses).
/// memory.x is found through the linker's working directory, so it cannot be
/// overridden by an extra -L or -T; the file itself has to be the map.
struct MemoryGuard {
    path: PathBuf,
    original: Vec<u8>,
}
impl Drop for MemoryGuard {
    fn drop(&mut self) {
        let _ = fs::write(&self.path, &self.original);
    }
}

fn build(repo: &Path) -> i32 {
    match build_inner(repo) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            EXIT_PASS
        }
        Err((code, m)) => {
            eprintln!("renode-two-tenant build: {m}");
            code
        }
    }
}

fn build_inner(repo: &Path) -> Result<Vec<String>, (i32, String)> {
    let refuse = |m: String| (EXIT_REFUSED, m);
    let fail = |m: String| (EXIT_FAIL, m);
    let mut lines = Vec::new();

    let (synth, sv) = pinned(repo, "synth").map_err(refuse)?;
    let (wt, wv) = pinned(repo, "wasm-tools").map_err(refuse)?;
    lines.push(format!("synth: {sv} (varve pin)"));
    lines.push(format!("wasm-tools: {wv} (varve pin)"));

    let gust = repo.join(GUST);
    let work = gust.join(TARGET_DIR);
    fs::create_dir_all(&work).map_err(|e| refuse(format!("mkdir {}: {e}", work.display())))?;
    let wasm = work.join("two_tenant.wasm");
    let obj = work.join("two_tenant.o");
    let _ = fs::remove_file(&obj);
    run_ok(Command::new(&wt).arg("parse").arg(repo.join(WAT)).arg("-o").arg(&wasm), "wasm-tools parse")
        .map_err(fail)?;
    run_ok(
        Command::new(&synth)
            .arg("compile")
            .arg(&wasm)
            .args(["--target", "cortex-m3", "--all-exports", "--relocatable", "--embedder-data-init", "-o"])
            .arg(&obj),
        "synth compile",
    )
    .map_err(fail)?;

    // REFUSE an object without the region table. An older synth compiles this module
    // happily and emits no table; the probe would then program nothing, take no fault,
    // and report ESCAPED: a finding-shaped artefact of the toolchain, not of isolation.
    let bytes = fs::read(&obj).map_err(|e| refuse(format!("read {}: {e}", obj.display())))?;
    let syms = elf32_defined_symbols(&bytes).map_err(|m| refuse(format!("{}: {m}", obj.display())))?;
    let need = ["__synth_mem_base_1", "__synth_mem_size_0", "__synth_mem_size_1", "a_store", "a_load", "b_load", "a_escape"];
    let missing: Vec<&str> = need.iter().copied().filter(|n| !syms.iter().any(|s| s == n)).collect();
    if !missing.is_empty() {
        return Err(refuse(format!(
            "{sv} emitted no {} in the two-tenant object: without synth's region table there is \
             nothing to program regions from, and the run would report ESCAPED for a toolchain reason",
            missing.join(", ")
        )));
    }
    lines.push(format!("object: {} (region table present)", obj.display()));

    // Link both arms against the Renode memory map, then put memory.x back.
    let mem = gust.join("memory.x");
    let original = fs::read(&mem).map_err(|e| refuse(format!("read {}: {e}", mem.display())))?;
    let map = fs::read(repo.join(MEMORY_MAP)).map_err(|e| refuse(format!("read {MEMORY_MAP}: {e}")))?;
    let mut digests = Vec::new();
    {
        let _guard = MemoryGuard { path: mem.clone(), original: original.clone() };
        fs::write(&mem, &map).map_err(|e| refuse(format!("write {}: {e}", mem.display())))?;
        for a in &ARMS {
            let out_dir = gust.join(TARGET_DIR).join(TRIPLE).join("release");
            // Force a relink: memory.x is not a cargo input, and cargo re-copies the
            // binary from deps/ if only the top-level one is removed.
            let _ = fs::remove_file(out_dir.join(BIN));
            if let Ok(rd) = fs::read_dir(out_dir.join("deps")) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with(&format!("{BIN}-")) {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
            let mut c = Command::new("cargo");
            c.current_dir(&gust)
                .args(["build", "--locked", "--release", "--bin", BIN, "--target-dir", TARGET_DIR])
                .env("GUST_TWO_TENANT_O", &obj)
                .env_remove("GUST_TWO_TENANT_MEM1_AT");
            if !a.features.is_empty() {
                c.args(["--features", &a.features.join(",")]);
            }
            run_ok(&mut c, &format!("cargo build ({} arm)", a.key)).map_err(fail)?;
            let to = repo.join(RENODE).join(format!("{}.elf", a.stem));
            fs::copy(out_dir.join(BIN), &to).map_err(|e| fail(format!("copy {}: {e}", to.display())))?;
            let elf = fs::read(&to).map_err(|e| fail(format!("read {}: {e}", to.display())))?;
            digests.push(crate::sha256::hex(&elf));
            lines.push(format!("{}.elf <- {BIN} {:?} sha256 {}", a.stem, a.features, digests.last().unwrap()));
        }
    }
    if fs::read(&mem).map_err(|e| refuse(format!("read {}: {e}", mem.display())))? != original {
        return Err(refuse(format!("{} was not restored; restore it from git before anything else", mem.display())));
    }
    // The arms must be different images. Building them in a loop once left the
    // negative-control binary in place when a step failed, and the next run reported
    // ESCAPED for what looked like the programmed arm.
    if digests[0] == digests[1] {
        return Err(fail("both arms produced the same image: the no-regions feature did not take".into()));
    }
    Ok(lines)
}

/// Names of the DEFINED symbols (st_shndx != SHN_UNDEF) in an ELF32 little-endian
/// object's symbol table. Enough ELF for one question; no dependency for it.
pub fn elf32_defined_symbols(b: &[u8]) -> Result<Vec<String>, String> {
    let u16_at = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or("truncated");
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or("truncated");
    if b.get(0..6) != Some(&[0x7f, b'E', b'L', b'F', 1, 1]) {
        return Err("not an ELF32 little-endian file".into());
    }
    let shoff = u32_at(0x20)? as usize;
    let shentsize = u16_at(0x2E)? as usize;
    let shnum = u16_at(0x30)? as usize;
    if shentsize < 40 {
        return Err("section header entries too small".into());
    }
    let sh = |i: usize| -> Result<(u32, usize, usize, usize, usize), String> {
        let o = shoff + i * shentsize;
        Ok((
            u32_at(o + 4)?,           // sh_type
            u32_at(o + 16)? as usize, // sh_offset
            u32_at(o + 20)? as usize, // sh_size
            u32_at(o + 24)? as usize, // sh_link
            u32_at(o + 36)? as usize, // sh_entsize
        ))
    };
    let mut names = Vec::new();
    let mut found = false;
    for i in 0..shnum {
        let (ty, off, size, link, ent) = sh(i)?;
        if ty != 2 {
            continue; // SHT_SYMTAB
        }
        found = true;
        let (_, stroff, strsize, _, _) = sh(link)?;
        let strtab = b.get(stroff..stroff + strsize).ok_or("string table out of range")?;
        let ent = if ent == 0 { 16 } else { ent };
        for s in 0..size / ent {
            let o = off + s * ent;
            let name = u32_at(o)? as usize;
            let shndx = u16_at(o + 14)?;
            if shndx == 0 || name >= strtab.len() {
                continue;
            }
            let end = strtab[name..].iter().position(|&c| c == 0).map_or(strtab.len(), |p| name + p);
            names.push(String::from_utf8_lossy(&strtab[name..end]).into_owned());
        }
    }
    if !found {
        return Err("no symbol table".into());
    }
    Ok(names)
}

// ---------------------------------------------------------------------------
// run: renode-test directly, for hosts without the hermetic Linux Renode
// ---------------------------------------------------------------------------

fn run(repo: &Path, args: &[String]) -> i32 {
    let mut renode_test = PathBuf::from("renode-test");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (a.as_str(), it.next()) {
            ("--renode-test", Some(p)) => renode_test = PathBuf::from(p),
            _ => {
                eprintln!("renode-two-tenant run: usage: run [--renode-test PATH]");
                return EXIT_USAGE;
            }
        }
    }
    let records = repo.join(GUST).join(TARGET_DIR).join("records");
    let _ = fs::remove_dir_all(&records);
    for a in &ARMS {
        let elf = repo.join(RENODE).join(format!("{}.elf", a.stem));
        if !elf.is_file() {
            eprintln!("renode-two-tenant run: {} is missing; run `cargo xtask renode-two-tenant build` first", elf.display());
            return EXIT_REFUSED;
        }
        let dir = records.join(a.key);
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!("renode-two-tenant run: mkdir {}: {e}", dir.display());
            return EXIT_REFUSED;
        }
        // cwd = the arm's directory: renode-test leaves its robot logs in the cwd. The
        // records of both arms go to `records` itself, the layout `check --records` reads.
        let st = Command::new(&renode_test)
            .current_dir(&dir)
            .arg(repo.join(ROBOT))
            .args(["--variable", &format!("ARM:{}", a.key)])
            .arg("--variable")
            .arg(format!("ELF:{}", elf.display()))
            .arg("--variable")
            .arg(format!("REPL:{}", repo.join(REPL).display()))
            .env("TEST_UNDECLARED_OUTPUTS_DIR", &records)
            .status();
        match st {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("renode-two-tenant run: renode-test failed for the {} arm ({s})", a.key);
                return EXIT_FAIL;
            }
            Err(e) => {
                eprintln!("renode-two-tenant run: cannot run {} ({e})", renode_test.display());
                return EXIT_REFUSED;
            }
        }
    }
    report(check_files(
        &records.join("two_tenant_on.record"),
        &records.join("two_tenant_off.record"),
        &repo.join(EXPECTED),
    ))
}

// ---------------------------------------------------------------------------
// self-test: planted inputs, each must come out the way stated
// ---------------------------------------------------------------------------

fn rec(arm: &str, w: [u32; 8]) -> String {
    let mut s = format!("# fixture\narm={arm}\n");
    for (i, v) in w.iter().enumerate() {
        s.push_str(&format!("report{i}=0x{v:08X}\n"));
    }
    s
}

pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let Ok(exp) = fs::read_to_string(repo.join(EXPECTED)) else {
        return Verdict::Refused(format!("cannot read {EXPECTED}"));
    };
    let e = match parse_words(&exp, "two_tenant.expected", ' ') {
        Ok(e) => e,
        Err(m) => return Verdict::Refused(m),
    };
    let (Some(&on), Some(&off), Some(&step), Some(&landed)) = (e.get("on"), e.get("off"), e.get("step"), e.get("landed"))
    else {
        return Verdict::Refused("two_tenant.expected is missing a word".into());
    };
    let good_on = [on, step, 0x2001_0000, 0x2003_0000, 1, 0x800, 1, 0x0300_001F];
    let good_off = [off, step, 0x2001_0000, landed, 1, 0x800, 0, 0];
    let swapped = exp
        .lines()
        .map(|l| {
            let t = l.trim_start();
            if t.starts_with("on ") || t.starts_with("on\t") {
                format!("on  0x{off:08X}")
            } else if t.starts_with("off ") || t.starts_with("off\t") {
                format!("off 0x{on:08X}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let with = |i: usize, v: u32, base: [u32; 8]| {
        let mut r = base;
        r[i] = v;
        r
    };
    type Case<'a> = (&'a str, String, String, String, fn(&Verdict) -> bool);
    let cases: Vec<Case> = vec![
        ("control: the committed reference with matching records passes", exp.clone(), rec("on", good_on), rec("off", good_off), |v| matches!(v, Verdict::Pass(_))),
        ("planted: two_tenant.expected with the two words swapped is red", swapped, rec("on", good_on), rec("off", good_off), |v| matches!(v, Verdict::Fail(_))),
        ("planted: on arm ESCAPED (both arms the same word) is red", exp.clone(), rec("on", with(3, landed, with(0, off, good_on))), rec("off", good_off), |v| matches!(v, Verdict::Fail(_))),
        ("planted: off arm faulted (the control does not discriminate) is red", exp.clone(), rec("on", good_on), rec("off", with(3, 0x2003_0000, with(0, on, good_off))), |v| matches!(v, Verdict::Fail(_))),
        ("planted: off arm ESCAPED but B does not hold the write is red", exp.clone(), rec("on", good_on), rec("off", with(3, 0, good_off)), |v| matches!(v, Verdict::Fail(_))),
        ("planted: CONTAINED before the escape was issued is red", exp.clone(), rec("on", with(1, step.wrapping_sub(1), good_on)), rec("off", good_off), |v| matches!(v, Verdict::Fail(_))),
        ("planted: a privileged run (nPRIV clear) is red", exp.clone(), rec("on", with(4, 0, good_on)), rec("off", good_off), |v| matches!(v, Verdict::Fail(_))),
        ("planted: a truncated record is refused", exp.clone(), rec("on", good_on).lines().take(5).collect::<Vec<_>>().join("\n"), rec("off", good_off), |v| matches!(v, Verdict::Refused(_))),
        ("planted: records swapped between arms are refused", exp.clone(), rec("off", good_off), rec("on", good_on), |v| matches!(v, Verdict::Refused(_))),
        ("planted: an expected file with one word for both arms is refused", exp.replace(&format!("0x{off:08X}"), &format!("0x{on:08X}")), rec("on", good_on), rec("off", good_off), |v| matches!(v, Verdict::Refused(_))),
    ];
    let mut lines = Vec::new();
    let mut ok = true;
    for (name, e, a, b, want) in cases {
        let v = judge(&e, &a, &b);
        let good = want(&v);
        ok &= good;
        let got = match &v {
            Verdict::Pass(_) => "pass",
            Verdict::Fail(_) => "fail",
            Verdict::Refused(_) => "refused",
        };
        lines.push(format!("{} {name} (got {got})", if good { "ok  " } else { "BAD " }));
    }
    if ok {
        Verdict::Pass(lines)
    } else {
        Verdict::Fail(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_naming_two_arms_is_rejected() {
        assert!(parse_words("arm=on\nreport0=0x1\n", "r", '=').is_ok());
        assert!(parse_words("arm=on\narm=off\nreport0=0x1\n", "r", '=').is_err());
        assert!(parse_words("arm=on\narm=on\n", "r", '=').is_err());
    }

    #[test]
    fn elf_reader_rejects_non_elf() {
        assert!(elf32_defined_symbols(b"not an elf at all, really").is_err());
    }

    #[test]
    fn arms_are_owned_and_distinct() {
        assert!(owns("gust_two_tenant") && owns("gust_two_tenant_noregions"));
        assert!(!owns("gust_iso"));
        assert_ne!(ARMS[0].stem, ARMS[1].stem);
    }
}
