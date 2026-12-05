//! Partition-table checker (gale#574, option `table-plus-provenance`).
//!
//! gale loads a partition table only if THIS checker accepts it. The
//! checker does not trust the generator that produced the table, and it
//! does not check a certificate: it recomputes every safety property from
//! the table itself, plus a containment check against the model export the
//! table claims to come from. [REQ-OS-PTCHECK-001]
//!
//! Scope: the ARMv7-M PMSA table shape — `crate::mpu_switch`'s ABSTRACT
//! `RegionTable` (`MAX_PARTITIONS` × `MAX_REGIONS` slots of base, size,
//! enabled, privileged-writable and unprivileged-access code). The checker
//! does NOT read raw RBAR/RASR words, so it is blind to everything below
//! that abstraction: the RASR SIZE encoding, SRD (sub-region disable) bits,
//! TEX/C/B/S attributes and XN. Those are `table_inv`'s and `mpu_switch`'s
//! job (`program_partition` is proven to emit exactly the table, with SRD
//! and attributes zero). P0 reuses `RegionTable::table_inv` (B1) unchanged.
//!
//! # Inputs (all flat scalar arrays — no heap, no trait objects, no closures)
//!
//! 1. `RegionTable` — the region table itself.
//! 2. `ChannelSet`, `DeviceSet`, `Schedule` — channel endpoints (shared
//!    region, its single writer and its reader), device grants (MMIO
//!    windows), and the ARINC 653 CPU schedule.
//! 3. `ImageSet` — per-partition image metadata: load segments, the stack,
//!    and whether the partition runs UNPRIVILEGED (the axis its own code is
//!    checked on).
//! 4. `ModelExport` + `Provenance` — the model export (format below) and
//!    the record mapping each table entry and channel to a model element id.
//!
//! # Stages (checked in this order; the first non-`Ok` reason is returned)
//!
//! * M  the model export is well-formed: format version 2, count in
//!   bounds, nonzero major frame, element ids nonzero and unique.
//! * P0 `table_inv` holds (reused from `mpu_switch`).
//! * P1 no memory shared between partitions except inside a declared
//!   channel (writable only by its declared writer, who maps it writable)
//!   or as a COMMON mapping every sharing slot cites by the same
//!   `KIND_COMMON` grant; a writable common region must be
//!   unprivileged-inaccessible (kernel only).
//! * P2 device windows: no window in two partitions, no region over
//!   another partition's window, every window mapped by its own partition,
//!   and every region over a model `KIND_DEVICE` grant cites that grant and
//!   lies in a `DeviceSet` window of its own partition — so `DeviceSet` and
//!   the regions agree both ways and dropping a device from `DeviceSet`
//!   cannot make P2 vacuous.
//! * P3 the schedule: major frame > 0, every window non-empty, inside the
//!   frame, no two windows overlap.
//! * P4 image placement on the axis the partition runs on: every segment
//!   and the stack lie inside one enabled region of their own partition that
//!   grants that axis read (and write for writable segments and the stack,
//!   execute for executable segments); no segment and no stack overlaps a
//!   channel (code or private data must not live in memory another
//!   partition writes or reads).
//! * P5 containment: the table's major frame equals the model's; each
//!   partition's privilege (`ImageSet.unprivileged`) equals the model's
//!   `part_mode`, and a partition with any enabled region must have one
//!   (a table cannot declare a tenant privileged — and so able to reprogram
//!   the MPU through the PPB — unless the model does); every
//!   enabled region, device window, schedule window and channel lies inside
//!   the model grant its provenance entry cites, of a matching kind and
//!   partition (channels: writer and reader), with permissions no wider on
//!   BOTH axes; a missing or unknown citation rejects.
//!
//! What is proven (Verus): every stage before the returned reason holds,
//! so `Reason::Ok` implies all seven. That the returned reason's own
//! property is in fact violated is exercised by tests and Kani, NOT
//! proven. A model that is itself too generous passes (the table and the
//! containment check derive from the same model).
//!
//! # Model export format, version 3 (`FORMAT_VERSION`)
//!
//! A gale-defined, deliberately small format the model tool adapts to. A
//! header — `major_frame` (ticks) and `part_mode[p]` per partition
//! (`MODE_NONE` = the model has no such partition, `MODE_PRIVILEGED`,
//! `MODE_UNPRIVILEGED`) — then at most `MAX_GRANTS` grants; grant
//! `g < count` is:
//!
//! | field        | meaning                                                   |
//! |--------------|-----------------------------------------------------------|
//! | `elem_id[g]` | model element id, nonzero (`ELEM_NONE` = 0 is reserved), unique |
//! | `kind[g]`    | `KIND_MEMORY`, `KIND_DEVICE`, `KIND_WINDOW`, `KIND_CHANNEL` or `KIND_COMMON` |
//! | `part[g]`    | owning partition; the WRITER for a channel; ignored for common |
//! | `peer[g]`    | the READER for a channel; otherwise ignored                |
//! | `base[g]`    | start address, or start tick for `KIND_WINDOW`            |
//! | `size[g]`    | length in bytes, or in ticks for `KIND_WINDOW`            |
//! | `perm[g]`    | privileged `PERM_R`/`PERM_W`/`PERM_X` bits allowed        |
//! | `uperm[g]`   | unprivileged `PERM_R`/`PERM_W`/`PERM_X` bits allowed      |
//!
//! Versions 1 (no `uperm`, no `major_frame`, no channel or common kinds)
//! and 2 (no `part_mode`) are rejected, not migrated: neither can state
//! what privilege the model grants, and guessing it would be the generator
//! trusting itself.
//!
//! # Known limits (stated, not hidden)
//!
//! * XN = 0: `mpu_switch` emits every region EXECUTABLE wherever it is
//!   readable, so a region's effective permission includes `PERM_X` on every
//!   axis that can read it, and P5 rejects it against a grant without X.
//! * A segment or stack must lie inside ONE region (conservative).
//! * Channels are pairwise disjoint and have exactly two endpoints.
//! * A privileged partition can reach a writable common region; that is the
//!   declared fault-containment posture for privileged tenants (gale#408).
use crate::mpu_switch::{
    MAX_PARTITIONS, MAX_REGIONS, RegionTable, TABLE_SLOTS, UNPRIV_MAX, UNPRIV_NONE,
    UNPRIV_RO, UNPRIV_SAME,
};
use crate::mpu::MIN_REGION_SIZE;
/// Version of the model-export format this checker reads.
pub const FORMAT_VERSION: u32 = 3;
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
/// Grant kind: a partition's memory range.
pub const KIND_MEMORY: u32 = 1;
/// Grant kind: a partition's device (MMIO) window.
pub const KIND_DEVICE: u32 = 2;
/// Grant kind: a schedule window (base = offset, size = length, in ticks).
pub const KIND_WINDOW: u32 = 3;
/// Grant kind: a channel region (`part` = writer, `peer` = reader).
pub const KIND_CHANNEL: u32 = 4;
/// Grant kind: a common (kernel) mapping any partition may carry.
pub const KIND_COMMON: u32 = 5;
/// `part_mode`: the model has no such partition.
pub const MODE_NONE: u32 = 0;
/// `part_mode`: the partition's code runs privileged.
pub const MODE_PRIVILEGED: u32 = 1;
/// `part_mode`: the partition's code runs unprivileged.
pub const MODE_UNPRIVILEGED: u32 = 2;
/// Permission bit: read.
pub const PERM_R: u32 = 1;
/// Permission bit: write.
pub const PERM_W: u32 = 2;
/// Permission bit: execute.
pub const PERM_X: u32 = 4;
/// Highest address-range end a range may reach (the same U-6 no-wrap
/// bound `mpu_switch::region_wf` uses).
pub const ADDR_END_MAX: u64 = 0xFFFF_FFFF;
/// The checker's result: `Ok`, or the reason given by the first stage
/// that rejected. Each reason belongs to exactly one stage (`stage`).
/// Proven: every earlier stage holds. Not proven: that this reason's own
/// property is violated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Every stage passed; the table may be loaded.
    Ok,
    /// The export's format version is not `FORMAT_VERSION`.
    ModelVersion,
    /// More grants than `MAX_GRANTS`.
    ModelCount,
    /// The model's major frame is zero.
    ModelFrameZero,
    /// A grant carries the reserved id `ELEM_NONE`.
    ModelElemNone,
    /// Two grants carry the same element id.
    ModelDuplicateId,
    /// A `part_mode` is not one of the three defined codes.
    ModelPartitionMode,
    /// An enabled region is malformed (size, alignment, wrap, permission code).
    P0RegionMalformed,
    /// Two enabled regions of one partition overlap.
    P0RegionOverlap,
    /// More channels than `MAX_CHANNELS`.
    P1ChannelCount,
    /// A channel range is empty or wraps.
    P1ChannelRange,
    /// A channel endpoint is not a partition.
    P1ChannelPartition,
    /// A channel's writer is its reader.
    P1ChannelWriterIsReader,
    /// The writer does not map its channel writable.
    P1NoWriterMapping,
    /// Two channels overlap.
    P1ChannelOverlap,
    /// A region touches a channel but is not inside it.
    P1RegionStraddlesChannel,
    /// A partition that is not an endpoint maps a channel.
    P1NonEndpointOnChannel,
    /// A non-writer maps a channel writable.
    P1ReaderWritable,
    /// A writable common region is reachable unprivileged.
    P1CommonWritableUnprivileged,
    /// Two partitions share memory outside a channel and a common grant.
    P1SharedOutsideChannel,
    /// More device windows than `MAX_DEVICES`.
    P2DeviceCount,
    /// A device window is empty or wraps.
    P2DeviceRange,
    /// A device window's partition is not a partition.
    P2DevicePartition,
    /// One device window granted to two partitions.
    P2DeviceShared,
    /// A region overlaps another partition's device window.
    P2RegionOverOtherDevice,
    /// A device window no region of its own partition maps.
    P2DeviceUnmapped,
    /// A region over a model device grant does not cite that grant.
    P2RegionDeviceNotCited,
    /// A region over a model device grant has no `DeviceSet` window.
    P2DeviceNotInDeviceSet,
    /// The table's major frame is zero.
    P3FrameZero,
    /// More windows than `MAX_WINDOWS`.
    P3WindowCount,
    /// A window has zero length.
    P3WindowEmpty,
    /// A window ends past the major frame.
    P3WindowPastFrame,
    /// A window's partition is not a partition.
    P3WindowPartition,
    /// Two windows overlap.
    P3WindowOverlap,
    /// More segments than `MAX_SEGMENTS`.
    P4SegCount,
    /// A segment has zero size.
    P4SegEmpty,
    /// A segment is not inside one region granting what it needs.
    P4SegUnplaced,
    /// A partition with an image has no stack.
    P4StackMissing,
    /// The stack is not inside one region writable on the partition's axis.
    P4StackUnplaced,
    /// A load segment overlaps a channel.
    P4SegInChannel,
    /// The stack overlaps a channel.
    P4StackInChannel,
    /// The table's major frame differs from the model's.
    P5FrameMismatch,
    /// A partition with regions has no privilege mode in the model.
    P5PartitionModeMissing,
    /// A partition's privilege differs from the model's.
    P5PrivilegeMismatch,
    /// An entry cites `ELEM_NONE`.
    P5Uncited,
    /// An entry cites an id the model does not have.
    P5UnknownCitation,
    /// An entry cites a grant of the wrong kind.
    P5KindMismatch,
    /// An entry cites a grant of another partition.
    P5PartitionMismatch,
    /// An entry is not inside the grant it cites.
    P5RangeNotContained,
    /// A region's privileged permission is wider than its grant's.
    P5PermWider,
    /// A region's unprivileged permission is wider than its grant's.
    P5UnprivPermWider,
    /// A channel cites no model channel element (missing or unknown id).
    P5ChannelUndeclared,
    /// A channel's writer or reader differs from its model element's.
    P5ChannelEndpoints,
}
/// Exec mirror of `stage`.
pub fn stage_of(r: Reason) -> u32 {
    match r {
        Reason::Ok => 7,
        Reason::ModelVersion
        | Reason::ModelCount
        | Reason::ModelFrameZero
        | Reason::ModelElemNone
        | Reason::ModelDuplicateId
        | Reason::ModelPartitionMode => 0,
        Reason::P0RegionMalformed | Reason::P0RegionOverlap => 1,
        Reason::P1ChannelCount
        | Reason::P1ChannelRange
        | Reason::P1ChannelPartition
        | Reason::P1ChannelWriterIsReader
        | Reason::P1NoWriterMapping
        | Reason::P1ChannelOverlap
        | Reason::P1RegionStraddlesChannel
        | Reason::P1NonEndpointOnChannel
        | Reason::P1ReaderWritable
        | Reason::P1CommonWritableUnprivileged
        | Reason::P1SharedOutsideChannel => 2,
        Reason::P2DeviceCount
        | Reason::P2DeviceRange
        | Reason::P2DevicePartition
        | Reason::P2DeviceShared
        | Reason::P2RegionOverOtherDevice
        | Reason::P2DeviceUnmapped
        | Reason::P2RegionDeviceNotCited
        | Reason::P2DeviceNotInDeviceSet => 3,
        Reason::P3FrameZero
        | Reason::P3WindowCount
        | Reason::P3WindowEmpty
        | Reason::P3WindowPastFrame
        | Reason::P3WindowPartition
        | Reason::P3WindowOverlap => 4,
        Reason::P4SegCount
        | Reason::P4SegEmpty
        | Reason::P4SegUnplaced
        | Reason::P4StackMissing
        | Reason::P4StackUnplaced
        | Reason::P4StackInChannel
        | Reason::P4SegInChannel => 5,
        Reason::P5FrameMismatch
        | Reason::P5PartitionModeMissing
        | Reason::P5PrivilegeMismatch
        | Reason::P5Uncited
        | Reason::P5UnknownCitation
        | Reason::P5KindMismatch
        | Reason::P5PartitionMismatch
        | Reason::P5RangeNotContained
        | Reason::P5PermWider
        | Reason::P5UnprivPermWider
        | Reason::P5ChannelUndeclared
        | Reason::P5ChannelEndpoints => 6,
    }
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
    /// Does partition `p`'s code run unprivileged? Its segments and stack
    /// are then checked against the regions' UNPRIVILEGED access.
    pub unprivileged: [bool; MAX_PARTITIONS],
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
    pub major_frame: u32,
    /// Per partition: `MODE_NONE`, `MODE_PRIVILEGED` or `MODE_UNPRIVILEGED`.
    pub part_mode: [u32; MAX_PARTITIONS],
    pub count: u32,
    pub elem_id: [u32; MAX_GRANTS],
    pub kind: [u32; MAX_GRANTS],
    pub part: [u32; MAX_GRANTS],
    pub peer: [u32; MAX_GRANTS],
    pub base: [u32; MAX_GRANTS],
    pub size: [u32; MAX_GRANTS],
    pub perm: [u32; MAX_GRANTS],
    pub uperm: [u32; MAX_GRANTS],
}
/// The provenance record: the model element id each entry cites.
pub struct Provenance {
    /// Per region-table slot (only enabled slots are checked).
    pub region_elem: [u32; TABLE_SLOTS],
    /// Per device window.
    pub device_elem: [u32; MAX_DEVICES],
    /// Per schedule window.
    pub window_elem: [u32; MAX_WINDOWS],
    /// Per channel.
    pub channel_elem: [u32; MAX_CHANNELS],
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
/// Exec mirror of `region_uperm_spec`.
pub fn region_uperm(writable: bool, unpriv: u32) -> u32 {
    if unpriv == UNPRIV_SAME {
        region_perm(writable)
    } else if unpriv == UNPRIV_RO {
        5u32
    } else {
        0u32
    }
}
fn acc_r(t: &RegionTable, i: usize, u: bool) -> bool {
    !u || t.unpriv[i] == UNPRIV_SAME || t.unpriv[i] == UNPRIV_RO
}
fn acc_w(t: &RegionTable, i: usize, u: bool) -> bool {
    if u { t.unpriv[i] == UNPRIV_SAME && t.writable[i] } else { t.writable[i] }
}
fn grant_n(m: &ModelExport) -> usize {
    if (m.count as usize) <= MAX_GRANTS { m.count as usize } else { MAX_GRANTS }
}
fn channel_n(ch: &ChannelSet) -> usize {
    if (ch.count as usize) <= MAX_CHANNELS { ch.count as usize } else { MAX_CHANNELS }
}
fn device_n(dev: &DeviceSet) -> usize {
    if (dev.count as usize) <= MAX_DEVICES { dev.count as usize } else { MAX_DEVICES }
}
fn window_n(s: &Schedule) -> usize {
    if (s.count as usize) <= MAX_WINDOWS { s.count as usize } else { MAX_WINDOWS }
}
/// Index of the first grant with element id `e`, or `MAX_GRANTS`.
fn find_grant(m: &ModelExport, e: u32) -> usize {
    let n = grant_n(m);
    let mut g: usize = 0;
    while g < n {
        if m.elem_id[g] == e {
            return g;
        }
        g += 1;
    }
    MAX_GRANTS
}
/// Stage M. Proven: `Ok` implies `model_wf`.
pub fn check_model(m: &ModelExport) -> Reason {
    if m.format_version != FORMAT_VERSION {
        return Reason::ModelVersion;
    }
    if m.count as usize > MAX_GRANTS {
        return Reason::ModelCount;
    }
    if m.major_frame == 0 {
        return Reason::ModelFrameZero;
    }
    let mut q: usize = 0;
    while q < MAX_PARTITIONS {
        if m.part_mode[q] > MODE_UNPRIVILEGED {
            return Reason::ModelPartitionMode;
        }
        q += 1;
    }
    let n = m.count as usize;
    let mut g: usize = 0;
    while g < n {
        if m.elem_id[g] == ELEM_NONE {
            return Reason::ModelElemNone;
        }
        g += 1;
    }
    let mut g1: usize = 0;
    while g1 < n {
        let mut g2: usize = 0;
        while g2 < n {
            if g1 != g2 && m.elem_id[g1] == m.elem_id[g2] {
                return Reason::ModelDuplicateId;
            }
            g2 += 1;
        }
        g1 += 1;
    }
    Reason::Ok
}
/// Stage P0: does `table_inv` (B1) hold? The same per-slot checks
/// `try_add_region_perm` applies, then pairwise same-partition
/// disjointness. Proven: `Ok` implies `t.table_inv()`.
pub fn check_p0(t: &RegionTable) -> Reason {
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        if t.enabled[i] {
            let b = t.base[i];
            let s = t.size[i];
            if !crate::mpu::is_power_of_two(s) || s < MIN_REGION_SIZE || b % s != 0
                || (b as u64) + (s as u64) > ADDR_END_MAX || t.unpriv[i] >= UNPRIV_MAX
                || (t.unpriv[i] == UNPRIV_RO && !t.writable[i])
            {
                return Reason::P0RegionMalformed;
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
                    return Reason::P0RegionOverlap;
                }
            }
            b += 1;
        }
        a += 1;
    }
    Reason::Ok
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
/// Do region slots `i` and `j` cite the same common grant?
fn same_common(m: &ModelExport, pv: &Provenance, i: usize, j: usize) -> bool {
    let e = pv.region_elem[i];
    if e == ELEM_NONE || e != pv.region_elem[j] {
        return false;
    }
    let n = grant_n(m);
    let mut g: usize = 0;
    while g < n {
        if m.elem_id[g] == e && m.kind[g] == KIND_COMMON {
            return true;
        }
        g += 1;
    }
    false
}
/// Stage P1. Proven: `Ok` implies `p1_holds`.
pub fn check_p1(
    t: &RegionTable,
    ch: &ChannelSet,
    m: &ModelExport,
    pv: &Provenance,
) -> Reason {
    if ch.count as usize > MAX_CHANNELS {
        return Reason::P1ChannelCount;
    }
    let n = ch.count as usize;
    let mut c: usize = 0;
    while c < n {
        if !range_wf(ch.base[c], ch.size[c]) {
            return Reason::P1ChannelRange;
        }
        if ch.writer[c] >= MAX_PARTITIONS as u32 || ch.reader[c] >= MAX_PARTITIONS as u32
        {
            return Reason::P1ChannelPartition;
        }
        if ch.writer[c] == ch.reader[c] {
            return Reason::P1ChannelWriterIsReader;
        }
        if !writer_present(t, ch, c) {
            return Reason::P1NoWriterMapping;
        }
        c += 1;
    }
    let mut c1: usize = 0;
    while c1 < n {
        let mut c2: usize = 0;
        while c2 < n {
            if c1 != c2 && overlaps(ch.base[c1], ch.size[c1], ch.base[c2], ch.size[c2]) {
                return Reason::P1ChannelOverlap;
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
                    return Reason::P1RegionStraddlesChannel;
                }
                let p = i / MAX_REGIONS;
                if p != ch.writer[k] as usize && p != ch.reader[k] as usize {
                    return Reason::P1NonEndpointOnChannel;
                }
                if t.writable[i] && p != ch.writer[k] as usize {
                    return Reason::P1ReaderWritable;
                }
            }
            k += 1;
        }
        i += 1;
    }
    let gn = grant_n(m);
    let mut i2: usize = 0;
    while i2 < TABLE_SLOTS {
        let mut g: usize = 0;
        while g < gn {
            if t.enabled[i2] && t.writable[i2] && m.elem_id[g] == pv.region_elem[i2]
                && m.kind[g] == KIND_COMMON && t.unpriv[i2] != UNPRIV_NONE
            {
                return Reason::P1CommonWritableUnprivileged;
            }
            g += 1;
        }
        i2 += 1;
    }
    let mut a: usize = 0;
    while a < TABLE_SLOTS {
        let mut b: usize = 0;
        while b < TABLE_SLOTS {
            if t.enabled[a] && t.enabled[b] && a / MAX_REGIONS != b / MAX_REGIONS
                && overlaps(t.base[a], t.size[a], t.base[b], t.size[b])
            {
                if !common_channel(t, ch, a, b) && !same_common(m, pv, a, b) {
                    return Reason::P1SharedOutsideChannel;
                }
            }
            b += 1;
        }
        a += 1;
    }
    Reason::Ok
}
fn find_device_mapping(t: &RegionTable, dev: &DeviceSet, d: usize) -> bool {
    let p = dev.part[d] as usize;
    let mut r: usize = 0;
    while r < MAX_REGIONS {
        let i = p * MAX_REGIONS + r;
        if t.enabled[i] && within(dev.base[d], dev.size[d], t.base[i], t.size[i]) {
            return true;
        }
        r += 1;
    }
    false
}
fn find_device_for_region(t: &RegionTable, dev: &DeviceSet, i: usize) -> bool {
    let n = dev.count as usize;
    let mut d: usize = 0;
    while d < n {
        if dev.part[d] as usize == i / MAX_REGIONS
            && within(t.base[i], t.size[i], dev.base[d], dev.size[d])
        {
            return true;
        }
        d += 1;
    }
    false
}
/// Stage P2. Proven: `Ok` implies `p2_holds`.
pub fn check_p2(
    t: &RegionTable,
    dev: &DeviceSet,
    m: &ModelExport,
    pv: &Provenance,
) -> Reason {
    if dev.count as usize > MAX_DEVICES {
        return Reason::P2DeviceCount;
    }
    let n = dev.count as usize;
    let mut d: usize = 0;
    while d < n {
        if !range_wf(dev.base[d], dev.size[d]) {
            return Reason::P2DeviceRange;
        }
        if dev.part[d] >= MAX_PARTITIONS as u32 {
            return Reason::P2DevicePartition;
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
                return Reason::P2DeviceShared;
            }
            d2 += 1;
        }
        d1 += 1;
    }
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        let mut k: usize = 0;
        while k < n {
            if t.enabled[i] && i / MAX_REGIONS != dev.part[k] as usize
                && overlaps(t.base[i], t.size[i], dev.base[k], dev.size[k])
            {
                return Reason::P2RegionOverOtherDevice;
            }
            k += 1;
        }
        i += 1;
    }
    let mut d3: usize = 0;
    while d3 < n {
        if !find_device_mapping(t, dev, d3) {
            return Reason::P2DeviceUnmapped;
        }
        d3 += 1;
    }
    let gn = grant_n(m);
    let mut i2: usize = 0;
    while i2 < TABLE_SLOTS {
        let mut g: usize = 0;
        while g < gn {
            if t.enabled[i2] && m.kind[g] == KIND_DEVICE
                && overlaps(t.base[i2], t.size[i2], m.base[g], m.size[g])
            {
                if m.elem_id[g] != pv.region_elem[i2] {
                    return Reason::P2RegionDeviceNotCited;
                }
                if !find_device_for_region(t, dev, i2) {
                    return Reason::P2DeviceNotInDeviceSet;
                }
            }
            g += 1;
        }
        i2 += 1;
    }
    Reason::Ok
}
/// Stage P3. Proven: `Ok` implies `p3_holds`.
pub fn check_p3(s: &Schedule) -> Reason {
    if s.major_frame == 0 {
        return Reason::P3FrameZero;
    }
    if s.count as usize > MAX_WINDOWS {
        return Reason::P3WindowCount;
    }
    let n = s.count as usize;
    let mut w: usize = 0;
    while w < n {
        if s.length[w] == 0 {
            return Reason::P3WindowEmpty;
        }
        if (s.offset[w] as u64) + (s.length[w] as u64) > (s.major_frame as u64) {
            return Reason::P3WindowPastFrame;
        }
        if s.part[w] >= MAX_PARTITIONS as u32 {
            return Reason::P3WindowPartition;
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
                return Reason::P3WindowOverlap;
            }
            w2 += 1;
        }
        w1 += 1;
    }
    Reason::Ok
}
/// Does segment `s` of partition `p` stay clear of every channel?
fn seg_clear_of_channels(img: &ImageSet, ch: &ChannelSet, p: usize, s: usize) -> bool {
    let k = p * MAX_SEGMENTS + s;
    let cn = channel_n(ch);
    let mut c: usize = 0;
    while c < cn {
        if overlaps(img.seg_addr[k], img.seg_size[k], ch.base[c], ch.size[c]) {
            return false;
        }
        c += 1;
    }
    true
}
fn find_seg_region(t: &RegionTable, img: &ImageSet, p: usize, s: usize) -> bool {
    let k = p * MAX_SEGMENTS + s;
    let u = img.unprivileged[p];
    let mut r: usize = 0;
    while r < MAX_REGIONS {
        let i = p * MAX_REGIONS + r;
        if t.enabled[i] && within(img.seg_addr[k], img.seg_size[k], t.base[i], t.size[i])
            && acc_r(t, i, u) && (!img.seg_writable[k] || acc_w(t, i, u))
            && (!img.seg_exec[k] || acc_r(t, i, u))
        {
            return true;
        }
        r += 1;
    }
    false
}
fn find_stack_region(t: &RegionTable, img: &ImageSet, p: usize) -> bool {
    let u = img.unprivileged[p];
    let mut r: usize = 0;
    while r < MAX_REGIONS {
        let i = p * MAX_REGIONS + r;
        if t.enabled[i] && acc_r(t, i, u) && acc_w(t, i, u)
            && within(img.stack_addr[p], img.stack_size[p], t.base[i], t.size[i])
        {
            return true;
        }
        r += 1;
    }
    false
}
/// Stage P4. Proven: `Ok` implies `p4_holds`.
pub fn check_p4(t: &RegionTable, ch: &ChannelSet, img: &ImageSet) -> Reason {
    let cn = channel_n(ch);
    let mut p: usize = 0;
    while p < MAX_PARTITIONS {
        if img.seg_count[p] as usize > MAX_SEGMENTS {
            return Reason::P4SegCount;
        }
        let n = img.seg_count[p] as usize;
        let mut s: usize = 0;
        while s < n {
            if img.seg_size[p * MAX_SEGMENTS + s] == 0 {
                return Reason::P4SegEmpty;
            }
            if !find_seg_region(t, img, p, s) {
                return Reason::P4SegUnplaced;
            }
            if !seg_clear_of_channels(img, ch, p, s) {
                return Reason::P4SegInChannel;
            }
            s += 1;
        }
        if n > 0 || img.stack_size[p] > 0 {
            if img.stack_size[p] == 0 {
                return Reason::P4StackMissing;
            }
            if !find_stack_region(t, img, p) {
                return Reason::P4StackUnplaced;
            }
            let mut c: usize = 0;
            while c < cn {
                if overlaps(
                    img.stack_addr[p],
                    img.stack_size[p],
                    ch.base[c],
                    ch.size[c],
                ) {
                    return Reason::P4StackInChannel;
                }
                c += 1;
            }
        }
        p += 1;
    }
    Reason::Ok
}
/// P5's privilege part. Proven: `Ok` implies `modes_ok`.
fn check_modes(t: &RegionTable, img: &ImageSet, m: &ModelExport) -> Reason {
    let mut p: usize = 0;
    while p < MAX_PARTITIONS {
        let mode = m.part_mode[p];
        if mode == MODE_NONE {
            let mut r: usize = 0;
            while r < MAX_REGIONS {
                if t.enabled[p * MAX_REGIONS + r] {
                    return Reason::P5PartitionModeMissing;
                }
                r += 1;
            }
        } else if img.unprivileged[p] != (mode == MODE_UNPRIVILEGED) {
            return Reason::P5PrivilegeMismatch;
        }
        p += 1;
    }
    Reason::Ok
}
/// Stage P5. Proven: `Ok` implies `p5_holds`.
pub fn check_p5(
    t: &RegionTable,
    dev: &DeviceSet,
    s: &Schedule,
    ch: &ChannelSet,
    img: &ImageSet,
    m: &ModelExport,
    pv: &Provenance,
) -> Reason {
    if s.major_frame != m.major_frame {
        return Reason::P5FrameMismatch;
    }
    let rm = check_modes(t, img, m);
    if !matches!(rm, Reason::Ok) {
        return rm;
    }
    let mut i: usize = 0;
    while i < TABLE_SLOTS {
        if t.enabled[i] {
            let e = pv.region_elem[i];
            if e == ELEM_NONE {
                return Reason::P5Uncited;
            }
            let g = find_grant(m, e);
            if g == MAX_GRANTS {
                return Reason::P5UnknownCitation;
            }
            let k = m.kind[g];
            if k != KIND_MEMORY && k != KIND_DEVICE && k != KIND_COMMON {
                return Reason::P5KindMismatch;
            }
            if k != KIND_COMMON && m.part[g] as usize != i / MAX_REGIONS {
                return Reason::P5PartitionMismatch;
            }
            if !within(t.base[i], t.size[i], m.base[g], m.size[g]) {
                return Reason::P5RangeNotContained;
            }
            if region_perm(t.writable[i]) & !m.perm[g] != 0u32 {
                return Reason::P5PermWider;
            }
            if region_uperm(t.writable[i], t.unpriv[i]) & !m.uperm[g] != 0u32 {
                return Reason::P5UnprivPermWider;
            }
        }
        i += 1;
    }
    let nd = device_n(dev);
    let mut d: usize = 0;
    while d < nd {
        let e = pv.device_elem[d];
        if e == ELEM_NONE {
            return Reason::P5Uncited;
        }
        let g = find_grant(m, e);
        if g == MAX_GRANTS {
            return Reason::P5UnknownCitation;
        }
        if m.kind[g] != KIND_DEVICE {
            return Reason::P5KindMismatch;
        }
        if m.part[g] != dev.part[d] {
            return Reason::P5PartitionMismatch;
        }
        if !within(dev.base[d], dev.size[d], m.base[g], m.size[g]) {
            return Reason::P5RangeNotContained;
        }
        d += 1;
    }
    let nw = window_n(s);
    let mut w: usize = 0;
    while w < nw {
        let e = pv.window_elem[w];
        if e == ELEM_NONE {
            return Reason::P5Uncited;
        }
        let g = find_grant(m, e);
        if g == MAX_GRANTS {
            return Reason::P5UnknownCitation;
        }
        if m.kind[g] != KIND_WINDOW {
            return Reason::P5KindMismatch;
        }
        if m.part[g] != s.part[w] {
            return Reason::P5PartitionMismatch;
        }
        if !within(s.offset[w], s.length[w], m.base[g], m.size[g]) {
            return Reason::P5RangeNotContained;
        }
        w += 1;
    }
    let nc = channel_n(ch);
    let mut c: usize = 0;
    while c < nc {
        let e = pv.channel_elem[c];
        if e == ELEM_NONE {
            return Reason::P5ChannelUndeclared;
        }
        let g = find_grant(m, e);
        if g == MAX_GRANTS {
            return Reason::P5ChannelUndeclared;
        }
        if m.kind[g] != KIND_CHANNEL {
            return Reason::P5KindMismatch;
        }
        if m.part[g] != ch.writer[c] || m.peer[g] != ch.reader[c] {
            return Reason::P5ChannelEndpoints;
        }
        if !within(ch.base[c], ch.size[c], m.base[g], m.size[g]) {
            return Reason::P5RangeNotContained;
        }
        c += 1;
    }
    Reason::Ok
}
/// The partition-table checker: gale loads `t` only if this returns
/// `Reason::Ok`. Proven: every stage BEFORE the returned reason's stage
/// holds, so `Ok` implies M and P0–P5. NOT proven: that the returned
/// reason's own property is violated (tests and Kani exercise that). Total:
/// no `requires`, no panic on any input.
pub fn check_partition_table(
    t: &RegionTable,
    ch: &ChannelSet,
    dev: &DeviceSet,
    s: &Schedule,
    img: &ImageSet,
    m: &ModelExport,
    pv: &Provenance,
) -> Reason {
    let r0 = check_model(m);
    if !matches!(r0, Reason::Ok) {
        return r0;
    }
    let r1 = check_p0(t);
    if !matches!(r1, Reason::Ok) {
        return r1;
    }
    let r2 = check_p1(t, ch, m, pv);
    if !matches!(r2, Reason::Ok) {
        return r2;
    }
    let r3 = check_p2(t, dev, m, pv);
    if !matches!(r3, Reason::Ok) {
        return r3;
    }
    let r4 = check_p3(s);
    if !matches!(r4, Reason::Ok) {
        return r4;
    }
    let r5 = check_p4(t, ch, img);
    if !matches!(r5, Reason::Ok) {
        return r5;
    }
    check_p5(t, dev, s, ch, img, m, pv)
}
/// Kani cross-check of the checker under a bounded model checker (CBMC, an
/// engine independent of the SMT proofs above), on the SAME shipped
/// post-strip code path. BOUNDED, not exhaustive: each harness makes only a
/// few entries symbolic (one or two region slots, one or two channels,
/// devices, windows or grants) and fixes the rest disabled or empty. Within
/// that bound every value is arbitrary. The properties are re-stated in
/// plain arithmetic, not by calling the spec functions (which
/// `verus-strip` removes). Each harness has a `kani::cover!` on its accept
/// branch, so a harness cannot pass because acceptance is unreachable.
#[cfg(kani)]
mod pcheck_kani {
    use super::*;
    use crate::mpu::validate_region;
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
            unprivileged: [false; MAX_PARTITIONS],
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
            major_frame: 1000,
            part_mode: [MODE_NONE; MAX_PARTITIONS],
            count: 0,
            elem_id: [0; MAX_GRANTS],
            kind: [0; MAX_GRANTS],
            part: [0; MAX_GRANTS],
            peer: [0; MAX_GRANTS],
            base: [0; MAX_GRANTS],
            size: [0; MAX_GRANTS],
            perm: [0; MAX_GRANTS],
            uperm: [0; MAX_GRANTS],
        }
    }
    fn empty_provenance() -> Provenance {
        Provenance {
            region_elem: [0; TABLE_SLOTS],
            device_elem: [0; MAX_DEVICES],
            window_elem: [0; MAX_WINDOWS],
            channel_elem: [0; MAX_CHANNELS],
        }
    }
    /// Put an arbitrary (possibly disabled, possibly malformed) region, with
    /// an arbitrary unprivileged-access code, in table slot `i`.
    fn any_slot(t: &mut RegionTable, i: usize) {
        t.base[i] = kani::any();
        t.size[i] = kani::any();
        t.enabled[i] = kani::any();
        t.writable[i] = kani::any();
        t.unpriv[i] = kani::any();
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
    fn contains(b: u32, s: u32, a: u32) -> bool {
        b <= a && (a as u64) < end(b, s)
    }
    /// Hardware-level access of an enabled region slot, decoded from the AP
    /// field `mpu_switch::rasr_for` emits (not from this module's helpers):
    /// (read, write) for privileged (`u == false`) or unprivileged code.
    fn ap_access(t: &RegionTable, i: usize, u: bool) -> (bool, bool) {
        let ap = (crate::mpu_switch::rasr_for(t.size[i], t.writable[i], t.unpriv[i])
            >> 24) & 0x7;
        if !u {
            (
                ap == 1 || ap == 2 || ap == 3 || ap == 5 || ap == 6,
                ap == 1 || ap == 2 || ap == 3,
            )
        } else {
            (ap == 2 || ap == 3 || ap == 6, ap == 3)
        }
    }
    /// kp0 — M + P0: two arbitrary slots of partition 0. `Ok` implies each
    /// enabled slot is a valid ARMv7-M region with a defined permission code
    /// and the two are disjoint.
    #[kani::proof]
    #[kani::unwind(33)]
    fn pcheck_p0_accept_implies_table_inv() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        any_slot(&mut t, 1);
        let ok = matches!(check_p0(& t), Reason::Ok);
        kani::cover!(
            ok && t.enabled[0] && t.enabled[1], "p0: two enabled regions accepted"
        );
        if ok {
            for i in 0..2 {
                if t.enabled[i] {
                    assert!(validate_region(t.base[i], t.size[i]));
                    assert!(t.unpriv[i] < UNPRIV_MAX);
                    assert!(t.unpriv[i] != UNPRIV_RO || t.writable[i]);
                }
            }
            if t.enabled[0] && t.enabled[1] {
                assert!(disjoint(t.base[0], t.size[0], t.base[1], t.size[1]));
            }
        }
    }
    /// kp1 — P1: one arbitrary slot in partition 0 (slot 0), one in
    /// partition 1 (slot 8), up to one arbitrary channel, one arbitrary
    /// grant, arbitrary citations. `Ok` implies: overlapping regions lie in
    /// the channel or cite one common grant; a writable region in a channel
    /// is the writer's; a writable region citing a common grant is
    /// unprivileged-inaccessible.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p1_accept_implies_channel_or_common_sharing() {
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
        let mut m = empty_model();
        m.count = 1;
        m.elem_id[0] = kani::any();
        m.kind[0] = kani::any();
        let mut pv = empty_provenance();
        pv.region_elem[0] = kani::any();
        pv.region_elem[MAX_REGIONS] = kani::any();
        let ok = matches!(check_p1(& t, & ch, & m, & pv), Reason::Ok);
        let a = 0usize;
        let b = MAX_REGIONS;
        let overlap = t.enabled[a] && t.enabled[b]
            && !disjoint(t.base[a], t.size[a], t.base[b], t.size[b]);
        kani::cover!(ok && overlap, "p1: cross-partition sharing accepted");
        if ok {
            if overlap {
                let in_channel = ch.count == 1
                    && inside(t.base[a], t.size[a], ch.base[0], ch.size[0])
                    && inside(t.base[b], t.size[b], ch.base[0], ch.size[0]);
                let common = pv.region_elem[a] != 0
                    && pv.region_elem[a] == pv.region_elem[b]
                    && m.elem_id[0] == pv.region_elem[a] && m.kind[0] == KIND_COMMON;
                assert!(in_channel || common);
            }
            for (slot, part) in [(a, 0u32), (b, 1u32)] {
                if t.enabled[slot] && t.writable[slot] {
                    if ch.count == 1
                        && !disjoint(t.base[slot], t.size[slot], ch.base[0], ch.size[0])
                    {
                        assert!(ch.writer[0] == part);
                    }
                    if m.elem_id[0] == pv.region_elem[slot] && m.kind[0] == KIND_COMMON {
                        assert!(t.unpriv[slot] == UNPRIV_NONE);
                    }
                }
            }
            if ch.count == 1 {
                assert!(ch.writer[0] != ch.reader[0]);
                let w = ch.writer[0] as usize * MAX_REGIONS;
                assert!(t.enabled[w] && t.writable[w]);
            }
        }
    }
    /// kp2 — P2: two arbitrary device windows, one arbitrary region of
    /// partition 0, one arbitrary model grant and citation. `Ok` implies
    /// windows of different partitions are disjoint, the region does not
    /// touch another partition's window, and a region over a model device
    /// grant cites it and lies in a `DeviceSet` window of partition 0.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p2_accept_implies_devices_coupled() {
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
        let mut m = empty_model();
        m.count = 1;
        m.elem_id[0] = kani::any();
        m.kind[0] = kani::any();
        m.base[0] = kani::any();
        m.size[0] = kani::any();
        let mut pv = empty_provenance();
        pv.region_elem[0] = kani::any();
        let ok = matches!(check_p2(& t, & dev, & m, & pv), Reason::Ok);
        let over_model_device = t.enabled[0] && m.kind[0] == KIND_DEVICE
            && !disjoint(t.base[0], t.size[0], m.base[0], m.size[0]);
        kani::cover!(ok && over_model_device, "p2: a mapped model device accepted");
        if ok {
            if dev.count == 2 && dev.part[0] != dev.part[1] {
                assert!(disjoint(dev.base[0], dev.size[0], dev.base[1], dev.size[1]));
            }
            for d in 0..dev.count as usize {
                assert!(dev.part[d] < MAX_PARTITIONS as u32);
                if t.enabled[0] && dev.part[d] != 0 {
                    assert!(disjoint(t.base[0], t.size[0], dev.base[d], dev.size[d]));
                }
                assert!(dev.part[d] == 0 && t.enabled[0]);
                assert!(inside(dev.base[d], dev.size[d], t.base[0], t.size[0]));
            }
            if over_model_device {
                assert!(pv.region_elem[0] == m.elem_id[0]);
                let mut held = false;
                for d in 0..dev.count as usize {
                    if dev.part[d] == 0
                        && inside(t.base[0], t.size[0], dev.base[d], dev.size[d])
                    {
                        held = true;
                    }
                }
                assert!(held);
            }
        }
    }
    /// kp3 — P3: up to three arbitrary windows and an arbitrary frame.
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
        let ok = matches!(check_p3(& s), Reason::Ok);
        kani::cover!(ok && s.count == 3, "p3: three windows accepted");
        if ok {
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
    /// kp4 — P4, at the ADDRESS level on the partition's own axis: partition
    /// 0 (privilege arbitrary) with one arbitrary segment, an arbitrary stack
    /// and two arbitrary regions, one arbitrary channel. On `Ok`, for an
    /// arbitrary address inside the segment, some enabled region of
    /// partition 0 contains it and the AP encoding the hardware receives lets
    /// that axis read it (and write it, if the segment is writable); every
    /// stack address is writable on that axis and lies outside the channel.
    #[kani::proof]
    #[kani::unwind(33)]
    fn pcheck_p4_accept_implies_access_on_own_axis() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        any_slot(&mut t, 1);
        for i in 0..2 {
            kani::assume(
                t.unpriv[i] < UNPRIV_MAX && (t.unpriv[i] != UNPRIV_RO || t.writable[i]),
            );
        }
        let mut ch = empty_channels();
        ch.count = 1;
        ch.base[0] = kani::any();
        ch.size[0] = kani::any();
        let mut img = empty_images();
        img.unprivileged[0] = kani::any();
        img.seg_count[0] = 1;
        img.seg_addr[0] = kani::any();
        img.seg_size[0] = kani::any();
        img.seg_writable[0] = kani::any();
        img.seg_exec[0] = kani::any();
        img.stack_addr[0] = kani::any();
        img.stack_size[0] = kani::any();
        let u = img.unprivileged[0];
        let ok = matches!(check_p4(& t, & ch, & img), Reason::Ok);
        kani::cover!(
            ok && u && img.seg_writable[0], "p4: an unprivileged writable image accepted"
        );
        if ok {
            let a: u32 = kani::any();
            if contains(img.seg_addr[0], img.seg_size[0], a) {
                let mut readable = false;
                let mut writable = false;
                for i in 0..2 {
                    if t.enabled[i] && contains(t.base[i], t.size[i], a) {
                        let (r, w) = ap_access(&t, i, u);
                        readable = readable || r;
                        writable = writable || w;
                    }
                }
                assert!(readable);
                assert!(! contains(ch.base[0], ch.size[0], a));
                if img.seg_writable[0] {
                    assert!(writable);
                }
            }
            let sa: u32 = kani::any();
            if contains(img.stack_addr[0], img.stack_size[0], sa) {
                let mut writable = false;
                for i in 0..2 {
                    if t.enabled[i] && contains(t.base[i], t.size[i], sa) {
                        writable = writable || ap_access(&t, i, u).1;
                    }
                }
                assert!(writable);
                assert!(! contains(ch.base[0], ch.size[0], sa));
            }
        }
    }
    /// kp5 — P5 for a region on both axes: one arbitrary region of
    /// partition 0, one arbitrary grant, an arbitrary citation.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p5_accept_implies_region_contained() {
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
        m.uperm[0] = kani::any();
        m.part_mode[0] = kani::any();
        let mut img = empty_images();
        img.unprivileged[0] = kani::any();
        let mut pv = empty_provenance();
        pv.region_elem[0] = kani::any();
        let ok = matches!(
            check_p5(& t, & empty_devices(), & empty_schedule(), & empty_channels(), &
            img, & m, & pv), Reason::Ok
        );
        kani::cover!(
            ok && t.enabled[0] && t.unpriv[0] == UNPRIV_SAME,
            "p5: a tenant region accepted"
        );
        if ok {
            assert!(! t.enabled[0] || m.part_mode[0] != MODE_NONE);
            if m.part_mode[0] != MODE_NONE {
                assert!(img.unprivileged[0] == (m.part_mode[0] == MODE_UNPRIVILEGED));
            }
        }
        if ok && t.enabled[0] {
            assert!(pv.region_elem[0] != ELEM_NONE && m.elem_id[0] == pv.region_elem[0]);
            assert!(
                m.kind[0] == KIND_COMMON || ((m.kind[0] == KIND_MEMORY || m.kind[0] ==
                KIND_DEVICE) && m.part[0] == 0)
            );
            assert!(inside(t.base[0], t.size[0], m.base[0], m.size[0]));
            assert!(m.perm[0] & PERM_R != 0 && m.perm[0] & PERM_X != 0);
            if t.writable[0] {
                assert!(m.perm[0] & PERM_W != 0);
            }
            if t.unpriv[0] == UNPRIV_SAME || t.unpriv[0] == UNPRIV_RO {
                assert!(m.uperm[0] & PERM_R != 0 && m.uperm[0] & PERM_X != 0);
            }
            if t.unpriv[0] == UNPRIV_SAME && t.writable[0] {
                assert!(m.uperm[0] & PERM_W != 0);
            }
        }
    }
    /// kp5m — P5 with several grants: one region, one device window and one
    /// schedule window, three grants whose ids are distinct but whose kinds,
    /// partitions and ranges are arbitrary, and arbitrary citations. `Ok`
    /// implies each entry's cited grant (looked up independently) is of the
    /// right kind and partition and contains it.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p5_multi_grant_lookup() {
        let mut t = RegionTable::new();
        any_slot(&mut t, 0);
        let mut dev = empty_devices();
        dev.count = 1;
        dev.base[0] = kani::any();
        dev.size[0] = kani::any();
        dev.part[0] = kani::any();
        let mut s = empty_schedule();
        s.count = 1;
        s.offset[0] = kani::any();
        s.length[0] = kani::any();
        s.part[0] = kani::any();
        let mut m = empty_model();
        m.count = 3;
        m.part_mode[0] = MODE_PRIVILEGED;
        for g in 0..3 {
            m.elem_id[g] = 10 + g as u32;
            m.kind[g] = kani::any();
            m.part[g] = kani::any();
            m.base[g] = kani::any();
            m.size[g] = kani::any();
            m.perm[g] = 7;
            m.uperm[g] = 7;
        }
        let mut pv = empty_provenance();
        pv.region_elem[0] = kani::any();
        pv.device_elem[0] = kani::any();
        pv.window_elem[0] = kani::any();
        let ok = matches!(
            check_p5(& t, & dev, & s, & empty_channels(), & empty_images(), & m, & pv),
            Reason::Ok
        );
        kani::cover!(
            ok && t.enabled[0] && pv.region_elem[0] != pv.device_elem[0] && pv
            .device_elem[0] != pv.window_elem[0],
            "p5: three entries citing three grants accepted"
        );
        if ok {
            let mut dev_ok = false;
            let mut win_ok = false;
            for g in 0..3 {
                if m.elem_id[g] == pv.device_elem[0] {
                    dev_ok = m.kind[g] == KIND_DEVICE && m.part[g] == dev.part[0]
                        && inside(dev.base[0], dev.size[0], m.base[g], m.size[g]);
                }
                if m.elem_id[g] == pv.window_elem[0] {
                    win_ok = m.kind[g] == KIND_WINDOW && m.part[g] == s.part[0]
                        && inside(s.offset[0], s.length[0], m.base[g], m.size[g]);
                }
            }
            assert!(dev_ok && win_ok);
            if t.enabled[0] {
                let mut reg_ok = false;
                for g in 0..3 {
                    if m.elem_id[g] == pv.region_elem[0] {
                        reg_ok = inside(t.base[0], t.size[0], m.base[g], m.size[g]);
                    }
                }
                assert!(reg_ok);
            }
        }
    }
    /// kp5n — the containment NEGATIVE control: a fixed table that passes
    /// M and P0–P4 (asserted), against an arbitrary memory grant that does
    /// NOT contain it or grants less on either axis. P5 must reject every
    /// such grant: the consistency checks alone admit the table, P5 does not.
    #[kani::proof]
    #[kani::unwind(49)]
    fn pcheck_p5_wider_than_model_rejected() {
        let mut t = RegionTable::new();
        t.base[0] = 0x2000_0000;
        t.size[0] = 0x1000;
        t.enabled[0] = true;
        t.writable[0] = true;
        t.unpriv[0] = UNPRIV_SAME;
        let mut img = empty_images();
        img.unprivileged[0] = true;
        img.stack_addr[0] = 0x2000_0800;
        img.stack_size[0] = 0x800;
        let ch = empty_channels();
        let dev = empty_devices();
        let s = empty_schedule();
        let mut m = empty_model();
        m.count = 1;
        m.part_mode[0] = MODE_UNPRIVILEGED;
        m.elem_id[0] = 7;
        m.kind[0] = KIND_MEMORY;
        m.part[0] = 0;
        m.base[0] = kani::any();
        m.size[0] = kani::any();
        m.perm[0] = kani::any();
        m.uperm[0] = kani::any();
        let mut pv = empty_provenance();
        pv.region_elem[0] = 7;
        assert!(matches!(check_model(& m), Reason::Ok));
        assert!(matches!(check_p0(& t), Reason::Ok));
        assert!(matches!(check_p1(& t, & ch, & m, & pv), Reason::Ok));
        assert!(matches!(check_p2(& t, & dev, & m, & pv), Reason::Ok));
        assert!(matches!(check_p3(& s), Reason::Ok));
        assert!(matches!(check_p4(& t, & ch, & img), Reason::Ok));
        let rwx = PERM_R | PERM_W | PERM_X;
        let narrower = !inside(t.base[0], t.size[0], m.base[0], m.size[0])
            || m.perm[0] & rwx != rwx || m.uperm[0] & rwx != rwx;
        kani::cover!(! narrower, "p5n: the full grant exists in the domain");
        if narrower {
            assert!(
                ! matches!(check_p5(& t, & dev, & s, & ch, & img, & m, & pv), Reason::Ok)
            );
            assert!(
                stage_of(check_partition_table(& t, & ch, & dev, & s, & img, & m, & pv))
                == 6
            );
        }
    }
}
