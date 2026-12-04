//! Fault delivery: the host analogue of the ARM image's MemManage handler.
//!
//! [`install`] puts one handler on **both** SIGSEGV and SIGBUS (which one a protection
//! fault raises differs between Linux and macOS; the handler records the number, it
//! does not assume it), on an alternate stack, with every signal masked while it runs.
//! It replaces the Rust runtime's own SIGSEGV/SIGBUS handler and alternate stack
//! deliberately.
//!
//! A SIGSEGV or SIGBUS that was SENT (by `kill`, `raise`, `sigqueue`) rather than raised
//! by a faulting access is not a fault: its `si_code` is a sender code, not a kernel
//! fault code, or on macOS it carries no fault address ([`kernel_raised`]). The handler records it as `SENT_MAGIC`, writes no
//! verdict word, and exits with `EXIT_SENT`.
//!
//! For a real fault the handler does what the ARM `contained!` handler does: it reads the step marker
//! from REPORT, picks the verdict word from the installed [`Policy`], records the
//! signal number and `si_addr` (the MMFAR analogue), writes the verdict word last, and
//! calls `_exit(EXIT_FAULT)`. It does not return and does not `longjmp`.
//!
//! Only async-signal-safe operations run in the handler: lock-free atomic loads and
//! stores on already-mapped memory, and `_exit`. No allocation, no locks, no stdio.
//!
//! Exit status alone is never the verdict: an observer cross-checks it against the
//! REPORT words. A child killed by the raw signal (no handler installed, or a fault
//! inside the handler, which runs with the signal masked) is a distinct outcome.

use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering};

use crate::arena::Arena;
use crate::report::{slot, Report, FAULTED_MAGIC, SENT_MAGIC};
use crate::{os_error, Error};

/// `_exit` status after the handler recorded a fault.
pub const EXIT_FAULT: i32 = 86;
/// `_exit` status when a fault arrived with no REPORT page bound.
pub const EXIT_NO_REPORT: i32 = 87;
/// `_exit` status when SIGSEGV or SIGBUS was SENT rather than raised by a fault
/// (see [`kernel_raised`]). Recorded as `SENT_MAGIC`, with no verdict word.
pub const EXIT_SENT: i32 = 88;

/// Alternate signal stack size. Larger than SIGSTKSZ on both hosts.
const ALT_STACK: usize = 64 * 1024;

/// How the handler chooses the verdict word. The words themselves belong to the
/// embedder (the two-tenant runner takes them from the shared verdict crate).
#[derive(Clone, Copy, Debug)]
pub struct Policy {
    /// The step marker that means "the stray access has been issued".
    pub expected_step: u32,
    /// Verdict word when `REPORT[STEP] == expected_step`.
    pub on_expected: u32,
    /// Verdict word for a fault at any other step.
    pub on_unexpected: u32,
}

static REPORT_WORDS: AtomicPtr<AtomicU32> = AtomicPtr::new(core::ptr::null_mut());
static REPORT_LEN: AtomicUsize = AtomicUsize::new(0);
static ARENA_BASE: AtomicUsize = AtomicUsize::new(0);
static EXPECTED_STEP: AtomicU32 = AtomicU32::new(0);
static ON_EXPECTED: AtomicU32 = AtomicU32::new(0);
static ON_UNEXPECTED: AtomicU32 = AtomicU32::new(0);
/// The alternate signal stack, mapped by the first `install` and reused after.
static ALT_STACK_BASE: AtomicPtr<libc::c_void> = AtomicPtr::new(core::ptr::null_mut());

/// Install the handler on SIGSEGV and SIGBUS. `report` must outlive every fault the
/// handler may see; `arena`, if given, lets the handler record the arena-relative
/// faulting offset.
pub fn install(report: &Report, arena: Option<&Arena>, policy: Policy) -> Result<(), Error> {
    let (words, len) = report.raw();
    EXPECTED_STEP.store(policy.expected_step, Ordering::SeqCst);
    ON_EXPECTED.store(policy.on_expected, Ordering::SeqCst);
    ON_UNEXPECTED.store(policy.on_unexpected, Ordering::SeqCst);
    ARENA_BASE.store(arena.map_or(0, |a| a.base() as usize), Ordering::SeqCst);
    REPORT_LEN.store(len, Ordering::SeqCst);
    REPORT_WORDS.store(words, Ordering::SeqCst);

    let stack = alt_stack()?;
    let ss = libc::stack_t {
        ss_sp: stack,
        ss_flags: 0,
        ss_size: ALT_STACK,
    };
    // SAFETY: `ss` describes the live, writable mapping above, which is never freed.
    if unsafe { libc::sigaltstack(&ss, core::ptr::null_mut()) } != 0 {
        return Err(os_error("sigaltstack"));
    }

    for sig in [libc::SIGSEGV, libc::SIGBUS] {
        // SAFETY: an all-zero sigaction is a valid starting value; every field is set below.
        let mut sa: libc::sigaction = unsafe { core::mem::zeroed() };
        sa.sa_sigaction = handler as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        // SAFETY: `sa.sa_mask` is a valid sigset_t owned by `sa`.
        unsafe { libc::sigfillset(&mut sa.sa_mask) };
        // SAFETY: `sa` is fully initialised and `handler` has the SA_SIGINFO signature.
        if unsafe { libc::sigaction(sig, &sa, core::ptr::null_mut()) } != 0 {
            return Err(os_error("sigaction"));
        }
    }
    Ok(())
}

