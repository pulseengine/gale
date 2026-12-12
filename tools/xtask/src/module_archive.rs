//! The Zephyr module archive, written by gale rather than by the host (gale#586
//! item 10).
//!
//! The release used to run `git archive | gzip -n -9`. Two builds on one runner
//! agreed, but the bytes were a function of the host's git (tar layout, pax
//! header, `tar.umask`) and gzip (the deflate implementation, its level, the
//! header's OS byte) as well as of the commit. Here every byte is written by
//! this file, from the commit alone:
//!
//!   * CONTENT is read from git's object store (`ls-tree`, `cat-file`), whose
//!     blob bytes and modes are part of the commit, not of the git version.
//!   * TAR is ustar with fixed fields: entries sorted by path bytes, every mtime
//!     the commit time, uid/gid 0, no user or group names, mode 0644/0755, no
//!     pax or GNU extension headers, two zero blocks at the end.
//!   * GZIP has the fixed header `1f 8b 08 00 00000000 00 ff` (no name, no
//!     mtime, OS "unknown") and one deflate block with the fixed Huffman code,
//!     whose matches come from the LZ77 search below: plain integer code with
//!     fixed limits, so its output depends on no host, word size, or crate
//!     version.
//!
//! The decoder here is deliberately strict: it accepts exactly that form and
//! nothing else, so the gate can tell a canonical archive from one a host tool
//! produced (dynamic Huffman blocks, an OS byte, a 0664 mode, a pax header).

use crate::sha256;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// "Exactly the module tree": zephyr/module.yml and what its build references,
/// transitively, and nothing else. The gate extracts the archive and builds the
/// module's crate from it, so a missing entry fails there rather than in a
/// consumer's west build.
///   zephyr/               module.yml, CMakeLists.txt, Kconfig, the C shims
///   ffi/                  CMakeLists.txt runs cargo on ffi/Cargo.toml
///   Cargo.toml, plain/    ffi depends on gale = { path = ".." }, lib at plain/src
///   Cargo.lock(s)         locked builds
///   rust-toolchain.toml   the toolchain the build pins
///   benches/sem_bench.rs  Cargo.toml declares [[bench]] sem_bench; cargo refuses
///                         to parse the manifest without it (found by the gate)
///   LICENSE
pub const MODULE_PATHS: &[&str] = &[
    "zephyr",
    "ffi/Cargo.toml",
    "ffi/Cargo.lock",
    "ffi/include",
    "ffi/src",
    "Cargo.toml",
    "Cargo.lock",
    "plain",
    "rust-toolchain.toml",
    "benches/sem_bench.rs",
    "LICENSE",
];

/// The gzip member header every archive carries: magic, CM=deflate, FLG=0,
/// MTIME=0, XFL=0, OS=255 ("unknown", so no host OS is recorded).
pub const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];

/// One regular file of the archive, path relative to the archive prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    /// 0o644 or 0o755
    pub mode: u32,
    pub data: Vec<u8>,
}

/// The archive's directory name: `gale-zephyr-module-<version>/`.
pub fn prefix(version: &str) -> String {
    format!("gale-zephyr-module-{version}/")
}

/// A version is a path component: no separators, nothing a shell or tar would
/// reinterpret.
pub fn version_ok(v: &str) -> bool {
    !v.is_empty()
        && v != "."
        && v != ".."
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

// ---------------------------------------------------------------- CRC-32 ----

/// CRC-32 (IEEE 802.3, reflected 0xEDB88320), as gzip's trailer needs.
pub fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = !0u32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

// --------------------------------------------------------------- deflate ----

const LBASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195,
    227, 258,
];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073,
    4097, 6145, 8193, 12289, 16385, 24577,
];
const DEXT: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

const WSIZE: usize = 32768;
const HBITS: u32 = 15;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
/// How many earlier positions with the same 3-byte hash are tried. Part of the
/// format: changing it changes the bytes (the gate's golden vector says so).
pub const MAX_CHAIN: usize = 128;
/// A match at least this long is taken without looking one byte ahead.
const LAZY_LIMIT: usize = 32;

struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn put(&mut self, v: u32, len: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += len;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    /// A Huffman code goes out most-significant bit first.
    fn put_code(&mut self, code: u32, len: u32) {
        let mut r = 0;
        for i in 0..len {
            r |= ((code >> i) & 1) << (len - 1 - i);
        }
        self.put(r, len);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

/// RFC 1951 3.2.6, the fixed literal/length code.
fn put_symbol(b: &mut Bits, v: u32) {
    match v {
        0..=143 => b.put_code(0x30 + v, 8),
        144..=255 => b.put_code(0x190 + v - 144, 9),
        256..=279 => b.put_code(v - 256, 7),
        _ => b.put_code(0xc0 + v - 280, 8),
    }
}

fn put_match(b: &mut Bits, len: usize, dist: usize) {
    let li = LBASE.iter().rposition(|&x| x as usize <= len).unwrap_or(0);
    put_symbol(b, 257 + li as u32);
    b.put((len - LBASE[li] as usize) as u32, LEXT[li] as u32);
    let di = DBASE.iter().rposition(|&x| x as usize <= dist).unwrap_or(0);
    b.put_code(di as u32, 5);
    b.put((dist - DBASE[di] as usize) as u32, DEXT[di] as u32);
}

fn hash3(d: &[u8], i: usize) -> usize {
    (((d[i] as usize) << 10) ^ ((d[i + 1] as usize) << 5) ^ d[i + 2] as usize) & ((1 << HBITS) - 1)
}

struct Lz<'a> {
    d: &'a [u8],
    head: Vec<usize>,
    prev: Vec<usize>,
    chain: usize,
}

const NONE: usize = usize::MAX;

impl Lz<'_> {
    fn insert(&mut self, i: usize) {
        if i + MIN_MATCH <= self.d.len() {
            let h = hash3(self.d, i);
            self.prev[i % WSIZE] = self.head[h];
            self.head[h] = i;
        }
    }
    /// Longest earlier match for position `i` (not yet inserted), ties to the
    /// nearest. (0, 0) when none reaches MIN_MATCH.
    fn find(&self, i: usize) -> (usize, usize) {
        let d = self.d;
        if i + MIN_MATCH > d.len() || self.chain == 0 {
            return (0, 0);
        }
        let max = (d.len() - i).min(MAX_MATCH);
        let (mut best, mut best_d) = (0, 0);
        let mut cand = self.head[hash3(d, i)];
        let mut left = self.chain;
        while cand != NONE && i - cand <= WSIZE && left > 0 {
            let mut l = 0;
            while l < max && d[cand + l] == d[i + l] {
                l += 1;
            }
            if l > best {
                best = l;
                best_d = i - cand;
                if l == max {
                    break;
                }
            }
            cand = self.prev[cand % WSIZE];
            left -= 1;
        }
        if best >= MIN_MATCH {
            (best, best_d)
        } else {
            (0, 0)
        }
    }
}

/// One final deflate block, fixed Huffman code, matches searched `chain` deep
/// (0 = literals only; the gate's self-test uses that as a planted variant).
pub fn deflate_with(data: &[u8], chain: usize) -> Vec<u8> {
    let mut b = Bits { out: Vec::with_capacity(data.len() / 3), acc: 0, n: 0 };
    b.put(1, 1); // BFINAL
    b.put(1, 2); // BTYPE = 01, fixed Huffman
    let mut lz = Lz { d: data, head: vec![NONE; 1 << HBITS], prev: vec![NONE; WSIZE], chain };
    let mut i = 0;
    while i < data.len() {
        let (l, dist) = lz.find(i);
        lz.insert(i);
        if l == 0 {
            put_symbol(&mut b, data[i] as u32);
            i += 1;
            continue;
        }
        if l < LAZY_LIMIT && i + 1 < data.len() && lz.find(i + 1).0 > l {
            put_symbol(&mut b, data[i] as u32);
            i += 1;
            continue;
        }
        put_match(&mut b, l, dist);
        for k in i + 1..i + l {
            lz.insert(k);
        }
        i += l;
    }
    put_symbol(&mut b, 256);
    b.finish()
}

pub fn deflate(data: &[u8]) -> Vec<u8> {
    deflate_with(data, MAX_CHAIN)
}

