//! The unsafe census: every `unsafe` spelling in the shipped Rust, one class
//! per construct (REQ-HONESTY-UNSAFE-CENSUS-001).
//!
//! trust-ledger owns the rows and the ratchet; this module is the scanner, the
//! scope and the per-area totals trusted-base publishes.
//!
//! Seven classes, one per construct, and not one sum. A ledger row is one
//! number per (class, file): with a single `unsafe` number, replacing a block
//! by an `unsafe impl` would leave the row equal. A class that does not occur
//! in a file has no row, so the split costs rows only where it says something.
//!
//! Every `unsafe` token is placed by the token AFTER it, so it lands in exactly
//! one class: `{` a block, `fn NAME` a function, `impl`, `trait`, `extern "C"
//! fn NAME` a function, `extern "C" {` an extern block (counted at the
//! `extern`, so a plain `extern "C" { .. }` counts too), `(` inside `#[..]` an
//! attribute. `unsafe fn(` and `unsafe extern "C" fn(` are function-pointer
//! TYPES: no class, counted apart and printed. A token that fits none of these
//! REFUSES the run, so a new syntax cannot go uncounted in silence.

use crate::gates::lex::rust_code;
use crate::gates::trust_ledger::Census;
use std::collections::BTreeMap;

pub const BLOCK: &str = "unsafe:block";
pub const FN: &str = "unsafe:fn";
pub const IMPL: &str = "unsafe:impl";
pub const TRAIT: &str = "unsafe:trait";
pub const EXTERN: &str = "unsafe:extern-block";
pub const ATTR: &str = "unsafe:attr";
pub const ALLOW: &str = "unsafe:allow";

/// (ledger class, JSON key, doc column).
pub const COLUMNS: [(&str, &str, &str); 7] = [
    (BLOCK, "block", "`unsafe {}`"),
    (FN, "fn", "`unsafe fn`"),
    (IMPL, "impl", "`unsafe impl`"),
    (TRAIT, "trait", "`unsafe trait`"),
    (EXTERN, "extern_block", "`extern {}`"),
    (ATTR, "attr", "`#[unsafe(..)]`"),
    (ALLOW, "allow", "`allow(unsafe_code)`"),
];

/// (area, path prefix, is it the probe and bench images). The first match wins,
/// so the images come before `os/`.
pub const AREAS: &[(&str, &str, bool)] = &[
    ("os/gust/src/bin", "os/gust/src/bin/", true),
    ("plain/src", "plain/src/", false),
    ("ffi", "ffi/", false),
    ("drivers", "drivers/", false),
    ("os", "os/", false),
    ("ports", "ports/", false),
    ("crates", "crates/", false),
    ("targets", "targets/", false),
];

/// Tracked Rust the census leaves out, with the reason it prints. A file under
/// neither table that holds a counted spelling REFUSES the run.
pub const NOT_COUNTED: &[(&str, &str)] = &[
    ("src/", "the Verus twin: cargo compiles plain/src, its stripped copy, so each seam would count twice"),
    ("plain/", "the files beside plain/src: inputs of the Rocq translation, compiled into no image"),
    ("tests/", "host tests"),
    ("benches/", "benches"),
    ("docs/", "research sketches"),
    ("fuzz/", "fuzz targets"),
    ("tools/", "host tools"),
];

#[derive(Debug, PartialEq)]
pub enum Place {
    Area(&'static str),
    NotCounted,
    Unknown,
}

pub fn place(path: &str) -> Place {
    if let Some(a) = AREAS.iter().find(|a| path.starts_with(a.1)) {
        Place::Area(a.0)
    } else if NOT_COUNTED.iter().any(|n| path.starts_with(n.0)) {
        Place::NotCounted
    } else {
        Place::Unknown
    }
}

/// One file's spellings.
#[derive(Debug, Default, PartialEq)]
pub struct Scan {
    pub counts: BTreeMap<&'static str, usize>,
    /// `unsafe fn(..)` / `unsafe extern "C" fn(..)` types: no class.
    pub fn_pointers: usize,
    /// 1-based lines of `unsafe` tokens no rule places.
    pub unplaced: Vec<usize>,
}

#[derive(Debug, PartialEq)]
enum Tok {
    Id(String),
    Str,
    P(char),
}

/// Identifiers, string literals (contents already blanked) and single
/// punctuation characters, each with its line.
fn tokens(code: &str) -> Vec<(Tok, usize)> {
    let c: Vec<char> = code.chars().collect();
    spans(&c).into_iter().map(|(t, line, _)| (t, line)).collect()
}

/// The same tokens, each with the offset of its first character.
fn spans(c: &[char]) -> Vec<(Tok, usize, usize)> {
    let (mut out, mut i, mut line) = (Vec::new(), 0, 1);
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch.is_whitespace() {
            i += 1;
        } else if ch == '"' {
            out.push((Tok::Str, line, i));
            i += 1;
            while i < c.len() && c[i] != '"' {
                line += usize::from(c[i] == '\n');
                i += 1;
            }
            i += 1;
        } else if ch.is_alphanumeric() || ch == '_' {
            let s = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push((Tok::Id(c[s..i].iter().collect()), line, s));
        } else {
            out.push((Tok::P(ch), line, i));
            i += 1;
        }
    }
    out
}

