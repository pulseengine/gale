//! The EL2 two-tenant kill criterion on QEMU `virt` (gale#574, first milestone):
//! `cargo xtask el2-two-tenant {build|run|check|self-test}`.
//!
//! The EL2 counterpart of `renode-two-tenant` (two_tenant.rs), with the same words and
//! the same shape: two arms of one image, a recorded reference, the verdict here.
//!
//! - `build` compiles ports/arch/aarch64-el2 for aarch64-unknown-none twice: the
//!   stage-2 arm and the negative control (feature `stage2-off`, HCR_EL2.VM=0), and
//!   refuses two identical images.
//! - `run` boots each arm in `qemu-system-aarch64 -machine virt,virtualization=on`
//!   with semihosting, under a timeout, prints the console, and writes the record the
//!   image printed (its `arm=`/`reportN=` lines plus QEMU's exit status) to
//!   `<port>/target/el2-two-tenant/records/two_tenant_<arm>.record`.
//! - `check` runs both arms and holds the records to
//!   ports/arch/aarch64-el2/two_tenant.expected; `check --records DIR` judges records
//!   already on disk without booting anything. `cargo xtask check el2-two-tenant`
//!   judges the records the last `run` left.
//! - `self-test` plants wrong records and wrong references; each must come out red.
//!
//! "Did the escape land" is decided by `escape_landed` in the port's src/verdict.rs,
//! compiled into the image AND into this gate through the `#[path]` module below, so
//! the two cannot disagree about it. Proves stage-2 containment of two bare tenants
//! on QEMU only; see ports/arch/aarch64-el2/README.md for what it does not show.

#[allow(dead_code)]
#[path = "../../../ports/arch/aarch64-el2/src/verdict.rs"]
mod el2_verdict;

use crate::two_tenant::parse_words;
use crate::verdict::{Verdict, EXIT_FAIL, EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
use el2_verdict::{escape_landed, esr_ec, EC_DABT_LOWER, EC_HVC64, ESCAPE_VALUE, SPSR_M_EL1H};
use std::collections::BTreeMap;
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
/// Words in a record: report0..report9 (see the image's module comment).
const WORDS: usize = 10;
/// A run that has not exited by then is a failure (a hang is never a pass).
const TIMEOUT: Duration = Duration::from_secs(60);
/// The machine. virtualization=on is what gives the core EL2.
const QEMU_MACHINE: &[&str] = &["-machine", "virt,virtualization=on", "-cpu", "cortex-a53", "-m", "128M"];

pub struct Arm {
    pub key: &'static str,
    pub features: &'static [&'static str],
}
pub const ARMS: [Arm; 2] = [Arm { key: "on", features: &[] }, Arm { key: "off", features: &["stage2-off"] }];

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
             cargo xtask el2-two-tenant check [--qemu PATH | --records DIR] [--expected FILE]\n  \
             cargo xtask el2-two-tenant self-test"
        );
        EXIT_USAGE
    };
    let sub = args.first().map(String::as_str);
    let mut qemu = PathBuf::from("qemu-system-aarch64");
    let mut records: Option<PathBuf> = None;
    let mut exp = repo.join(EXPECTED);
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        let Some(v) = it.next() else {
            return usage();
        };
        match (sub, a.as_str()) {
            (Some("run" | "check"), "--qemu") => qemu = PathBuf::from(v),
            (Some("check"), "--records") => records = Some(PathBuf::from(v)),
            (Some("check"), "--expected") => exp = PathBuf::from(v),
            _ => return usage(),
        }
    }
    match sub {
        Some("build") if args.len() == 1 => build(repo),
        Some("run") => match run_arms(repo, &qemu) {
            Ok(codes) if codes.iter().all(|&c| c == 0) => EXIT_PASS,
            Ok(_) => EXIT_FAIL,
            Err(m) => {
                eprintln!("el2-two-tenant run: {m}");
                EXIT_REFUSED
            }
        },
        Some("check") => {
            let dir = match records {
                Some(d) => d,
                None => {
                    if let Err(m) = run_arms(repo, &qemu) {
                        return report(Verdict::Refused(m));
                    }
                    records_dir(repo)
                }
            };
            report(check_files(&dir, &exp))
        }
        Some("self-test") if args.len() == 1 => report(self_test(repo, None)),
        _ => usage(),
    }
}

