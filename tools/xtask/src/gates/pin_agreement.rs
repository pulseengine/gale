//! A tool version hardcoded in a workflow must match what `varve.toml` resolves.
//!
//! Two workflows download their own synth/loom/meld instead of resolving them
//! through varve, so the toolchain pin exists in three places and can drift.
//! `drv-cross-arch.yml` already carries a comment about this, written after it
//! drifted the first time, extended after it drifted the second, and ending:
//!
//!     "the two pins want a gate, not a note."
//!
//! It then drifted a third time — when the pin moved to layer 2026.10.1 — which
//! is the argument for this file. A warning that has failed to prevent the thing
//! it warns about three times is not a control.
//!
//! WHAT THE DRIFT COSTS, measured at the moment this gate was written: four of
//! the five hardcoded versions disagreed with the pin, `gustos-dissolve.yml`'s
//! synth by **21 minor versions** (0.57.0 against 0.78.0) and its meld by 11.
//! Those gates were green. They were green about a toolchain the project does
//! not use — the same shape as a gate that passes because it cannot distinguish,
//! which this repo has found four times in one release. A dissolve gate that
//! runs synth 0.57.0 is not evidence about the artifact gale ships.
//!
//! WHY IT REFUSES RATHER THAN GUESSES: the comparison needs to know what the
//! pinned layer actually ships, and the only authority for that is varve. If
//! varve is absent, or the layer is not in the store, this gate cannot answer
//! and says so (exit 3, never a pass). Hardcoding a second copy of the expected
//! versions here would make this file a fourth place to drift, which is the
//! defect rather than the fix.
//!
//! EVERY SPELLING (gale#586). The first version of this gate matched one
//! spelling, `<TOOL>_VERSION:`, and so could not see `release.yml` installing
//! loom 1.2.0 and synth 0.52.0 through `cargo install --git … --tag` while the
//! layer shipped 1.5.1 and 0.90.0 — nor rivet, wac, wkg and wasmtime, installed
//! off-pin four other ways. A longer pattern list would only move that blind
//! spot. So the scanner works the other way round: it finds every line that
//! both NAMES a tool the pinned layer ships and has the SHAPE of an install (an
//! install verb: `cargo install`, a release URL, `gh release download`, a
//! package manager, `curl`/`wget`, a `tool:` input, …), and every such line
//! must be read into (tool, version) by one of the spellings below. A line that
//! names a pinned tool in an install this file cannot read FAILS: an unknown
//! spelling is a gap in the gate, not a pass. An install with no version at all
//! (`cargo install wkg`, a git branch, a distro package) is off-pin too, since
//! nothing ties it to the layer.
//!
//! The output carries the denominator — installs found, per tool per file, and
//! per spelling — so "0 disagreements" can be told apart from "0 installs seen".

use crate::verdict::Verdict;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

pub const NAME: &str = "pin-agreement";

/// The layer named by `varve.toml`. Read from the file rather than from
/// `varve`'s own resolution, so a stale shim cannot make the gate agree with
/// itself.
fn pinned_layer(repo: &Path) -> Option<String> {
    let t = std::fs::read_to_string(repo.join("varve.toml")).ok()?;
    for l in t.lines() {
        let l = l.trim();
        if let Some(v) = l.strip_prefix("layer") {
            let v = v.trim_start().strip_prefix('=')?.trim();
            return Some(v.trim_matches('"').to_string());
        }
    }
    None
}

/// What that layer ships, as {tool: version}, from varve's own inventory.
fn layer_tools(repo: &Path, layer: &str) -> Option<BTreeMap<String, String>> {
    // varve may be the stale ~/.cargo/bin copy that cannot parse a modern
    // realms file, so prefer its own install location and fall back to PATH.
    let candidates = [
        std::env::var("HOME").map(|h| format!("{h}/.varve/bin/varve")).unwrap_or_default(),
        "varve".to_string(),
    ];
    for exe in candidates.iter().filter(|c| !c.is_empty()) {
        let out = Command::new(exe)
            .args(["inspect", "--layer", layer, "--json"])
            .current_dir(repo)
            .output();
        let Ok(out) = out else { continue };
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut map = BTreeMap::new();
        // Flat scan over the payload objects: {"kind":"tool",...,"name":"synth",
        // ...,"version":"0.78.0"}. A JSON crate for two fields would be the
        // larger change; the shape is stable and `varve docs inspect` documents it.
        for obj in text.split('{') {
            let name = field(obj, "name");
            let version = field(obj, "version");
            let kind = field(obj, "kind");
            if kind == "tool" && !name.is_empty() && !version.is_empty() {
                map.insert(name, version);
            }
        }
        if !map.is_empty() {
            return Some(map);
        }
    }
    None
}

fn field(obj: &str, key: &str) -> String {
    let pat = format!("\"{key}\":");
    let Some(i) = obj.find(&pat) else { return String::new() };
    let rest = obj[i + pat.len()..].trim_start();
    if !rest.starts_with('"') {
        return String::new();
    }
    rest[1..].split('"').next().unwrap_or("").to_string()
}

/// A line may hold a version that disagrees with the pin if the line above it
/// says why, as `# pin-agreement: pinned-older <reason>`; an install with no
/// version at all needs `# pin-agreement: unpinned <reason>`. That is an
/// exception, not drift: an exception is written down, carries a reason, and
/// shows up in the gate's own output every run. Silence is what this gate
/// exists to end — not disagreement, which is sometimes the only correct state
/// while an upstream incompatibility is open.
///
/// The marker is REQUIRED to carry text: a marker with no reason fails, because
/// an exception nobody justified is drift with a comment. A spelling the gate
/// cannot read is never exemptable — teach the scanner instead.
const EXEMPT: &str = "# pin-agreement: pinned-older";
const EXEMPT_UNPINNED: &str = "# pin-agreement: unpinned";

