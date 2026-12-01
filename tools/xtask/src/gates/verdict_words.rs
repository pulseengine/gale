//! The two-tenant verdict words agree between the bare-metal image and the
//! shared verdict crate (step 4, lane L1).
//!
//! "The hosted port reaches the same verdict as the bare-metal image" is only
//! checkable if both report with the same words. `os/gust-verdict` holds the words
//! and the decision function every platform is meant to call; the bare-metal image
//! (`os/gust/src/bin/gust_two_tenant.rs`) still carries its own `const`s until it
//! imports the crate. Two copies drift silently, so this gate compares them.
//!
//! The crate's side is the COMPILED values (xtask depends on the crate by path), not
//! its text. The image's side is parsed from source: every `const STEP_*` / `const
//! R_*` line in code (comments skipped), which must be `: u32 = <literal>;`.
//!
//! FAILS on: a value that differs; a word in one and not the other (both
//! directions); a word defined twice; a `STEP_*`/`R_*` const whose value is not a
//! literal this parser reads; and a parse that finds zero words, which would
//! otherwise make every comparison vacuously equal. REFUSED when the source cannot
//! be read.
//!
//! `--module PATH` aims the gate at another file (repo-relative or absolute), so a
//! crafted source can be fed to it: the committed planted fixture is one, and the
//! self-test runs it.
//!
//! Blind spots, stated: a word under `#[cfg]` counts whatever the cfg; a word
//! defined by a macro or computed (`A | B`) is reported as unreadable, not
//! evaluated; and it compares words, not where the image writes them: that
//! `decide` mirrors the image's branches is argued in the crate's docs, not checked
//! anywhere. The crate's Kani harnesses check `decide` against its own documented
//! table, not against the image. Once the image imports the crate (lane L5), the
//! image has no `const`s to parse and this gate is replaced by the compiler.

use crate::verdict::Verdict;
use std::collections::BTreeMap;
use std::path::Path;

pub const NAME: &str = "verdict-words";

const ARM_SRC: &str = "os/gust/src/bin/gust_two_tenant.rs";
/// A copy of the image's source with exactly one word changed. Not `.rs`, so no
/// tool that walks Rust sources mistakes it for code.
const PLANTED: &str = "tools/xtask/fixtures/verdict-words/gust_two_tenant.planted.rs.txt";

fn is_word(name: &str) -> bool {
    name.starts_with("STEP_") || name.starts_with("R_")
}

fn literal(v: &str) -> Option<u32> {
    let v = v.trim().replace('_', "");
    if let Some(h) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        u32::from_str_radix(h, 16).ok()
    } else {
        v.parse::<u32>().ok()
    }
}

/// Every `STEP_*` / `R_*` const in the source, in order, or the lines that look
/// like one and cannot be read.
pub fn parse(src: &str) -> Result<Vec<(String, u32)>, Vec<String>> {
    let mut words = Vec::new();
    let mut errs = Vec::new();
    for (n, raw) in src.lines().enumerate() {
        let code = raw.split("//").next().unwrap_or("").trim();
        let code = code.strip_prefix("pub(crate) ").or_else(|| code.strip_prefix("pub ")).unwrap_or(code);
        let Some(rest) = code.strip_prefix("const ") else { continue };
        let Some((name, rest)) = rest.split_once(':') else { continue };
        let name = name.trim();
        if !is_word(name) {
            continue;
        }
        let parsed = rest
            .split_once('=')
            .filter(|(ty, _)| ty.trim() == "u32")
            .and_then(|(_, v)| v.trim().strip_suffix(';'))
            .and_then(literal);
        match parsed {
            Some(v) => words.push((name.to_string(), v)),
            None => errs.push(format!("line {}: `{}` is not `const {name}: u32 = <literal>;`", n + 1, raw.trim())),
        }
    }
    if errs.is_empty() {
        Ok(words)
    } else {
        Err(errs)
    }
}

/// The differences between the image's words and the crate's, empty when equal.
pub fn compare(image: &[(String, u32)], shared: &[(&str, u32)]) -> Vec<String> {
    let mut diffs = Vec::new();
    if image.is_empty() {
        diffs.push("parsed ZERO words from the image source: nothing would be compared".into());
        return diffs;
    }
    let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
    for (k, v) in image {
        if seen.insert(k.as_str(), *v).is_some() {
            diffs.push(format!("{k} is defined more than once in the image source"));
        }
    }
    for (k, want) in shared {
        match seen.get(k) {
            None => diffs.push(format!("{k} = {want:#010x} is in os/gust-verdict but missing from the image source")),
            Some(got) if got != want => {
                diffs.push(format!("{k}: image {got:#010x}, os/gust-verdict {want:#010x}"))
            }
            Some(_) => {}
        }
    }
    for k in seen.keys() {
        if !shared.iter().any(|(s, _)| s == k) {
            diffs.push(format!("{k} is in the image source but missing from os/gust-verdict"));
        }
    }
    diffs
}