/// The alternate stack: mapped by the first call, the same mapping on every later one.
/// It is never unmapped, because the handler may run at any later point in the process.
/// One process, one thread (milestone 1): a second thread calling `install` would share
/// this stack, which is not supported.
fn alt_stack() -> Result<*mut libc::c_void, Error> {
    let have = ALT_STACK_BASE.load(Ordering::SeqCst);
    if !have.is_null() {
        return Ok(have);
    }
    // SAFETY: a fresh mapping at a kernel-chosen address; no existing memory is touched.
    let stack = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            ALT_STACK,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if stack == libc::MAP_FAILED {
        return Err(os_error("mmap(alternate signal stack)"));
    }
    ALT_STACK_BASE.store(stack, Ordering::SeqCst);
    Ok(stack)
}

/// Was this SIGSEGV/SIGBUS raised by the kernel for a faulting access, rather than
/// sent by a process (`kill`, `raise`, `sigqueue`)?
///
/// Linux: a raised fault carries a kernel fault code (`SEGV_MAPERR`, `SEGV_ACCERR`,
/// `BUS_ADRALN`, `BUS_ADRERR`, `BUS_OBJERR`, ..., or `SI_KERNEL`), all positive; a sent
/// signal carries a sender code, `SI_USER` (0), `SI_TKILL` or `SI_QUEUE` (negative).
/// So: `si_code > 0`. Not measured on Linux yet; the Linux CI jobs run the test.
///
/// macOS: `si_code` alone does not tell them apart. Measured on arm64 macOS: `kill`
/// and `raise` of SIGSEGV deliver `si_code` 2 (`SEGV_ACCERR`), of SIGBUS 1, with
/// `si_pid` 0: the same codes a real fault carries. What differs is `si_addr`: 0 for a
/// sent signal, the faulting address for a raised one. So: a fault-range code (below
/// the `SI_USER` family at 0x10001) AND a non-zero `si_addr`. A real fault at address
/// 0 is then counted as not-a-fault; that can make a run red, never contained (the
/// arena is never at address 0).
///
/// The `kill`-sent test in tests/posix.rs checks this on every host the suite runs on.
pub fn kernel_raised(si_code: libc::c_int, si_addr: usize) -> bool {
    #[cfg(target_os = "macos")]
    {
        si_code > 0 && si_code < 0x1_0000 && si_addr != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = si_addr;
        si_code > 0
    }
}

/// Called from `Report::drop`: the handler must not write to an unmapped page.
pub(crate) fn forget_report(words: *mut AtomicU32) {
    let _ = REPORT_WORDS.compare_exchange(
        words,
        core::ptr::null_mut(),
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
}

/// Called from `Arena::drop`.
pub(crate) fn forget_arena(base: *mut u8) {
    let _ = ARENA_BASE.compare_exchange(base as usize, 0, Ordering::SeqCst, Ordering::SeqCst);
}

extern "C" fn handler(signo: libc::c_int, info: *mut libc::siginfo_t, _ctx: *mut libc::c_void) {
    let words = REPORT_WORDS.load(Ordering::SeqCst);
    let len = REPORT_LEN.load(Ordering::SeqCst);
    if words.is_null() || len < slot::USER {
        // SAFETY: _exit is async-signal-safe and does not return.
        unsafe { libc::_exit(EXIT_NO_REPORT) }
    }
    // SAFETY: REPORT_WORDS points at a live shared page of `len` words: it is cleared before
    // the page is unmapped (Report::drop), and the handler masks every signal while it runs.
    let r = unsafe { core::slice::from_raw_parts(words, len) };
    // SAFETY: the kernel passes a valid siginfo_t for SA_SIGINFO handlers; si_addr is
    // defined for SIGSEGV and SIGBUS, the only signals this handler is installed on.
    let addr = unsafe { (*info).si_addr() } as usize;
    // SAFETY: as above; si_code is set for every delivered signal.
    let code = unsafe { (*info).si_code };
    r[slot::SIGNO].store(signo as u32, Ordering::SeqCst);
    r[slot::SI_CODE].store(code as u32, Ordering::SeqCst);
    if !kernel_raised(code, addr) {
        // Sent, not raised by an access: never a fault, and no verdict word.
        r[slot::FAULTED].store(SENT_MAGIC, Ordering::SeqCst);
        // SAFETY: _exit is async-signal-safe and does not return.
        unsafe { libc::_exit(EXIT_SENT) }
    }

    let step = r[slot::STEP].load(Ordering::SeqCst);
    let verdict = if step == EXPECTED_STEP.load(Ordering::SeqCst) {
        ON_EXPECTED.load(Ordering::SeqCst)
    } else {
        ON_UNEXPECTED.load(Ordering::SeqCst)
    };
    let base = ARENA_BASE.load(Ordering::SeqCst);
    let (in_arena, off) = match addr.checked_sub(base) {
        Some(off) if base != 0 && off < (1usize << 32) => (1, off as u32),
        _ => (0, 0),
    };
    r[slot::ADDR_LO].store(addr as u32, Ordering::SeqCst);
    r[slot::ADDR_HI].store((addr as u64 >> 32) as u32, Ordering::SeqCst);
    r[slot::ARENA_OFF].store(off, Ordering::SeqCst);
    r[slot::IN_ARENA].store(in_arena, Ordering::SeqCst);
    r[slot::FAULTED].store(FAULTED_MAGIC, Ordering::SeqCst);
    r[slot::VERDICT].store(verdict, Ordering::SeqCst);
    // SAFETY: _exit is async-signal-safe and does not return.
    unsafe { libc::_exit(EXIT_FAULT) }
}
