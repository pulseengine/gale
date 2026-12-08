//! Which wasm linear-memory addresses a linked image can REACH through r11:
//! `cargo xtask linmem-reach --elf IMAGE [--root SYM|0xADDR]... [--objdump PATH] [--mcpu CPU] [--mattr FEATURES]` (gale#398).
//!
//! synth-dissolved code addresses wasm linear memory as `[r11 + wasm_addr]`:
//! r11 is memory 0's base, and the embedder must set it. If nothing sets it, a
//! data access at wasm 0x10_000C is an absolute access at 0x0010_000C. qemu and
//! Renode read 0 and drop the write, so emulator gates pass; silicon BusFaults
//! (F100 BFAR 0x0010_000D, G474 BFAR 0x0010_0008). Counting r11 accesses in an
//! object does not say whether an image is affected; what matters is which of
//! them the image can reach. This gate answers that from the linked image.
//!
//! Method:
//! 1. `llvm-objdump -d` of the image (the rustup llvm-tools of the pinned
//!    toolchain, or `$LLVM_OBJDUMP`, or `--objdump`). Functions are the
//!    transcript's `<sym>:` labels, keyed by address (local names repeat).
//!
//!    The verdict depends on objdump's DECODE MODE. objdump decides code vs
//!    data from the ARM mapping symbols: `$t` (Thumb code) and `$d` (data)
//!    switch the mode, and it stays switched until the next one. synth's
//!    relocatable objects carry no mapping symbols, so in an image where synth
//!    code follows a `$d` (a Rust function's literal pool) with no `$t` in
//!    between, every synth function is shown as `.word` data: no function, no
//!    r11 access, and a vacuous PASS (seen on a cortex-m7 cascade image: 8
//!    functions decoded where the ELF has 42 FUNC symbols). So the gate:
//!    - FORCES the mode: it disassembles a temporary copy made by
//!      `llvm-objcopy --add-symbol '$t.lrN=<section>:<offset>,local'` (same
//!      llvm-tools; `$LLVM_OBJCOPY` overrides) at every Thumb FUNC symbol start
//!      (value bit 0 set; the bit stripped). Existing `$d` symbols are kept, so
//!      literal pools after them stay data. No llvm-objcopy: REFUSED;
//!    - CHECKS the result against a denominator (see `coverage`): every FUNC
//!      symbol in an executable section must have an instruction decoded at its
//!      start, and at most half of its sized range may show as data or
//!      `<unknown>`; otherwise REFUSED, naming the symbols. An image with no
//!      FUNC symbol at all (stripped) is REFUSED. The counts are printed.
//!    - `--mcpu CPU` / `--mattr FEATURES` pass through to llvm-objdump and are
//!      printed. llvm-objdump 1.100.0 decodes VFP double-precision only with an
//!      explicit --mcpu, whatever the ELF attributes say (measured): f64 code
//!      shows as `<unknown>` and the coverage rule REFUSES. `--mcpu=cortex-m7`
//!      and `--mattr=+fp-armv8d16` both decode it. Default: no flag.
//! 2. Roots: the ELF entry, every `.vector_table` word that is a function
//!    address (r11 NOT SET by the image there), `--root SYM` (not set), and
//!    every function whose address appears as a data word in an allocated
//!    section or as a constant built in a register (address-taken: r11 UNKNOWN,
//!    since the indirect caller is not followed).
//! 3. Per function, one linear pass over its instructions tracks each register
//!    as a constant, as "the incoming r11 + k" (k known or not), or unknown.
//!    Every load/store whose effective address is "incoming r11 + something" is
//!    a linear-memory access, whatever register carries it.
//! 4. Calls (`bl`, `blx label`, and any `b`/`cbz` to another function) carry
//!    the caller's r11 value to the callee: a constant (a trampoline's
//!    `ldr r11, =X` / `movw+movt` / `mov.w r11, #c`), the caller's own base
//!    plus k, or unknown (r11 written with a non-constant, e.g. Rust using it
//!    as a callee-saved register). Propagated to a fixed point from the roots.
//! 5. Verdict per reachable access and per r11 base reaching it: BACKED only
//!    if the base is a known constant and [base+off, base+off+size) lies inside
//!    one sized data symbol (STT_OBJECT) inside an allocated RAM section of the
//!    image. Three classes, each counted and printed:
//!    - BACKED: as above;
//!    - BASE BACKED, OFFSET UNPROVEN: r11 is a known constant inside a sized
//!      RAM object, but the offset has no static bound (`[r11, rN]` with rN
//!      unknown). Not accepted: it is in range only if synth emitted software
//!      bounds checks AND the object is the module's whole linear memory (e.g.
//!      64 KiB = one wasm page), and neither is visible in the ELF. An overrun
//!      lands in neighbouring RAM, where silicon does not fault;
//!    - UNBACKED: everything else -- r11 not set, r11 unknown, r11 outside any
//!      RAM object, or a bounded offset past the object.
//!
//!    Exit codes: 0 every reachable pair BACKED; 1 any UNBACKED; 4 none
//!    UNBACKED but some BASE BACKED, OFFSET UNPROVEN; 2 usage; 3 refused.
//!
//! Covered address forms: `[rB, #imm]` (pre/post-index, writeback), `[rB]`,
//! `[rB, rI{, lsl #n}]`, `ldm/stm rB`, `ldrd/strd`, where rB or rI holds the
//! incoming r11 directly or after `mov`, `add`/`sub` (immediate or register),
//! `movw/movt`/`mov #`/`mvn #`/literal-pool constants. r11 derived through any
//! other data-processing instruction is still tracked as "r11 + unknown", so a
//! later access through it fails as unbounded rather than vanishing.
//!
//! NOT covered (say so wherever the verdict is quoted):
//! - r11 spilled to memory and reloaded into another register (the reload is
//!   "unknown"; the access through it is not seen as linear memory);
//! - intra-function control flow: the pass is linear in address order. At an
//!   intra-function branch target, constants are forgotten and r11-derived
//!   registers become "r11 + unknown"; r11 itself keeps its linear-order value.
//!   `pop {.., r11, ..}` is taken to restore the incoming r11;
//! - indirect calls (`blx rN`, `bx rN`, `ldr pc`): not followed. Their possible
//!   targets are covered only through the address-taken roots, which see words
//!   in allocated sections and register constants, not addresses computed any
//!   other way. The count of reachable indirect calls is printed;
//! - callees are assumed to preserve r11 (AAPCS callee-saved);
//! - code that has no FUNC symbol is outside the decode-coverage denominator;
//!   a synth literal pool (no `$d` either) is decoded as instructions, which can
//!   add spurious edges or forget constants but not hide a whole function;
//! - nothing at run time: a BACKED verdict says the window exists and is the
//!   right size in the image, not that it holds the wasm data segment's
//!   initial bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHF_EXECINSTR: u64 = 0x4;
const SHT_PROGBITS: u64 = 1;
const SHT_SYMTAB: u64 = 2;
const SHT_NOBITS: u64 = 8;
const EM_ARM: u64 = 40;
const R11: usize = 11;
const MAX_BASES: usize = 32;

// ---------------------------------------------------------------- the image

/// What the gate reads from the ELF, apart from the disassembly.
#[derive(Debug, Default, Clone)]
pub struct Image {
    pub entry: Option<u32>,
    /// Words of `.vector_table` (handler addresses, Thumb bit set).
    pub vectors: Vec<u32>,
    /// Words of every other allocated, non-executable PROGBITS section.
    pub data_words: Vec<u32>,
    /// Allocated RAM sections: (name, start, end).
    pub ram: Vec<(String, u32, u32)>,
    /// Sized data symbols: (name, start, end).
    pub objects: Vec<(String, u32, u32)>,
    /// Every named symbol's value, for `--root`.
    pub symbols: BTreeMap<String, u32>,
    /// FUNC symbols in executable sections: the decode-coverage denominator.
    pub funcs: Vec<FuncSym>,
}

/// One STT_FUNC symbol in an executable section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncSym {
    pub name: String,
    /// Start address, Thumb bit cleared.
    pub addr: u32,
    pub size: u32,
    /// The symbol value had bit 0 set.
    pub thumb: bool,
    pub section: String,
    pub section_addr: u32,
}

fn u16_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as u64).ok_or_else(|| format!("ELF truncated at {o}"))
}
fn u32_at(b: &[u8], o: usize) -> Result<u64, String> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as u64).ok_or_else(|| format!("ELF truncated at {o}"))
}
fn cstr(b: &[u8], o: usize) -> Result<String, String> {
    let end = b.get(o..).and_then(|s| s.iter().position(|&c| c == 0)).ok_or("string out of range")?;
    Ok(String::from_utf8_lossy(&b[o..o + end]).into_owned())
}

