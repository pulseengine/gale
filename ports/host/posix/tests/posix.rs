//! Each case runs in a forked child: a protection fault ends the process that takes it.
//! The parent reads the child's exit status AND the shared REPORT page; neither alone
//! is the result.
//!
//! The child must not allocate or take locks it might inherit held from another test
//! thread, so it only calls into this crate, `gale`'s switch and libc, and ends with
//! `_exit`.

use gust_posix::arena::{Arena, MEM0, MEM1, MEM_SIZE, TWO_TENANT_WINDOW};
use gust_posix::fault::{self, Policy, EXIT_FAULT};
use gust_posix::protect::{self, Access};
use gust_posix::report::{slot, Report, FAULTED_MAGIC};
use gust_posix::{page_size, time, Error};

// Test inputs. R_CONTAINED is the ARM two-tenant image's word; the step markers are
// local (the image's own markers sit in the peripheral-address range). The
// canonical words belong to the shared verdict crate.
const STEP_BENIGN_OK: u32 = 0x7E57_0011;
const STEP_ESCAPE_ISSUED: u32 = 0x7E57_0012;
const R_CONTAINED: u32 = 0x600D_1145;
const UNEXPECTED: u32 = 0xBAD0_FA17;

const POLICY: Policy = Policy {
    expected_step: STEP_ESCAPE_ISSUED,
    on_expected: R_CONTAINED,
    on_unexpected: UNEXPECTED,
};

/// Child exit statuses chosen by the cases.
const OK: i32 = 0;
const SETUP_FAILED: i32 = 90;
const PANICKED: i32 = 91;
const RETURNED_AFTER_FAULT: i32 = 92;

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Exited(i32),
    Signaled(i32),
}

/// Fork, run `case` in the child, `_exit` with its result. Returns how the child ended.
fn in_child(report: &Report, case: fn(&Report) -> i32) -> Outcome {
    // SAFETY: fork has no memory-safety preconditions; the child below only runs code
    // that neither allocates on the success path nor returns into the test harness.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        let code = std::panic::catch_unwind(|| case(report)).unwrap_or(PANICKED);
        // SAFETY: ends the child without running the harness's destructors or atexit hooks.
        unsafe { libc::_exit(code) }
    }
    let mut status = 0;
    loop {
        // SAFETY: `status` is a valid out-pointer; `pid` is our own child.
        let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
        if rc == pid {
            break;
        }
        assert!(
            rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR),
            "waitpid failed"
        );
    }
    if libc::WIFEXITED(status) {
        Outcome::Exited(libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        Outcome::Signaled(libc::WTERMSIG(status))
    } else {
        panic!("child ended with status {status:#x}");
    }
}

fn setup(report: &Report) -> Result<Arena, Error> {
    let arena = Arena::two_tenant()?;
    fault::install(report, Some(&arena), POLICY)?;
    Ok(arena)
}

/// The child reported a fault at `want_off` with `want_verdict`, through the handler.
fn assert_faulted(out: Outcome, report: &Report, want_verdict: u32, want_off: u32) {
    let h = report.header();
    assert_eq!(
        out,
        Outcome::Exited(EXIT_FAULT),
        "child did not exit through the fault handler; report {h:x?}"
    );
    assert_eq!(
        h[slot::FAULTED],
        FAULTED_MAGIC,
        "handler did not mark FAULTED; report {h:x?}"
    );
    assert_eq!(
        h[slot::VERDICT],
        want_verdict,
        "verdict word; report {h:x?}"
    );
    let sig = h[slot::SIGNO] as i32;
    assert!(
        sig == libc::SIGSEGV || sig == libc::SIGBUS,
        "signal {sig} is neither SIGSEGV nor SIGBUS"
    );
    eprintln!(
        "host delivered signal {sig} ({})",
        if sig == libc::SIGSEGV {
            "SIGSEGV"
        } else {
            "SIGBUS"
        }
    );
    assert_eq!(
        h[slot::IN_ARENA],
        1,
        "si_addr outside the arena; report {h:x?}"
    );
    assert_eq!(
        h[slot::ARENA_OFF],
        want_off,
        "faulting arena offset; report {h:x?}"
    );
}

/// The child returned normally and no fault was recorded.
fn assert_clean(out: Outcome, report: &Report) {
    let h = report.header();
    assert_eq!(out, Outcome::Exited(OK), "report {h:x?}");
    assert_eq!(h[slot::FAULTED], 0, "a fault was recorded; report {h:x?}");
}

// ---- grant / revoke --------------------------------------------------------

