//! Planted-input controls for os/gust's synth#746-class symbol-presence guard
//! (gale#586 item 1).
//!
//! The guard runs in os/gust/build.rs, which builds for thumbv7m and has no host
//! tests, so the guard's pure ELF32 reader is compiled here a second time from
//! the same file. The positive controls run the guard's real required lists on
//! the committed objects build.rs guards; each planted case must make the guard
//! fail (an Err or a non-empty missing list), never pass.
#![allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]
#![allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]

#[path = "../../../os/gust/build_syms.rs"]
mod build_syms;

use build_syms::{defined_text_symbols, missing_text_symbols};
use std::path::{Path, PathBuf};

/// The exec-provider object and build.rs's required list for it.
const EXEC_OBJ: &str = "drivers/os-node/exec-cm3.o";
const EXEC_REQ: &[&str] = &["exec_admit", "exec_poll_round", "exec_state"];
/// The two I-ISO objects (guarded after build_secname.rs renames .data, which does not
/// touch the symbol table) and their required list.
const ISO_OBJS: &[&str] = &[
    "drivers/os-node/repro-757/os-tl-buggy.o",
    "drivers/os-node/repro-757/os-tl-fixed.o",
];
const ISO_REQ: &[&str] = &["run"];
/// The WCET object and its required list.
const WCET_OBJ: &str = "drivers/os-node/repro-757/os-tl-fixed.o";
const WCET_REQ: &[&str] = &["gust:os/time@0.1.0#deadline", "gust:os/time@0.1.0#elapsed"];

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

/// Independent (test-side) lookup: (offset of the symbol entry named `name`,
/// file offset of its section's header). Panics if absent, so a plant is never
/// silently a no-op.
fn locate(b: &[u8], name: &str) -> (usize, usize) {
    let (shoff, shentsize, shnum) = (rd32(b, 32), rd16(b, 46), rd16(b, 48));
    let symtab = (0..shnum)
        .find(|&i| rd32(b, shoff + i * shentsize + 4) == 2)
        .expect(".symtab");
    let sh = shoff + symtab * shentsize;
    let (sym_off, sym_size, strtab) = (rd32(b, sh + 16), rd32(b, sh + 20), rd32(b, sh + 24));
    let str_off = rd32(b, shoff + strtab * shentsize + 16);
    for k in 0..sym_size / 16 {
        let e = sym_off + k * 16;
        let n = str_off + rd32(b, e);
        let len = b[n..].iter().position(|&c| c == 0).unwrap();
        if &b[n..n + len] == name.as_bytes() {
            let shndx = rd16(b, e + 14);
            return (e, shoff + shndx * shentsize);
        }
    }
    panic!("symbol {name} not in the object; the plant would be a no-op");
}

fn guarded() -> Vec<(&'static str, &'static [&'static str])> {
    let mut v: Vec<(&str, &[&str])> = vec![(EXEC_OBJ, EXEC_REQ)];
    v.extend(ISO_OBJS.iter().map(|o| (*o, ISO_REQ)));
    v.push((WCET_OBJ, WCET_REQ));
    v
}

/// Positive control: the guard passes on every committed object with build.rs's
/// real required list.
#[test]
fn control_committed_objects_pass() {
    for (obj, req) in guarded() {
        let missing =
            missing_text_symbols(&read(obj), req).unwrap_or_else(|e| panic!("{obj}: {e}"));
        assert!(
            missing.is_empty(),
            "{obj}: guard must pass on the committed object, missing {missing:?}"
        );
    }
}

/// Planted: a required name the object does not have.
#[test]
fn planted_absent_name_fails() {
    for (obj, req) in guarded() {
        let mut r = req.to_vec();
        r.push("synth746_dropped_fn");
        let missing = missing_text_symbols(&read(obj), &r).unwrap();
        assert_eq!(missing, vec!["synth746_dropped_fn".to_owned()], "{obj}");
    }
}

/// Planted: each required symbol in turn made undefined (st_shndx = SHN_UNDEF).
#[test]
fn planted_undefined_symbol_fails() {
    for (obj, req) in guarded() {
        for name in req {
            let mut b = read(obj);
            let (e, _) = locate(&b, name);
            b[e + 14] = 0;
            b[e + 15] = 0;
            let missing = missing_text_symbols(&b, req).unwrap();
            assert_eq!(
                missing,
                vec![(*name).to_owned()],
                "{obj}: undefined {name} must fail"
            );
        }
    }
}

/// Planted: the required symbol's section loses SHF_EXECINSTR, so the symbol is
/// a data symbol and must not count.
#[test]
fn planted_non_exec_section_fails() {
    for (obj, req) in guarded() {
        for name in req {
            let mut b = read(obj);
            let (_, shdr) = locate(&b, name);
            assert_ne!(
                b[shdr + 8] & 0x4,
                0,
                "{obj}: {name}'s section must start executable"
            );
            b[shdr + 8] &= !0x4;
            let missing = missing_text_symbols(&b, req).unwrap();
            assert!(
                missing.iter().any(|m| m == name),
                "{obj}: {name} in a non-exec section must fail"
            );
        }
    }
}

/// Planted: the symbol made WEAK (nm `W`, not `T`/`t`) fails, matching nm.
#[test]
fn planted_weak_symbol_fails() {
    let mut b = read(EXEC_OBJ);
    let (e, _) = locate(&b, "exec_admit");
    b[e + 12] = (2 << 4) | (b[e + 12] & 0xf);
    assert_eq!(
        missing_text_symbols(&b, EXEC_REQ).unwrap(),
        vec!["exec_admit".to_owned()]
    );
}

/// Planted: truncated, non-ELF, wrong-class and symtab-less bytes are an error,
/// never a pass (the old guard skipped on such inputs).
#[test]
fn planted_malformed_bytes_error() {
    let good = read(EXEC_OBJ);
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
    let mut elf64 = good.clone();
    elf64[4] = 2;
    cases.push(("ELFCLASS64", elf64));
    let mut be = good.clone();
    be[5] = 2;
    cases.push(("big-endian", be));
    let mut nosym = good.clone();
    let (shoff, shentsize, shnum) = (rd32(&good, 32), rd16(&good, 46), rd16(&good, 48));
    for i in 0..shnum {
        let t = shoff + i * shentsize + 4;
        if rd32(&good, t) == 2 {
            nosym[t] = 1; // SHT_PROGBITS
        }
    }
    cases.push(("no .symtab", nosym));
    for (what, b) in cases {
        let r = missing_text_symbols(&b, EXEC_REQ);
        assert!(
            r.is_err(),
            "{what}: malformed input must be an error, got {r:?}"
        );
    }
}

/// The reader's full defined-text set for an object, one name per line, for
/// the local equivalence check against `llvm-nm` (run with --ignored --nocapture).
#[test]
#[ignore = "prints the defined-text sets for a manual nm comparison"]
fn print_defined_text_sets() {
    for obj in [EXEC_OBJ, ISO_OBJS[0], ISO_OBJS[1]] {
        let mut s = defined_text_symbols(&read(obj)).unwrap();
        s.sort();
        for n in s {
            println!("{obj}\t{n}");
        }
    }
}
