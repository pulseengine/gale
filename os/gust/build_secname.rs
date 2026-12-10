// Pure-Rust ELF32 little-endian section RENAME for the I-ISO fault-containment
// objects in build.rs (gale#586 item 12): the committed synth object's `.data`
// becomes `.iso_stale_data`, which iso_contain.x pins at 0x2000_BFF0.
//
// Shared by two compilations, like build_syms.rs: os/gust/build.rs includes it
// with `#[path = "build_secname.rs"] mod build_secname;`, and tools/xtask/tests/
// gust_iso_rename.rs includes it the same way so the planted-input controls run
// on the host. No dependencies, no external tool: the rename cannot be skipped,
// so the symbol guard that follows it in build.rs always runs.
//
// How: no byte of the existing section-name table is rewritten. A copy of that
// table with the new name appended goes at the END of the file, the table's
// section header is pointed at the copy (sh_offset, sh_size), and the renamed
// section's sh_name is pointed at the appended name. Every other section keeps
// its sh_name and reads the same bytes it read before, so a name that shares
// its tail with the old one (`.rel.data` ending in `.data`) is left as it was.
// The old table stays in the file as unreferenced bytes. The section header
// table does not move.
//
// Every read is bounds-checked and every offset computation is checked; any
// malformed or ambiguous input is an Err, never a panic and never a pass.

/// ELF section type of a string table.
const SHT_STRTAB: u32 = 3;
/// ELF file type of a relocatable object, the only kind renamed here.
const ET_REL: u16 = 1;
/// Size of the ELF32 file header and of one ELF32 section header.
const EHDR_SIZE: usize = 52;
const SHDR_SIZE: usize = 40;
/// Offsets of the section-header fields this module reads or writes.
const SH_NAME: usize = 0;
const SH_TYPE: usize = 4;
const SH_OFFSET: usize = 16;
const SH_SIZE: usize = 20;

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

fn wr32(b: &mut [u8], o: usize, v: u32) -> Option<()> {
    b.get_mut(o..o.checked_add(4)?)?
        .copy_from_slice(&v.to_le_bytes());
    Some(())
}

/// The parsed layout this module needs.
struct Layout {
    shoff: usize,
    shentsize: usize,
    shnum: usize,
    shstrndx: usize,
    /// Section names in section-index order (index 0 included).
    names: Vec<Vec<u8>>,
}

impl Layout {
    /// File offset of section header `i`'s field at `off`.
    fn field_at(&self, i: usize, off: usize) -> Option<usize> {
        self.shoff
            .checked_add(self.shentsize.checked_mul(i)?)?
            .checked_add(off)
    }
}

fn parse(b: &[u8]) -> Result<Layout, String> {
    let bad = |what: &str| format!("not a well-formed ELF32 LE relocatable object: {what}");
    if b.get(0..4) != Some(b"\x7fELF".as_slice()) {
        return Err(bad("no ELF magic"));
    }
    if b.get(4) != Some(&1) || b.get(5) != Some(&1) {
        return Err(bad("not ELFCLASS32 / ELFDATA2LSB"));
    }
    if b.len() < EHDR_SIZE {
        return Err(bad("truncated ELF header"));
    }
    if rd16(b, 16) != Some(ET_REL) {
        return Err(bad("e_type is not ET_REL"));
    }
    let hdr = |o: usize| {
        rd16(b, o)
            .map(usize::from)
            .ok_or_else(|| bad("truncated ELF header"))
    };
    let shoff = rd32(b, 32)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| bad("truncated ELF header"))?;
    let (shentsize, shnum, shstrndx) = (hdr(46)?, hdr(48)?, hdr(50)?);
    if shentsize < SHDR_SIZE {
        return Err(bad("e_shentsize smaller than an ELF32 section header"));
    }
    // shnum == 0 means "count in section 0's sh_size" (or no sections) and
    // shstrndx >= shnum covers SHN_XINDEX: neither is produced by the objects
    // this renames, so both are refused rather than interpreted.
    if shnum == 0 || shstrndx == 0 || shstrndx >= shnum {
        return Err(bad(
            "no usable section-name table index (e_shnum / e_shstrndx)",
        ));
    }
    let end = shentsize
        .checked_mul(shnum)
        .and_then(|n| n.checked_add(shoff))
        .ok_or_else(|| bad("section header table overflows"))?;
    if end > b.len() {
        return Err(bad("section header table outside the file"));
    }
    let mut l = Layout {
        shoff,
        shentsize,
        shnum,
        shstrndx,
        names: Vec::new(),
    };
    let field = |i: usize, off: usize| -> Result<usize, String> {
        l.field_at(i, off)
            .and_then(|o| rd32(b, o))
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| bad("section header out of bounds"))
    };
    if field(shstrndx, SH_TYPE)? != SHT_STRTAB as usize {
        return Err(bad("e_shstrndx does not name a SHT_STRTAB section"));
    }
    let (str_off, str_size) = (field(shstrndx, SH_OFFSET)?, field(shstrndx, SH_SIZE)?);
    let strs = str_off
        .checked_add(str_size)
        .and_then(|e| b.get(str_off..e))
        .ok_or_else(|| bad("section-name table outside the file"))?;
    let mut names = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let n = field(i, SH_NAME)?;
        let tail = strs
            .get(n..)
            .ok_or_else(|| bad("section name outside the section-name table"))?;
        let len = tail
            .iter()
            .position(|&c| c == 0)
            .ok_or_else(|| bad("section name not NUL-terminated"))?;
        names.push(tail.get(..len).ok_or_else(|| bad("section name"))?.to_vec());
    }
    l.names = names;
    Ok(l)
}

