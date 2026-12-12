//! The evidence record a silicon run writes: which bytes it flashed (gale#586 item 8).
//!
//! `cargo xtask silicon run` writes one next to its log; the run*.sh scripts in
//! os/gust/silicon/ write one through `cargo xtask silicon evidence`. The format is a
//! `[[run]]` table of os/gust/silicon/evidence.toml, checked by
//! `cargo xtask check silicon-evidence`. To commit a run's result, copy the record to
//! os/gust/silicon/evidence/ and set its `evidence` to the results file it backs: the
//! record is written with a placeholder there, which the gate refuses until it names a
//! tracked file.
//!
//! The objects are the ones cargo was told to link into THIS bin: every
//! `rustc-link-arg-bin=<bin>=<file>.o` (and every bin-wide `rustc-link-arg=<file>.o`) in
//! the output of the build scripts cargo reports for the build (`build-script-executed`,
//! `--message-format=json`). Each is hashed from the file the linker read. Nothing in a
//! record is a local absolute path, host or probe serial: a path inside the repository is
//! repo-relative, one in the build script's OUT_DIR is `OUT_DIR/<name>`, anything else is
//! `external/<name>`.

use crate::gates::criticality_axis::field;
use crate::gates::object_freshness::ymd;
use crate::gates::silicon_evidence::{EXTERNAL_PREFIX, OUT_DIR_PREFIX};
use crate::verdict::{EXIT_PASS, EXIT_REFUSED, EXIT_USAGE};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What `evidence` is set to until a person names the results file the run backs.
pub const EVIDENCE_PLACEHOLDER: &str = "os/gust/silicon/SET-ME-the-results-file-this-run-backs.md";

/// One linked object: the path as recorded, and the sha256 of its bytes (None if unreadable).
#[derive(Debug, Clone, PartialEq)]
pub struct Linked {
    pub path: String,
    pub sha256: Option<String>,
    /// Why there is no hash, when there is none.
    pub why: String,
}

/// The `.o` files a build script told cargo to link into `bin`, read from `output` (the
/// build script's stdout as cargo saved it).
pub fn link_args_for(output: &str, bin: &str) -> Vec<String> {
    let mut out = Vec::new();
    for l in output.lines() {
        let l = l.trim();
        let Some(rest) = l.strip_prefix("cargo::").or_else(|| l.strip_prefix("cargo:")) else {
            continue;
        };
        let arg = if let Some(r) = rest.strip_prefix("rustc-link-arg-bin=") {
            match r.split_once('=') {
                Some((b, a)) if b == bin => a,
                _ => continue,
            }
        } else if let Some(a) = rest.strip_prefix("rustc-link-arg=") {
            a
        } else {
            continue;
        };
        if arg.ends_with(".o") && !arg.starts_with('-') && !out.iter().any(|x| x == arg) {
            out.push(arg.to_string());
        }
    }
    out
}

