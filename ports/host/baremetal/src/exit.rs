//! Ending a run: how a demonstrator or probe reports its verdict to whatever runs it.
//!
//! On bare metal the runner is an emulator or a debug probe, and the exit is an
//! ARM semihosting `SYS_EXIT` (reason `ApplicationExit` for success,
//! `RunTimeErrorUnknown` for failure), which qemu turns into its process exit code.
//! Until this module existed, 48 gust binaries called `cortex_m_semihosting::debug`
//! directly; they now call this seam, so a hosted port can end a run its own way.
//!
//! Without a semihosting host attached (plain silicon, no debugger) the BKPT this
//! issues traps, exactly as the direct call did.

/// The verdict a run ends with.
pub type Status = cortex_m_semihosting::debug::ExitStatus;
/// The run passed.
pub const SUCCESS: Status = cortex_m_semihosting::debug::EXIT_SUCCESS;
/// The run failed.
pub const FAILURE: Status = cortex_m_semihosting::debug::EXIT_FAILURE;

/// End the run with `status`. Returns if the host does not stop the target, as the
/// semihosting call does; callers that must not continue follow it with a loop.
#[inline]
pub fn exit(status: Status) {
    cortex_m_semihosting::debug::exit(status)
}
