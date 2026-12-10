//! The RT1176 Renode platform places every peripheral and memory at the address
//! the generated target constants give it (gale#572).
//!
//! os/gust/renode-test/rt1176.repl is typed by hand (Renode reads only its own
//! format), so its addresses could drift from targets/rt1176.aadl, which the
//! target-reference gate holds to the vendor SVD and the devicetree. This gate
//! closes that last hop: repl -> targets/generated/gust_target_rt1176.rs.
//!
//! Rule, for every `name: Type @ sysbus 0xADDR` entry of the repl:
//!   * `lpspiN`, `lpuartN` must equal `LPSPIN_BASE`/`LPUARTN_BASE`, or the
//!     `periph::` constant of that name for an address-only instance;
//!   * `itcm`/`dtcm` must equal FLASH_BASE/SRAM_BASE (the model puts ITCM in the
//!     flash slot and DTCM in the sram slot) and their `size:` FLASH_LEN/SRAM_LEN;
//!   * `nvic` must be at the architectural 0xE000E000;
//!   * anything else must be on `UNMODELLED`, with its reason;
//! and every driver-claimed `*_BASE` the generated file has must appear in the
//! repl (a platform that silently lost an instance fails).
//!
//! Blind spots: only addresses and the two TCM sizes; the Renode model types,
//! IRQ numbers and the CPU type are not compared with anything.

use crate::verdict::Verdict;
use std::collections::BTreeMap;
use std::path::Path;

pub const NAME: &str = "rt1176-repl";

const REPL: &str = "os/gust/renode-test/rt1176.repl";
const GENERATED: &str = "targets/generated/gust_target_rt1176.rs";
const NVIC: u64 = 0xE000_E000;
/// Entries the target model does not carry yet, and why.
const UNMODELLED: &[(&str, &str)] = &[
    ("ocram", "OCRAM1+OCRAM2 as one window; the model declares the banks but has no board slot for them"),
    ("flexspi2", "a FlexSPI memory window from jess's platform; not in the target model"),
];

/// `pub const NAME: u32 = 0x....;` (and `usize`-free) constants, `periph::` ones
/// prefixed `periph::`.
pub fn generated_consts(rs: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let mut module = String::new();
    for l in rs.lines() {
        let t = l.trim();
        if let Some(m) = t.strip_prefix("pub mod ").and_then(|r| r.strip_suffix(" {")) {
            module = format!("{m}::");
            continue;
        }
        if t == "}" {
            module.clear();
            continue;
        }
        let Some(rest) = t.strip_prefix("pub const ") else { continue };
        let Some((name, val)) = rest.split_once(": u32 = ") else { continue };
        let v = val.trim_end_matches(';').replace('_', "");
        let n = match v.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => v.parse().ok(),
        };
        if let Some(n) = n {
            out.insert(format!("{module}{name}"), n);
        }
    }
    out
}

/// (name, address, size) of every `name: Type @ sysbus ADDR` entry.
pub fn repl_entries(repl: &str) -> Result<Vec<(String, u64, Option<u64>)>, String> {
    let mut out: Vec<(String, u64, Option<u64>)> = Vec::new();
    for (i, l) in repl.lines().enumerate() {
        let code = l.split("//").next().unwrap_or("");
        if code.trim().is_empty() {
            continue;
        }
        if code.starts_with(char::is_whitespace) {
            if let (Some(last), Some(sz)) = (out.last_mut(), code.trim().strip_prefix("size:")) {
                let sz = sz.trim();
                let v = sz.strip_prefix("0x").and_then(|h| u64::from_str_radix(h, 16).ok()).or_else(|| sz.parse().ok());
                last.2 = Some(v.ok_or_else(|| format!("line {}: unreadable size `{sz}`", i + 1))?);
            }
            continue;
        }
        let Some((name, rest)) = code.split_once(':') else { continue };
        let Some(at) = rest.split_once("@ sysbus ").map(|x| x.1.trim()) else { continue };
        let Some(h) = at.strip_prefix("0x") else {
            return Err(format!("line {}: `{}` is not at a hex sysbus address", i + 1, name.trim()));
        };
        let a = u64::from_str_radix(h.trim(), 16).map_err(|_| format!("line {}: bad address `{at}`", i + 1))?;
        out.push((name.trim().to_string(), a, None));
    }
    Ok(out)
}

