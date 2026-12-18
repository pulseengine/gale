//! The gate registry. Adding a gate means adding one line here; `xtask check`
//! with no argument lists what exists, so a gate cannot be added and then
//! invoked by nothing -- the failure mode gale#368 was opened to fix.

pub mod aadl_parse;
pub mod armv6m_isa;
pub mod axioms_audit;
pub mod binary_ledger;
pub mod criticality_axis;
pub mod data_overlap;
pub mod graph_env;
pub mod gust_target_gen_wasm;
pub mod job_timeouts;
pub mod kani_coverage;
pub mod lex;
pub mod lockfile_audit;
pub mod lockfile_census;
pub mod moved_paths;
pub mod object_freshness;
pub mod object_rebuild;
pub mod peripheral_addresses;
pub mod pin_agreement;
pub mod platform_decl;
pub mod proof_completeness;
pub mod published_trusted_base;
pub mod providers;
pub mod renode_pin;
pub mod renode_targets;
pub mod retry_loops;
pub mod rt1176_repl;
pub mod sieve_pin;
pub mod silicon_evidence;
pub mod spec_cover;
pub mod target_reference;
pub mod toolchain_pin;
pub mod trust_ledger;
pub mod trusted_base;
pub mod unsafe_census;
pub mod v_closure;
pub mod vacuous_lemmas;
pub mod verdict_words;
pub mod verification_figures;
pub mod verus_strip_wasm;
pub mod wasi_component;
pub mod wit_resolve;
pub mod yaml;
pub mod zephyr_module_archive;

use crate::verdict::Verdict;
use std::path::Path;

pub struct Gate {
    pub name: &'static str,
    pub about: &'static str,
    pub run: fn(&Path, Option<&str>) -> Verdict,
    pub self_test: fn(&Path, Option<&str>) -> Verdict,
}

