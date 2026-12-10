//! Planted-input controls for os/gust's I-ISO section rename (gale#586 item 12).
//!
//! build.rs renames `.data` to `.iso_stale_data` in the two committed repro-757
//! objects so iso_contain.x can pin it, then runs the synth#746-class `run`
//! guard on the result. Both used to sit behind an external objcopy and were
//! skipped when none was found. The rename is now pure Rust
//! (os/gust/build_secname.rs), compiled here a second time from the same file.
//! The positive controls run it on the committed objects; every planted bad
//! input must be an Err, never a renamed object.
#![allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]
#![allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]

#[path = "../../../os/gust/build_secname.rs"]
mod build_secname;
#[path = "../../../os/gust/build_syms.rs"]
mod build_syms;

use build_secname::{rename_section, section_names};
use build_syms::missing_text_symbols;
use std::path::{Path, PathBuf};

/// The two objects build.rs renames, and the names it uses.
const ISO_OBJS: &[&str] = &[
    "drivers/os-node/repro-757/os-tl-buggy.o",
    "drivers/os-node/repro-757/os-tl-fixed.o",
];
const FROM: &str = ".data";
const TO: &str = ".iso_stale_data";

fn read(rel: &str) -> Vec<u8> {
    let p: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn rd16(b: &[u8], o: usize) -> usize {
    u16::from_le_bytes([b[o], b[o + 1]]) as usize
}
fn rd32(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}
fn wr32(b: &mut [u8], o: usize, v: usize) {
    b[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes());
}

/// Independent (test-side) view of the section headers: (header offset of
/// section i, file offset of the section-name table).
fn shdr(b: &[u8], i: usize) -> usize {
    rd32(b, 32) + i * rd16(b, 46)
}
fn shstr_off(b: &[u8]) -> usize {
    rd32(b, shdr(b, rd16(b, 50)) + 16)
}
/// Test-side name of section i.
fn name(b: &[u8], i: usize) -> String {
    let s = shstr_off(b) + rd32(b, shdr(b, i));
    let len = b[s..].iter().position(|&c| c == 0).unwrap();
    String::from_utf8(b[s..s + len].to_vec()).unwrap()
}
/// Test-side index of the one section named `n`. Panics if absent, so a plant
/// is never silently a no-op.
fn index_of(b: &[u8], n: &str) -> usize {
    let hits: Vec<usize> = (0..rd16(b, 48)).filter(|&i| name(b, i) == n).collect();
    assert_eq!(hits.len(), 1, "expected exactly one section named {n}");
    hits[0]
}
/// Section i's (sh_offset, sh_size) bytes.
fn contents(b: &[u8], i: usize) -> &[u8] {
    let h = shdr(b, i);
    let (o, s) = (rd32(b, h + 16), rd32(b, h + 20));
    &b[o..o + s]
}

/// Positive control: on both committed objects the rename succeeds, the result
/// has zero `.data`, exactly one `.iso_stale_data` at `.data`'s old index with
/// the same header fields (other than sh_name) and the same contents, every
/// other section keeps its name, and `run` is a defined text symbol, which is
/// exactly what build.rs then checks.
#[test]
fn control_committed_objects_rename_and_keep_run() {
    for obj in ISO_OBJS {
        let src = read(obj);
        let before = section_names(&src).unwrap_or_else(|e| panic!("{obj}: {e}"));
        let data = index_of(&src, FROM);
        let out = rename_section(&src, FROM, TO).unwrap_or_else(|e| panic!("{obj}: {e}"));
        let after = section_names(&out).unwrap();
        assert_eq!(before.len(), after.len(), "{obj}: section count");
        assert_eq!(after.iter().filter(|n| *n == FROM).count(), 0, "{obj}");
        assert_eq!(after.iter().filter(|n| *n == TO).count(), 1, "{obj}");
        for (i, (b, a)) in before.iter().zip(&after).enumerate() {
            if i == data {
                assert_eq!(a, TO, "{obj}: renamed section");
            } else {
                assert_eq!(a, b, "{obj}: section {i} must keep its name");
            }
            // Test-side reading agrees with the module's.
            assert_eq!(&name(&out, i), a, "{obj}: section {i}");
        }
        // Same header apart from sh_name, same bytes.
        let (hs, ho) = (shdr(&src, data), shdr(&out, data));
        assert_eq!(src[hs + 4..hs + 40], out[ho + 4..ho + 40], "{obj}: header");
        assert_eq!(
            contents(&src, data),
            contents(&out, data),
            "{obj}: contents"
        );
        assert_eq!(
            contents(&src, data).len(),
            0x34,
            "{obj}: .data is the 0x34-byte segment block"
        );
        let missing = missing_text_symbols(&out, &["run"]).unwrap();
        assert!(
            missing.is_empty(),
            "{obj}: run must be a defined text symbol"
        );
    }
}

/// Planted: no section named `.data` (its name bytes changed to `.dbta`).
#[test]
fn planted_no_data_section_is_refused() {
    for obj in ISO_OBJS {
        let mut b = read(obj);
        let i = index_of(&b, FROM);
        let s = shstr_off(&b) + rd32(&b, shdr(&b, i));
        b[s + 2] = b'b';
        assert_eq!(name(&b, i), ".dbta");
        let r = rename_section(&b, FROM, TO);
        assert!(r.is_err(), "{obj}: no .data must be an error, got Ok");
    }
}

/// Planted: two sections named `.data` (`.bss` pointed at `.data`'s name).
#[test]
fn planted_two_data_sections_are_refused() {
    for obj in ISO_OBJS {
        let mut b = read(obj);
        let (d, s) = (index_of(&b, FROM), index_of(&b, ".bss"));
        let n = rd32(&b, shdr(&b, d));
        let h = shdr(&b, s);
        wr32(&mut b, h, n);
        assert_eq!(name(&b, s), FROM);
        let r = rename_section(&b, FROM, TO);
        assert!(r.is_err(), "{obj}: two .data must be an error, got Ok");
    }
}

/// Planted: `.data`'s name is the TAIL of `.rel.data` in the section-name table
/// (the string-sharing a linker or assembler may emit). An in-place overwrite of
/// those bytes would rename `.rel.data` too. The rename never rewrites existing
/// name bytes, so this input is HANDLED, not refused: `.data` is renamed and
/// `.rel.data` keeps its name. The plant is checked to really share the bytes.
#[test]
fn planted_tail_shared_rel_data_keeps_its_name() {
    for obj in ISO_OBJS {
        let mut b = read(obj);
        let (d, r) = (index_of(&b, FROM), index_of(&b, ".rel.text"));
        let base = shstr_off(&b);
        let rn = rd32(&b, shdr(&b, r));
        b[base + rn..base + rn + 9].copy_from_slice(b".rel.data");
        let h = shdr(&b, d);
        wr32(&mut b, h, rn + 4);
        assert_eq!(name(&b, r), ".rel.data");
        assert_eq!(name(&b, d), FROM);
        assert_eq!(
            rd32(&b, shdr(&b, d)) + 5,
            rd32(&b, shdr(&b, r)) + 9,
            "{obj}: the plant must make the two names share their last bytes"
        );
        let before = section_names(&b).unwrap();
        let out = rename_section(&b, FROM, TO).unwrap_or_else(|e| panic!("{obj}: {e}"));
        let after = section_names(&out).unwrap();
        assert_eq!(
            after[r], ".rel.data",
            "{obj}: the tail-sharing name must survive"
        );
        assert_eq!(after[d], TO, "{obj}");
        assert_eq!(after.iter().filter(|n| *n == FROM).count(), 0, "{obj}");
        for i in (0..before.len()).filter(|&i| i != d) {
            assert_eq!(after[i], before[i], "{obj}: section {i}");
        }
    }
}

/// Planted: a section is already named `.iso_stale_data` (renaming twice), and
/// `.data` asked to become a name holding a NUL or an empty one.
#[test]
fn planted_name_clashes_are_refused() {
    for obj in ISO_OBJS {
        let src = read(obj);
        let once = rename_section(&src, FROM, TO).unwrap();
        assert!(
            rename_section(&once, FROM, TO).is_err(),
            "{obj}: no .data left"
        );
        assert!(
            rename_section(&once, ".bss", TO).is_err(),
            "{obj}: {TO} already exists"
        );
        assert!(rename_section(&src, FROM, "").is_err(), "{obj}: empty name");
        assert!(
            rename_section(&src, FROM, ".a\0b").is_err(),
            "{obj}: NUL in name"
        );
        assert!(
            rename_section(&src, ".shstrtab", ".x").is_err(),
            "{obj}: the name table itself"
        );
    }
}

/// Planted: truncated, non-ELF, wrong-class, wrong-endian, wrong-type and
/// broken-header bytes are an error, never a renamed object.
#[test]
fn planted_malformed_bytes_are_refused() {
    let good = read(ISO_OBJS[0]);
    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        (
            "non-ELF text",
            b"this is not an object file at all, just bytes".to_vec(),
        ),
        ("ELF header only", good[..52].to_vec()),
        ("first half", good[..good.len() / 2].to_vec()),
        ("last byte cut", good[..good.len() - 1].to_vec()),
    ];
    let mut plant = |what: &'static str, f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good.clone();
        f(&mut b);
        cases.push((what, b));
    };
    plant("ELFCLASS64", &|b| b[4] = 2);
    plant("big-endian", &|b| b[5] = 2);
    plant("ET_EXEC", &|b| b[16] = 2);
    plant("e_shentsize 39", &|b| b[46] = 39);
    plant("e_shnum 0", &|b| b[48..50].copy_from_slice(&[0, 0]));
    plant("e_shstrndx SHN_XINDEX", &|b| {
        b[50..52].copy_from_slice(&[0xff, 0xff])
    });
    plant("e_shstrndx 0", &|b| b[50..52].copy_from_slice(&[0, 0]));
    plant("e_shoff past the end", &|b| {
        let l = b.len();
        wr32(b, 32, l);
    });
    plant("e_shstrndx names .symtab (not STRTAB)", &|b| {
        b[50..52].copy_from_slice(&[3, 0]);
    });
    plant("name table past the end", &|b| {
        let h = shdr(b, rd16(b, 50));
        let l = b.len();
        wr32(b, h + 16, l);
    });
    plant("a section name past the table", &|b| {
        let i = index_of(b, ".text");
        let h = shdr(b, i);
        wr32(b, h, 0x7fff_0000);
    });
    plant("name table without a final NUL", &|b| {
        let h = shdr(b, rd16(b, 50));
        let s = rd32(b, h + 20);
        wr32(b, h + 20, s - 1);
    });
    for (what, b) in cases {
        let r = rename_section(&b, FROM, TO);
        assert!(
            r.is_err(),
            "{what}: malformed input must be an error, got Ok"
        );
    }
}