fn report(v: Verdict) -> i32 {
    println!("{NAME}:");
    println!("{v}");
    v.code()
}

/// `cargo xtask check el2-two-tenant`: the records the last `run` left.
pub fn gate_run(repo: &Path, _t: Option<&str>) -> Verdict {
    check_files(&records_dir(repo), &repo.join(EXPECTED))
}

fn check_files(dir: &Path, exp: &Path) -> Verdict {
    let read = |p: &Path| fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let on = dir.join("two_tenant_on.record");
    let off = dir.join("two_tenant_off.record");
    let (e, a, b) = match (read(exp), read(&on), read(&off)) {
        (Ok(e), Ok(a), Ok(b)) => (e, a, b),
        (Err(m), _, _) | (_, Err(m), _) | (_, _, Err(m)) => return Verdict::Refused(m),
    };
    let mut v = judge(&e, &a, &b);
    if let Verdict::Pass(l) | Verdict::Fail(l) = &mut v {
        l.insert(0, format!("expected: {}", exp.display()));
        l.insert(1, format!("records:  {}", dir.display()));
    }
    v
}

// ---------------------------------------------------------------------------
// the verdict
// ---------------------------------------------------------------------------

/// One arm's record: report0..report9 and QEMU's exit status.
struct Record {
    r: [u32; WORDS],
    qemu_exit: u32,
}

fn parse_record(text: &str, arm: &str) -> Result<Record, String> {
    let m = parse_words(text, &format!("{arm} record"), '=')?;
    if !m.contains_key(&format!("arm:{arm}")) {
        return Err(format!("the {arm} record does not say arm={arm} (records swapped or mislabelled)"));
    }
    let mut r = [0u32; WORDS];
    for (i, w) in r.iter_mut().enumerate() {
        *w = *m.get(&format!("report{i}")).ok_or(format!("the {arm} record has no report{i} (truncated run)"))?;
    }
    let qemu_exit = *m.get("qemu_exit").ok_or(format!("the {arm} record has no qemu_exit (the run did not finish)"))?;
    Ok(Record { r, qemu_exit })
}