/// The version an install asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ver {
    /// A literal, leading `v` removed.
    Literal(String),
    /// A reference to `$<TOOL>_VERSION`, resolved against the same workflow's env.
    Env(String),
    /// No version the gate can tie to the layer, and why.
    Missing(String),
}

#[derive(Clone, Debug)]
struct Install {
    file: String,
    line: usize,
    tool: String,
    spelling: &'static str,
    ver: Ver,
}

#[derive(Default, Debug)]
struct Scan {
    installs: Vec<Install>,
    /// (file, line, what is wrong): a pinned tool in an install shape the
    /// scanner cannot read. Always a failure.
    unreadable: Vec<(String, usize, String)>,
    /// (file, line, name, version): installs of tools the layer does not ship.
    /// Reported, not judged — there is no pin to compare them with.
    unpinned_tools: Vec<(String, usize, String, String)>,
    /// (file, line, function): an install whose package is a variable inside a
    /// shell function, read at that function's call sites instead.
    indirect: Vec<(String, usize, String)>,
}

/// Substrings that make a line an install. Recognising a verb without a
/// parser for it is deliberate: such a line naming a pinned tool is reported as
/// unreadable rather than silently skipped.
const VERBS: &[&str] = &[
    "cargo install",
    "cargo binstall",
    "gh release download",
    "/releases/download/",
    "/releases/latest/download/",
    "apt-get install",
    "apt install",
    "brew install",
    "npm i ",
    "npm install",
    "go install",
    "pip install",
    "pip3 install",
    "curl ",
    "wget ",
];

/// A name as written in a workflow → the tool the layer ships, if any.
/// Crate names (`synth-cli`, `wac-cli`) and the distro package `binaryen`
/// install a layer tool under another name.
fn canonical(name: &str, pins: &BTreeSet<String>) -> Option<String> {
    let n = if name == "binaryen" { "wasm-opt" } else { name };
    if pins.contains(n) {
        return Some(n.to_string());
    }
    let base = n.strip_suffix("-cli")?;
    pins.contains(base).then(|| base.to_string())
}

/// `SYNTH_VERSION` → `synth`, `WASM_TOOLS_VERSION` → `wasm-tools`.
fn tool_of_var(var: &str, pins: &BTreeSet<String>) -> Option<String> {
    let p = var.strip_suffix("_VERSION")?;
    if p.is_empty() || !p.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        return None;
    }
    canonical(&p.to_ascii_lowercase().replace('_', "-"), pins)
}

/// Every pinned tool a line names, as a whole word, also when a version or a
/// variable is glued on (`synth-0.80.0.tar.gz`, `rivet-v${V}`, `wasm-tools-$V`).
fn mentions(s: &str, pins: &BTreeSet<String>) -> BTreeSet<String> {
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .filter_map(|t| {
            let t = t.strip_suffix("-version").unwrap_or(t);
            canonical(t, pins).or_else(|| canonical(name_part(t), pins))
        })
        .collect()
}

/// `synth-0` → `synth`, `wasmtime-v42` → `wasmtime`, `rivet-v` → `rivet`.
fn name_part(t: &str) -> &str {
    let b = t.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'-' {
            let rest = &t[i + 1..];
            let r = rest.strip_prefix('v').unwrap_or(rest);
            if r.is_empty() || r.starts_with(|c: char| c.is_ascii_digit()) {
                return &t[..i];
            }
        }
    }
    t.trim_end_matches('-')
}

