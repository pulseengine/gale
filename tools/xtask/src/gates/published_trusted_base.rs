//! The published trusted-base.json describes the commit just deployed
//! (REQ-HONESTY-TCB-001; ported from `tools/check-published-trusted-base.py`).
//!
//! REQ-HONESTY-TCB-001 says the Pages deploy publishes trusted-base.json "whose
//! commit equals the deployed SHA". pages.yml writes the file with GITHUB_SHA,
//! but until R23 (requirements review 2026-11-17) no step fetched the published
//! URL and compared, so the clause held by construction and nothing observed it.
//! A stale CDN copy, a deploy that published another run's artifact, or a deploy
//! that silently did not replace the file would all have passed.
//!
//! This gate fetches the URL after the deploy and compares the `commit` field
//! with the expected SHA. GitHub Pages serves through a CDN with a cache
//! lifetime of up to 10 minutes, so it retries until a deadline. The retry is
//! here, not in shell, so it cannot exit 0 when the attempts run out.
//!
//! Usage:
//!     cargo xtask check published-trusted-base --url URL --sha SHA [--deadline S] [--interval S]
//!     cargo xtask check published-trusted-base --file PATH --sha SHA   (one attempt, no fetch)
//!     cargo xtask check published-trusted-base --self-test
//!
//! Exit 0: the published document is schema 1 for pulseengine/gale at SHA.
//! Exit 1: it is not, or could not be fetched, by the deadline.
//! Exit 2: usage error. Exit 3: curl could not be started.
//!
//! The port's equivalence oracle is the Python script's `check()` verdict on
//! every input under `tools/xtask/fixtures/published-trusted-base/schema1/`,
//! recorded in `python-verdicts.jsonl` there and compared by this module's
//! unit tests. Named differences, each pinned by a test:
//! - a parse error's wording after `not JSON: ` (Python's json and this parser
//!   word errors differently; the verdict is the same);
//! - a float with a zero fraction (`2.0`) renders as `2` in a reason;
//! - Python's json accepts `NaN` / `Infinity`, which are not JSON; this gate
//!   refuses them;
//! - the fetch is curl, not urllib: an HTTP or network error is worded by
//!   curl, and a host without curl is REFUSED (exit 3) instead of retried.

use crate::gates::target_reference::{parse_json, Json};
use crate::verdict::Verdict;
use std::path::PathBuf;
use std::sync::OnceLock;

pub const NAME: &str = "published-trusted-base";

/// The `schema` the published document must carry.
pub const EXPECTED_SCHEMA: f64 = 1.0;

pub struct Opts {
    pub url: Option<String>,
    pub file: Option<PathBuf>,
    pub sha: String,
    pub deadline: u64,
    pub interval: u64,
}

static OPTS: OnceLock<Opts> = OnceLock::new();

/// Set by `main` from `--url`/`--file`, `--sha`, `--deadline`, `--interval`.
pub fn set_opts(o: Opts) {
    let _ = OPTS.set(o);
}

/// Python's `re.match(r"^[0-9a-f]{40}$", s)`: `$` also matches before one
/// trailing newline, so `<40 hex>\n` matches (and then differs from the SHA).
pub fn sha_re(s: &str) -> bool {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `dict.get`: Python's json keeps the LAST of a repeated key.
fn lookup<'a>(doc: &'a Json, k: &str) -> Option<&'a Json> {
    match doc {
        Json::Obj(v) => v.iter().rev().find(|(kk, _)| kk == k).map(|(_, x)| x),
        _ => None,
    }
}

