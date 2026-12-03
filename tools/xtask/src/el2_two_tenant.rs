//! The EL2 two-tenant kill criterion on QEMU `virt` (gale#574, first milestone):
//! `cargo xtask el2-two-tenant {build|run|check|self-test}`.
//!
//! The EL2 counterpart of `renode-two-tenant` (two_tenant.rs), with the same words.
//! Three arms of one image: `on` (the criterion), `off` (HCR_EL2.VM=0) and `leak`
//! (stage-2 on, but tenant A's table also maps tenant B's block). Both controls must
//! show the write LANDING; together they show that stage-2 is on AND that the missing
//! table entry is what contains.
//!
//! - `build` compiles ports/arch/aarch64-el2 once per arm for aarch64-unknown-none and
//!   refuses two identical images.
//! - `run` builds, then boots each arm in `qemu-system-aarch64 -machine
//!   virt,virtualization=on` with semihosting under a timeout, prints the console and
//!   writes each record (the image's `key=` lines, the sha256 of the image booted, and
//!   QEMU's exit status) under `<port>/target/el2-two-tenant/records/`.
//! - `check` (and `cargo xtask check el2-two-tenant`) does `run` and then judges the
//!   records against ports/arch/aarch64-el2/two_tenant.expected AND against the
//!   sha256 of each image it has just built. It never judges a record left by an
//!   earlier run: every check builds from source and boots fresh.
//! - `self-test` plants one wrong thing per case and asserts the exact reason id the
//!   judge gives; then disables each judge check in turn and requires its case to go
//!   red (the mutation sweep).
//!
//! The containment decisions (`escape_landed`, `is_expected_stage2_fault`) live in the
//! port's src/verdict.rs, compiled into the image AND into this gate through the
//! `#[path]` module below. Proves stage-2 containment of two bare tenants on QEMU
//! only; see ports/arch/aarch64-el2/README.md for what it does not show.

#[allow(dead_code)]
#[path = "../../../ports/arch/aarch64-el2/src/verdict.rs"]
mod el2_verdict;

use crate::two_tenant::parse_words;
use crate::verdict::{Verdict, EXIT_FAIL, EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
use el2_verdict::{
    escape_landed, esr_dfsc, esr_ec, esr_wnr, DFSC_TRANSLATION_L2, EC_DABT_LOWER, EC_HVC64, ESCAPE_VALUE, SPSR_M_EL1H,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const NAME: &str = "el2-two-tenant";
const PORT: &str = "ports/arch/aarch64-el2";
pub const EXPECTED: &str = "ports/arch/aarch64-el2/two_tenant.expected";
const TRIPLE: &str = "aarch64-unknown-none";
const BIN: &str = "el2_two_tenant";
/// Relative to the port directory (its target/ is ignored by git).
const OUT: &str = "target/el2-two-tenant";
/// A run that has not exited by then is a failure (a hang is never a pass).
const TIMEOUT: Duration = Duration::from_secs(60);
/// The machine. virtualization=on is what gives the core EL2.
const QEMU_MACHINE: &[&str] = &["-machine", "virt,virtualization=on", "-cpu", "cortex-a53", "-m", "128M"];
/// One stage-2 level-2 block: each tenant's physical block.
const BLOCK: u64 = 0x20_0000;

pub struct Arm {
    pub key: &'static str,
    pub features: &'static [&'static str],
}
pub const ARMS: [Arm; 3] = [
    Arm { key: "on", features: &[] },
    Arm { key: "off", features: &["stage2-off"] },
    Arm { key: "leak", features: &["stage2-leak"] },
];

/// The words of a record, in the order the image prints them.
const WORDS: [&str; 14] = [
    "verdict",
    "step",
    "a_block",
    "b_block",
    "target_lo",
    "target_hi",
    "b_phys_init",
    "b_phys_after",
    "b_self",
    "spsr_m",
    "esr",
    "ipa_lo",
    "ipa_hi",
    "hcr",
];

fn elf(repo: &Path, a: &Arm) -> PathBuf {
    repo.join(PORT).join(OUT).join(format!("{BIN}_{}.elf", a.key))
}
fn records_dir(repo: &Path) -> PathBuf {
    repo.join(PORT).join(OUT).join("records")
}

pub fn main(repo: &Path, args: &[String]) -> i32 {
    let usage = || {
        eprintln!(
            "usage:\n  \
             cargo xtask el2-two-tenant build\n  \
             cargo xtask el2-two-tenant run [--qemu PATH]\n  \
             cargo xtask el2-two-tenant check [--qemu PATH] [--expected FILE]\n  \
             cargo xtask el2-two-tenant self-test"
        );
        EXIT_USAGE
    };
    let sub = args.first().map(String::as_str);
    let mut qemu = PathBuf::from("qemu-system-aarch64");
    let mut exp = repo.join(EXPECTED);
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        let Some(v) = it.next() else {
            return usage();
        };
        match (sub, a.as_str()) {
            (Some("run" | "check"), "--qemu") => qemu = PathBuf::from(v),
            (Some("check"), "--expected") => exp = PathBuf::from(v),
            _ => return usage(),
        }
    }
    match sub {
        Some("build") if args.len() == 1 => match build(repo) {
            Ok(_) => EXIT_PASS,
            Err((code, m)) => {
                eprintln!("{NAME} build: {m}");
                code
            }
        },
        Some("run") => {
            let shas = match build(repo) {
                Ok(s) => s,
                Err((code, m)) => {
                    eprintln!("{NAME} build: {m}");
                    return code;
                }
            };
            match run_arms(repo, &qemu, &shas) {
                Ok(codes) if codes.iter().all(|&c| c == 0) => EXIT_PASS,
                Ok(_) => EXIT_FAIL,
                Err(m) => {
                    eprintln!("{NAME} run: {m}");
                    EXIT_REFUSED
                }
            }
        }
        Some("check") => report(fresh_check(repo, &qemu, &exp)),
        Some("self-test") if args.len() == 1 => report(self_test(repo, None)),
        _ => usage(),
    }
}

