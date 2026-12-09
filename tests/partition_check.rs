//! The partition-table checker (gale#574) through the ordinary test track.
//!
//! Verus proves that a returned reason implies every EARLIER stage holds,
//! and Kani cross-checks bounded cases; neither runs under `cargo test`.
//! These are concrete vectors over the SAME shipped `plain/` code: valid
//! configurations that must be accepted, and isolating negative controls —
//! each starts from the valid fixture, changes ONE thing, and asserts the
//! exact `Reason` — so no check is green because it cannot fail, and no
//! control passes for a reason other than the one it names.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use gale::mpu_switch::{
    MAX_PARTITIONS, MAX_REGIONS, RegionTable, TABLE_SLOTS, UNPRIV_NONE, UNPRIV_RO, UNPRIV_SAME,
};
use gale::partition_check::{
    ChannelSet, DeviceSet, FORMAT_VERSION, IMAGE_SLOTS, ImageSet, KIND_CHANNEL, KIND_COMMON,
    KIND_DEVICE, KIND_MEMORY, KIND_WINDOW, MAX_CHANNELS, MAX_DEVICES, MAX_GRANTS, MAX_SEGMENTS,
    MAX_WINDOWS, MODE_NONE, MODE_PRIVILEGED, MODE_UNPRIVILEGED, ModelExport, PERM_R, PERM_W,
    PERM_X, Provenance, Reason, Schedule, check_model, check_p0, check_p1, check_p2, check_p3,
    check_p4, check_p5, check_partition_table, stage_of,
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
    fn empty() -> Cfg {
        Cfg {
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
                unprivileged: [false; MAX_PARTITIONS],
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
            },
            pv: Provenance {
                region_elem: [0; TABLE_SLOTS],
                device_elem: [0; MAX_DEVICES],
                window_elem: [0; MAX_WINDOWS],
                channel_elem: [0; MAX_CHANNELS],
            },
        }
    }

    fn verdict(&self) -> Reason {
        check_partition_table(
            &self.t, &self.ch, &self.dev, &self.s, &self.img, &self.m, &self.pv,
        )
    }

    /// Every stage before P5, individually.
    fn consistent(&self) -> bool {
        check_model(&self.m) == Reason::Ok
            && check_p0(&self.t) == Reason::Ok
            && check_p1(&self.t, &self.ch, &self.m, &self.pv) == Reason::Ok
            && check_p2(&self.t, &self.dev, &self.m, &self.pv) == Reason::Ok
            && check_p3(&self.s) == Reason::Ok
            && check_p4(&self.t, &self.ch, &self.img) == Reason::Ok
    }

    /// Region in partition `part`'s slot `r`, citing model element `elem`.
    #[allow(clippy::too_many_arguments)]
    fn region(
        &mut self,
        part: usize,
        r: usize,
        base: u32,
        size: u32,
        w: bool,
        unpriv: u32,
        elem: u32,
    ) {
        let i = part * MAX_REGIONS + r;
        self.t.base[i] = base;
        self.t.size[i] = size;
        self.t.enabled[i] = true;
        self.t.writable[i] = w;
        self.t.unpriv[i] = unpriv;
        self.pv.region_elem[i] = elem;
    }

    #[allow(clippy::too_many_arguments)]
    fn grant(
        &mut self,
        elem: u32,
        kind: u32,
        part: u32,
        base: u32,
        size: u32,
        perm: u32,
        uperm: u32,
    ) {
        let g = self.m.count as usize;
        self.m.elem_id[g] = elem;
        self.m.kind[g] = kind;
        self.m.part[g] = part;
        self.m.base[g] = base;
        self.m.size[g] = size;
        self.m.perm[g] = perm;
        self.m.uperm[g] = uperm;
        self.m.count += 1;
    }

    fn g(&self, elem: u32) -> usize {
        (0..self.m.count as usize)
            .find(|&g| self.m.elem_id[g] == elem)
            .unwrap()
    }
}

const fn slot(part: usize, r: usize) -> usize {
    part * MAX_REGIONS + r
}

