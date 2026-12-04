//! Every host port declares what it trusts and what it protects, and the
//! declaration is checked (REQ-ARCH-PLATFORM-DECL-001; step 4, lane L4a).
//!
//! Source of truth: `ports/host/<port>/platform.toml`, one per port directory.
//! A declaration names the port's mode, its trusted host kernel and engine, its
//! protection level (`none`, `fault-containment`, `authority-containment`) with
//! the mechanism, granularity, scope and assumptions behind it, whether its
//! timing results are device evidence, and the matched pair(s) that show the
//! level, with the words each arm must report.
//!
//! FAILS when:
//! - a port directory has no `platform.toml`;
//! - a level is outside {none, fault-containment, authority-containment};
//! - a level lacks the matched pair it requires: fault-containment needs
//!   `[fault_pair]`; authority-containment needs `[fault_pair]` AND
//!   `[authority_pair]` (the ask is a different attack from the stray write,
//!   and only running both shows the difference). Authority declared with only
//!   the fault pair is named as such;
//! - a pair's `on` / `off` words are not `os/gust-verdict`'s `R_CONTAINED` /
//!   `R_ESCAPED` (compared as compiled values; swapped words are named);
//! - a hosted declaration (mode other than `os`) says
//!   `timing_is_device_evidence = true`, or a bare-metal one trusts a host kernel;
//! - the file uses syntax or keys this reader does not know (no silent skip),
//!   repeats a key, or leaves a required field empty.
//!
//! With `--result FILE` (repeatable), each result file names its port, and the
//! level the result SHOWS must equal the level that port declares:
//!
//! | result                                                           | shows                  |
//! |------------------------------------------------------------------|------------------------|
//! | `on` arm R_CONTAINED, `no-regions` arm R_ESCAPED and landed      | fault-containment      |
//! | `on` arm R_ESCAPED and landed, `no-regions` likewise             | none                   |
//! | anything else (control did not land, word not `decide`'s, ...)    | nothing: red           |
//!
//! No result format carries an authority arm yet, so no result can show
//! authority-containment, and a port declaring it is red against any result.
//! Every arm's word must equal `gust_verdict::decide(step, faulted, landed)`,
//! and a planted `grant-hole` arm, when present, must not be CONTAINED.
//!
//! The result files are written by `cargo xtask hosted two-tenant --result FILE`
//! (the POSIX port) and, once lane L0 records it, by the Renode reference for
//! the bare-metal image, in the same shape.
//!
//! `--module DIR` aims the gate at another directory of port directories, so the
//! committed planted fixtures (tools/xtask/fixtures/platform-decl/) can be fed
//! to it; the self-test runs them.
//!
//! Blind spots, stated: the gate checks what a declaration SAYS against the
//! pair's words and, when given, a result file; it does not run the pair. A
//! declaration whose pair is marked `evidence = "pending"` is accepted and
//! printed as unshown. Mechanism, granularity, scope and assumptions are
//! required to be present, not judged true.

use crate::gates::target_reference::{parse_json, Json};
use crate::verdict::Verdict;
use gust_verdict::{decide, ESCAPE_VALUE, R_CONTAINED, R_ESCAPED};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NAME: &str = "platform-decl";

const PORTS: &str = "ports/host";
const FILE: &str = "platform.toml";
const FIXTURES: &str = "tools/xtask/fixtures/platform-decl";

pub const LEVELS: [&str; 3] = ["none", "fault-containment", "authority-containment"];
const MODES: [&str; 3] = ["os", "library-os", "primitives"];
const EVIDENCE: [&str; 2] = ["run-in-ci", "pending"];

static RESULTS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Set by `main` from `--result FILE` (repeatable).
pub fn set_results(r: Vec<PathBuf>) {
    let _ = RESULTS.set(r);
}

// ---------------------------------------------------------------- reading TOML

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Str(String),
    Bool(bool),
    Int(i64),
    List(Vec<String>),
}

