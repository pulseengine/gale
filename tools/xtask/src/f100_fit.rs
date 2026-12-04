//! The F100 IO-path image fits the 4,096 B RAM window: `cargo xtask f100-fit` (gale#573).
//!
//! gust_f100_failsafe is the purpose build of the IO path that has to fit the
//! 4,096 B window on the 6X-RT's F100. This gate:
//!
//! 1. links the image with feature `fit-overbudget` (a planted 4,096 B static)
//!    and requires the link to FAIL with the text of f100-failsafe-4k.x's ASSERT.
//!    A successful link, or a failure for any other reason, is red: the ASSERT
//!    must be shown to bite on every run, not assumed to;
//! 2. links the real image (the same ASSERT applies, with the declared stack
//!    reserve) and reads its ELF section headers;
//! 3. prints .vector_table/.text/.rodata/.data/.bss/.uninit, and fails if the
//!    static RAM (.data + .bss + .uninit) exceeds 4,096 B.
//!
//! What it does NOT measure: stack depth (the reserve in the linker script is
//! declared, not measured), heap (there is none), or anything at run time. The
//! 4,096 B here is the F100 RAM window for this image; it is a different
//! quantity from a wasm linear-memory size. It runs at the end of
//! `cargo xtask renode-elfs`, so the job that builds the Renode images runs it.

use std::path::Path;
use std::process::Command;

pub const BIN: &str = "gust_f100_failsafe";
pub const BUDGET: u64 = 4096;
/// The ASSERT message of os/gust/f100-failsafe-4k.x, required in the planted link failure.
pub const ASSERT_TEXT: &str = "plus the declared stack reserve do not fit the 4096 B window";
const TARGET: &str = "thumbv7m-none-eabi";
const TARGET_DIR: &str = "target/renode";

/// One ELF section: (name, size).
pub type Section = (String, u64);

fn u16_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as u64).ok_or_else(|| format!("ELF truncated at {o}"))
}

fn u32_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as u64)
        .ok_or_else(|| format!("ELF truncated at {o}"))
}

/// The section names and sizes of a little-endian ELF32 file.
pub fn sections(b: &[u8]) -> Result<Vec<Section>, String> {
    if b.len() < 52 || &b[0..4] != b"\x7fELF" || b[4] != 1 || b[5] != 1 {
        return Err("not a little-endian ELF32 file".into());
    }
    let shoff = u32_at(b, 32)? as usize;
    let shentsize = u16_at(b, 46)? as usize;
    let shnum = u16_at(b, 48)? as usize;
    let shstrndx = u16_at(b, 50)? as usize;
    if shentsize < 40 || shnum == 0 || shstrndx >= shnum {
        return Err(format!("bad section header table (entsize {shentsize}, count {shnum}, strndx {shstrndx})"));
    }
    let sh = |i: usize| shoff + i * shentsize;
    let str_off = u32_at(b, sh(shstrndx) + 16)? as usize;
    let mut out = Vec::new();
    for i in 0..shnum {
        let name_off = str_off + u32_at(b, sh(i))? as usize;
        let end = b.get(name_off..).and_then(|s| s.iter().position(|&c| c == 0)).ok_or("section name out of range")?;
        let name = String::from_utf8_lossy(&b[name_off..name_off + end]).into_owned();
        out.push((name, u32_at(b, sh(i) + 20)?));
    }
    Ok(out)
}

/// Size of the named section, 0 if absent.
pub fn size_of(secs: &[Section], name: &str) -> u64 {
    secs.iter().filter(|(n, _)| n == name).map(|(_, s)| *s).sum()
}

/// Static RAM: .data + .bss + .uninit.
pub fn static_ram(secs: &[Section]) -> u64 {
    size_of(secs, ".data") + size_of(secs, ".bss") + size_of(secs, ".uninit")
}

/// The verdict on a section list: Ok(static bytes) if it fits, Err(reason) if not.
pub fn verdict(secs: &[Section]) -> Result<u64, String> {
    if size_of(secs, ".text") == 0 || !secs.iter().any(|(n, _)| n == ".vector_table") {
        return Err("no .text or no .vector_table: not the gust image".into());
    }
    let ram = static_ram(secs);
    if ram > BUDGET {
        Err(format!("static RAM {ram} B exceeds the {BUDGET} B window"))
    } else {
        Ok(ram)
    }
}

fn build(repo: &Path, features: &str) -> std::io::Result<std::process::Output> {
    Command::new("cargo")
        .current_dir(repo.join(crate::renode_elfs::BENCH))
        .args(["build", "--locked", "--release", "--target-dir", TARGET_DIR, "--no-default-features"])
        .args(["--features", features, "--bin", BIN])
        .output()
}