struct BitReader<'a> {
    d: &'a [u8],
    pos: usize, // in bits
}

impl BitReader<'_> {
    fn bit(&mut self) -> Result<u32, String> {
        let byte = *self.d.get(self.pos / 8).ok_or("deflate stream truncated")?;
        let v = (byte >> (self.pos % 8)) & 1;
        self.pos += 1;
        Ok(v as u32)
    }
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Ok(v)
    }
    fn code(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }
}

/// Inflate exactly ONE final fixed-Huffman block, the only form `deflate`
/// writes. Returns the data and the bytes consumed. Anything else -- a stored
/// or dynamic block, a non-final block, reserved symbols -- is an error.
pub fn inflate_fixed(d: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut r = BitReader { d, pos: 0 };
    if r.bits(1)? != 1 {
        return Err("deflate: first block is not final (canonical form is one block)".into());
    }
    let bt = r.bits(2)?;
    if bt != 1 {
        let kind = ["stored", "fixed", "dynamic Huffman", "reserved"][bt as usize];
        return Err(format!("deflate: a {kind} block (canonical form is one fixed-Huffman block)"));
    }
    let mut out: Vec<u8> = Vec::new();
    loop {
        let mut c = r.code(7)?;
        let sym = if c <= 0b001_0111 {
            256 + c
        } else {
            c = (c << 1) | r.bit()?;
            if (0x30..=0xbf).contains(&c) {
                c - 0x30
            } else if (0xc0..=0xc7).contains(&c) {
                280 + c - 0xc0
            } else {
                c = (c << 1) | r.bit()?;
                144 + c - 0x190
            }
        };
        match sym {
            0..=255 => out.push(sym as u8),
            256 => break,
            257..=285 => {
                let li = (sym - 257) as usize;
                let len = LBASE[li] as usize + r.bits(LEXT[li] as u32)? as usize;
                let di = r.code(5)? as usize;
                if di >= 30 {
                    return Err(format!("deflate: reserved distance code {di}"));
                }
                let dist = DBASE[di] as usize + r.bits(DEXT[di] as u32)? as usize;
                if dist > out.len() {
                    return Err("deflate: distance before the start of the data".into());
                }
                let s = out.len() - dist;
                for k in 0..len {
                    out.push(out[s + k]);
                }
            }
            _ => return Err(format!("deflate: reserved length symbol {sym}")),
        }
    }
    Ok((out, r.pos.div_ceil(8)))
}

// ------------------------------------------------------------------ gzip ----

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = GZIP_HEADER.to_vec();
    out.extend(deflate(data));
    out.extend(crc32(data).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

/// The member's payload, if and only if `gz` is a canonical gzip member: the
/// fixed header, one fixed-Huffman block, a matching trailer, nothing after.
pub fn gunzip_canonical(gz: &[u8]) -> Result<Vec<u8>, String> {
    if gz.len() < 18 {
        return Err("gzip: shorter than a header and trailer".into());
    }
    if gz[..10] != GZIP_HEADER {
        let what = if gz[..3] != GZIP_HEADER[..3] {
            "not a gzip/deflate member".to_string()
        } else if gz[3] != 0 {
            format!("FLG = {:#04x} (a name, comment, or extra field is host data)", gz[3])
        } else if gz[4..8] != [0, 0, 0, 0] {
            "MTIME is set (the build time is host data)".to_string()
        } else if gz[8] != 0 {
            format!("XFL = {} (a level hint from the host's gzip)", gz[8])
        } else {
            format!("OS = {} (the host's operating system; canonical is 255)", gz[9])
        };
        return Err(format!("gzip header: {what}"));
    }
    let (data, used) = inflate_fixed(&gz[10..])?;
    let t = 10 + used;
    if gz.len() != t + 8 {
        return Err(format!("gzip: {} byte(s) after the trailer", gz.len() as i64 - (t + 8) as i64));
    }
    let crc = u32::from_le_bytes([gz[t], gz[t + 1], gz[t + 2], gz[t + 3]]);
    let isize = u32::from_le_bytes([gz[t + 4], gz[t + 5], gz[t + 6], gz[t + 7]]);
    if crc != crc32(&data) {
        return Err("gzip: trailer CRC-32 does not match the data".into());
    }
    if isize != data.len() as u32 {
        return Err("gzip: trailer size does not match the data".into());
    }
    Ok(data)
}

// ------------------------------------------------------------------- tar ----

fn octal(field: &mut [u8], v: u64) {
    let s = format!("{:0w$o}", v, w = field.len() - 1);
    field[..s.len()].copy_from_slice(s.as_bytes());
    field[s.len()] = 0;
}

fn checksum(h: &[u8; 512]) -> u32 {
    h.iter()
        .enumerate()
        .map(|(i, &b)| if (148..156).contains(&i) { b' ' as u32 } else { b as u32 })
        .sum()
}

/// Rewrite a header's checksum field after editing it (also used by the
/// self-test to plant edited headers that are otherwise valid).
pub fn seal(h: &mut [u8; 512]) {
    let c = checksum(h);
    let s = format!("{c:06o}");
    h[148..154].copy_from_slice(s.as_bytes());
    h[154] = 0;
    h[155] = b' ';
}

fn header(name: &str, mode: u32, size: u64, mtime: u64, dir: bool) -> Result<[u8; 512], String> {
    if name.len() > 100 {
        return Err(format!("{name}: longer than the 100-byte ustar name field"));
    }
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    octal(&mut h[100..108], mode as u64);
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], size);
    octal(&mut h[136..148], mtime);
    h[156] = if dir { b'5' } else { b'0' };
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    octal(&mut h[329..337], 0);
    octal(&mut h[337..345], 0);
    seal(&mut h);
    Ok(h)
}