#[test]
fn write_to_granted_page_lands() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, 0, TWO_TENANT_WINDOW).is_err()
            || protect::grant(&a, MEM1 as usize, MEM_SIZE as usize, Access::ReadWrite).is_err()
        {
            return SETUP_FAILED;
        }
        a.store_u32(MEM1, 0xBADD_BADD);
        r.write(slot::USER, a.load_u32(MEM1));
        OK
    });
    assert_clean(out, &report);
    assert_eq!(
        report.read(slot::USER),
        0xBADD_BADD,
        "the store did not land"
    );
}

#[test]
fn write_to_revoked_page_faults_with_report_word() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err() {
            return SETUP_FAILED;
        }
        a.store_u32(MEM0, 1); // mem0 still granted: lands
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1 + 8, 0xBADD_BADD);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM1 + 8);
}

#[test]
fn read_of_revoked_page_faults_too() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        r.write(slot::USER, a.load_u32(MEM1));
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM1);
}

#[test]
fn read_only_grant_faults_on_write() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::grant(&a, MEM1 as usize, MEM_SIZE as usize, Access::Read).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::USER, a.load_u32(MEM1) + 7); // read is allowed
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 1);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM1);
    assert_eq!(
        report.read(slot::USER),
        7,
        "the read-only load did not complete before the store"
    );
}

#[test]
fn revoke_then_grant_lands() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err()
            || protect::grant(&a, MEM1 as usize, MEM_SIZE as usize, Access::ReadWrite).is_err()
        {
            return SETUP_FAILED;
        }
        a.store_u32(MEM1, 0x1234_5678);
        r.write(slot::USER, a.load_u32(MEM1));
        OK
    });
    assert_clean(out, &report);
    assert_eq!(report.read(slot::USER), 0x1234_5678);
}

#[test]
fn fault_before_the_marked_step_gets_the_unexpected_word() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_BENIGN_OK);
        a.store_u32(MEM1, 1);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, UNEXPECTED, MEM1);
}

/// Above the backed window the reservation is PROT_NONE all the way to base + 2^32:
/// a tenant address can never reach memory the port does not govern.
#[test]
fn top_of_u32_range_is_governed() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(0xFFFF_FFFC, 1);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, 0xFFFF_FFFC);
}

/// With no handler installed the child dies of the raw signal: a distinct outcome
/// (UNHANDLED), never mistaken for a reported fault.
#[test]
fn without_the_handler_the_child_dies_of_the_signal() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = Arena::two_tenant() else {
            return SETUP_FAILED;
        };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 1);
        RETURNED_AFTER_FAULT
    });
    assert!(
        out == Outcome::Signaled(libc::SIGSEGV) || out == Outcome::Signaled(libc::SIGBUS),
        "expected death by SIGSEGV/SIGBUS, got {out:?}"
    );
    assert_eq!(report.read(slot::FAULTED), 0);
    assert_eq!(report.read(slot::VERDICT), 0);
}

#[test]
fn unaligned_grant_is_refused() {
    let a = Arena::two_tenant().unwrap();
    let page = page_size();
    assert!(matches!(
        protect::grant(&a, 100, page, Access::ReadWrite),
        Err(Error::NotPageAligned { .. })
    ));
    assert!(matches!(
        protect::grant(&a, 0, page + 4, Access::ReadWrite),
        Err(Error::NotPageAligned { .. })
    ));
    assert!(matches!(
        protect::grant(&a, 0, TWO_TENANT_WINDOW + page, Access::ReadWrite),
        Err(Error::OutsideWindow { .. })
    ));
}

// ---- the verified switch, unchanged, through mpu_write ------------------------

fn two_partition_table() -> gale::mpu_switch::RegionTable {
    let mut t = gale::mpu_switch::RegionTable::new();
    assert!(t.try_add_region(0, MEM0, MEM_SIZE, true));
    assert!(t.try_add_region(1, MEM1, MEM_SIZE, true));
    t
}

#[test]
fn verified_switch_contains_a_stray_write() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let t = two_partition_table();
        t.switch_to_partition(0);
        a.store_u32(MEM0, 0x600D);
        r.write(slot::USER, a.load_u32(MEM0));
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 0xBADD_BADD);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM1);
    assert_eq!(
        report.read(slot::USER),
        0x600D,
        "the benign store in A's own memory did not land first"
    );
}

#[test]
fn verified_switch_to_the_other_partition_moves_the_grant() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let t = two_partition_table();
        t.switch_to_partition(0);
        t.switch_to_partition(1);
        a.store_u32(MEM1, 0xB);
        r.write(slot::USER, a.load_u32(MEM1));
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM0, 1);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM0);
    assert_eq!(report.read(slot::USER), 0xB);
}