pub fn read_image(b: &[u8]) -> Result<Image, String> {
    if b.len() < 52 || &b[0..4] != b"\x7fELF" || b[4] != 1 || b[5] != 1 {
        return Err("not a little-endian ELF32 file".into());
    }
    if u16_at(b, 18)? != EM_ARM {
        return Err(format!("e_machine {} is not ARM (40)", u16_at(b, 18)?));
    }
    let shoff = u32_at(b, 32)? as usize;
    let shentsize = u16_at(b, 46)? as usize;
    let shnum = u16_at(b, 48)? as usize;
    let shstrndx = u16_at(b, 50)? as usize;
    if shentsize < 40 || shnum == 0 || shstrndx >= shnum {
        return Err("bad section header table".into());
    }
    let sh = |i: usize| shoff + i * shentsize;
    let str_off = u32_at(b, sh(shstrndx) + 16)? as usize;
    let mut img = Image { entry: Some(u32_at(b, 24)? as u32), ..Default::default() };
    let mut ram_idx = BTreeSet::new();
    let mut exec: BTreeMap<usize, (String, u32)> = BTreeMap::new();
    for i in 0..shnum {
        let name = cstr(b, str_off + u32_at(b, sh(i))? as usize)?;
        let (kind, flags, addr) = (u32_at(b, sh(i) + 4)?, u32_at(b, sh(i) + 8)?, u32_at(b, sh(i) + 12)?);
        let (off, size) = (u32_at(b, sh(i) + 16)? as usize, u32_at(b, sh(i) + 20)? as usize);
        if flags & SHF_ALLOC == 0 || size == 0 {
            continue;
        }
        if flags & SHF_EXECINSTR != 0 {
            exec.insert(i, (name.clone(), addr as u32));
        }
        if flags & SHF_WRITE != 0 || kind == SHT_NOBITS {
            img.ram.push((name.clone(), addr as u32, (addr as usize + size) as u32));
            ram_idx.insert(i);
        }
        if kind == SHT_PROGBITS && flags & SHF_EXECINSTR == 0 {
            let words: Vec<u32> = b
                .get(off..off + size)
                .ok_or_else(|| format!("section {name} out of file"))?
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            if name == ".vector_table" {
                img.vectors = words;
            } else {
                img.data_words.extend(words);
            }
        }
    }
    for i in 0..shnum {
        if u32_at(b, sh(i) + 4)? != SHT_SYMTAB {
            continue;
        }
        let (off, size) = (u32_at(b, sh(i) + 16)? as usize, u32_at(b, sh(i) + 20)? as usize);
        let strtab = u32_at(b, sh(i) + 24)? as usize;
        let s_off = u32_at(b, sh(strtab) + 16)? as usize;
        for k in 0..size / 16 {
            let e = off + k * 16;
            let name = cstr(b, s_off + u32_at(b, e)? as usize)?;
            let (value, sz) = (u32_at(b, e + 4)? as u32, u32_at(b, e + 8)? as u32);
            let info = *b.get(e + 12).ok_or("symtab truncated")?;
            let shndx = u16_at(b, e + 14)? as usize;
            if name.is_empty() || name.starts_with('$') {
                continue;
            }
            img.symbols.insert(name.clone(), value);
            if info & 0xf == 2 {
                if let Some((section, section_addr)) = exec.get(&shndx) {
                    img.funcs.push(FuncSym {
                        name: name.clone(),
                        addr: value & !1,
                        size: sz,
                        thumb: value & 1 == 1,
                        section: section.clone(),
                        section_addr: *section_addr,
                    });
                }
            }
            if info & 0xf == 1 && sz > 0 && ram_idx.contains(&shndx) {
                img.objects.push((name, value, value.wrapping_add(sz)));
            }
        }
    }
    Ok(img)
}

// ---------------------------------------------------------- the transcript

#[derive(Debug, Clone)]
pub struct Insn {
    pub addr: u32,
    pub mnem: String,
    pub ops: String,
    pub comment: String,
}

#[derive(Debug, Clone)]
pub struct Func {
    pub start: u32,
    pub name: String,
    pub insns: Vec<Insn>,
}

/// A parsed disassembly.
#[derive(Debug, Default, Clone)]
pub struct Transcript {
    pub funcs: Vec<Func>,
    /// `.word` values by address (literal pools).
    pub words: BTreeMap<u32, u32>,
    /// Every line: (address, NOT code -- shown as `.word`/`.short`/`.byte` data or `<unknown>`).
    pub lines: Vec<(u32, bool)>,
}

/// Parse `llvm-objdump -d` text: `<hex> <name>:` labels and `  addr: [raw\t]mnem\tops  @ comment`.
pub fn parse(text: &str) -> Transcript {
    let mut funcs: Vec<Func> = Vec::new();
    let mut words = BTreeMap::new();
    let mut lines = Vec::new();
    for line in text.lines() {
        let t = line.trim_end();
        if !t.starts_with(' ') && !t.starts_with('\t') {
            // a label: `00000400 <__stext>:`
            if let Some((a, rest)) = t.split_once(' ') {
                if let (Ok(addr), Some(name)) = (u32::from_str_radix(a, 16), rest.strip_prefix('<').and_then(|r| r.strip_suffix(">:"))) {
                    funcs.push(Func { start: addr, name: name.to_string(), insns: Vec::new() });
                }
            }
            continue;
        }
        let Some((a, rest)) = t.trim_start().split_once(':') else { continue };
        let Ok(addr) = u32::from_str_radix(a.trim(), 16) else { continue };
        let (body, comment) = match rest.find('@') {
            Some(p) => (&rest[..p], rest[p + 1..].trim().to_string()),
            None => (rest, String::new()),
        };
        let mut fields: Vec<&str> = body.split('\t').map(str::trim).filter(|f| !f.is_empty()).collect();
        // drop the raw-bytes field (hex groups) when present
        if fields.len() >= 2 && fields[0].split(' ').all(|g| !g.is_empty() && g.chars().all(|c| c.is_ascii_hexdigit())) {
            fields.remove(0);
        }
        let Some(first) = fields.first() else { continue };
        let (mnem, ops) = match first.split_once(char::is_whitespace) {
            Some((m, o)) if fields.len() == 1 => (m.to_string(), o.trim().to_string()),
            _ => (first.to_string(), fields[1..].join(" ")),
        };
        // `<unknown>` is bytes the decoder could not read as code: not code either
        let undecoded = mnem.starts_with('.') || mnem.starts_with("<unknown");
        lines.push((addr, undecoded));
        if undecoded {
            if mnem == ".word" {
                if let Some(v) = parse_num(ops.trim()) {
                    words.insert(addr, v as u32);
                }
            }
            continue;
        }
        if let Some(f) = funcs.last_mut() {
            f.insns.push(Insn { addr, mnem, ops, comment });
        }
    }
    lines.sort_unstable();
    lines.dedup_by_key(|l| l.0);
    Transcript { funcs, words, lines }
}

/// How much of the image's code the disassembler decoded as code.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Coverage {
    /// FUNC symbols in executable sections, by unique start address.
    pub func_syms: usize,
    /// Of those, how many have an instruction decoded at their start.
    pub decoded: usize,
    /// Bytes inside sized FUNC ranges shown as instructions / as data.
    pub insn_bytes: u64,
    pub data_bytes: u64,
    /// Symbols that break the rule, with the reason.
    pub bad: Vec<String>,
}

/// The decode-coverage rule. llvm-objdump decides code vs data from the ARM
/// mapping symbols ($t/$a code, $d data), and after a `$d` with no later `$t`
/// it shows everything as `.word` -- an image whose synth objects carry no
/// mapping symbols then has NO decoded synth function and no r11 access to
/// find. So, per FUNC symbol in an executable section (unique start address):
/// - an instruction must be decoded AT its start, and
/// - at most half of its sized range may be shown as data.
///
/// Data inside a function otherwise is legitimate: a literal pool behind a
/// `$d`, after the code that loads from it. A symbol breaking either clause is
/// named and the gate REFUSES: missing evidence is not a clean result.
pub fn coverage(img: &Image, lines: &[(u32, bool)]) -> Coverage {
    let mut starts: BTreeMap<u32, (String, u32)> = BTreeMap::new();
    for f in &img.funcs {
        let e = starts.entry(f.addr).or_insert_with(|| (f.name.clone(), f.size));
        e.1 = e.1.max(f.size);
    }
    let mut c = Coverage { func_syms: starts.len(), ..Default::default() };
    for (&s, (name, size)) in &starts {
        let i = lines.partition_point(|l| l.0 < s);
        match lines.get(i) {
            Some(&(a, false)) if a == s => c.decoded += 1,
            Some(&(a, true)) if a == s => {
                c.bad.push(format!("{name}@{s:#x}: its start decodes as data or <unknown>"));
            }
            _ => c.bad.push(format!("{name}@{s:#x}: nothing decoded at its start")),
        }
        if *size == 0 {
            continue;
        }
        let end = s.saturating_add(*size);
        let (mut code, mut data) = (0u64, 0u64);
        let mut j = i;
        while let Some(&(a, is_data)) = lines.get(j).filter(|l| l.0 < end) {
            let next = lines.get(j + 1).map(|l| l.0.min(end)).unwrap_or(end);
            let span = next.saturating_sub(a) as u64;
            if is_data {
                data += span;
            } else {
                code += span;
            }
            j += 1;
        }
        c.insn_bytes += code;
        c.data_bytes += data;
        if data * 2 > *size as u64 && !c.bad.iter().any(|b| b.starts_with(&format!("{name}@{s:#x}:"))) {
            c.bad.push(format!("{name}@{s:#x}: {data} of {size} B decode as data"));
        }
    }
    c
}

fn parse_num(s: &str) -> Option<i64> {
    let s = s.trim().trim_start_matches('#');
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let v = match s.strip_prefix("0x") {
        Some(h) => i64::from_str_radix(h, 16).ok()?,
        None => s.parse::<i64>().ok()?,
    };
    Some(if neg { -v } else { v })
}