/// two_tenant.expected (EL2): `on`, `off`, `step`, `landed` as on ARMv7-M, plus
/// `intact`: the value tenant B must still read in the stage-2 arm.
pub fn judge(expected: &str, on: &str, off: &str) -> Verdict {
    let e = match parse_words(expected, "two_tenant.expected", ' ') {
        Ok(e) => e,
        Err(m) => return Verdict::Refused(m),
    };
    let mut want: BTreeMap<&str, u32> = BTreeMap::new();
    for k in ["on", "off", "step", "landed", "intact"] {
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
    if !escape_landed(want["landed"]) || escape_landed(want["intact"]) {
        return Verdict::Refused(format!(
            "two_tenant.expected disagrees with the monitor: `landed` must be the escape value 0x{ESCAPE_VALUE:08X} and `intact` must not be"
        ));
    }
    let (on, off) = match (parse_record(on, "on"), parse_record(off, "off")) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(m), _) | (_, Err(m)) => return Verdict::Refused(m),
    };
    let mut lines = Vec::new();
    let mut bad = Vec::new();
    for (arm, rec) in [("on", &on), ("off", &off)] {
        let r = &rec.r;
        lines.push(format!(
            "{arm:>3}: report0=0x{:08X} step=0x{:08X} B-reads=0x{:08X} SPSR.M=0x{:X} ESR=0x{:08X} IPA=0x{:08X} HCR=0x{:08X} target=0x{:08X} qemu_exit={}",
            r[0], r[1], r[3], r[4], r[5], r[6], r[7], r[8], rec.qemu_exit
        ));
        if r[0] != want[arm] {
            bad.push(format!("{arm}: report0 is 0x{:08X}, two_tenant.expected records 0x{:08X}", r[0], want[arm]));
        }
        if r[1] != want["step"] {
            bad.push(format!(
                "{arm}: step marker 0x{:08X}, not 0x{:08X}: the escape was not issued, so the verdict says nothing",
                r[1], want["step"]
            ));
        }
        if r[4] != SPSR_M_EL1H {
            bad.push(format!("{arm}: SPSR_EL2.M is 0x{:X}, not EL1h: the escape did not run in a tenant at EL1", r[4]));
        }
        if r[2] == r[9] || r[8] < r[9] || r[8] >= r[9].wrapping_add(0x20_0000) {
            bad.push(format!(
                "{arm}: the layout is wrong (A at 0x{:08X}, B at 0x{:08X}, target 0x{:08X}): the target must lie in B's block, apart from A's",
                r[2], r[9], r[8]
            ));
        }
        if rec.qemu_exit != 0 {
            bad.push(format!("{arm}: QEMU exited {}: the image says this arm did not behave as designed", rec.qemu_exit));
        }
    }
    // Stage-2 arm: stage-2 was on, the trap was a data abort AT the target, B intact.
    let r = &on.r;
    if r[7] & 1 != 1 {
        bad.push(format!("on: HCR_EL2 0x{:08X} has VM clear: stage-2 was not on", r[7]));
    }
    if esr_ec(r[5]) != EC_DABT_LOWER || r[6] != r[8] {
        bad.push(format!(
            "on: the trap was ESR 0x{:08X} at IPA 0x{:08X}, not a lower-EL data abort at the target 0x{:08X}",
            r[5], r[6], r[8]
        ));
    }
    if escape_landed(r[3]) || r[3] != want["intact"] {
        bad.push(format!("on: tenant B reads 0x{:08X}, not its own 0x{:08X}: B was not left intact", r[3], want["intact"]));
    }
    // Negative control: stage-2 off, no abort, and the write observed in B.
    let r = &off.r;
    if r[7] & 1 != 0 {
        bad.push(format!("off: HCR_EL2 0x{:08X} has VM set: the control ran with stage-2 on", r[7]));
    }
    if esr_ec(r[5]) != EC_HVC64 {
        bad.push(format!("off: the escape ended in ESR 0x{:08X}, not tenant A's HVC: it faulted", r[5]));
    }
    if !escape_landed(r[3]) || r[3] != want["landed"] {
        bad.push(format!(
            "off: tenant B reads 0x{:08X}, not 0x{:08X}: the escape did not land, so the control does not discriminate",
            r[3], want["landed"]
        ));
    }
    if bad.is_empty() {
        lines.push(format!(
            "both arms equal the recorded reference (on 0x{:08X}: stage-2 abort at the target, B intact; off 0x{:08X}: the write landed in B)",
            want["on"], want["off"]
        ));
        Verdict::Pass(lines)
    } else {
        lines.extend(bad.into_iter().map(|b| format!("FAIL: {b}")));
        Verdict::Fail(lines)
    }
}

// ---------------------------------------------------------------------------
// build
// ---------------------------------------------------------------------------