/// The tar stream: every directory then file under `prefix`, sorted by name
/// bytes (a directory `d/` sorts before everything in it), then two zero blocks.
pub fn tar(prefix: &str, mtime: u64, entries: &[Entry]) -> Result<Vec<u8>, String> {
    let mut items: BTreeMap<String, Option<&Entry>> = BTreeMap::new();
    items.insert(prefix.to_string(), None);
    for e in entries {
        if e.path.is_empty() || e.path.ends_with('/') || e.path.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
            return Err(format!("{:?}: not a plain relative file path", e.path));
        }
        if e.mode != 0o644 && e.mode != 0o755 {
            return Err(format!("{}: mode {:o} (only 0644 and 0755 are canonical)", e.path, e.mode));
        }
        let mut at = 0;
        while let Some(k) = e.path[at..].find('/') {
            at += k + 1;
            items.insert(format!("{prefix}{}", &e.path[..at]), None);
        }
        if items.insert(format!("{prefix}{}", e.path), Some(e)).is_some() {
            return Err(format!("{}: listed twice, or also a directory", e.path));
        }
    }
    let mut out = Vec::new();
    for (name, e) in &items {
        match e {
            None => out.extend(header(name, 0o755, 0, mtime, true)?),
            Some(e) => {
                out.extend(header(name, e.mode, e.data.len() as u64, mtime, false)?);
                out.extend(&e.data);
                out.resize(out.len().div_ceil(512) * 512, 0);
            }
        }
    }
    out.resize(out.len() + 1024, 0);
    Ok(out)
}

fn field_octal(h: &[u8], what: &str) -> Result<u64, String> {
    let (digits, nul) = h.split_at(h.len() - 1);
    if nul != [0] || !digits.iter().all(|b| (b'0'..=b'7').contains(b)) {
        return Err(format!("tar: {what} field is not zero-padded octal + NUL"));
    }
    Ok(u64::from_str_radix(std::str::from_utf8(digits).unwrap_or("x"), 8).unwrap_or(0))
}

