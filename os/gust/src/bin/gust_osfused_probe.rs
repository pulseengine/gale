//! gust-osfused-probe — the E2 FUSED `gust:os` composite EXECUTED under qemu
//! (lm3s6965evb, real v7-M), reporting over semihosting.
//!
//! Distinct from `gust_os_probe`, which drives the v0.4.0 STEP-1 node
//! (`os-time-cm3.o`, one capability). This drives
//! `drivers/os-node/gustos-dissolved-cm3.o` — the flagship of the E2 ladder, the
//! WHOLE `gust:os` seam (time, log, spawn, exec, timer, sched/tasks) fused from a
//! component graph into ONE Cortex-M3 object with four native atoms (read-clock, read32,
//! write32, poll-task). The committed object is older than gust:hal/clock and fails the
//! overflow checks; build it again first.
//!
//! That object is built by `drivers/build-dissolve-gustos.sh`, gated on its
//! undefined-symbol set and its size, and measured for WCET — but it was linked
//! into **nothing**, so it had never been executed.
//!
//! Which matters, because it is the artifact with a KNOWN defect. synth 0.56.0
//! REFUSES to emit `gust:os/timer@0.1.0#sleep` from this input (gale#269,
//! synth#929): `sleep` calls `time#deadline(now: u64, ticks: u64)`, and on
//! thumb-2 an i64 argument that is not last is marshalled into the wrong
//! registers — the high half dropped, every later argument shifted down. Our
//! pinned synth 0.52.0 emits it anyway, silently, and that object is committed.
//!
//! `os-deadline-armed` is the point: arm a one-shot timer and watch whether it
//! fires at the right time. A DIRECTLY called `deadline` crosses the native AAPCS
//! boundary and is expected to be correct — only the call synth generates INSIDE
//! `sleep` is mismarshalled. Both are checked, separately, so the difference is
//! visible instead of averaged away.
#![no_std]
#![no_main]
use cortex_m_rt::entry;
use cortex_m_semihosting::hprintln;
use gust_baremetal::exit;
use panic_halt as _;

// ── the native atoms ────────────────────────────────────────────────────────────
// The clock is a counter the probe sets, so it controls time exactly.
#[path = "../clock_seam.rs"]
mod clock_seam;
#[macro_use]
#[path = "../linmem_calls.rs"]
mod linmem_calls;

#[export_name = "write32"]
pub extern "C" fn seam_write32(_addr: u32, _val: u32) {}

static mut POLLED: u32 = 0;
// What a dispatched task answers: 1 = done, 0 = still pending.
static mut ANSWER: u32 = 1;

#[export_name = "poll-task"]
pub extern "C" fn seam_poll_task(_id: u32) -> u32 {
    unsafe {
        core::ptr::write_volatile(&raw mut POLLED, core::ptr::read_volatile(&raw const POLLED) + 1)
    };
    unsafe { core::ptr::read_volatile(&raw const ANSWER) }
}

// Built with synth --native-pointer-abi (drivers/build-dissolve-gustos.sh): r11 = 0.
linmem_calls!(base = "0";
    "os_now_r11" => "gust:os/time@0.1.0#now",
    "os_deadline_r11" => "gust:os/time@0.1.0#deadline",
    "os_elapsed_r11" => "gust:os/time@0.1.0#elapsed",
    "os_spawn_start_r11" => "gust:os/spawn@0.1.0#start",
    "os_sleep_r11" => "gust:os/timer@0.1.0#sleep",
    "os_slept_r11" => "gust:os/timer@0.1.0#slept",
    "os_poll_round_r11" => "gust:sched/tasks@0.1.0#poll-round",
    "os_exec_poll_round_r11" => "gust:os/exec@0.1.0#poll-round",
    "os_task_state_r11" => "gust:sched/tasks@0.1.0#state",
);

