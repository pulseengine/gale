//! Region protection with `mprotect`, and the verified switch's trusted seam.
//!
//! Two entry points:
//!
//! - [`grant`] / [`revoke`]: set the protection of an arena range directly.
//! - `mpu_write(rnr, rbar, rasr)`: the seam `gale::mpu_switch` declares and calls from
//!   its verified `apply_program` loop. This crate keeps a shadow of the 8 region
//!   registers and commits them as `mprotect` calls on the MPU_CTRL write (and on
//!   every region write while the MPU is enabled, as ARMv7-M applies one), so
//!   `RegionTable::switch_to_partition` runs unchanged on the host. `rbar` is an
//!   arena-relative offset: `RegionTable.base` is a `u32`, host pointers are not.
//!
//! Mapping from the ARMv7-M register model to page protections:
//!
//! | MPU state | Host state |
//! |---|---|
//! | CTRL = 0 (disabled, default map) | whole window `PROT_READ | PROT_WRITE` |
//! | CTRL = ENABLE | window `PROT_NONE`, then each enabled region in slot order 0..8 (a higher slot wins an overlap, as on ARMv7-M) |
//! | region write while CTRL = ENABLE | applied at once: the window is recommitted from all 8 slots, as on ARMv7-M |
//! | region write while CTRL = 0 | held in the shadow until the next enable |
//! | region AP grants the unprivileged tenant RW (0b011) | `PROT_READ | PROT_WRITE` |
//! | region AP grants the unprivileged tenant RO (0b010, 0b110, 0b111) | `PROT_READ` |
//! | region AP denies the unprivileged tenant (0b000, 0b001, 0b101) | `PROT_NONE` |
//!
//! The host has no privilege level: the tenant's (unprivileged) half of AP is the one
//! applied, and the port itself is denied the same pages. XN is not applied: the arena
//! is never executable. TEX/C/B/S are memory attributes and are ignored.
//!
//! Refused loudly (process aborts with a message on stderr), never approximated: a
//! region whose base or size is not a page multiple, a region outside the backed
//! window, sub-region disable bits, a reserved AP encoding, a SIZE field below the
//! architectural minimum, any MPU_CTRL bit other than ENABLE, a region number >= 8,
//! and a write with no arena bound. A region the host cannot enforce exactly must
//! not quietly become a larger or smaller one.
//!
//! Contract items of the seam (`src/mpu_switch.rs`): barriers are met by `mprotect`
//! being a synchronous system call on the only thread; the region count is 8 by
//! construction (the shadow has exactly `REGIONS` slots and refuses any other `rnr`).
//!
//! The decode below is new trusted code with no proof yet; it is kept table-free so a
//! Kani harness can check it exhaustively later.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::arena::Arena;
use crate::{os_error, page_size, Error};

/// Region slots the verified switch programs (`gale::mpu_switch::MAX_REGIONS`).
pub const REGIONS: usize = 8;
/// `gale::mpu_switch::MPU_CTRL_ID`.
pub const MPU_CTRL_ID: u32 = 0xFFFF_FFFF;
/// `gale::mpu_switch::MPU_CTRL_ENABLE`.
pub const MPU_CTRL_ENABLE: u32 = 1;

/// What the tenant may do to a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    None,
    Read,
    ReadWrite,
}

impl Access {
    fn prot(self) -> libc::c_int {
        match self {
            Access::None => libc::PROT_NONE,
            Access::Read => libc::PROT_READ,
            Access::ReadWrite => libc::PROT_READ | libc::PROT_WRITE,
        }
    }
}

/// One enabled region, decoded from an RBAR/RASR pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// Arena-relative base.
    pub base: u32,
    /// Bytes, `2^(SIZE+1)`.
    pub size: u64,
    pub access: Access,
}

const RASR_ENABLE: u32 = 1;
const RASR_SRD_MASK: u32 = 0xFF << 8;

