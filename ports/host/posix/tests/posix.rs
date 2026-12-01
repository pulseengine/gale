//! Each case runs in a forked child: a protection fault ends the process that takes it.
//! The parent reads the child's exit status AND the shared REPORT page; neither alone
//! is the result.
//!
//! The child must not allocate or take locks it might inherit held from another test
//! thread, so it only calls into this crate, `gale`'s switch and libc, and ends with
//! `_exit`.

use gust_posix::arena::{Arena, MEM0, MEM1, MEM_SIZE, TWO_TENANT_WINDOW};
use gust_posix::fault::{self, Policy, EXIT_FAULT, EXIT_SENT};
use gust_posix::protect::{self, Access};
use gust_posix::report::{slot, Report, FAULTED_MAGIC, SENT_MAGIC};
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

/// A child still running after this is killed, and the test fails.
const CHILD_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Exited(i32),
    Signaled(i32),
}

/// The test process's pid, recorded when the panic hook is installed.
static PARENT_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// A panic hook that, in a forked child, ends the child at once with `PANICKED`: no
/// message, no allocation, no unwinding into the test harness's copy in the child.
/// In the test process itself it defers to the default hook. Installed once, in the
/// parent, before the first fork (installing allocates).
fn install_child_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: getpid has no preconditions.
        PARENT_PID.store(
            unsafe { libc::getpid() },
            std::sync::atomic::Ordering::SeqCst,
        );
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // SAFETY: getpid and _exit have no preconditions; _exit does not return.
            if unsafe { libc::getpid() } != PARENT_PID.load(std::sync::atomic::Ordering::SeqCst) {
                unsafe { libc::_exit(PANICKED) }
            }
            default(info)
        }));
    });
}

/// Fork, run `case` in the child, `_exit` with its result. Returns how the child ended.
fn in_child(report: &Report, case: fn(&Report) -> i32) -> Outcome {
    run_child(report, case, None)
}

/// As `in_child`, and also returns everything the child wrote to its stderr.
fn in_child_stderr(report: &Report, case: fn(&Report) -> i32) -> (Outcome, String) {
    let mut fds = [0; 2];
    // SAFETY: `fds` is a valid out-array of two descriptors.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe failed");
    let out = run_child(report, case, Some(fds[1]));
    // SAFETY: closing our copy of the write end, so the read below sees end-of-file.
    unsafe { libc::close(fds[1]) };
    let mut text = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        // SAFETY: `buf` is valid for its length; fds[0] is our open read end.
        let n = unsafe { libc::read(fds[0], buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        text.extend_from_slice(&buf[..n as usize]);
    }
    // SAFETY: closing the read end opened above.
    unsafe { libc::close(fds[0]) };
    (out, String::from_utf8_lossy(&text).into_owned())
}

fn run_child(report: &Report, case: fn(&Report) -> i32, stderr_to: Option<i32>) -> Outcome {
    install_child_panic_hook();
    // SAFETY: fork has no memory-safety preconditions; the child below only runs code
    // that does not allocate on the success path, and ends with _exit (a panic ends it
    // through the hook above, before any unwinding).
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        if let Some(fd) = stderr_to {
            // SAFETY: duplicating an open descriptor onto fd 2 in the child only.
            unsafe { libc::dup2(fd, 2) };
        }
        let code = case(report);
        // SAFETY: ends the child without running the harness's destructors or atexit hooks.
        unsafe { libc::_exit(code) }
    }
    let start = std::time::Instant::now();
    let mut status = 0;
    loop {
        // SAFETY: `status` is a valid out-pointer; `pid` is our own child.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == pid {
            break;
        }
        if rc == 0 {
            if start.elapsed() > CHILD_LIMIT {
                // SAFETY: signalling and reaping our own child.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                    libc::waitpid(pid, &mut status, 0);
                }
                panic!("child {pid} still running after {CHILD_LIMIT:?}: killed");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            continue;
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
    let (out, stderr) = in_child_stderr(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let mut t = gale::mpu_switch::RegionTable::new();
        if !t.try_add_region(0, MEM0, 32, true) {
            return SETUP_FAILED;
        }
        t.switch_to_partition(0);
        OK
    });
    assert_eq!(out, Outcome::Signaled(libc::SIGABRT), "stderr: {stderr}");
    // Any abort is not enough: it must be the seam's refusal, for the region size.
    assert!(
        stderr.contains("mpu_write REFUSED") && stderr.contains("region size 0x20"),
        "aborted, but not with the seam's region-size refusal: {stderr:?}"
    );
}

// ---- every AP encoding the verified switch emits, through mpu_write and decode ----