pub fn scan(text: &str) -> Scan {
    let t = tokens(&rust_code(text));
    let mut s = Scan::default();
    let id = |i: usize, w: &str| matches!(t.get(i), Some((Tok::Id(x), _)) if x == w);
    let p = |i: usize, ch: char| matches!(t.get(i), Some((Tok::P(x), _)) if *x == ch);
    // The index just past the bracket pair opening at `i`.
    let close = |i: usize, open: char, shut: char| {
        let (mut depth, mut j) = (0usize, i);
        while j < t.len() {
            if p(j, open) {
                depth += 1;
            } else if p(j, shut) {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            j += 1;
        }
        j
    };
    // Past the ABI of an `extern` at `i`: `"C"`, `r"C"`, `r#"C"#` or nothing.
    let past_abi = |i: usize| {
        let mut j = i + 1;
        while matches!(t.get(j), Some((Tok::Str, _))) || id(j, "r") || p(j, '#') {
            j += 1;
        }
        j
    };
    let mut attr_end = 0;
    for i in 0..t.len() {
        if p(i, '#') && i >= attr_end {
            let open = if p(i + 1, '!') { i + 2 } else { i + 1 };
            if p(open, '[') {
                attr_end = close(open, '[', ']');
            }
            continue;
        }
        let in_attr = i < attr_end;
        // `r#unsafe` is an identifier, not the keyword.
        if i >= 2 && p(i - 1, '#') && id(i - 2, "r") {
            continue;
        }
        let mut add = |class: &'static str| *s.counts.entry(class).or_default() += 1;
        if id(i, "extern") && p(past_abi(i), '{') {
            add(EXTERN);
        } else if in_attr && (id(i, "allow") || id(i, "expect")) && p(i + 1, '(') {
            if (i + 1..close(i + 1, '(', ')')).any(|j| id(j, "unsafe_code")) {
                add(ALLOW);
            }
        } else if id(i, "unsafe") {
            // Where the item keyword sits: after the ABI for `unsafe extern`.
            let k = if id(i + 1, "extern") { past_abi(i + 1) } else { i + 1 };
            if id(k, "fn") {
                if p(k + 1, '(') {
                    s.fn_pointers += 1;
                } else {
                    add(FN);
                }
            } else if k > i + 1 && p(k, '{') {
                // `unsafe extern "C" {`: counted at its `extern`.
            } else if k == i + 1 && p(k, '{') {
                add(BLOCK);
            } else if id(k, "impl") {
                add(IMPL);
            } else if id(k, "trait") || (id(k, "auto") && id(k + 1, "trait")) {
                add(TRAIT);
            } else if in_attr && p(k, '(') {
                add(ATTR);
            } else {
                s.unplaced.push(t[i].1);
            }
        }
    }
    s
}

/// Where an `include!` or `#[path = ..]` points.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Relative to the directory of the file that names it.
    Beside(String),
    /// `concat!(env!("CARGO_MANIFEST_DIR"), "..")`: relative to its package.
    Package(String),
    /// Any other spelling (`OUT_DIR`, a macro variable, an escape), a `#[path]`
    /// inside a block (an inline module shifts its base directory), and any use
    /// of the name `include` other than `include!` (`use core::include as i`).
    Unresolved,
}