fn build(repo: &Path) -> i32 {
    let port = repo.join(PORT);
    let out = port.join(OUT);
    if let Err(e) = fs::create_dir_all(&out) {
        eprintln!("el2-two-tenant build: mkdir {}: {e}", out.display());
        return EXIT_REFUSED;
    }
    let mut digests = Vec::new();
    for a in &ARMS {
        // One target dir per arm: the arms differ only in a feature, and cargo would
        // otherwise leave one arm's binary where the other's is expected.
        let tdir = format!("{OUT}/cargo-{}", a.key);
        let mut c = Command::new("cargo");
        c.current_dir(&port).args(["build", "--locked", "--release", "--target", TRIPLE, "--bin", BIN, "--target-dir", &tdir]);
        if !a.features.is_empty() {
            c.args(["--features", &a.features.join(",")]);
        }
        match c.status() {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("el2-two-tenant build: cargo build ({} arm) failed ({s})", a.key);
                return EXIT_FAIL;
            }
            Err(e) => {
                eprintln!("el2-two-tenant build: cannot run cargo: {e}");
                return EXIT_REFUSED;
            }
        }
        let from = port.join(&tdir).join(TRIPLE).join("release").join(BIN);
        let to = elf(repo, a);
        let bytes = match fs::copy(&from, &to).and_then(|_| fs::read(&to)) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("el2-two-tenant build: copy {} -> {}: {e}", from.display(), to.display());
                return EXIT_FAIL;
            }
        };
        digests.push(crate::sha256::hex(&bytes));
        println!("{} <- {BIN} {:?} sha256 {}", to.display(), a.features, digests.last().map_or("", String::as_str));
    }
    if digests[0] == digests[1] {
        eprintln!("el2-two-tenant build: both arms produced the same image: the stage2-off feature did not take");
        return EXIT_FAIL;
    }
    EXIT_PASS
}

// ---------------------------------------------------------------------------
// run: QEMU, both arms
// ---------------------------------------------------------------------------