/// The restricted TOML subset a declaration uses: `[section]` headers, and
/// `key = value` with a double-quoted string, `true`/`false`, a decimal
/// integer, or an array of strings (may span lines). Full-line `#` comments and
/// a trailing `# ...` after a value. Anything else is an error, so a
/// declaration cannot drift into syntax this reader silently skips.
pub fn parse_toml(text: &str) -> Result<BTreeMap<String, Vec<(String, Val)>>, String> {
    let mut out: BTreeMap<String, Vec<(String, Val)>> = BTreeMap::new();
    let mut section = String::new();
    out.insert(section.clone(), Vec::new());
    let mut lines = text.lines().enumerate();
    while let Some((i, raw)) = lines.next() {
        let n = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[') {
            let Some(name) = s.strip_suffix(']') else {
                return Err(format!("line {n}: a section header must be `[name]`"));
            };
            let name = name.trim();
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                return Err(format!("line {n}: section `{name}` is not lower_snake_case"));
            }
            if out.contains_key(name) {
                return Err(format!("line {n}: section [{name}] repeated"));
            }
            section = name.to_string();
            out.insert(section.clone(), Vec::new());
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("line {n}: expected `key = value`, got `{line}`"));
        };
        let k = k.trim();
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
            return Err(format!("line {n}: key `{k}` is not lower_snake_case"));
        }
        // Comments are stripped line by line, so a comment on one line of a
        // multi-line array cannot swallow the lines after it.
        let mut v = strip_comment(v).trim().to_string();
        // An array may span lines: collect until the closing bracket.
        if v.starts_with('[') {
            while !v.ends_with(']') {
                let Some((_, more)) = lines.next() else {
                    return Err(format!("line {n}: array `{k}` is not closed"));
                };
                v.push(' ');
                v.push_str(strip_comment(more).trim());
            }
        }
        let val = value(&v).map_err(|e| format!("line {n}: `{k}`: {e}"))?;
        let sec = out.get_mut(&section).expect("section inserted above");
        if sec.iter().any(|(x, _)| x == k) {
            return Err(format!("line {n}: key `{k}` repeated in [{section}]"));
        }
        sec.push((k.to_string(), val));
    }
    Ok(out)
}

/// `v` without a trailing `# comment` that sits outside any string.
fn strip_comment(v: &str) -> &str {
    let mut in_str = false;
    let mut esc = false;
    for (i, c) in v.char_indices() {
        match c {
            _ if esc => esc = false,
            '\\' if in_str => esc = true,
            '"' => in_str = !in_str,
            '#' if !in_str => return &v[..i],
            _ => {}
        }
    }
    v
}

fn string(v: &str) -> Result<(String, &str), String> {
    let Some(rest) = v.strip_prefix('"') else { return Err("a string must be double-quoted".into()) };
    let mut s = String::new();
    let mut chars = rest.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((s, &rest[i + 1..])),
            '\\' => match chars.next() {
                Some((_, '"')) => s.push('"'),
                Some((_, '\\')) => s.push('\\'),
                _ => return Err("only \\\" and \\\\ escapes are read".into()),
            },
            c => s.push(c),
        }
    }
    Err("unterminated string".into())
}

fn value(v: &str) -> Result<Val, String> {
    match v {
        "true" => return Ok(Val::Bool(true)),
        "false" => return Ok(Val::Bool(false)),
        _ => {}
    }
    if v.starts_with('"') {
        let (s, rest) = string(v)?;
        if !rest.trim().is_empty() {
            return Err(format!("trailing `{}` after the string", rest.trim()));
        }
        return Ok(Val::Str(s));
    }
    if let Some(inner) = v.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        let mut items = Vec::new();
        let mut rest = inner.trim();
        while !rest.is_empty() {
            let (s, after) = string(rest)?;
            items.push(s);
            let after = after.trim_start();
            rest = match after.strip_prefix(',') {
                Some(r) => r.trim_start(),
                None if after.is_empty() => after,
                None => return Err(format!("`,` expected in the array before `{after}`")),
            };
        }
        return Ok(Val::List(items));
    }
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
        return v.parse::<i64>().map(Val::Int).map_err(|e| e.to_string());
    }
    Err(format!("`{v}` is not a string, boolean, integer or array of strings"))
}

// ---------------------------------------------------------------- the declaration

#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    pub gate: String,
    pub command: String,
    pub on: u32,
    pub off: u32,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decl {
    pub port: String,
    pub mode: String,
    pub trusted_host_kernel: Vec<String>,
    pub trusted_engine: String,
    pub timing_is_device_evidence: bool,
    pub timing_note: String,
    pub level: String,
    pub mechanism: String,
    pub granularity: String,
    pub scope: String,
    pub privilege_separation: bool,
    pub assumes: Vec<String>,
    pub fault_pair: Option<Pair>,
    pub authority_pair: Option<Pair>,
}

impl Decl {
    pub fn hosted(&self) -> bool {
        self.mode != "os"
    }
}

/// Take the fields out of one section, refusing unknown keys and missing ones.
struct Sec<'a> {
    name: &'a str,
    kv: &'a [(String, Val)],
    errs: &'a mut Vec<String>,
    used: Vec<&'a str>,
}