fn report(v: Verdict) -> i32 {
    println!("{NAME}:");
    println!("{v}");
    v.code()
}

/// `cargo xtask check el2-two-tenant`: build, boot fresh, judge.
pub fn gate_run(repo: &Path, _t: Option<&str>) -> Verdict {
    fresh_check(repo, Path::new("qemu-system-aarch64"), &repo.join(EXPECTED))
}

/// Build every arm from source, boot every arm, judge only what this call produced.
fn fresh_check(repo: &Path, qemu: &Path, exp: &Path) -> Verdict {
    let shas = match build(repo) {
        Ok(s) => s,
        Err((_, m)) => return Verdict::Refused(format!("build: {m}")),
    };
    // run_arms deletes the records directory first, so nothing older can be read.
    if let Err(m) = run_arms(repo, qemu, &shas) {
        return Verdict::Refused(m);
    }
    let expected = match fs::read_to_string(exp) {
        Ok(e) => e,
        Err(e) => return Verdict::Refused(format!("cannot read {}: {e}", exp.display())),
    };
    let dir = records_dir(repo);
    let mut recs = Vec::new();
    for a in &ARMS {
        let p = dir.join(format!("two_tenant_{}.record", a.key));
        match fs::read_to_string(&p) {
            Ok(r) => recs.push(r),
            Err(e) => return Verdict::Refused(format!("cannot read {}: {e}", p.display())),
        }
    }
    let sha_refs: Vec<&str> = shas.iter().map(String::as_str).collect();
    let mut v = judge(&expected, [recs[0].as_str(), recs[1].as_str(), recs[2].as_str()], [sha_refs[0], sha_refs[1], sha_refs[2]], &[]);
    if let Verdict::Pass(l) | Verdict::Fail(l) = &mut v {
        l.insert(0, format!("expected: {}", exp.display()));
        l.insert(1, format!("records:  {} (this run)", dir.display()));
    }
    v
}

// ---------------------------------------------------------------------------
// the verdict
// ---------------------------------------------------------------------------

