//! The published gust:os package holds the operating system and nothing else.
//!
//! v0.11.0 goes out without the partition
//! switch and without memory protection, and its page says so. This gate reads
//! the FINISHED files, the ones the publish job pushes, and refuses the set if
//!
//! * a component is missing, or there is one more than [`EXPECTED`] names;
//! * a component imports or exports anything but what [`EXPECTED`] lists for it;
//! * a component was compiled from any source file [`SOURCES`] does not list for
//!   it (the compiler's own list, written next to the wasm file);
//! * the code or its data holds an address of the processor's private registers
//!   (0xE000_0000 to 0xE00F_FFFF; the memory-protection registers are in there);
//! * a function that kept its name is called after the switch or the protection;
//! * the core modules in the fused component are not exactly those of the five parts,
//!   byte for byte, each one once: the fused file has no source list of its own;
//! * a part's Cargo.lock names a package that is neither in gustos_package.txt (name,
//!   version, checksum, from crates.io) nor one of gale's own in [`SOURCES`], or a cargo
//!   setting in the repository can swap a package for another.
//!
//! What it cannot see, and a review of our own source has to: code of either part copied
//! into a listed file (the switch holds no private address, and inlining removes names);
//! an object file handed to the linker, which the compiler's list does not name; a wasm
//! file put in place of a part after the build; and cargo settings outside the repository
//! (the user's own, or environment variables).
//!
//! A build that passes gets [`LIST`] written next to it: the sha256 of every file that
//! was checked. With `--module DIR` the folder holds files from somewhere else (a
//! download), for which no source list exists. Then the list of the checked build has to
//! lie in that folder: without it the gate refuses, and a file that is not on it, or
//! differs from it, fails. It says nothing about the source archive GitHub adds to a
//! release, which holds both parts.

use crate::verdict::Verdict;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

pub const NAME: &str = "gustos-package";

const DIR: &str = "drivers/gustos-components";
/// sha256, two spaces, file name; one line per component.
const LIST: &str = "checked.sha256";
const SUFFIX: &str = ".component.wasm";