// Memory map of the valid fixture.
const P0_CODE: u32 = 0x0800_0000;
const P1_CODE: u32 = 0x0800_4000;
const CODE_SIZE: u32 = 0x4000;
const P0_RAM: u32 = 0x2000_0000;
const P1_RAM: u32 = 0x2000_1000;
const RAM_SIZE: u32 = 0x1000;
const P0_KPRIV: u32 = 0x2000_2000;
const P0_STACK: u32 = 0x2000_4000;
const P1_STACK: u32 = 0x2000_4800;
const STACK_SIZE: u32 = 0x800;
const CHAN: u32 = 0x2000_8000;
const CHAN_SIZE: u32 = 0x100;
const UART: u32 = 0x4000_4400;
const UART_SIZE: u32 = 0x400;

/// A valid configuration: two UNPRIVILEGED partitions, one channel (P0
/// writes, P1 reads), one device (a UART granted to P1), one
/// supervisor-only region in P0, the schedule splitting a 1000-tick frame
/// in half, and a model export granting exactly what the table uses. Under
/// XN = 0 every readable region is executable, so grants say X.
///
/// Slots: 0 code (RO), 1 RAM, 2 channel, 3 supervisor-only (P0) / UART
/// (P1), 4 stack.
fn valid() -> Cfg {
    let mut c = Cfg::empty();
    c.region(0, 0, P0_CODE, CODE_SIZE, false, UNPRIV_SAME, 101);
    c.region(0, 1, P0_RAM, RAM_SIZE, true, UNPRIV_SAME, 102);
    c.region(0, 2, CHAN, CHAN_SIZE, true, UNPRIV_SAME, 103);
    c.region(0, 3, P0_KPRIV, 0x100, true, UNPRIV_NONE, 104);
    c.region(0, 4, P0_STACK, STACK_SIZE, true, UNPRIV_SAME, 105);
    c.region(1, 0, P1_CODE, CODE_SIZE, false, UNPRIV_SAME, 201);
    c.region(1, 1, P1_RAM, RAM_SIZE, true, UNPRIV_SAME, 202);
    c.region(1, 2, CHAN, CHAN_SIZE, false, UNPRIV_SAME, 203);
    c.region(1, 3, UART, UART_SIZE, true, UNPRIV_SAME, 210);
    c.region(1, 4, P1_STACK, STACK_SIZE, true, UNPRIV_SAME, 205);
    c.grant(101, KIND_MEMORY, 0, P0_CODE, CODE_SIZE, RX, RX);
    c.grant(102, KIND_MEMORY, 0, P0_RAM, RAM_SIZE, RWX, RWX);
    c.grant(103, KIND_MEMORY, 0, CHAN, CHAN_SIZE, RWX, RWX);
    c.grant(104, KIND_MEMORY, 0, P0_KPRIV, 0x100, RWX, 0);
    c.grant(105, KIND_MEMORY, 0, P0_STACK, STACK_SIZE, RWX, RWX);
    c.grant(201, KIND_MEMORY, 1, P1_CODE, CODE_SIZE, RX, RX);
    c.grant(202, KIND_MEMORY, 1, P1_RAM, RAM_SIZE, RWX, RWX);
    c.grant(203, KIND_MEMORY, 1, CHAN, CHAN_SIZE, RX, RX);
    c.grant(205, KIND_MEMORY, 1, P1_STACK, STACK_SIZE, RWX, RWX);
    // The device: model grant, DeviceSet entry, and P1's region all agree.
    c.grant(210, KIND_DEVICE, 1, UART, UART_SIZE, RWX, RWX);
    c.dev.count = 1;
    c.dev.base[0] = UART;
    c.dev.size[0] = UART_SIZE;
    c.dev.part[0] = 1;
    c.pv.device_elem[0] = 210;
    // The channel, declared in the model.
    c.ch.count = 1;
    c.ch.base[0] = CHAN;
    c.ch.size[0] = CHAN_SIZE;
    c.ch.writer[0] = 0;
    c.ch.reader[0] = 1;
    c.pv.channel_elem[0] = 401;
    c.grant(401, KIND_CHANNEL, 0, CHAN, CHAN_SIZE, 0, 0);
    let g = c.g(401);
    c.m.peer[g] = 1;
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
    c.grant(301, KIND_WINDOW, 0, 0, 500, 0, 0);
    c.grant(302, KIND_WINDOW, 1, 500, 500, 0, 0);
    // The model declares both partitions unprivileged.
    c.m.part_mode[0] = MODE_UNPRIVILEGED;
    c.m.part_mode[1] = MODE_UNPRIVILEGED;
    // Images: unprivileged; text (exec) + data (writable) + stack.
    for (p, code, ram, stack) in [
        (0usize, P0_CODE, P0_RAM, P0_STACK),
        (1, P1_CODE, P1_RAM, P1_STACK),
    ] {
        let k = p * MAX_SEGMENTS;
        c.img.unprivileged[p] = true;
        c.img.seg_count[p] = 2;
        c.img.seg_addr[k] = code;
        c.img.seg_size[k] = 0x2000;
        c.img.seg_exec[k] = true;
        c.img.seg_addr[k + 1] = ram;
        c.img.seg_size[k + 1] = 0x400;
        c.img.seg_writable[k + 1] = true;
        c.img.stack_addr[p] = stack;
        c.img.stack_size[p] = STACK_SIZE;
    }
    c
}