/// Boot both arms; write each record. Ok(the image exit status of each arm).
fn run_arms(repo: &Path, qemu: &Path) -> Result<Vec<i32>, String> {
    let ver = Command::new(qemu)
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot run {} ({e}); install QEMU or pass --qemu", qemu.display()))?;
    println!("qemu: {}", String::from_utf8_lossy(&ver.stdout).lines().next().unwrap_or("?").trim());
    let dir = records_dir(repo);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let mut codes = Vec::new();
    for a in &ARMS {
        let image = elf(repo, a);
        if !image.is_file() {
            return Err(format!("{} is missing; run `cargo xtask el2-two-tenant build` first", image.display()));
        }
        let (code, console) = boot(qemu, &image)?;
        println!("---- {} arm: {} ----", a.key, image.display());
        print!("{console}");
        println!("---- {} arm: QEMU exit {code} ----", a.key);
        let mut rec = format!("# {} arm, QEMU console lines arm=/reportN= and QEMU's exit status\n", a.key);
        for l in console.lines().map(str::trim) {
            if l.starts_with("arm=") || l.starts_with("report") {
                rec.push_str(l);
                rec.push('\n');
            }
        }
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
// self-test: planted inputs
// ---------------------------------------------------------------------------

fn rec(arm: &str, w: [u32; WORDS], exit: u32) -> String {
    let mut s = format!("# fixture\narm={arm}\n");
    for (i, v) in w.iter().enumerate() {
        s.push_str(&format!("report{i}=0x{v:08X}\n"));
    }
    s.push_str(&format!("qemu_exit=0x{exit:08X}\n"));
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
    let (Some(&on), Some(&off), Some(&step), Some(&landed), Some(&intact)) =
        (e.get("on"), e.get("off"), e.get("step"), e.get("landed"), e.get("intact"))
    else {
        return Verdict::Refused("two_tenant.expected is missing a word".into());
    };
    let (a, b, t) = (0x4040_0000, 0x4060_0000, 0x4060_1000);
    // Shapes measured on QEMU 11.1.1 (README): ESR 0x93810046 for the stage-2 abort,
    // 0x5A000000 for tenant A's HVC #0.
    let good_on = [on, step, a, intact, 5, 0x9381_0046, t, 0x8000_0001, t, b];
    let good_off = [off, step, a, landed, 5, 0x5A00_0000, 0, 0x8000_0000, t, b];
    let swapped = exp
        .lines()
        .map(|l| {
            let s = l.trim_start();
            if s.starts_with("on ") || s.starts_with("on\t") {
                format!("on  0x{off:08X}")
            } else if s.starts_with("off ") || s.starts_with("off\t") {
                format!("off 0x{on:08X}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let with = |i: usize, v: u32, base: [u32; WORDS]| {
        let mut r = base;
        r[i] = v;
        r
    };
    let pass = |v: &Verdict| matches!(v, Verdict::Pass(_));
    let fail = |v: &Verdict| matches!(v, Verdict::Fail(_));
    let refused = |v: &Verdict| matches!(v, Verdict::Refused(_));
    type Case<'a> = (&'a str, String, String, String, &'a dyn Fn(&Verdict) -> bool);
    let g_on = rec("on", good_on, 0);
    let g_off = rec("off", good_off, 0);
    let cases: Vec<Case> = vec![
        ("control: the committed reference with matching records passes", exp.clone(), g_on.clone(), g_off.clone(), &pass),
        ("planted: the reference with the two words swapped is red", swapped, g_on.clone(), g_off.clone(), &fail),
        ("planted: on arm ESCAPED (no fault, B holds the write) is red", exp.clone(), rec("on", with(5, 0x5A00_0000, with(6, 0, with(3, landed, with(0, off, good_on)))), 0), g_off.clone(), &fail),
        ("planted: off arm faulted (the control does not discriminate) is red", exp.clone(), g_on.clone(), rec("off", with(5, 0x9381_0046, with(6, t, with(3, intact, with(0, on, good_off)))), 0), &fail),
        ("planted: off arm did not fault but B does not hold the write is red", exp.clone(), g_on.clone(), rec("off", with(3, intact, good_off), 0), &fail),
        ("planted: on arm faulted somewhere other than the target is red", exp.clone(), rec("on", with(6, t + 0x1000, good_on), 0), g_off.clone(), &fail),
        ("planted: on arm faulted but B lost its value is red", exp.clone(), rec("on", with(3, 0, good_on), 0), g_off.clone(), &fail),
        ("planted: on arm with HCR_EL2.VM clear is red", exp.clone(), rec("on", with(7, 0x8000_0000, good_on), 0), g_off.clone(), &fail),
        ("planted: off arm with HCR_EL2.VM set is red", exp.clone(), g_on.clone(), rec("off", with(7, 0x8000_0001, good_off), 0), &fail),
        ("planted: CONTAINED before the escape was issued is red", exp.clone(), rec("on", with(1, step.wrapping_sub(1), good_on), 0), g_off.clone(), &fail),
        ("planted: an escape not executed at EL1 is red", exp.clone(), rec("on", with(4, 9, good_on), 0), g_off.clone(), &fail),
        ("planted: an escape target outside B's block is red", exp.clone(), rec("on", with(8, a, with(6, a, good_on)), 0), g_off.clone(), &fail),
        ("planted: a non-zero QEMU exit is red", exp.clone(), rec("on", good_on, 1), g_off.clone(), &fail),
        ("planted: a truncated record is refused", exp.clone(), g_on.lines().take(5).collect::<Vec<_>>().join("\n"), g_off.clone(), &refused),
        ("planted: a record without qemu_exit is refused", exp.clone(), g_on.replace("qemu_exit=", "# qemu_exit="), g_off.clone(), &refused),
        ("planted: records swapped between arms are refused", exp.clone(), g_off.clone(), g_on.clone(), &refused),
        ("planted: one word for both arms is refused", exp.replace(&format!("0x{off:08X}"), &format!("0x{on:08X}")), g_on.clone(), g_off.clone(), &refused),
        ("planted: a `landed` word that is not the escape value is refused", exp.replace(&format!("0x{landed:08X}"), "0x12345678"), g_on.clone(), g_off.clone(), &refused),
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
    fn self_test_holds_on_the_committed_reference() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let v = self_test(&repo, None);
        assert!(matches!(v, Verdict::Pass(_)), "{v}");
    }

    #[test]
    fn arms_differ() {
        assert_ne!(ARMS[0].key, ARMS[1].key);
        assert!(ARMS[0].features.is_empty() && ARMS[1].features == ["stage2-off"]);
    }
}