/// Every build script's OUT_DIR in cargo's `--message-format=json` stdout.
pub fn out_dirs(build_json: &str) -> Vec<PathBuf> {
    build_json
        .lines()
        .filter(|l| l.trim_start().starts_with('{') && field(l, "reason") == "build-script-executed")
        .map(|l| field(l, "out_dir"))
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The path as it goes into a record: repo-relative, `OUT_DIR/...`, or `external/<name>`.
pub fn record_path(p: &Path, root: &Path, out_dir: Option<&Path>) -> String {
    let canon = |x: &Path| fs::canonicalize(x).unwrap_or_else(|_| x.to_path_buf());
    let p = canon(p);
    if let Ok(r) = p.strip_prefix(canon(root)) {
        return r.to_string_lossy().replace('\\', "/");
    }
    if let Some(r) = out_dir.and_then(|d| p.strip_prefix(canon(d)).ok()) {
        return format!("{OUT_DIR_PREFIX}{}", r.to_string_lossy().replace('\\', "/"));
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{EXTERNAL_PREFIX}{name}")
}

fn sha_file(p: &Path) -> Option<String> {
    fs::read(p).ok().map(|b| crate::sha256::hex(&b))
}

/// The objects linked into `bin`, from cargo's JSON messages, each hashed.
pub fn linked_objects(root: &Path, bin: &str, build_json: &str) -> Vec<Linked> {
    let mut out: Vec<Linked> = Vec::new();
    for d in out_dirs(build_json) {
        let Some(parent) = d.parent() else { continue };
        // cargo saves the script's stdout as `<dir>/output`, or (the newer build-dir
        // layout) `<dir>/run/stdout`. Unreadable is recorded as unknown, never as "no objects".
        let Some(text) = [parent.join("output"), parent.join("run/stdout")]
            .iter()
            .find_map(|p| fs::read_to_string(p).ok())
        else {
            let pkg = parent.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            out.push(Linked {
                path: format!("{OUT_DIR_PREFIX}build-script-output-of-{pkg}"),
                sha256: None,
                why: format!("the output of build script `{pkg}` could not be found, so the objects it linked are not known"),
            });
            continue;
        };
        for a in link_args_for(&text, bin) {
            let p = PathBuf::from(&a);
            let l = Linked {
                path: record_path(&p, root, Some(&d)),
                sha256: sha_file(&p),
                why: "the linked file could not be read".into(),
            };
            if !out.contains(&l) {
                out.push(l);
            }
        }
    }
    out
}

/// The state of the checkout a run is built from: HEAD, and whether tracked files differ.
/// Taken BEFORE the build, which swaps memory.x.
pub fn checkout_state(root: &Path) -> (String, bool) {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let head = git(&["rev-parse", "HEAD"]).unwrap_or_default();
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_none_or(|s| !s.is_empty());
    (head, dirty)
}

pub struct RecordIn<'a> {
    pub board: &'a str,
    pub bin: &'a str,
    pub features: &'a [&'a str],
    pub runner: &'a str,
    pub head: &'a str,
    pub dirty: bool,
    pub objects: &'a [Linked],
    pub elf_sha256: Option<String>,
    pub hex_sha256: Option<String>,
    pub verdict: Option<&'a str>,
    pub day: i64,
}

fn q(s: &str) -> String {
    s.replace('"', "\\\"")
}

/// The record, as a `[[run]]` table the silicon-evidence gate parses.
pub fn render(r: &RecordIn) -> String {
    let date = ymd(r.day * 86_400);
    let feats = if r.features.is_empty() { String::new() } else { format!("-{}", r.features.join("-")) };
    let id = format!("{date}-{}-{}{feats}", r.board, r.bin);
    let commit_ok = r.head.len() == 40 && r.head.bytes().all(|b| b.is_ascii_hexdigit());
    let (commit, mapping) = match (commit_ok, r.dirty) {
        (true, false) => (r.head.to_string(), "written by the runner: HEAD, with no uncommitted change to a tracked file at build time".to_string()),
        (true, true) => (
            r.head.to_string(),
            "written by the runner at HEAD, but tracked files had uncommitted changes at build time: HEAD alone does not rebuild this image; the hashes below are measured from the files that were linked".to_string(),
        ),
        (false, _) => ("unknown: git could not name HEAD".to_string(), "written by the runner outside a readable git checkout".to_string()),
    };
    let mut s = String::new();
    s.push_str("# Written by `cargo xtask silicon` (gale#586 item 8). To commit this run's result, copy this\n");
    s.push_str("# file to os/gust/silicon/evidence/ and set `evidence` to the results file it backs.\n");
    s.push_str("[[run]]\n");
    s.push_str(&format!("id = \"{}\"\n", q(&id)));
    s.push_str(&format!("evidence = \"{EVIDENCE_PLACEHOLDER}\"\n"));
    s.push_str(&format!("date = \"{date}\"\n"));
    s.push_str(&format!("board = \"{}\"\n", q(r.board)));
    s.push_str(&format!("bin = \"{}\"\n", q(r.bin)));
    if !r.features.is_empty() {
        s.push_str(&format!("features = \"{}\"\n", q(&r.features.join(","))));
    }
    s.push_str(&format!("runner = \"{}\"\n", q(r.runner)));
    s.push_str(&format!("commit = \"{}\"\n", q(&commit)));
    s.push_str(&format!("mapping = \"{}\"\n", q(&mapping)));
    if r.objects.is_empty() {
        s.push_str(&format!(
            "object = \"none: the build scripts name no object file for {}\"\n",
            q(r.bin)
        ));
    }
    for o in r.objects {
        let h = o.sha256.clone().unwrap_or_else(|| format!("unknown: {}", q(&o.why)));
        s.push_str(&format!("object = \"{} {}\"\n", q(&o.path), h));
    }
    s.push_str(&format!(
        "elf_sha256 = \"{}\"\n",
        r.elf_sha256.clone().unwrap_or_else(|| "unknown: the image could not be read".into())
    ));
    if let Some(h) = &r.hex_sha256 {
        s.push_str(&format!("hex_sha256 = \"{h}\"\n"));
    }
    if let Some(v) = r.verdict {
        s.push_str(&format!("verdict = \"{v}\"\n"));
    }
    s
}