/// Start from `valid()`, apply one change, return the verdict.
fn with(f: impl FnOnce(&mut Cfg)) -> Reason {
    let mut c = valid();
    f(&mut c);
    c.verdict()
}

// ===========================================================================
// Positive
// ===========================================================================

#[test]
fn valid_two_partition_table_with_channel_is_accepted() {
    let c = valid();
    assert!(c.consistent());
    assert_eq!(
        check_p5(&c.t, &c.dev, &c.s, &c.ch, &c.img, &c.m, &c.pv),
        Reason::Ok
    );
    assert_eq!(c.verdict(), Reason::Ok);
    assert_eq!(stage_of(Reason::Ok), 7);
}

#[test]
fn empty_configuration_is_accepted() {
    // Deny-all is a legal table. Guards against a checker that rejects
    // everything, which would make every control below pass vacuously.
    let mut c = Cfg::empty();
    c.m.count = 0;
    assert_eq!(c.verdict(), Reason::Ok);
}

#[test]
fn first_failure_wins_in_stage_order() {
    let mut c = valid();
    let g = c.g(102);
    c.m.size[g] = RAM_SIZE / 2; // P5
    c.s.major_frame = 0; // P3
    assert_eq!(c.verdict(), Reason::P3FrameZero);
    c.region(1, 5, P0_RAM, RAM_SIZE, false, UNPRIV_SAME, 202); // P1
    assert_eq!(c.verdict(), Reason::P1SharedOutsideChannel);
    c.region(0, 5, P0_RAM, 0x800, true, UNPRIV_SAME, 102); // P0
    assert_eq!(c.verdict(), Reason::P0RegionOverlap);
    c.m.format_version = 1; // M
    assert_eq!(c.verdict(), Reason::ModelVersion);
}

// ===========================================================================
// M — model export header
// ===========================================================================

#[test]
fn m_rejects_format_version_1() {
    assert_eq!(with(|c| c.m.format_version = 1), Reason::ModelVersion);
}

#[test]
fn m_rejects_format_version_2() {
    assert_eq!(with(|c| c.m.format_version = 2), Reason::ModelVersion);
}

#[test]
fn m_rejects_undefined_partition_mode() {
    assert_eq!(with(|c| c.m.part_mode[2] = 3), Reason::ModelPartitionMode);
}

#[test]
fn m_rejects_grant_count_above_maximum() {
    assert_eq!(
        with(|c| c.m.count = MAX_GRANTS as u32 + 1),
        Reason::ModelCount
    );
}

#[test]
fn m_rejects_zero_model_frame() {
    assert_eq!(with(|c| c.m.major_frame = 0), Reason::ModelFrameZero);
}

#[test]
fn m_rejects_reserved_element_id() {
    assert_eq!(with(|c| c.m.elem_id[0] = 0), Reason::ModelElemNone);
}

#[test]
fn m_rejects_duplicate_element_ids() {
    assert_eq!(
        with(|c| {
            let g = c.g(202);
            c.m.elem_id[g] = 102;
        }),
        Reason::ModelDuplicateId
    );
}

// ===========================================================================
// P0 — table_inv
// ===========================================================================

#[test]
fn p0_rejects_overlapping_regions_in_one_partition() {
    assert_eq!(
        with(|c| c.region(0, 5, P0_RAM, 0x800, true, UNPRIV_SAME, 102)),
        Reason::P0RegionOverlap
    );
}

#[test]
fn p0_rejects_misaligned_region() {
    assert_eq!(
        with(|c| c.t.base[1] = P0_RAM + 0x10),
        Reason::P0RegionMalformed
    );
}

#[test]
fn p0_rejects_non_power_of_two_size() {
    assert_eq!(with(|c| c.t.size[1] = 0x0C00), Reason::P0RegionMalformed);
}