/// Component, imports, exports. The versions are cut off before comparing.
type Row = (&'static str, &'static [&'static str], &'static [&'static str]);
const EXPECTED: &[Row] = &[
    ("exec-provider", &["gust:os/taskdisp"], &["gust:os/exec", "gust:sched/tasks"]),
    (
        "fused-gustos",
        &["gust:hal/clock", "gust:hal/mmio", "gust:os/taskdisp"],
        &["gust:os/exec", "gust:os/log", "gust:os/log-words", "gust:os/spawn", "gust:os/time", "gust:os/timer"],
    ),
    ("log-provider", &["gust:hal/mmio"], &["gust:os/log", "gust:os/log-words"]),
    ("spawn-provider", &["gust:sched/tasks"], &["gust:os/spawn"]),
    ("time-provider", &["gust:hal/clock"], &["gust:os/time"]),
    ("timer-provider", &["gust:os/time", "gust:sched/tasks"], &["gust:os/timer"]),
];

const WIT: &[&str] = &["wit/hal/gust-hal.wit", "wit/os/deps/sched/gust-sched.wit", "wit/os/gust-os.wit"];
/// Per part: the gale files it may be compiled from, besides its own src/lib.rs and
/// [`WIT`], and the gale packages it may depend on. The compiler's list names no package
/// from crates.io, Cargo.lock no place for a package of ours, so both are read.
const SOURCES: &[(&str, &[&str], &[&str])] = &[
    ("exec", &["plain/src/executor.rs"], &[]),
    ("log", &["plain/src/error.rs", "plain/src/ring_buf.rs"], &[]),
    ("spawn", &[], &[]),
    ("time", &["drivers/os-time-math/src/lib.rs"], &["gust-os-time-math"]),
    ("timer", &[], &[]),
];
const PACKAGES: &str = include_str!("gustos_package.txt");
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

const PRIVATE_BUS: std::ops::RangeInclusive<u32> = 0xE000_0000..=0xE00F_FFFF;
const NAMES: &[&str] = &["run_switch", "mark_swapped", "mpu_switch", "mpu_write", "partition_switch", "switch_to_partition", "region_swap", "ctx_save", "ctx_resume"];

/// The interfaces the root world imports (or exports), without their versions.
fn world(wit: &str, word: &str) -> BTreeSet<String> {
    let root = wit.split("world root {").nth(1).unwrap_or("");
    let root = root.split("\n}").next().unwrap_or("");
    let items = root.lines().filter_map(|l| l.trim().strip_prefix(word)?.strip_prefix(' '));
    items.map(|i| i.trim_end_matches(';').split('@').next().unwrap_or("").to_string()).collect()
}

fn check_world(name: &str, wit: &str) -> Vec<String> {
    let Some((_, imports, exports)) = EXPECTED.iter().find(|e| e.0 == name) else {
        return vec![format!("{name}: not a part of the package")];
    };
    let mut bad = Vec::new();
    for (word, want) in [("import", imports), ("export", exports)] {
        let have = world(wit, word);
        let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
        bad.extend(have.difference(&want).map(|x| format!("{name}: unexpected {word} {x}")));
        bad.extend(want.difference(&have).map(|x| format!("{name}: {word} {x} is missing")));
    }
    bad
}

/// The 32-bit values a wasm text integer holds: itself, and both halves of a 64-bit one,
/// because the compiler merges two neighbouring 32-bit stores into one.
fn values(text: &str) -> Vec<u32> {
    let text = text.trim_end_matches(')');
    let bits = text.parse::<i64>().map(|v| v as u64).or_else(|_| text.parse::<u64>());
    bits.map(|v| vec![v as u32, (v >> 32) as u32]).unwrap_or_default()
}

/// The bytes of the string literals in one line of wasm text.
fn string_bytes(line: &str) -> Vec<Vec<u8>> {
    let (mut all, mut rest) = (Vec::new(), line.as_bytes());
    while let Some(start) = rest.iter().position(|&b| b == b'"') {
        rest = &rest[start + 1..];
        let mut bytes = Vec::new();
        while let Some((&b, tail)) = rest.split_first() {
            rest = tail;
            match b {
                b'"' => break,
                b'\\' => {
                    let hex = rest.get(..2).and_then(|h| std::str::from_utf8(h).ok());
                    if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                        bytes.push(v);
                        rest = &rest[2..];
                    } else if let Some((&c, tail)) = rest.split_first() {
                        bytes.push(match c { b't' => 9, b'n' => 10, b'r' => 13, c => c });
                        rest = tail;
                    }
                }
                b => bytes.push(b),
            }
        }
        all.push(bytes);
    }
    all
}

/// `list` is what the compiler wrote: `<output>: <source> <source> ...`, a space in a path
/// as `\ `. Paths come back relative to `repo`, without `..`.
fn check_sources(part: &str, allowed: &[&str], list: &str, repo: &str) -> Vec<String> {
    let own = format!("drivers/{part}-provider/src/lib.rs");
    let sources = list.lines().next().and_then(|l| l.split_once(": ")).map_or("", |x| x.1);
    let mut have = BTreeSet::new();
    for path in sources.replace("\\ ", "\0").split_whitespace() {
        let path = path.replace('\0', " ");
        let mut parts: Vec<&str> = Vec::new();
        for p in path.split('/') {
            match p {
                ".." => { parts.pop(); }
                "." => {}
                p => parts.push(p),
            }
        }
        let path = parts.join("/");
        have.insert(path.strip_prefix(repo).map_or(path.clone(), |p| p.trim_start_matches('/').to_string()));
    }
    if !have.contains(&own) {
        return vec![format!("{part}-provider: the compiler's source list does not name {own}")];
    }
    let known = |p: &String| *p == own || WIT.contains(&p.as_str()) || allowed.contains(&p.as_str());
    have.iter().filter(|p| !known(p)).map(|p| format!("{part}-provider: compiled from {p}")).collect()
}

fn check_code(name: &str, wat: &str) -> Vec<String> {
    let mut bad = Vec::new();
    let mut constants = 0;
    for line in wat.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, w) in words.iter().enumerate() {
            let w = w.trim_start_matches('(');
            let number = if w == "i32.const" || w == "i64.const" { words.get(i + 1).copied() } else { w.strip_prefix("offset=") };
            let Some(number) = number else { continue };
            constants += 1;
            for a in values(number).into_iter().filter(|a| PRIVATE_BUS.contains(a)) {
                bad.push(format!("{name}: private register address 0x{a:08X} (or a bit mask of the same value)"));
            }
        }
        if line.trim().starts_with("(data ") {
            for bytes in string_bytes(line) {
                for w in bytes.windows(4) {
                    let a = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                    if PRIVATE_BUS.contains(&a) {
                        bad.push(format!("{name}: private register address 0x{a:08X} in its data"));
                    }
                }
            }
        }
        if let Some(f) = line.trim().strip_prefix("(func $") {
            let f = f.split_whitespace().next().unwrap_or("").replace('-', "_");
            if NAMES.iter().any(|n| f.contains(n)) {
                bad.push(format!("{name}: function {f}"));
            }
        }
    }
    if constants == 0 {
        bad.push(format!("{name}: no constant found, so the code was not read"));
    }
    bad
}

