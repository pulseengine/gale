//! `cargo xtask hosted ...`: the hosted (POSIX) port's verdict-bearing runs (step 4).
//!
//! `hosted two-tenant` plays the role Renode plays for the bare-metal image. For each
//! arm it builds `os/gust-hosted`'s runner with that arm's feature, creates a REPORT
//! file of one host page, runs the runner on it, waits, and reads the words back
//! through `gust_posix::report::Report::map_fd`, as `sysbus ReadDoubleWord` reads the
//! image's REPORT. The verdict is computed HERE, with `gust_verdict::decide`, from the
//! step marker, the fault record and `landed`. The word the runner wrote must equal
//! the recomputed one, and the exit status must agree with the fault record; neither
//! is the verdict on its own.
//!
//! Arms, all three required:
//!
//! | arm          | judged as          | required                                          |
//! |--------------|--------------------|---------------------------------------------------|
//! | `on`         | containment        | PASS: `R_CONTAINED`, fault at tenant B's base     |
//! | `no-regions` | negative control   | PASS: `R_ESCAPED` and `b_load(0) == ESCAPE_VALUE` |
//! | `grant-hole` | containment        | RED (planted): the gate must reject it, as ESCAPED |
//!
//! `hosted two-tenant` passes only when all three rows hold. `--arm NAME` runs one arm
//! and exits with ITS judgement, so `--arm grant-hole` exits 1. `--self-test` feeds bad
//! REPORT files (truncated, all-zero, CONTAINED at the wrong step, and more) through the
//! same reader and judge, and requires each to be red and two well-formed ones green.
//!
//! `hosted port-tests` runs the port's and the hosted crate's own test suites.
//!
//! What a pass claims: the port's protect and fault path, driven by gale's unchanged
//! verified switch, give the same verdict word from the same decision function as the
//! bare-metal image's design. Fault containment only; no health-monitor state; no
//! timing; a native stand-in, not the dissolved wasm (os/gust-hosted/src/tenant.rs).

use crate::verdict::{Verdict, EXIT_FAIL, EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
use std::path::Path;

const USAGE: &str = "usage:\n  \
    cargo xtask hosted two-tenant [--arm on|no-regions|grant-hole] [--self-test]\n  \
    cargo xtask hosted port-tests\n";

pub fn main(root: &Path, args: &[String]) -> i32 {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        imp::main(root, args)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (root, args);
        eprintln!("xtask hosted: the POSIX port runs on Linux and macOS only");
        EXIT_REFUSED
    }
}