#[test]
fn p0_rejects_region_at_the_4gib_top() {
    // base + size == 2^32: aligned and power-of-two, but wraps.
    assert_eq!(
        with(|c| c.region(0, 5, 0xFFFF_FFE0, 32, false, UNPRIV_SAME, 101)),
        Reason::P0RegionMalformed
    );
}

// ===========================================================================
// P1 — sharing
// ===========================================================================

#[test]
fn p1_rejects_memory_shared_outside_a_channel() {
    // Partition 1 maps partition 0's RAM (read-only, still a leak).
    assert_eq!(
        with(|c| c.region(1, 5, P0_RAM, RAM_SIZE, false, UNPRIV_SAME, 202)),
        Reason::P1SharedOutsideChannel
    );
}

#[test]
fn p1_rejects_reader_mapping_channel_writable() {
    assert_eq!(
        with(|c| c.t.writable[slot(1, 2)] = true),
        Reason::P1ReaderWritable
    );
}

#[test]
fn p1_rejects_channel_without_a_writer_mapping() {
    assert_eq!(
        with(|c| c.t.writable[slot(0, 2)] = false),
        Reason::P1NoWriterMapping
    );
}

#[test]
fn p1_rejects_third_partition_on_a_channel() {
    assert_eq!(
        with(|c| c.region(2, 0, CHAN, CHAN_SIZE, false, UNPRIV_SAME, 103)),
        Reason::P1NonEndpointOnChannel
    );
}

#[test]
fn p1_rejects_region_straddling_a_channel() {
    // Partition 0's channel mapping grows past the declared channel.
    assert_eq!(
        with(|c| c.t.size[slot(0, 2)] = 0x200),
        Reason::P1RegionStraddlesChannel
    );
}

#[test]
fn p1_rejects_writer_equal_to_reader() {
    assert_eq!(
        with(|c| c.ch.reader[0] = 0),
        Reason::P1ChannelWriterIsReader
    );
}

#[test]
fn p1_rejects_out_of_range_channel_endpoint() {
    assert_eq!(with(|c| c.ch.writer[0] = 7), Reason::P1ChannelPartition);
}

#[test]
fn p1_rejects_channel_count_above_maximum() {
    assert_eq!(
        with(|c| c.ch.count = MAX_CHANNELS as u32 + 1),
        Reason::P1ChannelCount
    );
}

#[test]
fn p1_rejects_zero_length_channel() {
    assert_eq!(with(|c| c.ch.size[0] = 0), Reason::P1ChannelRange);
}

#[test]
fn p1_rejects_channel_at_the_4gib_top() {
    assert_eq!(with(|c| c.ch.base[0] = 0xFFFF_FF00), Reason::P1ChannelRange);
}

// ===========================================================================
// P1 — common (kernel) mappings: gale's own gust_switch_renode tables
// ===========================================================================

const G_FLASH: u32 = 0x0000_0000;
const G_FLASH_SIZE: u32 = 0x0004_0000;
const G_DATA: u32 = 0x2000_0000;
const G_DATA_SIZE: u32 = 0x0000_8000;
const G_STACK: u32 = 0x2000_C000;
const G_STACK_SIZE: u32 = 0x0000_4000;
const G_SCRATCH: [u32; 3] = [0x2000_8000, 0x2000_8800, 0x2000_9000];
const G_SCRATCH_SIZE: u32 = 0x800;
const G_UART: u32 = 0x4001_3800;
const G_UART_SIZE: u32 = 0x100;

