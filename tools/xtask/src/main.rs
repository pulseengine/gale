//! gale's verdict-bearing gates, in one compiled language (gale#368).
//!
//! Conforms to the PulseEngine CLI baseline: `--version`/`-V` print
//! `xtask <semver>` and exit 0, `--help` exits 0, an unknown flag or command
//! exits 2 with usage on stderr, and structured output is `--format json`.

mod cargo_locked;
mod axioms_oracle;
mod gates;
mod hosted;
mod import_rt1176;
mod module_archive;
mod observe;
mod renode_elfs;
mod f100_fit;
mod sha256;
mod silicon;
mod silicon_record;
mod two_tenant;
mod verdict;

use std::path::PathBuf;
use std::process::{exit, Command};
use verdict::{Verdict, EXIT_PASS, EXIT_USAGE};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() -> String {
    let mut s = String::from(
        "xtask — gale's verdict-bearing gates\n\n\
         USAGE:\n  \
           cargo xtask check <gate> [--self-test] [--module PATH] [--format json]\n  \
           cargo xtask check verus-strip-wasm --native BIN --wasm COMPONENT --runtime WASMTIME [--self-test]\n  \
           cargo xtask check gust-target-gen-wasm --native BIN --wasm COMPONENT --runtime WASMTIME [--self-test]\n  \
           cargo xtask check platform-decl [--result FILE]...\n  \
                                        also hold each port's declared level to a matched-pair result file\n  \
           cargo xtask check published-trusted-base (--url URL | --file PATH) --sha SHA [--deadline S] [--interval S]\n  \
                                        the published trusted-base.json is at SHA (retries --url until the deadline)\n  \
           cargo xtask check spec-cover [--kani-log FILE]...\n  \
                                        with --kani-log: fail on an UNSATISFIABLE or UNREACHABLE cover in a `cargo kani` log\n  \
           cargo xtask check trust-ledger --base REV\n  \
                                        also hold every row to the ledger at REV (a PR's merge-base)\n  \
           cargo xtask check            list the gates\n  \
           cargo xtask silicon ...      gust firmware on physical boards (see `xtask silicon`)\n  \
           cargo xtask import-rt1176 --svd FILE --zephyr DIR --px4 DIR\n  \
                                        write targets/reference/rt1176.*.tsv from the pinned vendor SVD and devicetree (gale#572)\n  \
           cargo xtask zephyr-module-archive <version> <out-dir> [<rev>]\n  \
                                        write gale-zephyr-module-<version>.tar.gz from the commit alone (gale#586)\n  \
           cargo xtask renode-elfs              build the Renode test images from source (os/gust/renode-test), then f100-fit\n  \
           cargo xtask f100-fit                 the F100 failsafe image fits 4,096 B, and a planted over-budget one is refused (gale#573)\n  \
           cargo xtask renode-two-tenant build|run|check|self-test\n  \
                                        gust_two_tenant on Renode against two_tenant.expected\n  \
           cargo xtask hosted two-tenant [--arm A] [--result FILE] [--self-test]\n  \
                                        the two-tenant kill-criterion on a POSIX host (step 4)\n  \
           cargo xtask hosted port-tests        the POSIX port's and the hosted crate's tests\n  \
           cargo xtask trusted-base [--out PATH | --write-doc]\n  \
                                        the trusted-base inventory as JSON (gale#467)\n  \
           cargo xtask freshness-record         the measured sha256/inputs/toolchain of each gated object (gale#506)\n  \
           cargo xtask trust-ledger [--write --id ID]\n  \
                                        print (or rewrite) the trust-ledger rows (v0.11.0 bet 3)\n  \
           cargo xtask observe [--since-days N | --commits N] [--format text|json] [--self-test]\n  \
                                        sieve observed-miss counter: PR verdict of record vs the push run on main\n  \
           cargo xtask axioms-audit [--write --id ID]\n  \
                                        print (or rewrite) the axiom-audit rows (runs the checkers)\n  \
           cargo xtask v-closure [--legacy [--list]] [--dir DIR]\n  \
                                        the V-closure gate on a store; --legacy prints what tools/check-v-closure.py prints\n  \
           cargo xtask axioms-oracle --tree DIR  the axiom audit's plants and controls on a clean checkout\n\n\
         EXIT CODES:\n  \
           0  the property holds\n  \
           1  the property does NOT hold\n  \
           2  usage error\n  \
           3  the gate could not run (missing tool or input) — NOT a pass\n\n\
         GATES:\n",
    );
    for g in gates::GATES {
        s.push_str(&format!("  {:<16} {}\n", g.name, g.about));
    }
    s
}