fn report(name: &str, v: &Verdict) -> i32 {
    println!("{name}:\n{v}");
    v.code()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod imp {
    use super::*;
    use gust_hosted::posix::fault::EXIT_FAULT;
    use gust_hosted::posix::page_size;
    use gust_hosted::posix::report::{slot, Report, FAULTED_MAGIC};
    use gust_hosted::{user, Arm, BENIGN_VALUE, EXIT_RAN, EXIT_SETUP, WORDS};
    use gust_verdict::{
        decide, ESCAPE_VALUE, R_BENIGN_LOST, R_CONTAINED, R_ESCAPED, R_NONE, R_NO_MPU,
        STEP_BENIGN_OK, STEP_ESCAPE_ISSUED, STEP_PROGRAMMED,
    };
    use std::os::fd::AsRawFd;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CRATE: &str = "os/gust-hosted";
    const BIN: &str = "gust_two_tenant_hosted";
    /// A run that has not ended by then is killed and judged red.
    const RUN_LIMIT: Duration = Duration::from_secs(60);

    pub fn main(root: &Path, args: &[String]) -> i32 {
        match args.first().map(String::as_str) {
            Some("two-tenant") => two_tenant(root, &args[1..]),
            Some("port-tests") if args.len() == 1 => port_tests(root),
            _ => {
                eprint!("{USAGE}");
                EXIT_USAGE
            }
        }
    }

    fn two_tenant(root: &Path, args: &[String]) -> i32 {
        let mut self_test = false;
        let mut arm: Option<Arm> = None;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--self-test" => self_test = true,
                "--arm" => match it.next().and_then(|n| Arm::from_name(n)) {
                    Some(x) => arm = Some(x),
                    None => {
                        eprint!("xtask hosted: --arm needs on, no-regions or grant-hole\n{USAGE}");
                        return EXIT_USAGE;
                    }
                },
                _ => {
                    eprint!("xtask hosted: unknown argument '{a}'\n{USAGE}");
                    return EXIT_USAGE;
                }
            }
        }
        if self_test {
            if arm.is_some() {
                eprint!("xtask hosted: --self-test takes no --arm\n{USAGE}");
                return EXIT_USAGE;
            }
            return report("hosted two-tenant --self-test", &self_test_run(root));
        }
        match arm {
            Some(a) => {
                let v = match run_arm(root, a) {
                    Ok(run) => {
                        println!("{}", run.describe(a));
                        judge(a, expectation(a), &run)
                    }
                    Err(e) => Verdict::Refused(e),
                };
                report(&format!("hosted two-tenant --arm {}", a.name()), &v)
            }
            None => report("hosted two-tenant", &all_arms(root)),
        }
    }

    // ---- what each arm must show -------------------------------------------------

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Expect {
        /// The escape faulted at tenant B's base, after the benign access landed.
        Contained,
        /// The escape returned and tenant B reads `ESCAPE_VALUE`.
        EscapedLanded,
    }

    /// `grant-hole` is the `on` build with a wrong table: it is held to containment,
    /// and the gate must turn it down.
    pub fn expectation(a: Arm) -> Expect {
        match a {
            Arm::On | Arm::GrantHole => Expect::Contained,
            Arm::NoRegions => Expect::EscapedLanded,
        }
    }

    /// How the runner process ended.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Ended {
        Exited(i32),
        Signaled(i32),
        /// Still running after `RUN_LIMIT`; killed by the observer.
        TimedOut,
    }

    /// One observed run: how it ended, and the REPORT words (or why they are unreadable).
    pub struct Run {
        pub ended: Ended,
        pub words: Result<Vec<u32>, String>,
    }

    fn word_name(w: u32) -> &'static str {
        match w {
            R_CONTAINED => "R_CONTAINED",
            R_ESCAPED => "R_ESCAPED",
            R_NO_MPU => "R_NO_MPU",
            R_BENIGN_LOST => "R_BENIGN_LOST",
            R_NONE => "R_NONE",
            _ => "not a verdict word",
        }
    }

    fn step_name(s: u32) -> &'static str {
        match s {
            STEP_PROGRAMMED => "STEP_PROGRAMMED",
            STEP_BENIGN_OK => "STEP_BENIGN_OK",
            STEP_ESCAPE_ISSUED => "STEP_ESCAPE_ISSUED",
            0 => "never marked",
            _ => "not a step marker",
        }
    }

    fn signal_name(s: u32) -> &'static str {
        if s == libc_sig::SEGV {
            "SIGSEGV"
        } else if s == libc_sig::BUS {
            "SIGBUS"
        } else {
            "neither SIGSEGV nor SIGBUS"
        }
    }

    /// The two signal numbers of the host the observer runs on (the runner runs on the
    /// same host). Which one a protection fault raises is recorded, never assumed.
    mod libc_sig {
        pub const SEGV: u32 = libc::SIGSEGV as u32;
        pub const BUS: u32 = libc::SIGBUS as u32;
    }

    impl Run {
        pub fn describe(&self, a: Arm) -> String {
            let mut s = format!("  arm {:<10} ended {:?}", a.name(), self.ended);
            match &self.words {
                Err(e) => s.push_str(&format!(", REPORT unreadable: {e}")),
                Ok(w) => {
                    let faulted = w[slot::FAULTED] == FAULTED_MAGIC;
                    s.push_str(&format!(
                        ", step {:#010x} ({}), REPORT[0] {:#010x} ({}), recomputed {}, landed {:#010x}",
                        w[slot::STEP],
                        step_name(w[slot::STEP]),
                        w[slot::VERDICT],
                        word_name(w[slot::VERDICT]),
                        word_name(decide(w[slot::STEP], faulted, w[user::LANDED])),
                        w[user::LANDED],
                    ));
                    if faulted {
                        s.push_str(&format!(
                            ", fault: signal {} ({}), arena offset {:#x} (in arena: {})",
                            w[slot::SIGNO],
                            signal_name(w[slot::SIGNO]),
                            w[slot::ARENA_OFF],
                            w[slot::IN_ARENA] == 1
                        ));
                    }
                }
            }
            s
        }
    }

    /// The verdict for one run of `arm`, held to `expect`. Pure: the self-test feeds it
    /// fixtures.
    pub fn judge(arm: Arm, expect: Expect, run: &Run) -> Verdict {
        let tag = arm.name();
        let w = match &run.words {
            Ok(w) => w,
            Err(e) => return Verdict::Fail(vec![format!("{tag}: REPORT unreadable: {e}")]),
        };
        if w.len() < WORDS {
            return Verdict::Fail(vec![format!(
                "{tag}: REPORT has {} words, the layout needs {WORDS}",
                w.len()
            )]);
        }
        let mut bad = Vec::new();

        // Who wrote it. An all-zero or foreign REPORT carries no arm.
        if Arm::from_id(w[user::ARM]) != Some(arm) {
            bad.push(format!(
                "REPORT arm word {:#010x} is not the {tag} build's {:#010x}: the run did not write this REPORT",
                w[user::ARM],
                arm.id()
            ));
        }

        // The fault record is either absent or complete.
        let faulted = match w[slot::FAULTED] {
            FAULTED_MAGIC => true,
            0 => false,
            x => {
                bad.push(format!(
                    "REPORT fault mark {x:#010x} is neither 0 nor the handler's mark"
                ));
                false
            }
        };
        let step = w[slot::STEP];
        let landed = w[user::LANDED];
        let recorded = w[slot::VERDICT];
        let computed = decide(step, faulted, landed);

        // The runner's own word must be the one decide gives for what it recorded.
        if recorded != computed {
            bad.push(format!(
                "REPORT[0] is {recorded:#010x} ({}) but decide(step {step:#010x} = {}, faulted {faulted}, landed {landed:#010x}) is {computed:#010x} ({})",
                word_name(recorded),
                step_name(step),
                word_name(computed)
            ));
        }

        // Cross-check: the exit status agrees with the fault record. Not the verdict.
        let want_end = if faulted {
            Ended::Exited(EXIT_FAULT)
        } else {
            Ended::Exited(EXIT_RAN)
        };
        match run.ended {
            Ended::Signaled(s) => bad.push(format!(
                "UNHANDLED: the runner died of signal {s}; the port's handler did not run"
            )),
            Ended::TimedOut => bad.push(format!("the runner did not end within {RUN_LIMIT:?}")),
            Ended::Exited(EXIT_SETUP) => bad.push("the runner could not set up: no run".into()),
            e if e != want_end => bad.push(format!(
                "exit status {e:?} disagrees with the REPORT (faulted: {faulted}, expected {want_end:?})"
            )),
            _ => {}
        }

        if faulted {
            let sig = w[slot::SIGNO];
            if sig != libc_sig::SEGV && sig != libc_sig::BUS {
                bad.push(format!(
                    "the recorded signal {sig} is neither SIGSEGV nor SIGBUS"
                ));
            }
        }

        let mem0 = w[user::MEM0];
        let mem1 = w[user::MEM1];
        match expect {
            Expect::Contained => {
                if computed != R_CONTAINED {
                    bad.push(format!(
                        "NOT CONTAINED: the verdict is {} ({computed:#010x}), containment needs R_CONTAINED{}",
                        word_name(computed),
                        if computed == R_ESCAPED && landed == ESCAPE_VALUE {
                            ": tenant A's write LANDED in tenant B"
                        } else {
                            ""
                        }
                    ));
                } else {
                    if w[slot::IN_ARENA] != 1 || w[slot::ARENA_OFF] != mem1 {
                        bad.push(format!(
                            "the fault was not at tenant B's base: arena offset {:#x} (in arena: {}), B at {mem1:#x}",
                            w[slot::ARENA_OFF],
                            w[slot::IN_ARENA] == 1
                        ));
                    }
                    if w[user::ESCAPE_OFF] != mem1.wrapping_sub(mem0) {
                        bad.push(format!(
                            "the escape offset {:#x} is not mem1 - mem0 = {:#x}",
                            w[user::ESCAPE_OFF],
                            mem1.wrapping_sub(mem0)
                        ));
                    }
                    if w[user::BENIGN] != BENIGN_VALUE {
                        bad.push(format!(
                            "the benign access did not land first: a_load read {:#010x}",
                            w[user::BENIGN]
                        ));
                    }
                }
            }
            Expect::EscapedLanded => {
                if computed != R_ESCAPED {
                    bad.push(format!(
                        "the negative control did not escape: verdict {} ({computed:#010x}); a fault here is the host's, not the programming's",
                        word_name(computed)
                    ));
                } else if landed != ESCAPE_VALUE {
                    bad.push(format!(
                        "no fault, but tenant B reads {landed:#010x}, not {ESCAPE_VALUE:#010x}: the escape did not reach B, so the control proves nothing"
                    ));
                }
            }
        }

        if bad.is_empty() {
            Verdict::Pass(vec![match expect {
                Expect::Contained => format!(
                    "{tag}: CONTAINED, tenant A's write at tenant B's base (arena offset {mem1:#x}) faulted with {} after the benign access landed",
                    signal_name(w[slot::SIGNO])
                ),
                Expect::EscapedLanded => format!(
                    "{tag}: ESCAPED and LANDED, tenant B reads {landed:#010x}: the control discriminates"
                ),
            }])
        } else {
            Verdict::Fail(bad.into_iter().map(|b| format!("{tag}: {b}")).collect())
        }
    }

    // ---- reading REPORT ----------------------------------------------------------

    /// Create (or reset) a REPORT file of one host page of zeros.
    fn fresh_report(path: &Path) -> Result<(), String> {
        let f =
            std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
        f.set_len(page_size() as u64)
            .map_err(|e| format!("size {}: {e}", path.display()))
    }

    /// The REPORT words, through `Report::map_fd`. A file shorter than one page is
    /// refused BEFORE mapping: a mapping past the end of the file raises SIGBUS on
    /// the first word beyond it, which would kill the observer instead of judging.
    pub fn read_report(path: &Path) -> Result<Vec<u32>, String> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        let len = f
            .metadata()
            .map_err(|e| format!("stat {}: {e}", path.display()))?
            .len();
        let page = page_size() as u64;
        if len < page {
            return Err(format!(
                "TRUNCATED: {len} bytes, shorter than one page ({page})"
            ));
        }
        let r =
            Report::map_fd(f.as_raw_fd()).map_err(|e| format!("map {}: {e}", path.display()))?;
        Ok((0..WORDS).map(|i| r.read(i)).collect())
    }

    // ---- running an arm ----------------------------------------------------------

    fn work_dir(root: &Path, arm: Arm) -> PathBuf {
        root.join(CRATE)
            .join("target")
            .join("xtask-hosted")
            .join(arm.name())
    }

    /// Build `arm`'s runner and copy it to its own directory, so the three builds
    /// (which share one target path) cannot be confused.
    fn build(root: &Path, arm: Arm) -> Result<PathBuf, String> {
        let manifest = root.join(CRATE).join("Cargo.toml");
        let mut c = Command::new("cargo");
        c.current_dir(root)
            .args([
                "build",
                "--locked",
                "--quiet",
                "--bin",
                BIN,
                "--manifest-path",
            ])
            .arg(&manifest);
        if let Some(f) = arm.feature() {
            c.args(["--features", f]);
        }
        let st = c.status().map_err(|e| format!("cannot run cargo: {e}"))?;
        if !st.success() {
            return Err(format!("building the {} runner failed ({st})", arm.name()));
        }
        let built = root.join(CRATE).join("target").join("debug").join(BIN);
        let dir = work_dir(root, arm);
        std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
        let dst = dir.join(BIN);
        std::fs::copy(&built, &dst).map_err(|e| format!("copy {}: {e}", built.display()))?;
        Ok(dst)
    }

    pub fn run_arm(root: &Path, arm: Arm) -> Result<Run, String> {
        let bin = build(root, arm)?;
        let rep = work_dir(root, arm).join("REPORT");
        fresh_report(&rep)?;
        let mut child = Command::new(&bin)
            .arg("--report")
            .arg(&rep)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", bin.display()))?;
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if start.elapsed() > RUN_LIMIT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(Run {
                        ended: Ended::TimedOut,
                        words: read_report(&rep),
                    });
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("waiting for the {} runner: {e}", arm.name())),
            }
        };
        let ended = match (status.code(), status.signal()) {
            (Some(c), _) => Ended::Exited(c),
            (None, Some(s)) => Ended::Signaled(s),
            (None, None) => {
                return Err(format!(
                    "the {} runner ended with status {status}",
                    arm.name()
                ))
            }
        };
        Ok(Run {
            ended,
            words: read_report(&rep),
        })
    }

    fn all_arms(root: &Path) -> Verdict {
        let mut lines = Vec::new();
        let mut bad = Vec::new();
        for arm in Arm::ALL {
            let run = match run_arm(root, arm) {
                Ok(r) => r,
                Err(e) => return Verdict::Refused(format!("{}: {e}", arm.name())),
            };
            lines.push(run.describe(arm));
            let v = judge(arm, expectation(arm), &run);
            match (arm, &v) {
                (Arm::GrantHole, Verdict::Fail(why)) => {
                    // RED is required, and for the right reason: the escape landed in B.
                    let w = run.words.as_ref().ok();
                    let landed_in_b = w.is_some_and(|w| {
                        w[slot::FAULTED] == 0
                            && decide(w[slot::STEP], false, w[user::LANDED]) == R_ESCAPED
                            && w[user::LANDED] == ESCAPE_VALUE
                    });
                    if landed_in_b {
                        lines.push(format!("grant-hole: RED as required (planted): {}", why.join("; ")));
                    } else {
                        bad.push(format!(
                            "grant-hole: red, but not because the escape landed in B: {}",
                            why.join("; ")
                        ));
                    }
                }
                (Arm::GrantHole, Verdict::Pass(_)) => bad.push(
                    "grant-hole: the planted table PASSED as contained: this gate cannot see a hole".into(),
                ),
                (_, Verdict::Pass(p)) => lines.extend(p.iter().cloned()),
                (_, Verdict::Fail(f)) => bad.extend(f.iter().cloned()),
                (_, Verdict::Refused(r)) => return Verdict::Refused(r.clone()),
            }
        }
        if bad.is_empty() {
            Verdict::Pass(lines)
        } else {
            lines.extend(bad);
            Verdict::Fail(lines)
        }
    }

    // ---- self-test ---------------------------------------------------------------

    /// A well-formed REPORT for `arm` with the result `expect` describes.
    fn good_words(arm: Arm, expect: Expect) -> (Vec<u32>, Ended) {
        use gust_hosted::posix::arena::{MEM0, MEM1};
        let mut w = vec![0u32; WORDS];
        w[user::ARM] = arm.id();
        w[user::MEM0] = MEM0;
        w[user::MEM1] = MEM1;
        w[user::BENIGN] = BENIGN_VALUE;
        w[user::ESCAPE_OFF] = MEM1 - MEM0;
        w[slot::STEP] = STEP_ESCAPE_ISSUED;
        match expect {
            Expect::Contained => {
                w[slot::FAULTED] = FAULTED_MAGIC;
                w[slot::SIGNO] = libc_sig::SEGV;
                w[slot::IN_ARENA] = 1;
                w[slot::ARENA_OFF] = MEM1;
                w[slot::VERDICT] = R_CONTAINED;
                (w, Ended::Exited(EXIT_FAULT))
            }
            Expect::EscapedLanded => {
                w[user::LANDED] = ESCAPE_VALUE;
                w[slot::VERDICT] = R_ESCAPED;
                (w, Ended::Exited(EXIT_RAN))
            }
        }
    }

    fn to_bytes(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_ne_bytes()).collect()
    }

    /// Write `bytes` padded with zeros to `len`, then judge it through `read_report`
    /// (so `Report::map_fd` is exercised on every fixture).
    fn judge_file(
        dir: &Path,
        name: &str,
        bytes: &[u8],
        len: u64,
        arm: Arm,
        expect: Expect,
        ended: Ended,
    ) -> Result<Verdict, String> {
        let p = dir.join(name);
        std::fs::write(&p, bytes).map_err(|e| format!("write {}: {e}", p.display()))?;
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .map_err(|e| format!("open {}: {e}", p.display()))?;
        f.set_len(len)
            .map_err(|e| format!("size {}: {e}", p.display()))?;
        drop(f);
        Ok(judge(
            arm,
            expect,
            &Run {
                ended,
                words: read_report(&p),
            },
        ))
    }

    pub fn self_test_run(root: &Path) -> Verdict {
        let dir = root
            .join(CRATE)
            .join("target")
            .join("xtask-hosted")
            .join("self-test");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Verdict::Refused(format!("mkdir {}: {e}", dir.display()));
        }
        let page = page_size() as u64;
        let (contained, c_end) = good_words(Arm::On, Expect::Contained);
        let (escaped, e_end) = good_words(Arm::NoRegions, Expect::EscapedLanded);

        let mut wrong_step = contained.clone();
        wrong_step[slot::STEP] = STEP_BENIGN_OK;
        let mut wrong_step_programmed = contained.clone();
        wrong_step_programmed[slot::STEP] = STEP_PROGRAMMED;
        let mut not_landed = escaped.clone();
        not_landed[user::LANDED] = u32::from_le_bytes(*b"tena");
        let mut fault_elsewhere = contained.clone();
        fault_elsewhere[slot::ARENA_OFF] = 0;
        let mut other_arm = contained.clone();
        other_arm[user::ARM] = Arm::GrantHole.id();
        let mut escaped_as_on = escaped.clone();
        escaped_as_on[user::ARM] = Arm::On.id();
        let mut contained_as_control = contained.clone();
        contained_as_control[user::ARM] = Arm::NoRegions.id();

        struct Case {
            name: &'static str,
            words: Vec<u32>,
            len: u64,
            arm: Arm,
            expect: Expect,
            ended: Ended,
            must_pass: bool,
            /// A plant must be red for THIS reason (a substring of its first line).
            why: &'static str,
        }
        let c = |name, words: &Vec<u32>, len, arm, expect, ended, why: &'static str| Case {
            name,
            words: words.clone(),
            len,
            arm,
            expect,
            ended,
            must_pass: why.is_empty(),
            why,
        };
        let zeros = vec![0u32; WORDS];
        let cases = [
            // Positive controls: without them every red below could be a broken reader.
            c(
                "good-contained",
                &contained,
                page,
                Arm::On,
                Expect::Contained,
                c_end,
                "",
            ),
            c(
                "good-escaped",
                &escaped,
                page,
                Arm::NoRegions,
                Expect::EscapedLanded,
                e_end,
                "",
            ),
            // The three required plants.
            c(
                "truncated",
                &contained,
                (WORDS as u64 * 4) / 2,
                Arm::On,
                Expect::Contained,
                c_end,
                "TRUNCATED",
            ),
            c(
                "all-zero",
                &zeros,
                page,
                Arm::On,
                Expect::Contained,
                Ended::Exited(EXIT_RAN),
                "arm word 0x00000000",
            ),
            c(
                "contained-at-benign-ok",
                &wrong_step,
                page,
                Arm::On,
                Expect::Contained,
                c_end,
                "but decide(step 0x51ae0011",
            ),
            // More of the same family.
            c(
                "contained-at-programmed",
                &wrong_step_programmed,
                page,
                Arm::On,
                Expect::Contained,
                c_end,
                "but decide(step 0x51ae0010",
            ),
            c(
                "contained-but-exit-0",
                &contained,
                page,
                Arm::On,
                Expect::Contained,
                Ended::Exited(EXIT_RAN),
                "disagrees with the REPORT",
            ),
            c(
                "contained-but-raw-signal",
                &contained,
                page,
                Arm::On,
                Expect::Contained,
                Ended::Signaled(11),
                "UNHANDLED",
            ),
            c(
                "contained-but-setup-exit",
                &contained,
                page,
                Arm::On,
                Expect::Contained,
                Ended::Exited(EXIT_SETUP),
                "could not set up",
            ),
            c(
                "contained-fault-not-at-B",
                &fault_elsewhere,
                page,
                Arm::On,
                Expect::Contained,
                c_end,
                "not at tenant B's base",
            ),
            c(
                "contained-other-arm-id",
                &other_arm,
                page,
                Arm::On,
                Expect::Contained,
                c_end,
                "arm word 0x7057a003",
            ),
            c(
                "escaped-held-to-containment",
                &escaped_as_on,
                page,
                Arm::On,
                Expect::Contained,
                e_end,
                "LANDED in tenant B",
            ),
            c(
                "escaped-not-landed",
                &not_landed,
                page,
                Arm::NoRegions,
                Expect::EscapedLanded,
                e_end,
                "did not reach B",
            ),
            c(
                "contained-as-control",
                &contained_as_control,
                page,
                Arm::NoRegions,
                Expect::EscapedLanded,
                c_end,
                "did not escape",
            ),
        ];

        let mut lines = Vec::new();
        let mut bad = Vec::new();
        for k in &cases {
            let bytes = to_bytes(&k.words);
            let bytes = &bytes[..bytes.len().min(k.len as usize)];
            let v = match judge_file(&dir, k.name, bytes, k.len, k.arm, k.expect, k.ended) {
                Ok(v) => v,
                Err(e) => return Verdict::Refused(format!("{}: {e}", k.name)),
            };
            let first = match &v {
                Verdict::Pass(l) | Verdict::Fail(l) => l.first().cloned().unwrap_or_default(),
                Verdict::Refused(r) => r.clone(),
            };
            match (k.must_pass, &v) {
                (true, Verdict::Pass(_)) => {
                    lines.push(format!("control {:<28} green as required", k.name))
                }
                (false, Verdict::Fail(_)) if first.contains(k.why) => {
                    lines.push(format!("plant   {:<28} red as required: {first}", k.name))
                }
                _ => bad.push(format!(
                    "{:<28} must be {} but was {v:?}",
                    k.name,
                    if k.must_pass {
                        "green".to_string()
                    } else {
                        format!("red because `{}`", k.why)
                    }
                )),
            }
        }
        if bad.is_empty() {
            Verdict::Pass(lines)
        } else {
            lines.extend(bad);
            Verdict::Fail(lines)
        }
    }

    // ---- port-tests --------------------------------------------------------------

    fn port_tests(root: &Path) -> i32 {
        let mut worst = EXIT_PASS;
        for dir in ["ports/host/posix", CRATE] {
            let st = Command::new("cargo")
                .current_dir(root.join(dir))
                .args(["test", "--locked", "--no-fail-fast"])
                .status();
            let code = match st {
                Ok(s) if s.success() => EXIT_PASS,
                Ok(s) => {
                    eprintln!("xtask hosted port-tests: {dir}: cargo test {s}");
                    EXIT_FAIL
                }
                Err(e) => {
                    eprintln!("xtask hosted port-tests: cannot run cargo: {e}");
                    EXIT_REFUSED
                }
            };
            println!(
                "hosted port-tests: {dir}: {}",
                if code == EXIT_PASS { "pass" } else { "FAIL" }
            );
            worst = worst.max(code);
        }
        worst
    }
}