fn reg(s: &str) -> Option<usize> {
    let s = s.trim().trim_end_matches('!');
    match s {
        "sp" => Some(13),
        "lr" => Some(14),
        "pc" => Some(15),
        "fp" => Some(11),
        "ip" => Some(12),
        "sb" => Some(9),
        "sl" => Some(10),
        _ => s.strip_prefix('r').and_then(|n| n.parse::<usize>().ok()).filter(|&n| n < 16),
    }
}

/// `{r4, r5, r11, lr}` or `{r4-r7}` -> register numbers.
fn reglist(s: &str) -> Vec<usize> {
    let inner = s.split_once('{').and_then(|(_, r)| r.split_once('}')).map(|(l, _)| l).unwrap_or("");
    let mut out = Vec::new();
    for part in inner.split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Some(a), Some(b)) = (reg(a), reg(b)) {
                    out.extend(a..=b);
                }
            }
            None => out.extend(reg(part)),
        }
    }
    out
}

/// Split operands at top-level commas (not inside `[]` or `{}`).
fn split_ops(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth) = (Vec::new(), String::new(), 0i32);
    for c in s.chars() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

// ------------------------------------------------------- abstract registers

/// One register's abstract value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Val {
    Unknown,
    Const(u32),
    /// The function's incoming r11 plus an offset (None: not bounded).
    Lin(Option<u32>),
}

fn add(a: Val, b: Val) -> Val {
    match (a, b) {
        (Val::Const(x), Val::Const(y)) => Val::Const(x.wrapping_add(y)),
        (Val::Lin(Some(x)), Val::Const(y)) | (Val::Const(y), Val::Lin(Some(x))) => Val::Lin(Some(x.wrapping_add(y))),
        (Val::Lin(_), _) | (_, Val::Lin(_)) => Val::Lin(None),
        _ => Val::Unknown,
    }
}
fn sub(a: Val, b: Val) -> Val {
    match (a, b) {
        (Val::Const(x), Val::Const(y)) => Val::Const(x.wrapping_sub(y)),
        (Val::Lin(Some(x)), Val::Const(y)) => Val::Lin(Some(x.wrapping_sub(y))),
        (Val::Lin(_), _) | (_, Val::Lin(_)) => Val::Lin(None),
        _ => Val::Unknown,
    }
}
/// Any other operation of these inputs: r11-derived stays r11-derived (unbounded).
fn taint(vals: &[Val]) -> Val {
    if vals.iter().any(|v| matches!(v, Val::Lin(_))) {
        Val::Lin(None)
    } else {
        Val::Unknown
    }
}

/// An operand: `#imm`, `rN`, or `rN, lsl #k` (the shift given separately).
fn operand(regs: &[Val; 16], op: &str, shift: Option<&str>) -> Val {
    if op.starts_with('#') {
        return parse_num(op).map(|v| Val::Const(v as u32)).unwrap_or(Val::Unknown);
    }
    let Some(r) = reg(op) else { return Val::Unknown };
    let v = regs[r];
    match shift {
        None => v,
        Some(sh) => {
            let mut it = sh.split_whitespace();
            match (it.next(), it.next().and_then(parse_num), v) {
                (Some("lsl"), Some(n), Val::Const(c)) => Val::Const(c.wrapping_shl(n as u32)),
                (_, _, Val::Lin(_)) => Val::Lin(None),
                _ => Val::Unknown,
            }
        }
    }
}

/// A linear-memory access found in a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub addr: u32,
    pub text: String,
    /// Offset from the incoming r11, if bounded.
    pub off: Option<u32>,
    pub size: u32,
}

/// A direct call or tail branch to another function, with r11 at that point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    pub target: u32,
    pub r11: Val,
}

#[derive(Debug, Default, Clone)]
pub struct Summary {
    pub accesses: Vec<Access>,
    pub calls: Vec<Call>,
    pub indirect: Vec<u32>,
    pub consts: Vec<u32>,
}

const CONDS: &[&str] = &["eq", "ne", "cs", "hs", "cc", "lo", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al"];

fn base_mnem(m: &str) -> &str {
    m.trim_end_matches(".w").trim_end_matches(".n")
}

fn is_branch(m: &str) -> bool {
    let m = base_mnem(m);
    matches!(m, "b" | "bl" | "blx" | "bx" | "cbz" | "cbnz") || (m.len() == 3 && m.starts_with('b') && CONDS.contains(&&m[1..]))
}

fn access_size(m: &str) -> u32 {
    let m = base_mnem(m);
    let core = m.trim_start_matches("ldr").trim_start_matches("str");
    if core.starts_with('d') {
        8
    } else if core.starts_with('b') || core.starts_with("sb") || core == "exb" {
        1
    } else if core.starts_with('h') || core.starts_with("sh") || core == "exh" {
        2
    } else {
        4
    }
}

/// Instructions whose first operand is NOT a destination.
fn writes_first(m: &str) -> bool {
    let m = base_mnem(m);
    !(m.starts_with("str")
        || m.starts_with("stm")
        || m.starts_with("it")
        || is_branch(m)
        || matches!(
            m,
            "cmp" | "cmn" | "tst" | "teq" | "push" | "pop" | "nop" | "udf" | "dmb" | "dsb" | "isb" | "wfi" | "wfe"
                | "sev" | "cpsid" | "cpsie" | "svc" | "bkpt" | "msr" | "pld" | "tbb" | "tbh"
        ))
}

/// One linear pass over a function (see the module doc for what it models).
pub fn summarize(f: &Func, words: &BTreeMap<u32, u32>, end: u32) -> Summary {
    let mut s = Summary::default();
    let mut regs = [Val::Unknown; 16];
    regs[R11] = Val::Lin(Some(0));
    // intra-function branch targets
    let mut targets = BTreeSet::new();
    for i in &f.insns {
        if is_branch(&i.mnem) {
            if let Some(t) = split_ops(&i.ops).iter().find_map(|o| o.split_whitespace().next().and_then(|w| w.strip_prefix("0x")).and_then(|h| u32::from_str_radix(h, 16).ok())) {
                if t > f.start && t < end {
                    targets.insert(t);
                }
            }
        }
    }
    let mut it_left = 0usize;
    for i in &f.insns {
        if targets.contains(&i.addr) {
            let r11 = regs[R11];
            for (k, r) in regs.iter_mut().enumerate() {
                if k != R11 {
                    *r = taint(&[*r]);
                }
            }
            regs[R11] = r11;
        }
        let conditional = it_left > 0;
        it_left = it_left.saturating_sub(1);
        let before = regs;
        let m = base_mnem(&i.mnem).to_string();
        let ops = split_ops(&i.ops);
        let op = |k: usize| ops.get(k).map(String::as_str).unwrap_or("");
        if m.starts_with("it") && m.len() <= 5 && m[2..].chars().all(|c| c == 't' || c == 'e') {
            it_left = m.len() - 1;
            continue;
        }
        // branches and calls
        if is_branch(&m) {
            let target = ops.iter().find_map(|o| o.split_whitespace().next().and_then(|w| w.strip_prefix("0x")).and_then(|h| u32::from_str_radix(h, 16).ok()));
            match target {
                // another function, or a recursive call to this one
                Some(t) if t < f.start || t >= end || (t == f.start && matches!(m.as_str(), "bl" | "blx")) => {
                    s.calls.push(Call { target: t, r11: regs[R11] });
                }
                Some(_) => {}
                None => {
                    if !(m == "bx" && op(0) == "lr") {
                        s.indirect.push(i.addr);
                    }
                }
            }
            if matches!(m.as_str(), "bl" | "blx") {
                for r in [0, 1, 2, 3, 12, 14] {
                    regs[r] = Val::Unknown;
                }
            }
            continue;
        }
        // memory accesses
        let is_mem = m.starts_with("ldr") || m.starts_with("str") || m.starts_with("ldm") || m.starts_with("stm")
            || m == "pld" || m == "tbb" || m == "tbh";
        if is_mem {
            let (ea, size, base_reg, wb) = if m.starts_with("ldm") || m.starts_with("stm") {
                let b = reg(op(0));
                (b.map(|r| regs[r]).unwrap_or(Val::Unknown), 4 * reglist(&i.ops).len() as u32, b, op(0).ends_with('!'))
            } else if let Some(mo) = ops.iter().find(|o| o.starts_with('[')) {
                let inner = mo.trim_start_matches('[').trim_end_matches('!').trim_end_matches(']');
                let parts = split_ops(inner);
                let b = parts.first().and_then(|p| reg(p));
                let bv = b.map(|r| regs[r]).unwrap_or(Val::Unknown);
                let idx = parts.get(1).map(|p| operand(&regs, p, parts.get(2).map(String::as_str))).unwrap_or(Val::Const(0));
                let post = ops.last().filter(|l| !l.starts_with('[')).filter(|_| ops.iter().position(|o| o == mo) == Some(ops.len() - 2));
                let wb = mo.ends_with('!') || post.is_some();
                if b == Some(15) {
                    // literal pool: the comment names the word's address
                    let lit = i.comment.split_whitespace().next().and_then(|w| w.strip_prefix("0x")).and_then(|h| u32::from_str_radix(h, 16).ok());
                    let v = lit.and_then(|a| words.get(&a)).map(|w| Val::Const(*w)).unwrap_or(Val::Unknown);
                    if m.starts_with("ldr") {
                        if let Some(d) = reg(op(0)) {
                            regs[d] = if conditional && before[d] != v { taint(&[before[d], v]) } else { v };
                            if let Val::Const(c) = v {
                                s.consts.push(c);
                            }
                        }
                    }
                    continue;
                }
                let ea = if post.is_some() { bv } else { add(bv, idx) };
                let size = if m == "pld" { 1 } else if m == "tbh" { 2 } else if m == "tbb" { 1 } else { access_size(&m) };
                (ea, size, b, wb)
            } else {
                (Val::Unknown, 4, None, false)
            };
            if let Val::Lin(off) = ea {
                s.accesses.push(Access { addr: i.addr, text: format!("{} {}", i.mnem, i.ops), off, size });
            }
            // destinations
            if m.starts_with("ldm") {
                for r in reglist(&i.ops) {
                    regs[r] = Val::Unknown;
                }
            } else if m.starts_with("ldr") {
                if let Some(d) = reg(op(0)) {
                    regs[d] = Val::Unknown;
                }
                if m.starts_with("ldrd") {
                    if let Some(d) = reg(op(1)) {
                        regs[d] = Val::Unknown;
                    }
                }
            } else if m.starts_with("strex") {
                if let Some(d) = reg(op(0)) {
                    regs[d] = Val::Unknown;
                }
            }
            if wb {
                if let Some(b) = base_reg {
                    regs[b] = taint(&[before[b]]);
                }
            }
            continue;
        }
        if m == "pop" {
            for r in reglist(&i.ops) {
                regs[r] = if r == R11 { Val::Lin(Some(0)) } else { Val::Unknown };
            }
            continue;
        }
        if !writes_first(&m) {
            continue;
        }
        let Some(d) = reg(op(0)) else { continue };
        let src = |k: usize| operand(&before, op(k), ops.get(k + 1).map(String::as_str).filter(|x| !x.starts_with('#') && reg(x).is_none()));
        let new = match m.as_str() {
            "mov" | "movs" | "movw" => src(1),
            "movt" => match (before[d], parse_num(op(1))) {
                (Val::Const(c), Some(h)) => Val::Const((c & 0xffff) | ((h as u32) << 16)),
                _ => taint(&[before[d]]),
            },
            "mvn" | "mvns" => match src(1) {
                Val::Const(c) => Val::Const(!c),
                v => taint(&[v]),
            },
            "add" | "adds" | "addw" => {
                if ops.len() == 2 { add(before[d], src(1)) } else { add(src(1), src(2)) }
            }
            "sub" | "subs" | "subw" => {
                if ops.len() == 2 { sub(before[d], src(1)) } else { sub(src(1), src(2)) }
            }
            _ => {
                let srcs: Vec<Val> = ops.iter().skip(1).filter_map(|o| reg(o)).map(|r| before[r]).collect();
                taint(&srcs)
            }
        };
        regs[d] = if conditional && before[d] != new { taint(&[before[d], new]) } else { new };
        if let Val::Const(c) = regs[d] {
            s.consts.push(c);
        }
    }
    s
}

// ----------------------------------------------------------- reachability

/// What r11 holds on entry to a function, on some path from a root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Base {
    /// A constant set by a caller (a trampoline).
    Abs(u32),
    /// Nothing on this path sets r11 (reset, an exception, `--root`).
    NotSet(String),
    /// r11 is set, but not to a value this pass can name.
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub func: String,
    pub func_addr: u32,
    pub access: Access,
    pub base: Base,
    /// Some(symbol) if backed.
    pub backed_by: Option<String>,
    /// Some(symbol+off) when the access is NOT bounded but r11 itself (a constant)
    /// lies inside a sized RAM object: "base backed, offset unproven".
    pub base_object: Option<String>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub roots: Vec<(String, Base)>,
    pub reachable: usize,
    pub functions: usize,
    pub findings: Vec<Finding>,
    pub indirect: Vec<(String, u32)>,
    /// Functions with linear-memory accesses that no root reaches: (name, addr, count).
    pub unreachable: Vec<(String, u32, usize)>,
    /// Decode coverage (None when the image has no FUNC symbols -- transcript-only use).
    pub coverage: Option<Coverage>,
}