pub const GATES: &[Gate] = &[
    Gate {
        name: aadl_parse::NAME,
        about: "every committed AADL model parses with the pinned spar (gale#441)",
        run: aadl_parse::run,
        self_test: aadl_parse::self_test,
    },
    Gate {
        name: armv6m_isa::NAME,
        about: "no image built for an ARMv6-M board carries code ARMv6-M cannot execute",
        run: armv6m_isa::run,
        self_test: armv6m_isa::self_test,
    },
    Gate {
        name: axioms_audit::NAME,
        about: "Rocq and Lean axioms, read from the compiled objects, equal the committed ledger (REQ-HONESTY-AXIOMS-001)",
        run: axioms_audit::run,
        self_test: axioms_audit::self_test,
    },
    Gate {
        name: binary_ledger::NAME,
        about: "every committed binary has a recorded reason and a live consumer",
        run: binary_ledger::run,
        self_test: binary_ledger::self_test,
    },
    Gate {
        name: criticality_axis::NAME,
        about: "every coexisting pair of elements has a freedom-from-interference argument",
        run: criticality_axis::run,
        self_test: criticality_axis::self_test,
    },
    Gate {
        name: data_overlap::NAME,
        about: "the fused core module's data segments are disjoint",
        run: data_overlap::run,
        self_test: data_overlap::self_test,
    },
    Gate {
        name: graph_env::NAME,
        about: "no raw `env` import survives in the composed graph (VER-DRV-GRAPH-001)",
        run: graph_env::run,
        self_test: graph_env::self_test,
    },
    Gate {
        name: gust_target_gen_wasm::NAME,
        about: "gust-target-gen as a WASI component writes the same files as native on every board (needs --native --wasm --runtime)",
        run: gust_target_gen_wasm::run,
        self_test: gust_target_gen_wasm::self_test,
    },
    Gate {
        name: job_timeouts::NAME,
        about: "every CI job declares a timeout-minutes",
        run: job_timeouts::run,
        self_test: job_timeouts::self_test,
    },
    Gate {
        name: kani_coverage::NAME,
        about: "every crate with a #[kani::proof] harness is run by a CI cargo kani that can fail",
        run: kani_coverage::run,
        self_test: kani_coverage::self_test,
    },
    Gate {
        name: lockfile_audit::NAME,
        about: "every committed Cargo.lock is audited for RustSec vulnerabilities (gale#534)",
        run: lockfile_audit::run,
        self_test: lockfile_audit::self_test,
    },
    Gate {
        name: lockfile_census::NAME,
        about: "every Cargo.toml and MODULE.bazel has a committed, current lock, or a listed reason (gale#534)",
        run: lockfile_census::run,
        self_test: lockfile_census::self_test,
    },
    Gate {
        name: object_freshness::NAME,
        about: "each committed object matches its recorded hash, inputs and toolchain (gale#506)",
        run: object_freshness::run,
        self_test: object_freshness::self_test,
    },
    Gate {
        name: object_rebuild::NAME,
        about: "every object recorded fresh is rebuilt on the pin into a scratch dir and equals the committed bytes (gale#506)",
        run: object_rebuild::run,
        self_test: object_rebuild::self_test,
    },
    Gate {
        name: peripheral_addresses::NAME,
        about: "every peripheral address the code uses comes from the AADL target model",
        run: peripheral_addresses::run,
        self_test: peripheral_addresses::self_test,
    },
    Gate {
        name: pin_agreement::NAME,
        about: "every workflow install of a tool the pinned layer ships, in any spelling, matches what varve.toml resolves; an unreadable install fails",
        run: pin_agreement::run,
        self_test: pin_agreement::self_test,
    },
    Gate {
        name: platform_decl::NAME,
        about: "every host port declares its protection level and trusted base, and the level matches its matched pair (REQ-ARCH-PLATFORM-DECL-001)",
        run: platform_decl::run,
        self_test: platform_decl::self_test,
    },
    Gate {
        name: published_trusted_base::NAME,
        about: "the published trusted-base.json is at the deployed SHA (needs --url URL or --file PATH, and --sha SHA; REQ-HONESTY-TCB-001)",
        run: published_trusted_base::run,
        self_test: published_trusted_base::self_test,
    },
    Gate {
        name: proof_completeness::NAME,
        about: "a Rocq proof that is merely STATED cannot pass as proven",
        run: proof_completeness::run,
        self_test: proof_completeness::self_test,
    },
    Gate {
        name: providers::NAME,
        about: "every gust:os provider still compiles against the current WIT",
        run: providers::run,
        self_test: providers::self_test,
    },
    Gate {
        name: renode_pin::NAME,
        about: "every Renode gale runs is the one pinned Renode (module, action, workflows agree)",
        run: renode_pin::run,
        self_test: renode_pin::self_test,
    },
    Gate {
        name: renode_targets::NAME,
        about: "every renode_test target defined is actually run by CI",
        run: renode_targets::run,
        self_test: renode_targets::self_test,
    },
    Gate {
        name: crate::two_tenant::NAME,
        about: "gust_two_tenant on Renode equals the recorded reference, two_tenant.expected (both arms)",
        run: crate::two_tenant::gate_run,
        self_test: crate::two_tenant::self_test,
    },
    Gate {
        name: retry_loops::NAME,
        about: "no CI retry loop can swallow its own failure",
        run: retry_loops::run,
        self_test: retry_loops::self_test,
    },
    Gate {
        name: rt1176_repl::NAME,
        about: "the RT1176 Renode platform places every peripheral at its generated target constant (gale#572)",
        run: rt1176_repl::run,
        self_test: rt1176_repl::self_test,
    },
    Gate {
        name: sieve_pin::NAME,
        about: "every sieve CI runs is the one pinned sieve, and the pin agrees with itself",
        run: sieve_pin::run,
        self_test: sieve_pin::self_test,
    },
    Gate {
        name: silicon_evidence::NAME,
        about: "silicon evidence a closed artifact relies on names the object bytes it ran, and they are the committed ones (gale#586)",
        run: silicon_evidence::run,
        self_test: silicon_evidence::self_test,
    },
    Gate {
        name: spec_cover::NAME,
        about: "every Kani harness has a kani::cover! and every precondition a witness, held to spec-cover.toml; --kani-log fails on an UNSATISFIABLE or UNREACHABLE cover",
        run: spec_cover::run,
        self_test: spec_cover::self_test,
    },
    Gate {
        name: target_reference::NAME,
        about: "every modelled peripheral base equals the pinned reference table (targets/reference)",
        run: target_reference::run,
        self_test: target_reference::self_test,
    },
    Gate {
        name: toolchain_pin::NAME,
        about: "rust-toolchain.toml and every CI toolchain name an exact or dated Rust, on a SHA-pinned action",
        run: toolchain_pin::run,
        self_test: toolchain_pin::self_test,
    },
    Gate {
        name: trust_ledger::NAME,
        about: "assumption spellings per file equal the committed ledger (v0.11.0 bet 3)",
        run: trust_ledger::run,
        self_test: trust_ledger::self_test,
    },
    Gate {
        name: trusted_base::NAME,
        about: "the honesty doc's trusted-base figures equal the source's (gale#467)",
        run: trusted_base::run,
        self_test: trusted_base::self_test,
    },
    Gate {
        name: v_closure::NAME,
        about: "a requirement's status and its verification agree through the links, both directions (gale#586)",
        run: v_closure::run,
        self_test: v_closure::self_test,
    },
    Gate {
        name: vacuous_lemmas::NAME,
        about: "no proof fn proves nothing (ratchet over a ledger, gale#462)",
        run: vacuous_lemmas::run,
        self_test: vacuous_lemmas::self_test,
    },
    Gate {
        name: verdict_words::NAME,
        about: "the two-tenant verdict words in the bare-metal image equal os/gust-verdict's (step 4, L1)",
        run: verdict_words::run,
        self_test: verdict_words::self_test,
    },
    Gate {
        name: verification_figures::NAME,
        about: "the verification figures README.md, AGENTS.md and CI job names state equal the tree (gale#586 item 11)",
        run: verification_figures::run,
        self_test: verification_figures::self_test,
    },
    Gate {
        name: verus_strip_wasm::NAME,
        about: "verus-strip as a WASI component is byte-identical to native (needs --native --wasm --runtime)",
        run: verus_strip_wasm::run,
        self_test: verus_strip_wasm::self_test,
    },
    Gate {
        name: wit_resolve::NAME,
        about: "generated WIT worlds resolve against the gust:hal seam",
        run: wit_resolve::run,
        self_test: wit_resolve::self_test,
    },
    Gate {
        name: moved_paths::NAME,
        about: "a directory moved in the rework leaves no live reference to its old path",
        run: moved_paths::run,
        self_test: moved_paths::self_test,
    },
    Gate {
        name: zephyr_module_archive::NAME,
        about: "the Zephyr module archive is reproducible, self-contained, and named",
        run: zephyr_module_archive::run,
        self_test: zephyr_module_archive::self_test,
    },
];

pub fn find(name: &str) -> Option<&'static Gate> {
    GATES.iter().find(|g| g.name == name)
}

