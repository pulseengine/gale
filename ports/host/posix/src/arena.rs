//! The tenant arena: one `mmap` reservation of `2^32 + 64 KiB` bytes, of which the
//! first `window` bytes are backed tenant memory and the rest stays `PROT_NONE`
//! for the life of the arena.
//!
//! Tenant code addresses memory only as `base + u32` (that is what dissolved wasm
//! does, and what the native stand-in does by construction). A 4-byte access at
//! any `u32` offset therefore lands inside this one mapping, so every tenant
//! access is governed by a page protection this crate set. The 64 KiB tail covers
//! the last access's straddle on any page size up to 64 KiB.
//!
//! Layout for the two-tenant milestone: `[mem0 64 KiB][mem1 64 KiB][PROT_NONE ...]`.
//! 64 KiB is a multiple of the 4 KiB (Linux x86-64) and 16 KiB (Apple silicon) page.
//!
//! A new arena's window is read-write: the "MPU disabled" state, the analogue of
//! ARMv7-M's default memory map. `protect` narrows it.

use core::ptr::NonNull;

use crate::{os_error, page_size, Error};

/// One tenant memory in the two-tenant layout.
pub const MEM_SIZE: u32 = 64 * 1024;
/// Arena offset of tenant A's memory.
pub const MEM0: u32 = 0;
/// Arena offset of tenant B's memory.
pub const MEM1: u32 = MEM_SIZE;
/// Backed window of the two-tenant layout.
pub const TWO_TENANT_WINDOW: usize = 2 * MEM_SIZE as usize;

/// The whole reservation: every `base + u32` plus a 4-byte straddle, page-rounded
/// for pages up to 64 KiB.
pub const RESERVATION: usize = (1usize << 32) + 64 * 1024;

pub struct Arena {
    base: NonNull<u8>,
    window: usize,
}

impl Arena {
    /// Reserve the arena and back its first `window` bytes read-write.
    /// `window` must be a nonzero multiple of the page size, at most 2^32.
    pub fn new(window: usize) -> Result<Arena, Error> {
        let page = page_size();
        if window == 0 || !window.is_multiple_of(page) || window > (1usize << 32) {
            return Err(Error::NotPageAligned {
                what: "arena window",
                value: window as u64,
                page: page as u64,
            });
        }
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
        // Linux: a PROT_NONE private mapping is not commit-charged, but say so explicitly so
        // that a later grant of the window does not count the whole reservation.
        #[cfg(target_os = "linux")]
        let flags = flags | libc::MAP_NORESERVE;
        // SAFETY: a fresh mapping at a kernel-chosen address; no existing memory is touched.
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                RESERVATION,
                libc::PROT_NONE,
                flags,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(os_error("mmap(arena reservation)"));
        }
        let base = NonNull::new(p.cast::<u8>()).ok_or(Error::Os {
            call: "mmap(arena reservation)",
            errno: 0,
        })?;
        // SAFETY: [p, p + window) lies inside the reservation just created and owned here.
        if unsafe { libc::mprotect(p, window, libc::PROT_READ | libc::PROT_WRITE) } != 0 {
            let e = os_error("mprotect(arena window)");
            // SAFETY: unmapping the reservation created above; nothing else refers to it.
            unsafe { libc::munmap(p, RESERVATION) };
            return Err(e);
        }
        Ok(Arena { base, window })
    }

    /// `[mem0 64 KiB][mem1 64 KiB]` followed by the `PROT_NONE` reservation.
    pub fn two_tenant() -> Result<Arena, Error> {
        Self::new(TWO_TENANT_WINDOW)
    }

    pub fn base(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    /// Backed bytes at the start of the arena.
    pub fn window(&self) -> usize {
        self.window
    }

    /// A tenant store: `*(base + off) = v`, no bounds check, exactly what the stand-in
    /// tenant does. It either lands or raises SIGSEGV/SIGBUS; with the fault handler
    /// installed, the process then reports and exits and this call never returns.
    /// `off` must be 4-byte aligned.
    pub fn store_u32(&self, off: u32, v: u32) {
        assert!(off.is_multiple_of(4), "unaligned tenant store at {off:#x}");
        // SAFETY: base + off + 4 <= base + RESERVATION, so the pointer is inside this arena's
        // own mapping and aligned. No Rust reference into the arena exists, so the write
        // aliases nothing. If the page is not writable the CPU faults instead of writing;
        // that fault is the behaviour under test, and the handler never returns into here.
        unsafe { core::ptr::write_volatile(self.base.as_ptr().add(off as usize).cast::<u32>(), v) }
    }

    /// A tenant load: `*(base + off)`. Same contract as [`Arena::store_u32`].
    pub fn load_u32(&self, off: u32) -> u32 {
        assert!(off.is_multiple_of(4), "unaligned tenant load at {off:#x}");
        // SAFETY: as in store_u32; any bit pattern is a valid u32.
        unsafe { core::ptr::read_volatile(self.base.as_ptr().add(off as usize).cast::<u32>()) }
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        crate::protect::unbind(self.base.as_ptr());
        crate::fault::forget_arena(self.base.as_ptr());
        // SAFETY: unmapping exactly the reservation this value created.
        unsafe { libc::munmap(self.base.as_ptr().cast(), RESERVATION) };
    }
}