/// Section names in section-index order (index 0, the null section, included).
/// Err on anything that is not a well-formed ELF32 LE relocatable object with a
/// readable section-name table.
// build.rs only renames; the host tests (gust_iso_rename.rs) read names back.
#[allow(dead_code)]
pub fn section_names(b: &[u8]) -> Result<Vec<String>, String> {
    Ok(parse(b)?
        .names
        .iter()
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect())
}

/// A copy of the object with the ONE section named `from` renamed to `to`.
///
/// Err (never a partial result) if the bytes are not a well-formed ELF32 LE
/// relocatable object, if no section or more than one section is named `from`,
/// if a section is already named `to`, if `from` is the section-name table
/// itself, or if `to` is empty or holds a NUL.
///
/// Postcondition, checked on the result by parsing it again: the same number of
/// sections, zero named `from`, exactly one named `to` (at the index `from` had),
/// every other section's name unchanged, and the original bytes changed only in
/// the renamed section's sh_name and the name table's sh_offset / sh_size.
pub fn rename_section(b: &[u8], from: &str, to: &str) -> Result<Vec<u8>, String> {
    if to.is_empty() || to.as_bytes().contains(&0) || from.is_empty() {
        return Err("section names must be non-empty and hold no NUL".to_owned());
    }
    let l = parse(b)?;
    let hits: Vec<usize> = (0..l.shnum)
        .filter(|&i| l.names.get(i).map(Vec::as_slice) == Some(from.as_bytes()))
        .collect();
    let target = match hits.as_slice() {
        [i] => *i,
        [] => return Err(format!("no section named {from}")),
        many => {
            return Err(format!(
                "{} sections named {from} (indices {many:?}); expected exactly one",
                many.len()
            ))
        }
    };
    if target == l.shstrndx {
        return Err(format!("{from} is the section-name table itself"));
    }
    if l.names.iter().any(|n| n.as_slice() == to.as_bytes()) {
        return Err(format!("a section is already named {to}"));
    }
    let err = || "offset arithmetic overflow while relocating the section-name table".to_owned();
    let tbl = |off: usize| l.field_at(l.shstrndx, off).ok_or_else(err);
    let (str_off_at, str_size_at) = (tbl(SH_OFFSET)?, tbl(SH_SIZE)?);
    let name_at = l.field_at(target, SH_NAME).ok_or_else(err)?;
    let str_off = rd32(b, str_off_at)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(err)?;
    let str_size = rd32(b, str_size_at)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(err)?;
    let old = str_off
        .checked_add(str_size)
        .and_then(|e| b.get(str_off..e))
        .ok_or_else(err)?;

    let mut out = b.to_vec();
    let new_off = out.len();
    out.extend_from_slice(old);
    out.extend_from_slice(to.as_bytes());
    out.push(0);
    let new_size = out.len().checked_sub(new_off).ok_or_else(err)?;
    let as32 = |v: usize| u32::try_from(v).map_err(|_| "object too large for ELF32".to_owned());
    wr32(&mut out, str_off_at, as32(new_off)?).ok_or_else(err)?;
    wr32(&mut out, str_size_at, as32(new_size)?).ok_or_else(err)?;
    wr32(&mut out, name_at, as32(str_size)?).ok_or_else(err)?;

    // Postcondition on the result, from a fresh parse.
    let post = parse(&out).map_err(|e| format!("rename produced an unreadable object: {e}"))?;
    if post.names.len() != l.names.len() {
        return Err("rename changed the number of sections".to_owned());
    }
    for (i, (before, after)) in l.names.iter().zip(&post.names).enumerate() {
        let want: &[u8] = if i == target { to.as_bytes() } else { before };
        if after.as_slice() != want {
            return Err(format!(
                "after the rename section {i} is named {:?}, expected {:?}",
                String::from_utf8_lossy(after),
                String::from_utf8_lossy(want)
            ));
        }
    }
    let count = |s: &str| {
        post.names
            .iter()
            .filter(|n| n.as_slice() == s.as_bytes())
            .count()
    };
    if count(from) != 0 || count(to) != 1 {
        return Err(format!(
            "after the rename {} section(s) named {from}, {} named {to}",
            count(from),
            count(to)
        ));
    }
    let allowed = |o: usize| {
        [str_off_at, str_size_at, name_at]
            .iter()
            .any(|&f| o >= f && o < f.saturating_add(4))
    };
    let stray = b
        .iter()
        .zip(&out)
        .enumerate()
        .any(|(o, (x, y))| x != y && !allowed(o));
    if stray || out.get(..b.len()).map(<[u8]>::len) != Some(b.len()) {
        return Err("rename changed bytes outside the three header fields it owns".to_owned());
    }
    Ok(out)
}