/// Every `include!` and `#[path = ..]` in `text`, with its line. Either pulls a
/// file into the crate whatever directory it is in, so the area prefixes alone
/// do not say what a shipped crate compiles.
pub fn includes(text: &str) -> Vec<(usize, Target)> {
    // `rust_code` keeps lines and the columns of all it keeps, and drops only
    // the end of a line (a `//` comment): cutting each source line to the code
    // line's length gives the literals' contents at the code's offsets.
    let code = rust_code(text);
    let (mut src, mut blanked) = (Vec::new(), Vec::new());
    for (s, b) in text.split('\n').zip(code.split('\n')) {
        let b: Vec<char> = b.chars().collect();
        src.extend(s.chars().take(b.len()));
        blanked.extend(b);
        src.push('\n');
        blanked.push('\n');
    }
    if src.len() != blanked.len() {
        return vec![(1, Target::Unresolved)];
    }
    let t = spans(&blanked);
    let id = |i: usize, w: &str| matches!(t.get(i), Some((Tok::Id(x), ..)) if x == w);
    let p = |i: usize, ch: char| matches!(t.get(i), Some((Tok::P(x), ..)) if *x == ch);
    // The string literal at `i` (raw or not) and the index past it; None for an
    // escape, which this does not decode.
    let lit = |i: usize| -> Option<(String, usize)> {
        let raw = id(i, "r");
        let mut j = i + usize::from(raw);
        let hashes = (j..).take_while(|&k| raw && p(k, '#')).count();
        j += hashes;
        let (Tok::Str, _, at) = t.get(j)? else { return None };
        let end = (at + 1..blanked.len()).find(|&k| blanked[k] == '"')?;
        let s: String = src[at + 1..end].iter().collect();
        (raw || !s.contains('\\')).then_some((s, j + 1 + hashes))
    };
    let comma = |i: usize| i + usize::from(p(i, ','));
    let mut out = Vec::new();
    for i in 0..t.len() {
        let line = t[i].1;
        if id(i, "include") && !p(i + 1, '!') {
            out.push((line, Target::Unresolved));
        } else if id(i, "include") {
            let arg = i + 3;
            let beside = lit(arg).filter(|(_, j)| t.get(comma(*j)).is_some_and(|x| matches!(x.0, Tok::P(')' | ']' | '}'))));
            let package = || {
                let head = id(arg, "concat") && p(arg + 1, '!') && id(arg + 3, "env") && p(arg + 4, '!');
                let (var, j) = lit(arg + 6).filter(|_| head)?;
                let (s, k) = lit(j + 2).filter(|_| var == "CARGO_MANIFEST_DIR" && p(j + 1, ','))?;
                p(comma(k), ')').then_some(s)
            };
            out.push((line, match beside {
                Some((s, _)) => Target::Beside(s),
                None => package().map_or(Target::Unresolved, Target::Package),
            }));
        } else if id(i, "path") && p(i + 1, '=') && in_attribute(&t, i) {
            let top = (0..i).filter(|&k| p(k, '{')).count() == (0..i).filter(|&k| p(k, '}')).count();
            out.push((line, lit(i + 2).filter(|_| top).map_or(Target::Unresolved, |(s, _)| Target::Beside(s))));
        }
    }
    out
}

/// Is token `i` inside a `#[..]` / `#![..]`?
fn in_attribute(t: &[(Tok, usize, usize)], i: usize) -> bool {
    let is = |k: usize, ch: char| matches!(t[k].0, Tok::P(x) if x == ch);
    let mut depth = 0i32;
    for k in (0..i).rev() {
        if is(k, ']') {
            depth += 1;
        } else if is(k, '[') {
            if depth == 0 {
                return k > 0 && (is(k - 1, '#') || (is(k - 1, '!') && k > 1 && is(k - 2, '#')));
            }
            depth -= 1;
        }
    }
    false
}

fn dir(p: &str) -> String {
    p.rsplit_once('/').map_or(String::new(), |x| x.0.to_string())
}

/// The directory of the nearest Cargo.toml above `p`.
fn package_dir(files: &BTreeMap<&str, &str>, p: &str) -> String {
    let mut d = dir(p);
    while !d.is_empty() && !files.contains_key(format!("{d}/Cargo.toml").as_str()) {
        d = dir(&d);
    }
    d
}

/// The symlinks and submodules of a `git ls-files -s -z` listing: a path through
/// one does not say where the code is. The repository has none.
pub fn links(listing: &str) -> Vec<&str> {
    listing
        .split('\0')
        .filter(|l| l.starts_with("120000") || l.starts_with("160000"))
        .filter_map(|l| l.split_once('\t').map(|x| x.1))
        .collect()
}

/// The file an `include!` / `#[path]` in `from` names; None when not resolved.
fn resolve(files: &BTreeMap<&str, &str>, from: &str, target: &Target) -> Option<String> {
    match target {
        Target::Beside(s) if !s.starts_with('/') => join(&dir(from), s),
        Target::Package(s) => {
            join(&package_dir(files, from), s.strip_prefix('/')?)
        }
        _ => None,
    }
}