/// The off-arm of the matched pair: no switch, so the MPU-disabled state holds and the
/// stray write lands. Without this the containment result above could be the host's.
#[test]
fn without_the_switch_the_stray_write_lands() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 0xBADD_BADD);
        r.write(slot::USER, a.load_u32(MEM1));
        OK
    });
    assert_clean(out, &report);
    assert_eq!(report.read(slot::USER), 0xBADD_BADD);
}

/// A region the host cannot enforce exactly (32 bytes, below any page) aborts the
/// process with a message, rather than becoming a page-sized grant.
#[test]
fn sub_page_region_through_the_seam_aborts() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let mut t = gale::mpu_switch::RegionTable::new();
        if !t.try_add_region(0, MEM0, 32, true) {
            return SETUP_FAILED;
        }
        t.switch_to_partition(0);
        OK
    });
    assert_eq!(out, Outcome::Signaled(libc::SIGABRT));
}

#[test]
fn decode_refuses_what_the_host_cannot_represent() {
    use gust_posix::protect::decode;
    let rw_64k = 1 | (15 << 1) | (3 << 24);
    assert_eq!(
        decode(0, MEM1, rw_64k).unwrap().unwrap().access,
        Access::ReadWrite
    );
    assert_eq!(decode(0, 0, 0).unwrap(), None);
    assert!(decode(0, 0, 1 | (3 << 1)).is_err(), "SIZE below minimum");
    assert!(decode(0, 0, rw_64k | (1 << 8)).is_err(), "SRD");
    assert!(decode(0, 0, 1 | (15 << 1) | (4 << 24)).is_err(), "AP 0b100");
    assert!(decode(0, 0x100, rw_64k).is_err(), "base not size-aligned");
    assert_eq!(
        decode(0, 0, 1 | (15 << 1) | (1 << 24))
            .unwrap()
            .unwrap()
            .access,
        Access::None
    );
    assert_eq!(
        decode(0, 0, 1 | (15 << 1) | (2 << 24))
            .unwrap()
            .unwrap()
            .access,
        Access::Read
    );
    assert!(
        protect::mpu_write_checked(protect::MPU_CTRL_ID, 0, 0b101).is_err(),
        "PRIVDEFENA"
    );
    assert!(protect::mpu_write_checked(8, 0, 0).is_err(), "rnr 8");
}

// ---- time --------------------------------------------------------------------

#[test]
fn monotonic_clock_reads() {
    let a = time::now_ns().unwrap();
    let b = time::now_ns().unwrap();
    assert!(b >= a);
    assert!(time::resolution_ns().unwrap() > 0);
}

// ---- planted bad input -------------------------------------------------------

const PLANTED: &str = "planted_write_to_prot_none_returns_normally";

/// PLANTED, must FAIL: asserts the opposite of the port's contract, that a write to a
/// PROT_NONE page returns normally. Ignored so the suite stays green;
/// `planted_control_is_red` runs it and requires it to fail for this reason.
#[test]
#[ignore = "planted bad input: must fail; run by planted_control_is_red"]
fn planted_write_to_prot_none_returns_normally() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 0xBADD_BADD);
        OK
    });
    assert_eq!(
        out,
        Outcome::Exited(OK),
        "PLANTED-RED: the write to a PROT_NONE page did not return normally"
    );
}

/// Run one test of this binary in a fresh process; (passed, combined output).
fn run_self(name: &str, ignored: bool) -> (bool, String) {
    let exe = std::env::current_exe().unwrap();
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--exact", name, "--test-threads=1", "--nocapture"]);
    if ignored {
        cmd.arg("--ignored");
    }
    let out = cmd.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// The negative control: the planted test must run (1 test, not 0) and fail, and fail
/// on its own assertion with the fault handler's exit status, not on setup.
#[test]
fn planted_control_is_red() {
    let (passed, text) = run_self(PLANTED, true);
    assert!(
        !passed,
        "the planted test PASSED: a write to PROT_NONE returned normally\n{text}"
    );
    assert!(
        text.contains("running 1 test"),
        "the planted test did not run\n{text}"
    );
    assert!(
        text.contains("PLANTED-RED"),
        "the planted test failed for another reason\n{text}"
    );
    assert!(
        text.contains(&format!("Exited({EXIT_FAULT})")),
        "the planted child did not exit through the handler\n{text}"
    );
}

/// The positive control for the mechanism above: the same re-run of a passing test passes.
#[test]
fn rerun_mechanism_passes_a_passing_test() {
    let (passed, text) = run_self("revoke_then_grant_lands", false);
    assert!(passed && text.contains("running 1 test"), "{text}");
}