impl Report {
    /// Neither the access nor its base lies in a RAM object (or r11 is not a constant).
    pub fn unbacked(&self) -> usize {
        self.findings.iter().filter(|f| f.backed_by.is_none() && f.base_object.is_none()).count()
    }
    /// r11 lies in a RAM object, the offset has no static bound.
    pub fn offset_unproven(&self) -> usize {
        self.findings.iter().filter(|f| f.base_object.is_some()).count()
    }
}

/// The analysis. Err = refuse (a FUNC symbol not decoded as code, no functions,
/// no root inside any function).
pub fn analyze(text: &str, img: &Image, extra_roots: &[String]) -> Result<Report, String> {
    let Transcript { funcs, words, lines } = parse(text);
    let cov = (!img.funcs.is_empty()).then(|| coverage(img, &lines));
    if let Some(c) = cov.as_ref().filter(|c| !c.bad.is_empty()) {
        return Err(format!(
            "decode coverage: {} of {} FUNC symbol(s) not decoded as code (objdump shows them as data; a vacuous pass otherwise): {}",
            c.bad.len(),
            c.func_syms,
            c.bad.join("; ")
        ));
    }
    let funcs: Vec<Func> = funcs.into_iter().filter(|f| !f.insns.is_empty()).collect();
    if funcs.is_empty() {
        return Err("the disassembly has no functions".into());
    }
    let ends: Vec<u32> = funcs.iter().enumerate().map(|(k, f)| funcs.get(k + 1).map(|n| n.start).unwrap_or(f.insns.last().map(|i| i.addr + 4).unwrap_or(f.start))).collect();
    let index_of = |a: u32| -> Option<usize> {
        let k = funcs.partition_point(|f| f.start <= a);
        (k > 0 && a < ends[k - 1]).then(|| k - 1)
    };
    let sums: Vec<Summary> = funcs.iter().enumerate().map(|(k, f)| summarize(f, &words, ends[k])).collect();

    // roots
    let mut entry: Vec<BTreeSet<Base>> = vec![BTreeSet::new(); funcs.len()];
    let mut report = Report { functions: funcs.len(), coverage: cov, ..Default::default() };
    let seed = |k: usize, b: Base, report: &mut Report, entry: &mut Vec<BTreeSet<Base>>| {
        // one "not set" base per function: the reasons differ, the verdict does not
        if matches!(b, Base::NotSet(_)) && entry[k].iter().any(|e| matches!(e, Base::NotSet(_))) {
            return;
        }
        if entry[k].insert(b.clone()) {
            report.roots.push((funcs[k].name.clone(), b));
        }
    };
    if let Some(e) = img.entry.and_then(|e| index_of(e & !1)) {
        seed(e, Base::NotSet("reset entry".into()), &mut report, &mut entry);
    }
    for (n, w) in img.vectors.iter().enumerate().skip(1) {
        if w & 1 == 1 {
            if let Some(k) = index_of(w & !1).filter(|&k| funcs[k].start == w & !1) {
                seed(k, Base::NotSet(format!("vector {n}")), &mut report, &mut entry);
            }
        }
    }
    for r in extra_roots {
        // a symbol name, or an address (local names repeat, e.g. wit-bindgen export wrappers)
        let a = match r.strip_prefix("0x").map(|h| u32::from_str_radix(h, 16)) {
            Some(Ok(v)) => v,
            _ => *img.symbols.get(r).ok_or_else(|| format!("--root {r}: no such symbol"))?,
        };
        let k = index_of(a & !1).ok_or_else(|| format!("--root {r}: {a:#x} is not in a disassembled function"))?;
        seed(k, Base::NotSet(format!("--root {r}")), &mut report, &mut entry);
    }
    if report.roots.is_empty() {
        return Err("no root: neither the ELF entry nor a vector-table word is a disassembled function".into());
    }
    let taken: BTreeSet<u32> = img.data_words.iter().copied().chain(words.values().copied()).chain(sums.iter().flat_map(|s| s.consts.iter().copied())).filter(|w| w & 1 == 1).map(|w| w & !1).collect();
    for (k, f) in funcs.iter().enumerate() {
        if taken.contains(&f.start) && !img.vectors.contains(&(f.start | 1)) {
            seed(k, Base::Unknown("address-taken; indirect caller not followed".into()), &mut report, &mut entry);
        }
    }

    // fixed point
    let mut work: Vec<usize> = (0..funcs.len()).filter(|&k| !entry[k].is_empty()).collect();
    while let Some(k) = work.pop() {
        for c in &sums[k].calls {
            let Some(t) = index_of(c.target) else { continue };
            let mut add_set: Vec<Base> = Vec::new();
            for b in &entry[k] {
                add_set.push(match (c.r11, b) {
                    (Val::Const(x), _) => Base::Abs(x),
                    (Val::Lin(Some(d)), Base::Abs(a)) => Base::Abs(a.wrapping_add(d)),
                    (Val::Lin(Some(_)), other) => other.clone(),
                    (Val::Lin(None), _) => Base::Unknown(format!("{} adds an unbounded value to r11", funcs[k].name)),
                    (Val::Unknown, _) => Base::Unknown(format!("{} ({:#x}) holds a non-constant r11 at the call", funcs[k].name, funcs[k].start)),
                });
            }
            let mut grew = false;
            for b in add_set {
                if entry[t].len() >= MAX_BASES {
                    if entry[t].insert(Base::Unknown("more than 32 r11 bases".into())) {
                        grew = true;
                    }
                    break;
                }
                grew |= entry[t].insert(b);
            }
            if grew {
                work.push(t);
            }
        }
    }

    // verdicts
    let backed = |lo: u32, size: u32| -> Option<String> {
        let hi = lo.checked_add(size)?;
        let in_ram = img.ram.iter().any(|(_, s, e)| lo >= *s && hi <= *e);
        if !in_ram {
            return None;
        }
        img.objects.iter().find(|(_, s, e)| lo >= *s && hi <= *e).map(|(n, s, _)| format!("{n}+{:#x}", lo - s))
    };
    let base_in_object = |c: u32| -> Option<String> {
        if !img.ram.iter().any(|(_, s, e)| c >= *s && c < *e) {
            return None;
        }
        img.objects.iter().find(|(_, s, e)| c >= *s && c < *e).map(|(n, s, e)| format!("{n}+{:#x} (object {} B)", c - s, e - s))
    };
    for (k, f) in funcs.iter().enumerate() {
        if entry[k].is_empty() {
            if !sums[k].accesses.is_empty() {
                report.unreachable.push((f.name.clone(), f.start, sums[k].accesses.len()));
            }
            continue;
        }
        report.reachable += 1;
        for a in &sums[k].indirect {
            report.indirect.push((f.name.clone(), *a));
        }
        for a in &sums[k].accesses {
            for b in &entry[k] {
                let backed_by = match (b, a.off) {
                    (Base::Abs(base), Some(o)) => backed(base.wrapping_add(o), a.size),
                    _ => None,
                };
                let base_object = match (b, a.off) {
                    (Base::Abs(base), None) => base_in_object(*base),
                    _ => None,
                };
                report.findings.push(Finding { func: f.name.clone(), func_addr: f.start, access: a.clone(), base: b.clone(), backed_by, base_object });
            }
        }
    }
    Ok(report)
}

