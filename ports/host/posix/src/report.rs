//! The REPORT page: one shared page of `u32` words, written by the process under
//! test (its fault handler included) and read by an observer after it exits, the
//! way Renode's `sysbus ReadDoubleWord` reads the ARM image's REPORT words.
//!
//! The page is `MAP_SHARED`, so a forked child's writes are visible to the parent,
//! and a page mapped from a file is visible to whoever opened the file. Words are
//! accessed only as `AtomicU32`, which is lock-free and therefore usable from the
//! signal handler.

use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, Ordering};
use std::os::fd::RawFd;

use crate::{os_error, page_size, Error};

/// Word indices written by this crate. Words from [`slot::USER`] on are free for
/// the embedder (the two-tenant runner's step marker and load results, say).
pub mod slot {
    /// The verdict word the fault handler chose (see `fault::Policy`). Written last.
    pub const VERDICT: usize = 0;
    /// The embedder's step marker; the handler reads it to pick the verdict.
    pub const STEP: usize = 1;
    /// `FAULTED_MAGIC` once the handler ran.
    pub const FAULTED: usize = 2;
    /// The signal number the host delivered (SIGSEGV or SIGBUS, recorded, not assumed).
    pub const SIGNO: usize = 3;
    /// Faulting address (`si_addr`), low and high halves.
    pub const ADDR_LO: usize = 4;
    pub const ADDR_HI: usize = 5;
    /// Faulting address minus the arena base, valid when `IN_ARENA == 1`.
    pub const ARENA_OFF: usize = 6;
    /// 1 if `si_addr` fell inside the arena's first 2^32 bytes, else 0.
    pub const IN_ARENA: usize = 7;
    /// The `si_code` the host delivered with the signal, as a `u32`.
    pub const SI_CODE: usize = 8;
    /// First word the embedder may use.
    pub const USER: usize = 9;
}

/// Written to `slot::FAULTED` by the handler for a protection fault the kernel raised.
pub const FAULTED_MAGIC: u32 = 0xFA17_0001;
/// Written to `slot::FAULTED` when SIGSEGV or SIGBUS arrived but was SENT (by `kill`,
/// `raise`, `sigqueue`, ...), not raised by a faulting access. Never a fault, so the
/// handler writes no verdict word for it.
pub const SENT_MAGIC: u32 = 0xFA17_5E17;

/// A mapped, shared REPORT page.
pub struct Report {
    words: NonNull<AtomicU32>,
    len: usize,
}

impl Report {
    /// One anonymous shared page, zeroed. Survives `fork`: parent and child see the same words.
    pub fn new_shared() -> Result<Report, Error> {
        Self::map(-1, libc::MAP_SHARED | libc::MAP_ANON)
    }

    /// Map the first page of `fd` shared. The caller sized the file to at least one page.
    pub fn map_fd(fd: RawFd) -> Result<Report, Error> {
        Self::map(fd, libc::MAP_SHARED)
    }

    fn map(fd: RawFd, flags: libc::c_int) -> Result<Report, Error> {
        let len = page_size();
        // SAFETY: a fresh mapping at a kernel-chosen address; no existing memory is touched.
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                flags,
                fd,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(os_error("mmap(REPORT)"));
        }
        let words = NonNull::new(p.cast::<AtomicU32>()).ok_or(Error::Os {
            call: "mmap(REPORT)",
            errno: 0,
        })?;
        Ok(Report { words, len })
    }

    /// The page as atomic words.
    pub fn words(&self) -> &[AtomicU32] {
        // SAFETY: `words` is a live, page-aligned, read-write mapping of `len` bytes owned by
        // self; AtomicU32 has the size and alignment of u32 and any bit pattern is valid.
        unsafe { core::slice::from_raw_parts(self.words.as_ptr(), self.len / 4) }
    }

    pub fn read(&self, i: usize) -> u32 {
        self.words()[i].load(Ordering::SeqCst)
    }

    pub fn write(&self, i: usize, v: u32) {
        self.words()[i].store(v, Ordering::SeqCst)
    }

    /// Zero every word.
    pub fn clear(&self) {
        for w in self.words() {
            w.store(0, Ordering::SeqCst);
        }
    }

    /// The first `slot::USER` words, in slot order.
    pub fn header(&self) -> [u32; slot::USER] {
        core::array::from_fn(|i| self.read(i))
    }

    pub(crate) fn raw(&self) -> (*mut AtomicU32, usize) {
        (self.words.as_ptr(), self.len / 4)
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        crate::fault::forget_report(self.words.as_ptr());
        // SAFETY: unmapping exactly the mapping this value created; no reference into it outlives self.
        unsafe { libc::munmap(self.words.as_ptr().cast(), self.len) };
    }
}
