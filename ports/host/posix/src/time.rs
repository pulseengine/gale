//! The host's monotonic clock, now and resolution. Nothing else.
//!
//! A hosted reading is not evidence of device timing: no WCET, deadline, jitter or
//! switch-cost figure may be derived from it (README.md, declared limits).

use crate::{os_error, Error};

fn read(
    f: unsafe extern "C" fn(libc::clockid_t, *mut libc::timespec) -> libc::c_int,
    call: &'static str,
) -> Result<u64, Error> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec for the duration of the call.
    if unsafe { f(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return Err(os_error(call));
    }
    Ok(ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

/// `CLOCK_MONOTONIC` now, in nanoseconds from an unspecified origin.
pub fn now_ns() -> Result<u64, Error> {
    read(libc::clock_gettime, "clock_gettime(CLOCK_MONOTONIC)")
}

/// `CLOCK_MONOTONIC` resolution in nanoseconds, as the host reports it.
pub fn resolution_ns() -> Result<u64, Error> {
    read(libc::clock_getres, "clock_getres(CLOCK_MONOTONIC)")
}