pub fn run(repo: &Path) -> i32 {
    // 1. The planted over-budget image must fail on the fit ASSERT.
    eprintln!("f100-fit: linking the planted over-budget image (must fail on the fit ASSERT)");
    match build(repo, "target-f100,fit-overbudget") {
        Ok(o) => {
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            if o.status.success() {
                eprintln!("f100-fit: FAIL -- the over-budget image linked; the fit ASSERT did not bite");
                return 1;
            }
            if !text.contains(ASSERT_TEXT) {
                eprintln!("f100-fit: FAIL -- the over-budget link failed, but not on the fit ASSERT:\n{text}");
                return 1;
            }
            println!("f100-fit: control: the over-budget image is refused by the fit ASSERT");
        }
        Err(e) => {
            eprintln!("f100-fit: cannot run cargo: {e}");
            return 3;
        }
    }
    // 2. The real image.
    match build(repo, "target-f100") {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            eprintln!(
                "f100-fit: FAIL -- {BIN} did not link:\n{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            return 1;
        }
        Err(e) => {
            eprintln!("f100-fit: cannot run cargo: {e}");
            return 3;
        }
    }
    let elf = repo.join(crate::renode_elfs::BENCH).join(TARGET_DIR).join(TARGET).join("release").join(BIN);
    let bytes = match std::fs::read(&elf) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("f100-fit: cannot read {}: {e}", elf.display());
            return 3;
        }
    };
    let secs = match sections(&bytes) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("f100-fit: {}: {e}", elf.display());
            return 3;
        }
    };
    // 3. Report and verdict.
    for name in [".vector_table", ".text", ".rodata", ".data", ".bss", ".uninit"] {
        println!("f100-fit: {name:<14} {:>6} B", size_of(&secs, name));
    }
    match verdict(&secs) {
        Ok(ram) => {
            println!("f100-fit: PASS -- static RAM {ram} B of the {BUDGET} B window (stack reserve declared in f100-failsafe-4k.x, not measured)");
            0
        }
        Err(e) => {
            eprintln!("f100-fit: FAIL -- {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(v: &[(&str, u64)]) -> Vec<Section> {
        v.iter().map(|(n, s)| (n.to_string(), *s)).collect()
    }

    #[test]
    fn fits_at_exactly_the_budget() {
        let s = secs(&[(".vector_table", 1024), (".text", 6000), (".data", 96), (".bss", 4000), (".uninit", 0)]);
        assert_eq!(verdict(&s), Ok(4096));
    }

    #[test]
    fn one_byte_over_fails() {
        let s = secs(&[(".vector_table", 1024), (".text", 6000), (".data", 97), (".bss", 4000)]);
        assert!(verdict(&s).is_err());
    }

    #[test]
    fn uninit_counts() {
        let s = secs(&[(".vector_table", 1024), (".text", 1), (".uninit", 4097)]);
        assert!(verdict(&s).is_err());
    }

    #[test]
    fn text_and_rodata_do_not_count_as_ram() {
        let s = secs(&[(".vector_table", 1024), (".text", 100_000), (".rodata", 9000), (".bss", 8)]);
        assert_eq!(verdict(&s), Ok(8));
    }

    #[test]
    fn a_non_image_is_refused_not_passed() {
        assert!(verdict(&secs(&[(".bss", 8)])).is_err());
        assert!(verdict(&secs(&[])).is_err());
    }

    /// A hand-built ELF32 with a .shstrtab, .text, .vector_table and an oversized .bss.
    fn elf(bss: u32) -> Vec<u8> {
        let names = b"\0.shstrtab\0.text\0.vector_table\0.bss\0";
        let mut b = vec![0u8; 52];
        b[0..4].copy_from_slice(b"\x7fELF");
        b[4] = 1;
        b[5] = 1;
        let str_off = b.len() as u32;
        b.extend_from_slice(names);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        let shoff = b.len() as u32;
        // (name offset, size): null, .shstrtab, .text, .vector_table, .bss
        let hdrs: [(u32, u32); 5] = [(0, 0), (1, names.len() as u32), (11, 64), (17, 1024), (31, bss)];
        for (i, (n, s)) in hdrs.iter().enumerate() {
            let mut h = [0u8; 40];
            h[0..4].copy_from_slice(&n.to_le_bytes());
            if i == 1 {
                h[16..20].copy_from_slice(&str_off.to_le_bytes());
            }
            h[20..24].copy_from_slice(&s.to_le_bytes());
            b.extend_from_slice(&h);
        }
        b[32..36].copy_from_slice(&shoff.to_le_bytes());
        b[46..48].copy_from_slice(&40u16.to_le_bytes());
        b[48..50].copy_from_slice(&5u16.to_le_bytes());
        b[50..52].copy_from_slice(&1u16.to_le_bytes());
        b
    }

    #[test]
    fn elf_sections_are_read() {
        let s = sections(&elf(8)).unwrap();
        assert_eq!(size_of(&s, ".bss"), 8);
        assert_eq!(size_of(&s, ".text"), 64);
        assert_eq!(verdict(&s), Ok(8));
    }

    #[test]
    fn planted_oversized_elf_fails() {
        let s = sections(&elf(4097)).unwrap();
        assert!(verdict(&s).is_err());
    }

    #[test]
    fn not_an_elf_is_an_error() {
        assert!(sections(b"not an elf at all, just some bytes padded out to length 52+").is_err());
    }
}