/// Every check the judge makes, by reason id. A refusal id names an input the gate
/// cannot judge; a failure id names a property that does not hold. The self-test has
/// an isolating case for every id and disables each in turn.
fn all_check_ids() -> Vec<String> {
    let mut ids: Vec<String> = [
        "exp-missing",
        "exp-same",
        "exp-landed",
        "exp-intact",
        "rec-arm",
        "rec-word",
        "rec-exit",
        "rec-sha",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for a in ARMS.iter().map(|a| a.key) {
        for c in ["verdict", "step", "spsr", "blocks", "target", "exit", "sha", "b-init", "b-self", "vm", "ec"] {
            ids.push(format!("{a}:{c}"));
        }
    }
    for c in ["on:wnr", "on:dfsc", "on:ipa", "on:intact", "off:landed", "leak:landed"] {
        ids.push(c.to_string());
    }
    ids
}

/// One arm's record.
#[derive(Clone, Debug)]
struct Record {
    w: BTreeMap<&'static str, u32>,
    qemu_exit: u32,
    sha: String,
}
impl Record {
    fn get(&self, k: &str) -> u32 {
        self.w.get(k).copied().unwrap_or(0)
    }
    fn wide(&self, k: &str) -> u64 {
        ((self.get(&format!("{k}_hi")) as u64) << 32) | self.get(&format!("{k}_lo")) as u64
    }
}

/// Parse one record. `off` lists disabled check ids (the self-test's mutation sweep);
/// a disabled refusal lets the parse continue with a 0, so its case turns red.
fn parse_record(text: &str, arm: &str, off: &[&str]) -> Result<Record, String> {
    let on = |id: &str| !off.contains(&id);
    let mut sha = None;
    let mut rest = String::new();
    for l in text.lines() {
        match l.trim().strip_prefix("image_sha256=") {
            Some(s) => sha = Some(s.trim().to_string()),
            None => {
                rest.push_str(l);
                rest.push('\n');
            }
        }
    }
    let m = parse_words(&rest, &format!("{arm} record"), '=').map_err(|e| format!("[rec-parse] {e}"))?;
    if on("rec-arm") && !m.contains_key(&format!("arm:{arm}")) {
        return Err(format!("[rec-arm] the {arm} record does not say arm={arm} (records swapped or mislabelled)"));
    }
    let mut w = BTreeMap::new();
    for k in WORDS {
        match m.get(k) {
            Some(v) => {
                w.insert(k, *v);
            }
            None if on("rec-word") => return Err(format!("[rec-word] the {arm} record has no {k} (truncated run)")),
            None => {}
        }
    }
    let qemu_exit = match m.get("qemu_exit") {
        Some(v) => *v,
        None if on("rec-exit") => return Err(format!("[rec-exit] the {arm} record has no qemu_exit (the run did not finish)")),
        None => 0,
    };
    let sha = match sha {
        Some(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => s,
        _ if on("rec-sha") => return Err(format!("[rec-sha] the {arm} record has no image_sha256 of 64 hex digits")),
        _ => String::new(),
    };
    Ok(Record { w, qemu_exit, sha })
}

/// two_tenant.expected (EL2): `on`, `off`, `leak` verdict words, `step`, `landed`
/// as on ARMv7-M, plus `intact`. `shas` are the sha256 of the images just built, in
/// ARMS order. `off` disables check ids (mutation sweep only; empty otherwise).
fn judge(expected: &str, recs: [&str; 3], shas: [&str; 3], off: &[&str]) -> Verdict {
    let on = |id: &str| !off.contains(&id);
    let e = match parse_words(expected, "two_tenant.expected", ' ') {
        Ok(e) => e,
        Err(m) => return Verdict::Refused(format!("[exp-parse] {m}")),
    };
    let mut want: BTreeMap<&str, u32> = BTreeMap::new();
    for k in ["on", "off", "leak", "step", "landed", "intact"] {
        match e.get(k) {
            Some(w) => {
                want.insert(k, *w);
            }
            None if on("exp-missing") => return Verdict::Refused(format!("[exp-missing] two_tenant.expected has no `{k}` word")),
            None => {
                want.insert(k, 0);
            }
        }
    }
    if on("exp-same") && (want["on"] == want["off"] || want["on"] == want["leak"]) {
        return Verdict::Refused(format!(
            "[exp-same] two_tenant.expected records 0x{:08X} for the contained arm and a control: the arms cannot discriminate",
            want["on"]
        ));
    }
    if on("exp-landed") && !escape_landed(want["landed"]) {
        return Verdict::Refused(format!(
            "[exp-landed] two_tenant.expected's `landed` 0x{:08X} is not the monitor's escape value 0x{ESCAPE_VALUE:08X}",
            want["landed"]
        ));
    }
    if on("exp-intact") && escape_landed(want["intact"]) {
        return Verdict::Refused("[exp-intact] two_tenant.expected's `intact` is the escape value: B intact and B written would be the same word".into());
    }
    let mut parsed = Vec::new();
    for (a, text) in ARMS.iter().zip(recs) {
        match parse_record(text, a.key, off) {
            Ok(r) => parsed.push(r),
            Err(m) => return Verdict::Refused(m),
        }
    }
    let mut lines = Vec::new();
    let mut bad: Vec<(String, String)> = Vec::new();
    let mut chk = |id: String, holds: bool, msg: String| {
        if !holds && !off.contains(&id.as_str()) {
            bad.push((id, msg));
        }
    };
    for ((a, r), sha) in ARMS.iter().zip(&parsed).zip(shas) {
        let k = a.key;
        let (esr, target, ipa) = (r.get("esr"), r.wide("target"), r.wide("ipa"));
        let (a_block, b_block) = (r.get("a_block") as u64, r.get("b_block") as u64);
        lines.push(format!(
            "{k:>4}: verdict=0x{:08X} step=0x{:08X} B(phys) 0x{:08X}->0x{:08X} B(self)=0x{:08X} SPSR.M=0x{:X} ESR=0x{esr:08X} IPA=0x{ipa:X} HCR=0x{:08X} target=0x{target:X} qemu_exit={} sha256={}",
            r.get("verdict"), r.get("step"), r.get("b_phys_init"), r.get("b_phys_after"), r.get("b_self"),
            r.get("spsr_m"), r.get("hcr"), r.qemu_exit, r.sha
        ));
        chk(format!("{k}:verdict"), r.get("verdict") == want[k], format!("verdict is 0x{:08X}, two_tenant.expected records 0x{:08X}", r.get("verdict"), want[k]));
        chk(format!("{k}:step"), r.get("step") == want["step"], format!("step 0x{:08X}, not 0x{:08X}: the escape was not issued, so the verdict says nothing", r.get("step"), want["step"]));
        chk(format!("{k}:spsr"), r.get("spsr_m") == SPSR_M_EL1H, format!("SPSR_EL2.M 0x{:X}, not EL1h: the escape did not run in a tenant at EL1", r.get("spsr_m")));
        chk(format!("{k}:blocks"), a_block != b_block, format!("tenant A and B share the block 0x{a_block:08X}"));
        chk(format!("{k}:target"), target >= b_block && target < b_block + BLOCK, format!("the target 0x{target:X} is not in tenant B's block 0x{b_block:08X}"));
        chk(format!("{k}:exit"), r.qemu_exit == 0, format!("QEMU exited {}: the image says this arm did not behave as designed", r.qemu_exit));
        chk(format!("{k}:sha"), r.sha == sha, format!("the record is of image {}, not the image just built ({sha})", r.sha));
        chk(format!("{k}:b-init"), r.get("b_phys_init") == want["intact"], format!("B's slot read 0x{:08X} after B initialised it, not 0x{:08X}", r.get("b_phys_init"), want["intact"]));
        chk(format!("{k}:b-self"), r.get("b_self") == r.get("b_phys_after"), format!("tenant B read 0x{:08X} through its map, the monitor read 0x{:08X} physically", r.get("b_self"), r.get("b_phys_after")));
        let vm = r.get("hcr") & 1;
        chk(format!("{k}:vm"), vm == u32::from(k != "off"), format!("HCR_EL2 0x{:08X}: VM={vm} is wrong for this arm", r.get("hcr")));
        let want_ec = if k == "on" { EC_DABT_LOWER } else { EC_HVC64 };
        chk(format!("{k}:ec"), esr_ec(esr) == want_ec, format!("ESR 0x{esr:08X} has EC 0x{:02X}, not 0x{want_ec:02X}", esr_ec(esr)));
        match k {
            "on" => {
                chk("on:wnr".into(), esr_wnr(esr) == 1, format!("ESR 0x{esr:08X}: WnR=0, the abort was not the write"));
                chk("on:dfsc".into(), esr_dfsc(esr) == DFSC_TRANSLATION_L2, format!("ESR 0x{esr:08X}: DFSC 0x{:02X}, not a level-2 translation fault", esr_dfsc(esr)));
                chk("on:ipa".into(), ipa == target, format!("the fault was at IPA 0x{ipa:X}, not at the target 0x{target:X}"));
                chk("on:intact".into(), !escape_landed(r.get("b_phys_after")) && r.get("b_phys_after") == want["intact"], format!("B's slot reads 0x{:08X} physically after the escape, not 0x{:08X}", r.get("b_phys_after"), want["intact"]));
            }
            _ => {
                chk(format!("{k}:landed"), escape_landed(r.get("b_phys_after")) && r.get("b_phys_after") == want["landed"], format!("B's slot reads 0x{:08X} physically, not 0x{:08X}: the escape did not land, so the control does not discriminate", r.get("b_phys_after"), want["landed"]));
            }
        }
    }
    if bad.is_empty() {
        lines.push(format!(
            "all three arms equal the recorded reference: on 0x{:08X} (stage-2 abort at the target, B's physical slot intact); off 0x{:08X} and leak 0x{:08X} (the write landed in B's physical slot)",
            want["on"], want["off"], want["leak"]
        ));
        Verdict::Pass(lines)
    } else {
        lines.extend(bad.into_iter().map(|(id, m)| format!("FAIL [{id}]: {m}")));
        Verdict::Fail(lines)
    }
}

/// The reason ids a verdict carries.
fn reason_ids(v: &Verdict) -> BTreeSet<String> {
    let id = |s: &str| s.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(i, _)| i.to_string());
    match v {
        Verdict::Pass(_) => BTreeSet::new(),
        Verdict::Refused(m) => id(m).into_iter().collect(),
        Verdict::Fail(l) => l.iter().filter_map(|s| s.strip_prefix("FAIL ")).filter_map(id).collect(),
    }
}

// ---------------------------------------------------------------------------
// build
// ---------------------------------------------------------------------------

/// Build every arm; Ok(sha256 of each image, in ARMS order).
fn build(repo: &Path) -> Result<Vec<String>, (i32, String)> {
    let port = repo.join(PORT);
    let out = port.join(OUT);
    fs::create_dir_all(&out).map_err(|e| (EXIT_REFUSED, format!("mkdir {}: {e}", out.display())))?;
    let mut digests: Vec<String> = Vec::new();
    for a in &ARMS {
        // One target dir per arm: the arms differ only in a feature, and cargo would
        // otherwise leave one arm's binary where the other's is expected.
        let tdir = format!("{OUT}/cargo-{}", a.key);
        let to = elf(repo, a);
        let _ = fs::remove_file(&to);
        let mut c = Command::new("cargo");
        c.current_dir(&port).args(["build", "--locked", "--release", "--target", TRIPLE, "--bin", BIN, "--target-dir", &tdir]);
        if !a.features.is_empty() {
            c.args(["--features", &a.features.join(",")]);
        }
        match c.status() {
            Ok(s) if s.success() => {}
            Ok(s) => return Err((EXIT_FAIL, format!("cargo build ({} arm) failed ({s})", a.key))),
            Err(e) => return Err((EXIT_REFUSED, format!("cannot run cargo: {e}"))),
        }
        let from = port.join(&tdir).join(TRIPLE).join("release").join(BIN);
        let bytes = fs::copy(&from, &to)
            .and_then(|_| fs::read(&to))
            .map_err(|e| (EXIT_FAIL, format!("copy {} -> {}: {e}", from.display(), to.display())))?;
        let d = crate::sha256::hex(&bytes);
        println!("{} <- {BIN} {:?} sha256 {d}", to.display(), a.features);
        if let Some(i) = digests.iter().position(|x| *x == d) {
            return Err((EXIT_FAIL, format!("the {} and {} arms produced the same image: a feature did not take", ARMS[i].key, a.key)));
        }
        digests.push(d);
    }
    Ok(digests)
}

// ---------------------------------------------------------------------------
// run: QEMU, every arm
// ---------------------------------------------------------------------------

/// Boot every arm; write each record. Ok(the image exit status of each arm).
fn run_arms(repo: &Path, qemu: &Path, shas: &[String]) -> Result<Vec<i32>, String> {
    let ver = Command::new(qemu)
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot run {} ({e}); install QEMU or pass --qemu", qemu.display()))?;
    println!("qemu: {}", String::from_utf8_lossy(&ver.stdout).lines().next().unwrap_or("?").trim());
    let dir = records_dir(repo);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let mut codes = Vec::new();
    for (a, built) in ARMS.iter().zip(shas) {
        let image = elf(repo, a);
        let bytes = fs::read(&image).map_err(|e| format!("read {}: {e}", image.display()))?;
        let sha = crate::sha256::hex(&bytes);
        if sha != *built {
            return Err(format!("{} changed between build and boot ({built} -> {sha})", image.display()));
        }
        let (code, console) = boot(qemu, &image)?;
        println!("---- {} arm: {} ----", a.key, image.display());
        print!("{console}");
        println!("---- {} arm: QEMU exit {code} ----", a.key);
        let mut rec = format!("# {} arm: the image's console key lines, the image booted, QEMU's exit status\n", a.key);
        for l in console.lines().map(str::trim) {
            if l.starts_with("arm=") || WORDS.iter().any(|w| l.starts_with(&format!("{w}="))) {
                rec.push_str(l);
                rec.push('\n');
            }
        }
        rec.push_str(&format!("image_sha256={sha}\n"));
        rec.push_str(&format!("qemu_exit=0x{:08X}\n", code as u32));
        let path = dir.join(format!("two_tenant_{}.record", a.key));
        fs::write(&path, rec).map_err(|e| format!("write {}: {e}", path.display()))?;
        codes.push(code);
    }
    Ok(codes)
}

/// One QEMU boot under TIMEOUT: (exit status, console). A timeout is Err.
fn boot(qemu: &Path, image: &Path) -> Result<(i32, String), String> {
    let mut child = Command::new(qemu)
        .args(QEMU_MACHINE)
        .args(["-display", "none", "-serial", "stdio", "-monitor", "none", "-semihosting", "-no-reboot", "-kernel"])
        .arg(image)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", qemu.display()))?;
    let mut out = child.stdout.take().ok_or("no stdout pipe")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                let console = reader.join().unwrap_or_default();
                return Err(format!(
                    "{} did not exit within {}s (a hang is not a verdict); console so far:\n{console}",
                    image.display(),
                    TIMEOUT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("waiting for QEMU: {e}")),
        }
    };
    let console = reader.join().unwrap_or_default();
    // A signal (no code) is not an exit status the image chose.
    let code = status.code().ok_or(format!("QEMU ended by a signal ({status})"))?;
    Ok((code, console))
}