/// Whether `s` contains the install verb `v` starting at a word boundary
/// (`cargo install` must not also read as `go install`).
fn has_verb(s: &str, v: &str) -> bool {
    let wordy = v.starts_with(|c: char| c.is_ascii_alphanumeric());
    s.match_indices(v).any(|(i, _)| {
        !wordy || i == 0 || !s[..i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// A version as written → `Ver`. `$X_VERSION` / `${X_VERSION}` is a reference;
/// any other shell variable is not something this gate can tie to the pin.
fn version_of(raw: &str) -> Ver {
    let r = raw.trim_matches(|c| c == '"' || c == '\'');
    if r.contains('$') {
        if let Some(i) = r.find("_VERSION") {
            let head = &r[..i];
            let start = head
                .rfind(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .map(|j| j + 1)
                .unwrap_or(0);
            let var = format!("{}_VERSION", &head[start..]);
            if start < i {
                return Ver::Env(var);
            }
        }
        return Ver::Missing(format!("version `{r}` is a shell value, not a literal or a $<TOOL>_VERSION"));
    }
    let r = r.trim_start_matches(['=', '^', '~']);
    let r = r.strip_prefix('v').unwrap_or(r);
    if r.is_empty() {
        Ver::Missing("empty version".into())
    } else {
        Ver::Literal(r.to_string())
    }
}

/// Shell words up to the first command separator, quotes removed.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in s.split_whitespace() {
        if matches!(w, ";" | "&&" | "||" | "|" | ">" | ">>" | "2>&1") || w.starts_with('>') || w.starts_with("2>") {
            break;
        }
        let end = w.ends_with(';');
        let w = w.trim_end_matches(';').trim_matches(|c| c == '"' || c == '\'');
        out.push(w.to_string());
        if end {
            break;
        }
    }
    out
}

/// `cargo install` / `cargo binstall`: positional crates, `crate@ver`,
/// `--version`, and `--git … --tag/--branch/--rev`.
fn parse_cargo(rest: &str) -> Vec<(String, Ver)> {
    const VALUED: &[&str] = &[
        "--version", "--vers", "--git", "--tag", "--branch", "--rev", "--root", "--path", "--target",
        "--features", "-F", "--index", "--registry", "-j", "--jobs", "--profile", "--config", "--bin",
        "--example", "--target-dir", "--color", "-Z",
    ];
    let w = words(rest);
    let mut opts: BTreeMap<String, String> = BTreeMap::new();
    let mut crates = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let a = &w[i];
        if let Some((k, v)) = a.split_once('=').filter(|_| a.starts_with("--")) {
            opts.insert(k.to_string(), v.to_string());
        } else if VALUED.contains(&a.as_str()) {
            opts.insert(a.clone(), w.get(i + 1).cloned().unwrap_or_default());
            i += 1;
        } else if !a.starts_with('-') {
            crates.push(a.clone());
        }
        i += 1;
    }
    let ver_opt = opts.get("--version").or(opts.get("--vers"));
    crates
        .into_iter()
        .map(|c| {
            if let Some((n, v)) = c.split_once('@') {
                return (n.to_string(), version_of(v));
            }
            let ver = if let Some(v) = ver_opt {
                version_of(v)
            } else if let Some(t) = opts.get("--tag") {
                version_of(t)
            } else if let Some(b) = opts.get("--branch") {
                Ver::Missing(format!("git branch `{b}`"))
            } else if let Some(r) = opts.get("--rev") {
                Ver::Missing(format!("git rev `{r}`"))
            } else if opts.contains_key("--git") {
                Ver::Missing("git default branch".into())
            } else {
                Ver::Missing("no version".into())
            };
            (c, ver)
        })
        .collect()
}

/// `gh release download <tag> --repo <org>/<name>`. Without `--repo` it is the
/// workflow's own repository, which is not a pinned tool.
fn parse_gh(rest: &str) -> Vec<(String, Ver)> {
    const VALUED: &[&str] = &["--repo", "-R", "--pattern", "-p", "--dir", "-D", "--output", "-O", "--archive", "-A"];
    let w = words(rest);
    let (mut tag, mut repo) = (None, None);
    let mut i = 0;
    while i < w.len() {
        let a = &w[i];
        if VALUED.contains(&a.as_str()) {
            if a == "--repo" || a == "-R" {
                repo = w.get(i + 1).cloned();
            }
            i += 1;
        } else if !a.starts_with('-') && tag.is_none() {
            tag = Some(a.clone());
        }
        i += 1;
    }
    let Some(repo) = repo else { return vec![] };
    let name = repo.rsplit('/').next().unwrap_or("").to_string();
    let ver = tag.map(|t| version_of(&t)).unwrap_or_else(|| Ver::Missing("no tag: latest release".into()));
    vec![(name, ver)]
}

/// Every `…/<repo>/releases/download/<tag>/…` and `…/releases/latest/download/…`.
fn parse_urls(s: &str) -> Vec<(String, Ver)> {
    let mut out = Vec::new();
    for (pat, latest) in [("/releases/download/", false), ("/releases/latest/download/", true)] {
        let mut from = 0;
        while let Some(off) = s[from..].find(pat) {
            let i = from + off;
            let repo = s[..i].rsplit('/').next().unwrap_or("").to_string();
            let after = &s[i + pat.len()..];
            let ver = if latest {
                Ver::Missing("`latest` release URL".into())
            } else {
                let tag: String = after.chars().take_while(|c| !matches!(c, '/' | '"' | '\'' | ' ')).collect();
                version_of(&tag)
            };
            out.push((repo, ver));
            from = i + pat.len();
        }
    }
    out
}

/// `tool: a@1.2.3, b` (the install-action input).
fn parse_tool_input(v: &str) -> Vec<(String, Ver)> {
    v.split(',')
        .map(|t| t.trim().trim_matches(|c| c == '"' || c == '\''))
        .filter(|t| !t.is_empty())
        .map(|t| match t.split_once('@') {
            Some((n, v)) => (n.to_string(), version_of(v)),
            None => (t.to_string(), Ver::Missing("no version".into())),
        })
        .collect()
}

/// apt/brew/npm/go/pip: positional packages; `pkg=ver`, `pkg@ver`, `pkg==ver`,
/// `path/to/pkg@ver`.
fn parse_pkg(rest: &str) -> Vec<(String, Ver)> {
    words(rest)
        .into_iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| {
            let (n, v) = if let Some((n, v)) = a.split_once("==") {
                (n.to_string(), Some(v.to_string()))
            } else if let Some((n, v)) = a.rsplit_once('@').filter(|(n, _)| !n.is_empty()) {
                (n.to_string(), Some(v.to_string()))
            } else if let Some((n, v)) = a.split_once('=') {
                (n.to_string(), Some(v.to_string()))
            } else {
                (a.clone(), None)
            };
            let n = n.rsplit('/').next().unwrap_or("").to_string();
            (n, v.map(|v| version_of(&v)).unwrap_or_else(|| Ver::Missing("package manager, no version".into())))
        })
        .collect()
}

/// Comment-stripped, backslash-joined lines: (first line number, text).
fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cur: Option<(usize, String)> = None;
    for (n, raw) in text.lines().enumerate() {
        let t = raw.trim();
        let t = if t.starts_with('#') { "" } else { t.split(" #").next().unwrap_or("") };
        let (body, cont) = match t.strip_suffix('\\') {
            Some(b) => (b.trim_end(), true),
            None => (t, false),
        };
        match cur.as_mut() {
            Some((_, s)) => {
                s.push(' ');
                s.push_str(body);
            }
            None => cur = Some((n + 1, body.to_string())),
        }
        if !cont {
            out.push(cur.take().unwrap());
        }
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out
}

/// `name() {` → `name`.
fn fn_def(s: &str) -> Option<String> {
    let (name, rest) = s.split_once("()")?;
    let name = name.trim();
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (ok && rest.trim() == "{").then(|| name.to_string())
}

fn scan_file(file: &str, text: &str, pins: &BTreeSet<String>, sc: &mut Scan) {
    let lines = logical_lines(text);
    // Shell functions whose body installs something: their call sites are installs.
    let mut installing_fns: BTreeSet<String> = BTreeSet::new();
    {
        let mut cur: Option<String> = None;
        for (_, s) in &lines {
            if let Some(f) = fn_def(s) {
                cur = Some(f);
            } else if s == "}" {
                cur = None;
            } else if let Some(f) = &cur {
                if VERBS.iter().any(|v| has_verb(s, v)) {
                    installing_fns.insert(f.clone());
                }
            }
        }
    }
    let mut called: BTreeSet<String> = BTreeSet::new();
    let mut indirect_here: Vec<(usize, String)> = Vec::new();
    let mut in_fn: Option<String> = None;
    let mut last_uses = String::new();
    let push = |sc: &mut Scan, line: usize, tool: String, spelling: &'static str, ver: Ver| {
        sc.installs.push(Install { file: file.to_string(), line, tool, spelling, ver });
    };

    for (n, s) in &lines {
        let n = *n;
        if s.is_empty() {
            continue;
        }
        if let Some(f) = fn_def(s) {
            in_fn = Some(f);
            continue;
        }
        if s == "}" {
            in_fn = None;
            continue;
        }
        if let Some(u) = s.trim_start_matches("- ").strip_prefix("uses:") {
            last_uses = u.trim().to_string();
        }

        // Spelling 1: `<TOOL>_VERSION: x` (workflow, job or step env).
        if let Some((k, v)) = s.split_once(':') {
            let k = k.trim().trim_start_matches("- ");
            if let Some(tool) = tool_of_var(k, pins) {
                let v = v.trim();
                if !v.contains("${{") {
                    push(sc, n, tool, "env <TOOL>_VERSION", version_of(v));
                }
                continue;
            }
            // Spelling 2: an action input `<tool>-version: x`.
            if let Some(tool) = k.strip_suffix("-version").and_then(|p| canonical(p, pins)) {
                push(sc, n, tool, "action input <tool>-version", version_of(v.trim()));
                continue;
            }
        }

        // `tool:` is the install action's input; other actions use the same key for
        // other things (a benchmark action's `tool: cargo`). Under another action it
        // is still judged if it names a pinned tool, so the scoping cannot hide one.
        let is_tool_input = s.starts_with("tool:")
            && (last_uses.contains("install-action") || !mentions(s, pins).is_empty());
        let verbs: Vec<&str> = VERBS.iter().copied().filter(|v| has_verb(s, v)).collect();
        let first = s.split_whitespace().next().unwrap_or("");

        // Spelling 3: a call of a shell function that installs, `fetch synth "$SYNTH_VERSION"`.
        if verbs.is_empty() && !is_tool_input {
            if installing_fns.contains(first) {
                let args = words(s);
                let tool = args.iter().skip(1).find_map(|a| canonical(a, pins));
                let ver = args.iter().skip(1).find(|a| {
                    a.contains("_VERSION") || a.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit())
                });
                match (tool, ver) {
                    (Some(t), Some(v)) => {
                        called.insert(first.to_string());
                        push(sc, n, t, "call of an installing shell function", version_of(v));
                    }
                    (Some(t), None) => sc.unreadable.push((
                        file.into(),
                        n,
                        format!("`{first}` installs {t} with no version argument the gate can read"),
                    )),
                    (None, _) => {}
                }
            }
            continue;
        }

        // An install-shaped line: every pinned tool it names must be read.
        let named = mentions(s, pins);
        let mut read: Vec<(String, Ver, &'static str)> = Vec::new();
        if is_tool_input {
            for (t, v) in parse_tool_input(&s["tool:".len()..]) {
                read.push((t, v, "install-action tool: x@v"));
            }
        }
        for v in &verbs {
            let after = |pat: &str| s.split_once(pat).map(|(_, r)| r.to_string()).unwrap_or_default();
            let got: Vec<(String, Ver, &'static str)> = match *v {
                "cargo install" => parse_cargo(&after(v))
                    .into_iter()
                    .map(|(t, ver)| {
                        let sp = if s.contains("--git") { "cargo install --git" } else { "cargo install" };
                        (t, ver, sp)
                    })
                    .collect(),
                "cargo binstall" => parse_cargo(&after(v)).into_iter().map(|(t, ver)| (t, ver, "cargo binstall")).collect(),
                "gh release download" => parse_gh(&after(v)).into_iter().map(|(t, ver)| (t, ver, "gh release download")).collect(),
                "/releases/download/" | "/releases/latest/download/" => {
                    // Both patterns are read by one parser; read once.
                    if read.iter().any(|r| r.2 == "release-asset URL") {
                        vec![]
                    } else {
                        parse_urls(s).into_iter().map(|(t, ver)| (t, ver, "release-asset URL")).collect()
                    }
                }
                "apt-get install" | "apt install" | "brew install" | "npm i " | "npm install" | "go install"
                | "pip install" | "pip3 install" => {
                    parse_pkg(&after(v)).into_iter().map(|(t, ver)| (t, ver, "package manager")).collect()
                }
                _ => vec![], // curl/wget: a verb without a parser of its own; URLs are read above.
            };
            read.extend(got);
        }
        // `gh release download` whose repo is a variable reads as a name with `$`.
        let mut seen = BTreeSet::new();
        let mut opaque = false;
        for (name, ver, sp) in read {
            if let Some(t) = canonical(&name, pins) {
                seen.insert(t.clone());
                push(sc, n, t, sp, ver);
            } else if name.contains('$') || name.is_empty() {
                opaque = true;
            } else if sp != "package manager" {
                let vd = match &ver {
                    Ver::Literal(x) => x.clone(),
                    Ver::Env(x) => format!("${x}"),
                    Ver::Missing(w) => w.clone(),
                };
                sc.unpinned_tools.push((file.into(), n, name, vd));
            }
        }
        for t in named.difference(&seen) {
            sc.unreadable.push((
                file.into(),
                n,
                format!("names {t} in an install the gate cannot read: `{}`", clip(s)),
            ));
        }
        if opaque && seen.is_empty() && named.is_empty() {
            match &in_fn {
                Some(f) => indirect_here.push((n, f.clone())),
                None => sc.unreadable.push((
                    file.into(),
                    n,
                    format!("installs a package named by a shell variable, so the gate cannot tell which: `{}`", clip(s)),
                )),
            }
        }
    }
    for (n, f) in indirect_here {
        if called.contains(&f) {
            sc.indirect.push((file.into(), n, f));
        } else {
            sc.unreadable.push((
                file.into(),
                n,
                format!("installs inside `{f}()`, which has no call site naming a pinned tool and a version"),
            ));
        }
    }
}

