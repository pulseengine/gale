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
    let (mut out, mut i, mut line) = (Vec::new(), 0, 1);
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch.is_whitespace() {
            i += 1;
        } else if ch == '"' {
            out.push((Tok::Str, line));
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
            out.push((Tok::Id(c[s..i].iter().collect()), line));
        } else {
            out.push((Tok::P(ch), line));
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
