//! Integration test: verify that --standalone mode produces valid, self-contained Rust
//! for all 9 modules used by rocq_of_rust.
//!
//! This test:
//! 1. Strips each src/*.rs file with standalone stubs
//! 2. Verifies the output parses as valid Rust (via syn)
//! 3. Checks no `use crate::` imports remain

use std::fs;
use std::path::Path;

/// The 9 modules that have a standalone file for rocq_of_rust proofs.
/// `standalone_modules_are_the_files_in_plain` holds this list to plain/*.rs.
const STANDALONE_MODULES: [&str; 9] = [
    "device_init", "event", "fault_decode", "mpu", "msgq", "mutex", "pipe", "sem", "systick",
];

fn find_gale_root() -> &'static Path {
    let candidates = [
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap(),
        Path::new("."),
        Path::new("../.."),
    ];
    for p in candidates {
        if p.join("src").is_dir() && p.join("plain").is_dir() {
            return Box::leak(p.to_path_buf().into_boxed_path());
        }
    }
    panic!("Cannot find gale root (need src/ and plain/ directories)");
}

/// A module that is added or removed has to change the list above, so the tests
/// below can neither name a missing file nor quietly check fewer files.
#[test]
fn standalone_modules_are_the_files_in_plain() {
    let mut on_disk: Vec<String> = fs::read_dir(find_gale_root().join("plain"))
        .expect("Cannot read plain/")
        .map(|e| e.expect("Cannot read an entry of plain/").path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    assert_eq!(on_disk, STANDALONE_MODULES, "plain/*.rs and STANDALONE_MODULES differ");
}

#[test]
fn standalone_files_parse_as_valid_rust() {
    let root = find_gale_root();
    let mut failures = Vec::new();

    for name in STANDALONE_MODULES {
        let src_path = root.join(format!("src/{name}.rs"));
        let src_content = fs::read_to_string(&src_path)
            .unwrap_or_else(|e| panic!("Cannot read {}: {e}", src_path.display()));

        let stripped = verus_strip::strip_file(&src_content);
        if !stripped.errors.is_empty() {
            failures.push(format!("{name}.rs: strip errors: {:?}", stripped.errors));
            continue;
        }

        let standalone = verus_strip::make_standalone(&stripped.output);

        // Check: no `use crate::` imports remain
        for (i, line) in standalone.lines().enumerate() {
            if line.trim().starts_with("use crate::") {
                failures.push(format!(
                    "{name}.rs: line {}: still has `use crate::` import: {}",
                    i + 1,
                    line.trim()
                ));
            }
        }

        // Check: parses as valid Rust
        match syn::parse_file(&standalone) {
            Ok(_) => {} // good
            Err(e) => {
                failures.push(format!("{name}.rs: syn parse error: {e}"));
            }
        }
    }

    if !failures.is_empty() {
        panic!(
            "Standalone files have issues:\n{}",
            failures.join("\n"),
        );
    }
}

#[test]
fn standalone_stubs_contain_required_types() {
    let root = find_gale_root();

    // Test that modules using WaitQueue (sem and mutex also Thread) get proper stubs
    for name in &["sem", "mutex", "msgq", "pipe"] {
        let src_path = root.join(format!("src/{name}.rs"));
        let src_content = fs::read_to_string(&src_path).unwrap();
        let stripped = verus_strip::strip_file(&src_content);
        let standalone = verus_strip::make_standalone(&stripped.output);

        // The stubs for Thread, WaitQueue, ThreadId, ThreadState
        assert!(
            standalone.contains("pub struct Thread"),
            "{name}.rs: missing Thread struct in standalone output"
        );
        assert!(
            standalone.contains("pub struct WaitQueue"),
            "{name}.rs: missing WaitQueue struct in standalone output"
        );
        assert!(
            standalone.contains("pub struct ThreadId"),
            "{name}.rs: missing ThreadId struct in standalone output"
        );
        assert!(
            standalone.contains("pub enum ThreadState"),
            "{name}.rs: missing ThreadState enum in standalone output"
        );
        // WaitQueue methods needed by the module code
        assert!(
            standalone.contains("fn unpend_first"),
            "{name}.rs: missing WaitQueue::unpend_first in standalone output"
        );
        assert!(
            standalone.contains("fn pend"),
            "{name}.rs: missing WaitQueue::pend in standalone output"
        );
    }
}