/// `cargo xtask silicon evidence <board> <bin> --elf PATH --build-json FILE
/// [--features a,b] [--object PATH]... [--runner TEXT] [--verdict PASS|FAIL|REFUSED] [--out FILE]`: the record for a run
/// a script builds and flashes itself. `--build-json` is cargo's stdout under
/// `--message-format=json-render-diagnostics`; `--object` adds an object linked by other
/// means (run.sh's GUST_MIX_O).
pub fn cmd(root: &Path, args: &[String]) -> i32 {
    let mut pos: Vec<&str> = Vec::new();
    let (mut elf, mut json, mut out, mut runner, mut verdict) = (None, None, None, None, None::<String>);
    let mut feats: Vec<String> = Vec::new();
    let mut extra: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| -> Result<String, i32> {
            it.next().cloned().ok_or_else(|| {
                eprintln!("xtask silicon evidence: {name} needs a value");
                EXIT_USAGE
            })
        };
        let r = match a.as_str() {
            "--elf" => val("--elf").map(|v| elf = Some(v)),
            "--build-json" => val("--build-json").map(|v| json = Some(v)),
            "--out" => val("--out").map(|v| out = Some(v)),
            "--runner" => val("--runner").map(|v| runner = Some(v)),
            "--verdict" => match val("--verdict") {
                Ok(v) if ["PASS", "FAIL", "REFUSED"].contains(&v.as_str()) => {
                    verdict = Some(v);
                    Ok(())
                }
                Ok(v) => {
                    eprintln!("xtask silicon evidence: --verdict takes PASS, FAIL or REFUSED, not '{v}'");
                    Err(EXIT_USAGE)
                }
                Err(c) => Err(c),
            },
            "--features" => val("--features").map(|v| feats = v.split(',').filter(|s| !s.is_empty()).map(String::from).collect()),
            "--object" => val("--object").map(|v| extra.push(v)),
            s if s.starts_with('-') => {
                eprintln!("xtask silicon evidence: unknown flag '{s}'");
                Err(EXIT_USAGE)
            }
            s => {
                pos.push(s);
                Ok(())
            }
        };
        if let Err(c) = r {
            return c;
        }
    }
    let (Some(board), Some(bin), Some(elf), Some(json)) = (pos.first(), pos.get(1), elf, json) else {
        eprintln!("usage: cargo xtask silicon evidence <board> <bin> --elf PATH --build-json FILE [--features a,b] [--object PATH]... [--runner TEXT] [--verdict PASS|FAIL|REFUSED] [--out FILE]");
        return EXIT_USAGE;
    };
    let Ok(build_json) = fs::read_to_string(&json) else {
        eprintln!("xtask silicon evidence: cannot read {json}");
        return EXIT_REFUSED;
    };
    let elf = PathBuf::from(elf);
    let Some(elf_sha) = sha_file(&elf) else {
        eprintln!("xtask silicon evidence: cannot read the image {}", elf.display());
        return EXIT_REFUSED;
    };
    let mut objects = linked_objects(root, bin, &build_json);
    for x in &extra {
        let p = PathBuf::from(x);
        objects.push(Linked { path: record_path(&p, root, None), sha256: sha_file(&p), why: "the file could not be read".into() });
    }
    let (head, dirty) = checkout_state(root);
    let f: Vec<&str> = feats.iter().map(String::as_str).collect();
    let text = render(&RecordIn {
        board,
        bin,
        features: &f,
        runner: runner.as_deref().unwrap_or("a silicon/run*.sh script"),
        head: &head,
        dirty,
        objects: &objects,
        elf_sha256: Some(elf_sha),
        hex_sha256: None,
        verdict: verdict.as_deref(),
        day: crate::gates::object_freshness::today(),
    });
    // The record must be one the gate can read; a renderer bug is refused here, not later.
    if let Err(e) = crate::gates::silicon_evidence::parse_records(&text) {
        eprintln!("xtask silicon evidence: the record does not parse ({e}):\n{text}");
        return EXIT_REFUSED;
    }
    match out {
        Some(o) => {
            if let Some(d) = Path::new(&o).parent() {
                let _ = fs::create_dir_all(d);
            }
            if let Err(e) = fs::write(&o, &text) {
                eprintln!("xtask silicon evidence: cannot write {o}: {e}");
                return EXIT_REFUSED;
            }
            eprintln!("evidence record: {o}");
        }
        None => print!("{text}"),
    }
    EXIT_PASS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_args_are_this_bins_objects_only() {
        let out = "cargo:rustc-link-arg-bin=gust_wdg=/r/drivers/wdg-thin/wdg-thin-cm3.o\n\
                   cargo:rustc-link-arg-bin=gust_wdg_silicon=/r/drivers/wdg-thin/wdg-thin-cm3.o\n\
                   cargo::rustc-link-arg-bin=gust_wdg_silicon=/o/placed.o\n\
                   cargo:rustc-link-arg-bin=gust_wdg_silicon=-T/r/iso_contain.x\n\
                   cargo:rustc-link-arg-bin=gust_priv_region_probe=--defsym=_stack_start=0x20008000\n\
                   cargo:rustc-link-arg=/r/esp/gust_mix-esp32c3.o\n\
                   cargo:rerun-if-changed=/r/drivers/adc-thin/adc-thin-cm3.o\n";
        assert_eq!(
            link_args_for(out, "gust_wdg_silicon"),
            vec!["/r/drivers/wdg-thin/wdg-thin-cm3.o", "/o/placed.o", "/r/esp/gust_mix-esp32c3.o"]
        );
        assert_eq!(link_args_for(out, "gust_priv_region_probe"), vec!["/r/esp/gust_mix-esp32c3.o"]);
        // A bin whose name is a prefix of another's does not take the other's objects.
        assert_eq!(link_args_for(out, "gust_wd"), vec!["/r/esp/gust_mix-esp32c3.o"]);
    }

    #[test]
    fn out_dirs_come_from_build_script_messages_only() {
        let j = "{\"reason\":\"compiler-artifact\",\"out_dir\":\"/x\"}\n\
                 {\"reason\":\"build-script-executed\",\"package_id\":\"gust\",\"linked_libs\":[],\"out_dir\":\"/t/build/gust-1/out\"}\n\
                 warning: not json\n";
        assert_eq!(out_dirs(j), vec![PathBuf::from("/t/build/gust-1/out")]);
    }

    /// Both places cargo saves a build script's stdout are read; when neither exists the
    /// record says unknown, never "no objects".
    #[test]
    fn build_script_output_in_either_layout_or_unknown() {
        let base = std::env::temp_dir().join(format!("xtask-silrec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("repo");
        fs::create_dir_all(root.join("drivers")).unwrap();
        let obj = root.join("drivers/w.o");
        fs::write(&obj, b"obj").unwrap();
        let line = format!("cargo:rustc-link-arg-bin=b={}\n", obj.display());
        let old = base.join("t/build/gust-1");
        let new = base.join("t/build/gust/2");
        let none = base.join("t/build/other/3");
        for d in [&old, &new, &none] {
            fs::create_dir_all(d.join("out")).unwrap();
        }
        fs::write(old.join("output"), &line).unwrap();
        fs::create_dir_all(new.join("run")).unwrap();
        fs::write(new.join("run/stdout"), &line).unwrap();
        let msg = |d: &Path| format!("{{\"reason\":\"build-script-executed\",\"out_dir\":\"{}\"}}\n", d.join("out").display());
        let want = Linked { path: "drivers/w.o".into(), sha256: Some(crate::sha256::hex(b"obj")), why: "the linked file could not be read".into() };
        assert_eq!(linked_objects(&root, "b", &msg(&old)), vec![want.clone()]);
        assert_eq!(linked_objects(&root, "b", &msg(&new)), vec![want]);
        let got = linked_objects(&root, "b", &msg(&none));
        assert_eq!(got.len(), 1);
        assert!(got[0].sha256.is_none() && got[0].why.contains("could not be found"), "{got:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recorded_paths_hold_no_local_location() {
        let root = Path::new("/nonexistent-root/gale");
        assert_eq!(record_path(Path::new("/nonexistent-root/gale/drivers/w.o"), root, None), "drivers/w.o");
        assert_eq!(
            record_path(Path::new("/t/build/gust-1/out/p.o"), root, Some(Path::new("/t/build/gust-1/out"))),
            "OUT_DIR/p.o"
        );
        assert_eq!(record_path(Path::new("/tmp/flag-on.o"), root, None), "external/flag-on.o");
    }

    /// The record the runner writes is one the gate parses, and it is refused by the gate
    /// until a person names the results file (the placeholder is not a tracked file).
    #[test]
    fn rendered_records_parse_and_need_a_results_file() {
        let h = crate::sha256::hex(b"x");
        let objs = vec![
            Linked { path: "drivers/w.o".into(), sha256: Some(h.clone()), why: String::new() },
            Linked { path: "OUT_DIR/p.o".into(), sha256: None, why: "gone".into() },
        ];
        for (head, dirty, objects) in [
            ("0123456789abcdef0123456789abcdef01234567", false, &objs[..]),
            ("0123456789abcdef0123456789abcdef01234567", true, &objs[..0]),
            ("", false, &objs[..1]),
        ] {
            let t = render(&RecordIn {
                board: "f100",
                bin: "gust_wdg_silicon",
                features: &["a", "b"],
                runner: "cargo xtask silicon run",
                head,
                dirty,
                objects,
                elf_sha256: Some(h.clone()),
                hex_sha256: Some(h.clone()),
                verdict: Some("PASS"),
                day: crate::gates::object_freshness::parse_day("2026-12-12").unwrap(),
            });
            let (runs, _) = crate::gates::silicon_evidence::parse_records(&t).unwrap_or_else(|e| panic!("{e}\n{t}"));
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].id, "2026-12-12-f100-gust_wdg_silicon-a-b");
            assert_eq!(runs[0].evidence, vec![EVIDENCE_PLACEHOLDER.to_string()]);
            assert!(!t.contains("/nonexistent") && !t.contains("/Users/") && !t.contains("/home/"), "{t}");
        }
    }
}