extern "C" {
    #[link_name = "os_now_r11"]
    fn os_now() -> u64;
    #[link_name = "os_deadline_r11"]
    fn os_deadline(now: u64, ticks: u64) -> u64;
    #[link_name = "os_elapsed_r11"]
    fn os_elapsed(now: u64, deadline: u64) -> i32;
    #[link_name = "os_spawn_start_r11"]
    fn os_spawn_start(entry: u32) -> u32;
    #[link_name = "os_sleep_r11"]
    fn os_sleep(handle: u32, ticks: u32) -> u32;
    #[link_name = "os_slept_r11"]
    fn os_slept(handle: u32) -> u32;
    #[link_name = "os_poll_round_r11"]
    fn os_poll_round(now_lo: u32, now_hi: u32);
    // The round that also runs `expire`; `gust:sched/tasks#poll-round` above ignores the
    // time and only drains tasks that are ready.
    #[link_name = "os_exec_poll_round_r11"]
    fn os_exec_poll_round(now_lo: u32, now_hi: u32);
    #[link_name = "os_task_state_r11"]
    fn os_task_state(h: u32) -> u32;
}

static mut FAILED: u32 = 0;

fn ok(cond: bool, good: &str, bad: &str) {
    if !cond {
        unsafe {
            core::ptr::write_volatile(
                &raw mut FAILED,
                core::ptr::read_volatile(&raw const FAILED) + 1,
            )
        };
    }
    hprintln!("{}", if cond { good } else { bad });
}

/// A new task (it answers "pending") sleeps 100 ticks from 50 before the counter overflows:
/// not run 49 ticks after the overflow, run at 50. The rounds get their time from `now`, as
/// a node's loop does; the first one drains the run a fresh task starts with. Everything is
/// sampled before anything is printed. True if all of it holds.
unsafe fn sleep_across_overflow(bits: u32, counting: bool) -> bool {
    let round = |raw: u32| {
        clock_seam::set(raw);
        let n = os_now();
        let before = core::ptr::read_volatile(&raw const POLLED);
        os_exec_poll_round(n as u32, (n >> 32) as u32);
        (n, core::ptr::read_volatile(&raw const POLLED) - before)
    };
    let range = 1u64 << bits;
    let first = (range - 50) as u32;
    core::ptr::write_volatile(&raw mut ANSWER, 0);
    clock_seam::start(bits, first, counting);
    let h = os_spawn_start(1);
    let (w0, ran0) = round(first);
    let armed = os_sleep(h, 100);
    let (w1, ran1) = round(49);
    let slept1 = os_slept(h);
    let (w2, ran2) = round(50);
    let slept2 = os_slept(h);
    // Finish the task, so that it does not run again in the next sequence.
    core::ptr::write_volatile(&raw mut ANSWER, 1);
    hprintln!(
        "  [{} bits, counting={}] now={:#x},{:#x},{:#x} armed={:#x} ran={},{},{} slept={},{}",
        bits, counting, w0, w1, w2, armed, ran0, ran1, ran2, slept1, slept2
    );
    (w0, w1, w2) == (range - 50, range + 49, range + 50)
        && (armed, ran0, ran1, ran2) == (0, 1, 0, 1)
        && (slept1, slept2) == (0, 1)
}