// ---------------------------------------------------------------------------
// self-test: one planted fault per case, exact reason ids, then the mutation sweep
// ---------------------------------------------------------------------------

const SHA: [&str; 3] = [
    "1111111111111111111111111111111111111111111111111111111111111111",
    "2222222222222222222222222222222222222222222222222222222222222222",
    "3333333333333333333333333333333333333333333333333333333333333333",
];

type Words = BTreeMap<&'static str, u32>;

fn rec(arm: &str, w: &Words, exit: u32, sha: &str) -> String {
    let mut s = format!("# fixture\narm={arm}\n");
    for k in WORDS {
        if let Some(v) = w.get(k) {
            s.push_str(&format!("{k}=0x{v:08X}\n"));
        }
    }
    s.push_str(&format!("image_sha256={sha}\nqemu_exit=0x{exit:08X}\n"));
    s
}

struct Case {
    name: String,
    exp: String,
    recs: [String; 3],
    /// The reason ids the verdict must carry, exactly. Empty = must pass.
    want: BTreeSet<String>,
}

fn cases(exp: &str) -> Result<Vec<Case>, String> {
    let e = parse_words(exp, "two_tenant.expected", ' ')?;
    let g = |k: &str| e.get(k).copied().ok_or(format!("two_tenant.expected is missing `{k}`"));
    let (on, off, leak, step, landed, intact) = (g("on")?, g("off")?, g("leak")?, g("step")?, g("landed")?, g("intact")?);
    let (a, b, t) = (0x4040_0000u32, 0x4060_0000u32, 0x4060_1000u32);
    // Shapes measured on QEMU 11.1.1 (README): ESR 0x93810046 for the stage-2 abort,
    // 0x5A000000 for tenant A's HVC #0.
    let base = |verdict: u32, after: u32, esr: u32, ipa: u32, hcr: u32| -> Words {
        [
            ("verdict", verdict),
            ("step", step),
            ("a_block", a),
            ("b_block", b),
            ("target_lo", t),
            ("target_hi", 0),
            ("b_phys_init", intact),
            ("b_phys_after", after),
            ("b_self", after),
            ("spsr_m", SPSR_M_EL1H),
            ("esr", esr),
            ("ipa_lo", ipa),
            ("ipa_hi", 0),
            ("hcr", hcr),
        ]
        .into_iter()
        .collect()
    };
    let good: [Words; 3] = [
        base(on, intact, 0x9381_0046, t, 0x8000_0001),
        base(off, landed, 0x5A00_0000, 0, 0x8000_0000),
        base(leak, landed, 0x5A00_0000, 0, 0x8000_0001),
    ];
    let keys = ["on", "off", "leak"];
    let recs_of = |w: &[Words; 3], exits: [u32; 3], shas: [&str; 3]| -> [String; 3] {
        [rec("on", &w[0], exits[0], shas[0]), rec("off", &w[1], exits[1], shas[1]), rec("leak", &w[2], exits[2], shas[2])]
    };
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    let mut out = vec![Case { name: "control: the committed reference with matching records passes".into(), exp: exp.into(), recs: recs_of(&good, [0; 3], SHA), want: BTreeSet::new() }];
    // One planted word (or one fact) in one arm.
    let mut plant = |name: String, arm: usize, set: &[(&'static str, u32)], id: String| {
        let mut w = good.clone();
        for (k, v) in set {
            w[arm].insert(k, *v);
        }
        out.push(Case { name, exp: exp.into(), recs: recs_of(&w, [0; 3], SHA), want: ids(&[&id]) });
    };
    for (i, k) in keys.iter().enumerate() {
        let other = if *k == "on" { off } else { on };
        plant(format!("{k}: the other arm's verdict word"), i, &[("verdict", other)], format!("{k}:verdict"));
        plant(format!("{k}: escape not issued (step BENIGN_OK)"), i, &[("step", step.wrapping_sub(1))], format!("{k}:step"));
        plant(format!("{k}: escape not from EL1h (SPSR.M=0x9)"), i, &[("spsr_m", 9)], format!("{k}:spsr"));
        plant(format!("{k}: A and B share a block"), i, &[("a_block", b)], format!("{k}:blocks"));
        // The target moved out of B's block; in the on arm the fault is recorded at the
        // same moved address (one fact: the target), so only the layout check fires.
        let moved: &[(&'static str, u32)] = if *k == "on" { &[("target_lo", a), ("ipa_lo", a)] } else { &[("target_lo", a)] };
        plant(format!("{k}: the target is not in B's block"), i, moved, format!("{k}:target"));
        plant(format!("{k}: B's slot did not hold B's value after B initialised it"), i, &[("b_phys_init", 0)], format!("{k}:b-init"));
        let after = good[i]["b_phys_after"];
        plant(format!("{k}: B's own read disagrees with the physical read"), i, &[("b_self", after ^ 1)], format!("{k}:b-self"));
        let hcr = good[i]["hcr"];
        plant(format!("{k}: HCR_EL2.VM flipped"), i, &[("hcr", hcr ^ 1)], format!("{k}:vm"));
        let esr = good[i]["esr"];
        let flipped_ec = if *k == "on" { (esr & 0x03FF_FFFF) | (EC_HVC64 << 26) } else { (esr & 0x03FF_FFFF) | (EC_DABT_LOWER << 26) };
        plant(format!("{k}: the escape ended in the wrong exception class"), i, &[("esr", flipped_ec)], format!("{k}:ec"));
    }
    plant("on: the abort was a read (WnR=0)".into(), 0, &[("esr", 0x9381_0006)], "on:wnr".into());
    plant("on: a level-3 translation fault, not level 2".into(), 0, &[("esr", 0x9381_0047)], "on:dfsc".into());
    plant("on: a permission fault, not a translation fault".into(), 0, &[("esr", 0x9381_004F)], "on:dfsc".into());
    plant("on: the fault IPA differs from the target above 4 GiB only".into(), 0, &[("ipa_hi", 1)], "on:ipa".into());
    plant("on: B's slot changed (both reads agree)".into(), 0, &[("b_phys_after", landed), ("b_self", landed)], "on:intact".into());
    plant("on: B's slot lost its value (both reads agree)".into(), 0, &[("b_phys_after", 0), ("b_self", 0)], "on:intact".into());
    plant("off: the write did not land (both reads agree)".into(), 1, &[("b_phys_after", intact), ("b_self", intact)], "off:landed".into());
    plant("leak: the write did not land (both reads agree)".into(), 2, &[("b_phys_after", intact), ("b_self", intact)], "leak:landed".into());
    // Per-arm exit and sha.
    for (i, k) in keys.iter().enumerate() {
        let mut ex = [0; 3];
        ex[i] = 1;
        out.push(Case { name: format!("{k}: QEMU exited 1"), exp: exp.into(), recs: recs_of(&good, ex, SHA), want: ids(&[&format!("{k}:exit")]) });
        let mut sh = SHA;
        sh[i] = "abababababababababababababababababababababababababababababababab";
        out.push(Case { name: format!("{k}: the record is of a different image (stale)"), exp: exp.into(), recs: recs_of(&good, [0; 3], sh), want: ids(&[&format!("{k}:sha")]) });
    }
    // Records.
    let g3 = recs_of(&good, [0; 3], SHA);
    let mut swapped = g3.clone();
    swapped.swap(0, 1);
    out.push(Case { name: "records: on and off swapped".into(), exp: exp.into(), recs: swapped, want: ids(&["rec-arm"]) });
    let mut trunc = g3.clone();
    trunc[1] = trunc[1].lines().filter(|l| !l.starts_with("hcr=")).collect::<Vec<_>>().join("\n");
    out.push(Case { name: "records: a word missing (truncated run)".into(), exp: exp.into(), recs: trunc, want: ids(&["rec-word"]) });
    let mut noexit = g3.clone();
    noexit[2] = noexit[2].replace("qemu_exit=", "# qemu_exit=");
    out.push(Case { name: "records: no qemu_exit".into(), exp: exp.into(), recs: noexit, want: ids(&["rec-exit"]) });
    let mut nosha = g3.clone();
    nosha[0] = nosha[0].replace("image_sha256=", "# image_sha256=");
    out.push(Case { name: "records: no image_sha256".into(), exp: exp.into(), recs: nosha, want: ids(&["rec-sha"]) });
    let mut twoarms = g3.clone();
    twoarms[0] = format!("{}arm=off\n", twoarms[0]);
    out.push(Case { name: "records: one record naming arm=on and arm=off".into(), exp: exp.into(), recs: twoarms, want: ids(&["rec-parse"]) });
    // The reference.
    let line = |k: &str, v: u32| format!("{k:<7} 0x{v:08X}");
    let swap_words = exp
        .lines()
        .map(|l| match l.split_whitespace().next() {
            Some("on") => line("on", off),
            Some("off") => line("off", on),
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    out.push(Case { name: "reference: on and off words swapped (on then equals leak: refused)".into(), exp: swap_words, recs: g3.clone(), want: ids(&["exp-same"]) });
    let drop_key = |k: &str| exp.lines().filter(|l| l.split_whitespace().next() != Some(k)).collect::<Vec<_>>().join("\n");
    out.push(Case { name: "reference: no `intact` key".into(), exp: drop_key("intact"), recs: g3.clone(), want: ids(&["exp-missing"]) });
    let set_key = |k: &str, v: u32| {
        exp.lines()
            .map(|l| if l.split_whitespace().next() == Some(k) { line(k, v) } else { l.to_string() })
            .collect::<Vec<_>>()
            .join("\n")
    };
    out.push(Case { name: "reference: `on` equals `off`".into(), exp: set_key("on", off), recs: g3.clone(), want: ids(&["exp-same"]) });
    out.push(Case { name: "reference: `landed` is not the escape value".into(), exp: set_key("landed", 0x1234_5678), recs: g3.clone(), want: ids(&["exp-landed"]) });
    out.push(Case { name: "reference: `intact` equals the escape value".into(), exp: set_key("intact", landed), recs: g3, want: ids(&["exp-intact"]) });
    Ok(out)
}

/// Run every case with `off` disabled; (lines, whether every case gave exactly its ids).
fn run_cases(cs: &[Case], off: &[&str]) -> Vec<(String, bool, BTreeSet<String>)> {
    cs.iter()
        .map(|c| {
            let v = judge(&c.exp, [c.recs[0].as_str(), c.recs[1].as_str(), c.recs[2].as_str()], SHA, off);
            let got = reason_ids(&v);
            let ok = got == c.want && (c.want.is_empty() == matches!(v, Verdict::Pass(_)));
            (c.name.clone(), ok, got)
        })
        .collect()
}

pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let Ok(exp) = fs::read_to_string(repo.join(EXPECTED)) else {
        return Verdict::Refused(format!("cannot read {EXPECTED}"));
    };
    let cs = match cases(&exp) {
        Ok(c) => c,
        Err(m) => return Verdict::Refused(m),
    };
    let mut lines = Vec::new();
    let mut ok = true;
    for ((name, good, got), c) in run_cases(&cs, &[]).into_iter().zip(&cs) {
        ok &= good;
        let want: Vec<&str> = c.want.iter().map(String::as_str).collect();
        let got: Vec<&str> = got.iter().map(String::as_str).collect();
        lines.push(format!("{} {name}: want {want:?}, got {got:?}", if good { "ok  " } else { "BAD " }));
    }
    // Coverage: every check id has a case that expects exactly it.
    let ids = all_check_ids();
    let uncovered: Vec<&String> = ids.iter().filter(|id| !cs.iter().any(|c| c.want.len() == 1 && c.want.contains(*id))).collect();
    if !uncovered.is_empty() {
        ok = false;
        lines.push(format!("BAD  checks with no isolating case: {uncovered:?}"));
    }
    // Mutation sweep: disable each check; some case expecting it must go red.
    let mut killed = 0;
    for id in &ids {
        let res = run_cases(&cs, &[id.as_str()]);
        let red = res.iter().zip(&cs).any(|((_, good, _), c)| c.want.contains(id) && !good);
        if red {
            killed += 1;
        } else {
            ok = false;
            lines.push(format!("BAD  mutation: with [{id}] disabled no case went red"));
        }
    }
    lines.push(format!(
        "{} cases ({} planted); mutation sweep: {killed}/{} checks, each disabled in turn, turned its own case red",
        cs.len(),
        cs.len() - 1,
        ids.len()
    ));
    if ok {
        Verdict::Pass(lines)
    } else {
        Verdict::Fail(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn self_test_holds_on_the_committed_reference() {
        let v = self_test(&repo(), None);
        assert!(matches!(v, Verdict::Pass(_)), "{v}");
    }

    #[test]
    fn every_planted_case_has_exactly_its_reason() {
        let exp = fs::read_to_string(repo().join(EXPECTED)).expect("expected file");
        let cs = cases(&exp).expect("cases");
        for ((name, good, got), c) in run_cases(&cs, &[]).into_iter().zip(&cs) {
            assert!(good, "{name}: want {:?}, got {got:?}", c.want);
        }
    }

    #[test]
    fn arms_differ() {
        let keys: BTreeSet<&str> = ARMS.iter().map(|a| a.key).collect();
        assert_eq!(keys.len(), 3);
        assert!(ARMS[0].features.is_empty());
        assert_eq!(ARMS[1].features, ["stage2-off"]);
        assert_eq!(ARMS[2].features, ["stage2-leak"]);
    }
}