/// Python's `repr()` of a json.loads value (None for a missing key).
pub fn py_repr(v: Option<&Json>) -> String {
    match v {
        None | Some(Json::Null) => "None".into(),
        Some(Json::Bool(true)) => "True".into(),
        Some(Json::Bool(false)) => "False".into(),
        Some(Json::Num(n)) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                format!("{n:.0}")
            } else {
                format!("{n}")
            }
        }
        Some(Json::Str(s)) => py_str_repr(s),
        Some(Json::Arr(a)) => {
            let items: Vec<String> = a.iter().map(|x| py_repr(Some(x))).collect();
            format!("[{}]", items.join(", "))
        }
        Some(Json::Obj(o)) => {
            // A dict keeps one entry per key, in first-insertion order, holding the last value.
            let mut keys: Vec<&str> = Vec::new();
            for (k, _) in o {
                if !keys.contains(&k.as_str()) {
                    keys.push(k);
                }
            }
            let items: Vec<String> = keys
                .iter()
                .map(|k| format!("{}: {}", py_str_repr(k), py_repr(lookup(&Json::Obj(o.clone()), k))))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

fn py_str_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (0x7f..0xa0).contains(&(c as u32)) => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// Python's `x == 1` for a json value: `1`, `1.0` and `true` all equal 1.
fn eq_num(v: Option<&Json>, n: f64) -> bool {
    match v {
        Some(Json::Num(x)) => *x == n,
        Some(Json::Bool(b)) => (if *b { 1.0 } else { 0.0 }) == n,
        _ => false,
    }
}

/// The reasons the document does not describe `expected_sha`. Empty when it does.
pub fn check(text: &str, expected_sha: &str) -> Vec<String> {
    let doc = match parse_json(text) {
        Ok(d) => d,
        Err(e) => return vec![format!("not JSON: {e}")],
    };
    if !matches!(doc, Json::Obj(_)) {
        return vec!["top level is not an object".into()];
    }
    let mut errs = Vec::new();
    let schema = lookup(&doc, "schema");
    if !eq_num(schema, EXPECTED_SCHEMA) {
        errs.push(format!("schema is {}, expected {EXPECTED_SCHEMA:.0}", py_repr(schema)));
    }
    let repo = lookup(&doc, "repo");
    if repo.and_then(Json::str) != Some("pulseengine/gale") {
        errs.push(format!("repo is {}, expected 'pulseengine/gale'", py_repr(repo)));
    }
    let commit = lookup(&doc, "commit");
    match commit.and_then(Json::str) {
        Some(c) if sha_re(c) => {
            if c != expected_sha {
                errs.push(format!("commit is {c}, deployed SHA is {expected_sha}"));
            }
        }
        _ => errs.push(format!("commit {} is not a 40-hex SHA", py_repr(commit))),
    }
    if !matches!(lookup(&doc, "generated_utc"), Some(Json::Str(_))) {
        errs.push("generated_utc missing".into());
    }
    errs
}

/// One fetch, through curl. A query string the CDN has not seen, so the first
/// request is not a cached copy. `Err(Ok(m))` is a failed fetch (retried);
/// `Err(Err(m))` is curl not starting (the gate cannot run).
fn http_fetch(url: &str, sha: &str) -> Result<String, Result<String, String>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let sep = if url.contains('?') { '&' } else { '?' };
    let out = std::process::Command::new("curl")
        .args(["-sS", "-L", "--fail", "--max-time", "30", "-H", "Cache-Control: no-cache", "-A", "gale-ci"])
        .arg(format!("{url}{sep}deployed={sha}-{now}"))
        .output()
        .map_err(|e| Err(format!("cannot run curl: {e}")))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(Ok(msg));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What one fetch yields: the body, a fetch failure (retried), or a refusal.
pub enum Fetched {
    Body(String),
    Failed(String),
    CannotRun(String),
}

/// Fetch until the document checks clean or the deadline passes. Prints one
/// line per attempt, as the Python did. `Ok(errs)`: empty is a pass.
pub fn poll(
    fetch: &mut dyn FnMut() -> Fetched,
    expected_sha: &str,
    deadline_s: f64,
    interval_s: f64,
    sleep: &mut dyn FnMut(f64),
    now: &mut dyn FnMut() -> f64,
) -> Result<Vec<String>, String> {
    let end = now() + deadline_s;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let errs = match fetch() {
            Fetched::Body(t) => check(&t, expected_sha),
            Fetched::Failed(e) => vec![format!("fetch failed: {e}")],
            Fetched::CannotRun(e) => return Err(e),
        };
        if errs.is_empty() {
            println!("attempt {attempt}: published trusted-base.json is at {expected_sha}");
            return Ok(Vec::new());
        }
        println!("attempt {attempt}: {}", errs.join("; "));
        if now() >= end {
            return Ok(errs);
        }
        sleep(interval_s);
    }
}

pub fn run(_repo: &std::path::Path, _t: Option<&str>) -> Verdict {
    let Some(o) = OPTS.get() else {
        return Verdict::Refused("needs --url URL (or --file PATH) and --sha SHA".into());
    };
    if let Some(f) = &o.file {
        let text = match std::fs::read(f) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => return Verdict::Refused(format!("cannot read {}: {e}", f.display())),
        };
        let errs = check(&text, &o.sha);
        return if errs.is_empty() {
            Verdict::Pass(vec![format!("{} is at {}", f.display(), o.sha)])
        } else {
            Verdict::Fail(errs)
        };
    }
    let url = o.url.clone().unwrap_or_default();
    let start = std::time::Instant::now();
    let r = poll(
        &mut || match http_fetch(&url, &o.sha) {
            Ok(b) => Fetched::Body(b),
            Err(Ok(e)) => Fetched::Failed(e),
            Err(Err(e)) => Fetched::CannotRun(e),
        },
        &o.sha,
        o.deadline as f64,
        o.interval as f64,
        &mut |s| std::thread::sleep(std::time::Duration::from_secs_f64(s)),
        &mut || start.elapsed().as_secs_f64(),
    );
    match r {
        Err(e) => Verdict::Refused(e),
        Ok(errs) if errs.is_empty() => Verdict::Pass(vec![format!("published trusted-base.json is at {}", o.sha)]),
        Ok(mut errs) => {
            errs.push(format!("FAIL: {url} does not describe {} after {}s", o.sha, o.deadline));
            Verdict::Fail(errs)
        }
    }
}