/// Decode one region register pair. `Ok(None)` for a disabled slot.
pub fn decode(rnr: u32, rbar: u32, rasr: u32) -> Result<Option<Region>, Error> {
    if rasr & RASR_ENABLE == 0 {
        return Ok(None);
    }
    let field = (rasr >> 1) & 0x1F;
    if field < 4 {
        return Err(Error::Unrepresentable {
            what: "RASR.SIZE below the 32-byte minimum",
            rnr,
            value: rasr,
        });
    }
    if rasr & RASR_SRD_MASK != 0 {
        return Err(Error::Unrepresentable {
            what: "RASR.SRD sub-region disable",
            rnr,
            value: rasr,
        });
    }
    let access = match (rasr >> 24) & 0b111 {
        0b000 | 0b001 | 0b101 => Access::None,
        0b010 | 0b110 | 0b111 => Access::Read,
        0b011 => Access::ReadWrite,
        _ => {
            return Err(Error::Unrepresentable {
                what: "RASR.AP reserved encoding 0b100",
                rnr,
                value: rasr,
            })
        }
    };
    let size = 1u64 << (field + 1);
    if u64::from(rbar) % size != 0 {
        return Err(Error::Unrepresentable {
            what: "RBAR not aligned to the region size",
            rnr,
            value: rbar,
        });
    }
    Ok(Some(Region {
        base: rbar,
        size,
        access,
    }))
}

/// Check a range is page-aligned and inside the backed window.
fn check(window: usize, off: u64, len: u64) -> Result<(), Error> {
    let page = page_size() as u64;
    if !off.is_multiple_of(page) {
        return Err(Error::NotPageAligned {
            what: "region base",
            value: off,
            page,
        });
    }
    if !len.is_multiple_of(page) {
        return Err(Error::NotPageAligned {
            what: "region size",
            value: len,
            page,
        });
    }
    if off.checked_add(len).is_none_or(|end| end > window as u64) {
        return Err(Error::OutsideWindow {
            offset: off,
            len,
            window: window as u64,
        });
    }
    Ok(())
}

fn mprotect_raw(base: usize, off: u64, len: u64, access: Access) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }
    // SAFETY: callers checked [off, off + len) lies inside the backed window of a live arena
    // mapping at `base`; changing its protection touches no Rust-visible memory.
    let rc = unsafe {
        libc::mprotect(
            (base + off as usize) as *mut libc::c_void,
            len as usize,
            access.prot(),
        )
    };
    if rc != 0 {
        return Err(os_error("mprotect"));
    }
    Ok(())
}

/// Give the tenant `access` to `[off, off + len)` of the arena.
pub fn grant(arena: &Arena, off: usize, len: usize, access: Access) -> Result<(), Error> {
    check(arena.window(), off as u64, len as u64)?;
    mprotect_raw(arena.base() as usize, off as u64, len as u64, access)
}

/// Take all access to `[off, off + len)` away.
pub fn revoke(arena: &Arena, off: usize, len: usize) -> Result<(), Error> {
    grant(arena, off, len, Access::None)
}

// ---------------------------------------------------------------------------
// The mpu_write seam
// ---------------------------------------------------------------------------

// One process, one thread (milestone 1): atomics only so that no `static mut` is needed.
static BOUND_BASE: AtomicUsize = AtomicUsize::new(0);
static BOUND_WINDOW: AtomicUsize = AtomicUsize::new(0);
static SHADOW_RBAR: [AtomicU32; REGIONS] = [const { AtomicU32::new(0) }; REGIONS];
static SHADOW_RASR: [AtomicU32; REGIONS] = [const { AtomicU32::new(0) }; REGIONS];
/// The shadow MPU_CTRL.ENABLE: set by a successful enable commit, cleared by a disable.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Make `arena` the memory `mpu_write` governs. The shadow registers are cleared.
pub fn bind(arena: &Arena) {
    for r in 0..REGIONS {
        SHADOW_RBAR[r].store(0, Ordering::SeqCst);
        SHADOW_RASR[r].store(0, Ordering::SeqCst);
    }
    ENABLED.store(false, Ordering::SeqCst);
    BOUND_WINDOW.store(arena.window(), Ordering::SeqCst);
    BOUND_BASE.store(arena.base() as usize, Ordering::SeqCst);
}

/// Called from `Arena::drop`: a dropped arena must not stay bound.
pub(crate) fn unbind(base: *mut u8) {
    let _ = BOUND_BASE.compare_exchange(base as usize, 0, Ordering::SeqCst, Ordering::SeqCst);
}