fn clip(s: &str) -> String {
    if s.len() > 110 {
        format!("{}…", &s[..s.char_indices().nth(110).map(|(i, _)| i).unwrap_or(s.len())])
    } else {
        s.to_string()
    }
}

fn scan(files: &[(String, String)], pins: &BTreeSet<String>) -> Scan {
    let mut sc = Scan::default();
    for (f, t) in files {
        scan_file(f, t, pins, &mut sc);
    }
    sc
}

/// The marker on the raw line above `line`, if any: (marker, reason).
fn marker_above(text: &str, line: usize) -> Option<(&'static str, String)> {
    if line < 2 {
        return None;
    }
    let prev = text.lines().nth(line - 2)?.trim();
    for m in [EXEMPT, EXEMPT_UNPINNED] {
        if let Some(r) = prev.strip_prefix(m) {
            return Some((m, r.trim().to_string()));
        }
    }
    None
}

/// Compare a scan with the layer. Returns (failures, report lines).
fn judge(
    sc: &Scan,
    files: &[(String, String)],
    tools: &BTreeMap<String, String>,
    layer: &str,
) -> (Vec<String>, Vec<String>) {
    let text_of = |f: &str| files.iter().find(|(n, _)| n == f).map(|(_, t)| t.as_str()).unwrap_or("");
    let mut fail = Vec::new();
    let mut lines = Vec::new();
    for (f, l, why) in &sc.unreadable {
        fail.push(format!("{f}:{l} UNREADABLE: {why}"));
    }
    for i in &sc.installs {
        let want = tools.get(&i.tool).cloned().unwrap_or_default();
        let at = format!("{}:{} {} via {}", i.file, i.line, i.tool, i.spelling);
        let marker = marker_above(text_of(&i.file), i.line);
        match &i.ver {
            Ver::Literal(v) if *v == want => lines.push(format!("  ok     {at}: {v}")),
            Ver::Literal(v) => match marker {
                Some((EXEMPT, r)) if !r.is_empty() => {
                    lines.push(format!("  EXEMPT {at}: {v} (layer ships {want}) — {r}"))
                }
                Some((m, r)) if r.is_empty() => fail.push(format!(
                    "{at}: found {v}, pin {want}, and `{m}` carries NO REASON — drift with a comment"
                )),
                _ => fail.push(format!("{at}: found {v}, pin {want} (layer {layer})")),
            },
            Ver::Env(var) => {
                let defs: Vec<&Install> = sc
                    .installs
                    .iter()
                    .filter(|d| d.file == i.file && d.spelling == "env <TOOL>_VERSION" && format!("{}_VERSION", d.tool.to_ascii_uppercase().replace('-', "_")) == *var)
                    .collect();
                if defs.is_empty() {
                    fail.push(format!("{at}: found ${var}, which {} does not define (pin {want})", i.file));
                } else if defs[0].tool != i.tool {
                    fail.push(format!("{at}: found ${var}, which is {}'s pin, not {}'s (pin {want})", defs[0].tool, i.tool));
                } else {
                    lines.push(format!("  ok     {at}: ${var} (judged at its definition)"));
                }
            }
            Ver::Missing(why) => match marker {
                Some((EXEMPT_UNPINNED, r)) if !r.is_empty() => {
                    lines.push(format!("  EXEMPT {at}: {why} (layer ships {want}) — {r}"))
                }
                Some((m, r)) if r.is_empty() => fail.push(format!(
                    "{at}: found {why}, pin {want}, and `{m}` carries NO REASON — drift with a comment"
                )),
                _ => fail.push(format!("{at}: found {why}, pin {want} (layer {layer})")),
            },
        }
    }
    for (f, l, func) in &sc.indirect {
        lines.push(format!("  via    {f}:{l} install inside `{func}()`, read at its call sites"));
    }

    // The denominator.
    let mut per: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut by_spelling: BTreeMap<&str, usize> = BTreeMap::new();
    for i in &sc.installs {
        *per.entry((i.file.clone(), i.tool.clone())).or_default() += 1;
        *by_spelling.entry(i.spelling).or_default() += 1;
    }
    lines.push(format!(
        "denominator: {} install(s) of pinned tools, {} unreadable, {} indirect",
        sc.installs.len(),
        sc.unreadable.len(),
        sc.indirect.len()
    ));
    for ((f, t), c) in &per {
        lines.push(format!("  {f}: {t} ×{c}"));
    }
    lines.push("by spelling:".into());
    for (s, c) in &by_spelling {
        lines.push(format!("  {s}: {c}"));
    }
    if !sc.unpinned_tools.is_empty() {
        lines.push("installs of tools the layer does not ship (no pin to compare; reported only):".into());
        for (f, l, n, v) in &sc.unpinned_tools {
            lines.push(format!("  {f}:{l} {n} {v}"));
        }
    }
    (fail, lines)
}