#[entry]
fn main() -> ! {
    unsafe {
        hprintln!("osfused-gate begin");

        // 0) The clock seam is real: `now` tracks the tick source through it.
        clock_seam::set(100);
        let n1 = os_now();
        clock_seam::set(250);
        let n2 = os_now();
        ok(n1 == 100 && n2 == 250, "osfused-now-ok", "osfused-now-bad");

        // 1) `deadline` called DIRECTLY — native AAPCS, where a u64 argument is
        //    passed correctly in an even-aligned register pair. Expected to hold
        //    even on the miscompiled object; this is the CONTROL for check 3.
        let d = os_deadline(100, 50);
        ok(d == 150, "osfused-deadline-direct-ok", "osfused-deadline-direct-bad");

        // 2) `elapsed` — the other (i64, i64) export, also called natively.
        ok(
            os_elapsed(140, 150) == 0 && os_elapsed(160, 150) != 0,
            "osfused-elapsed-ok",
            "osfused-elapsed-bad",
        );

        // 3+4) THE TIMER SEQUENCE AND THE CONTRACT CASES — SAMPLED WITH NO I/O
        //      BETWEEN THE CALLS.
        //
        //      This ordering is load-bearing, not cosmetic. Semihosting between
        //      samples perturbs the dissolved object, and an earlier version of
        //      this probe — which printed between each step — reported
        //      `state(0)=255` (a value `exec_state` cannot return) and a timer
        //      that had already elapsed before any time passed. Both were the
        //      harness. Run as one uninterrupted sequence, every value is
        //      correct. That is gale#278, and this is the shape that does not lie.
        clock_seam::set(1000);
        let h = os_spawn_start(0);
        let st_after_spawn = os_task_state(h);
        let armed = os_sleep(h, 50); // due at tick 1050
        let before = os_slept(h);

        clock_seam::set(1010); // 40 ticks early — must still be pending
        os_poll_round(1010, 0);
        let early = os_slept(h);

        clock_seam::set(1100); // past the deadline — must have elapsed
        os_poll_round(1100, 0);
        let late = os_slept(h);
        let st_final = os_task_state(h);

        // FIND-OS-TIMER-SLEEP-CONTRACT-001's kill-criterion, same uninterrupted
        // run: the WIT specifies 0xFFFF_FFFF for a handle that cannot be armed.
        const FAIL: u32 = 0xFFFF_FFFF;
        let oor = os_sleep(8, 10); // task id outside the 8-slot table
        let nonid = os_sleep(0xDEAD_BEEF, 10); // not a task id at all
        let done = os_sleep(h, 10); // h is Done by now — cannot be armed

        // ── sampling over; I/O from here is safe ──────────────────────────────
        hprintln!(
            "  [sleep] handle={} state {:#x}->{:#x} armed={:#x} before={} at+10={} at+100={}",
            h, st_after_spawn, st_final, armed, before, early, late
        );
        ok(
            st_after_spawn == 1 && armed == 0 && before == 0 && early == 0 && late == 1,
            "osfused-deadline-armed-ok",
            "osfused-deadline-armed-bad",
        );
        hprintln!(
            "  [contract] out-of-range={:#x} non-id={:#x} already-done={:#x} (want {:#x})",
            oor, nonid, done, FAIL
        );
        ok(
            oor == FAIL && nonid == FAIL && done == FAIL,
            "osfused-sleep-contract-ok",
            "osfused-sleep-contract-bad",
        );

        // 5) ACROSS AN OVERFLOW of the hardware counter (gale#611), on a 32-bit and on a
        //    16-bit counter, then with the fault put back: the bare counter value, with
        //    which neither sleep ends in time.
        let wide = sleep_across_overflow(32, true);
        let narrow = sleep_across_overflow(16, true);
        ok(wide && narrow, "osfused-overflow-ok", "osfused-overflow-bad");
        let missed = !sleep_across_overflow(32, false) && !sleep_across_overflow(16, false);
        ok(missed, "osfused-overflow-control-ok", "osfused-overflow-control-bad");

        hprintln!("osfused-gate done");
        let failed = core::ptr::read_volatile(&raw const FAILED);
        if failed == 0 {
            hprintln!("osfused-probe: ALL CHECKS PASSED");
            hprintln!("gust-osfused-probe OK: every check passed (FAILED == 0)");
            exit::exit(exit::SUCCESS);
        } else {
            hprintln!("osfused-probe: {} CHECK(S) FAILED", failed);
            hprintln!("gust-osfused-probe FAIL: {} check(s) failed", failed);
            exit::exit(exit::FAILURE);
        }
    }
    loop {
        cortex_m::asm::wfi();
    }
}