pub fn print(r: &Report) {
    println!("linmem-reach: {} functions, {} reachable from {} root(s)", r.functions, r.reachable, r.roots.len());
    if let Some(c) = &r.coverage {
        println!(
            "linmem-reach: decode coverage: {} of {} FUNC start(s) decoded as code; inside sized FUNC ranges {} B as instructions, {} B as data (literal pools)",
            c.decoded, c.func_syms, c.insn_bytes, c.data_bytes
        );
    }
    for (name, b) in &r.roots {
        println!("  root {name}: {b:?}");
    }
    for f in &r.findings {
        let off = match f.access.off {
            Some(o) => format!("r11+{o:#x}..+{}", f.access.size),
            None => "r11+<unbounded>".into(),
        };
        let base = match &f.base {
            Base::Abs(a) => format!("r11={a:#010x}"),
            Base::NotSet(w) => format!("r11 NOT SET ({w})"),
            Base::Unknown(w) => format!("r11 unknown ({w})"),
        };
        let verdict = match (&f.backed_by, &f.base, f.access.off) {
            (Some(s), _, _) => format!("BACKED by {s}"),
            (None, _, None) if f.base_object.is_some() => {
                format!("BASE BACKED, OFFSET UNPROVEN: r11 = {}, register offset has no static bound", f.base_object.as_deref().unwrap_or(""))
            }
            (None, Base::Abs(a), Some(o)) => format!("UNBACKED: absolute {:#010x} is not inside one RAM object", a.wrapping_add(o)),
            _ => "UNBACKED".into(),
        };
        println!("  {}@{:#x}  {:#x}: {}  {off}  {base}  {verdict}", f.func, f.func_addr, f.access.addr, f.access.text);
    }
    if !r.unreachable.is_empty() {
        let n: usize = r.unreachable.iter().map(|u| u.2).sum();
        println!("linmem-reach: {n} r11 access(es) in {} function(s) no root reaches (not judged):", r.unreachable.len());
        for (name, a, c) in &r.unreachable {
            println!("  {name}@{a:#x}: {c}");
        }
    }
    if !r.indirect.is_empty() {
        println!("linmem-reach: {} indirect branch(es) in reachable code, targets not followed (covered only via address-taken roots):", r.indirect.len());
        for (name, a) in &r.indirect {
            println!("  {name} {a:#x}");
        }
    }
}

// ---------------------------------------------------------------- the CLI

fn objdump_path(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("LLVM_OBJDUMP") {
        return Ok(PathBuf::from(p));
    }
    let run = |args: &[&str]| -> Option<String> {
        let o = Command::new("rustc").args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if let (Some(sysroot), Some(vv)) = (run(&["--print", "sysroot"]), run(&["-vV"])) {
        if let Some(host) = vv.lines().find_map(|l| l.strip_prefix("host: ")) {
            let p = Path::new(&sysroot).join("lib/rustlib").join(host).join("bin/llvm-objdump");
            if p.exists() {
                return Ok(p);
            }
        }
    }
    Err("no llvm-objdump: `rustup component add llvm-tools`, or set LLVM_OBJDUMP".into())
}

/// `llvm-objdump -d` of the image; Err if the disassembler cannot run or fails.
/// `decode` is passed through (`--mcpu=..`, `--mattr=..`).
pub fn disassemble(od: &Path, elf: &Path, decode: &[String]) -> Result<String, String> {
    match Command::new(od).args(["-d", "--no-show-raw-insn"]).args(decode).arg(elf).output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => Err(format!("{} exited {}: {}", od.display(), o.status, String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("cannot run {}: {e}", od.display())),
    }
}

/// `llvm-objcopy` next to the disassembler (same llvm-tools), or `$LLVM_OBJCOPY`.
fn objcopy_path(objdump: &Path) -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("LLVM_OBJCOPY") {
        return Ok(PathBuf::from(p));
    }
    let p = objdump.with_file_name("llvm-objcopy");
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("no llvm-objcopy next to {} (needed to force Thumb decode at every FUNC start); set LLVM_OBJCOPY", objdump.display()))
    }
}

/// A temporary copy of `elf` with a `$t` mapping symbol at every Thumb FUNC
/// start, so objdump decodes each function as Thumb code even behind a `$d`
/// that no `$t` follows. Existing `$d` symbols are kept: literal pools stay data.
pub fn with_thumb_marks(objcopy: &Path, elf: &Path, img: &Image) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let out = std::env::temp_dir().join(format!("linmem-reach-{}-{stamp}.elf", std::process::id()));
    let mut cmd = Command::new(objcopy);
    let mut seen = BTreeSet::new();
    for f in img.funcs.iter().filter(|f| f.thumb) {
        if seen.insert(f.addr) {
            let n = seen.len();
            cmd.arg("--add-symbol").arg(format!("$t.lr{n}={}:{:#x},local", f.section, f.addr - f.section_addr));
        }
    }
    match cmd.arg(elf).arg(&out).output() {
        Ok(o) if o.status.success() => Ok(out),
        Ok(o) => {
            let _ = std::fs::remove_file(&out);
            Err(format!("{} exited {}: {}", objcopy.display(), o.status, String::from_utf8_lossy(&o.stderr).trim()))
        }
        Err(e) => Err(format!("cannot run {}: {e}", objcopy.display())),
    }
}

/// Judge one linked image. 0 pass, 1 an unbacked reachable access, 3 refused.
pub fn check(elf: &Path, roots: &[String], objdump: Option<&Path>, decode: &[String]) -> i32 {
    check_with(elf, roots, objdump, true, decode)
}

/// `check`, with the Thumb-mark injection optional (off only in the self-test,
/// to show the refusal it prevents).
fn check_with(elf: &Path, roots: &[String], objdump: Option<&Path>, inject: bool, decode: &[String]) -> i32 {
    let bytes = match std::fs::read(elf) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("linmem-reach: REFUSED -- cannot read {}: {e}", elf.display());
            return 3;
        }
    };
    let img = match read_image(&bytes) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("linmem-reach: REFUSED -- {}: {e}", elf.display());
            return 3;
        }
    };
    let od = match objdump_path(objdump) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("linmem-reach: REFUSED -- {e}");
            return 3;
        }
    };
    if img.funcs.is_empty() {
        eprintln!("linmem-reach: REFUSED -- {}: no FUNC symbol in an executable section (stripped?), so decode coverage cannot be checked", elf.display());
        return 3;
    }
    let marked = if inject {
        let oc = match objcopy_path(&od) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("linmem-reach: REFUSED -- {e}");
                return 3;
            }
        };
        match with_thumb_marks(&oc, elf, &img) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("linmem-reach: REFUSED -- {e}");
                return 3;
            }
        }
    } else {
        None
    };
    let text = disassemble(&od, marked.as_deref().unwrap_or(elf), decode);
    if let Some(p) = &marked {
        let _ = std::fs::remove_file(p);
    }
    let text = match text {
        Ok(t) => t,
        Err(e) => {
            eprintln!("linmem-reach: REFUSED -- {e}");
            return 3;
        }
    };
    println!(
        "linmem-reach: {} (disassembled by {}, {}, decode flags: {})",
        elf.display(),
        od.display(),
        if inject { "a $t mark forced at every Thumb FUNC start" } else { "mapping symbols as linked" },
        if decode.is_empty() { "none (objdump default; f64 VFP needs --mcpu)".to_string() } else { decode.join(" ") }
    );
    let r = match analyze(&text, &img, roots) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("linmem-reach: REFUSED -- {e}");
            return 3;
        }
    };
    print(&r);
    let (bad, unproven) = (r.unbacked(), r.offset_unproven());
    let backed = r.findings.len() - bad - unproven;
    println!("linmem-reach: classes: BACKED {backed}, BASE BACKED OFFSET UNPROVEN {unproven}, UNBACKED {bad} (reachable access/base pairs)");
    exit_code(&r)
}

