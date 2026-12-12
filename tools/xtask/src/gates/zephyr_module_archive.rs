//! The Zephyr module archive is reproducible across hosts, self-contained, and
//! named.
//!
//! gale#463: varve layers carry gale as a verified Zephyr module by consuming
//! `gale-zephyr-module-<version>.tar.gz` from the cosign-signed release. The
//! properties that make that archive worth signing are each checked here
//! rather than assumed:
//!
//!   * REPRODUCIBLE -- two builds from the same commit, through the release's
//!     own entry point (the script), are byte-identical.
//!   * CANONICAL -- the bytes are a function of the commit alone (gale#586 item
//!     10). Two builds on one runner agreeing says nothing about another host:
//!     the old `git archive | gzip -n -9` matched itself on every runner and
//!     still encoded that host's gzip, tar.umask and git version. The archive is
//!     now written by `module_archive` (no host tar or gzip), and this rule
//!     decodes the SHIPPED bytes with a strict decoder that accepts only that
//!     writer's form -- fixed gzip header, one fixed-Huffman block, sorted ustar
//!     entries with the commit's mtime, uid/gid 0, no names, 0644/0755 -- and
//!     then requires that re-encoding the decoded content gives the same bytes.
//!   * CONTENT -- the archive holds exactly the commit's files under the module
//!     paths, byte for byte, with their git modes.
//!   * CROSS-HOST ORACLE -- the writer's output on a fixed input
//!     (`golden_archive`) has the sha256 recorded on another host (macOS arm64).
//!     CI's Linux runners recompute it, so the comparison crosses hosts.
//!   * SELF-CONTAINED -- the extracted archive builds the module's crate on its
//!     own. The root Cargo.toml declares `[[bench]] sem_bench`, and cargo refuses
//!     to parse the manifest without that file; only building from the
//!     extraction finds that class.
//!   * NAMED -- `zephyr/module.yml` carries `name: gale`, so a consumer's module
//!     name-collision check does not depend on what directory it unpacked into.

use crate::module_archive::{self as ma, Entry};
use crate::verdict::Verdict;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const NAME: &str = "zephyr-module-archive";