/// The region tables `os/gust/src/bin/gust_switch_renode.rs` builds: three
/// privileged partitions, each mapping FLASH (RO), DATA, STACK and the UART
/// (RW, common to all) plus its own scratch; the 4-window, 40-tick frame
/// over partitions [0, 1, 2, 0]. `kernel_unpriv` is the unprivileged code of
/// the writable common mappings: `UNPRIV_SAME` is what that binary builds
/// today (it uses `try_add_region`), `UNPRIV_NONE` is the kernel-only form.
/// The model declares the four common mappings as `KIND_COMMON`,
/// kernel-only for the writable ones. The image metadata is the region
/// extents (the ELF program headers are not parsed here).
fn gust_switch_renode(kernel_unpriv: u32) -> Cfg {
    let mut c = Cfg::empty();
    c.grant(900, KIND_COMMON, 0, G_FLASH, G_FLASH_SIZE, RX, RX);
    c.grant(901, KIND_COMMON, 0, G_DATA, G_DATA_SIZE, RWX, 0);
    c.grant(902, KIND_COMMON, 0, G_STACK, G_STACK_SIZE, RWX, 0);
    c.grant(903, KIND_COMMON, 0, G_UART, G_UART_SIZE, RWX, 0);
    for p in 0..3usize {
        c.region(p, 0, G_FLASH, G_FLASH_SIZE, false, UNPRIV_SAME, 900);
        c.region(p, 1, G_DATA, G_DATA_SIZE, true, kernel_unpriv, 901);
        c.region(p, 2, G_STACK, G_STACK_SIZE, true, kernel_unpriv, 902);
        c.region(
            p,
            3,
            G_SCRATCH[p],
            G_SCRATCH_SIZE,
            true,
            UNPRIV_SAME,
            910 + p as u32,
        );
        c.region(p, 4, G_UART, G_UART_SIZE, true, kernel_unpriv, 903);
        c.grant(
            910 + p as u32,
            KIND_MEMORY,
            p as u32,
            G_SCRATCH[p],
            G_SCRATCH_SIZE,
            RWX,
            RWX,
        );
        let k = p * MAX_SEGMENTS;
        c.img.unprivileged[p] = false;
        c.m.part_mode[p] = MODE_PRIVILEGED;
        c.img.seg_count[p] = 2;
        c.img.seg_addr[k] = G_FLASH;
        c.img.seg_size[k] = G_FLASH_SIZE;
        c.img.seg_exec[k] = true;
        c.img.seg_addr[k + 1] = G_DATA;
        c.img.seg_size[k + 1] = G_DATA_SIZE;
        c.img.seg_writable[k + 1] = true;
        c.img.stack_addr[p] = G_STACK;
        c.img.stack_size[p] = G_STACK_SIZE;
    }
    c.s.major_frame = 40;
    c.m.major_frame = 40;
    c.s.count = 4;
    for (w, p) in [0u32, 1, 2, 0].into_iter().enumerate() {
        c.s.offset[w] = 10 * w as u32;
        c.s.length[w] = 10;
        c.s.part[w] = p;
        c.pv.window_elem[w] = 920 + w as u32;
        c.grant(920 + w as u32, KIND_WINDOW, p, 10 * w as u32, 10, 0, 0);
    }
    c
}

#[test]
fn gust_switch_renode_tables_kernel_only_are_accepted() {
    assert_eq!(gust_switch_renode(UNPRIV_NONE).verdict(), Reason::Ok);
}

/// The same common regions with unprivileged write access — exactly what
/// the binary builds today — are rejected: an unprivileged tenant could
/// write kernel data shared with every partition.
#[test]
fn gust_switch_renode_tables_as_built_are_rejected() {
    assert_eq!(
        gust_switch_renode(UNPRIV_SAME).verdict(),
        Reason::P1CommonWritableUnprivileged
    );
}

#[test]
fn p1_rejects_sharing_through_two_different_common_grants() {
    let mut c = gust_switch_renode(UNPRIV_NONE);
    // Partition 1's DATA cites a second common grant with the same range.
    c.grant(904, KIND_COMMON, 0, G_DATA, G_DATA_SIZE, RWX, 0);
    c.pv.region_elem[slot(1, 1)] = 904;
    assert_eq!(c.verdict(), Reason::P1SharedOutsideChannel);
}

// ===========================================================================
// P2 — devices
// ===========================================================================

#[test]
fn p2_rejects_device_granted_to_two_partitions() {
    assert_eq!(
        with(|c| {
            c.dev.count = 2;
            c.dev.base[1] = UART;
            c.dev.size[1] = UART_SIZE;
            c.dev.part[1] = 0;
        }),
        Reason::P2DeviceShared
    );
}

#[test]
fn p2_rejects_region_over_another_partitions_device() {
    // The UART mapping moves from partition 1 to partition 0.
    assert_eq!(
        with(|c| {
            c.t.enabled[slot(1, 3)] = false;
            c.region(0, 5, UART, UART_SIZE, true, UNPRIV_SAME, 210);
        }),
        Reason::P2RegionOverOtherDevice
    );
}

#[test]
fn p2_rejects_device_its_partition_does_not_map() {
    assert_eq!(
        with(|c| c.t.enabled[slot(1, 3)] = false),
        Reason::P2DeviceUnmapped
    );
}