/// The self-test's documents, shaped as the Python's `with_(**kw)`.
fn doc_with(sha: &str, edits: &[(&str, Option<&str>)]) -> String {
    let mut fields: Vec<(String, String)> = vec![
        ("schema".into(), "1".into()),
        ("repo".into(), "\"pulseengine/gale\"".into()),
        ("commit".into(), format!("\"{sha}\"")),
        ("generated_utc".into(), "\"2026-11-18T00:00:00Z\"".into()),
    ];
    for (k, v) in edits {
        match v {
            None => fields.retain(|(kk, _)| kk != k),
            Some(v) => match fields.iter_mut().find(|(kk, _)| kk == k) {
                Some(f) => f.1 = v.to_string(),
                None => fields.push((k.to_string(), v.to_string())),
            },
        }
    }
    let items: Vec<String> = fields.iter().map(|(k, v)| format!("\"{k}\": {v}")).collect();
    format!("{{{}}}", items.join(", "))
}

// rivet: verifies REQ-HONESTY-TCB-001
/// The Python's self-test, case for case: a wrong SHA, a stale copy and an
/// unreachable URL are each caught, and the controls pass.
pub fn self_test(_repo: &std::path::Path, _t: Option<&str>) -> Verdict {
    let sha = "a".repeat(40);
    let b40 = format!("\"{}\"", "b".repeat(40));
    let short = format!("\"{}\"", &sha[..7]);
    let good = doc_with(&sha, &[]);
    let cases: Vec<(&str, String, bool)> = vec![
        ("control: the deployed SHA", good.clone(), true),
        ("planted: another commit's SHA", doc_with(&sha, &[("commit", Some(&b40))]), false),
        ("planted: short SHA prefix", doc_with(&sha, &[("commit", Some(&short))]), false),
        ("planted: commit missing", doc_with(&sha, &[("commit", None)]), false),
        ("planted: schema 2", doc_with(&sha, &[("schema", Some("2"))]), false),
        ("planted: another repo", doc_with(&sha, &[("repo", Some("\"pulseengine/other\""))]), false),
        ("planted: generated_utc missing", doc_with(&sha, &[("generated_utc", None)]), false),
        ("planted: an HTML 404 page", "<html>404</html>".into(), false),
    ];
    let mut lines = Vec::new();
    let mut failed = 0;
    for (name, text, want_ok) in &cases {
        let ok = check(text, &sha).is_empty();
        failed += usize::from(ok != *want_ok);
        lines.push(format!(
            "{:5} {name}: {}",
            if ok == *want_ok { "ok" } else { "WRONG" },
            if ok { "passes" } else { "caught" }
        ));
    }

    // The retry: a stale copy that turns current passes; one that never does
    // fails at the deadline instead of passing.
    let stale = doc_with(&sha, &[("commit", Some(&b40))]);
    let clock = std::cell::Cell::new(0.0f64);
    let mut seq = vec![stale.clone(), good.clone()].into_iter();
    let r = poll(
        &mut || Fetched::Body(seq.next().unwrap_or_default()),
        &sha,
        600.0,
        20.0,
        &mut |s| clock.set(clock.get() + s),
        &mut || clock.get(),
    );
    let ok = matches!(&r, Ok(e) if e.is_empty());
    failed += usize::from(!ok);
    lines.push(format!(
        "{:5} control: stale copy, then current: {}",
        if ok { "ok" } else { "WRONG" },
        if ok { "passes" } else { "caught" }
    ));

    clock.set(0.0);
    let r = poll(
        &mut || Fetched::Body(stale.clone()),
        &sha,
        60.0,
        20.0,
        &mut |s| clock.set(clock.get() + s),
        &mut || clock.get(),
    );
    let ok = matches!(&r, Ok(e) if e.is_empty());
    failed += usize::from(ok);
    lines.push(format!(
        "{:5} planted: stale until the deadline: {}",
        if ok { "WRONG" } else { "ok" },
        if ok { "passes" } else { "caught" }
    ));

    clock.set(0.0);
    let r = poll(
        &mut || Fetched::Failed("<urlopen error unreachable>".into()),
        &sha,
        0.0,
        20.0,
        &mut |_| {},
        &mut || clock.get(),
    );
    let caught = matches!(&r, Ok(e) if !e.is_empty());
    failed += usize::from(!caught);
    lines.push(format!(
        "{:5} planted: URL unreachable: {}",
        if caught { "ok" } else { "WRONG" },
        if caught { "caught" } else { "passes" }
    ));

    lines.push(format!("self-test: {} of 11 as expected", 11 - failed));
    if failed == 0 {
        Verdict::Pass(lines)
    } else {
        Verdict::Fail(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const ORACLE: &str = "fixtures/published-trusted-base/schema1";

    /// Cases where the verdict is the same and the reason's wording is not:
    /// Python renders the float 2.0 as `2.0`, this port as `2`.
    const WORDING_ONLY: [&str; 1] = ["schema-float-two"];
    /// Cases where the verdict differs, on purpose: NaN is not JSON.
    const VERDICT_DIFFERS: [&str; 1] = ["nan-field"];

    struct Row {
        input: String,
        sha: String,
        ok: bool,
        reasons: Vec<String>,
    }

    fn rows(path: &Path) -> Vec<Row> {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let j = parse_json(l).expect("recorded verdict is JSON");
                Row {
                    input: j.get("input").and_then(Json::str).expect("input").into(),
                    sha: j.get("sha").and_then(Json::str).expect("sha").into(),
                    ok: matches!(j.get("ok"), Some(Json::Bool(true))),
                    reasons: j.get("reasons").expect("reasons").arr().iter().map(|r| r.str().expect("reason").into()).collect(),
                }
            })
            .collect()
    }

    /// One line per case: (input, Python verdict, Rust verdict, agrees).
    fn compare(dir: &Path, verdicts: &Path) -> Vec<(String, bool, bool, bool)> {
        rows(verdicts)
            .into_iter()
            .map(|r| {
                let bytes = std::fs::read(dir.join(format!("{}.json", r.input))).expect("input file");
                let errs = check(&String::from_utf8_lossy(&bytes), &r.sha);
                let rust_ok = errs.is_empty();
                let same_words = errs.len() == r.reasons.len()
                    && errs.iter().zip(&r.reasons).all(|(a, b)| {
                        a == b || (a.starts_with("not JSON: ") && b.starts_with("not JSON: "))
                    });
                let agrees = if VERDICT_DIFFERS.contains(&r.input.as_str()) {
                    rust_ok != r.ok
                } else if WORDING_ONLY.contains(&r.input.as_str()) {
                    rust_ok == r.ok && errs.len() == r.reasons.len() && !same_words
                } else {
                    rust_ok == r.ok && same_words
                };
                (r.input, r.ok, rust_ok, agrees)
            })
            .collect()
    }

    #[test]
    fn equivalent_to_the_python_on_every_recorded_input() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(ORACLE);
        // A recording to compare against instead, for the planted-mutant run.
        let verdicts = std::env::var("PTB_ORACLE_VERDICTS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| base.join("python-verdicts.jsonl"));
        let table = compare(&base, &verdicts);
        assert!(table.len() >= 49, "only {} recorded cases", table.len());
        for (input, py, rs, agrees) in &table {
            println!(
                "{input:32} python={:5} rust={:5} {}",
                if *py { "pass" } else { "fail" },
                if *rs { "pass" } else { "fail" },
                match (*agrees, VERDICT_DIFFERS.contains(&input.as_str()), WORDING_ONLY.contains(&input.as_str())) {
                    (false, _, _) => "DIFFERENT",
                    (true, true, _) => "named difference (verdict)",
                    (true, _, true) => "named difference (wording)",
                    _ => "same",
                }
            );
        }
        let bad: Vec<&String> = table.iter().filter(|r| !r.3).map(|r| &r.0).collect();
        println!("{} of {} as recorded", table.len() - bad.len(), table.len());
        assert!(bad.is_empty(), "differs from the Python on: {bad:?}");
    }

    #[test]
    fn the_self_test_passes() {
        assert!(matches!(self_test(Path::new("."), None), Verdict::Pass(_)));
    }

    #[test]
    fn python_regex_dollar() {
        let a = "a".repeat(40);
        assert!(sha_re(&a));
        assert!(sha_re(&format!("{a}\n")));
        assert!(!sha_re(&format!("{a}\n\n")));
        assert!(!sha_re(&"A".repeat(40)));
        assert!(!sha_re(&a[..39]));
    }
}