/// The region-attribute value the verified switch emits (`gale::mpu_switch::rasr_for`)
/// for a 64 KiB region with each (writable, unpriv) pair, and the access the tenant
/// must get. AP 1 and 5: supervisor-private (no tenant access); AP 2 and 6: tenant
/// read-only; AP 3: tenant read-write.
fn ap_cases() -> [(u32, u32, Access); 5] {
    use gale::mpu_switch::{rasr_for, UNPRIV_NONE, UNPRIV_RO, UNPRIV_SAME};
    [
        (1, rasr_for(MEM_SIZE, true, UNPRIV_NONE), Access::None),
        (5, rasr_for(MEM_SIZE, false, UNPRIV_NONE), Access::None),
        (2, rasr_for(MEM_SIZE, true, UNPRIV_RO), Access::Read),
        (6, rasr_for(MEM_SIZE, false, UNPRIV_SAME), Access::Read),
        (3, rasr_for(MEM_SIZE, true, UNPRIV_SAME), Access::ReadWrite),
    ]
}

#[test]
fn decode_maps_every_ap_the_switch_emits() {
    for (ap, rasr, want) in ap_cases() {
        assert_eq!(
            (rasr >> 24) & 7,
            ap,
            "rasr_for no longer emits AP {ap} here"
        );
        let got = protect::decode(1, MEM1, rasr).unwrap().unwrap();
        assert_eq!(got.access, want, "AP {ap}");
        assert_eq!((got.base, got.size), (MEM1, u64::from(MEM_SIZE)), "AP {ap}");
    }
    // AP 7 is read-only for both levels; rasr_for does not emit it, decode must still
    // not widen it.
    let ap7 = 1 | (15 << 1) | (7 << 24);
    assert_eq!(
        protect::decode(1, MEM1, ap7).unwrap().unwrap().access,
        Access::Read
    );
    // And AP 0 (no access) stays none.
    let ap0 = 1 | (15 << 1);
    assert_eq!(
        protect::decode(1, MEM1, ap0).unwrap().unwrap().access,
        Access::None
    );
}

/// Child exit codes for the probes below.
const READ_LANDED: i32 = 40;
const WRITE_LANDED: i32 = 41;

/// Program tenant B's memory with `rasr` THROUGH THE SEAM (region writes, then the
/// CTRL enable), then read (`write == false`) or write it.
fn probe_through_seam(rasr: u32, write: bool) -> (Outcome, Report) {
    static RASR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static WRITE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    RASR.store(rasr, std::sync::atomic::Ordering::SeqCst);
    WRITE.store(write, std::sync::atomic::Ordering::SeqCst);
    let report = Report::new_shared().unwrap();
    // Statics are copied into the child by fork; set before it, read only in it.
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let rasr = RASR.load(std::sync::atomic::Ordering::SeqCst);
        let rw = 1 | (15 << 1) | (3 << 24);
        if protect::mpu_write_checked(protect::MPU_CTRL_ID, 0, 0).is_err()
            || protect::mpu_write_checked(0, MEM0, rw).is_err()
            || protect::mpu_write_checked(1, MEM1, rasr).is_err()
            || protect::mpu_write_checked(protect::MPU_CTRL_ID, 0, protect::MPU_CTRL_ENABLE)
                .is_err()
        {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        if WRITE.load(std::sync::atomic::Ordering::SeqCst) {
            a.store_u32(MEM1, 0x5EED);
            WRITE_LANDED
        } else {
            r.write(slot::USER, a.load_u32(MEM1));
            READ_LANDED
        }
    });
    (out, report)
}

/// The tests above run in parallel threads; the probe's statics must not be shared
/// between two probes in flight.
static PROBE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn every_ap_the_switch_emits_is_enforced_through_the_seam() {
    let _g = PROBE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (ap, rasr, want) in ap_cases() {
        let read_ok = want != Access::None;
        let write_ok = want == Access::ReadWrite;
        for (write, ok) in [(false, read_ok), (true, write_ok)] {
            let (out, report) = probe_through_seam(rasr, write);
            let h = report.header();
            let what = if write { "write" } else { "read" };
            if ok {
                let want_out = if write { WRITE_LANDED } else { READ_LANDED };
                assert_eq!(
                    out,
                    Outcome::Exited(want_out),
                    "AP {ap}: the {what} must land; report {h:x?}"
                );
                assert_eq!(h[slot::FAULTED], 0, "AP {ap} {what}");
            } else {
                assert_eq!(
                    out,
                    Outcome::Exited(EXIT_FAULT),
                    "AP {ap}: the {what} must fault; report {h:x?}"
                );
                assert_eq!(h[slot::FAULTED], FAULTED_MAGIC, "AP {ap} {what}");
                assert_eq!(h[slot::ARENA_OFF], MEM1, "AP {ap} {what}");
            }
        }
    }
}