/// The files of `t`, if and only if it is the canonical tar stream for them
/// under `prefix` with every mtime `mtime`. Each refusal names the field.
pub fn untar_canonical(t: &[u8], prefix: &str, mtime: u64) -> Result<Vec<Entry>, String> {
    if t.len() % 512 != 0 {
        return Err("tar: length is not a multiple of 512".into());
    }
    let mut files = Vec::new();
    let mut last: Option<String> = None;
    let mut at = 0;
    loop {
        let blk: &[u8; 512] = t.get(at..at + 512).and_then(|s| s.try_into().ok()).ok_or("tar: no end-of-archive blocks")?;
        if blk.iter().all(|&b| b == 0) {
            if t.len() != at + 1024 || t[at..].iter().any(|&b| b != 0) {
                return Err("tar: the end is not exactly two zero blocks".into());
            }
            break;
        }
        let name_end = blk[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8(blk[..name_end].to_vec()).map_err(|_| "tar: name is not UTF-8")?;
        let ctx = |m: &str| format!("tar entry {name:?}: {m}");
        if blk[name_end..100].iter().any(|&b| b != 0) {
            return Err(ctx("bytes after the name's NUL"));
        }
        let stored = field_octal(&blk[148..155], "checksum").map_err(|e| ctx(&e))?;
        if stored != checksum(blk) as u64 || blk[155] != b' ' {
            return Err(ctx("header checksum is wrong"));
        }
        if &blk[257..265] != b"ustar\x0000" {
            return Err(ctx("not a POSIX ustar header (GNU or v7 format)"));
        }
        let dir = match blk[156] {
            b'0' => false,
            b'5' => true,
            b'g' | b'x' => return Err(ctx("a pax extended header (host tar or git metadata)")),
            f => return Err(ctx(&format!("type flag {:?} (only files and directories are canonical)", f as char))),
        };
        let mode = field_octal(&blk[100..108], "mode").map_err(|e| ctx(&e))?;
        let ok_mode = if dir { mode == 0o755 } else { mode == 0o644 || mode == 0o755 };
        if !ok_mode {
            return Err(ctx(&format!("mode {mode:o} (a host umask; canonical is 0644/0755)")));
        }
        if field_octal(&blk[108..116], "uid").map_err(|e| ctx(&e))? != 0
            || field_octal(&blk[116..124], "gid").map_err(|e| ctx(&e))? != 0
        {
            return Err(ctx("uid/gid is not 0 (the building user is host data)"));
        }
        if blk[265..329].iter().any(|&b| b != 0) {
            return Err(ctx("user/group name is set (the building user is host data)"));
        }
        if &blk[329..345] != b"0000000\x000000000\x00" {
            return Err(ctx("device number fields are not canonical"));
        }
        if blk[157..257].iter().any(|&b| b != 0) || blk[345..].iter().any(|&b| b != 0) {
            return Err(ctx("link name, ustar prefix, or padding is set"));
        }
        let m = field_octal(&blk[136..148], "mtime").map_err(|e| ctx(&e))?;
        if m != mtime {
            return Err(ctx(&format!("mtime {m}, not the commit time {mtime}")));
        }
        let size = field_octal(&blk[124..136], "size").map_err(|e| ctx(&e))? as usize;
        if dir != name.ends_with('/') || (dir && size != 0) {
            return Err(ctx("directory flag, trailing slash, and size disagree"));
        }
        if !name.starts_with(prefix) {
            return Err(ctx(&format!("outside the archive prefix {prefix}")));
        }
        if let Some(l) = &last {
            if l.as_bytes() >= name.as_bytes() {
                return Err(ctx(&format!("out of order (after {l:?}; canonical order is by name bytes)")));
            }
        }
        last = Some(name.clone());
        at += 512;
        let body = t.get(at..at + size).ok_or_else(|| ctx("body runs past the end"))?;
        let padded = size.div_ceil(512) * 512;
        if t.get(at + size..at + padded).is_none_or(|p| p.iter().any(|&b| b != 0)) {
            return Err(ctx("padding after the body is not zero"));
        }
        if !dir {
            files.push(Entry { path: name[prefix.len()..].to_string(), mode: mode as u32, data: body.to_vec() });
        }
        at += padded;
    }
    Ok(files)
}

// ------------------------------------------------------------------- git ----

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        return Err(format!("git {} exited {}: {}", args.join(" "), out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout)
}

/// The commit time of `rev`: the archive's one timestamp.
pub fn commit_time(repo: &Path, rev: &str) -> Result<u64, String> {
    let out = git(repo, &["log", "-1", "--format=%ct", rev, "--"])?;
    String::from_utf8_lossy(&out).trim().parse().map_err(|e| format!("commit time of {rev}: {e}"))
}

/// The files under `paths` at `rev`, from the object store. Every path must
/// match at least one tracked file (a path matching nothing would silently
/// shrink the archive); anything but a regular file is refused.
pub fn tree_entries(repo: &Path, rev: &str, paths: &[&str]) -> Result<Vec<Entry>, String> {
    let mut want: BTreeMap<String, (u32, String)> = BTreeMap::new();
    for p in paths {
        let out = git(repo, &["ls-tree", "-r", "-z", "--full-tree", rev, "--", p])?;
        let mut n = 0;
        for rec in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
            let rec = std::str::from_utf8(rec).map_err(|_| "ls-tree: non-UTF-8 path")?;
            let (meta, path) = rec.split_once('\t').ok_or("ls-tree: malformed record")?;
            let f: Vec<&str> = meta.split(' ').collect();
            let mode = match (f.first(), f.get(1)) {
                (Some(&"100644"), Some(&"blob")) => 0o644,
                (Some(&"100755"), Some(&"blob")) => 0o755,
                _ => return Err(format!("{path}: git mode {meta} is not a regular file")),
            };
            want.insert(path.to_string(), (mode, f.get(2).unwrap_or(&"").to_string()));
            n += 1;
        }
        if n == 0 {
            return Err(format!("module path '{p}' matches no tracked file at {rev}"));
        }
    }
    let ids: String = want.values().map(|(_, id)| format!("{id}\n")).collect();
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git cat-file: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("git cat-file: no stdin")?;
    let writer = std::thread::spawn(move || stdin.write_all(ids.as_bytes()));
    let mut out = Vec::new();
    child.stdout.take().ok_or("git cat-file: no stdout")?.read_to_end(&mut out).map_err(|e| format!("git cat-file: {e}"))?;
    let st = child.wait().map_err(|e| format!("git cat-file: {e}"))?;
    if !st.success() || !matches!(writer.join(), Ok(Ok(()))) {
        return Err("git cat-file --batch failed".into());
    }
    let mut at = 0;
    let mut entries = Vec::new();
    for (path, (mode, id)) in want {
        let nl = out[at..].iter().position(|&b| b == b'\n').ok_or("cat-file: truncated")? + at;
        let head = String::from_utf8_lossy(&out[at..nl]).to_string();
        let f: Vec<&str> = head.split(' ').collect();
        if f.len() != 3 || f[0] != id || f[1] != "blob" {
            return Err(format!("cat-file: unexpected record {head:?} for {path}"));
        }
        let size: usize = f[2].parse().map_err(|_| "cat-file: bad size")?;
        let data = out.get(nl + 1..nl + 1 + size).ok_or("cat-file: truncated")?.to_vec();
        at = nl + 1 + size + 1;
        entries.push(Entry { path, mode, data });
    }
    Ok(entries)
}