fn check_text(src: &str) -> Verdict {
    let image = match parse(src) {
        Ok(w) => w,
        Err(e) => return Verdict::Fail(e),
    };
    let diffs = compare(&image, &gust_verdict::SHARED_WORDS);
    if diffs.is_empty() {
        let mut lines: Vec<String> = image.iter().map(|(k, v)| format!("ok   {k:<20} {v:#010x}")).collect();
        lines.push(format!("all {} word(s) equal between the image and os/gust-verdict", image.len()));
        Verdict::Pass(lines)
    } else {
        Verdict::Fail(diffs.into_iter().map(|d| format!("FAIL {d}")).collect())
    }
}

pub fn run(repo: &Path, module: Option<&str>) -> Verdict {
    let rel = module.unwrap_or(ARM_SRC);
    let path = repo.join(rel);
    match std::fs::read_to_string(&path) {
        Ok(src) => check_text(&src),
        Err(e) => Verdict::Refused(format!("cannot read {rel}: {e}")),
    }
}

/// The matched pair: the live source must pass, and every way of breaking it must
/// fail -- the committed planted fixture, and plants derived from the live source
/// so the control keeps biting after the source changes.
pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        if !got {
            broken = true;
        }
    };
    let red = |v: Verdict| matches!(v, Verdict::Fail(_));

    let Ok(live) = std::fs::read_to_string(repo.join(ARM_SRC)) else {
        return Verdict::Refused(format!("cannot read {ARM_SRC}"));
    };
    ck("the live image source is green", matches!(check_text(&live), Verdict::Pass(_)));

    // The committed plant: one word changed, nothing else.
    match std::fs::read_to_string(repo.join(PLANTED)) {
        Ok(p) => {
            let one_value_differs = match (parse(&live), parse(&p)) {
                (Ok(a), Ok(b)) => {
                    a.len() == b.len()
                        && a.iter().zip(b.iter()).filter(|(x, y)| x.0 == y.0 && x.1 != y.1).count() == 1
                        && a.iter().zip(b.iter()).all(|(x, y)| x.0 == y.0)
                }
                _ => false,
            };
            ck("the planted fixture differs from the live source in exactly one value", one_value_differs);
            ck("the planted fixture is red", red(run(repo, Some(PLANTED))));
        }
        Err(_) => ck("the planted fixture is readable", false),
    }

    // Plants derived from the live source, one per word: change its value.
    let Ok(words) = parse(&live) else {
        return Verdict::Fail(vec!["the live source does not parse".into()]);
    };
    for (k, v) in &words {
        let from = format!("const {k}: u32 = ");
        let planted: String = live
            .lines()
            .map(|l| {
                if l.trim_start().starts_with(&from) {
                    format!("const {k}: u32 = {:#x};", v ^ 1)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        ck(&format!("{k} changed by one bit is red"), red(check_text(&planted)));
        // ...and removed entirely: a missing word.
        let removed: String =
            live.lines().filter(|l| !l.trim_start().starts_with(&from)).collect::<Vec<_>>().join("\n");
        ck(&format!("{k} removed is red"), red(check_text(&removed)));
    }
    ck("the live source names at least one word", !words.is_empty());

    // Zero words must not be a vacuous pass.
    ck("a source with zero words is red", red(check_text("fn main() {}\n")));
    // An extra word the crate does not know.
    ck("an extra R_ word is red", red(check_text(&format!("{live}\nconst R_EXTRA: u32 = 0x1;\n"))));
    // A duplicate definition, even with the same value.
    let dup = words.first().map(|(k, v)| format!("{live}\nconst {k}: u32 = {v:#x};\n")).unwrap_or_default();
    ck("a word defined twice is red", red(check_text(&dup)));
    // A value the parser cannot read is red, not skipped.
    ck(
        "a computed value is red, not skipped",
        red(check_text(&format!("{live}\nconst R_COMPUTED: u32 = R_ESCAPED | 1;\n"))),
    );
    // Words in comments are not words.
    ck("a commented-out word is ignored", parse("// const R_X: u32 = 1;\n").map(|w| w.is_empty()).unwrap_or(false));
    // A missing file is Refused, never a pass.
    ck(
        "a missing source is refused",
        matches!(run(repo, Some("tools/xtask/fixtures/verdict-words/absent.rs.txt")), Verdict::Refused(_)),
    );

    if broken {
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}