#[test]
fn p2_rejects_device_dropped_from_deviceset_but_mapped() {
    assert_eq!(with(|c| c.dev.count = 0), Reason::P2DeviceNotInDeviceSet);
}

/// The coupling control: the device is dropped from `DeviceSet` and mapped
/// in two partitions that both cite a COMMON grant covering it, so P1's
/// sharing rule is satisfied and an uncoupled P2 would have nothing to
/// check. The region over the model's device grant must cite THAT grant.
#[test]
fn p2_rejects_device_laundered_through_a_common_grant() {
    assert_eq!(
        with(|c| {
            c.dev.count = 0;
            c.grant(500, KIND_COMMON, 0, UART, UART_SIZE, RWX, 0);
            c.region(1, 3, UART, UART_SIZE, true, UNPRIV_NONE, 500);
            c.region(0, 5, UART, UART_SIZE, true, UNPRIV_NONE, 500);
        }),
        Reason::P2RegionDeviceNotCited
    );
}

/// Same drop, both partitions citing the device grant itself: memory
/// sharing outside a channel or common grant, caught first by P1.
#[test]
fn device_dropped_and_mapped_in_two_partitions_is_rejected() {
    assert_eq!(
        with(|c| {
            c.dev.count = 0;
            c.region(0, 5, UART, UART_SIZE, true, UNPRIV_SAME, 210);
        }),
        Reason::P1SharedOutsideChannel
    );
}

#[test]
fn p2_rejects_device_count_above_maximum() {
    assert_eq!(
        with(|c| c.dev.count = MAX_DEVICES as u32 + 1),
        Reason::P2DeviceCount
    );
}

#[test]
fn p2_rejects_zero_length_device() {
    assert_eq!(with(|c| c.dev.size[0] = 0), Reason::P2DeviceRange);
}

#[test]
fn p2_rejects_device_at_the_4gib_top() {
    assert_eq!(with(|c| c.dev.base[0] = 0xFFFF_FC00), Reason::P2DeviceRange);
}

#[test]
fn p2_rejects_out_of_range_device_partition() {
    assert_eq!(with(|c| c.dev.part[0] = 9), Reason::P2DevicePartition);
}

// ===========================================================================
// P3 — schedule
// ===========================================================================

#[test]
fn p3_rejects_overlapping_windows() {
    assert_eq!(with(|c| c.s.offset[1] = 499), Reason::P3WindowOverlap);
}

#[test]
fn p3_rejects_window_past_the_major_frame() {
    assert_eq!(with(|c| c.s.length[1] = 501), Reason::P3WindowPastFrame);
}

#[test]
fn p3_rejects_zero_major_frame() {
    assert_eq!(with(|c| c.s.major_frame = 0), Reason::P3FrameZero);
}

#[test]
fn p3_rejects_window_count_above_maximum() {
    assert_eq!(
        with(|c| c.s.count = MAX_WINDOWS as u32 + 1),
        Reason::P3WindowCount
    );
}

#[test]
fn p3_rejects_zero_length_window() {
    assert_eq!(with(|c| c.s.length[0] = 0), Reason::P3WindowEmpty);
}

#[test]
fn p3_rejects_out_of_range_window_partition() {
    assert_eq!(
        with(|c| c.s.part[0] = MAX_PARTITIONS as u32),
        Reason::P3WindowPartition
    );
}

// ===========================================================================
// P4 — image placement on the partition's own axis
// ===========================================================================

#[test]
fn p4_rejects_stack_outside_own_regions() {
    assert_eq!(
        with(|c| c.img.stack_addr[0] = P1_STACK),
        Reason::P4StackUnplaced
    );
}

#[test]
fn p4_rejects_writable_segment_in_read_only_region() {
    assert_eq!(
        with(|c| c.img.seg_writable[0] = true),
        Reason::P4SegUnplaced
    );
}

#[test]
fn p4_rejects_segment_spanning_past_its_region() {
    assert_eq!(
        with(|c| c.img.seg_size[0] = CODE_SIZE + 0x100),
        Reason::P4SegUnplaced
    );
}

#[test]
fn p4_rejects_unprivileged_stack_in_supervisor_only_region() {
    assert_eq!(
        with(|c| c.t.unpriv[slot(0, 4)] = UNPRIV_NONE),
        Reason::P4StackUnplaced
    );
}