/// Repo root via git, so the gates work from any subdirectory.
fn repo_root() -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    Some(PathBuf::from(s.trim()))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("xtask {VERSION}");
        exit(EXIT_PASS);
    }
    // `silicon --help` is the silicon usage (its verdict rules and exit codes), not this one.
    let wants_help = args.iter().any(|a| a == "--help" || a == "-h");
    if args.is_empty() || (args[0] != "silicon" && wants_help) {
        print!("{}", usage());
        exit(EXIT_PASS);
    }

    if args[0] == "silicon" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(silicon::main(&root, &args[1..]));
    }
    if args[0] == "hosted" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(hosted::main(&root, &args[1..]));
    }
    if args[0] == "import-rt1176" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(import_rt1176::main(&root, &args[1..]));
    }
    if args[0] == "renode-elfs" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(renode_elfs::run(&root));
    }
    if args[0] == "f100-fit" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(f100_fit::run(&root));
    }
    if args[0] == "renode-two-tenant" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(two_tenant::main(&root, &args[1..]));
    }
    if args[0] == "trusted-base" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(trusted_base_cmd(&root, &args[1..]));
    }
    if args[0] == "freshness-record" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        if args.len() > 1 {
            eprintln!("xtask: freshness-record takes no arguments\n\n{}", usage());
            exit(EXIT_USAGE);
        }
        match gates::object_freshness::record(&root) {
            Ok(lines) => {
                for l in lines {
                    println!("{l}");
                }
                exit(EXIT_PASS);
            }
            Err(m) => {
                eprintln!("xtask: {m}");
                exit(verdict::EXIT_REFUSED);
            }
        }
    }
    if args[0] == "observe" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(observe::cmd(&root, &args[1..]));
    }
    if args[0] == "zephyr-module-archive" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(module_archive::cmd(&root, &args[1..]));
    }
    if args[0] == "v-closure" {
        exit(gates::v_closure::cmd(&args[1..]));
    }
    if args[0] == "axioms-oracle" {
        exit(axioms_oracle::main(&args[1..]));
    }
    if args[0] == "axioms-audit" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(gates::axioms_audit::cmd(&root, &args[1..]));
    }
    if args[0] == "trust-ledger" {
        let Some(root) = repo_root() else {
            eprintln!("xtask: not a git repository");
            exit(EXIT_USAGE);
        };
        exit(gates::trust_ledger::cmd(&root, &args[1..]));
    }
    if args[0] != "check" {
        eprintln!("xtask: unknown command '{}'\n\n{}", args[0], usage());
        exit(EXIT_USAGE);
    }

    let mut json = false;
    let mut self_test = false;
    let mut gate_name: Option<String> = None;
    let mut target: Option<String> = None;
    // the WASI-component gates' three paths; all or none.
    let mut vs: [Option<PathBuf>; 3] = [None, None, None];
    let mut pr_base: Option<String> = None;
    let mut results: Vec<PathBuf> = Vec::new();
    let mut kani_logs: Vec<PathBuf> = Vec::new();
    // published-trusted-base: --url / --file, --sha, --deadline, --interval.
    let mut ptb: [Option<String>; 5] = [None, None, None, None, None];
    const PTB_FLAGS: [&str; 5] = ["--url", "--file", "--sha", "--deadline", "--interval"];
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--self-test" => self_test = true,
            "--kani-log" => match rest.next() {
                Some(v) => kani_logs.push(PathBuf::from(v)),
                None => {
                    eprintln!("xtask: --kani-log needs a path");
                    exit(EXIT_USAGE);
                }
            },
            "--result" => match rest.next() {
                Some(v) => results.push(PathBuf::from(v)),
                None => {
                    eprintln!("xtask: --result needs a path");
                    exit(EXIT_USAGE);
                }
            },
            f @ ("--native" | "--wasm" | "--runtime") => {
                let i = ["--native", "--wasm", "--runtime"].iter().position(|x| x == &f).unwrap_or(0);
                match rest.next() {
                    Some(v) => vs[i] = Some(PathBuf::from(v)),
                    None => {
                        eprintln!("xtask: {f} needs a path");
                        exit(EXIT_USAGE);
                    }
                }
            }
            f @ ("--url" | "--file" | "--sha" | "--deadline" | "--interval") => {
                let i = PTB_FLAGS.iter().position(|x| x == &f).unwrap_or(0);
                match rest.next() {
                    Some(v) => ptb[i] = Some(v.clone()),
                    None => {
                        eprintln!("xtask: {f} needs a value");
                        exit(EXIT_USAGE);
                    }
                }
            }
            "--base" => match rest.next() {
                Some(v) => pr_base = Some(v.clone()),
                None => {
                    eprintln!("xtask: --base needs a revision (the merge-base with the base branch)");
                    exit(EXIT_USAGE);
                }
            },
            "--module" => match rest.next() {
                Some(v) => target = Some(v.clone()),
                None => {
                    eprintln!("xtask: --module needs a path");
                    exit(EXIT_USAGE);
                }
            },
            "--format" => match rest.next().map(String::as_str) {
                Some("json") => json = true,
                Some(other) => {
                    eprintln!("xtask: unknown --format '{other}' (only 'json')");
                    exit(EXIT_USAGE);
                }
                None => {
                    eprintln!("xtask: --format needs a value");
                    exit(EXIT_USAGE);
                }
            },
            s if s.starts_with('-') => {
                eprintln!("xtask: unknown flag '{s}'\n\n{}", usage());
                exit(EXIT_USAGE);
            }
            s => gate_name = Some(s.to_string()),
        }
    }

    if gate_name.is_none() && !kani_logs.is_empty() {
        eprintln!("xtask: --kani-log needs `check spec-cover` (a log with no gate would list the gates and exit 0)");
        exit(EXIT_USAGE);
    }
    let Some(name) = gate_name else {
        print!("{}", usage());
        exit(EXIT_PASS);
    };
    let Some(gate) = gates::find(&name) else {
        eprintln!("xtask: no such gate '{name}'\n\n{}", usage());
        exit(EXIT_USAGE);
    };
    let Some(root) = repo_root() else {
        eprintln!("xtask: not a git repository");
        exit(EXIT_USAGE);
    };
    match vs {
        [None, None, None] => {}
        [Some(native), Some(wasm), Some(runtime)] => {
            gates::wasi_component::set_opts(gates::wasi_component::Opts { native, wasm, runtime })
        }
        _ => {
            eprintln!("xtask: --native, --wasm and --runtime go together");
            exit(EXIT_USAGE);
        }
    }

    if pr_base.is_some() && (gate.name != gates::trust_ledger::NAME || self_test) {
        eprintln!("xtask: --base applies to `check trust-ledger` only (not to a self-test)");
        exit(EXIT_USAGE);
    }
    if !kani_logs.is_empty() {
        if gate.name != gates::spec_cover::NAME || self_test {
            eprintln!("xtask: --kani-log applies to `check spec-cover` only (not to a self-test)");
            exit(EXIT_USAGE);
        }
        gates::spec_cover::set_kani_logs(kani_logs);
    }
    if !results.is_empty() {
        if gate.name != gates::platform_decl::NAME || self_test {
            eprintln!("xtask: --result applies to `check platform-decl` only (not to a self-test)");
            exit(EXIT_USAGE);
        }
        gates::platform_decl::set_results(results);
    }
    if gate.name == gates::published_trusted_base::NAME && !self_test {
        use gates::published_trusted_base as ptbg;
        let [url, file, sha, deadline, interval] = ptb;
        let secs = |v: Option<String>, dflt: u64, f: &str| match v {
            None => dflt,
            Some(s) => s.parse::<u64>().unwrap_or_else(|_| {
                eprintln!("xtask: {f} needs whole seconds, got '{s}'");
                exit(EXIT_USAGE);
            }),
        };
        let deadline = secs(deadline, 900, "--deadline");
        let interval = secs(interval, 30, "--interval");
        let sha_ok = sha.as_deref().is_some_and(ptbg::sha_re);
        if url.is_some() == file.is_some() || !sha_ok {
            eprintln!(
                "usage: cargo xtask check published-trusted-base (--url URL | --file PATH) --sha SHA [--deadline S] [--interval S]\n\
                 need --url (or --file) and a 40-hex --sha"
            );
            exit(EXIT_USAGE);
        }
        ptbg::set_opts(ptbg::Opts {
            url,
            file: file.map(PathBuf::from),
            sha: sha.unwrap_or_default(),
            deadline,
            interval,
        });
    } else if ptb.iter().any(Option::is_some) {
        eprintln!("xtask: --url, --file, --sha, --deadline and --interval apply to `check published-trusted-base` only (not to a self-test)");
        exit(EXIT_USAGE);
    }
    let v: Verdict = if self_test {
        (gate.self_test)(&root, target.as_deref())
    } else if let Some(b) = pr_base.as_deref() {
        gates::trust_ledger::run_pr(&root, b)
    } else {
        (gate.run)(&root, target.as_deref())
    };

    if json {
        println!("{}", v.to_json(gate.name));
    } else {
        let what = if self_test { "self-test" } else { "gate" };
        println!("{} {}:", gate.name, what);
        println!("{v}");
    }
    exit(v.code());
}