/// Exit 4: the r11 window is real, but a register-indexed access has no static bound.
pub const EXIT_UNPROVEN: i32 = 4;

/// 1 if any reachable pair is UNBACKED; else 4 if any is BASE BACKED, OFFSET
/// UNPROVEN; else 0. Never a silent accept of an unbounded offset.
pub fn exit_code(r: &Report) -> i32 {
    let (bad, unproven) = (r.unbacked(), r.offset_unproven());
    if bad > 0 {
        eprintln!("linmem-reach: FAIL -- {bad} reachable r11 (wasm linear-memory) access/base pair(s) the image does not back (gale#398)");
        1
    } else if unproven > 0 {
        eprintln!(
            "linmem-reach: UNPROVEN (exit 4) -- {unproven} reachable register-indexed access(es) whose r11 lies in a RAM object but whose offset has no static bound; in range only if synth's software bounds checks hold and the object is the whole linear memory, which the ELF does not show (gale#398)"
        );
        EXIT_UNPROVEN
    } else {
        println!("linmem-reach: PASS -- {} reachable r11 access/base pair(s), all inside a RAM object of the image", r.findings.len());
        0
    }
}

pub fn main(args: &[String]) -> i32 {
    let (mut elf, mut roots, mut od) = (None, Vec::new(), None);
    let mut decode: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (a.as_str(), it.clone().next()) {
            ("--elf", Some(v)) => {
                elf = Some(PathBuf::from(v));
                it.next();
            }
            ("--root", Some(v)) => {
                roots.push(v.clone());
                it.next();
            }
            ("--objdump", Some(v)) => {
                od = Some(PathBuf::from(v));
                it.next();
            }
            (f @ ("--mcpu" | "--mattr"), Some(v)) => {
                decode.push(format!("{f}={v}"));
                it.next();
            }
            ("--self-test", _) => return self_test(),
            _ => {
                eprintln!("linmem-reach: usage: linmem-reach --elf IMAGE [--root SYM|0xADDR]... [--objdump PATH] [--mcpu CPU] [--mattr FEATURES] | --self-test");
                return 2;
            }
        }
    }
    match elf {
        Some(e) => check(&e, &roots, od.as_deref(), &decode),
        None => {
            eprintln!("linmem-reach: usage: linmem-reach --elf IMAGE [--root SYM|0xADDR]... [--objdump PATH] [--mcpu CPU] [--mattr FEATURES] | --self-test");
            2
        }
    }
}

// ------------------------------------------------- planted inputs (shared)

/// A synthetic transcript: reset calls `main`; `main` calls `reachable` with
/// r11 untouched, and (through a trampoline) `windowed`; `unreachable` is
/// never called. Each of the three does `ldr r0, [r11, #0xc]`.
pub const PLANT: &str = "
00000400 <Reset>:
     400:      \tbl\t0x410 <main>
     404:      \tb\t0x404 <Reset+0x4>

00000410 <main>:
     410:      \tpush\t{r7, lr}
     412:      \tbl\t0x440 <reachable>
     416:      \tbl\t0x430 <tramp>
     41a:      \tpop\t{r7, pc}