fn bound() -> Result<(usize, usize), Error> {
    match BOUND_BASE.load(Ordering::SeqCst) {
        0 => Err(Error::NotBound),
        b => Ok((b, BOUND_WINDOW.load(Ordering::SeqCst))),
    }
}

/// MPU_CTRL := 0: the whole window read-write (ARMv7-M's default map).
fn commit_disabled() -> Result<(), Error> {
    let (base, window) = bound()?;
    mprotect_raw(base, 0, window as u64, Access::ReadWrite)?;
    ENABLED.store(false, Ordering::SeqCst);
    Ok(())
}

/// MPU_CTRL := ENABLE: decode and check every slot first, touch nothing if any is
/// refused, then deny the window and apply the regions in slot order.
fn commit_enabled() -> Result<(), Error> {
    let (base, window) = bound()?;
    let mut regions: [Option<Region>; REGIONS] = [None; REGIONS];
    for (r, slot) in regions.iter_mut().enumerate() {
        let rbar = SHADOW_RBAR[r].load(Ordering::SeqCst);
        let rasr = SHADOW_RASR[r].load(Ordering::SeqCst);
        *slot = decode(r as u32, rbar, rasr)?;
        if let Some(reg) = slot {
            check(window, u64::from(reg.base), reg.size)?;
        }
    }
    mprotect_raw(base, 0, window as u64, Access::None)?;
    for reg in regions.iter().flatten() {
        mprotect_raw(base, u64::from(reg.base), reg.size, reg.access)?;
    }
    ENABLED.store(true, Ordering::SeqCst);
    Ok(())
}

/// The seam's logic, returning instead of aborting.
pub fn mpu_write_checked(rnr: u32, rbar: u32, rasr: u32) -> Result<(), Error> {
    if rnr == MPU_CTRL_ID {
        match rasr {
            0 => commit_disabled(),
            MPU_CTRL_ENABLE => commit_enabled(),
            _ => Err(Error::Unrepresentable {
                what: "MPU_CTRL bits other than ENABLE",
                rnr,
                value: rasr,
            }),
        }
    } else if (rnr as usize) < REGIONS {
        SHADOW_RBAR[rnr as usize].store(rbar, Ordering::SeqCst);
        SHADOW_RASR[rnr as usize].store(rasr, Ordering::SeqCst);
        // ARMv7-M: a region write while the MPU is enabled takes effect at once (after
        // the barrier the seam's contract asks for). The host does the same: it
        // recommits every region. Latching the write until the next CTRL write would
        // leave the host enforcing a map the registers no longer describe.
        if ENABLED.load(Ordering::SeqCst) {
            commit_enabled()
        } else {
            Ok(())
        }
    } else {
        Err(Error::Unrepresentable {
            what: "region number >= 8",
            rnr,
            value: rnr,
        })
    }
}

/// The verified core's trusted seam (`gale::mpu_switch`, `extern "C" fn mpu_write`).
/// A write the host cannot represent exactly aborts the process: the seam has no
/// error channel, and continuing would run tenants under a protection nobody chose.
#[unsafe(no_mangle)]
pub extern "C" fn mpu_write(rnr: u32, rbar: u32, rasr: u32) {
    if let Err(e) = mpu_write_checked(rnr, rbar, rasr) {
        refuse(&e);
    }
}

/// Fixed-buffer formatter: the refusal path must not allocate.
struct Buf {
    b: [u8; 320],
    n: usize,
}

impl core::fmt::Write for Buf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let take = s.len().min(self.b.len() - self.n);
        self.b[self.n..self.n + take].copy_from_slice(&s.as_bytes()[..take]);
        self.n += take;
        Ok(())
    }
}

fn refuse(e: &Error) -> ! {
    let mut buf = Buf { b: [0; 320], n: 0 };
    let _ = writeln!(buf, "gust-posix: mpu_write REFUSED: {e}");
    // SAFETY: writing an initialised stack buffer to fd 2, then aborting; neither call
    // has memory-safety preconditions beyond the buffer being valid for `n` bytes.
    unsafe {
        libc::write(2, buf.b.as_ptr().cast(), buf.n);
        libc::abort()
    }
}
