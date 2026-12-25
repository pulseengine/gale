#![cfg_attr(not(test), no_std)]
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
extern crate alloc;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::{Cell, RefCell, UnsafeCell};
// A tiny allocator over a fixed arena: the canonical ABI needs a real one once buffers
// cross the seam. Bounded (ARENA bytes), counts toward the node's SRAM budget. It only
// moves forward, and starts again when nothing is allocated any more, which is after
// every outermost call: `line` frees its message. Without that, logging stopped for good after
// about ARENA bytes in total (gale#566).
const ARENA: usize = 1024;
struct Arena { heap: [u8; ARENA], off: usize, live: usize }
struct Bump(UnsafeCell<Arena>);
// SAFETY: this component starts no thread, and alloc and dealloc call nothing outside, so
// only an interrupt could get in between: wit/os forbids calls from one.
unsafe impl Sync for Bump {}
impl Bump {
    const fn new() -> Self { Bump(UnsafeCell::new(Arena { heap: [0; ARENA], off: 0, live: 0 })) }
}
unsafe impl GlobalAlloc for Bump {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let s = &mut *self.0.get();
        let base = s.heap.as_mut_ptr();
        // Aligned as an address: the arena itself has no alignment.
        let o = s.off + base.add(s.off).align_offset(l.align());
        if o > ARENA || l.size() > ARENA - o { return core::ptr::null_mut(); }
        s.off = o + l.size();
        s.live += 1;
        base.add(o)
    }
    unsafe fn dealloc(&self, _: *mut u8, _: Layout) {
        let s = &mut *self.0.get();
        s.live -= 1;
        if s.live == 0 { s.off = 0; }
    }
}
#[cfg(not(test))]
#[global_allocator] static A: Bump = Bump::new();

wit_bindgen::generate!({ world: "gust:os/log-provider@0.1.0", path: ["../../wit/hal", "../../wit/os"], generate_all });
use crate::gust::hal::mmio::{read32, write32};
use exports::gust::os::{log, log_words};

// The Verus-proven index arithmetic, included verbatim; the bytes are kept here.
#[allow(dead_code)]
#[path = "../../../plain/src/error.rs"]
mod error;
#[allow(dead_code)]
#[path = "../../../plain/src/ring_buf.rs"]
mod ring_buf;
use ring_buf::RingBuf;

const USART1_SR: u32 = 0x4001_3800; // bit 7 (TXE): the data register can take a byte
const USART1_DR: u32 = 0x4001_3804;
const TXE: u32 = 1 << 7;

const RING: usize = 256;

/// Text on its way to the serial port. Nothing here waits: a byte that finds the ring
/// full while the port is busy is dropped and counted.
struct Log { bytes: [u8; RING], ring: RingBuf }
impl Log {
    const fn new() -> Self {
        Log { bytes: [0; RING], ring: RingBuf { capacity: RING as u32, head: 0, tail: 0, size: 0 } }
    }
    /// Hand bytes to the port while it takes them; at most one ring per call.
    fn pump(&mut self) -> u32 {
        for _ in 0..RING {
            if self.ring.is_empty() || read32(USART1_SR) & TXE == 0 { break; }
            if let Ok(i) = self.ring.get() {
                write32(USART1_DR, u32::from(self.bytes[i as usize % RING]));
            }
        }
        self.ring.size_get()
    }
    /// Take what fits, return how many were taken. The first byte refused ends it, even if
    /// the port gets free meanwhile: no text with a hole in it.
    fn take(&mut self, text: &[u8]) -> u32 {
        let mut taken = 0;
        for &b in text {
            if self.ring.is_full() { self.pump(); }
            let Ok(i) = self.ring.put() else { break };
            self.bytes[i as usize % RING] = b;
            taken += 1;
        }
        self.pump();
        taken
    }
}

/// The log, and the count of lost bytes beside it. Reading and writing the port are calls to
/// the outside, and wasmtime 51.0.2 accepts a second call into the same instance while the
/// first one is waiting for the port. The `RefCell` refuses it: nothing taken, all counted.
struct Shared { log: RefCell<Log>, lost: Cell<u32> }
// SAFETY: this component starts no thread. A second call on the same one meets the `RefCell`;
// `lost` can stay outside it, because counting calls nothing outside. An interrupt could get
// in between: wit/os forbids calls from one.
unsafe impl Sync for Shared {}
static LOG: Shared = Shared { log: RefCell::new(Log::new()), lost: Cell::new(0) };
impl Shared {
    fn count_lost(&self, n: u32) { self.lost.set(self.lost.get().saturating_add(n)); }
    fn take(&self, text: &[u8]) -> u32 {
        let taken = self.log.try_borrow_mut().map_or(0, |mut l| l.take(text));
        self.count_lost(text.len() as u32 - taken);
        taken
    }
    fn pump(&self) -> u32 { self.log.try_borrow_mut().map_or(0, |mut l| l.pump()) }
}

struct L;
impl log::Guest for L {
    fn line(msg: alloc::vec::Vec<u8>) { LOG.take(&msg); }
}
impl log_words::Guest for L {
    fn write(len: u32, w0: u32, w1: u32, w2: u32, w3: u32) -> u32 {
        let mut text = [0u8; 16];
        for (to, w) in text.chunks_exact_mut(4).zip([w0, w1, w2, w3]) {
            to.copy_from_slice(&w.to_le_bytes());
        }
        match text.get(..len as usize) {
            Some(t) => LOG.take(t),
            None => { LOG.count_lost(16); 0 }
        }
    }
    fn pump() -> u32 { LOG.pump() }
    fn lost() -> u32 { LOG.lost.get() }
}
export!(L);

#[cfg(test)]
mod tests {
    #[test]
    fn the_count_of_lost_bytes_stops_at_its_largest() {
        let l = Shared { log: RefCell::new(Log::new()), lost: Cell::new(0) };
        l.count_lost(u32::MAX - 1);
        l.count_lost(16);
        assert_eq!(l.lost.get(), u32::MAX);
    }

    use super::*;

    /// One message in, one message freed, as `line` does it: 100 times 64 bytes.
    #[test]
    fn a_long_log_does_not_use_up_the_arena() {
        let (a, l) = (Bump::new(), Layout::from_size_align(64, 1).unwrap());
        for n in 0..100 {
            // SAFETY: a valid layout, and the block is freed with it.
            let p = unsafe { a.alloc(l) };
            assert!(!p.is_null(), "message {n}");
            unsafe { a.dealloc(p, l) };
        }
    }

    #[test]
    fn live_blocks_do_not_overlap_and_a_full_arena_refuses() {
        let a = Bump::new();
        let (one, eight) = (Layout::from_size_align(1, 1).unwrap(), Layout::from_size_align(512, 8).unwrap());
        // SAFETY: valid layouts; nothing is written.
        let (p, q, r) = unsafe { (a.alloc(one), a.alloc(eight), a.alloc(eight)) };
        assert!(!p.is_null() && q.addr() > p.addr() && q.addr().is_multiple_of(8));
        assert!(r.is_null(), "1 + 512 + 512 bytes do not fit");
        // One block is still in use: the arena must not start again under it.
        unsafe { a.dealloc(p, one) };
        assert!(unsafe { a.alloc(eight) }.is_null());
        unsafe { a.dealloc(q, eight) };
        assert_eq!(unsafe { a.alloc(one) }, p);
    }
}