00000430 <tramp>:
     430:      \tpush\t{r11, lr}
     432:      \tldr.w\tr11, [pc, #0x8]\t@ 0x43c <tramp+0xc>
     436:      \tbl\t0x460 <windowed>
     43a:      \tpop\t{r11, pc}
     43c:      \t.word\t0x1ff00000

00000440 <reachable>:
     440:      \tldr.w\tr0, [r11, #0xc]
     444:      \tbx\tlr

00000460 <windowed>:
     460:      \tmovw\tr12, #0xc
     464:      \tmovt\tr12, #0x10
     468:      \tldrb.w\tr0, [r11, r12]
     46c:      \tbx\tlr

00000480 <unreachable>:
     480:      \tldr.w\tr0, [r11, #0xc]
     484:      \tbx\tlr
";

/// The plant's image: entry Reset, a 32 B RAM object WIN at 0x2000_0000.
pub fn plant_image() -> Image {
    Image {
        entry: Some(0x401),
        vectors: vec![0x2000_1000, 0x401],
        ram: vec![(".bss".into(), 0x2000_0000, 0x2000_0100)],
        objects: vec![("WIN".into(), 0x2000_0000, 0x2000_0020)],
        ..Default::default()
    }
}

/// The entry sets r11 to the start of the 32 B RAM object WIN (0x2000_0000)
/// and `bl`s `idx`, which loads `[r11, r1]` with r1 unknown: the base is
/// backed, the offset is not bounded -> BASE BACKED, OFFSET UNPROVEN, exit 4.
/// `entry_bl_callee_plant(true)` adds `ldr r0, [r11, #0x40]`, provably past
/// WIN, so the same image is UNBACKED, exit 1. The entry `bl`s its callee
/// directly: the entry -> bl -> callee path the reachability pass must follow.
pub fn entry_bl_callee_plant(out_of_object: bool) -> String {
    let extra = if out_of_object { "     444:      \tldr.w\tr0, [r11, #0x40]\n" } else { "" };
    format!(
        "
00000400 <_reset>:
     400:      \tmov.w\tr11, #0x20000000
     404:      \tbl\t0x440 <idx>
     408:      \tb\t0x408 <_reset+0x8>

00000440 <idx>:
     440:      \tldr.w\tr0, [r11, r1]
{extra}     448:      \tbx\tlr
"
    )
}

/// The plant with `main`'s direct call to `reachable` removed.
pub fn plant_without_direct_call() -> String {
    PLANT.replace("     412:      \tbl\t0x440 <reachable>\n", "")
}

/// `plant_image()` with FUNC symbols for every function of `PLANT`, so the
/// decode-coverage rule applies (tramp carries a 4 B literal pool in 16 B).
pub fn plant_image_with_funcs() -> Image {
    let f = |name: &str, addr: u32, size: u32| FuncSym {
        name: name.into(),
        addr,
        size,
        thumb: true,
        section: ".text".into(),
        section_addr: 0x400,
    };
    Image {
        funcs: vec![
            f("Reset", 0x400, 8),
            f("main", 0x410, 12),
            f("tramp", 0x430, 16),
            f("reachable", 0x440, 6),
            f("windowed", 0x460, 14),
            f("unreachable", 0x480, 6),
        ],
        ..plant_image()
    }
}

/// `PLANT` as objdump shows it when `reachable` lies behind a `$d` with no
/// `$t` after it: the function is `.word` data, and its access is invisible.
pub fn plant_decoded_as_data() -> String {
    PLANT.replace(
        "     440:      \tldr.w\tr0, [r11, #0xc]\n     444:      \tbx\tlr\n",
        "     440: db f8 0c 00  \t.word\t0x000cf8db\n     444: 70 47        \t.short\t0x4770\n",
    )
}

/// A tiny real ARM ELF32 executable: `Reset` (0x0, `bl f; b .; nop`), a literal
/// word at 0x8 marked `$d`, then `f` (0xC: `ldr.w r0, [r11, #0xc]; bx lr`) with
/// NO `$t` -- the layout of a synth object linked after Rust code. With its
/// mapping symbols as linked, objdump shows `f` as data.
pub fn plant_elf() -> Vec<u8> {
    let text: [u8; 20] = [
        0x00, 0xf0, 0x04, 0xf8, // bl 0xc <f>
        0xfe, 0xe7, // b .
        0x00, 0xbf, // nop
        0xef, 0xbe, 0xad, 0xde, // .word 0xdeadbeef ($d)
        0xdb, 0xf8, 0x0c, 0x00, // ldr.w r0, [r11, #0xc]
        0x70, 0x47, // bx lr
        0x00, 0xbf, // nop
    ];
    let strtab: &[u8] = b"\0$t\0$d\0Reset\0f\0";
    // Tag_CPU_arch v7, Tag_CPU_arch_profile M: without it objdump decodes as
    // pre-Thumb-2 and shows `ldr.w` as <unknown>.
    let attrs: &[u8] = &[b'A', 19, 0, 0, 0, b'a', b'e', b'a', b'b', b'i', 0, 1, 9, 0, 0, 0, 6, 10, 7, b'M'];
    // (name, value, size, info, shndx)
    let syms = [(0, 0, 0, 0, 0), (1, 0x0, 0, 0, 1), (4, 0x8, 0, 0, 1), (7, 0x1, 8, 0x12, 1), (13, 0xd, 6, 0x12, 1)];
    arm_elf(&text, strtab, &syms, attrs)
}

/// A real ARM ELF whose `.ARM.attributes` DO declare v7-M and Tag_FP_arch 8
/// (FPv5/fp-armv8 D16, as `.fpu fpv5-d16` records): `Reset` (`bl fpfunc; b .`)
/// and `fpfunc` at 0x8 (`vldr d0, [r1]; vadd.f64 d2, d0, d1; vmov.f64 d4, d3;
/// ldr.w r0, [r11, #0xc]; bx lr`). llvm-objdump 1.100.0 decodes VFP
/// double-precision only with an explicit --mcpu, whatever the ELF attributes
/// say (measured): by default the three f64 instructions are <unknown>, so
/// fpfunc's start and 12 of its 18 B are not code -> REFUSED; with
/// `--mcpu=cortex-m7` it decodes and the r11 access FAILS.
pub fn plant_fp_elf() -> Vec<u8> {
    let text: [u8; 28] = [
        0x00, 0xf0, 0x02, 0xf8, // bl 0x8 <fpfunc>
        0xfe, 0xe7, // b .
        0x00, 0xbf, // nop
        0x91, 0xed, 0x00, 0x0b, // vldr d0, [r1]
        0x30, 0xee, 0x01, 0x2b, // vadd.f64 d2, d0, d1
        0xb0, 0xee, 0x43, 0x4b, // vmov.f64 d4, d3
        0xdb, 0xf8, 0x0c, 0x00, // ldr.w r0, [r11, #0xc]
        0x70, 0x47, // bx lr
        0x00, 0xbf, // nop
    ];
    let strtab: &[u8] = b"\0$t\0Reset\0fpfunc\0";
    // Tag_CPU_arch v7, Tag_CPU_arch_profile M, Tag_FP_arch 8
    let attrs: &[u8] = &[b'A', 21, 0, 0, 0, b'a', b'e', b'a', b'b', b'i', 0, 1, 11, 0, 0, 0, 6, 10, 7, b'M', 10, 8];
    let syms = [(0, 0, 0, 0, 0), (1, 0x0, 0, 0, 1), (4, 0x1, 8, 0x12, 1), (10, 0x9, 18, 0x12, 1)];
    arm_elf(&text, strtab, &syms, attrs)
}

/// A minimal ARM ELF32 executable: .text at 0 (entry 1, Thumb), .ARM.attributes,
/// and a symtab of (name offset, value, size, info, shndx) over `strtab`.
pub fn arm_elf(text: &[u8], strtab: &[u8], syms: &[(u32, u32, u32, u8, u16)], attrs: &[u8]) -> Vec<u8> {
    let shstrtab: &[u8] = b"\0.text\0.symtab\0.strtab\0.shstrtab\0.ARM.attributes\0";
    let first_global = syms.iter().take_while(|s| s.3 >> 4 == 0).count() as u32;
    let mut symtab = Vec::new();
    for &(n, v, s, i, x) in syms {
        symtab.extend(n.to_le_bytes());
        symtab.extend(v.to_le_bytes());
        symtab.extend(s.to_le_bytes());
        symtab.push(i);
        symtab.push(0);
        symtab.extend(x.to_le_bytes());
    }
    let mut b = vec![0u8; 52];
    let text_off = b.len();
    b.extend(text);
    let attr_off = b.len();
    b.extend(attrs);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    let sym_off = b.len();
    b.extend(&symtab);
    let str_off = b.len();
    b.extend(strtab);
    let shs_off = b.len();
    b.extend(shstrtab);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    let shoff = b.len();
    // name, type, flags, addr, offset, size, link, info, align, entsize
    let shdrs: [[u32; 10]; 6] = [
        [0; 10],
        [1, 1, 0x6, 0, text_off as u32, text.len() as u32, 0, 0, 4, 0],
        [33, 0x7000_0003, 0, 0, attr_off as u32, attrs.len() as u32, 0, 0, 1, 0],
        [7, 2, 0, 0, sym_off as u32, symtab.len() as u32, 4, first_global, 4, 16],
        [15, 3, 0, 0, str_off as u32, strtab.len() as u32, 0, 0, 1, 0],
        [23, 3, 0, 0, shs_off as u32, shstrtab.len() as u32, 0, 0, 1, 0],
    ];
    for h in shdrs {
        for w in h {
            b.extend(w.to_le_bytes());
        }
    }
    b[0..16].copy_from_slice(&[0x7f, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let put16 = |b: &mut Vec<u8>, o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let put32 = |b: &mut Vec<u8>, o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put16(&mut b, 16, 2); // ET_EXEC
    put16(&mut b, 18, 40); // EM_ARM
    put32(&mut b, 20, 1);
    put32(&mut b, 24, 1); // e_entry: Reset, Thumb
    put32(&mut b, 32, shoff as u32);
    put32(&mut b, 36, 0x0500_0200); // EABI5, soft-float
    put16(&mut b, 40, 52);
    put16(&mut b, 46, 40);
    put16(&mut b, 48, 6);
    put16(&mut b, 50, 5);
    b
}

/// The planted inputs that need no tool; `self_test` adds the real-ELF ones.
pub fn self_test_offline() -> i32 {
    let mut bad = 0;
    let img = plant_image();
    let funcs = plant_image_with_funcs();
    let mut expect = |what: &str, got: i32, want: i32| {
        println!("linmem-reach self-test: {what}: exit {got} (want {want})");
        if got != want {
            bad += 1;
        }
    };
    let code = |t: &str, img: &Image| match analyze(t, img, &[]) {
        Ok(r) => exit_code(&r),
        Err(e) => {
            println!("linmem-reach self-test: refused: {e}");
            3
        }
    };
    expect("reachable `ldr r0, [r11, #0xc]` with r11 never set", code(PLANT, &img), 1);
    expect("same access, only in an unreachable function (+ a trampolined one)", code(&plant_without_direct_call(), &img), 0);
    expect("empty disassembly", code("", &img), 3);
    expect("entry bl's a callee: [r11, r1] with r11 = start of RAM object WIN", code(&entry_bl_callee_plant(false), &img), 4);
    expect("same, plus [r11, #0x40] past WIN's 32 B", code(&entry_bl_callee_plant(true), &img), 1);
    expect("FUNC symbols all decoded, a literal pool inside `tramp`", code(PLANT, &funcs), 1);
    expect("the reachable function shown as .word data", code(&plant_decoded_as_data(), &funcs), 3);
    let missing = check(Path::new("/nonexistent/linmem-reach-plant.elf"), &[], None, &[]);
    expect("missing image", missing, 3);
    // The disassembler step itself, on a file that exists, so the refusal is
    // the disassembler's and not the ELF reader's.
    let me = std::env::current_exe().unwrap_or_default();
    let broken = match disassemble(Path::new("/nonexistent/llvm-objdump"), &me, &[]) {
        Err(e) => {
            println!("linmem-reach self-test: {e}");
            3
        }
        Ok(_) => 0,
    };
    expect("missing disassembler", broken, 3);
    if bad == 0 { 0 } else { 1 }
}

#[cfg(unix)]
fn symlink(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(from, to)
}
#[cfg(not(unix))]
fn symlink(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to).map(|_| ())
}

/// Every planted input, including a real ELF through the real disassembler:
/// as linked it must REFUSE (its reachable function decodes as data), with the
/// `$t` marks forced it must FAIL on that function's r11 access, and without an
/// llvm-objcopy it must REFUSE. 0 if each behaves.
pub fn self_test() -> i32 {
    let mut bad = self_test_offline();
    let mut expect = |what: &str, got: i32, want: i32| {
        println!("linmem-reach self-test: {what}: exit {got} (want {want})");
        if got != want {
            bad += 1;
        }
    };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let elf = std::env::temp_dir().join(format!("linmem-reach-plant-{}-{stamp}.elf", std::process::id()));
    if let Err(e) = std::fs::write(&elf, plant_elf()) {
        println!("linmem-reach self-test: cannot write the planted ELF: {e}");
        return 1;
    }
    expect("real ELF, f behind a $d, mapping symbols as linked", check_with(&elf, &[], None, false, &[]), 3);
    expect("real ELF, $t forced at every Thumb FUNC start", check_with(&elf, &[], None, true, &[]), 1);
    // The real disassembler, reached through a directory with no llvm-objcopy in it.
    let no_objcopy = match (objdump_path(None), std::env::var_os("LLVM_OBJCOPY")) {
        (Ok(od), None) => {
            let dir = std::env::temp_dir().join(format!("linmem-reach-noobjcopy-{}-{stamp}", std::process::id()));
            let link = dir.join("llvm-objdump");
            let made = std::fs::create_dir_all(&dir).and_then(|_| symlink(&od, &link));
            let code = match made {
                Ok(()) => check_with(&elf, &[], Some(&link), true, &[]),
                Err(e) => {
                    println!("linmem-reach self-test: cannot link the disassembler: {e}");
                    0
                }
            };
            let _ = std::fs::remove_file(&link);
            let _ = std::fs::remove_dir(&dir);
            code
        }
        (Err(e), _) => {
            println!("linmem-reach self-test: {e}");
            0
        }
        (_, Some(_)) => {
            println!("linmem-reach self-test: LLVM_OBJCOPY is set; unset it to run this control");
            0
        }
    };
    let _ = std::fs::remove_file(&elf);
    expect("no llvm-objcopy beside the disassembler", no_objcopy, 3);
    // f64 code: <unknown> without --mcpu even though the attributes declare the FPU.
    let fp = std::env::temp_dir().join(format!("linmem-reach-plant-fp-{}-{stamp}.elf", std::process::id()));
    if let Err(e) = std::fs::write(&fp, plant_fp_elf()) {
        println!("linmem-reach self-test: cannot write the planted f64 ELF: {e}");
        return 1;
    }
    let mut expect = |what: &str, got: i32, want: i32| {
        println!("linmem-reach self-test: {what}: exit {got} (want {want})");
        if got != want {
            bad += 1;
        }
    };
    expect("real ELF, f64 VFP code, attributes declare FP_arch 8, no --mcpu", check_with(&fp, &[], None, true, &[]), 3);
    expect("same ELF, --mcpu=cortex-m7", check_with(&fp, &[], None, true, &["--mcpu=cortex-m7".into()]), 1);
    let _ = std::fs::remove_file(&fp);
    if bad == 0 { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reachable_unset_r11_access_fails() {
        let r = analyze(PLANT, &plant_image(), &[]).unwrap();
        let bad: Vec<&Finding> = r.findings.iter().filter(|f| f.backed_by.is_none()).collect();
        assert_eq!(bad.len(), 1, "{:#?}", r.findings);
        assert_eq!(bad[0].func, "reachable");
        assert_eq!(bad[0].access.off, Some(0xc));
        assert!(matches!(bad[0].base, Base::NotSet(_)));
    }

    #[test]
    fn unreachable_access_passes_and_is_listed() {
        let r = analyze(&plant_without_direct_call(), &plant_image(), &[]).unwrap();
        assert_eq!(r.unbacked(), 0, "{:#?}", r.findings);
        assert!(r.unreachable.iter().any(|u| u.0 == "unreachable"));
        assert!(r.unreachable.iter().any(|u| u.0 == "reachable"));
    }

    #[test]
    fn trampolined_register_offset_access_is_backed_by_the_window() {
        let r = analyze(&plant_without_direct_call(), &plant_image(), &[]).unwrap();
        let w = r.findings.iter().find(|f| f.func == "windowed").unwrap();
        assert_eq!(w.access.off, Some(0x10_000c));
        assert_eq!(w.base, Base::Abs(0x1ff0_0000));
        assert_eq!(w.backed_by.as_deref(), Some("WIN+0xc"));
    }

    #[test]
    fn a_window_too_small_is_unbacked() {
        let mut img = plant_image();
        img.objects = vec![("WIN".into(), 0x2000_0000, 0x2000_000c)];
        let r = analyze(&plant_without_direct_call(), &img, &[]).unwrap();
        assert_eq!(r.unbacked(), 1);
    }

    #[test]
    fn extra_root_makes_the_unreachable_function_judged() {
        let mut img = plant_image();
        img.symbols.insert("unreachable".into(), 0x481);
        let r = analyze(&plant_without_direct_call(), &img, &["unreachable".into()]).unwrap();
        assert_eq!(r.unbacked(), 1);
        assert!(analyze(PLANT, &img, &["nope".into()]).is_err());
        let by_addr = analyze(&plant_without_direct_call(), &plant_image(), &["0x480".into()]).unwrap();
        assert_eq!(by_addr.unbacked(), 1);
    }

    #[test]
    fn no_functions_or_no_root_is_refused() {
        assert!(analyze("", &plant_image(), &[]).is_err());
        let mut img = plant_image();
        img.entry = Some(0x9001);
        img.vectors = vec![];
        assert!(analyze(PLANT, &img, &[]).is_err());
    }

    #[test]
    fn rust_use_of_r11_as_a_local_is_not_linear_memory() {
        let t = "
00000400 <Reset>:
     400:      \tpush\t{r4, r11, lr}
     402:      \tmov\tr11, r0
     404:      \tldr.w\tr0, [r11, #0x4]
     408:      \tldr.w\tr5, [r0, r11, lsl #2]
     40c:      \tpop\t{r4, r11, pc}
";
        let r = analyze(t, &plant_image(), &[]).unwrap();
        assert!(r.findings.is_empty(), "{:#?}", r.findings);
    }

    #[test]
    fn r11_copied_then_used_is_still_seen() {
        let t = "
00000400 <Reset>:
     400:      \tmov\tr4, r11
     402:      \tadds\tr4, #0x10
     404:      \tstr\tr0, [r4, #0x4]
     406:      \tadd.w\tr5, r11, r1
     40a:      \tldrh\tr0, [r5]
     40c:      \tbx\tlr
";
        let r = analyze(t, &plant_image(), &[]).unwrap();
        let offs: Vec<Option<u32>> = r.findings.iter().map(|f| f.access.off).collect();
        assert_eq!(offs, vec![Some(0x14), None]);
        assert_eq!(r.unbacked(), 2);
    }

    #[test]
    fn caller_holding_a_rust_local_in_r11_gives_unknown() {
        let t = "
00000400 <Reset>:
     400:      \tmov\tr11, r0
     402:      \tbl\t0x410 <f>
     406:      \tb\t0x406 <Reset+0x6>

00000410 <f>:
     410:      \tldr\tr0, [r11, #0x8]
     414:      \tbx\tlr
";
        let r = analyze(t, &plant_image(), &[]).unwrap();
        assert_eq!(r.findings.len(), 1);
        assert!(matches!(r.findings[0].base, Base::Unknown(_)));
        assert_eq!(r.unbacked(), 1);
    }

    #[test]
    fn address_taken_function_is_a_root() {
        let t = "
00000400 <Reset>:
     400:      \tmovw\tr0, #0x411
     404:      \tblx\tr0

00000410 <f>:
     410:      \tldr\tr0, [r11, #0x8]
     414:      \tbx\tlr
";
        let r = analyze(t, &plant_image(), &[]).unwrap();
        assert_eq!(r.unbacked(), 1);
        assert_eq!(r.indirect.len(), 1);
    }

    #[test]
    fn coverage_accepts_a_literal_pool_and_refuses_a_function_shown_as_data() {
        let img = plant_image_with_funcs();
        let ok = coverage(&img, &parse(PLANT).lines);
        assert!(ok.bad.is_empty(), "{:?}", ok.bad);
        assert_eq!((ok.func_syms, ok.decoded, ok.data_bytes), (6, 6, 4));
        let r = analyze(&plant_decoded_as_data(), &img, &[]);
        assert!(r.as_ref().is_err_and(|e| e.contains("reachable@0x440")), "{r:?}");
        // without FUNC symbols the transcript-only path cannot see it: that is
        // why `check` refuses an image with none
        assert_eq!(analyze(&plant_decoded_as_data(), &plant_image(), &[]).unwrap().unbacked(), 0);
        // bytes the decoder could not read at all count as not decoded
        let unk = PLANT.replace("     440:      \tldr.w\tr0, [r11, #0xc]\n", "     440:      \t<unknown>\n");
        assert!(analyze(&unk, &img, &[]).is_err());
    }

    #[test]
    fn coverage_refuses_a_function_mostly_data_even_if_its_start_decodes() {
        let mut img = plant_image_with_funcs();
        // tramp: 0x430..0x440, the last 12 B shown as data (12 of 16 > half)
        img.funcs.retain(|f| f.name == "tramp");
        let t = PLANT.replace("     432:      \tldr.w\tr11, [pc, #0x8]\t@ 0x43c <tramp+0xc>\n     436:      \tbl\t0x460 <windowed>\n     43a:      \tpop\t{r11, pc}\n", "     434: 00 00 00 00\t.word\t0x0\n     438: 00 00 00 00\t.word\t0x0\n");
        let c = coverage(&img, &parse(&t).lines);
        assert_eq!(c.decoded, 1);
        assert_eq!(c.bad.len(), 1, "{:?}", c.bad);
        assert!(c.bad[0].contains("12 of 16"), "{:?}", c.bad);
    }

    #[test]
    fn the_planted_f64_elf_reads_as_two_thumb_functions() {
        let img = read_image(&plant_fp_elf()).unwrap();
        let f: Vec<(String, u32, u32, bool)> = img.funcs.iter().map(|f| (f.name.clone(), f.addr, f.size, f.thumb)).collect();
        assert_eq!(f, vec![("Reset".into(), 0, 8, true), ("fpfunc".into(), 8, 18, true)]);
    }

    #[test]
    fn the_planted_elf_reads_as_two_thumb_functions() {
        let img = read_image(&plant_elf()).unwrap();
        let f: Vec<(String, u32, u32, bool)> = img.funcs.iter().map(|f| (f.name.clone(), f.addr, f.size, f.thumb)).collect();
        assert_eq!(f, vec![("Reset".into(), 0, 8, true), ("f".into(), 0xc, 6, true)]);
        assert_eq!(img.entry, Some(1));
    }

    #[test]
    fn base_backed_offset_unproven_is_its_own_class() {
        let r = analyze(&entry_bl_callee_plant(false), &plant_image(), &[]).unwrap();
        assert_eq!(r.roots.len(), 1);
        assert_eq!(r.reachable, 2, "the entry's bl callee is reached");
        assert_eq!((r.unbacked(), r.offset_unproven()), (0, 1));
        assert_eq!(r.findings[0].base, Base::Abs(0x2000_0000));
        assert_eq!(r.findings[0].base_object.as_deref(), Some("WIN+0x0 (object 32 B)"));
        assert_eq!(exit_code(&r), EXIT_UNPROVEN);
        let r = analyze(&entry_bl_callee_plant(true), &plant_image(), &[]).unwrap();
        assert_eq!((r.unbacked(), r.offset_unproven()), (1, 1));
        assert_eq!(exit_code(&r), 1);
        // r11 not in any RAM object: an unbounded offset stays UNBACKED
        let t = entry_bl_callee_plant(false).replace("#0x20000000", "#0x30000000");
        let r = analyze(&t, &plant_image(), &[]).unwrap();
        assert_eq!((r.unbacked(), r.offset_unproven()), (1, 0));
    }

    #[test]
    fn self_test_passes() {
        assert_eq!(self_test_offline(), 0);
    }
}