fn check_set(found: &BTreeSet<String>) -> Vec<String> {
    let want: BTreeSet<String> = EXPECTED.iter().map(|e| e.0.to_string()).collect();
    let more = found.difference(&want).map(|x| format!("{x}: not a part of the package"));
    more.chain(want.difference(found).map(|x| format!("{x}: missing"))).collect()
}

/// `fused` and `parts`: the sha256 of every core module, with the place it came from.
fn check_fused(fused: &[(String, String)], parts: &[(String, String)]) -> Vec<String> {
    let mut rest: Vec<&(String, String)> = parts.iter().collect();
    let mut bad = Vec::new();
    for (place, sum) in fused {
        match rest.iter().position(|p| p.1 == *sum) {
            Some(i) => { rest.remove(i); }
            None => bad.push(format!("{place}: not a module of any of the five parts")),
        }
    }
    bad.extend(rest.iter().map(|p| format!("fused-gustos: does not hold {}", p.0)));
    if parts.is_empty() {
        bad.push("fused-gustos: no module of any part was read".into());
    }
    bad
}

/// A core module that is still inside the component after taking all of them out.
fn left_inside(name: &str, shell: &str) -> Vec<String> {
    let left = shell.lines().filter(|l| l.trim_start().starts_with("(core module"));
    left.map(|l| format!("{name}: could not take out {}", l.trim())).collect()
}

/// Every core module of a component, `(place, sha256)`, taken out into `out`, a new folder.
fn modules(name: &str, file: &Path, out: &Path) -> Result<(Vec<(String, String)>, Vec<String>), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let shell = out.join("shell.wasm");
    let (dir, to) = (out.display().to_string(), shell.display().to_string());
    wasm_tools(&["component", "unbundle", "--threshold", "0", "--module-dir", &dir, "-o", &to], file)?;
    let mut all = Vec::new();
    for entry in std::fs::read_dir(out).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path != shell {
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let module = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            all.push((format!("{name}/{module}"), crate::sha256::hex(&bytes)));
        }
    }
    all.sort();
    Ok((all, left_inside(name, &wasm_tools(&["print"], &shell)?)))
}

