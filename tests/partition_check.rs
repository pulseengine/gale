//! The partition-table checker (gale#574) through the ordinary test track.
//!
//! Verus proves that acceptance implies each property and Kani cross-checks
//! bounded cases; neither runs under `cargo test`. These are concrete vectors
//! over the SAME shipped `plain/` code: one valid two-partition table with a
//! channel that must be accepted, and for every property a planted bad input
//! that must be rejected with THAT property's reason (a negative control per
//! property, so no check is green because it cannot fail).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use gale::mpu_switch::{MAX_PARTITIONS, MAX_REGIONS, RegionTable, TABLE_SLOTS};
use gale::partition_check::{
    ChannelSet, DeviceSet, FORMAT_VERSION, IMAGE_SLOTS, ImageSet, KIND_DEVICE, KIND_MEMORY,
    KIND_WINDOW, MAX_CHANNELS, MAX_DEVICES, MAX_GRANTS, MAX_SEGMENTS, MAX_WINDOWS, ModelExport,
    PERM_R, PERM_W, PERM_X, Provenance, Schedule, Verdict, check_p0, check_p1, check_p2, check_p3,
    check_p4, check_p5, check_partition_table,
};

const RX: u32 = PERM_R | PERM_X;
const RWX: u32 = PERM_R | PERM_W | PERM_X;

/// Everything the checker takes, as one owned fixture.
struct Cfg {
    t: RegionTable,
    ch: ChannelSet,
    dev: DeviceSet,
    s: Schedule,
    img: ImageSet,
    m: ModelExport,
    pv: Provenance,
}

impl Cfg {
    fn verdict(&self) -> Verdict {
        check_partition_table(
            &self.t, &self.ch, &self.dev, &self.s, &self.img, &self.m, &self.pv,
        )
    }

    /// Add region (`base`, `size`, `writable`) to partition `part`'s slot
    /// `r`, citing model element `elem`.
    fn region(&mut self, part: usize, r: usize, base: u32, size: u32, writable: bool, elem: u32) {
        let i = part * MAX_REGIONS + r;
        self.t.base[i] = base;
        self.t.size[i] = size;
        self.t.enabled[i] = true;
        self.t.writable[i] = writable;
        self.pv.region_elem[i] = elem;
    }

    fn grant(&mut self, elem: u32, kind: u32, part: u32, base: u32, size: u32, perm: u32) {
        let g = self.m.count as usize;
        self.m.elem_id[g] = elem;
        self.m.kind[g] = kind;
        self.m.part[g] = part;
        self.m.base[g] = base;
        self.m.size[g] = size;
        self.m.perm[g] = perm;
        self.m.count += 1;
    }

    fn grant_index(&self, elem: u32) -> usize {
        (0..self.m.count as usize)
            .find(|&g| self.m.elem_id[g] == elem)
            .unwrap()
    }
}

/// Memory map of the valid fixture.
const P0_CODE: u32 = 0x0800_0000;
const P1_CODE: u32 = 0x0800_4000;
const CODE_SIZE: u32 = 0x4000;
const P0_RAM: u32 = 0x2000_0000;
const P1_RAM: u32 = 0x2000_1000;
const RAM_SIZE: u32 = 0x1000;
const CHAN: u32 = 0x2000_8000;
const CHAN_SIZE: u32 = 0x100;
const UART: u32 = 0x4000_4400;
const UART_SIZE: u32 = 0x400;