/// The archive's bytes for `version` at `rev`.
pub fn build(repo: &Path, version: &str, rev: &str, paths: &[&str]) -> Result<Vec<u8>, String> {
    if !version_ok(version) {
        return Err(format!("version {version:?}: only [A-Za-z0-9._+-] may name the archive"));
    }
    let mtime = commit_time(repo, rev)?;
    let entries = tree_entries(repo, rev, paths)?;
    Ok(gzip(&tar(&prefix(version), mtime, &entries)?))
}

/// `xtask zephyr-module-archive <version> <out-dir> [<rev>]`: write
/// `<out-dir>/gale-zephyr-module-<version>.tar.gz` and print its path.
pub fn cmd(repo: &Path, args: &[String]) -> i32 {
    use crate::verdict::{EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
    let (version, out_dir, rev) = match args {
        [v, o] => (v, o, "HEAD"),
        [v, o, r] => (v, o, r.as_str()),
        _ => {
            eprintln!("usage: xtask zephyr-module-archive <version> <out-dir> [<rev>]");
            return EXIT_USAGE;
        }
    };
    let bytes = match build(repo, version, rev, MODULE_PATHS) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("xtask: zephyr-module-archive: {e}");
            return EXIT_REFUSED;
        }
    };
    let out = Path::new(out_dir).join(format!("gale-zephyr-module-{version}.tar.gz"));
    if let Err(e) = std::fs::create_dir_all(out_dir).and_then(|_| std::fs::write(&out, &bytes)) {
        eprintln!("xtask: zephyr-module-archive: {}: {e}", out.display());
        return EXIT_REFUSED;
    }
    eprintln!("sha256 {}", sha256::hex(&bytes));
    println!("{}", out.display());
    EXIT_PASS
}

