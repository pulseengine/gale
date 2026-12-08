//! The F100 IO-path image fits the 4,096 B RAM window: `cargo xtask f100-fit` (gale#573).
//!
//! gust_f100_failsafe is the purpose build of the IO path that has to fit the
//! 4,096 B window, 0x2000_0000..0x2000_1000, on the 6X-RT's F100. This gate:
//!
//! 1. links the image with each planted static and requires the link to FAIL
//!    with the text of f100-failsafe-4k.x's ASSERT: `fit-overbudget` (4,096 B,
//!    the whole window) and `fit-reserve-plant` (3,073 B, one byte over
//!    4,096 - F100_STACK_RESERVE, so it fails only because the reserve is
//!    counted). A successful link, or a failure for any other reason, is red;
//! 2. links the real image and reads its ELF section headers and symbol table;
//! 3. counts every RAM section by its FLAGS, not its name: allocated and
//!    (writable or NOBITS), non-empty. Each must lie inside the window, and
//!    their total must not exceed 4,096 - F100_STACK_RESERVE, the reserve read
//!    from the image's own symbol, so the limit is the ASSERT's limit.
//!    `_stack_start` must be the window's top.
//!
//! 4. builds the BENCH variant (feature `bench-vldiscovery`: STM32VLDISCOVERY
//!    pins, 500,000 baud IO link) and holds it to the same verdict, then prints
//!    its sha256 and the whole ELF as base64 on one line,
//!    `bench-elf-b64 <sha256>: <base64>`, so a CI log carries exactly the bytes
//!    CI built. The ELF is not committed. Bytes are reproducible only for the
//!    same toolchain and host triple; nothing here claims more.
//!
//! What it does NOT measure: stack depth (the reserve is declared, not
//! measured), heap (there is none), or anything at run time. The 4,096 B here
//! is this image's RAM window; it is a different quantity from a wasm
//! linear-memory size. It runs at the end of `cargo xtask renode-elfs`, so the
//! job that builds the Renode images runs it.

use std::path::Path;
use std::process::Command;

pub const BIN: &str = "gust_f100_failsafe";
pub const WINDOW_START: u64 = 0x2000_0000;
pub const WINDOW_LEN: u64 = 4096;
/// The ASSERT message of os/gust/f100-failsafe-4k.x, required in each planted link failure.
pub const ASSERT_TEXT: &str = "plus the declared stack reserve do not fit the 4096 B window";
/// The planted controls: (cargo feature, static bytes).
pub const PLANTS: &[(&str, u64)] = &[("fit-overbudget", 4096), ("fit-reserve-plant", 3073)];
const TARGET: &str = "thumbv7m-none-eabi";
const TARGET_DIR: &str = "target/renode";

const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHT_SYMTAB: u64 = 2;
const SHT_NOBITS: u64 = 8;

/// One ELF section header, the fields this gate reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub kind: u64,
    pub flags: u64,
    pub addr: u64,
    pub size: u64,
}

impl Section {
    /// Occupies RAM at run time: allocated, and writable or NOBITS, non-empty.
    pub fn is_ram(&self) -> bool {
        self.size > 0 && self.flags & SHF_ALLOC != 0 && (self.flags & SHF_WRITE != 0 || self.kind == SHT_NOBITS)
    }
}

fn u16_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as u64).ok_or_else(|| format!("ELF truncated at {o}"))
}

fn u32_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as u64)
        .ok_or_else(|| format!("ELF truncated at {o}"))
}

fn cstr(b: &[u8], o: usize) -> Result<String, String> {
    let end = b.get(o..).and_then(|s| s.iter().position(|&c| c == 0)).ok_or("string out of range")?;
    Ok(String::from_utf8_lossy(&b[o..o + end]).into_owned())
}

fn headers(b: &[u8]) -> Result<(usize, usize, usize, usize), String> {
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
    Ok((shoff, shentsize, shnum, shstrndx))
}

/// The section headers of a little-endian ELF32 file.
pub fn sections(b: &[u8]) -> Result<Vec<Section>, String> {
    let (shoff, shentsize, shnum, shstrndx) = headers(b)?;
    let sh = |i: usize| shoff + i * shentsize;
    let str_off = u32_at(b, sh(shstrndx) + 16)? as usize;
    let mut out = Vec::new();
    for i in 0..shnum {
        out.push(Section {
            name: cstr(b, str_off + u32_at(b, sh(i))? as usize)?,
            kind: u32_at(b, sh(i) + 4)?,
            flags: u32_at(b, sh(i) + 8)?,
            addr: u32_at(b, sh(i) + 12)?,
            size: u32_at(b, sh(i) + 20)?,
        });
    }
    Ok(out)
}