/// The paths a Cargo.toml names, with their lines: `build` and the `path` of a
/// `[lib]` or `[[bin]]` (a file, true), and any other `path` (a dependency's
/// directory, false). `None` is a value this cannot read. Test, bench and
/// example targets are skipped: they ship nothing.
/// A multi-line string anywhere, or an escape in a key or a header, is not read
/// either: one entry.
fn manifest_paths(text: &str) -> Vec<(usize, bool, Option<String>)> {
    let mut out = Vec::new();
    if let Some(n) = text.lines().position(|l| ["\"\"\"", "'''"].iter().any(|x| l.contains(x))) {
        return vec![(n + 1, true, None)];
    }
    // Open brackets: a `[` at the start of a line inside an array is no header.
    let (mut section, mut depth) = (String::new(), 0i32);
    for (n, line) in text.lines().enumerate() {
        // Keys and punctuation as they are, a string as its contents behind `"`.
        let (mut t, c, mut i) = (Vec::<String>::new(), line.chars().collect::<Vec<_>>(), 0);
        while i < c.len() && c[i] != '#' {
            let s = i;
            if c[i] == '"' || c[i] == '\'' {
                i += 1;
                while i < c.len() && c[i] != c[s] {
                    i += 1 + usize::from(c[s] == '"' && c[i] == '\\');
                }
                i = i.min(c.len());
                t.push(format!("\"{}", c[s + 1..i].iter().collect::<String>()));
                i += 1;
            } else if c[i].is_alphanumeric() || c[i] == '_' || c[i] == '-' {
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '-') {
                    i += 1;
                }
                t.push(c[s..i].iter().collect());
            } else {
                if !c[i].is_whitespace() {
                    t.push(c[i].to_string());
                }
                i += 1;
            }
        }
        let key = |k: usize| t.get(k).map_or("", |s| s.trim_start_matches('"'));
        let header = depth == 0 && t.first().is_some_and(|x| x == "[");
        if (0..t.len()).any(|k| t[k].starts_with('"') && t[k].contains('\\') && (header || ["=", "."].contains(&key(k + 1)))) {
            out.push((n + 1, true, None));
        }
        if header {
            section = t.iter().map(|x| x.trim_start_matches('"')).filter(|x| *x != "[" && *x != "]").collect();
            continue;
        }
        depth += t.iter().map(|x| i32::from(matches!(x.as_str(), "[" | "{")) - i32::from(matches!(x.as_str(), "]" | "}"))).sum::<i32>();
        if ["test", "bench", "example"].contains(&section.as_str()) {
            continue;
        }
        for k in (0..t.len()).filter(|&k| key(k + 1) == "=") {
            // `lib.path = ..`, `lib = { path = .. }`, or `path = ..` under `[lib]`.
            let owner = if k == 0 { section.as_str() } else { key(0) };
            let build = key(k) == "build" && owner == "package";
            if key(k) == "path" || build {
                if build && ["true", "false"].contains(&key(k + 2)) {
                    continue;
                }
                let value = t.get(k + 2).and_then(|v| v.strip_prefix('"')).filter(|v| !v.is_empty() && !v.contains('\\') && !v.starts_with('/'));
                out.push((n + 1, build || ["lib", "bin"].contains(&owner), value.map(String::from)));
            }
        }
    }
    out
}

/// Every way found in which a counted file or package compiles code the census
/// does not count: an `include!`, a `#[path]`, or a path in a Cargo.toml whose
/// target is no tracked .rs file, or lies outside every area and spells
/// `unsafe`, declares a module file, or (a dependency) is a whole package.
/// Clean files outside are followed in turn. Any entry REFUSES the run. `files`
/// is every tracked file the gate reads, with the Cargo.toml files.
pub fn escapes(files: &BTreeMap<&str, &str>) -> Vec<String> {
    let counted = |p: &str| matches!(place(p), Place::Area(_));
    let mut out = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut todo: Vec<String> = files.keys().filter(|p| p.ends_with(".rs") && counted(p)).map(|p| p.to_string()).collect();
    // (from, line, the file named)
    let mut edges: Vec<(String, usize, Option<String>)> = Vec::new();
    for (m, text) in files.iter().filter(|(p, _)| **p == "Cargo.toml" || (p.ends_with("/Cargo.toml") && counted(p))) {
        for (line, file, value) in manifest_paths(text) {
            let to = value.and_then(|v| join(&dir(m), &v));
            if file {
                edges.push((m.to_string(), line, to));
            } else if !to.as_ref().is_some_and(|d| d.is_empty() || (counted(&format!("{d}/")) && files.contains_key(format!("{d}/Cargo.toml").as_str()))) {
                out.push(format!("{m}:{line} (depends on what is no tracked package in a counted area: {})", to.unwrap_or("a path it cannot read".into())));
            }
        }
    }
    loop {
        let Some((from, line, to)) = edges.pop() else {
            let Some(from) = todo.pop() else { break };
            for (line, target) in includes(files[from.as_str()]) {
                edges.push((from.clone(), line, resolve(files, &from, &target)));
            }
            continue;
        };
        let Some(to) = to.filter(|t| t.ends_with(".rs") && files.contains_key(t.as_str())) else {
            out.push(format!("{from}:{line} (names no tracked .rs file the census can find)"));
            continue;
        };
        let text = files[to.as_str()];
        // CARGO_MANIFEST_DIR is the package being compiled, not the one `to` is in.
        if (from.ends_with(".rs") || package_dir(files, &to) != dir(&from)) && includes(text).iter().any(|(_, t)| matches!(t, Target::Package(_))) {
            out.push(format!("{from}:{line} (compiles {to}, which includes through CARGO_MANIFEST_DIR)"));
        }
        if counted(&to) || !seen.insert(to.clone()) {
            continue;
        }
        let s = scan(text);
        let t = tokens(&rust_code(text));
        // Anything but `mod name {` may name a file: `mod x;`, `mod r#x;`, `mod $m;`.
        let module = (0..t.len()).any(|i| {
            matches!(&t[i].0, Tok::Id(m) if m == "mod")
                && !matches!((t.get(i + 1), t.get(i + 2)), (Some((Tok::Id(_), _)), Some((Tok::P('{'), _))))
        });
        if !s.counts.is_empty() || !s.unplaced.is_empty() || s.fn_pointers > 0 || module {
            out.push(format!("{from}:{line} (compiles {to}, which is in no counted area and {})", if module { "declares a module" } else { "spells `unsafe`" }));
        }
        todo.push(to);
    }
    out.sort();
    out
}