#[test]
fn p4_rejects_unprivileged_stack_in_unprivileged_read_only_region() {
    assert_eq!(
        with(|c| c.t.unpriv[slot(0, 4)] = UNPRIV_RO),
        Reason::P4StackUnplaced
    );
}

#[test]
fn p4_rejects_unprivileged_writable_segment_in_unprivileged_read_only_region() {
    assert_eq!(
        with(|c| c.t.unpriv[slot(0, 1)] = UNPRIV_RO),
        Reason::P4SegUnplaced
    );
}

#[test]
fn p4_rejects_unprivileged_code_in_supervisor_only_region() {
    assert_eq!(
        with(|c| c.t.unpriv[slot(0, 0)] = UNPRIV_NONE),
        Reason::P4SegUnplaced
    );
}

/// The axis matters: the same supervisor-only stack region is fine for a
/// partition the MODEL declares privileged (and the image agrees).
#[test]
fn p4_privileged_partition_may_use_supervisor_only_stack() {
    let mut c = valid();
    c.t.unpriv[slot(0, 4)] = UNPRIV_NONE;
    c.img.unprivileged[0] = false;
    c.m.part_mode[0] = MODE_PRIVILEGED;
    assert_eq!(c.verdict(), Reason::Ok);
}

/// The escalation control: the model says unprivileged, the table side
/// claims privileged. P4 then checks the privileged axis and passes; P5
/// must not.
#[test]
fn p5_rejects_image_claiming_privilege_the_model_does_not_grant() {
    let mut c = valid();
    c.img.unprivileged[0] = false;
    assert!(c.consistent(), "stages M..P4 accept the privileged claim");
    assert_eq!(c.verdict(), Reason::P5PrivilegeMismatch);
}

#[test]
fn p5_rejects_image_claiming_unprivileged_against_privileged_model() {
    assert_eq!(
        with(|c| c.m.part_mode[0] = MODE_PRIVILEGED),
        Reason::P5PrivilegeMismatch
    );
}

#[test]
fn p5_rejects_partition_with_regions_the_model_does_not_declare() {
    assert_eq!(
        with(|c| c.m.part_mode[1] = MODE_NONE),
        Reason::P5PartitionModeMissing
    );
}

#[test]
fn p4_rejects_executable_segment_in_a_channel() {
    // Partition 0's text moved into the channel it writes (readable and
    // executable there under XN = 0, so placement alone would pass).
    assert_eq!(
        with(|c| {
            c.img.seg_addr[0] = CHAN;
            c.img.seg_size[0] = CHAN_SIZE;
        }),
        Reason::P4SegInChannel
    );
}

#[test]
fn p4_rejects_writable_segment_in_a_channel() {
    // Partition 0's data moved into the channel it writes.
    assert_eq!(
        with(|c| {
            c.img.seg_addr[1] = CHAN;
            c.img.seg_size[1] = CHAN_SIZE;
        }),
        Reason::P4SegInChannel
    );
}

#[test]
fn p4_rejects_reader_segment_in_a_channel() {
    // Partition 1's text placed in the channel partition 0 writes.
    assert_eq!(
        with(|c| {
            c.img.seg_addr[MAX_SEGMENTS] = CHAN;
            c.img.seg_size[MAX_SEGMENTS] = CHAN_SIZE;
        }),
        Reason::P4SegInChannel
    );
}

#[test]
fn p4_rejects_stack_inside_a_channel() {
    // Partition 0's stack moved into the channel it writes.
    assert_eq!(
        with(|c| {
            c.img.stack_addr[0] = CHAN;
            c.img.stack_size[0] = CHAN_SIZE;
        }),
        Reason::P4StackInChannel
    );
}

#[test]
fn p4_rejects_segment_count_above_maximum() {
    assert_eq!(
        with(|c| c.img.seg_count[0] = MAX_SEGMENTS as u32 + 1),
        Reason::P4SegCount
    );
}

#[test]
fn p4_rejects_zero_size_segment() {
    assert_eq!(with(|c| c.img.seg_size[1] = 0), Reason::P4SegEmpty);
}

#[test]
fn p4_rejects_image_without_a_stack() {
    assert_eq!(with(|c| c.img.stack_size[0] = 0), Reason::P4StackMissing);
}

// ===========================================================================
// P5 — containment
// ===========================================================================