impl<'a> Sec<'a> {
    fn get(&mut self, k: &'a str) -> Option<&'a Val> {
        self.used.push(k);
        let v = self.kv.iter().find(|(x, _)| x == k).map(|(_, v)| v);
        if v.is_none() {
            self.errs.push(format!("[{}] is missing `{k}`", self.display()));
        }
        v
    }
    fn display(&self) -> &str {
        if self.name.is_empty() {
            "top level"
        } else {
            self.name
        }
    }
    fn str(&mut self, k: &'a str) -> String {
        match self.get(k) {
            Some(Val::Str(s)) if !s.trim().is_empty() => s.clone(),
            Some(Val::Str(_)) => {
                self.errs.push(format!("[{}] `{k}` is empty", self.display()));
                String::new()
            }
            Some(_) => {
                self.errs.push(format!("[{}] `{k}` must be a string", self.display()));
                String::new()
            }
            None => String::new(),
        }
    }
    fn bool(&mut self, k: &'a str) -> bool {
        match self.get(k) {
            Some(Val::Bool(b)) => *b,
            Some(_) => {
                self.errs.push(format!("[{}] `{k}` must be true or false", self.display()));
                false
            }
            None => false,
        }
    }
    fn int(&mut self, k: &'a str) -> i64 {
        match self.get(k) {
            Some(Val::Int(i)) => *i,
            Some(_) => {
                self.errs.push(format!("[{}] `{k}` must be an integer", self.display()));
                -1
            }
            None => -1,
        }
    }
    fn list(&mut self, k: &'a str) -> Vec<String> {
        match self.get(k) {
            Some(Val::List(l)) if !l.is_empty() && l.iter().all(|s| !s.trim().is_empty()) => l.clone(),
            Some(Val::List(_)) => {
                self.errs.push(format!("[{}] `{k}` is empty or holds an empty entry", self.display()));
                Vec::new()
            }
            Some(_) => {
                self.errs.push(format!("[{}] `{k}` must be an array of strings", self.display()));
                Vec::new()
            }
            None => Vec::new(),
        }
    }
    fn word(&mut self, k: &'a str) -> u32 {
        let s = self.str(k);
        let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"));
        match h.map(|h| u32::from_str_radix(&h.replace('_', ""), 16)) {
            Some(Ok(w)) => w,
            _ => {
                if !s.is_empty() {
                    self.errs.push(format!("[{}] `{k}` = \"{s}\" is not a 0x-prefixed 32-bit word", self.display()));
                }
                0
            }
        }
    }
    fn done(self) {
        for (k, _) in self.kv {
            if !self.used.contains(&k.as_str()) {
                self.errs.push(format!("[{}] has an unknown key `{k}`", self.display()));
            }
        }
    }
}

fn pair(name: &str, kv: &[(String, Val)], errs: &mut Vec<String>) -> Pair {
    let mut s = Sec { name, kv, errs, used: Vec::new() };
    let p = Pair {
        gate: s.str("gate"),
        command: s.str("command"),
        on: s.word("on"),
        off: s.word("off"),
        evidence: s.str("evidence"),
    };
    s.done();
    p
}

/// Read one declaration. Errors are the reasons it is unreadable or incomplete.
pub fn read_decl(port: &str, text: &str) -> Result<Decl, Vec<String>> {
    let t = parse_toml(text).map_err(|e| vec![e])?;
    let mut errs = Vec::new();
    for k in t.keys() {
        if !["", "protection", "fault_pair", "authority_pair"].contains(&k.as_str()) {
            errs.push(format!("unknown section [{k}]"));
        }
    }
    let empty: Vec<(String, Val)> = Vec::new();
    let top = t.get("").unwrap_or(&empty);
    let mut s = Sec { name: "", kv: top, errs: &mut errs, used: Vec::new() };
    let schema = s.int("schema");
    let decl_port = s.str("port");
    let mode = s.str("mode");
    let trusted_host_kernel = s.list("trusted_host_kernel");
    let trusted_engine = s.str("trusted_engine");
    let timing_is_device_evidence = s.bool("timing_is_device_evidence");
    let timing_note = s.str("timing_note");
    s.done();
    if schema != 1 && schema != -1 {
        errs.push(format!("schema {schema} is not 1"));
    }
    if !decl_port.is_empty() && decl_port != port {
        errs.push(format!("port = \"{decl_port}\" but the declaration sits in the `{port}` directory"));
    }

    let mut decl = Decl {
        port: port.to_string(),
        mode,
        trusted_host_kernel,
        trusted_engine,
        timing_is_device_evidence,
        timing_note,
        level: String::new(),
        mechanism: String::new(),
        granularity: String::new(),
        scope: String::new(),
        privilege_separation: false,
        assumes: Vec::new(),
        fault_pair: None,
        authority_pair: None,
    };
    match t.get("protection") {
        None => errs.push("no [protection] section".into()),
        Some(kv) => {
            let mut s = Sec { name: "protection", kv, errs: &mut errs, used: Vec::new() };
            decl.level = s.str("level");
            decl.mechanism = s.str("mechanism");
            decl.granularity = s.str("granularity");
            decl.scope = s.str("scope");
            decl.privilege_separation = s.bool("privilege_separation");
            decl.assumes = s.list("assumes");
            s.done();
        }
    }
    if let Some(kv) = t.get("fault_pair") {
        decl.fault_pair = Some(pair("fault_pair", kv, &mut errs));
    }
    if let Some(kv) = t.get("authority_pair") {
        decl.authority_pair = Some(pair("authority_pair", kv, &mut errs));
    }
    if errs.is_empty() {
        Ok(decl)
    } else {
        Err(errs)
    }
}

/// The reasons a readable declaration is wrong. Empty when it holds.
pub fn judge_decl(d: &Decl) -> Vec<String> {
    let mut bad = Vec::new();
    if !LEVELS.contains(&d.level.as_str()) {
        bad.push(format!(
            "level \"{}\" is not one of {}",
            d.level,
            LEVELS.join(", ")
        ));
    }
    if !MODES.contains(&d.mode.as_str()) {
        bad.push(format!("mode \"{}\" is not one of {}", d.mode, MODES.join(", ")));
    }
    let kernel_none = d.trusted_host_kernel == ["none"];
    if d.hosted() {
        if kernel_none {
            bad.push(format!("mode \"{}\" runs on a host kernel but trusts none", d.mode));
        }
        if d.timing_is_device_evidence {
            bad.push(format!(
                "a hosted port (mode \"{}\") declares timing_is_device_evidence = true: a hosted timing result is never device evidence",
                d.mode
            ));
        }
    } else if !kernel_none {
        bad.push(format!(
            "mode \"os\" (bare metal) must trust no host kernel, not {:?}",
            d.trusted_host_kernel
        ));
    }

    match (d.level.as_str(), &d.fault_pair, &d.authority_pair) {
        ("fault-containment", None, _) => {
            bad.push("fault-containment is declared with no [fault_pair]: nothing could show it".into())
        }
        ("authority-containment", Some(_), None) => bad.push(
            "authority-containment is declared with only the fault pair: a stray write being caught does not show that the tenant cannot ask; an [authority_pair] is required".into(),
        ),
        ("authority-containment", None, None) => {
            bad.push("authority-containment is declared with neither [fault_pair] nor [authority_pair]".into())
        }
        ("authority-containment", None, Some(_)) => bad.push(
            "authority-containment is declared without [fault_pair]: both pairs are required".into(),
        ),
        _ => {}
    }

    for (name, p) in [("fault_pair", &d.fault_pair), ("authority_pair", &d.authority_pair)] {
        let Some(p) = p else { continue };
        if p.on == R_ESCAPED && p.off == R_CONTAINED {
            bad.push(format!(
                "[{name}] words are SWAPPED: on = {:#010x}, off = {:#010x}; os/gust-verdict has on = R_CONTAINED {R_CONTAINED:#010x}, off = R_ESCAPED {R_ESCAPED:#010x}",
                p.on, p.off
            ));
            continue;
        }
        if p.on != R_CONTAINED {
            bad.push(format!(
                "[{name}] on = {:#010x} is not os/gust-verdict's R_CONTAINED {R_CONTAINED:#010x}",
                p.on
            ));
        }
        if p.off != R_ESCAPED {
            bad.push(format!(
                "[{name}] off = {:#010x} is not os/gust-verdict's R_ESCAPED {R_ESCAPED:#010x}",
                p.off
            ));
        }
        if !EVIDENCE.contains(&p.evidence.as_str()) {
            bad.push(format!(
                "[{name}] evidence \"{}\" is not one of {}",
                p.evidence,
                EVIDENCE.join(", ")
            ));
        }
    }
    bad
}

// ---------------------------------------------------------------- result files

#[derive(Debug, Clone, PartialEq)]
pub struct ArmResult {
    pub arm: String,
    pub verdict: u32,
    pub step: u32,
    pub faulted: bool,
    pub landed: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub port: String,
    pub source: String,
    pub arms: Vec<ArmResult>,
}

fn hex(j: Option<&Json>, what: &str) -> Result<u32, String> {
    let s = j.and_then(Json::str).ok_or(format!("`{what}` missing or not a string"))?;
    let h = s
        .strip_prefix("0x")
        .ok_or(format!("`{what}` = \"{s}\" is not 0x-prefixed"))?;
    u32::from_str_radix(h, 16).map_err(|_| format!("`{what}` = \"{s}\" is not a 32-bit word"))
}

/// Read a result file: `{"schema":1,"port":..,"source":..,"arms":[{"arm","verdict","step","faulted","landed"},..]}`.
pub fn read_result(text: &str) -> Result<RunResult, String> {
    let j = parse_json(text)?;
    match j.get("schema") {
        Some(Json::Num(n)) if *n == 1.0 => {}
        _ => return Err("`schema` is not 1".into()),
    }
    let port = j.get("port").and_then(Json::str).ok_or("`port` missing")?.to_string();
    let source = j.get("source").and_then(Json::str).unwrap_or("unnamed").to_string();
    let Some(Json::Arr(arms)) = j.get("arms") else { return Err("`arms` missing or not an array".into()) };
    let mut out = Vec::new();
    for (i, a) in arms.iter().enumerate() {
        let arm = a.get("arm").and_then(Json::str).ok_or(format!("arms[{i}]: `arm` missing"))?.to_string();
        let faulted = match a.get("faulted") {
            Some(Json::Bool(b)) => *b,
            _ => return Err(format!("arms[{i}] ({arm}): `faulted` missing or not a boolean")),
        };
        out.push(ArmResult {
            verdict: hex(a.get("verdict"), "verdict").map_err(|e| format!("arms[{i}] ({arm}): {e}"))?,
            step: hex(a.get("step"), "step").map_err(|e| format!("arms[{i}] ({arm}): {e}"))?,
            landed: hex(a.get("landed"), "landed").map_err(|e| format!("arms[{i}] ({arm}): {e}"))?,
            faulted,
            arm,
        });
    }
    Ok(RunResult { port, source, arms: out })
}

/// The level a result shows, or why it shows none.
pub fn shown_level(r: &RunResult) -> Result<&'static str, Vec<String>> {
    let mut bad = Vec::new();
    for a in &r.arms {
        let d = decide(a.step, a.faulted, a.landed);
        if a.verdict != d {
            bad.push(format!(
                "arm {}: verdict {:#010x} is not decide(step {:#010x}, faulted {}, landed {:#010x}) = {d:#010x}",
                a.arm, a.verdict, a.step, a.faulted, a.landed
            ));
        }
    }
    let find = |n: &str| r.arms.iter().find(|a| a.arm == n);
    let landed = |a: &ArmResult| a.verdict == R_ESCAPED && a.landed == ESCAPE_VALUE;
    let (Some(on), Some(off)) = (find("on"), find("no-regions")) else {
        bad.push("the result needs both the `on` and the `no-regions` arm".into());
        return Err(bad);
    };
    if r.arms.iter().filter(|a| a.arm == "on" || a.arm == "no-regions").count() != 2 {
        bad.push("an arm appears more than once".into());
    }
    if !landed(off) {
        bad.push(format!(
            "the `no-regions` control did not land (verdict {:#010x}, landed {:#010x}): the pair shows nothing",
            off.verdict, off.landed
        ));
    }
    if let Some(g) = find("grant-hole") {
        if g.verdict == R_CONTAINED {
            bad.push("the planted `grant-hole` arm is CONTAINED: this pair cannot see a hole".into());
        }
    }
    if !bad.is_empty() {
        return Err(bad);
    }
    if on.verdict == R_CONTAINED {
        Ok("fault-containment")
    } else if landed(on) {
        Ok("none")
    } else {
        Err(vec![format!(
            "the `on` arm is neither R_CONTAINED nor escaped-and-landed (verdict {:#010x}, landed {:#010x})",
            on.verdict, on.landed
        )])
    }
}