fn workflow_files(repo: &Path) -> Vec<(String, String)> {
    let dir = repo.join(".github/workflows");
    let Ok(rd) = std::fs::read_dir(&dir) else { return vec![] };
    let mut files: Vec<_> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    files.sort();
    files
        .into_iter()
        .filter(|f| f.extension().map(|e| e == "yml" || e == "yaml").unwrap_or(false))
        .filter_map(|f| {
            let t = std::fs::read_to_string(&f).ok()?;
            Some((f.file_name()?.to_string_lossy().to_string(), t))
        })
        .collect()
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    let Some(layer) = pinned_layer(repo) else {
        return Verdict::Refused("no `layer = ` in varve.toml — the gate has no pin to compare against".into());
    };
    let Some(tools) = layer_tools(repo, &layer) else {
        return Verdict::Refused(format!(
            "cannot read what layer {layer} ships (`varve inspect --layer {layer} --json`). \
             The pinned layer is the only authority for this comparison, and hardcoding a \
             second copy of the expected versions here would make this gate a further place \
             to drift."
        ));
    };
    let files = workflow_files(repo);
    if files.is_empty() {
        return Verdict::Refused("no workflow files under .github/workflows — nothing to scan is not a pass".into());
    }
    let pins: BTreeSet<String> = tools.keys().cloned().collect();
    let sc = scan(&files, &pins);

    // Vacuity guard: no install at all is the GOAL (everything resolves through
    // varve), but it is indistinguishable from a broken scanner. Say which it is.
    if sc.installs.is_empty() && sc.unreadable.is_empty() {
        return Verdict::Pass(vec![
            format!("layer {layer}: {} workflow(s) scanned, no install of a pinned tool.", files.len()),
            "That is the end state this gate exists to reach — every tool resolved".into(),
            "through varve. If an install was expected here, the scanner is broken.".into(),
        ]);
    }

    let (fail, lines) = judge(&sc, &files, &tools, &layer);
    let mut head = vec![format!("varve.toml pins layer {layer}; {} workflow(s) scanned", files.len())];
    if !fail.is_empty() {
        let mut out = vec![format!("FAIL: {} install(s) of a pinned tool disagree with the pin or cannot be read:", fail.len())];
        out.extend(fail.into_iter().map(|f| format!("  {f}")));
        out.push("".into());
        out.push("A workflow that installs its own toolchain is not testing the one gale".into());
        out.push("ships. Either move the value with the layer, or resolve the tool".into());
        out.push("through varve so there is one pin instead of several.".into());
        out.extend(head);
        out.extend(lines);
        return Verdict::Fail(out);
    }
    let exempt = lines.iter().filter(|l| l.trim_start().starts_with("EXEMPT")).count();
    head.extend(lines);
    head.push(format!(
        "{} install(s): {} agree with the pin, {exempt} exempt with a recorded reason.",
        sc.installs.len(),
        sc.installs.len() - exempt
    ));
    if exempt > 0 {
        head.push("An exempt line is NOT agreement — it is a disagreement someone justified,".into());
        head.push("and it should stop being exempt when the reason stops holding.".into());
    }
    Verdict::Pass(head)
}

