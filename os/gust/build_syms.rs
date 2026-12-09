// Pure-Rust ELF32 little-endian symbol-table reader for the synth#746-class
// symbol-presence guard in build.rs (gale#586 item 1).
//
// Shared by two compilations: os/gust/build.rs includes it with
// `#[path = "build_syms.rs"] mod build_syms;`, and tools/xtask/tests/
// gust_symguard.rs includes it the same way so the guard's planted-input
// controls run on the host in CI (os/gust itself builds for thumbv7m and has
// no host tests). No dependencies, no external tool: the guard cannot skip.
//
// Every read is bounds-checked and every offset computation is checked; any
// malformed input is an Err, never a panic and never a pass.

/// ELF section type of the symbol table.
const SHT_SYMTAB: u32 = 2;
/// Section flag: the section holds executable instructions.
const SHF_EXECINSTR: u32 = 0x4;
/// Section index of an undefined symbol.
const SHN_UNDEF: u16 = 0;
/// First reserved section index (ABS, COMMON, XINDEX, ... are not sections).
const SHN_LORESERVE: u16 = 0xff00;
/// Symbol bindings nm prints as `t` and `T`. WEAK (`W`/`w`) and the rest are
/// not counted, so the set matches nm's `T`/`t` exactly.
const STB_LOCAL: u8 = 0;
const STB_GLOBAL: u8 = 1;
/// Size of one ELF32 section header and one ELF32 symbol entry.
const SHDR_SIZE: usize = 40;
const SYM_SIZE: usize = 16;

fn rd16(b: &[u8], o: usize) -> Option<u16> {
    let s = b.get(o..o.checked_add(2)?)?;
    Some(u16::from_le_bytes([*s.first()?, *s.get(1)?]))
}

fn rd32(b: &[u8], o: usize) -> Option<u32> {
    let s = b.get(o..o.checked_add(4)?)?;
    Some(u32::from_le_bytes([
        *s.first()?,
        *s.get(1)?,
        *s.get(2)?,
        *s.get(3)?,
    ]))
}

fn rdu(b: &[u8], o: usize) -> Option<usize> {
    usize::try_from(rd32(b, o)?).ok()
}

/// Section header `i`'s file offset.
fn shdr(shoff: usize, shentsize: usize, i: usize) -> Option<usize> {
    shoff.checked_add(shentsize.checked_mul(i)?)
}

/// Every symbol nm would print as `T` or `t`: bound LOCAL or GLOBAL, defined
/// (`st_shndx` neither `SHN_UNDEF` nor reserved) in a section whose `sh_flags`
/// has `SHF_EXECINSTR`. Names are returned in symbol-table order (duplicates kept).
///
/// Err on anything that is not a well-formed ELF32 LE object with a .symtab:
/// wrong magic/class/data, a header, section or symbol outside the bytes, a
/// symbol naming a section that does not exist, or a name that is not a
/// NUL-terminated string inside the linked string table.
pub fn defined_text_symbols(b: &[u8]) -> Result<Vec<String>, String> {
    let bad = |what: &str| format!("not a well-formed ELF32 LE object: {what}");
    if b.get(0..4) != Some(b"\x7fELF".as_slice()) {
        return Err(bad("no ELF magic"));
    }
    if b.get(4) != Some(&1) || b.get(5) != Some(&1) {
        return Err(bad("not ELFCLASS32 / ELFDATA2LSB"));
    }
    let shoff = rdu(b, 32).ok_or_else(|| bad("truncated ELF header"))?;
    let shentsize = usize::from(rd16(b, 46).ok_or_else(|| bad("truncated ELF header"))?);
    let shnum = usize::from(rd16(b, 48).ok_or_else(|| bad("truncated ELF header"))?);
    if shentsize < SHDR_SIZE {
        return Err(bad("e_shentsize smaller than an ELF32 section header"));
    }
    // Every section header must lie inside the bytes.
    let sh_end =
        shdr(shoff, shentsize, shnum).ok_or_else(|| bad("section header table overflows"))?;
    if shnum == 0 || sh_end > b.len() {
        return Err(bad("section header table outside the file"));
    }
    let field = |i: usize, off: usize| -> Result<u32, String> {
        shdr(shoff, shentsize, i)
            .and_then(|h| h.checked_add(off))
            .and_then(|o| rd32(b, o))
            .ok_or_else(|| bad("section header out of bounds"))
    };
    let field_u = |i: usize, off: usize| -> Result<usize, String> {
        usize::try_from(field(i, off)?).map_err(|_| bad("section field does not fit usize"))
    };
    let mut symtab = None;
    for i in 0..shnum {
        if field(i, 4)? == SHT_SYMTAB {
            symtab = Some(i);
            break;
        }
    }
    let symtab = symtab.ok_or_else(|| bad("no .symtab section"))?;
    let (sym_off, sym_size) = (field_u(symtab, 16)?, field_u(symtab, 20)?);
    let strtab = field_u(symtab, 24)?;
    if strtab >= shnum {
        return Err(bad(".symtab sh_link names no section"));
    }
    let (str_off, str_size) = (field_u(strtab, 16)?, field_u(strtab, 20)?);
    let strs = str_off
        .checked_add(str_size)
        .and_then(|e| b.get(str_off..e))
        .ok_or_else(|| bad("string table outside the file"))?;
    let syms = sym_off
        .checked_add(sym_size)
        .and_then(|e| b.get(sym_off..e))
        .ok_or_else(|| bad(".symtab outside the file"))?;
    if sym_size % SYM_SIZE != 0 {
        return Err(bad(".symtab size is not a whole number of entries"));
    }
    let mut out = Vec::new();
    for entry in syms.chunks_exact(SYM_SIZE) {
        let name = rdu(entry, 0).ok_or_else(|| bad("symbol entry"))?;
        let info = *entry.get(12).ok_or_else(|| bad("symbol entry"))?;
        let shndx = rd16(entry, 14).ok_or_else(|| bad("symbol entry"))?;
        let bind = info >> 4;
        if shndx == SHN_UNDEF
            || shndx >= SHN_LORESERVE
            || !(bind == STB_LOCAL || bind == STB_GLOBAL)
        {
            continue;
        }
        let sec = usize::from(shndx);
        if sec >= shnum {
            return Err(bad("symbol defined in a section that does not exist"));
        }
        if field(sec, 8)? & SHF_EXECINSTR == 0 {
            continue;
        }
        let tail = strs
            .get(name..)
            .ok_or_else(|| bad("symbol name outside the string table"))?;
        let len = tail
            .iter()
            .position(|&c| c == 0)
            .ok_or_else(|| bad("symbol name not NUL-terminated"))?;
        let s = tail.get(..len).ok_or_else(|| bad("symbol name"))?;
        out.push(String::from_utf8_lossy(s).into_owned());
    }
    Ok(out)
}

/// The names in `required` that are NOT defined text symbols of the object
/// (empty = guard passes). Err if the object cannot be read as ELF32 LE.
pub fn missing_text_symbols(b: &[u8], required: &[&str]) -> Result<Vec<String>, String> {
    let defined = defined_text_symbols(b)?;
    Ok(required
        .iter()
        .filter(|r| !defined.iter().any(|d| d == *r))
        .map(|r| (*r).to_owned())
        .collect())
}