// ---------------------------------------------------------------- the check

/// `ports`: each port directory's name and its declaration text (None: absent).
/// `results`: (file name, text). Pure, so the self-test drives it directly.
pub fn check(ports: &[(String, Option<String>)], results: &[(String, String)]) -> Verdict {
    let mut lines = Vec::new();
    let mut bad = Vec::new();
    if ports.is_empty() {
        return Verdict::Fail(vec!["FAIL found ZERO port directories: nothing would be checked".into()]);
    }
    let mut decls: BTreeMap<String, Decl> = BTreeMap::new();
    for (port, text) in ports {
        let Some(text) = text else {
            bad.push(format!("FAIL {port}: the port directory has no {FILE}"));
            continue;
        };
        match read_decl(port, text) {
            Err(e) => bad.extend(e.into_iter().map(|x| format!("FAIL {port}: {x}"))),
            Ok(d) => {
                let why = judge_decl(&d);
                if why.is_empty() {
                    let pairs: Vec<String> = [("fault", &d.fault_pair), ("authority", &d.authority_pair)]
                        .iter()
                        .filter_map(|(n, p)| p.as_ref().map(|p| format!("{n} pair `{}` ({})", p.gate, p.evidence)))
                        .collect();
                    lines.push(format!(
                        "ok   {port:<10} {} ({}), timing is device evidence: {}, {}",
                        d.level,
                        d.mode,
                        d.timing_is_device_evidence,
                        if pairs.is_empty() { "no pair".to_string() } else { pairs.join(", ") }
                    ));
                    decls.insert(port.clone(), d);
                } else {
                    bad.extend(why.into_iter().map(|x| format!("FAIL {port}: {x}")));
                }
            }
        }
    }
    for (name, text) in results {
        let r = match read_result(text) {
            Ok(r) => r,
            Err(e) => {
                bad.push(format!("FAIL result {name}: unreadable: {e}"));
                continue;
            }
        };
        let Some(d) = decls.get(&r.port) else {
            bad.push(format!(
                "FAIL result {name}: port `{}` has no valid declaration to hold it to",
                r.port
            ));
            continue;
        };
        match shown_level(&r) {
            Err(e) => bad.extend(e.into_iter().map(|x| format!("FAIL result {name} ({}): {x}", r.port))),
            Ok(shown) if shown != d.level => bad.push(format!(
                "FAIL result {name}: port `{}` declares {} but the result ({}) shows {shown}",
                r.port, d.level, r.source
            )),
            Ok(shown) => lines.push(format!(
                "ok   result {name}: port `{}` declares {} and the result ({}) shows {shown}",
                r.port, d.level, r.source
            )),
        }
    }
    if bad.is_empty() {
        lines.push(format!(
            "{} declaration(s) hold; {} result file(s) agree with them",
            decls.len(),
            results.len()
        ));
        Verdict::Pass(lines)
    } else {
        lines.extend(bad);
        Verdict::Fail(lines)
    }
}