/// Controls for the ways this gate could be wrong rather than right. The heart
/// is a set of planted workflows: each install spelling off-pin must FAIL naming
/// file:line, tool, found and pin; an install the scanner cannot read must FAIL;
/// the same spellings on-pin must pass. None of it needs varve: the pins here
/// are fixed test data, not a copy of the layer.
pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let mut lines = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut broken = false;
    let mut ck = |what: &str, got: bool| {
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
        if !got {
            broken = true;
        }
    };

    let pins: BTreeMap<String, String> = [
        ("synth", "0.90.0"),
        ("loom", "1.5.1"),
        ("meld", "0.67.0"),
        ("rivet", "0.41.1"),
        ("wac", "0.12.0"),
        ("wkg", "0.16.1"),
        ("wasmtime", "50.0.1"),
        ("wasm-tools", "1.263.0"),
        ("wasm-opt", "133"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let keys: BTreeSet<String> = pins.keys().cloned().collect();
    let judge_text = |text: &str| -> (Vec<String>, Vec<String>, usize) {
        let files = vec![("planted.yml".to_string(), text.to_string())];
        let sc = scan(&files, &keys);
        let n = sc.installs.len();
        let (f, l) = judge(&sc, &files, &pins, "TEST");
        (f, l, n)
    };

    // (what, planted text, needles every failure line must carry)
    let off_pin: &[(&str, &str, &[&str])] = &[
        ("env <TOOL>_VERSION", "env:\n  SYNTH_VERSION: \"0.52.0\"\n", &["planted.yml:2", "synth", "0.52.0", "0.90.0"]),
        ("cargo install --git --tag", "run: |\n  cargo install loom-cli --git https://github.com/pulseengine/loom --tag v1.2.0 --locked\n", &["planted.yml:2", "loom", "1.2.0", "1.5.1"]),
        ("cargo install --version", "run: cargo install wac-cli --version 0.10.1 --locked\n", &["planted.yml:1", "wac", "0.10.1", "0.12.0"]),
        ("cargo install crate@ver", "a: 1\nrun: cargo install wkg@0.10.0\n", &["planted.yml:2", "wkg", "0.10.0", "0.16.1"]),
        ("cargo install, no version", "run: |\n  cargo install wkg --locked\n", &["planted.yml:2", "wkg", "no version", "0.16.1"]),
        ("cargo binstall", "run: cargo binstall -y wasm-tools@1.200.0\n", &["planted.yml:1", "wasm-tools", "1.200.0", "1.263.0"]),
        ("cargo --git --branch over continued lines", "run: |\n  cargo install --git https://github.com/pulseengine/synth.git \\\n    --branch fix/x \\\n    synth-cli\n", &["planted.yml:2", "synth", "git branch", "0.90.0"]),
        ("gh release download", "run: |\n  gh release download v0.35.0 --repo pulseengine/rivet -p '*linux*'\n", &["planted.yml:2", "rivet", "0.35.0", "0.41.1"]),
        ("release-asset URL", "run: |\n  curl -sSfL -o x \\\n    \"https://github.com/bytecodealliance/wasmtime/releases/download/v42.0.1/w.tar.xz\"\n", &["planted.yml:2", "wasmtime", "42.0.1", "50.0.1"]),
        ("latest release-asset URL", "run: curl -L https://github.com/pulseengine/meld/releases/latest/download/m.tgz\n", &["planted.yml:1", "meld", "latest", "0.67.0"]),
        ("install-action tool:", "- uses: taiki-e/install-action@v2\n  with:\n    tool: cargo-deny@0.20.2, wasm-tools@1.0.0\n", &["planted.yml:3", "wasm-tools", "1.0.0", "1.263.0"]),
        ("action input <tool>-version", "with:\n  rivet-version: v0.28.0\n", &["planted.yml:2", "rivet", "0.28.0", "0.41.1"]),
        ("apt package", "run: apt-get update && apt-get install -y binaryen\n", &["planted.yml:1", "wasm-opt", "no version", "133"]),
        ("npm", "run: npm i -g synth@0.1.0\n", &["planted.yml:1", "synth", "0.1.0", "0.90.0"]),
        ("go install", "run: go install example.com/x/loom@v1.0.0\n", &["planted.yml:1", "loom", "1.0.0", "1.5.1"]),
        ("call of an installing shell function", "run: |\n  fetch() {\n    gh release download \"v${ver}\" --repo \"pulseengine/${repo}\"\n  }\n  fetch synth \"0.80.0\" synth\n", &["planted.yml:5", "synth", "0.80.0", "0.90.0"]),
        ("$X_VERSION the workflow does not define", "run: cargo install wasm-tools --version \"$WASM_TOOLS_VERSION\"\n", &["planted.yml:1", "wasm-tools", "WASM_TOOLS_VERSION", "does not define"]),
        ("$X_VERSION of another tool", "env:\n  WASM_TOOLS_VERSION: \"1.263.0\"\nrun: cargo install synth-cli --version \"$WASM_TOOLS_VERSION\"\n", &["planted.yml:3", "synth", "not synth's"]),
        ("pinned-older marker with no reason", "env:\n  # pin-agreement: pinned-older\n  LOOM_VERSION: \"1.2.0\"\n", &["planted.yml:3", "loom", "NO REASON"]),
    ];
    for (what, text, needles) in off_pin {
        let (f, _, _) = judge_text(text);
        let hit = f.len() == 1 && needles.iter().all(|nd| f[0].contains(nd));
        ck(&format!("off-pin {what} FAILS naming file:line, tool, found, pin"), hit);
        if !hit {
            notes.push(format!("    {what}: got {f:?}"));
        }
    }

    // An install the gate cannot read must FAIL, not be skipped.
    let unreadable: &[(&str, &str, &[&str])] = &[
        ("a pinned tool in an install with no parser (wget)", "run: wget https://example.com/synth-0.80.0.tar.gz\n", &["planted.yml:1", "UNREADABLE", "synth"]),
        ("a package named by a variable, outside a function", "run: gh release download \"$TAG\" --repo \"$REPO\"\n", &["planted.yml:1", "UNREADABLE", "shell variable"]),
        ("an installing function nobody calls with a tool", "run: |\n  get() {\n    gh release download \"v${v}\" --repo \"o/${r}\"\n  }\n", &["planted.yml:3", "UNREADABLE", "get()"]),
        ("a function call with a tool and no version", "run: |\n  get() {\n    gh release download \"v${v}\" --repo \"o/${r}\"\n  }\n  get synth\n", &["planted.yml:5", "UNREADABLE", "synth"]),
    ];
    for (what, text, needles) in unreadable {
        let (f, _, _) = judge_text(text);
        let hit = !f.is_empty() && f.iter().any(|l| needles.iter().all(|nd| l.contains(nd)));
        ck(&format!("unreadable: {what} FAILS"), hit);
        if !hit {
            notes.push(format!("    {what}: got {f:?}"));
        }
    }

    // Exceptions: honoured with a reason, of the right kind only.
    let (f, l, _) = judge_text("run: |\n  # pin-agreement: pinned-older upstream regression\n  cargo install loom-cli --git https://github.com/pulseengine/loom --tag v1.2.0\n");
    ck("pinned-older with a reason is EXEMPT, and says so", f.is_empty() && l.iter().any(|x| x.contains("EXEMPT") && x.contains("upstream regression")));
    let (f, l, _) = judge_text("run: |\n  # pin-agreement: unpinned experiment branch only\n  apt-get install -y binaryen\n");
    ck("unpinned with a reason is EXEMPT for a versionless install", f.is_empty() && l.iter().any(|x| x.contains("EXEMPT")));
    let (f, _, _) = judge_text("run: |\n  # pin-agreement: unpinned some reason\n  cargo install wac-cli --version 0.10.1\n");
    ck("unpinned does NOT exempt a wrong literal version", f.len() == 1);

    // Controls: every spelling on-pin passes, and is counted (the denominator).
    let on_pin = "env:\n  SYNTH_VERSION: \"0.90.0\"\n  WASM_TOOLS_VERSION: '1.263.0'\n  LOOM_VERSION: \"1.5.1\"\nsteps:\n  - uses: taiki-e/install-action@v2\n    with:\n      tool: wasm-tools@1.263.0\n  - uses: some/bench-action@v1\n    with:\n      tool: cargo\n  - with:\n      rivet-version: v0.41.1\n  - run: |\n      # cargo install synth-cli --version 0.1.0   (a comment is not an install)\n      cargo install loom-cli --git https://github.com/pulseengine/loom --tag v1.5.1 --locked\n      cargo install wac-cli --version 0.12.0 --locked\n      cargo install wkg@0.16.1\n      cargo binstall wasm-tools --version \"$WASM_TOOLS_VERSION\"\n      gh release download v0.41.1 --repo pulseengine/rivet\n      curl -o x \"https://github.com/bytecodealliance/wasmtime/releases/download/v50.0.1/w.tar.xz\"\n      curl -o y \"https://github.com/pulseengine/rivet/releases/download/v${RIVET_VERSION}/r.tgz\"\n      fetch() {\n        gh release download \"v${ver}\" --repo \"pulseengine/${repo}\"\n      }\n      fetch synth \"$SYNTH_VERSION\" synth\n      cargo install --locked cargo-cyclonedx\nenv2:\n  RIVET_VERSION: \"0.41.1\"\n";
    let (f, l, n) = judge_text(on_pin);
    ck("on-pin control: every spelling passes", f.is_empty());
    if !f.is_empty() {
        notes.push(format!("    on-pin: got {f:?}"));
    }
    ck("on-pin control: all 14 installs are counted", n == 14);
    if n != 14 {
        notes.push(format!("    on-pin: counted {n}"));
    }
    ck("on-pin control: the indirect install is shown, not hidden", l.iter().any(|x| x.contains("inside `fetch()`")));
    ck("on-pin control: a tool the layer does not ship is reported", l.iter().any(|x| x.contains("cargo-cyclonedx")));
    ck(
        "on-pin control: another action's `tool: cargo` input is not an install",
        !l.iter().any(|x| x.ends_with(" cargo no version")),
    );

    ck("canonical maps a -cli crate", canonical("synth-cli", &keys).as_deref() == Some("synth"));
    ck("canonical maps binaryen to wasm-opt", canonical("binaryen", &keys).as_deref() == Some("wasm-opt"));
    ck("tool_of_var maps WASM_TOOLS_VERSION", tool_of_var("WASM_TOOLS_VERSION", &keys).as_deref() == Some("wasm-tools"));
    ck("tool_of_var rejects an unknown var", tool_of_var("INPUT_VERSION", &keys).is_none());

    let obj = r#""kind":"tool","name":"synth","version":"0.78.0""#;
    ck("field reads name", field(obj, "name") == "synth");
    ck("field reads version", field(obj, "version") == "0.78.0");
    ck("field on a missing key is empty", field(obj, "nope").is_empty());

    // The pin must be read from varve.toml, not from whatever varve resolves —
    // otherwise a stale shim would let the gate agree with itself.
    let layer = pinned_layer(repo);
    ck("pinned_layer reads varve.toml", layer.as_deref().map(|l| !l.is_empty()).unwrap_or(false));

    // The scanner must see installs that exist today. If this goes empty, `run`
    // would report the "no install" PASS for the wrong reason.
    let files = workflow_files(repo);
    let sc = scan(&files, &keys);
    ck("scanner finds installs in the repo's workflows", !sc.installs.is_empty());
    ck(
        "scanner finds WASM_TOOLS_VERSION in the repo's workflows",
        sc.installs.iter().any(|i| i.tool == "wasm-tools" && i.spelling == "env <TOOL>_VERSION"),
    );

    drop(ck);
    lines.extend(notes);
    if broken {
        Verdict::Fail(lines)
    } else {
        Verdict::Pass(lines)
    }
}