/// `dir`/`rel` with `.` and `..` resolved; None when it leaves the repository.
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut v: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for s in rel.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                v.pop()?;
            }
            s => v.push(s),
        }
    }
    Some(v.join("/"))
}

/// One area's totals, in `COLUMNS` order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Area {
    pub name: String,
    pub images: bool,
    pub files: usize,
    pub n: [usize; 7],
}

/// The per-area totals of a census.
pub fn areas(c: &Census) -> Vec<Area> {
    AREAS
        .iter()
        .map(|(name, _, images)| {
            let mut a = Area {
                name: name.to_string(),
                images: *images,
                files: c.unsafe_files.get(name).copied().unwrap_or(0),
                n: [0; 7],
            };
            for (_, fc) in c.files.iter().filter(|(p, _)| place(p) == Place::Area(name)) {
                for (n, (class, _, _)) in a.n.iter_mut().zip(COLUMNS) {
                    *n += fc.counts.get(class).copied().unwrap_or(0);
                }
            }
            a
        })
        .collect()
}

/// An area that matches no tracked file is a stale scope row, not zero unsafe.
pub fn check_areas(a: &[Area]) -> Result<(), String> {
    let empty: Vec<&str> = a.iter().filter(|x| x.files == 0).map(|x| x.name.as_str()).collect();
    if a.is_empty() || !empty.is_empty() {
        return Err(format!(
            "unsafe census: scanned 0 .rs files in {} -- a moved area is not an area without unsafe; fix AREAS in unsafe_census.rs",
            if a.is_empty() { "every area".to_string() } else { empty.join(", ") }
        ));
    }
    Ok(())
}

fn sum<'a>(name: &str, images: bool, it: impl Iterator<Item = &'a Area>) -> Area {
    let mut s = Area { name: name.into(), images, ..Default::default() };
    for a in it {
        s.files += a.files;
        for (x, y) in s.n.iter_mut().zip(a.n) {
            *x += y;
        }
    }
    s
}

/// (everything but the images, the images, both).
pub fn totals(a: &[Area]) -> (Area, Area, Area) {
    (
        sum("library", false, a.iter().filter(|x| !x.images)),
        sum("images", true, a.iter().filter(|x| x.images)),
        sum("total", false, a.iter()),
    )
}

fn json_counts(a: &Area) -> String {
    let n: Vec<String> = COLUMNS.iter().zip(a.n).map(|((_, k, _), v)| format!("\"{k}\": {v}")).collect();
    format!("\"files\": {}, {}", a.files, n.join(", "))
}

/// The `unsafe` member of trusted-base.json.
pub fn render_json(a: &[Area]) -> String {
    let (lib, img, all) = totals(a);
    let rows: Vec<String> = a
        .iter()
        .map(|x| {
            format!("      {{ \"area\": \"{}\", \"kind\": \"{}\", {} }}", x.name, if x.images { "images" } else { "library" }, json_counts(x))
        })
        .collect();
    format!(
        "{{\n    \"by_file\": \"{}\",\n    \"total\": {{ {} }},\n    \"library\": {{ {} }},\n    \"images\": {{ {} }},\n    \"areas\": [\n{}\n    ]\n  }}",
        crate::gates::trust_ledger::LEDGER,
        json_counts(&all),
        json_counts(&lib),
        json_counts(&img),
        rows.join(",\n")
    )
}

/// The honesty doc's table.
pub fn render_doc(a: &[Area]) -> String {
    let (lib, img, all) = totals(a);
    let mut s = String::from("| `unsafe` spellings in | files |");
    for (_, _, col) in COLUMNS {
        s.push_str(&format!(" {col} |"));
    }
    s.push_str("\n|---|---:|");
    s.push_str(&"---:|".repeat(COLUMNS.len()));
    s.push('\n');
    let mut row = |name: &str, x: &Area, b: &str| {
        s.push_str(&format!("| {name} | {b}{}{b} |", x.files));
        for n in x.n {
            s.push_str(&format!(" {b}{n}{b} |"));
        }
        s.push('\n');
    };
    for x in a.iter().filter(|x| !x.images) {
        row(&format!("`{}`", x.name), x, "");
    }
    row("**library subtotal**", &lib, "**");
    row("`os/gust/src/bin` (probe and bench images)", &img, "");
    row("**total**", &all, "**");
    s
}