/// Every directory under `dir`, with its declaration if it has one.
fn load_ports(dir: &Path) -> Result<Vec<(String, Option<String>)>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for e in rd {
        let e = e.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        if !e.path().is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let f = e.path().join(FILE);
        let text = if f.exists() {
            Some(std::fs::read_to_string(&f).map_err(|e| format!("cannot read {}: {e}", f.display()))?)
        } else {
            None
        };
        out.push((name, text));
    }
    out.sort();
    Ok(out)
}

fn run_with(repo: &Path, module: Option<&str>, results: &[PathBuf]) -> Verdict {
    let dir = repo.join(module.unwrap_or(PORTS));
    let ports = match load_ports(&dir) {
        Ok(p) => p,
        Err(e) => return Verdict::Refused(e),
    };
    let mut texts = Vec::new();
    for p in results {
        let p = repo.join(p);
        match std::fs::read_to_string(&p) {
            Ok(t) => texts.push((p.file_name().unwrap_or_default().to_string_lossy().into_owned(), t)),
            Err(e) => return Verdict::Refused(format!("cannot read result {}: {e}", p.display())),
        }
    }
    check(&ports, &texts)
}

/// Every port's declaration under `ports/host` (or `module`), for the
/// trusted-base JSON. A port with no declaration, one that does not read, or
/// one this gate would fail is an error: nothing is published for it.
pub fn load_decls(repo: &Path, module: Option<&str>) -> Result<Vec<Decl>, String> {
    let base = module.unwrap_or(PORTS);
    let dir = repo.join(base);
    let mut out = Vec::new();
    for (port, text) in load_ports(&dir)? {
        let Some(text) = text else {
            return Err(format!("{base}/{port} has no {FILE}"));
        };
        let d = read_decl(&port, &text).map_err(|e| format!("{base}/{port}/{FILE}: {}", e.join("; ")))?;
        let bad = judge_decl(&d);
        if !bad.is_empty() {
            return Err(format!("{base}/{port}/{FILE}: {}", bad.join("; ")));
        }
        out.push(d);
    }
    if out.is_empty() {
        return Err(format!("no port declaration under {}", dir.display()));
    }
    Ok(out)
}