const SCRIPT: &str = "scripts/zephyr-module-archive.sh";
const VERSION: &str = "check";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "gale-xtask-zmod-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&p)?;
        Ok(Scratch(p))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_cmd(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim().chars().take(600).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Build the archive into `dir` via the script the release runs; return its path.
fn build(repo: &Path, dir: &Path) -> Result<PathBuf, String> {
    let printed = run_cmd(Command::new("bash").arg(repo.join(SCRIPT)).arg(VERSION).arg(dir).current_dir(repo))?;
    let p = PathBuf::from(printed.lines().last().unwrap_or(""));
    if !p.is_file() {
        return Err(format!("script reported {} but no such file", p.display()));
    }
    Ok(p)
}

/// Does `module.yml` text declare the module name `gale` at top level?
fn names_gale(module_yml: &str) -> bool {
    module_yml.lines().any(|l| {
        let t = l.trim_end();
        // top level only: an indented `name:` belongs to a nested mapping
        !t.starts_with(' ') && t.strip_prefix("name:").map(|v| v.trim().trim_matches('"')) == Some("gale")
    })
}

/// Rule REPRODUCIBLE.
fn reproducible(a: &[u8], b: &[u8]) -> bool {
    a == b
}

/// Rule CANONICAL: the files, if `gz` is exactly the writer's encoding of them
/// for `version` at `mtime`. The strict decode names the first host-shaped
/// field; the re-encode catches anything the field checks cannot see (another
/// compressor's match choices, a missing or extra directory entry).
fn canonical(gz: &[u8], version: &str, mtime: u64) -> Result<Vec<Entry>, String> {
    let t = ma::gunzip_canonical(gz)?;
    let pfx = ma::prefix(version);
    let files = ma::untar_canonical(&t, &pfx, mtime)?;
    if ma::gzip(&ma::tar(&pfx, mtime, &files)?) != gz {
        return Err("the bytes are not the canonical encoding of their own content \
                    (another compressor, or another tar layout)"
            .into());
    }
    Ok(files)
}

/// Rule CONTENT: differences between the archive's files and the commit's.
fn content_diff(got: &[Entry], want: &[Entry]) -> Vec<String> {
    let index = |es: &[Entry]| -> BTreeMap<String, (u32, String)> {
        es.iter().map(|e| (e.path.clone(), (e.mode, crate::sha256::hex(&e.data)))).collect()
    };
    let (g, w) = (index(got), index(want));
    let mut d = Vec::new();
    for (p, (wm, wh)) in &w {
        match g.get(p) {
            None => d.push(format!("missing {p}")),
            Some((gm, _)) if gm != wm => d.push(format!("{p}: mode {gm:o}, the commit has {wm:o}")),
            Some((_, gh)) if gh != wh => d.push(format!("{p}: bytes differ from the commit")),
            _ => {}
        }
    }
    for p in g.keys().filter(|p| !w.contains_key(*p)) {
        d.push(format!("extra {p} (not a module path at the commit)"));
    }
    d
}

/// Rule CROSS-HOST ORACLE.
fn golden_matches(archive: &[u8]) -> bool {
    crate::sha256::hex(archive) == ma::GOLDEN_SHA256
}

/// Extract `archive` into `into` and build the module crate from it, with a
/// target dir inside the scratch so no cached artifact from the real checkout
/// can stand in for a missing file. The host's tar does the extraction: it is
/// what a consumer runs, and an independent decoder of the writer's output.
fn builds_standalone(archive: &Path, into: &Path) -> Result<(), String> {
    run_cmd(Command::new("tar").arg("xzf").arg(archive).arg("-C").arg(into))?;
    let root = into.join(format!("gale-zephyr-module-{VERSION}"));
    run_cmd(
        Command::new("cargo")
            .args(["check", "--locked", "--quiet", "--manifest-path", "ffi/Cargo.toml", "--target-dir"])
            .arg(into.join("target"))
            .current_dir(&root),
    )
    .map(|_| ())
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    if !repo.join(SCRIPT).is_file() {
        return Verdict::Refused(format!("{SCRIPT} is missing -- nothing produces the archive"));
    }
    let s = match Scratch::new() {
        Ok(s) => s,
        Err(e) => return Verdict::Refused(format!("scratch dir: {e}")),
    };
    let (a_dir, b_dir, x_dir) = (s.path().join("a"), s.path().join("b"), s.path().join("x"));
    for d in [&a_dir, &b_dir, &x_dir] {
        if let Err(e) = std::fs::create_dir_all(d) {
            return Verdict::Refused(format!("scratch dir: {e}"));
        }
    }
    let a = match build(repo, &a_dir) {
        Ok(p) => p,
        Err(e) => return Verdict::Refused(format!("first build: {e}")),
    };
    let b = match build(repo, &b_dir) {
        Ok(p) => p,
        Err(e) => return Verdict::Refused(format!("second build: {e}")),
    };
    let (Ok(ab), Ok(bb)) = (std::fs::read(&a), std::fs::read(&b)) else {
        return Verdict::Refused("cannot read the built archives".into());
    };
    let mtime = match ma::commit_time(repo, "HEAD") {
        Ok(t) => t,
        Err(e) => return Verdict::Refused(e),
    };
    let want = match ma::tree_entries(repo, "HEAD", ma::MODULE_PATHS) {
        Ok(w) => w,
        Err(e) => return Verdict::Refused(format!("the commit's module files: {e}")),
    };
    let golden = match ma::golden_archive() {
        Ok(g) => g,
        Err(e) => return Verdict::Refused(format!("golden archive: {e}")),
    };

    let mut lines = vec![format!("archive: {} bytes, sha256 {}", ab.len(), crate::sha256::hex(&ab))];
    let mut fail = Vec::new();
    if reproducible(&ab, &bb) {
        lines.push("reproducible: two builds byte-identical".into());
    } else {
        fail.push("NOT REPRODUCIBLE: two builds from the same commit differ".to_string());
    }
    match canonical(&ab, VERSION, mtime) {
        Ok(files) => {
            lines.push("canonical: fixed gzip header, one fixed-Huffman block, sorted ustar, commit mtime, uid/gid 0, re-encodes to itself".into());
            let d = content_diff(&files, &want);
            if d.is_empty() {
                lines.push(format!("content: the commit's {} module files, byte for byte", want.len()));
            } else {
                fail.push(format!("CONTENT differs from the commit: {}", d.join("; ")));
            }
        }
        Err(e) => fail.push(format!("NOT CANONICAL (host-dependent bytes): {e}")),
    }
    if golden_matches(&golden) {
        lines.push(format!("cross-host oracle: the golden archive's sha256 is the one recorded on macOS arm64 ({})", ma::GOLDEN_SHA256));
    } else {
        fail.push(format!(
            "CROSS-HOST: the golden archive here is {}, recorded {} -- the writer's bytes depend on the host (or the format changed without updating the record)",
            crate::sha256::hex(&golden),
            ma::GOLDEN_SHA256
        ));
    }
    match builds_standalone(&a, &x_dir) {
        Ok(()) => lines.push("self-contained: ffi builds from the extracted archive alone".into()),
        Err(e) => fail.push(format!("NOT SELF-CONTAINED: the extracted archive does not build: {e}")),
    }
    // The name is read from the ARCHIVE, not the working tree: the archive is
    // built from the commit, and it is what a consumer receives. (A first draft
    // read the working tree and passed with the fix still uncommitted.)
    let shipped = x_dir.join(format!("gale-zephyr-module-{VERSION}/zephyr/module.yml"));
    match std::fs::read_to_string(&shipped) {
        Ok(t) if names_gale(&t) => lines.push("named: the archived zephyr/module.yml declares `name: gale`".into()),
        Ok(_) => fail.push("the archived zephyr/module.yml has no top-level `name: gale`".into()),
        Err(e) => return Verdict::Refused(format!("archived module.yml: {e}")),
    }

    if fail.is_empty() {
        Verdict::Pass(lines)
    } else {
        let mut out = vec![format!("FAIL: {} problem(s):", fail.len())];
        out.extend(fail.into_iter().map(|f| format!("  {f}")));
        out.extend(lines);
        Verdict::Fail(out)
    }
}

// ------------------------------------------------------------- self-test ----

const T_VERSION: &str = "t";
const T_MTIME: u64 = 1_234_567_890;

fn sample() -> Vec<Entry> {
    vec![
        Entry { path: "LICENSE".into(), mode: 0o644, data: b"license text\n".to_vec() },
        Entry { path: "d/a".into(), mode: 0o644, data: b"alpha alpha alpha alpha\n".to_vec() },
        Entry { path: "d/b".into(), mode: 0o755, data: b"#!/bin/sh\n".to_vec() },
    ]
}

fn sample_tar() -> Vec<u8> {
    ma::tar(&ma::prefix(T_VERSION), T_MTIME, &sample()).unwrap_or_default()
}

/// Offset of the header block whose name is `prefix + rel`.
fn header_at(t: &[u8], rel: &str) -> Option<usize> {
    let name = format!("{}{rel}", ma::prefix(T_VERSION));
    let mut at = 0;
    while at + 512 <= t.len() {
        let h = &t[at..at + 512];
        if h.iter().all(|&b| b == 0) {
            return None;
        }
        let end = h[..100].iter().position(|&b| b == 0).unwrap_or(100);
        if &h[..end] == name.as_bytes() {
            return Some(at);
        }
        let size = std::str::from_utf8(&h[124..135]).ok().and_then(|s| usize::from_str_radix(s, 8).ok())?;
        at += 512 + size.div_ceil(512) * 512;
    }
    None
}

/// The sample tar with one header edited (and its checksum resealed, so only
/// the planted field is wrong), gzipped by the canonical writer.
fn plant_header(rel: &str, edit: fn(&mut [u8; 512])) -> Vec<u8> {
    let mut t = sample_tar();
    if let Some(at) = header_at(&t, rel) {
        let mut h = [0u8; 512];
        h.copy_from_slice(&t[at..at + 512]);
        edit(&mut h);
        ma::seal(&mut h);
        t[at..at + 512].copy_from_slice(&h);
    }
    ma::gzip(&t)
}

fn with_gzip_byte(i: usize, v: u8) -> Vec<u8> {
    let mut g = ma::gzip(&sample_tar());
    g[i] = v;
    g
}

/// A planted archive must be refused by CANONICAL; the reason goes in the log so
/// a refusal for an incidental reason is visible.
fn ckr(ck: &mut impl FnMut(&str, bool), what: &str, gz: &[u8]) {
    match canonical(gz, T_VERSION, T_MTIME) {
        Err(e) => ck(&format!("{what} [{e}]"), true),
        Ok(_) => ck(what, false),
    }
}

/// Each case is a way the gate could pass while wrong: a planted bad input per
/// rule, plus positive controls so a rule that rejects everything is caught too.
pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        if !got {
            broken = true;
        }
    };

    // the primitives the rules stand on
    ck("sha256 implementation matches FIPS 180-4 vectors", crate::sha256::self_check());
    ck("crc32 matches the IEEE check value", ma::crc32(b"123456789") == 0xcbf4_3926);

    // NAMED
    ck("top-level `name: gale` is recognised", names_gale("name: gale\nbuild:\n  cmake: zephyr\n"));
    ck("a quoted name is recognised", names_gale("name: \"gale\"\n"));
    ck("a missing name is rejected", !names_gale("build:\n  cmake: zephyr\n"));
    ck("a nested name is not the module's", !names_gale("build:\n  name: gale\n"));
    ck("another module's name is rejected", !names_gale("name: galeX\n"));

    // REPRODUCIBLE
    let at = |m: u64| ma::gzip(&ma::tar(&ma::prefix(T_VERSION), m, &sample()).unwrap_or_default());
    ck("two identical builds are reproducible", reproducible(&at(T_MTIME), &at(T_MTIME)));
    ck("builds differing only in mtime are NOT reproducible", !reproducible(&at(T_MTIME), &at(T_MTIME + 1)));

    // CANONICAL: the pristine archive, then one planted host-dependent variation each
    let pristine = ma::gzip(&sample_tar());
    ck("canonical: the writer's own archive is accepted", canonical(&pristine, T_VERSION, T_MTIME).is_ok());
    ckr(&mut ck, "canonical: gzip OS byte 3 (Unix) is rejected", &with_gzip_byte(9, 3));
    ckr(&mut ck, "canonical: a gzip MTIME is rejected", &with_gzip_byte(4, 0x5c));
    ckr(&mut ck, "canonical: gzip XFL 2 (level hint) is rejected", &with_gzip_byte(8, 2));
    let mut named = ma::GZIP_HEADER.to_vec();
    named[3] = 0x08; // FNAME
    named.extend(b"x.tar\0");
    named.extend(&pristine[10..]);
    ckr(&mut ck, "canonical: a gzip file name is rejected", &named);
    let mut crc = pristine.clone();
    let n = crc.len();
    crc[n - 8] ^= 1;
    ckr(&mut ck, "canonical: a wrong CRC-32 is rejected", &crc);
    let mut trail = pristine.clone();
    trail.push(0);
    ckr(&mut ck, "canonical: a byte after the trailer is rejected", &trail);
    let t = sample_tar();
    let mut stored = ma::GZIP_HEADER.to_vec();
    stored.push(0x01); // BFINAL, BTYPE = 00 stored
    stored.extend((t.len() as u16).to_le_bytes());
    stored.extend((!(t.len() as u16)).to_le_bytes());
    stored.extend(&t);
    stored.extend(ma::crc32(&t).to_le_bytes());
    stored.extend((t.len() as u32).to_le_bytes());
    ckr(&mut ck, "canonical: a stored (uncompressed) block is rejected", &stored);
    let mut lits = ma::GZIP_HEADER.to_vec();
    lits.extend(ma::deflate_with(&t, 0));
    lits.extend(ma::crc32(&t).to_le_bytes());
    lits.extend((t.len() as u32).to_le_bytes());
    ck("canonical: a literals-only fixed-Huffman stream decodes (so only the re-encode can refuse it)", ma::gunzip_canonical(&lits).is_ok());
    ckr(&mut ck, "canonical: a valid fixed-Huffman stream with other match choices is rejected", &lits);
    let host_gz = Command::new("gzip")
        .args(["-n", "-9", "-c"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take()?.write_all(&t).ok()?;
            let o = c.wait_with_output().ok()?;
            o.status.success().then_some(o.stdout)
        });
    match host_gz {
        Some(g) => ckr(&mut ck, "canonical: the host's `gzip -n -9` of the same tar is rejected", &g),
        None => ck("canonical: host gzip for the planted host-compressed archive (gzip not found)", false),
    }
    ckr(&mut ck, "canonical: an entry mtime other than the commit's is rejected", &plant_header("d/a", |h| h[136..147].copy_from_slice(b"11145401323")));
    ckr(&mut ck, "canonical: uid 1000 is rejected", &plant_header("d/a", |h| h[108..115].copy_from_slice(b"0001750")));
    ckr(&mut ck, "canonical: a user name is rejected", &plant_header("d/a", |h| h[265..271].copy_from_slice(b"runner")));
    ckr(&mut ck, "canonical: mode 0664 (git's tar.umask) is rejected", &plant_header("d/a", |h| h[100..107].copy_from_slice(b"0000664")));
    ckr(&mut ck, "canonical: a pax header is rejected", &plant_header("d/a", |h| h[156] = b'x'));
    ckr(&mut ck, "canonical: a GNU-format magic is rejected", &plant_header("d/a", |h| h[257..265].copy_from_slice(b"ustar  \0")));
    let swapped = match (header_at(&t, "d/a"), header_at(&t, "d/b")) {
        (Some(a), Some(b)) if b == a + 1024 => {
            let mut s = t.clone();
            s[a..a + 2048].copy_from_slice(&[&t[b..b + 1024], &t[a..a + 1024]].concat());
            ma::gzip(&s)
        }
        _ => pristine.clone(), // the layout assumption broke: the case below then fails
    };
    ckr(&mut ck, "canonical: entries out of name order are rejected", &swapped);
    let nodir = match header_at(&t, "d/") {
        Some(d) => ma::gzip(&[&t[..d], &t[d + 512..]].concat()),
        None => pristine.clone(),
    };
    ckr(&mut ck, "canonical: a missing directory entry is rejected", &nodir);

    // CONTENT
    let s = sample();
    ck("content: the same files show no difference", content_diff(&s, &s).is_empty());
    let mut changed = s.clone();
    changed[1].data[0] ^= 1;
    ck("content: one changed byte is a difference", !content_diff(&changed, &s).is_empty());
    ck("content: a missing file is a difference", !content_diff(&s[1..], &s).is_empty());
    let mut extra = s.clone();
    extra.push(Entry { path: "d/c".into(), mode: 0o644, data: Vec::new() });
    ck("content: an extra file is a difference", !content_diff(&extra, &s).is_empty());
    let mut remode = s.clone();
    remode[1].mode = 0o755;
    ck("content: a changed mode is a difference", !content_diff(&remode, &s).is_empty());

    // CROSS-HOST ORACLE
    match ma::golden_archive() {
        Ok(g) => {
            ck("cross-host: the golden archive matches the recorded sha256", golden_matches(&g));
            let mut off = g.clone();
            off[9] = 3;
            ck("cross-host: the same archive with an OS byte does NOT match", !golden_matches(&off));
        }
        Err(e) => ck(&format!("cross-host: golden archive ({e})"), false),
    }

    // Against the real tree.
    match Scratch::new() {
        Ok(sc) => {
            // SELF-CONTAINED: an archive without benches/sem_bench.rs (the file
            // the first path list forgot) must NOT build.
            let short: Vec<&str> = ma::MODULE_PATHS.iter().copied().filter(|p| *p != "benches/sem_bench.rs").collect();
            let arc = sc.path().join("short.tar.gz");
            let x = sc.path().join("x");
            let made = std::fs::create_dir_all(&x).is_ok()
                && ma::build(repo, VERSION, "HEAD", &short).and_then(|b| std::fs::write(&arc, b).map_err(|e| e.to_string())).is_ok();
            ck("negative control archive could be built", made);
            if made {
                ck("an archive missing a build input does NOT build standalone", builds_standalone(&arc, &x).is_err());
            }
            // CANONICAL on the real tree: the previous host pipeline's archive
            // of this very commit (`git archive | gzip -n -9`) is rejected.
            let host_tar = sc.path().join("host.tar");
            let mut ga = Command::new("git");
            ga.args(["archive", "--format=tar", &format!("--prefix={}", ma::prefix(VERSION)), "-o"])
                .arg(&host_tar)
                .arg("HEAD")
                .arg("--")
                .args(ma::MODULE_PATHS)
                .current_dir(repo);
            let host = run_cmd(&mut ga).ok().and_then(|_| {
                Command::new("gzip").args(["-n", "-9", "-c"]).arg(&host_tar).output().ok().filter(|o| o.status.success())
            });
            match (host, ma::commit_time(repo, "HEAD")) {
                (Some(o), Ok(m)) => ck(
                    "the previous `git archive | gzip -n -9` archive of HEAD is rejected as host-dependent",
                    canonical(&o.stdout, VERSION, m).is_err(),
                ),
                _ => ck("the previous host pipeline's archive could be built", false),
            }
        }
        Err(_) => ck("scratch dir for the real-tree controls", false),
    }

    if broken {
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}
