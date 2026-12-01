//! POSIX host layer for gust, library-OS mode (rework step 4,
//! docs/architecture/three-modes-two-axes.md, "Hosted is not simulated").
//!
//! What a hosted gust process needs from Linux or macOS underneath it:
//!
//! - [`arena`]: one page-aligned tenant arena. Tenant code addresses memory only
//!   as `base + u32`, and the mapping covers that whole range, so every tenant
//!   access lands inside memory this crate governs.
//! - [`protect`]: the verified switch's trusted seam, `mpu_write(rnr, rbar, rasr)`,
//!   implemented with `mprotect`. `gale::mpu_switch::RegionTable::switch_to_partition`
//!   runs unchanged; region bases are arena-relative offsets.
//! - [`fault`]: a SIGSEGV/SIGBUS handler that writes a verdict word to the REPORT
//!   page and calls `_exit`. Async-signal-safe code only.
//! - [`report`]: the shared REPORT page an observer reads after the process exits.
//! - [`time`]: the host's `CLOCK_MONOTONIC`, now and resolution, nothing else.
//!
//! Declared limits (README.md): fault containment only, page granularity, no
//! privilege separation, no timing claims.

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("gust-posix supports Linux and macOS only");

#[cfg(not(target_pointer_width = "64"))]
compile_error!("gust-posix needs a 64-bit address space: the arena reserves base + 2^32");

use core::fmt;

pub mod arena;
pub mod fault;
pub mod protect;
pub mod report;
pub mod time;

/// Everything this crate refuses, named.
#[derive(Debug)]
pub enum Error {
    /// A host call failed; `call` names it.
    Os { call: &'static str, errno: i32 },
    /// A region, window or offset is not a multiple of the host page size.
    NotPageAligned {
        what: &'static str,
        value: u64,
        page: u64,
    },
    /// A region reaches outside the arena's backed window.
    OutsideWindow { offset: u64, len: u64, window: u64 },
    /// A register write the host port cannot represent faithfully.
    Unrepresentable {
        what: &'static str,
        rnr: u32,
        value: u32,
    },
    /// `mpu_write` was called before an arena was bound.
    NotBound,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Os { call, errno } => write!(f, "{call} failed, errno {errno}"),
            Error::NotPageAligned { what, value, page } => {
                write!(f, "{what} {value:#x} is not a multiple of the host page size {page:#x}")
            }
            Error::OutsideWindow { offset, len, window } => write!(
                f,
                "region [{offset:#x}, +{len:#x}) reaches outside the arena window of {window:#x} bytes"
            ),
            Error::Unrepresentable { what, rnr, value } => {
                write!(f, "rnr {rnr:#x}: {what} ({value:#x}) has no faithful host mapping")
            }
            Error::NotBound => write!(f, "mpu_write called with no arena bound"),
        }
    }
}

impl std::error::Error for Error {}

/// The current `errno`, read right after a failed call.
pub(crate) fn os_error(call: &'static str) -> Error {
    Error::Os {
        call,
        errno: std::io::Error::last_os_error().raw_os_error().unwrap_or(0),
    }
}

/// The host page size: 4 KiB on x86-64 Linux, 16 KiB on Apple silicon, read at run time.
pub fn page_size() -> usize {
    // SAFETY: sysconf has no memory-safety preconditions.
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    assert!(
        p > 0 && (p as usize).is_power_of_two(),
        "sysconf(_SC_PAGESIZE) returned {p}"
    );
    p as usize
}