pub fn judge(repl: &str, rs: &str) -> Result<(usize, Vec<String>), String> {
    let g = generated_consts(rs);
    let entries = repl_entries(repl)?;
    if entries.is_empty() {
        return Err("the repl places nothing -- the check would be vacuous".into());
    }
    let mut bad = Vec::new();
    let mut seen = Vec::new();
    let want = |k: &str| g.get(k).copied();
    for (name, addr, size) in &entries {
        let up = name.to_ascii_uppercase();
        let expect: Option<(String, u64, Option<(String, u64)>)> = if name == "nvic" {
            Some(("architectural NVIC".into(), NVIC, None))
        } else if name == "itcm" || name == "dtcm" {
            let (b, l) = if name == "itcm" { ("FLASH_BASE", "FLASH_LEN") } else { ("SRAM_BASE", "SRAM_LEN") };
            match (want(b), want(l)) {
                (Some(bv), Some(lv)) => Some((b.into(), bv, Some((l.into(), lv)))),
                _ => {
                    bad.push(format!("{name}: {GENERATED} has no {b}/{l}"));
                    continue;
                }
            }
        } else if let Some(v) = want(&format!("{up}_BASE")) {
            seen.push(format!("{up}_BASE"));
            Some((format!("{up}_BASE"), v, None))
        } else if let Some(v) = want(&format!("periph::{up}")) {
            Some((format!("periph::{up}"), v, None))
        } else {
            None
        };
        match expect {
            Some((k, v, len)) => {
                if *addr != v {
                    bad.push(format!("{name}: repl 0x{addr:08X} != {k} 0x{v:08X}"));
                }
                if let Some((lk, lv)) = len {
                    if *size != Some(lv) {
                        bad.push(format!("{name}: repl size {size:?} != {lk} {lv}"));
                    }
                }
            }
            None if UNMODELLED.iter().any(|(n, _)| n == name) => {}
            None => bad.push(format!("{name} @ 0x{addr:08X}: no generated constant and not on UNMODELLED")),
        }
    }
    for k in g.keys().filter(|k| !k.contains("::") && k.ends_with("_BASE") && *k != "FLASH_BASE" && *k != "SRAM_BASE") {
        if !seen.contains(k) {
            bad.push(format!("{k}: the target claims it and the repl does not place it"));
        }
    }
    Ok((entries.len(), bad))
}

pub fn run(repo: &Path, _t: Option<&str>) -> Verdict {
    let read = |p: &str| std::fs::read_to_string(repo.join(p)).map_err(|e| format!("{p}: {e}"));
    let (repl, rs) = match (read(REPL), read(GENERATED)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return Verdict::Refused(e),
    };
    match judge(&repl, &rs) {
        Err(e) => Verdict::Refused(e),
        Ok((n, bad)) if bad.is_empty() => Verdict::Pass(vec![format!("{n} repl entries agree with {GENERATED}"), "PASS".into()]),
        Ok((n, bad)) => {
            let mut l = vec![format!("{n} repl entries; FAIL: {} problem(s):", bad.len())];
            l.extend(bad.into_iter().map(|b| format!("  {b}")));
            Verdict::Fail(l)
        }
    }
}

pub fn self_test(repo: &Path, _t: Option<&str>) -> Verdict {
    let rs = "pub const FLASH_BASE: u32 = 0x0000_0000;\npub const FLASH_LEN: u32 = 262144;\npub const SRAM_BASE: u32 = 0x2000_0000;\npub const SRAM_LEN: u32 = 262144;\npub const LPSPI2_BASE: u32 = 0x4011_8000;\npub const LPUART6_BASE: u32 = 0x4009_0000;\npub mod periph {\n    pub const LPUART1: u32 = 0x4007_C000;\n}\n";
    let good = "nvic: IRQControllers.NVIC @ sysbus 0xE000E000\n    -> cpu@0\nitcm: Memory.MappedMemory @ sysbus 0x00000000\n    size: 0x40000\ndtcm: Memory.MappedMemory @ sysbus 0x20000000\n    size: 0x40000\nlpuart1: UART.NXP_LPUART @ sysbus 0x4007C000\nlpuart6: UART.NXP_LPUART @ sysbus 0x40090000 // x\nlpspi2: SPI.IMXRT_LPSPI @ sysbus 0x40118000\nocram: Memory.MappedMemory @ sysbus 0x20240000\n";
    let mut lines = Vec::new();
    let mut ok = true;
    let mut ck = |what: &str, got: bool| {
        ok &= got;
        lines.push(format!("{what}: {}", if got { "ok" } else { "WRONG" }));
    };
    let fails = |r: &str| matches!(judge(r, rs), Ok((_, b)) if !b.is_empty());
    ck("positive control: the agreeing platform passes", judge(good, rs) == Ok((7, vec![])));
    ck("PLANTED: lpspi2 shifted to 0x4011C000 fails", fails(&good.replace("0x40118000", "0x4011C000")));
    ck("PLANTED: lpuart6 shifted to 0x40094000 fails", fails(&good.replace("0x40090000", "0x40094000")));
    ck("an address-only lpuart1 moved fails", fails(&good.replace("0x4007C000", "0x40080000")));
    ck("ITCM resized fails", fails(&good.replacen("size: 0x40000", "size: 0x80000", 1)));
    ck("a dropped lpspi2 (claimed by the target) fails", fails(&good.replace("lpspi2: SPI.IMXRT_LPSPI @ sysbus 0x40118000\n", "")));
    ck("an entry with no constant and no reason fails", fails(&format!("{good}lpspi9: SPI.IMXRT_LPSPI @ sysbus 0x40200000\n")));
    ck("the NVIC moved fails", fails(&good.replace("0xE000E000", "0xE000E100")));
    ck("an empty repl is refused", judge("// nothing\n", rs).is_err());
    ck("a non-hex address is refused", judge("x: Memory.MappedMemory @ sysbus 4096\n", rs).is_err());
    // and on the committed tree, when it is there
    if repo.join(REPL).exists() {
        ck("the committed platform passes", matches!(run(repo, None), Verdict::Pass(_)));
    }
    if ok {
        lines.push("PASS".into());
        Verdict::Pass(lines)
    } else {
        lines.push("FAIL".into());
        Verdict::Fail(lines)
    }
}