/// `lock` is the text of a part's Cargo.lock, `ours` the gale packages it may name.
fn check_lock(part: &str, ours: &[&str], lock: &str) -> Vec<String> {
    let own = format!("gust-{part}-provider");
    let known: BTreeSet<&str> = PACKAGES.lines().filter(|l| !l.starts_with('#')).collect();
    let (mut bad, mut external) = (Vec::new(), 0);
    for block in lock.split("[[package]]").skip(1) {
        let get = |key: &str| {
            let mut v = block.lines().filter_map(|l| l.strip_prefix(key)?.strip_prefix(" = \"")?.strip_suffix('"'));
            v.next().unwrap_or("")
        };
        let (name, version, source, sum) = (get("name"), get("version"), get("source"), get("checksum"));
        if source.is_empty() {
            if name != own && !ours.contains(&name) {
                bad.push(format!("{part}-provider: package {name} from a folder"));
            }
        } else if source != REGISTRY || !known.contains(format!("{name} {version} {sum}").as_str()) {
            bad.push(format!("{part}-provider: package {name} {version} from {source} is not on the list"));
        } else {
            external += 1;
        }
    }
    if external == 0 {
        bad.push(format!("{part}-provider: Cargo.lock names no package from crates.io, so it was not read"));
    }
    bad
}

/// Cargo settings that put another source behind a package name.
fn check_config(file: &str, text: &str) -> Vec<String> {
    let swaps = |l: &&str| {
        let key = l.trim().trim_start_matches('[').replace(['"', ' '], "");
        ["source", "patch", "paths=", "include="].iter().any(|k| key.starts_with(k))
    };
    text.lines().filter(swaps).map(|l| format!("{file}: {} can swap a package", l.trim())).collect()
}

/// `files`: component name and sha256 of what lies in the folder.
fn check_list(list: &str, files: &[(String, String)]) -> Vec<String> {
    let listed: Vec<(&str, &str)> = list.lines().filter_map(|l| l.split_once("  ")).collect();
    let mut bad = Vec::new();
    for (name, sum) in files {
        let file = format!("{name}{SUFFIX}");
        match listed.iter().filter(|l| l.1 == file).collect::<Vec<_>>()[..] {
            [l] if l.0 == sum => {}
            [_] => bad.push(format!("{file}: not the file that was checked")),
            [] => bad.push(format!("{file}: not in {LIST}")),
            _ => bad.push(format!("{file}: more than once in {LIST}")),
        }
    }
    bad
}