/// Self-test plants (run by trust-ledger's self-test): each is (what, holds).
pub(crate) fn self_check() -> Vec<(String, bool)> {
    let mut v = Vec::new();
    let mut ck = |what: &str, got: bool| v.push((format!("unsafe: {what}"), got));
    // (what, source, the one class and its count -- or nothing, fn pointers)
    let cases: &[(&str, &str, Option<(&str, usize)>, usize)] = &[
        ("a block", "fn f() { unsafe { g() } }", Some((BLOCK, 1)), 0),
        ("a block across lines and a comment", "fn f() { unsafe // why\n  /* c */ {\n g() } }", Some((BLOCK, 1)), 0),
        ("`unsafe fn` is a fn, not a block", "pub unsafe fn f() { g() }", Some((FN, 1)), 0),
        ("`unsafe extern \"C\" fn name` is a fn, not an extern block", "pub unsafe extern \"C\" fn f(x: u32) { }", Some((FN, 1)), 0),
        ("`unsafe extern fn name` (no ABI) is a fn", "unsafe extern fn f() { }", Some((FN, 1)), 0),
        ("`unsafe fn $name` in a macro is a fn", "macro_rules! m { ($n:ident) => { unsafe fn $n() {} } }", Some((FN, 1)), 0),
        ("the type `unsafe extern \"C\" fn(..)` is neither", "struct S { f: unsafe extern \"C\" fn(u32) -> i32 }", None, 1),
        ("the type `unsafe fn(..)` is neither", "type F = for<'a> unsafe fn(&'a u8);", None, 1),
        ("`unsafe impl`", "unsafe impl Send for S {}", Some((IMPL, 1)), 0),
        ("`unsafe trait` and `unsafe auto trait`", "unsafe trait T {} unsafe auto trait U {}", Some((TRAIT, 2)), 0),
        ("`extern \"C\" { }` without unsafe", "extern \"C\" { fn f(); }", Some((EXTERN, 1)), 0),
        ("`unsafe extern \"C\" { }` counts once, not also as a block", "unsafe extern \"C\" { fn f(); }", Some((EXTERN, 1)), 0),
        ("`extern { }` and a raw-string ABI", "extern { fn f(); } extern r#\"C\"# { fn g(); }", Some((EXTERN, 2)), 0),
        ("`extern \"C\" fn`, `extern crate` are no class", "extern crate alloc; pub extern \"C\" fn f() { }", None, 0),
        ("`#[unsafe(no_mangle)]` is an attribute", "#[unsafe(no_mangle)] pub extern \"C\" fn f() { }", Some((ATTR, 1)), 0),
        ("`cfg_attr(p, unsafe(link_section = \"x\"))` is an attribute", "#[cfg_attr(feature = \"a\", unsafe(link_section = \".d\"))] static X: u8 = 0;", Some((ATTR, 1)), 0),
        ("`#[allow(unsafe_code)]`, `#![allow(..)]`, a list, `expect`, in cfg_attr",
            "#![allow(unsafe_code)]\n#[allow(dead_code, unsafe_code)] fn a() {}\n#[expect(unsafe_code)] fn b() {}\n#[cfg_attr(x, allow(unsafe_code))] fn c() {}",
            Some((ALLOW, 4)), 0),
        ("`deny(unsafe_code)` and `allow(dead_code)` are not", "#![deny(unsafe_code)]\n#[allow(dead_code)] fn a() {}", None, 0),
        ("comments, doc comments, strings, raw strings are not code",
            "// unsafe { }\n/// unsafe fn f()\n/* unsafe impl */\nconst S: &str = \"unsafe { }\"; const R: &str = r#\"unsafe \"{\" extern \"C\" { \"#;\n#[doc = \"#[unsafe(no_mangle)]\"] fn f() {}",
            None, 0),
        ("`unsafe_code`, `r#unsafe`, `not_unsafe` are other names", "fn f() { let r#unsafe = 1; not_unsafe { x: 1 }; unsafe_code { }; }", None, 0),
    ];
    for (what, src, want, ptr) in cases {
        let s = scan(src);
        let want: BTreeMap<&str, usize> = want.iter().copied().collect();
        ck(&format!("PLANTED {what}"), s.counts == want && s.fn_pointers == *ptr && s.unplaced.is_empty());
    }
    let nested = scan("unsafe impl A for B {\n unsafe fn f(&self) { unsafe { g(); unsafe { h() } } }\n}\n");
    ck("nested: 1 impl, 1 fn, 2 blocks, each token once",
        nested.counts == BTreeMap::from([(IMPL, 1), (FN, 1), (BLOCK, 2)]));
    ck("PLANTED an `unsafe` no rule places is reported by line (2), not dropped",
        scan("unsafe extern \"C\" {\n unsafe static X: u8;\n}\n").unplaced == vec![2]);
    ck("scope: src/ (the Verus twin) and plain/*.rs are left out, plain/src is counted",
        place("src/executor.rs") == Place::NotCounted && place("plain/sem.rs") == Place::NotCounted && place("plain/src/executor.rs") == Place::Area("plain/src"));
    ck("scope: the probe images are their own area, the rest of os/ is not",
        place("os/gust/src/bin/bench.rs") == Place::Area("os/gust/src/bin") && place("os/gust/src/main.rs") == Place::Area("os"));
    ck("scope: a new top-level directory is unknown", place("kernel/src/lib.rs") == Place::Unknown);

    // Code a counted file pulls in from elsewhere.
    let esc = |driver: &str, bench: &str| {
        escapes(&BTreeMap::from([
            ("drivers/a/Cargo.toml", ""),
            ("drivers/a/src/lib.rs", driver),
            ("drivers/a/src/b.rs", "unsafe fn counted_on_its_own() {}"),
            ("benches/t.rs", bench),
            ("benches/u.rs", "fn f() { unsafe { g() } }"),
            ("benches/t.inc", "fn f() { unsafe { g() } }"),
        ]))
    };
    let pkg = concat!("include", "!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../benches/t.rs\"));");
    let (clean, dirty) = ("fn f() { let _ = \"unsafe {\"; }", "fn f() { unsafe { g() } }");
    for (what, inc) in [
        ("include!", concat!("// why\ninclude", "!(\"../../../benches/t.rs\");")),
        ("include! of a raw string, after a block comment", concat!("/* \" */ include", "! { r#\"../../../benches/t.rs\"# }")),
        ("include! through CARGO_MANIFEST_DIR", pkg),
        ("#[path]", "#[path = \"../../../benches/t.rs\"] mod t;"),
        ("#[path] in cfg_attr", "#[cfg_attr(x, path = \"../../../benches/t.rs\")] mod t;"),
    ] {
        ck(&format!("include: {what} of a file without unsafe outside the areas passes"), esc(inc, clean).is_empty());
        ck(&format!("PLANTED include: {what} of a file with unsafe outside the areas is refused"), esc(inc, dirty).len() == 1);
    }
    ck("PLANTED include: one reached through a clean file outside is refused", esc(pkg, concat!("include", "!(\"u.rs\");")).len() == 1);
    ck("PLANTED include: an outside file that declares a module is refused", esc(pkg, "mod u;").len() == 1);
    for (what, bench) in [("mod r#u;", "mod r#u;"), ("mod $m;", "macro_rules! m { ($m:ident) => { mod $m; } }"), ("one inside an inline module", "mod a { mod u; }")] {
        ck(&format!("PLANTED include: an outside file with {what} is refused"), esc(pkg, bench).len() == 1);
    }
    ck("include: an outside file with an inline module passes", esc(pkg, "mod a { fn f() {} }").is_empty());
    ck("PLANTED include: an outside file that includes through CARGO_MANIFEST_DIR is refused (its package is not the compiled one)",
        esc(pkg, concat!("include", "!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/src/b.rs\"));")).iter().any(|e| e.contains("through CARGO_MANIFEST_DIR")));
    let man = |path: &str, toml: &str, bench: &str| {
        escapes(&BTreeMap::from([(path, toml), ("drivers/a/src/lib.rs", ""), ("benches/t.rs", bench), ("benches/Cargo.toml", "[lib]\npath = \"gone.rs\""), ("ffi/Cargo.toml", ""), ("benches/u.rs", "")])).len()
    };
    for (what, toml) in [
        ("[lib] path", "[lib]\npath = \"../../benches/t.rs\""),
        ("lib = { path }", "lib = { path = \"../../benches/t.rs\" }"),
        ("lib.path", "lib.path = '../../benches/t.rs'"),
        ("a quoted key", "[ \"lib\" ] # why\n\"path\" = \"../../benches/t.rs\""),
        ("[[bin]] path", "[[bin]]\nname = \"x\"\npath = \"../../benches/t.rs\""),
        ("build", "[package]\nbuild = \"../../benches/t.rs\""),
    ] {
        ck(&format!("manifest: {what} of a clean outside file passes"), man("drivers/a/Cargo.toml", toml, clean) == 0);
        ck(&format!("PLANTED manifest: {what} of an outside file with unsafe is refused"), man("drivers/a/Cargo.toml", toml, dirty) == 1);
    }
    for (what, toml) in [
        ("a dependency outside the areas", "[dependencies]\nx = { path = \"../../benches\" }"),
        ("one in its own table", "[target.'cfg(unix)'.dependencies.x]\npath = \"../../benches\""),
        ("a path with an escape", "[lib]\npath = \"..\\u002f..\\u002fbenches/t.rs\""),
        ("an empty path (a multi-line string reads as one)", "[dependencies]\nx = { path = \"\"\"../../benches\"\"\" }"),
        ("an escaped key", "[lib]\n\"p\\u0061th\" = \"../../benches/t.rs\""),
        ("a counted directory that is no package", "[dependencies]\nx = { path = \"../b\" }"),
        ("a target that is not tracked", "[lib]\npath = \"gone.rs\""),
    ] {
        ck(&format!("PLANTED manifest: {what} is refused"), man("drivers/a/Cargo.toml", toml, clean) == 1);
    }
    ck("PLANTED manifest: an escaped quote in a value does not hide the line after it",
        man("drivers/a/Cargo.toml", "[package]\ndescription = \"a \\\" b # c\"\n[lib]\npath = \"../../benches/t.rs\"", dirty) == 1);
    ck("manifest: dependencies on the root package and on a counted area, `build = false`, a bench target and a comment pass",
        man("drivers/a/Cargo.toml", "# path = \"../../benches\"\n[package]\nbuild = false\n[dependencies]\ng = { path = \"../..\" }\nh = { path = \"../../ffi\" }\n[[bench]]\npath = \"../../benches/t.rs\"", dirty) == 0);
    ck("PLANTED manifest: a `[` line inside an array is no section header",
        man("drivers/a/Cargo.toml", "[lib]\nx = [\n[\"bench\"]\n]\npath = \"../../benches/t.rs\"", dirty) == 1);
    ck("PLANTED manifest: a key named \"[\" opens no section",
        man("drivers/a/Cargo.toml", "[lib]\n\"[\" = [\n[\"bench\"]\n]\npath = \"../../benches/t.rs\"", dirty) == 1);
    ck("PLANTED manifest: [lib] of another package that includes through CARGO_MANIFEST_DIR is refused",
        man("drivers/a/Cargo.toml", "[lib]\npath = \"../../benches/t.rs\"", concat!("include", "!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/u.rs\"));")) == 1);
    ck("PLANTED a symlink and a submodule are found wherever they are, a file is not",
        links("100644 a 0\tffi/src/lib.rs\0120000 a 0\tdrivers/b\0160000 a 0\tos\0120000 a 0\tdocs/x\0") == ["drivers/b", "os", "docs/x"]);
    ck("PLANTED manifest: the root package is checked too", man("Cargo.toml", "[lib]\npath = \"benches/t.rs\"", dirty) == 1);
    ck("include: a file in a counted area passes, it has its own rows", esc(concat!("include", "!(\"b.rs\");"), clean).is_empty());
    for (what, inc) in [
        ("a file that is not .rs", concat!("include", "!(\"../../../benches/t.inc\");")),
        ("a file that is not tracked", concat!("include", "!(\"gone.rs\");")),
        ("OUT_DIR", concat!("include", "!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));")),
        ("#[path] inside an inline module", "mod a { #[path = \"../../../benches/t.rs\"] mod t; }"),
        ("include under another name", "use core::include as inc; inc!(\"../../../benches/t.rs\");"),
        ("a macro variable", concat!("macro_rules! m { ($p:literal) => { include", "!($p); } }")),
        ("a path with an escape", concat!("include", "!(\"b\\x2ers\");")),
        ("an absolute path", concat!("include", "!(\"/benches/t.rs\");")),
        ("a path out of the repository", concat!("include", "!(\"../../../../t.rs\");")),
    ] {
        ck(&format!("PLANTED include: {what} is refused"), esc(inc, clean).len() == 1);
    }
    ck("PLANTED include: the gate itself refuses the run, not only the scanner", {
        use crate::gates::trust_ledger::{census_of, check_scanned};
        let c = census_of([("drivers/a/src/lib.rs", concat!("include", "!(\"../../../benches/t.rs\");")), ("benches/t.rs", dirty)]);
        check_scanned(&c).is_err_and(|e| e.contains("compiles benches/t.rs"))
    });
    ck("include: comments, strings, include_str! and a `path =` outside an attribute are none",
        includes(concat!("// include", "!(\"x.rs\")\nconst S: &str = \"include", "!(\";\nconst T: &str = include_str", "!(\"x\");\nfn f() { let path = \"x\"; let a = [path = \"y\"]; }")).is_empty());

    let a = |name: &str, images: bool, files: usize, block: usize| Area { name: name.into(), images, files, n: [block, 0, 0, 0, 0, 0, 1] };
    let two = [a("os/gust/src/bin", true, 3, 40), a("ffi", false, 2, 7)];
    ck("totals: the images are not in the library subtotal", {
        let (l, i, t) = totals(&two);
        (l.n[0], l.files, i.n[0], i.files, t.n[0], t.files) == (7, 2, 40, 3, 47, 5)
    });
    ck("PLANTED an area with no file is refused, and so is no area", {
        check_areas(&two).is_ok() && check_areas(&[a("ffi", false, 0, 0)]).is_err() && check_areas(&[]).is_err()
    });
    ck("the JSON member parses and keeps the split", {
        let j = crate::gates::target_reference::parse_json(&render_json(&two));
        let n = |k: &str| j.as_ref().ok().and_then(|d| d.get(k)).and_then(|x| x.get("block")).cloned();
        use crate::gates::target_reference::Json::Num;
        n("total") == Some(Num(47.0)) && n("library") == Some(Num(7.0)) && n("images") == Some(Num(40.0))
    });
    v
}