/// A valid two-partition table with one channel (P0 writes, P1 reads) and
/// one device (a UART granted to P1), the schedule splitting a 1000-tick
/// frame in half, and a model export granting exactly what the table uses.
/// Under XN = 0 every region is executable, so every memory grant says X.
fn valid() -> Cfg {
    let mut c = Cfg {
        t: RegionTable::new(),
        ch: ChannelSet {
            count: 0,
            base: [0; MAX_CHANNELS],
            size: [0; MAX_CHANNELS],
            writer: [0; MAX_CHANNELS],
            reader: [0; MAX_CHANNELS],
        },
        dev: DeviceSet {
            count: 0,
            base: [0; MAX_DEVICES],
            size: [0; MAX_DEVICES],
            part: [0; MAX_DEVICES],
        },
        s: Schedule {
            major_frame: 1000,
            count: 0,
            offset: [0; MAX_WINDOWS],
            length: [0; MAX_WINDOWS],
            part: [0; MAX_WINDOWS],
        },
        img: ImageSet {
            seg_count: [0; MAX_PARTITIONS],
            seg_addr: [0; IMAGE_SLOTS],
            seg_size: [0; IMAGE_SLOTS],
            seg_writable: [false; IMAGE_SLOTS],
            seg_exec: [false; IMAGE_SLOTS],
            stack_addr: [0; MAX_PARTITIONS],
            stack_size: [0; MAX_PARTITIONS],
        },
        m: ModelExport {
            format_version: FORMAT_VERSION,
            count: 0,
            elem_id: [0; MAX_GRANTS],
            kind: [0; MAX_GRANTS],
            part: [0; MAX_GRANTS],
            base: [0; MAX_GRANTS],
            size: [0; MAX_GRANTS],
            perm: [0; MAX_GRANTS],
        },
        pv: Provenance {
            region_elem: [0; TABLE_SLOTS],
            device_elem: [0; MAX_DEVICES],
            window_elem: [0; MAX_WINDOWS],
        },
    };
    // Partition 0: code (RO), RAM (RW), the channel (RW: the writer).
    c.region(0, 0, P0_CODE, CODE_SIZE, false, 101);
    c.region(0, 1, P0_RAM, RAM_SIZE, true, 102);
    c.region(0, 2, CHAN, CHAN_SIZE, true, 103);
    // Partition 1: code (RO), RAM (RW), the channel (RO: the reader), UART.
    c.region(1, 0, P1_CODE, CODE_SIZE, false, 201);
    c.region(1, 1, P1_RAM, RAM_SIZE, true, 202);
    c.region(1, 2, CHAN, CHAN_SIZE, false, 203);
    c.region(1, 3, UART, UART_SIZE, true, 204);
    c.grant(101, KIND_MEMORY, 0, P0_CODE, CODE_SIZE, RX);
    c.grant(102, KIND_MEMORY, 0, P0_RAM, RAM_SIZE, RWX);
    c.grant(103, KIND_MEMORY, 0, CHAN, CHAN_SIZE, RWX);
    c.grant(201, KIND_MEMORY, 1, P1_CODE, CODE_SIZE, RX);
    c.grant(202, KIND_MEMORY, 1, P1_RAM, RAM_SIZE, RWX);
    c.grant(203, KIND_MEMORY, 1, CHAN, CHAN_SIZE, RX);
    c.grant(204, KIND_MEMORY, 1, UART, UART_SIZE, RWX);
    // The channel.
    c.ch.count = 1;
    c.ch.base[0] = CHAN;
    c.ch.size[0] = CHAN_SIZE;
    c.ch.writer[0] = 0;
    c.ch.reader[0] = 1;
    // The device.
    c.dev.count = 1;
    c.dev.base[0] = UART;
    c.dev.size[0] = UART_SIZE;
    c.dev.part[0] = 1;
    c.pv.device_elem[0] = 210;
    c.grant(210, KIND_DEVICE, 1, UART, UART_SIZE, 0);
    // The schedule.
    c.s.count = 2;
    c.s.offset[0] = 0;
    c.s.length[0] = 500;
    c.s.part[0] = 0;
    c.s.offset[1] = 500;
    c.s.length[1] = 500;
    c.s.part[1] = 1;
    c.pv.window_elem[0] = 301;
    c.pv.window_elem[1] = 302;
    c.grant(301, KIND_WINDOW, 0, 0, 500, 0);
    c.grant(302, KIND_WINDOW, 1, 500, 500, 0);
    // Images: text (RX) + data (RW) + stack, per partition.
    for (p, code, ram) in [(0usize, P0_CODE, P0_RAM), (1, P1_CODE, P1_RAM)] {
        let k = p * MAX_SEGMENTS;
        c.img.seg_count[p] = 2;
        c.img.seg_addr[k] = code;
        c.img.seg_size[k] = 0x2000;
        c.img.seg_exec[k] = true;
        c.img.seg_addr[k + 1] = ram;
        c.img.seg_size[k + 1] = 0x400;
        c.img.seg_writable[k + 1] = true;
        c.img.stack_addr[p] = ram + 0x800;
        c.img.stack_size[p] = 0x800;
    }
    c
}

// ---------------------------------------------------------------------------
// Positive
// ---------------------------------------------------------------------------

#[test]
fn valid_two_partition_table_with_channel_is_accepted() {
    let c = valid();
    assert!(check_p0(&c.t));
    assert!(check_p1(&c.t, &c.ch));
    assert!(check_p2(&c.t, &c.dev));
    assert!(check_p3(&c.s));
    assert!(check_p4(&c.t, &c.img));
    assert!(check_p5(&c.t, &c.dev, &c.s, &c.m, &c.pv));
    assert_eq!(c.verdict(), Verdict::Accept);
}