// ---------------------------------------------------------- golden vector ----

/// A fixed input that exercises every part of the writer: nested and sibling
/// directories, an executable, an empty file, a file ending inside a block,
/// runs longer than the 258-byte match limit, data past the 32 KiB window, and
/// incompressible bytes. It is built in code, not read from git, so its archive
/// depends on the writer alone.
pub fn golden_entries() -> Vec<Entry> {
    let mut lcg: u32 = 0x2545_f491;
    let mut noise = Vec::with_capacity(70_000);
    for _ in 0..70_000 {
        lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        noise.push((lcg >> 24) as u8);
    }
    let text: Vec<u8> = (0..3000u32)
        .flat_map(|i| format!("line {i:05}: the module tree is a function of the commit alone\n").into_bytes())
        .collect();
    vec![
        Entry { path: "zephyr/module.yml".into(), mode: 0o644, data: b"name: gale\nbuild:\n  cmake: zephyr\n".to_vec() },
        Entry { path: "zephyr/empty".into(), mode: 0o644, data: Vec::new() },
        Entry { path: "a/b/c/text.txt".into(), mode: 0o644, data: text },
        Entry { path: "a/run.sh".into(), mode: 0o755, data: b"#!/bin/sh\nexit 0\n".to_vec() },
        Entry { path: "a-b/noise.bin".into(), mode: 0o644, data: noise },
        Entry { path: "runs".into(), mode: 0o644, data: [vec![b'x'; 1000], vec![0; 700], b"xyz".repeat(400)].concat() },
    ]
}

pub const GOLDEN_VERSION: &str = "golden";
pub const GOLDEN_MTIME: u64 = 1_700_000_000;

pub fn golden_archive() -> Result<Vec<u8>, String> {
    Ok(gzip(&tar(&prefix(GOLDEN_VERSION), GOLDEN_MTIME, &golden_entries())?))
}

/// sha256 of `golden_archive()`, recorded on macOS arm64 (Apple Silicon). Any
/// other host that computes a different value has a writer whose bytes depend
/// on the host, and the gate fails there. A deliberate format change updates
/// this value in the same commit.
pub const GOLDEN_SHA256: &str = "4b94d3a2ad64016fd9677da5acd237eb0d63cb81148bf592aa37bcc32deb6c73";

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(d: &[u8]) {
        for chain in [0, 1, MAX_CHAIN] {
            let z = deflate_with(d, chain);
            let (back, used) = inflate_fixed(&z).expect("inflate");
            assert_eq!(back, d, "chain {chain}");
            assert_eq!(used, z.len());
        }
    }

    #[test]
    fn crc32_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn deflate_roundtrips() {
        roundtrip(b"");
        roundtrip(b"a");
        roundtrip(b"abcabcabcabcabcabcabc");
        roundtrip(&[7u8; 100_000]);
        for e in golden_entries() {
            roundtrip(&e.data);
        }
        let all: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        roundtrip(&all);
    }

    #[test]
    fn archive_roundtrips_and_is_canonical() {
        let a = golden_archive().unwrap();
        let t = gunzip_canonical(&a).unwrap();
        let files = untar_canonical(&t, &prefix(GOLDEN_VERSION), GOLDEN_MTIME).unwrap();
        let mut want = golden_entries();
        want.sort_by(|x, y| x.path.cmp(&y.path));
        assert_eq!(files, want);
    }

    #[test]
    fn golden_sha256() {
        assert_eq!(sha256::hex(&golden_archive().unwrap()), GOLDEN_SHA256);
    }

    #[test]
    fn versions() {
        assert!(version_ok("0.11.0") && version_ok("check") && version_ok("1.0.0-rc.1+b"));
        assert!(!version_ok("") && !version_ok("..") && !version_ok("a/b") && !version_ok("a b"));
    }
}
