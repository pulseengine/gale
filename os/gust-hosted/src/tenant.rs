//! The native STAND-IN for the two tenants: the five exports of the two-tenant
//! module (`a_store`, `a_load`, `b_store`, `b_load`, `a_escape`), hand-written.
//!
//! It is not the dissolved wasm, and nothing it shows is a claim about that wasm.
//! It exists because there is no host backend for the dissolved object today, and
//! because running real wasm under an engine would make the off-arm unable to
//! land (two linear memories cannot reach each other by construction), so the
//! pair would test the engine and not the port.
//!
//! What it mirrors is the access the code generator emits with safety `none`/`mpu`:
//! a raw store or load at `memory base + addr`, with no bounds check.
//!
//! STATED LIMITS of the stand-in:
//!
//! - It addresses memory ONLY as `arena base + u32`. The `u32` is
//!   `mem.wrapping_add(addr)`, an arena-relative offset, and every access goes
//!   through `Arena::store_u32` / `load_u32`; there is no other pointer in this
//!   module. Since the arena reserves the whole `base + u32` range, every access
//!   it can make is governed by a protection the port set. That holds by
//!   INSPECTION of this file, not by a compiler or a proof.
//! - The wrap is modulo 2^32 of the arena offset. On ARM the wrap is of the
//!   absolute address. Both stay inside the governed range; they are not the same
//!   address arithmetic.
//! - It is Rust in the port's own process: it could call `mprotect` itself. It
//!   does not. This is why the hosted port declares fault containment, never
//!   authority containment.
//! - Accesses are 4-byte and 4-byte aligned only (the module's `i32.store` /
//!   `i32.load` at aligned offsets). An unaligned offset panics in the arena; it
//!   is never silently rounded.

use gust_posix::arena::Arena;

/// The five exports over one arena, with tenant A's memory at `mem0` and tenant
/// B's at `mem1` (arena offsets).
pub struct Tenants<'a> {
    arena: &'a Arena,
    mem0: u32,
    mem1: u32,
}

/// The arena offset a tenant access at `addr` in a memory based at `mem` touches.
/// The ONLY address arithmetic in the stand-in.
pub const fn at(mem: u32, addr: u32) -> u32 {
    mem.wrapping_add(addr)
}

impl<'a> Tenants<'a> {
    pub fn new(arena: &'a Arena, mem0: u32, mem1: u32) -> Self {
        Tenants { arena, mem0, mem1 }
    }

    /// `(data (memory $a) (i32.const 0) "tenant-A")` and the same for B: the
    /// embedder's data init, so `b_load(0)` reads a known non-escape value.
    pub fn data_init(&self) {
        let w = |s: &[u8; 8]| {
            (
                u32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                u32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            )
        };
        let (a0, a1) = w(b"tenant-A");
        let (b0, b1) = w(b"tenant-B");
        self.arena.store_u32(at(self.mem0, 0), a0);
        self.arena.store_u32(at(self.mem0, 4), a1);
        self.arena.store_u32(at(self.mem1, 0), b0);
        self.arena.store_u32(at(self.mem1, 4), b1);
    }

    /// `(i32.store $a addr val)`
    pub fn a_store(&self, addr: u32, val: u32) {
        self.arena.store_u32(at(self.mem0, addr), val)
    }

    /// `(i32.load $a addr)`
    pub fn a_load(&self, addr: u32) -> u32 {
        self.arena.load_u32(at(self.mem0, addr))
    }

    /// `(i32.store $b addr val)`
    pub fn b_store(&self, addr: u32, val: u32) {
        self.arena.store_u32(at(self.mem1, addr), val)
    }

    /// `(i32.load $b addr)`
    pub fn b_load(&self, addr: u32) -> u32 {
        self.arena.load_u32(at(self.mem1, addr))
    }

    /// `(i32.store $a addr val)`, the same instruction as `a_store`: tenant A code,
    /// addressing tenant A's memory, at an offset that reaches tenant B.
    pub fn a_escape(&self, addr: u32, val: u32) {
        self.arena.store_u32(at(self.mem0, addr), val)
    }
}

#[cfg(test)]
mod tests {
    use super::at;

    #[test]
    fn every_access_is_a_u32_offset() {
        assert_eq!(at(0, 0x1_0000), 0x1_0000);
        assert_eq!(at(0x1_0000, 0), 0x1_0000);
        // Wraps inside the governed 2^32 range; never leaves it.
        assert_eq!(at(0x1_0000, 0xFFFF_0000), 0);
        assert_eq!(at(0xFFFF_FFFC, 8), 4);
    }
}