/// The value of the named symbol in the ELF's .symtab, if present.
pub fn symbol(b: &[u8], want: &str) -> Result<Option<u64>, String> {
    let (shoff, shentsize, shnum, _) = headers(b)?;
    let sh = |i: usize| shoff + i * shentsize;
    for i in 0..shnum {
        if u32_at(b, sh(i) + 4)? != SHT_SYMTAB {
            continue;
        }
        let (off, size) = (u32_at(b, sh(i) + 16)? as usize, u32_at(b, sh(i) + 20)? as usize);
        let strtab = u32_at(b, sh(i) + 24)? as usize;
        let str_off = u32_at(b, sh(strtab) + 16)? as usize;
        for k in 0..size / 16 {
            let e = off + k * 16;
            if cstr(b, str_off + u32_at(b, e)? as usize)? == want {
                return Ok(Some(u32_at(b, e + 4)?));
            }
        }
    }
    Ok(None)
}

/// Size of the named section, 0 if absent (reporting only; the verdict uses flags).
pub fn size_of(secs: &[Section], name: &str) -> u64 {
    secs.iter().filter(|s| s.name == name).map(|s| s.size).sum()
}

/// The verdict: Ok(static RAM bytes) if every RAM section lies in the window,
/// the stack starts at its top, and the total fits 4,096 - reserve.
pub fn verdict(secs: &[Section], reserve: Option<u64>, stack_start: Option<u64>) -> Result<u64, String> {
    if size_of(secs, ".text") == 0 || !secs.iter().any(|s| s.name == ".vector_table") {
        return Err("no .text or no .vector_table: not the gust image".into());
    }
    let reserve = reserve.ok_or("no F100_STACK_RESERVE symbol: not linked with f100-failsafe-4k.x")?;
    if reserve >= WINDOW_LEN {
        return Err(format!("stack reserve {reserve} B leaves no room in the {WINDOW_LEN} B window"));
    }
    if stack_start != Some(WINDOW_START + WINDOW_LEN) {
        return Err(format!("_stack_start is {stack_start:x?}, not the window top {:#x}", WINDOW_START + WINDOW_LEN));
    }
    let mut ram = 0;
    for s in secs.iter().filter(|s| s.is_ram()) {
        if s.addr < WINDOW_START || s.addr + s.size > WINDOW_START + WINDOW_LEN {
            return Err(format!("RAM section {} at {:#x}+{} lies outside the window", s.name, s.addr, s.size));
        }
        ram += s.size;
    }
    let budget = WINDOW_LEN - reserve;
    if ram > budget {
        Err(format!("static RAM {ram} B exceeds {budget} B ({WINDOW_LEN} B window - {reserve} B stack reserve)"))
    } else {
        Ok(ram)
    }
}