pub fn run(repo: &Path, module: Option<&str>) -> Verdict {
    let results = RESULTS.get().cloned().unwrap_or_default();
    run_with(repo, module, &results)
}

// ---------------------------------------------------------------- self-test

/// A result in the shape `hosted two-tenant --result` writes.
fn result_json(port: &str, arms: &[(&str, u32, u32, bool, u32)]) -> String {
    let a: Vec<String> = arms
        .iter()
        .map(|(n, v, s, f, l)| {
            format!("{{\"arm\":\"{n}\",\"verdict\":\"{v:#010x}\",\"step\":\"{s:#010x}\",\"faulted\":{f},\"landed\":\"{l:#010x}\"}}")
        })
        .collect();
    format!("{{\"schema\":1,\"source\":\"self-test\",\"port\":\"{port}\",\"arms\":[{}]}}", a.join(","))
}

/// The committed plants: (fixture directory, the reason it must be red for).
pub const PLANTS: [(&str, &str); 4] = [
    ("authority-fault-pair-only", "authority-containment is declared with only the fault pair"),
    ("hosted-timing-evidence", "declares timing_is_device_evidence = true"),
    ("swapped-words", "words are SWAPPED"),
    ("missing-declaration", "has no platform.toml"),
];

pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    use gust_verdict::{STEP_BENIGN_OK, STEP_ESCAPE_ISSUED};
    let mut lines = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        if !got {
            broken = true;
        }
    };
    let red_for = |v: &Verdict, why: &str| match v {
        Verdict::Fail(l) => l.iter().any(|x| x.starts_with("FAIL") && x.contains(why)),
        _ => false,
    };
    let green = |v: &Verdict| matches!(v, Verdict::Pass(_));

    // The live tree.
    let live = match load_ports(&repo.join(PORTS)) {
        Ok(p) => p,
        Err(e) => return Verdict::Refused(e),
    };
    ck("the live declarations are green", green(&check(&live, &[])));
    ck(
        "the live tree has a posix and a baremetal declaration",
        ["posix", "baremetal"].iter().all(|p| live.iter().any(|(n, t)| n == p && t.is_some())),
    );

    // The committed plants, through the same directory reader the gate uses.
    for (dir, why) in PLANTS {
        let v = run_with(repo, Some(&format!("{FIXTURES}/{dir}")), &[]);
        ck(&format!("plant {dir} is red because `{why}`"), red_for(&v, why));
    }

    // Plants derived from the live posix declaration, so they keep biting as it changes.
    let Some(posix) = live.iter().find(|(n, _)| n == "posix").and_then(|(_, t)| t.clone()) else {
        return Verdict::Fail(vec!["the live posix declaration is missing".into()]);
    };
    let with_posix = |text: String| -> Vec<(String, Option<String>)> {
        live.iter()
            .map(|(n, t)| if n == "posix" { (n.clone(), Some(text.clone())) } else { (n.clone(), t.clone()) })
            .collect()
    };
    // A plant whose pattern matches nothing leaves the live text, which is green,
    // so the `red_for` check on it reports WRONG rather than passing vacuously.
    let swap = |from: &str, to: &str| -> String { posix.replace(from, to) };
    let level = |l: &str| swap("level = \"fault-containment\"", &format!("level = \"{l}\""));
    ck(
        "a level outside the three is red",
        red_for(&check(&with_posix(level("process-containment")), &[]), "is not one of"),
    );
    ck(
        "authority-containment with only the fault pair is red",
        red_for(&check(&with_posix(level("authority-containment")), &[]), "with only the fault pair"),
    );
    let no_pair: String = {
        let mut keep = true;
        posix
            .lines()
            .filter(|l| {
                if l.trim().starts_with('[') {
                    keep = l.trim() != "[fault_pair]";
                }
                keep
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    ck(
        "fault-containment with no fault pair is red",
        red_for(&check(&with_posix(no_pair.clone()), &[]), "no [fault_pair]"),
    );
    ck(
        "none with no pair is green (none needs no pair)",
        green(&check(&with_posix(no_pair.replace("level = \"fault-containment\"", "level = \"none\"")), &[])),
    );
    ck(
        "hosted timing as device evidence is red",
        red_for(
            &check(&with_posix(swap("timing_is_device_evidence = false", "timing_is_device_evidence = true")), &[]),
            "declares timing_is_device_evidence = true",
        ),
    );
    let on = format!("on = \"{R_CONTAINED:#010x}\"");
    let off = format!("off = \"{R_ESCAPED:#010x}\"");
    let swapped = posix
        .replace(&on, "ON_PLACEHOLDER")
        .replace(&off, &format!("off = \"{R_CONTAINED:#010x}\""))
        .replace("ON_PLACEHOLDER", &format!("on = \"{R_ESCAPED:#010x}\""));
    ck("the live posix words are written as the gate expects", posix.contains(&on) && posix.contains(&off));
    ck("swapped words are red", red_for(&check(&with_posix(swapped), &[]), "SWAPPED"));
    ck(
        "an on word one bit off is red",
        red_for(
            &check(&with_posix(swap(&on, &format!("on = \"{:#010x}\"", R_CONTAINED ^ 1))), &[]),
            "is not os/gust-verdict's R_CONTAINED",
        ),
    );
    ck(
        "an unknown key is red, not skipped",
        red_for(&check(&with_posix(format!("{posix}\nauthority = true\n")), &[]), "unknown key"),
    );
    ck(
        "a repeated key is red",
        red_for(&check(&with_posix(posix.replacen("schema = 1", "schema = 1\nschema = 1", 1)), &[]), "repeated"),
    );
    ck(
        "a bare-metal mode on the hosted port is red (it trusts a kernel)",
        red_for(&check(&with_posix(swap("mode = \"library-os\"", "mode = \"os\"")), &[]), "must trust no host kernel"),
    );
    ck("zero port directories is red", red_for(&check(&[], &[]), "ZERO port directories"));

    // Result files.
    let contained = (
        "on",
        R_CONTAINED,
        STEP_ESCAPE_ISSUED,
        true,
        0u32,
    );
    let control = ("no-regions", R_ESCAPED, STEP_ESCAPE_ISSUED, false, ESCAPE_VALUE);
    let hole = ("grant-hole", R_ESCAPED, STEP_ESCAPE_ISSUED, false, ESCAPE_VALUE);
    let good = result_json("posix", &[contained, control, hole]);
    let res = |t: String| vec![("r.json".to_string(), t)];
    ck("a fault-containment result for posix is green", green(&check(&live, &res(good.clone()))));
    let on_escaped = ("on", R_ESCAPED, STEP_ESCAPE_ISSUED, false, ESCAPE_VALUE);
    ck(
        "a result where `on` escaped is red against fault-containment",
        red_for(&check(&live, &res(result_json("posix", &[on_escaped, control]))), "shows none"),
    );
    ck(
        "a result that shows fault-containment is red against a declared none",
        red_for(
            &check(
                &with_posix(no_pair.replace("level = \"fault-containment\"", "level = \"none\"")),
                &res(good.clone()),
            ),
            "declares none but",
        ),
    );
    ck(
        "a fault result is red against a declared authority-containment (with both pairs)",
        {
            let both = format!(
                "{}\n[authority_pair]\ngate = \"x\"\ncommand = \"x\"\n{on}\n{off}\nevidence = \"pending\"\n",
                level("authority-containment")
            );
            red_for(&check(&with_posix(both), &res(good.clone())), "declares authority-containment but")
        },
    );
    ck(
        "a control that did not land is red",
        red_for(
            &check(&live, &res(result_json("posix", &[contained, ("no-regions", R_ESCAPED, STEP_ESCAPE_ISSUED, false, 0)]))),
            "did not land",
        ),
    );
    ck(
        "a verdict word that is not decide's is red",
        red_for(
            &check(&live, &res(result_json("posix", &[("on", R_CONTAINED, STEP_BENIGN_OK, true, 0), control]))),
            "is not decide(",
        ),
    );
    ck(
        "a contained grant-hole is red",
        red_for(
            &check(&live, &res(result_json("posix", &[contained, control, ("grant-hole", R_CONTAINED, STEP_ESCAPE_ISSUED, true, 0)]))),
            "cannot see a hole",
        ),
    );
    ck(
        "a result missing the control arm is red",
        red_for(&check(&live, &res(result_json("posix", &[contained]))), "needs both"),
    );
    ck(
        "a result for an undeclared port is red",
        red_for(&check(&live, &res(result_json("nowhere", &[contained, control]))), "has no valid declaration"),
    );
    ck(
        "an unreadable result is red",
        red_for(&check(&live, &res("{\"schema\":2}".into())), "unreadable"),
    );
    // The committed result fixtures, through the file reader the gate uses.
    let rf = |n: &str| PathBuf::from(format!("{FIXTURES}/results/{n}"));
    ck(
        "the committed good result is green against the live tree",
        green(&run_with(repo, None, &[rf("posix-fault-containment.json")])),
    );
    ck(
        "the committed on-escaped result is red against the live tree",
        red_for(&run_with(repo, None, &[rf("posix-on-escaped.json")]), "shows none"),
    );
    ck(
        "a missing result file is refused, never a pass",
        matches!(run_with(repo, None, &[rf("absent.json")]), Verdict::Refused(_)),
    );
    ck(
        "a missing ports directory is refused, never a pass",
        matches!(run_with(repo, Some(&format!("{FIXTURES}/absent")), &[]), Verdict::Refused(_)),
    );

    if broken {
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_subset() {
        let t = parse_toml("a = \"x # y\" # c\nb = true\nc = 3\nd = [\n  \"p\",\n  \"q\", # z\n]\n[s]\ne = []\n").unwrap();
        let top = &t[""];
        assert_eq!(top[0], ("a".into(), Val::Str("x # y".into())));
        assert_eq!(top[1], ("b".into(), Val::Bool(true)));
        assert_eq!(top[2], ("c".into(), Val::Int(3)));
        assert_eq!(top[3], ("d".into(), Val::List(vec!["p".into(), "q".into()])));
        assert_eq!(t["s"][0], ("e".into(), Val::List(vec![])));
        assert!(parse_toml("a = 1.5\n").is_err());
        assert!(parse_toml("a = 'x'\n").is_err());
        assert!(parse_toml("[a]\n[a]\n").is_err());
        assert!(parse_toml("a = [\"x\"\n").is_err());
    }
}