// ---------------------------------------------------------------------------
// P0 — table_inv
// ---------------------------------------------------------------------------

#[test]
fn p0_rejects_overlapping_regions_in_one_partition() {
    let mut c = valid();
    // A second RAM region of partition 0 overlapping the first.
    c.region(0, 3, P0_RAM, 0x800, true, 102);
    assert!(!check_p0(&c.t));
    assert_eq!(c.verdict(), Verdict::RejectP0TableInv);
}

#[test]
fn p0_rejects_misaligned_region() {
    let mut c = valid();
    c.t.base[1] = P0_RAM + 0x10;
    assert_eq!(c.verdict(), Verdict::RejectP0TableInv);
}

#[test]
fn p0_rejects_non_power_of_two_size() {
    let mut c = valid();
    c.t.size[1] = 0x0C00;
    assert_eq!(c.verdict(), Verdict::RejectP0TableInv);
}

// ---------------------------------------------------------------------------
// P1 — sharing only through channels, single writer
// ---------------------------------------------------------------------------

#[test]
fn p1_rejects_memory_shared_outside_a_channel() {
    let mut c = valid();
    // Partition 1 maps partition 0's RAM (read-only, still a leak).
    c.region(1, 4, P0_RAM, RAM_SIZE, false, 202);
    assert!(
        check_p0(&c.t),
        "the leak is consistent within each partition"
    );
    assert!(!check_p1(&c.t, &c.ch));
    assert_eq!(c.verdict(), Verdict::RejectP1SharedMemory);
}

#[test]
fn p1_rejects_reader_mapping_channel_writable() {
    let mut c = valid();
    c.t.writable[MAX_REGIONS + 2] = true;
    assert_eq!(c.verdict(), Verdict::RejectP1SharedMemory);
}

#[test]
fn p1_rejects_channel_without_a_writer_mapping() {
    let mut c = valid();
    c.t.writable[2] = false;
    assert_eq!(c.verdict(), Verdict::RejectP1SharedMemory);
}

#[test]
fn p1_rejects_third_partition_on_a_channel() {
    let mut c = valid();
    c.region(2, 0, CHAN, CHAN_SIZE, false, 103);
    assert_eq!(c.verdict(), Verdict::RejectP1SharedMemory);
}

#[test]
fn p1_rejects_region_straddling_a_channel() {
    let mut c = valid();
    // Partition 0's channel mapping grows past the declared channel.
    c.t.size[2] = 0x200;
    assert!(check_p0(&c.t));
    assert_eq!(c.verdict(), Verdict::RejectP1SharedMemory);
}

// ---------------------------------------------------------------------------
// P2 — no device window granted to two partitions
// ---------------------------------------------------------------------------

#[test]
fn p2_rejects_device_granted_to_two_partitions() {
    let mut c = valid();
    c.dev.count = 2;
    c.dev.base[1] = UART;
    c.dev.size[1] = UART_SIZE;
    c.dev.part[1] = 0;
    assert!(check_p1(&c.t, &c.ch));
    assert!(!check_p2(&c.t, &c.dev));
    assert_eq!(c.verdict(), Verdict::RejectP2DeviceShared);
}

#[test]
fn p2_rejects_region_over_another_partitions_device() {
    let mut c = valid();
    // Partition 1 no longer maps its UART; partition 0 maps it instead.
    // No memory is shared, so P1 passes; the device is still partition 1's.
    let i = MAX_REGIONS + 3;
    c.t.enabled[i] = false;
    c.region(0, 3, UART, UART_SIZE, true, 102);
    assert!(check_p1(&c.t, &c.ch));
    assert_eq!(c.verdict(), Verdict::RejectP2DeviceShared);
}

// ---------------------------------------------------------------------------
// P3 — the schedule
// ---------------------------------------------------------------------------

#[test]
fn p3_rejects_overlapping_windows() {
    let mut c = valid();
    c.s.offset[1] = 499;
    c.s.length[1] = 500;
    assert_eq!(c.verdict(), Verdict::RejectP3Schedule);
}

#[test]
fn p3_rejects_window_past_the_major_frame() {
    let mut c = valid();
    c.s.length[1] = 501;
    assert_eq!(c.verdict(), Verdict::RejectP3Schedule);
}

#[test]
fn p3_rejects_zero_major_frame() {
    let mut c = valid();
    c.s.major_frame = 0;
    assert_eq!(c.verdict(), Verdict::RejectP3Schedule);
}

// ---------------------------------------------------------------------------
// P4 — image placement
// ---------------------------------------------------------------------------