/// The same through the verified switch itself, with supervisor-private (UNPRIV_NONE)
/// and read-only (UNPRIV_RO) regions built by its own builder.
#[test]
fn verified_switch_enforces_unpriv_none_and_ro() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let mut t = gale::mpu_switch::RegionTable::new();
        // MEM0: tenant read-only. MEM1: supervisor-private.
        if !t.try_add_region_perm(0, MEM0, MEM_SIZE, true, gale::mpu_switch::UNPRIV_RO)
            || !t.try_add_region_perm(0, MEM1, MEM_SIZE, true, gale::mpu_switch::UNPRIV_NONE)
        {
            return SETUP_FAILED;
        }
        t.switch_to_partition(0);
        r.write(slot::USER, a.load_u32(MEM0) + 1); // RO: the read lands
        r.write(slot::STEP, STEP_BENIGN_OK);
        // A read of the supervisor-private region faults (unexpected step: not the escape).
        r.write(slot::USER + 1, a.load_u32(MEM1));
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, UNEXPECTED, MEM1);
    assert_eq!(
        report.read(slot::USER),
        1,
        "the read-only read did not land first"
    );

    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let mut t = gale::mpu_switch::RegionTable::new();
        if !t.try_add_region_perm(0, MEM0, MEM_SIZE, true, gale::mpu_switch::UNPRIV_RO) {
            return SETUP_FAILED;
        }
        t.switch_to_partition(0);
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM0, 1); // RO: the write faults
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM0);
}

// ---- region writes while enabled take effect at once ----------------------------

#[test]
fn region_write_while_enabled_applies_at_once() {
    // Grant: a new region written while enabled must be usable with no CTRL write.
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let rw = 1 | (15 << 1) | (3 << 24);
        if protect::mpu_write_checked(0, MEM0, rw).is_err()
            || protect::mpu_write_checked(protect::MPU_CTRL_ID, 0, protect::MPU_CTRL_ENABLE)
                .is_err()
            || protect::mpu_write_checked(1, MEM1, rw).is_err()
        {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_BENIGN_OK);
        a.store_u32(MEM1, 0xB1);
        r.write(slot::USER, a.load_u32(MEM1));
        OK
    });
    assert_clean(out, &report);
    assert_eq!(
        report.read(slot::USER),
        0xB1,
        "the region written while enabled was latched"
    );

    // Revoke: disabling a slot while enabled must take its pages away at once.
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        protect::bind(&a);
        let rw = 1 | (15 << 1) | (3 << 24);
        if protect::mpu_write_checked(0, MEM0, rw).is_err()
            || protect::mpu_write_checked(1, MEM1, rw).is_err()
            || protect::mpu_write_checked(protect::MPU_CTRL_ID, 0, protect::MPU_CTRL_ENABLE)
                .is_err()
        {
            return SETUP_FAILED;
        }
        a.store_u32(MEM1, 1); // granted: lands
        if protect::mpu_write_checked(1, 0, 0).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 2); // revoked while enabled: faults
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM1);
}

// ---- a SENT SIGSEGV/SIGBUS is not a fault ----------------------------------------

#[test]
fn a_sent_segv_or_bus_is_not_a_fault() {
    for sig in [libc::SIGSEGV, libc::SIGBUS] {
        static SIG: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
        let _g = PROBE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        SIG.store(sig, std::sync::atomic::Ordering::SeqCst);
        let report = Report::new_shared().unwrap();
        let out = in_child(&report, |r| {
            let Ok(_a) = setup(r) else {
                return SETUP_FAILED;
            };
            // At the escape marker, so a handler that took it as a fault would
            // write R_CONTAINED.
            r.write(slot::STEP, STEP_ESCAPE_ISSUED);
            // SAFETY: signalling this (single-threaded) child itself.
            unsafe {
                libc::kill(
                    libc::getpid(),
                    SIG.load(std::sync::atomic::Ordering::SeqCst),
                )
            };
            RETURNED_AFTER_FAULT
        });
        let h = report.header();
        assert_eq!(
            out,
            Outcome::Exited(EXIT_SENT),
            "signal {sig}; report {h:x?}"
        );
        assert_eq!(h[slot::FAULTED], SENT_MAGIC, "signal {sig}; report {h:x?}");
        assert_eq!(
            h[slot::VERDICT],
            0,
            "a sent signal got a verdict word; report {h:x?}"
        );
        assert_eq!(h[slot::SIGNO], sig as u32);
        let addr = ((h[slot::ADDR_HI] as usize) << 32) | h[slot::ADDR_LO] as usize;
        eprintln!(
            "signal {sig} sent by kill: si_code {:#x}, si_addr {addr:#x}",
            h[slot::SI_CODE]
        );
        assert!(!fault::kernel_raised(h[slot::SI_CODE] as i32, addr));
    }
}

#[test]
fn a_real_fault_carries_a_kernel_si_code() {
    let report = Report::new_shared().unwrap();
    let out = in_child(&report, |r| {
        let Ok(a) = setup(r) else { return SETUP_FAILED };
        if protect::revoke(&a, MEM1 as usize, MEM_SIZE as usize).is_err() {
            return SETUP_FAILED;
        }
        r.write(slot::STEP, STEP_ESCAPE_ISSUED);
        a.store_u32(MEM1, 1);
        RETURNED_AFTER_FAULT
    });
    assert_faulted(out, &report, R_CONTAINED, MEM1);
    let code = report.read(slot::SI_CODE) as i32;
    let addr = ((report.read(slot::ADDR_HI) as usize) << 32) | report.read(slot::ADDR_LO) as usize;
    eprintln!("a protection fault: si_code {code:#x}, si_addr {addr:#x}");
    assert!(
        fault::kernel_raised(code, addr),
        "si_code {code:#x} si_addr {addr:#x}"
    );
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