/// Standard base64 (RFC 4648, with padding).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Link `features`, read the ELF, print its sections, and judge it. Returns the
/// ELF bytes on a pass, or the exit code.
fn judge_image(repo: &Path, label: &str, features: &str) -> Result<Vec<u8>, i32> {
    match build(repo, features) {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            eprintln!(
                "f100-fit: FAIL -- {BIN} ({label}) did not link:\n{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            return Err(1);
        }
        Err(e) => {
            eprintln!("f100-fit: cannot run cargo: {e}");
            return Err(3);
        }
    }
    let elf = repo.join(crate::renode_elfs::BENCH).join(TARGET_DIR).join(TARGET).join("release").join(BIN);
    let bytes = std::fs::read(&elf).map_err(|e| {
        eprintln!("f100-fit: cannot read {}: {e}", elf.display());
        3
    })?;
    let parsed = sections(&bytes).and_then(|s| Ok((s, symbol(&bytes, "F100_STACK_RESERVE")?, symbol(&bytes, "_stack_start")?)));
    let (secs, reserve, stack_start) = parsed.map_err(|e| {
        eprintln!("f100-fit: {}: {e}", elf.display());
        3
    })?;
    for name in [".vector_table", ".text", ".rodata"] {
        println!("f100-fit: [{label}] {name:<14} {:>6} B (flash)", size_of(&secs, name));
    }
    for s in secs.iter().filter(|s| s.is_ram()) {
        println!("f100-fit: [{label}] {:<14} {:>6} B (RAM at {:#x})", s.name, s.size, s.addr);
    }
    match verdict(&secs, reserve, stack_start) {
        Ok(ram) => {
            let r = reserve.unwrap_or(0);
            println!(
                "f100-fit: [{label}] PASS -- static RAM {ram} B of {} B ({WINDOW_LEN} B window - {r} B declared, unmeasured stack reserve)",
                WINDOW_LEN - r
            );
            Ok(bytes)
        }
        Err(e) => {
            eprintln!("f100-fit: [{label}] FAIL -- {e}");
            Err(1)
        }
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
    // 1. Each planted image must fail on the fit ASSERT.
    for (feature, bytes) in PLANTS {
        eprintln!("f100-fit: linking the planted image `{feature}` ({bytes} B static; must fail on the fit ASSERT)");
        match build(repo, &format!("target-f100,{feature}")) {
            Ok(o) => {
                let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                if o.status.success() {
                    eprintln!("f100-fit: FAIL -- the `{feature}` image linked; the fit ASSERT did not bite");
                    return 1;
                }
                if !text.contains(ASSERT_TEXT) {
                    eprintln!("f100-fit: FAIL -- the `{feature}` link failed, but not on the fit ASSERT:\n{text}");
                    return 1;
                }
                println!("f100-fit: control: the `{feature}` image ({bytes} B) is refused by the fit ASSERT");
            }
            Err(e) => {
                eprintln!("f100-fit: cannot run cargo: {e}");
                return 3;
            }
        }
    }
    // 2-3. The flight image, then the bench image (same linker script, same verdict).
    if let Err(code) = judge_image(repo, "flight", "target-f100") {
        return code;
    }
    match judge_image(repo, "bench-vldiscovery", "target-f100,bench-vldiscovery") {
        Ok(bytes) => {
            // 4. Hand over CI's exact bytes: one line, sha256 then base64.
            println!("bench-elf-b64 {}: {}", crate::sha256::hex(&bytes), base64(&bytes));
            0
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: u64 = WINDOW_START + WINDOW_LEN;

    fn sec(name: &str, kind: u64, flags: u64, addr: u64, size: u64) -> Section {
        Section { name: name.into(), kind, flags, addr, size }
    }
    fn image(ram: &[Section]) -> Vec<Section> {
        let mut v = vec![sec(".vector_table", 1, SHF_ALLOC, 0, 1024), sec(".text", 1, SHF_ALLOC | 0x4, 1024, 6000)];
        v.extend_from_slice(ram);
        v
    }
    fn bss(addr: u64, size: u64) -> Section {
        sec(".bss", SHT_NOBITS, SHF_ALLOC | SHF_WRITE, addr, size)
    }

    #[test]
    fn fits_at_exactly_the_budget() {
        let s = image(&[sec(".data", 1, SHF_ALLOC | SHF_WRITE, WINDOW_START, 72), bss(WINDOW_START + 72, 3000)]);
        assert_eq!(verdict(&s, Some(1024), Some(TOP)), Ok(3072));
    }

    #[test]
    fn one_byte_over_the_reserve_budget_fails() {
        // 3,073 B fits 4,096 B but not 4,096 - 1,024: the reserve is counted.
        let s = image(&[bss(WINDOW_START, 3073)]);
        assert!(verdict(&s, Some(1024), Some(TOP)).is_err());
        assert_eq!(verdict(&s, Some(1023), Some(TOP)), Ok(3073));
    }

    #[test]
    fn any_writable_or_nobits_section_counts_whatever_its_name() {
        let s = image(&[sec(".my_buffers", 1, SHF_ALLOC | SHF_WRITE, WINDOW_START, 2000), sec(".odd", SHT_NOBITS, SHF_ALLOC, WINDOW_START + 2000, 1100)]);
        assert!(verdict(&s, Some(1024), Some(TOP)).is_err());
    }

    #[test]
    fn flash_and_unallocated_sections_do_not_count() {
        let s = image(&[sec(".rodata", 1, SHF_ALLOC, 8000, 9000), sec(".comment", 1, 0x30, 0, 50_000), bss(WINDOW_START, 8)]);
        assert_eq!(verdict(&s, Some(1024), Some(TOP)), Ok(8));
    }

    #[test]
    fn a_ram_section_outside_the_window_fails() {
        assert!(verdict(&image(&[bss(TOP, 8)]), Some(1024), Some(TOP)).is_err());
        assert!(verdict(&image(&[bss(TOP - 4, 8)]), Some(1024), Some(TOP)).is_err());
        assert!(verdict(&image(&[bss(0x1000_0000, 8)]), Some(1024), Some(TOP)).is_err());
    }

    #[test]
    fn missing_reserve_or_wrong_stack_top_is_refused() {
        let s = image(&[bss(WINDOW_START, 8)]);
        assert!(verdict(&s, None, Some(TOP)).is_err());
        assert!(verdict(&s, Some(1024), Some(TOP + 0x1000)).is_err());
        assert!(verdict(&s, Some(1024), None).is_err());
        assert!(verdict(&s, Some(4096), Some(TOP)).is_err());
    }

    #[test]
    fn a_non_image_is_refused_not_passed() {
        assert!(verdict(&[bss(WINDOW_START, 8)], Some(1024), Some(TOP)).is_err());
        assert!(verdict(&[], Some(1024), Some(TOP)).is_err());
    }

    /// A hand-built ELF32: .shstrtab, .text, .vector_table, .bss, .strtab, .symtab
    /// with F100_STACK_RESERVE and _stack_start.
    fn elf(bss_size: u32, reserve: u32) -> Vec<u8> {
        let names = b"\0.shstrtab\0.text\0.vector_table\0.bss\0.strtab\0.symtab\0";
        let syms = b"\0F100_STACK_RESERVE\0_stack_start\0";
        let mut b = vec![0u8; 52];
        b[0..4].copy_from_slice(b"\x7fELF");
        b[4] = 1;
        b[5] = 1;
        let names_off = b.len() as u32;
        b.extend_from_slice(names);
        let syms_off = b.len() as u32;
        b.extend_from_slice(syms);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        let symtab_off = b.len() as u32;
        for (n, v) in [(0u32, 0u32), (1, reserve), (20, 0x2000_1000)] {
            let mut e = [0u8; 16];
            e[0..4].copy_from_slice(&n.to_le_bytes());
            e[4..8].copy_from_slice(&v.to_le_bytes());
            b.extend_from_slice(&e);
        }
        let shoff = b.len() as u32;
        // (name, type, flags, addr, offset, size, link)
        let hdrs: [(u32, u32, u32, u32, u32, u32, u32); 7] = [
            (0, 0, 0, 0, 0, 0, 0),
            (1, 3, 0, 0, names_off, names.len() as u32, 0),
            (11, 1, 6, 1024, 0, 64, 0),
            (17, 1, 2, 0, 0, 1024, 0),
            (31, 8, 3, 0x2000_0000, 0, bss_size, 0),
            (36, 3, 0, 0, syms_off, syms.len() as u32, 0),
            (44, 2, 0, 0, symtab_off, 48, 5),
        ];
        for (n, t, f, a, o, s, l) in hdrs {
            let mut h = [0u8; 40];
            for (i, v) in [n, t, f, a, o, s, l].iter().enumerate() {
                let at = [0, 4, 8, 12, 16, 20, 24][i];
                h[at..at + 4].copy_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&h);
        }
        b[32..36].copy_from_slice(&shoff.to_le_bytes());
        b[46..48].copy_from_slice(&40u16.to_le_bytes());
        b[48..50].copy_from_slice(&7u16.to_le_bytes());
        b[50..52].copy_from_slice(&1u16.to_le_bytes());
        b
    }

    fn judge(b: &[u8]) -> Result<u64, String> {
        verdict(&sections(b)?, symbol(b, "F100_STACK_RESERVE")?, symbol(b, "_stack_start")?)
    }

    #[test]
    fn elf_sections_and_symbols_are_read() {
        let b = elf(8, 1024);
        let s = sections(&b).unwrap();
        assert_eq!(size_of(&s, ".bss"), 8);
        assert_eq!(symbol(&b, "F100_STACK_RESERVE").unwrap(), Some(1024));
        assert_eq!(symbol(&b, "_stack_start").unwrap(), Some(0x2000_1000));
        assert_eq!(judge(&b), Ok(8));
    }

    #[test]
    fn planted_elfs_fail() {
        assert!(judge(&elf(3073, 1024)).is_err());
        assert!(judge(&elf(4097, 0)).is_err());
        assert_eq!(judge(&elf(3072, 1024)), Ok(3072));
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
        }
        assert_eq!(base64(&[0xFF, 0xEF, 0x00]), "/+8A");
    }

    #[test]
    fn not_an_elf_is_an_error() {
        assert!(sections(b"not an elf at all, just some bytes padded out to length 52+").is_err());
    }
}