fn wasm_tools(args: &[&str], file: &Path) -> Result<String, String> {
    let tool = std::env::var("WASM_TOOLS").unwrap_or_else(|_| "wasm-tools".into());
    let out = Command::new(&tool).args(args).arg(file).output().map_err(|e| format!("{tool}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{tool} {args:?} {}: {}", file.display(), String::from_utf8_lossy(&out.stderr)));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// `--module DIR` names the folder; without it, where the build puts them.
pub fn run(repo: &Path, dir: Option<&str>) -> Verdict {
    let built_here = dir.is_none();
    let dir = dir.map_or_else(|| repo.join(DIR), |d| Path::new(d).to_path_buf());
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Verdict::Refused(format!("no folder {} (build the components first)", dir.display()));
    };
    let files: Vec<String> = entries.filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned())).collect();
    // A download may hold the six files and the list, nothing under any other ending. The
    // build's own folder also has its working files, and only {SUFFIX} is ever pushed.
    if !built_here {
        if let Some(f) = files.iter().find(|f| !f.ends_with(SUFFIX) && *f != LIST) {
            return Verdict::Fail(vec![format!("{f}: neither a part of the package nor {LIST}")]);
        }
    }
    let files = files.into_iter();
    let found: BTreeSet<String> = files.filter_map(|f| Some(f.strip_suffix(SUFFIX)?.to_string())).collect();
    if found.is_empty() {
        return Verdict::Refused(format!("no {SUFFIX} file in {}", dir.display()));
    }
    let mut sums = Vec::new();
    for name in &found {
        match std::fs::read(dir.join(format!("{name}{SUFFIX}"))) {
            Ok(bytes) => sums.push((name.clone(), crate::sha256::hex(&bytes))),
            Err(e) => return Verdict::Refused(format!("{name}{SUFFIX}: {e}")),
        }
    }
    let mut bad = check_set(&found);
    let list = dir.join(LIST);
    if built_here {
        // An older build's list must not outlive a red check.
        if list.exists() && std::fs::remove_file(&list).is_err() {
            return Verdict::Refused(format!("cannot remove the old {}", list.display()));
        }
    } else {
        match std::fs::read_to_string(&list) {
            Ok(l) => bad.extend(check_list(&l, &sums)),
            Err(_) => return Verdict::Refused(format!("no {}, the list of the build that was checked", list.display())),
        }
    }
    for name in &found {
        let file = dir.join(format!("{name}{SUFFIX}"));
        match (wasm_tools(&["component", "wit"], &file), wasm_tools(&["print"], &file)) {
            (Ok(wit), Ok(wat)) => {
                bad.extend(check_world(name, &wit));
                bad.extend(check_code(name, &wat));
            }
            (Err(e), _) | (_, Err(e)) => return Verdict::Refused(e),
        }
    }
    let work = std::env::temp_dir().join(format!("gustos-package-{}", std::process::id()));
    if work.exists() {
        return Verdict::Refused(format!("{} exists already", work.display()));
    }
    let (mut fused, mut parts, mut failed) = (Vec::new(), Vec::new(), None);
    for name in &found {
        match modules(name, &dir.join(format!("{name}{SUFFIX}")), &work.join(name)) {
            Ok((all, left)) => {
                bad.extend(left);
                if name == "fused-gustos" { fused = all } else { parts.extend(all) }
            }
            Err(e) => failed = Some(e),
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    if let Some(e) = failed {
        return Verdict::Refused(e);
    }
    bad.extend(check_fused(&fused, &parts));
    if built_here {
        for (part, allowed, ours) in SOURCES {
            let lock = format!("drivers/{part}-provider/Cargo.lock");
            let Ok(text) = std::fs::read_to_string(repo.join(&lock)) else {
                return Verdict::Refused(format!("no {lock}"));
            };
            bad.extend(check_lock(part, ours, &text));
            for folder in ["", "drivers/", &format!("drivers/{part}-provider/")] {
                for name in ["config.toml", "config"] {
                    let file = format!("{folder}.cargo/{name}");
                    if let Ok(text) = std::fs::read_to_string(repo.join(&file)) {
                        bad.extend(check_config(&file, &text));
                    }
                }
            }
            let file = repo.join(format!(
                "drivers/{part}-provider/target/wasm32-unknown-unknown/release/gust_{part}_provider.d"
            ));
            let Ok(list) = std::fs::read_to_string(&file) else {
                return Verdict::Refused(format!("no source list {}", file.display()));
            };
            bad.extend(check_sources(part, allowed, &list, &repo.display().to_string()));
        }
    }
    bad.sort();
    bad.dedup();
    if bad.is_empty() {
        let lines: Vec<String> = sums.iter().map(|(n, h)| format!("{h}  {n}{SUFFIX}")).collect();
        if built_here {
            if let Err(e) = std::fs::write(&list, lines.join("\n") + "\n") {
                return Verdict::Refused(format!("{}: {e}", list.display()));
            }
        }
        let origin = if built_here { "compiled from the listed files and packages only" } else { "the same bytes as the checked build" };
        let first = format!("{} components, only the listed imports and exports, no private register address, the fused one holds exactly the modules of the others, {origin}", found.len());
        Verdict::Pass(std::iter::once(first).chain(lines).collect())
    } else {
        Verdict::Fail(bad)
    }
}

pub fn self_test(_repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut failed = false;
    let mut ck = |what: &str, ok: bool| {
        failed |= !ok;
        lines.push(format!("{what}: {}", if ok { "ok" } else { "WRONG" }));
    };

    let wit = |body: &str| format!("package root:component;\n\nworld root {{\n{body}}}\npackage gust:os@0.1.0 {{\n  interface x {{\n  }}\n}}\n");
    let time = "  import gust:hal/clock@0.1.0;\n\n  export gust:os/time@0.1.0;\n";
    ck("the time part passes", check_world("time-provider", &wit(time)).is_empty());
    let with = |line: &str| check_world("time-provider", &wit(&format!("{time}{line}")));
    ck("the import gust:mpu/regs is refused", with("  import gust:mpu/regs@0.1.0;\n").len() == 1);
    ck("the export gust:mpu/iso is refused", with("  export gust:mpu/iso@0.1.0;\n").len() == 1);
    ck("an import without a package is refused", with("  import env: interface {\n").len() == 1);
    ck("a missing export is refused", check_world("time-provider", &wit("  import gust:hal/clock@0.1.0;\n")).len() == 1);
    ck("an empty world is refused", !check_world("time-provider", "").is_empty());
    ck("a component nobody lists is refused", !check_world("mpu-thin", &wit(time)).is_empty());

    let code = "(func $now (;0;)\n  i32.const 1073745920\n  i32.load offset=8\n)";
    ck("ordinary code passes", check_code("x", code).is_empty());
    let plant = |c: &str| check_code("x", &format!("{code}\n{c}")).len() == 1;
    ck("0xE000ED94 as a signed constant is refused", plant("i32.const -536810092"));
    ck("0xE000ED94 as an unsigned offset is refused", plant("i32.load offset=3758157204"));
    ck("0xE000ED94 in an i64 is refused", plant("i64.const 3758157204"));
    ck("0xE000ED94 inside an expression is refused", plant("(global i32 (i32.const -536810092))"));
    ck("the first and the last private address are refused", plant("i32.const -536870912") && plant("i32.const -535822337"));
    ck("the addresses beside them pass", check_code("x", "i32.const -536870913\ni32.const -535822336").is_empty());
    ck("0xE000ED9C in the low half of an i64 is refused", plant("i64.const 1152921508365004188"));
    ck("0xE000ED9C in the high half of an i64 is refused", plant("i64.const -2305782842934329343"));
    ck("0xE000ED98 in the data is refused", plant("(data $.rodata (;0;) (i32.const 1048576) \"ab\\98\\ed\\00\\e0\\22\")"));
    ck("ordinary data passes", check_code("x", &format!("{code}\n(data (i32.const 8) \"\\00\\e0 text \\\\ \\ed\")")).is_empty());

    let list = |more: &str| format!("/r/t/x.wasm: /r/drivers/exec-provider/src/../../../plain/src/executor.rs /r/drivers/exec-provider/src/lib.rs /r/wit/os/gust-os.wit{more}\n");
    let sources = |l: &str| check_sources("exec", &["plain/src/executor.rs"], l, "/r").len();
    ck("the listed sources pass", sources(&list("")) == 0);
    ck("the switch's source is refused", sources(&list(" /r/drivers/switch-thin/src/lib.rs")) == 1);
    ck("a source outside the repository is refused", sources(&list(" /other/plain/src/executor.rs")) == 1);
    ck("an empty source list is refused", sources("") == 1);

    let package = |n: &str, v: &str, more: &str| format!("[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n{more}\n");
    let first = PACKAGES.lines().find(|l| !l.starts_with('#')).unwrap_or("");
    let [n, v, sum] = first.split(' ').collect::<Vec<_>>()[..] else { return Verdict::Refused("the package list is empty".into()) };
    let from = |source: &str, sum: &str| format!("source = \"{source}\"\nchecksum = \"{sum}\"\n");
    let good = package("gust-time-provider", "0.1.0", "") + &package("gust-os-time-math", "0.1.0", "") + &package(n, v, &from(REGISTRY, sum));
    let lock = |more: &str| check_lock("time", &["gust-os-time-math"], &(good.clone() + more)).len();
    ck("the listed packages pass", lock("") == 0);
    ck("gale as a dependency from crates.io is refused", lock(&package("gale", "0.1.0", &from(REGISTRY, sum))) == 1);
    ck("gale as a dependency from a folder is refused", lock(&package("gale", "0.1.0", "")) == 1);
    ck("a listed name from a folder is refused", lock(&package(n, v, "")) == 1);
    ck("a listed name from git is refused", lock(&package(n, v, "source = \"git+https://example.org/x#1\"\n")) == 1);
    ck("a listed name with another checksum is refused", lock(&package(n, v, &from(REGISTRY, "00"))) == 1);
    ck("a listed name in another version is refused", lock(&package(n, "9.9.9", &from(REGISTRY, sum))) == 1);
    ck("a lock file that was not read is refused", check_lock("time", &[], "").len() == 1);
    let config = |l: &str| check_config("c", &format!("[build]\n# source of truth\n{l}\n[target.x]\nrustflags = []\n")).len();
    ck("ordinary cargo settings pass", config("jobs = 2") == 0);
    ck("replaced sources are refused", config("[source.crates-io]") == 1 && config("[patch.crates-io]") == 1 && config("paths = [\"/x\"]") == 1);

    let files = [("a".to_string(), "11".to_string()), ("b".to_string(), "22".to_string())];
    let listed = |l: &str| check_list(l, &files).len();
    ck("the checked files pass", listed("11  a.component.wasm\n22  b.component.wasm\n") == 0);
    ck("a file missing from the list is refused", listed("11  a.component.wasm\n") == 1);
    ck("a file with other bytes is refused", listed("11  a.component.wasm\n23  b.component.wasm\n") == 1);
    ck("a file listed twice is refused", listed("11  a.component.wasm\n22  b.component.wasm\n23  b.component.wasm\n") == 1);
    ck("an empty list is refused", listed("") == 2);

    ck("an innocent name passes", check_code("x", &format!("{code}\n(func $compute_free (;1;)")).is_empty());
    ck("a function named after the switch is refused", plant("(func $_ZN4gale10mpu_switch19switch_to_partition17h0E (;1;)"));
    ck("code that was not read is refused", !check_code("x", "").is_empty());

    let m = |l: &[&str]| l.iter().map(|s| (format!("p{s}"), s.to_string())).collect::<Vec<_>>();
    let fused = |l: &[&str]| check_fused(&m(l), &m(&["1", "2", "3"])).len();
    ck("the parts' modules in any order pass", fused(&["3", "1", "2"]) == 0);
    ck("a module more in the fused file is refused", fused(&["1", "2", "3", "4"]) == 1);
    ck("a part's module twice is refused", fused(&["1", "2", "3", "3"]) == 1);
    ck("a module less is refused", fused(&["1", "2"]) == 1);
    ck("another module instead is refused", fused(&["1", "2", "4"]) == 2);
    ck("a fused file that was not read is refused", fused(&[]) == 3 && !check_fused(&[], &[]).is_empty());
    let shell = "(component\n  (import \"unbundled-module0\" (core module (;0;) (type 7)))\n    (alias outer 1 0 (core module $main (;0;)))\n";
    ck("a component without its modules passes", left_inside("x", shell).is_empty());
    ck("a module left inside is refused", left_inside("x", &format!("{shell}  (core module $a (;1;)\n")).len() == 1);

    let set = |f: &dyn Fn(&mut BTreeSet<String>)| {
        let mut s = EXPECTED.iter().map(|e| e.0.to_string()).collect();
        f(&mut s);
        check_set(&s).len()
    };
    ck("the whole set passes", set(&|_| ()) == 0);
    ck("one component more is refused", set(&|s| { s.insert("switch-thin".into()); }) == 1);
    ck("one component less is refused", set(&|s| { s.remove("log-provider"); }) == 1);
    if failed { Verdict::Fail(lines) } else { Verdict::Pass(lines) }
}