/// The mandatory control: a table that is CONSISTENT (M and P0–P4 accept
/// it) but grants partition 0 more RAM than the model does.
#[test]
fn p5_rejects_consistent_table_wider_than_model() {
    let mut c = valid();
    let g = c.g(102);
    c.m.size[g] = RAM_SIZE / 2;
    assert!(c.consistent(), "the consistency stages alone admit it");
    assert_eq!(
        check_p5(&c.t, &c.dev, &c.s, &c.ch, &c.img, &c.m, &c.pv),
        Reason::P5RangeNotContained
    );
    assert_eq!(c.verdict(), Reason::P5RangeNotContained);
}

#[test]
fn p5_rejects_privileged_permission_wider_than_model() {
    assert_eq!(
        with(|c| {
            let g = c.g(102);
            c.m.perm[g] = RX;
        }),
        Reason::P5PermWider
    );
}

/// A supervisor-only region flipped to unprivileged access, against a
/// grant that allows no unprivileged access.
#[test]
fn p5_rejects_supervisor_only_region_opened_to_unprivileged() {
    let mut c = valid();
    c.t.unpriv[slot(0, 3)] = UNPRIV_SAME;
    assert!(
        c.consistent(),
        "nothing before P5 looks at this region's grant"
    );
    assert_eq!(c.verdict(), Reason::P5UnprivPermWider);
}

#[test]
fn p5_rejects_unprivileged_write_wider_than_model() {
    assert_eq!(
        with(|c| {
            let g = c.g(102);
            c.m.uperm[g] = RX;
        }),
        Reason::P5UnprivPermWider
    );
}

/// XN = 0 made explicit: a grant without X rejects, because the region IS
/// executable.
#[test]
fn p5_rejects_model_grant_without_execute_under_xn0() {
    assert_eq!(
        with(|c| {
            let g = c.g(102);
            c.m.perm[g] = PERM_R | PERM_W;
        }),
        Reason::P5PermWider
    );
}

#[test]
fn p5_rejects_missing_citation() {
    assert_eq!(with(|c| c.pv.region_elem[1] = 0), Reason::P5Uncited);
}

#[test]
fn p5_rejects_unknown_citation() {
    assert_eq!(
        with(|c| c.pv.region_elem[1] = 999),
        Reason::P5UnknownCitation
    );
}

#[test]
fn p5_rejects_citation_of_another_partitions_grant() {
    assert_eq!(
        with(|c| c.pv.region_elem[1] = 202),
        Reason::P5PartitionMismatch
    );
}

#[test]
fn p5_rejects_region_citing_a_window_grant() {
    assert_eq!(with(|c| c.pv.region_elem[1] = 301), Reason::P5KindMismatch);
}

#[test]
fn p5_rejects_device_citing_a_memory_grant() {
    assert_eq!(with(|c| c.pv.device_elem[0] = 202), Reason::P5KindMismatch);
}

#[test]
fn p5_rejects_device_window_wider_than_model() {
    assert_eq!(
        with(|c| {
            let g = c.g(210);
            c.m.size[g] = UART_SIZE / 2;
        }),
        Reason::P5RangeNotContained
    );
}

#[test]
fn p5_rejects_schedule_window_wider_than_model() {
    assert_eq!(
        with(|c| {
            let g = c.g(301);
            c.m.size[g] = 400;
        }),
        Reason::P5RangeNotContained
    );
}

#[test]
fn p5_rejects_major_frame_differing_from_model() {
    let mut c = valid();
    c.s.major_frame = 1_000_000;
    assert!(c.consistent(), "windows fit the larger frame");
    assert_eq!(c.verdict(), Reason::P5FrameMismatch);
}

#[test]
fn p5_rejects_undeclared_channel() {
    assert_eq!(
        with(|c| c.pv.channel_elem[0] = 0),
        Reason::P5ChannelUndeclared
    );
}

#[test]
fn p5_rejects_channel_citing_unknown_element() {
    assert_eq!(
        with(|c| c.pv.channel_elem[0] = 999),
        Reason::P5ChannelUndeclared
    );
}

#[test]
fn p5_rejects_channel_with_other_endpoints_than_model() {
    assert_eq!(
        with(|c| {
            let g = c.g(401);
            c.m.peer[g] = 2;
        }),
        Reason::P5ChannelEndpoints
    );
}

#[test]
fn p5_rejects_channel_citing_a_memory_grant() {
    assert_eq!(with(|c| c.pv.channel_elem[0] = 103), Reason::P5KindMismatch);
}
