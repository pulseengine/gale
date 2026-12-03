//! Partition-table checker (gale#574, option `table-plus-provenance`).
//!
//! gale loads a partition table only if THIS checker accepts it. The
//! checker does not trust the generator that produced the table, and it
//! does not check a certificate: it recomputes every safety property from
//! the table itself, plus one containment check against the model export
//! the table claims to come from. [REQ-OS-PTCHECK-001]
//!
//! Scope: the ARMv7-M PMSA table shape only — `crate::mpu_switch`'s
//! `RegionTable` (`MAX_PARTITIONS` × `MAX_REGIONS` RBAR/RASR-shaped region
//! pairs). Region well-formedness and same-partition disjointness are NOT
//! re-derived here: P0 checks exactly `RegionTable::table_inv` (B1).
//!
//! # Inputs (all flat scalar arrays — no heap, no trait objects, no closures)
//!
//! 1. `RegionTable` — the region table itself.
//! 2. `ChannelSet`, `DeviceSet`, `Schedule` — per-partition channel
//!    endpoints (shared region + the single writer + the reader), device
//!    grants (MMIO windows), and the ARINC 653 CPU schedule.
//! 3. `ImageSet` — per-partition image metadata: load segments (address,
//!    size, writable, executable) and the stack.
//! 4. `ModelExport` + `Provenance` — the model export (format below) and
//!    the record mapping each table entry to a model element id.
//!
//! # Properties (checked in this order; the FIRST failure is the verdict)
//!
//! * P0 `table_inv` holds (reused from `mpu_switch`).
//! * P1 no memory is shared between partitions except inside a declared
//!   channel region, a region touching a channel lies wholly inside it and
//!   belongs to one of its two endpoints, only the declared writer may map
//!   it writable, and the writer does.
//! * P2 no device window is granted to two partitions, and no partition
//!   maps a region over another partition's device window.
//! * P3 the schedule: major frame > 0, every window non-empty, inside the
//!   frame, and no two windows overlap.
//! * P4 image placement: every load segment and the stack lie inside one
//!   enabled region of their own partition, with permissions that cover
//!   them (writable needs a writable region, executable an executable one).
//! * P5 containment: every enabled region, device window and schedule
//!   window lies inside the model grant its provenance entry cites, with
//!   permissions no wider; a missing (`ELEM_NONE`) or unknown citation
//!   rejects.
//!
//! P0–P4 are internal consistency. A generator that grants MORE than the
//! model allows still produces a consistent table; P5 is what catches it.
//! What nothing here catches is a model that is itself too generous (the
//! table and the containment check derive from the same model).
//!
//! # Model export format, version 1 (`FORMAT_VERSION`)
//!
//! A gale-defined, deliberately small format the model tool adapts to.
//! One flat list of at most `MAX_GRANTS` grants; grant `g < count` is:
//!
//! | field        | meaning                                                   |
//! |--------------|-----------------------------------------------------------|
//! | `elem_id[g]` | model element id, nonzero (`ELEM_NONE` = 0 is reserved), unique in the export |
//! | `kind[g]`    | `KIND_MEMORY`, `KIND_DEVICE` or `KIND_WINDOW`             |
//! | `part[g]`    | the partition the grant belongs to                        |
//! | `base[g]`    | start address, or start tick for `KIND_WINDOW`            |
//! | `size[g]`    | length in bytes, or in ticks for `KIND_WINDOW`            |
//! | `perm[g]`    | `PERM_R` / `PERM_W` / `PERM_X` bits (memory grants only)  |
//!
//! The provenance record cites one element id per enabled table slot, per
//! device window and per schedule window. A citation must name a grant of
//! the matching kind and partition.
//!
//! # Known limits (stated, not hidden)
//!
//! * XN = 0: `mpu_switch` emits every region EXECUTABLE. The checker uses
//!   the region's real effective permission, so a region's permission
//!   always includes `PERM_X`, and P5 rejects it against a model grant
//!   without `PERM_X`. A writable region is therefore W+X, and the model
//!   must say so to be accepted. Adding an XN bit to the region model is
//!   the named follow-on in `mpu_switch`.
//! * Permissions are compared on the PRIVILEGED axis (`writable`), the
//!   widest one. Today's tenants run privileged (gale#408).
//! * A segment or stack must lie inside ONE region; spanning two adjacent
//!   regions of the same partition is rejected (conservative).
//! * Channel regions are pairwise disjoint and have exactly two endpoints.
use crate::mpu_switch::{
    MAX_PARTITIONS, MAX_REGIONS, RegionTable, TABLE_SLOTS, UNPRIV_MAX, UNPRIV_RO,
};
use crate::mpu::MIN_REGION_SIZE;
/// Version of the model-export format this checker reads.
pub const FORMAT_VERSION: u32 = 1;
/// Maximum declared channel regions.
pub const MAX_CHANNELS: usize = 4;
/// Maximum device windows (MMIO grants).
pub const MAX_DEVICES: usize = 8;
/// Maximum schedule windows in one major frame.
pub const MAX_WINDOWS: usize = 8;
/// Maximum load segments per partition image.
pub const MAX_SEGMENTS: usize = 4;
/// Flat segment slots: `MAX_PARTITIONS * MAX_SEGMENTS`.
pub const IMAGE_SLOTS: usize = 16;
/// Maximum grants in one model export.
pub const MAX_GRANTS: usize = 48;
/// Reserved element id: "no citation".
pub const ELEM_NONE: u32 = 0;
/// Grant kind: a memory range.
pub const KIND_MEMORY: u32 = 1;
/// Grant kind: a device (MMIO) window.
pub const KIND_DEVICE: u32 = 2;
/// Grant kind: a schedule window (base = offset, size = length, in ticks).
pub const KIND_WINDOW: u32 = 3;
/// Permission bit: read.
pub const PERM_R: u32 = 1;
/// Permission bit: write.
pub const PERM_W: u32 = 2;
/// Permission bit: execute.
pub const PERM_X: u32 = 4;
/// Highest address-range end a range may reach (the same U-6 no-wrap
/// bound `mpu_switch::region_wf` uses).
pub const ADDR_END_MAX: u64 = 0xFFFF_FFFF;
/// The checker's verdict. `Accept`, or the FIRST property that failed, in
/// the fixed order P0, P1, P2, P3, P4, P5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Every property holds; the table may be loaded.
    Accept,
    /// P0: `table_inv` does not hold.
    RejectP0TableInv,
    /// P1: memory shared outside a channel, or a channel's single-writer
    /// rule broken.
    RejectP1SharedMemory,
    /// P2: a device window granted to two partitions.
    RejectP2DeviceShared,
    /// P3: the schedule is malformed or overlapping.
    RejectP3Schedule,
    /// P4: a load segment or stack not covered by its own partition.
    RejectP4ImagePlacement,
    /// P5: an entry not contained in the model grant it cites.
    RejectP5Containment,
}
/// Declared channel regions: shared memory with one writer and one reader.
pub struct ChannelSet {
    pub count: u32,
    pub base: [u32; MAX_CHANNELS],
    pub size: [u32; MAX_CHANNELS],
    pub writer: [u32; MAX_CHANNELS],
    pub reader: [u32; MAX_CHANNELS],
}
/// Device grants: MMIO window `d` is granted to partition `part[d]`.
pub struct DeviceSet {
    pub count: u32,
    pub base: [u32; MAX_DEVICES],
    pub size: [u32; MAX_DEVICES],
    pub part: [u32; MAX_DEVICES],
}
/// The ARINC 653 schedule: window `w` gives partition `part[w]` the ticks
/// `[offset[w], offset[w] + length[w])` of every major frame.
pub struct Schedule {
    pub major_frame: u32,
    pub count: u32,
    pub offset: [u32; MAX_WINDOWS],
    pub length: [u32; MAX_WINDOWS],
    pub part: [u32; MAX_WINDOWS],
}
/// Per-partition image metadata. Partition `p`'s segment `s` is stored at
/// flat index `p * MAX_SEGMENTS + s`. A partition with no segments and a
/// zero-size stack has no image and is not checked by P4.
pub struct ImageSet {
    pub seg_count: [u32; MAX_PARTITIONS],
    pub seg_addr: [u32; IMAGE_SLOTS],
    pub seg_size: [u32; IMAGE_SLOTS],
    pub seg_writable: [bool; IMAGE_SLOTS],
    pub seg_exec: [bool; IMAGE_SLOTS],
    pub stack_addr: [u32; MAX_PARTITIONS],
    pub stack_size: [u32; MAX_PARTITIONS],
}
/// The model export, format version `FORMAT_VERSION` (see module docs).
pub struct ModelExport {
    pub format_version: u32,
    pub count: u32,
    pub elem_id: [u32; MAX_GRANTS],
    pub kind: [u32; MAX_GRANTS],
    pub part: [u32; MAX_GRANTS],
    pub base: [u32; MAX_GRANTS],
    pub size: [u32; MAX_GRANTS],
    pub perm: [u32; MAX_GRANTS],
}
/// The provenance record: the model element id each table entry cites.
pub struct Provenance {
    /// Per region-table slot (only enabled slots are checked).
    pub region_elem: [u32; TABLE_SLOTS],
    /// Per device window.
    pub device_elem: [u32; MAX_DEVICES],
    /// Per schedule window.
    pub window_elem: [u32; MAX_WINDOWS],
}
/// Exec mirror of `overlaps_spec`.
pub fn overlaps(b1: u32, s1: u32, b2: u32, s2: u32) -> bool {
    !((b1 as u64) + (s1 as u64) <= (b2 as u64)
        || (b2 as u64) + (s2 as u64) <= (b1 as u64))
}
/// Exec mirror of `within_spec`.
pub fn within(b: u32, s: u32, ob: u32, os: u32) -> bool {
    ob <= b && (b as u64) + (s as u64) <= (ob as u64) + (os as u64)
}
/// Exec mirror of `range_wf_spec`.
pub fn range_wf(b: u32, s: u32) -> bool {
    s > 0 && (b as u64) + (s as u64) <= ADDR_END_MAX
}
/// Exec mirror of `region_perm_spec`.
pub fn region_perm(writable: bool) -> u32 {
    if writable { 7u32 } else { 5u32 }
}
/// P0: does `table_inv` (B1) hold? The same per-slot checks
/// `try_add_region_perm` applies, then pairwise same-partition
/// disjointness. Proven: acceptance implies `t.table_inv()`.
pub fn check_p0(t: &RegionTable) -> bool {
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        if t.enabled[i] {
            let b = t.base[i];
            let s = t.size[i];
            if !crate::mpu::is_power_of_two(s) {
                return false;
            }
            if s < MIN_REGION_SIZE {
                return false;
            }
            if b % s != 0 {
                return false;
            }
            if (b as u64) + (s as u64) > ADDR_END_MAX {
                return false;
            }
            if t.unpriv[i] >= UNPRIV_MAX {
                return false;
            }
            if t.unpriv[i] == UNPRIV_RO && !t.writable[i] {
                return false;
            }
        }
        i += 1;
    }
    let mut a: usize = 0;
    while a < TABLE_SLOTS {
        let mut b: usize = 0;
        while b < TABLE_SLOTS {
            if a != b && a / MAX_REGIONS == b / MAX_REGIONS && t.enabled[a]
                && t.enabled[b]
            {
                if overlaps(t.base[a], t.size[a], t.base[b], t.size[b]) {
                    return false;
                }
            }
            b += 1;
        }
        a += 1;
    }
    true
}
/// Does the writer of (well-formed) channel `c` map it writable?
fn writer_present(t: &RegionTable, ch: &ChannelSet, c: usize) -> bool {
    let w = ch.writer[c] as usize;
    let mut r: usize = 0;
    while r < MAX_REGIONS {
        let i = w * MAX_REGIONS + r;
        if t.enabled[i] && t.writable[i]
            && overlaps(t.base[i], t.size[i], ch.base[c], ch.size[c])
        {
            return true;
        }
        r += 1;
    }
    false
}
/// Is there a declared channel containing both region slots `i` and `j`?
fn common_channel(t: &RegionTable, ch: &ChannelSet, i: usize, j: usize) -> bool {
    let n = ch.count as usize;
    let mut c: usize = 0;
    while c < n {
        if within(t.base[i], t.size[i], ch.base[c], ch.size[c])
            && within(t.base[j], t.size[j], ch.base[c], ch.size[c])
        {
            return true;
        }
        c += 1;
    }
    false
}
/// P1: sharing only through declared channels; each channel writable by
/// exactly its declared writer. Proven: acceptance implies `p1_holds`.
pub fn check_p1(t: &RegionTable, ch: &ChannelSet) -> bool {
    if ch.count as usize > MAX_CHANNELS {
        return false;
    }
    let n = ch.count as usize;
    let mut c: usize = 0;
    while c < n {
        if !range_wf(ch.base[c], ch.size[c]) {
            return false;
        }
        if ch.writer[c] >= MAX_PARTITIONS as u32 || ch.reader[c] >= MAX_PARTITIONS as u32
        {
            return false;
        }
        if ch.writer[c] == ch.reader[c] {
            return false;
        }
        if !writer_present(t, ch, c) {
            return false;
        }
        c += 1;
    }
    let mut c1: usize = 0;
    while c1 < n {
        let mut c2: usize = 0;
        while c2 < n {
            if c1 != c2 && overlaps(ch.base[c1], ch.size[c1], ch.base[c2], ch.size[c2]) {
                return false;
            }
            c2 += 1;
        }
        c1 += 1;
    }
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        let mut k: usize = 0;
        while k < n {
            if t.enabled[i] && overlaps(t.base[i], t.size[i], ch.base[k], ch.size[k]) {
                if !within(t.base[i], t.size[i], ch.base[k], ch.size[k]) {
                    return false;
                }
                let p = (i / MAX_REGIONS) as u32;
                if p != ch.writer[k] && p != ch.reader[k] {
                    return false;
                }
                if t.writable[i] && p != ch.writer[k] {
                    return false;
                }
            }
            k += 1;
        }
        i += 1;
    }
    let mut a: usize = 0;
    while a < TABLE_SLOTS {
        let mut b: usize = 0;
        while b < TABLE_SLOTS {
            if t.enabled[a] && t.enabled[b] && a / MAX_REGIONS != b / MAX_REGIONS
                && overlaps(t.base[a], t.size[a], t.base[b], t.size[b])
            {
                if !common_channel(t, ch, a, b) {
                    return false;
                }
            }
            b += 1;
        }
        a += 1;
    }
    true
}
/// P2: device windows exclusive. Proven: acceptance implies `p2_holds`.
pub fn check_p2(t: &RegionTable, dev: &DeviceSet) -> bool {
    if dev.count as usize > MAX_DEVICES {
        return false;
    }
    let n = dev.count as usize;
    let mut d: usize = 0;
    while d < n {
        if !range_wf(dev.base[d], dev.size[d]) || dev.part[d] >= MAX_PARTITIONS as u32 {
            return false;
        }
        d += 1;
    }
    let mut d1: usize = 0;
    while d1 < n {
        let mut d2: usize = 0;
        while d2 < n {
            if dev.part[d1] != dev.part[d2]
                && overlaps(dev.base[d1], dev.size[d1], dev.base[d2], dev.size[d2])
            {
                return false;
            }
            d2 += 1;
        }
        d1 += 1;
    }
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        let mut k: usize = 0;
        while k < n {
            if t.enabled[i] && (i / MAX_REGIONS) as u32 != dev.part[k]
                && overlaps(t.base[i], t.size[i], dev.base[k], dev.size[k])
            {
                return false;
            }
            k += 1;
        }
        i += 1;
    }
    true
}
/// P3: schedule well-formed. Proven: acceptance implies `p3_holds`.
pub fn check_p3(s: &Schedule) -> bool {
    if s.major_frame == 0 {
        return false;
    }
    if s.count as usize > MAX_WINDOWS {
        return false;
    }
    let n = s.count as usize;
    let mut w: usize = 0;
    while w < n {
        if s.length[w] == 0 {
            return false;
        }
        if (s.offset[w] as u64) + (s.length[w] as u64) > (s.major_frame as u64) {
            return false;
        }
        if s.part[w] >= MAX_PARTITIONS as u32 {
            return false;
        }
        w += 1;
    }
    let mut w1: usize = 0;
    while w1 < n {
        let mut w2: usize = 0;
        while w2 < n {
            if w1 != w2
                && overlaps(s.offset[w1], s.length[w1], s.offset[w2], s.length[w2])
            {
                return false;
            }
            w2 += 1;
        }
        w1 += 1;
    }
    true
}
/// Is segment `s` of partition `p` placed in some region of `p`?
fn find_seg_region(t: &RegionTable, img: &ImageSet, p: usize, s: usize) -> bool {
    let k = p * MAX_SEGMENTS + s;
    let mut r: usize = 0;
    while r < MAX_REGIONS {
        let i = p * MAX_REGIONS + r;
        if t.enabled[i] && within(img.seg_addr[k], img.seg_size[k], t.base[i], t.size[i])
            && (!img.seg_writable[k] || t.writable[i])
        {
            return true;
        }
        r += 1;
    }
    false
}
/// Is partition `p`'s stack inside one of its writable regions?
fn find_stack_region(t: &RegionTable, img: &ImageSet, p: usize) -> bool {
    let mut r: usize = 0;
    while r < MAX_REGIONS {
        let i = p * MAX_REGIONS + r;
        if t.enabled[i] && t.writable[i]
            && within(img.stack_addr[p], img.stack_size[p], t.base[i], t.size[i])
        {
            return true;
        }
        r += 1;
    }
    false
}
/// P4: every image placed in its own partition. Proven: acceptance
/// implies `p4_holds`.
pub fn check_p4(t: &RegionTable, img: &ImageSet) -> bool {
    let mut p: usize = 0;
    while p < MAX_PARTITIONS {
        if img.seg_count[p] as usize > MAX_SEGMENTS {
            return false;
        }
        let n = img.seg_count[p] as usize;
        let mut s: usize = 0;
        while s < n {
            if img.seg_size[p * MAX_SEGMENTS + s] == 0 {
                return false;
            }
            if !find_seg_region(t, img, p, s) {
                return false;
            }
            s += 1;
        }
        if n > 0 || img.stack_size[p] > 0 {
            if img.stack_size[p] == 0 {
                return false;
            }
            if !find_stack_region(t, img, p) {
                return false;
            }
        }
        p += 1;
    }
    true
}
/// Index of the grant with element id `e`, or `MAX_GRANTS` if none.
/// Under `model_wf` ids are unique, so this is THE cited grant.
fn find_grant(m: &ModelExport, e: u32) -> usize {
    let n = m.count as usize;
    let mut g: usize = 0;
    while g < n {
        if m.elem_id[g] == e {
            return g;
        }
        g += 1;
    }
    MAX_GRANTS
}
/// Check the export's header and id table.
fn check_model_wf(m: &ModelExport) -> bool {
    if m.format_version != FORMAT_VERSION {
        return false;
    }
    if m.count as usize > MAX_GRANTS {
        return false;
    }
    let n = m.count as usize;
    let mut g: usize = 0;
    while g < n {
        if m.elem_id[g] == ELEM_NONE {
            return false;
        }
        g += 1;
    }
    let mut g1: usize = 0;
    while g1 < n {
        let mut g2: usize = 0;
        while g2 < n {
            if g1 != g2 && m.elem_id[g1] == m.elem_id[g2] {
                return false;
            }
            g2 += 1;
        }
        g1 += 1;
    }
    true
}
/// P5: every entry contained in the grant it cites, permissions no wider.
/// Proven: acceptance implies `p5_holds`.
pub fn check_p5(
    t: &RegionTable,
    dev: &DeviceSet,
    s: &Schedule,
    m: &ModelExport,
    pv: &Provenance,
) -> bool {
    if !check_model_wf(m) {
        return false;
    }
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        if t.enabled[i] {
            let e = pv.region_elem[i];
            if e == ELEM_NONE {
                return false;
            }
            let g = find_grant(m, e);
            if g == MAX_GRANTS {
                return false;
            }
            if m.kind[g] != KIND_MEMORY {
                return false;
            }
            if m.part[g] as usize != i / MAX_REGIONS {
                return false;
            }
            if !within(t.base[i], t.size[i], m.base[g], m.size[g]) {
                return false;
            }
            if region_perm(t.writable[i]) & !m.perm[g] != 0u32 {
                return false;
            }
        }
        i += 1;
    }
    if dev.count as usize > MAX_DEVICES {
        return false;
    }
    let nd = dev.count as usize;
    let mut d: usize = 0;
    while d < nd {
        let e = pv.device_elem[d];
        if e == ELEM_NONE {
            return false;
        }
        let g = find_grant(m, e);
        if g == MAX_GRANTS {
            return false;
        }
        if m.kind[g] != KIND_DEVICE || m.part[g] != dev.part[d] {
            return false;
        }
        if !within(dev.base[d], dev.size[d], m.base[g], m.size[g]) {
            return false;
        }
        d += 1;
    }
    if s.count as usize > MAX_WINDOWS {
        return false;
    }
    let nw = s.count as usize;
    let mut w: usize = 0;
    while w < nw {
        let e = pv.window_elem[w];
        if e == ELEM_NONE {
            return false;
        }
        let g = find_grant(m, e);
        if g == MAX_GRANTS {
            return false;
        }
        if m.kind[g] != KIND_WINDOW || m.part[g] != s.part[w] {
            return false;
        }
        if !within(s.offset[w], s.length[w], m.base[g], m.size[g]) {
            return false;
        }
        w += 1;
    }
    true
}
/// The partition-table checker: gale loads `t` only if this returns
/// `Accept`. Proven: every property before the reported one holds, so
/// `Accept` implies all six (P0–P5) and a rejection names the FIRST
/// failing property. Total: no `requires`, no panic on any input.
pub fn check_partition_table(
    t: &RegionTable,
    ch: &ChannelSet,
    dev: &DeviceSet,
    s: &Schedule,
    img: &ImageSet,
    m: &ModelExport,
    pv: &Provenance,
) -> Verdict {
    if !check_p0(t) {
        return Verdict::RejectP0TableInv;
    }
    if !check_p1(t, ch) {
        return Verdict::RejectP1SharedMemory;
    }
    if !check_p2(t, dev) {
        return Verdict::RejectP2DeviceShared;
    }
    if !check_p3(s) {
        return Verdict::RejectP3Schedule;
    }
    if !check_p4(t, img) {
        return Verdict::RejectP4ImagePlacement;
    }
    if !check_p5(t, dev, s, m, pv) {
        return Verdict::RejectP5Containment;
    }
    Verdict::Accept
}
/// Kani cross-check of the checker under a bounded model checker (CBMC, an
/// engine independent of the SMT proofs above), on the SAME shipped
/// post-strip code path. BOUNDED, not exhaustive: each harness makes only a
/// few table entries symbolic (one or two region slots, one or two
/// channels, devices or windows, one grant) and fixes the rest disabled or
/// empty. Within that bound every value is arbitrary. The properties are
/// re-stated independently in plain arithmetic (u64 range ends), not by
/// calling the spec functions, which `verus-strip` removes.
#[cfg(kani)]
mod pcheck_kani {
    use super::*;
    use crate::mpu::validate_region;
    use crate::mpu_switch::UNPRIV_SAME;
    fn empty_channels() -> ChannelSet {
        ChannelSet {
            count: 0,
            base: [0; MAX_CHANNELS],
            size: [0; MAX_CHANNELS],
            writer: [0; MAX_CHANNELS],
            reader: [0; MAX_CHANNELS],
        }
    }
    fn empty_devices() -> DeviceSet {
        DeviceSet {
            count: 0,
            base: [0; MAX_DEVICES],
            size: [0; MAX_DEVICES],
            part: [0; MAX_DEVICES],
        }
    }
    fn empty_schedule() -> Schedule {
        Schedule {
            major_frame: 1000,
            count: 0,
            offset: [0; MAX_WINDOWS],
            length: [0; MAX_WINDOWS],
            part: [0; MAX_WINDOWS],
        }
    }
    fn empty_images() -> ImageSet {
        ImageSet {
            seg_count: [0; MAX_PARTITIONS],
            seg_addr: [0; IMAGE_SLOTS],
            seg_size: [0; IMAGE_SLOTS],
            seg_writable: [false; IMAGE_SLOTS],
            seg_exec: [false; IMAGE_SLOTS],
            stack_addr: [0; MAX_PARTITIONS],
            stack_size: [0; MAX_PARTITIONS],
        }
    }
    fn empty_model() -> ModelExport {
        ModelExport {
            format_version: FORMAT_VERSION,
            count: 0,
            elem_id: [0; MAX_GRANTS],
            kind: [0; MAX_GRANTS],
            part: [0; MAX_GRANTS],
            base: [0; MAX_GRANTS],
            size: [0; MAX_GRANTS],
            perm: [0; MAX_GRANTS],
        }
    }
    fn empty_provenance() -> Provenance {
        Provenance {
            region_elem: [0; TABLE_SLOTS],
            device_elem: [0; MAX_DEVICES],
            window_elem: [0; MAX_WINDOWS],
        }
    }
    /// Put an arbitrary (possibly disabled, possibly malformed) region in
    /// table slot `i`.
    fn any_slot(t: &mut RegionTable, i: usize) {
        t.base[i] = kani::any();
        t.size[i] = kani::any();
        t.enabled[i] = kani::any();
        t.writable[i] = kani::any();
        t.unpriv[i] = UNPRIV_SAME;
    }
    fn end(b: u32, s: u32) -> u64 {
        b as u64 + s as u64
    }
    fn disjoint(b1: u32, s1: u32, b2: u32, s2: u32) -> bool {
        end(b1, s1) <= b2 as u64 || end(b2, s2) <= b1 as u64
    }
    fn inside(b: u32, s: u32, ob: u32, os: u32) -> bool {
        ob <= b && end(b, s) <= end(ob, os)
    }
    /// kp0 — P0: two arbitrary slots of partition 0. Accepted implies each
    /// enabled slot is a valid ARMv7-M region and the two are disjoint.
    #[kani::proof]
    #[kani::unwind(33)]
    fn pcheck_p0_accept_implies_table_inv() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        any_slot(&mut t, 1);
        kani::cover!(
            check_p0(& t) && t.enabled[0] && t.enabled[1],
            "p0: two enabled regions accepted"
        );
        if check_p0(&t) {
            for i in 0..2 {
                if t.enabled[i] {
                    assert!(validate_region(t.base[i], t.size[i]));
                }
            }
            if t.enabled[0] && t.enabled[1] {
                assert!(disjoint(t.base[0], t.size[0], t.base[1], t.size[1]));
            }
        }
    }
    /// kp1 — P1: one arbitrary slot in partition 0 (slot 0), one in
    /// partition 1 (slot 8), up to one arbitrary channel. Accepted implies:
    /// overlapping regions both lie inside the channel; a writable one
    /// belongs to the channel's writer; a declared channel has a writer
    /// mapping it writable.
    #[kani::proof]
    #[kani::unwind(33)]
    fn pcheck_p1_accept_implies_channel_only_sharing() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        any_slot(&mut t, MAX_REGIONS);
        let mut ch = empty_channels();
        ch.count = kani::any();
        kani::assume(ch.count <= 1);
        ch.base[0] = kani::any();
        ch.size[0] = kani::any();
        ch.writer[0] = kani::any();
        ch.reader[0] = kani::any();
        kani::cover!(
            check_p1(& t, & ch) && t.enabled[0] && t.enabled[MAX_REGIONS] && ! disjoint(t
            .base[0], t.size[0], t.base[MAX_REGIONS], t.size[MAX_REGIONS]),
            "p1: cross-partition sharing through a channel accepted"
        );
        if check_p1(&t, &ch) {
            let a = 0usize;
            let b = MAX_REGIONS;
            if t.enabled[a] && t.enabled[b]
                && !disjoint(t.base[a], t.size[a], t.base[b], t.size[b])
            {
                assert!(ch.count == 1);
                assert!(inside(t.base[a], t.size[a], ch.base[0], ch.size[0]));
                assert!(inside(t.base[b], t.size[b], ch.base[0], ch.size[0]));
            }
            if ch.count == 1 {
                assert!(ch.writer[0] != ch.reader[0]);
                for (slot, part) in [(a, 0u32), (b, 1u32)] {
                    if t.enabled[slot] && t.writable[slot]
                        && !disjoint(t.base[slot], t.size[slot], ch.base[0], ch.size[0])
                    {
                        assert!(ch.writer[0] == part);
                    }
                }
                let w = ch.writer[0] as usize * MAX_REGIONS;
                assert!(t.enabled[w] && t.writable[w]);
            }
        }
    }
    /// kp2 — P2: two arbitrary device windows and one arbitrary region of
    /// partition 0. Accepted implies windows of different partitions are
    /// disjoint, and the region does not touch another partition's window.
    #[kani::proof]
    #[kani::unwind(33)]
    fn pcheck_p2_accept_implies_devices_exclusive() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        let mut dev = empty_devices();
        dev.count = kani::any();
        kani::assume(dev.count <= 2);
        for d in 0..2 {
            dev.base[d] = kani::any();
            dev.size[d] = kani::any();
            dev.part[d] = kani::any();
        }
        kani::cover!(
            check_p2(& t, & dev) && dev.count == 2 && t.enabled[0],
            "p2: two devices and a region accepted"
        );
        if check_p2(&t, &dev) {
            if dev.count == 2 && dev.part[0] != dev.part[1] {
                assert!(disjoint(dev.base[0], dev.size[0], dev.base[1], dev.size[1]));
            }
            for d in 0..dev.count as usize {
                assert!(dev.part[d] < MAX_PARTITIONS as u32);
                if t.enabled[0] && dev.part[d] != 0 {
                    assert!(disjoint(t.base[0], t.size[0], dev.base[d], dev.size[d]));
                }
            }
        }
    }
    /// kp3 — P3: up to three arbitrary windows and an arbitrary frame.
    /// Accepted implies frame > 0, every window non-empty and inside the
    /// frame, and no two windows overlap.
    #[kani::proof]
    #[kani::unwind(9)]
    fn pcheck_p3_accept_implies_schedule_sound() {
        let mut s = empty_schedule();
        s.major_frame = kani::any();
        s.count = kani::any();
        kani::assume(s.count <= 3);
        for w in 0..3 {
            s.offset[w] = kani::any();
            s.length[w] = kani::any();
            s.part[w] = kani::any();
        }
        kani::cover!(check_p3(& s) && s.count == 3, "p3: three windows accepted");
        if check_p3(&s) {
            assert!(s.major_frame > 0);
            let n = s.count as usize;
            for w in 0..n {
                assert!(s.length[w] > 0);
                assert!(end(s.offset[w], s.length[w]) <= s.major_frame as u64);
                for v in 0..n {
                    if v != w {
                        assert!(
                            disjoint(s.offset[w], s.length[w], s.offset[v], s.length[v])
                        );
                    }
                }
            }
        }
    }
    /// kp4 — P4: partition 0 with one arbitrary segment, an arbitrary
    /// stack and two arbitrary regions. Accepted implies the segment lies
    /// in one region whose writability covers it, and the stack lies in
    /// one writable region.
    #[kani::proof]
    #[kani::unwind(33)]
    fn pcheck_p4_accept_implies_image_placed() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        any_slot(&mut t, 1);
        let mut img = empty_images();
        img.seg_count[0] = 1;
        img.seg_addr[0] = kani::any();
        img.seg_size[0] = kani::any();
        img.seg_writable[0] = kani::any();
        img.seg_exec[0] = kani::any();
        img.stack_addr[0] = kani::any();
        img.stack_size[0] = kani::any();
        kani::cover!(check_p4(& t, & img), "p4: a placed image accepted");
        if check_p4(&t, &img) {
            let mut seg_ok = false;
            let mut stack_ok = false;
            for i in 0..2 {
                if t.enabled[i]
                    && inside(img.seg_addr[0], img.seg_size[0], t.base[i], t.size[i])
                    && (!img.seg_writable[0] || t.writable[i])
                {
                    seg_ok = true;
                }
                if t.enabled[i] && t.writable[i]
                    && inside(img.stack_addr[0], img.stack_size[0], t.base[i], t.size[i])
                {
                    stack_ok = true;
                }
            }
            assert!(img.seg_size[0] > 0 && seg_ok);
            assert!(img.stack_size[0] > 0 && stack_ok);
        }
    }
    /// kp5 — P5: one arbitrary region of partition 0, one arbitrary grant,
    /// an arbitrary citation. Accepted implies the citation is nonzero and
    /// names that grant, which is a partition-0 memory grant containing the
    /// region with no narrower permission than the region's.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p5_accept_implies_contained() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        let mut m = empty_model();
        m.count = 1;
        m.elem_id[0] = kani::any();
        m.kind[0] = kani::any();
        m.part[0] = kani::any();
        m.base[0] = kani::any();
        m.size[0] = kani::any();
        m.perm[0] = kani::any();
        let mut pv = empty_provenance();
        pv.region_elem[0] = kani::any();
        kani::cover!(
            check_p5(& t, & empty_devices(), & empty_schedule(), & m, & pv) && t
            .enabled[0], "p5: an enabled region accepted"
        );
        if check_p5(&t, &empty_devices(), &empty_schedule(), &m, &pv) && t.enabled[0] {
            assert!(pv.region_elem[0] != ELEM_NONE);
            assert!(m.elem_id[0] == pv.region_elem[0]);
            assert!(m.kind[0] == KIND_MEMORY && m.part[0] == 0);
            assert!(inside(t.base[0], t.size[0], m.base[0], m.size[0]));
            assert!(m.perm[0] & PERM_R != 0 && m.perm[0] & PERM_X != 0);
            if t.writable[0] {
                assert!(m.perm[0] & PERM_W != 0);
            }
        }
    }
    /// kp5n — the containment NEGATIVE control: a fixed table that passes
    /// P0–P4 (asserted), against an arbitrary memory grant that does NOT
    /// contain it or grants less permission. P5 must reject every such
    /// grant: the consistency checks alone admit the table, P5 does not.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p5_wider_than_model_rejected() {
        let mut t = RegionTable::new();
        t.base[0] = 0x2000_0000;
        t.size[0] = 0x1000;
        t.enabled[0] = true;
        t.writable[0] = true;
        let mut img = empty_images();
        img.stack_addr[0] = 0x2000_0800;
        img.stack_size[0] = 0x800;
        let ch = empty_channels();
        let dev = empty_devices();
        let s = empty_schedule();
        assert!(check_p0(& t));
        assert!(check_p1(& t, & ch));
        assert!(check_p2(& t, & dev));
        assert!(check_p3(& s));
        assert!(check_p4(& t, & img));
        let mut m = empty_model();
        m.count = 1;
        m.elem_id[0] = 7;
        m.kind[0] = KIND_MEMORY;
        m.part[0] = 0;
        m.base[0] = kani::any();
        m.size[0] = kani::any();
        m.perm[0] = kani::any();
        let narrower = !inside(t.base[0], t.size[0], m.base[0], m.size[0])
            || m.perm[0] & (PERM_R | PERM_W | PERM_X) != (PERM_R | PERM_W | PERM_X);
        kani::assume(narrower);
        let mut pv = empty_provenance();
        pv.region_elem[0] = 7;
        assert!(! check_p5(& t, & dev, & s, & m, & pv));
        assert!(
            check_partition_table(& t, & ch, & dev, & s, & img, & m, & pv) ==
            Verdict::RejectP5Containment
        );
    }
}