#[test]
fn p4_rejects_stack_outside_own_regions() {
    let mut c = valid();
    // Partition 0's stack placed in partition 1's RAM.
    c.img.stack_addr[0] = P1_RAM;
    assert_eq!(c.verdict(), Verdict::RejectP4ImagePlacement);
}

#[test]
fn p4_rejects_writable_segment_in_read_only_region() {
    let mut c = valid();
    c.img.seg_writable[0] = true; // partition 0's text, in the RO code region
    assert_eq!(c.verdict(), Verdict::RejectP4ImagePlacement);
}

#[test]
fn p4_rejects_segment_spanning_past_its_region() {
    let mut c = valid();
    c.img.seg_size[0] = CODE_SIZE + 0x100;
    assert_eq!(c.verdict(), Verdict::RejectP4ImagePlacement);
}

// ---------------------------------------------------------------------------
// P5 — containment against the model export
// ---------------------------------------------------------------------------

/// The mandatory control: a table that is CONSISTENT (P0–P4 all accept it)
/// but grants partition 0 more RAM than the model does. Only P5 catches it.
#[test]
fn p5_rejects_consistent_table_wider_than_model() {
    let mut c = valid();
    // The model grants partition 0 only the lower half of its RAM region.
    let g = c.grant_index(102);
    c.m.size[g] = RAM_SIZE / 2;
    // The consistency checks alone admit it ...
    assert!(check_p0(&c.t));
    assert!(check_p1(&c.t, &c.ch));
    assert!(check_p2(&c.t, &c.dev));
    assert!(check_p3(&c.s));
    assert!(check_p4(&c.t, &c.img));
    // ... containment does not.
    assert!(!check_p5(&c.t, &c.dev, &c.s, &c.m, &c.pv));
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_permission_wider_than_model() {
    let mut c = valid();
    let g = c.grant_index(102);
    c.m.perm[g] = RX; // the model says read-only; the table maps it RW
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

/// XN = 0 made explicit: a model grant without X rejects, because the
/// table's region IS executable.
#[test]
fn p5_rejects_model_grant_without_execute_under_xn0() {
    let mut c = valid();
    let g = c.grant_index(102);
    c.m.perm[g] = PERM_R | PERM_W;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_missing_citation() {
    let mut c = valid();
    c.pv.region_elem[1] = 0;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_unknown_citation() {
    let mut c = valid();
    c.pv.region_elem[1] = 999;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_citation_of_another_partitions_grant() {
    let mut c = valid();
    c.pv.region_elem[1] = 202; // partition 1's RAM grant
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_device_window_wider_than_model() {
    let mut c = valid();
    let g = c.grant_index(210);
    c.m.size[g] = UART_SIZE / 2;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_schedule_window_wider_than_model() {
    let mut c = valid();
    let g = c.grant_index(301);
    c.m.size[g] = 400;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_unknown_format_version() {
    let mut c = valid();
    c.m.format_version = FORMAT_VERSION + 1;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

#[test]
fn p5_rejects_duplicate_element_ids() {
    let mut c = valid();
    let g = c.grant_index(202);
    c.m.elem_id[g] = 102;
    assert_eq!(c.verdict(), Verdict::RejectP5Containment);
}

// ---------------------------------------------------------------------------
// Order: the first failing property is the verdict
// ---------------------------------------------------------------------------

#[test]
fn first_failure_wins_in_property_order() {
    let mut c = valid();
    // Break P5 and P3 ...
    let g = c.grant_index(102);
    c.m.size[g] = RAM_SIZE / 2;
    c.s.major_frame = 0;
    assert_eq!(c.verdict(), Verdict::RejectP3Schedule);
    // ... then P1 as well.
    c.region(1, 4, P0_RAM, RAM_SIZE, false, 202);
    assert_eq!(c.verdict(), Verdict::RejectP1SharedMemory);
    // ... then P0.
    c.region(0, 3, P0_RAM, 0x800, true, 102);
    assert_eq!(c.verdict(), Verdict::RejectP0TableInv);
}

#[test]
fn empty_configuration_is_accepted() {
    // Nothing granted, nothing scheduled beyond a nonzero frame: deny-all is
    // a legal table. Guards against a checker that rejects everything (which
    // would make every negative control above pass vacuously).
    let mut c = valid();
    c.t = RegionTable::new();
    c.ch.count = 0;
    c.dev.count = 0;
    c.s.count = 0;
    c.img.seg_count = [0; MAX_PARTITIONS];
    c.img.stack_size = [0; MAX_PARTITIONS];
    assert_eq!(c.verdict(), Verdict::Accept);
}