/// `xtask trusted-base`: print (or `--out PATH`) the inventory JSON, or
/// `--write-doc` to re-render the honesty doc's block. Exit 3 when the tree
/// cannot be measured -- never an empty document.
fn trusted_base_cmd(root: &std::path::Path, args: &[String]) -> i32 {
    use gates::trusted_base as tb;
    let mut out: Option<String> = None;
    let mut doc = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--write-doc" => doc = true,
            "--out" => match it.next() {
                Some(p) => out = Some(p.clone()),
                None => {
                    eprintln!("xtask: --out needs a path");
                    return EXIT_USAGE;
                }
            },
            other => {
                eprintln!("xtask: unknown argument '{other}' to trusted-base\n\n{}", usage());
                return EXIT_USAGE;
            }
        }
    }
    if doc && out.is_some() {
        eprintln!("xtask: --write-doc and --out are separate actions");
        return EXIT_USAGE;
    }
    if doc {
        return match tb::write_doc(root) {
            Ok(m) => {
                println!("{m}");
                EXIT_PASS
            }
            Err(e) => {
                eprintln!("xtask: {e}");
                verdict::EXIT_REFUSED
            }
        };
    }
    let inv = match tb::inventory(root) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("xtask: {e}");
            return verdict::EXIT_REFUSED;
        }
    };
    let commit = match tb::commit(root) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("xtask: {e}");
            return verdict::EXIT_REFUSED;
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Since schema 2: each host port's declaration. One that does not read or that
    // `check platform-decl` would fail stops the publish (exit 3).
    let platforms = match gates::platform_decl::load_decls(root, None) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("xtask: {e}");
            return verdict::EXIT_REFUSED;
        }
    };
    let json = tb::to_json(&inv, &platforms, &commit, &tb::utc(now));
    match out {
        Some(p) => match std::fs::write(&p, &json) {
            Ok(()) => {
                println!("wrote {p}");
                EXIT_PASS
            }
            Err(e) => {
                eprintln!("xtask: cannot write {p}: {e}");
                verdict::EXIT_REFUSED
            }
        },
        None => {
            print!("{json}");
            EXIT_PASS
        }
    }
}
