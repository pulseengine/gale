//! `cargo xtask import-rt1176 --svd FILE --zephyr DIR`: write the RT1176 reference
//! tables from two pinned, hash-checked sources (gale#572).
//!
//! targets/*.aadl stays authoritative; these tables are what
//! `cargo xtask check target-reference` holds it to. Two sources, imported
//! independently and compared here before anything is written:
//!
//!   * `rt1176.peripherals.tsv` -- every peripheral `<baseAddress>` of the vendor
//!     SVD for the CM7 core (`SVD_REPO`@`SVD_COMMIT`, `SVD_PATH`), checked against
//!     `SVD_SHA256` before it is read;
//!   * `rt1176.dts.tsv` -- every labelled devicetree node with a `reg` (base and
//!     size) in the SoC devicetree of the Zephyr tree at `DTS_COMMIT` (read as a
//!     data source; gale does not build it), each file checked against its
//!     recorded sha256.
//!
//! A name both sources carry must have the same base in both. A disagreement on
//! a peripheral a gale driver uses (`USED`) refuses the import; any other is
//! written into the dts table's header, and the gate refuses to let the model
//! carry that peripheral (it has two answers, so neither is a fact).
//!
//! The pinned fork carries no devicetree for the 6X-RT board, so the board table
//! (`rt1176.board.tsv`) comes from a THIRD source, the only board-level one: the
//! flight-stack board port `BOARD_REPO`@`BOARD_COMMIT` (four files, each
//! sha256-checked). It names the IMU domain-2 bus (LPSPI2), its chip select,
//! DRDY and power GPIOs (all board revisions must agree), and the LPUART6 pads of
//! the IO link, and the LPUART6 clock root and IO-link bit rate the port PROGRAMS
//! (not reset defaults). It is a port, not the schematic, and not observed on the unit.
//!
//! The previous importers are Python (targets/reference/import*.py); this one is
//! Rust because gale adds no new Python. Verdict logic stays here, not in shell.

use crate::sha256;
use std::collections::BTreeMap;
use std::path::Path;

pub const SVD_REPO: &str = "nxp-mcuxpresso/mcux-soc-svd";
pub const SVD_COMMIT: &str = "07e9a66cb56a1057d384731104be07f95aa984ab";
pub const SVD_PATH: &str = "MIMXRT1176/MIMXRT1176_cm7.xml";
/// git blob 8b2ca8a185ee0a89c61d2d0b5ac07e9512070b11 at `SVD_COMMIT`.
pub const SVD_SHA256: &str = "1a07f224ffc5eff2d4eb0d4227f1349c53368dcc710ea86c7ec002aed650c7bc";

pub const DTS_REPO: &str = "pulseengine/zephyr";
pub const DTS_COMMIT: &str = "9550d256a582f4a19bc5bee650310b29a606c64b";
/// The SoC devicetree the fork's RT1176 CM7 boards include, in include order
/// (nxp_rt1170_cm7.dtsi includes the other three), with each file's sha256.
pub const DTS_FILES: &[(&str, &str)] = &[
    ("dts/arm/nxp/imxrt/nxp_rt11xx.dtsi", "ce296ff1685cb7e275efd87e391f52aa6f831b5bc75ecfd32f4968057472e6df"),
    ("dts/arm/nxp/imxrt/nxp_rt11xx_cm7.dtsi", "b17a40000fb1e833df27733bb942d5e18f03728bcfb37f45688c8856bb39516c"),
    ("dts/arm/nxp/imxrt/nxp_rt1170.dtsi", "ec975bbed1f78d01fa87dc15bff0b72ce1692215185d4aeac641ae244e1d0280"),
    ("dts/arm/nxp/imxrt/nxp_rt1170_cm7.dtsi", "b9cedbc45528ff7102d44233bddf627428798579284ee66ae768222577e2f0dd"),
];

/// Peripherals whose base a gale driver uses on this part. A two-source
/// disagreement on any of them refuses the import (the lane's stop rule).
pub const USED: &[&str] = &["LPSPI1", "LPSPI2", "LPSPI3", "LPSPI4", "LPSPI5", "LPSPI6", "LPUART6"];

pub const PERIPHERALS: &str = "rt1176.peripherals.tsv";
pub const DTS: &str = "rt1176.dts.tsv";
pub const BOARD: &str = "rt1176.board.tsv";
const SUMS: &str = "SHA256SUMS";
const SUMS_HEAD: &str = "# sha256 of each reference table as its import script wrote it. Do not edit by hand.";

// ---------------------------------------------------------------- SVD

/// The text of the first `<tag>...</tag>` in `s`, trimmed.
fn tag<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let a = s.find(&open)? + open.len();
    let b = a + s[a..].find(&close)?;
    Some(s[a..b].trim())
}

/// SVD scaledNonNegativeInteger: `0x..`, `0X..` or decimal.
fn svd_int(t: &str) -> Option<u64> {
    let t = t.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => t.parse().ok(),
    }
}

/// Every top-level peripheral: (name, base). A `derivedFrom` peripheral states
/// its own name and base, which is all this reads. Peripherals are read from the
/// `<peripherals>` element only; each must carry a name and a base.
pub fn svd_peripherals(svd: &str) -> Result<Vec<(String, u64)>, String> {
    let start = svd.find("<peripherals>").ok_or("SVD has no <peripherals>")?;
    let end = svd.rfind("</peripherals>").ok_or("SVD has no </peripherals>")?;
    let body = &svd[start..end];
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("<peripheral") {
        // `<peripheral>` or `<peripheral derivedFrom=...>`, never `<peripherals>`.
        let after = &rest[i + "<peripheral".len()..];
        if !(after.starts_with('>') || after.starts_with(' ')) {
            rest = after;
            continue;
        }
        let close = after.find("</peripheral>").ok_or("unterminated <peripheral>")?;
        let p = &after[..close];
        // The peripheral's own <name> precedes its <registers>; a register's name never does.
        let head = &p[..p.find("<registers>").unwrap_or(p.len())];
        let name = tag(head, "name").ok_or("a peripheral without a <name>")?;
        let base = tag(head, "baseAddress")
            .and_then(svd_int)
            .ok_or_else(|| format!("peripheral {name}: no readable <baseAddress>"))?;
        if base > u32::MAX as u64 {
            return Err(format!("peripheral {name}: base 0x{base:X} is not a 32-bit address"));
        }
        out.push((name.to_string(), base));
        rest = &after[close..];
    }
    if out.is_empty() {
        return Err("SVD lists no peripheral".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------- devicetree

/// `0x1000`, `4096`, `DT_SIZE_K(256)`, `DT_SIZE_M(1)`.
fn dts_cell(t: &str) -> Option<u64> {
    let t = t.trim();
    if let Some(k) = t.strip_prefix("DT_SIZE_K(").and_then(|r| r.strip_suffix(')')) {
        return dts_cell(k).map(|v| v * 1024);
    }
    if let Some(m) = t.strip_prefix("DT_SIZE_M(").and_then(|r| r.strip_suffix(')')) {
        return dts_cell(m).map(|v| v * 1024 * 1024);
    }
    svd_int(t)
}

/// The cells of `<...>` split on whitespace, keeping `DT_SIZE_K(n)` whole.
fn cells(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

/// Every `label: name@unit { ... reg = <base size ...>; ... }` node: the label
/// upper-cased, the reg base and size. The `reg` read is the node's own (the
/// one before its first child node). A node whose unit address differs from
/// its reg base is an error -- the devicetree would be answering twice.
pub fn dts_nodes(text: &str) -> Result<Vec<(String, u64, u64)>, String> {
    let mut out = Vec::new();
    for (ln, line) in text.lines().enumerate() {
        let l = line.trim();
        let Some(brace) = l.strip_suffix('{') else { continue };
        let Some((label, node)) = brace.split_once(':') else { continue };
        let label = label.trim();
        let node = node.trim();
        if label.is_empty() || !label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            continue;
        }
        let Some((_, unit)) = node.split_once('@') else { continue };
        let Some(unit) = u64::from_str_radix(unit.trim(), 16).ok() else { continue };
        // The node's own properties: from the next line up to its first child or its end.
        let mut depth = 0i32;
        let mut reg = None;
        for prop in text.lines().skip(ln + 1) {
            let p = prop.trim();
            if depth == 0 && p.starts_with("reg = <") {
                let inner = p.trim_start_matches("reg = <");
                let inner = inner.split('>').next().unwrap_or("");
                let c = cells(inner);
                if c.len() == 1 {
                    break; // an address with no size (a cpu number, say) is not a window
                }
                let (Some(b), Some(sz)) = (c.first().and_then(|x| dts_cell(x)), c.get(1).and_then(|x| dts_cell(x))) else {
                    return Err(format!("line {}: {label}: unreadable reg `{p}`", ln + 1));
                };
                reg = Some((b, sz));
                break;
            }
            if p.ends_with('{') {
                depth += 1;
                if depth > 0 {
                    break; // a child node starts before any reg: this node has none of its own
                }
            }
            if p.starts_with("};") {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
        }
        if let Some((b, sz)) = reg {
            if b != unit {
                return Err(format!("line {}: {label}: unit address 0x{unit:X} != reg base 0x{b:X}", ln + 1));
            }
            out.push((label.to_ascii_uppercase(), b, sz));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- compare

/// Names in both tables whose bases differ: (name, svd, dts).
pub fn disagreements(svd: &BTreeMap<String, u64>, dts: &BTreeMap<String, (u64, u64)>) -> Vec<(String, u64, u64)> {
    svd.iter()
        .filter_map(|(n, &b)| dts.get(n).filter(|(d, _)| *d != b).map(|(d, _)| (n.clone(), b, *d)))
        .collect()
}

/// The decision, apart from I/O: build both tables' rows and refuse when a used
/// peripheral is missing from either source or the two disagree on it.
pub struct Tables {
    pub svd: BTreeMap<String, u64>,
    pub svd_zero: Vec<String>,
    pub dts: BTreeMap<String, (u64, u64)>,
    pub disagree: Vec<(String, u64, u64)>,
    pub agree: usize,
}

pub fn build(svd_text: &str, dts_texts: &[&str]) -> Result<Tables, String> {
    let mut svd = BTreeMap::new();
    let mut svd_zero = Vec::new();
    for (n, b) in svd_peripherals(svd_text)? {
        // A handful of analog sub-blocks are listed at baseAddress 0 (they are
        // register groups of another block, not bus slaves at 0). Recorded by name,
        // never as rows: address 0 is ITCM on the CM7.
        if b == 0 {
            svd_zero.push(n);
            continue;
        }
        if let Some(old) = svd.insert(n.clone(), b) {
            if old != b {
                return Err(format!("SVD lists {n} twice, at 0x{old:08X} and 0x{b:08X}"));
            }
        }
    }
    let mut dts: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for t in dts_texts {
        for (n, b, s) in dts_nodes(t)? {
            if let Some(old) = dts.insert(n.clone(), (b, s)) {
                if old != (b, s) {
                    return Err(format!("devicetree labels {n} twice, at 0x{:08X} and 0x{b:08X}", old.0));
                }
            }
        }
    }
    let disagree = disagreements(&svd, &dts);
    for u in USED {
        match (svd.get(*u), dts.get(*u)) {
            (None, _) => return Err(format!("{u}: a gale driver uses it, and the vendor SVD does not list it")),
            (_, None) => return Err(format!("{u}: a gale driver uses it, and the devicetree does not label it")),
            (Some(a), Some((b, _))) if a != b => {
                return Err(format!("{u}: the vendor SVD says 0x{a:08X}, the devicetree 0x{b:08X} -- STOP: two answers"))
            }
            _ => {}
        }
    }
    let agree = svd.keys().filter(|n| dts.contains_key(*n)).count() - disagree.len();
    Ok(Tables { svd, svd_zero, dts, disagree, agree })
}

pub fn render_peripherals(t: &Tables) -> String {
    let mut s = format!(
        "# MIMXRT1176 CM7 peripherals, from the vendor SVD {SVD_REPO}@{SVD_COMMIT} {SVD_PATH} (sha256 {SVD_SHA256}).\n\
         # Reference only: targets/*.aadl is authoritative; `cargo xtask check target-reference`\n\
         # cross-checks it. Regenerate with `cargo xtask import-rt1176`, never by hand.\n\
         # Not rows (baseAddress 0 in the SVD): {}.\n\
         # name\tbase\n",
        t.svd_zero.join(", ")
    );
    for (n, b) in &t.svd {
        s.push_str(&format!("{n}\t0x{b:08X}\n"));
    }
    s
}

pub fn render_dts(t: &Tables) -> String {
    let files: Vec<String> = DTS_FILES.iter().map(|(p, h)| format!("#   {p} (sha256 {h})")).collect();
    let mut s = format!(
        "# MIMXRT1176 CM7 devicetree nodes (label, reg base, reg size), from {DTS_REPO}@{DTS_COMMIT}:\n\
         {}\n\
         # The second source for targets/reference/rt1176.peripherals.tsv. {} name(s) in both agree.\n\
         # Disagreeing with the vendor SVD (the model may not carry these): {}.\n\
         # Regenerate with `cargo xtask import-rt1176`, never by hand.\n\
         # name\tbase\tsize\n",
        files.join("\n"),
        t.agree,
        if t.disagree.is_empty() {
            "none".to_string()
        } else {
            t.disagree.iter().map(|(n, a, b)| format!("{n} (SVD 0x{a:08X}, devicetree 0x{b:08X})")).collect::<Vec<_>>().join("; ")
        }
    );
    for (n, (b, z)) in &t.dts {
        s.push_str(&format!("{n}\t0x{b:08X}\t0x{z:X}\n"));
    }
    s
}

// ---------------------------------------------------------------- board (third source)

pub const BOARD_REPO: &str = "PX4/PX4-Autopilot";
pub const BOARD_COMMIT: &str = "1d85a376f94a7b3ea64b5a6cbde1ac97e546fa32";
/// (path, git blob, sha256) of the flight-stack board port files read.
pub const BOARD_FILES: &[(&str, &str, &str)] = &[
    ("boards/px4/fmu-v6xrt/src/spi.cpp", "01abdfb8c960cf7463d39cc35885b82492600146", "ff65de03d0c435606afc6fcc1e9cca753bad09b9f15bb76fe69b9b9f8585b12b"),
    ("boards/px4/fmu-v6xrt/nuttx-config/include/board.h", "66407c437066b413cea04c086d63d4017d2fec50", "9ceac16bc10d08ffdbd3a246d694bddeea76b4623ff7ca22a17d5cfe6b6181c3"),
    ("boards/px4/fmu-v6xrt/src/board_config.h", "bc4deced7847c1b5b100e0c0ce6ccd4185eea2c6", "b029e18c3db79dcf6f82ea2f1ebbc38a74494d4cd29cdcda05efdba8df6febeb"),
    ("boards/px4/fmu-v6xrt/src/imxrt_clockconfig.c", "3223d585aa76523bd50e13a2300c0e44c001f020", "548e1f92d9181ed763f9939fa82178396109bd6eb0a63b96f010f01476c90342"),
];

/// The IMU domain-2 bus as the board port states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imu2 {
    pub revisions: usize,
    /// (GPIO instance, pin, pad) for CS, DRDY and the sensor power enable.
    pub cs: (u32, u32, String),
    pub drdy: (u32, u32, String),
    pub power: (u32, u32, String),
}

/// `GPIO::PortN, GPIO::PinM` -> (N, M), from the first occurrence after `key`.
fn port_pin(s: &str, key: &str) -> Option<(u32, u32)> {
    let r = &s[s.find(key)? + key.len()..];
    let p = r.split("GPIO::Port").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
    let n = r.split("GPIO::Pin").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
    Some((p, n))
}

/// The pad written just before `GPIOn_IOmm` in a comment, checked to name the
/// same GPIO as the code: "GPIO_AD_25 GPIO3_IO24" -> GPIO_AD_25 for (3, 24).
fn pad_for(comment: &str, gpio: (u32, u32)) -> Result<String, String> {
    let tag = format!("GPIO{}_IO{:02}", gpio.0, gpio.1);
    let words: Vec<&str> = comment.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    let i = words.iter().position(|w| *w == tag).ok_or_else(|| format!("no `{tag}` in the comment `{}`", comment.trim()))?;
    // the pad is the GPIO_* word next to the tag (before it, or after it for the power line)
    let near = [i.checked_sub(1).map(|j| words[j]), words.get(i + 1).copied()];
    near.into_iter()
        .flatten()
        .find(|w| w.starts_with("GPIO_") && !w.contains("_IO"))
        .map(String::from)
        .ok_or_else(|| format!("no pad next to `{tag}` in `{}`", comment.trim()))
}

/// Every `initSPIBus(SPI::Bus::LPSPI2, ...)` block (one per board revision);
/// they must all agree on CS, DRDY and power. The IMU part is not read: it
/// differs between revisions.
pub fn imu2(spi_cpp: &str) -> Result<Imu2, String> {
    let mut found: Vec<Imu2> = Vec::new();
    for blk in spi_cpp.split("initSPIBus(SPI::Bus::LPSPI2, {").skip(1) {
        // The bus block ends at the line that closes the device list: `}, {power}),`.
        let end = blk
            .match_indices('\n')
            .map(|(i, _)| i + 1)
            .find(|&i| blk[i..].trim_start().starts_with("}, {"))
            .ok_or("unterminated LPSPI2 bus block")?;
        let (dev, tail) = blk.split_at(end);
        let tail_line = tail.lines().next().unwrap_or("");
        let cs = port_pin(dev, "SPI::CS{").ok_or("LPSPI2: no SPI::CS{GPIO::PortN, GPIO::PinM}")?;
        let drdy = port_pin(dev, "SPI::DRDY{").ok_or("LPSPI2: no SPI::DRDY{...}")?;
        let power = port_pin(tail_line, "}, {").ok_or("LPSPI2: no power GPIO after the device list")?;
        let dev_comment = dev.split("/*").nth(1).and_then(|c| c.split("*/").next()).ok_or("LPSPI2: no pad comment")?;
        let pow_comment = tail_line.split("//").nth(1).ok_or("LPSPI2: no power pad comment")?;
        if dev.matches("initSPIDevice(").count() != 1 {
            return Err("LPSPI2: expected exactly one device on the bus".into());
        }
        found.push(Imu2 {
            revisions: 0,
            cs: (cs.0, cs.1, pad_for(dev_comment, cs)?),
            drdy: (drdy.0, drdy.1, pad_for(dev_comment, drdy)?),
            power: (power.0, power.1, pad_for(pow_comment, power)?),
        });
    }
    let first = found.first().cloned().ok_or("spi.cpp has no LPSPI2 bus")?;
    if let Some(d) = found.iter().find(|f| **f != first) {
        return Err(format!("LPSPI2 differs between board revisions: {first:?} vs {d:?} -- STOP"));
    }
    Ok(Imu2 { revisions: found.len(), ..first })
}

/// The pad in the trailing comment of `#define <name> ...`.
fn define_pad(board_h: &str, name: &str) -> Result<String, String> {
    let l = board_h
        .lines()
        .find(|l| l.split_whitespace().take(2).collect::<Vec<_>>() == ["#define", name])
        .ok_or_else(|| format!("board.h: no `#define {name}`"))?;
    l.split("/*").nth(1)
        .and_then(|c| c.split("*/").next())
        .and_then(|c| c.split_whitespace().last())
        .filter(|w| w.starts_with("GPIO_"))
        .map(String::from)
        .ok_or_else(|| format!("board.h: `{name}` has no pad comment"))
}

pub struct Board {
    pub imu2: Imu2,
    pub io_tx: String,
    pub io_rx: String,
    /// The LPUART6 clock root the port programs: (Hz, divider, 1-based first and last line).
    pub io_clk: (u32, u32, usize, usize),
    /// The IO link's bit rate and its 1-based line in board_config.h.
    pub io_baud: (u32, usize),
}

/// The `.lpuart6_clk_root` block of imxrt_clockconfig.c: its divider from code,
/// its mux checked to be SYS_PLL2, and its frequency from the `/* 528 / N = MMhz */`
/// comment, checked to equal 528 / N exactly. (528 MHz for SYS_PLL2 is the port's
/// comment, not code: recorded as such.)
pub fn lpuart6_clock(clockconfig_c: &str) -> Result<(u32, u32, usize, usize), String> {
    let lines: Vec<&str> = clockconfig_c.lines().collect();
    let start = lines.iter().position(|l| l.trim_start().starts_with(".lpuart6_clk_root")).ok_or("clockconfig: no .lpuart6_clk_root")?;
    let end = (start..lines.len()).find(|&i| lines[i].trim() == "},").ok_or("clockconfig: unterminated .lpuart6_clk_root")?;
    let field = |k: &str| -> Option<&str> {
        lines[start..=end].iter().find_map(|l| {
            let t = l.trim();
            t.strip_prefix(k).map(|r| r.trim().trim_start_matches('=').trim().trim_end_matches(',').trim())
        })
    };
    let div: u32 = field(".div").and_then(|v| v.parse().ok()).ok_or("clockconfig: .lpuart6_clk_root has no numeric .div")?;
    let mux = field(".mux").ok_or("clockconfig: .lpuart6_clk_root has no .mux")?;
    if mux != "LPUART6_CLK_ROOT_SYS_PLL2_CLK" {
        return Err(format!("clockconfig: LPUART6 mux is {mux}, not SYS_PLL2 -- STOP"));
    }
    if field(".enable") != Some("1") {
        return Err("clockconfig: .lpuart6_clk_root is not enabled -- STOP".into());
    }
    let comment = lines[start].split("/*").nth(1).and_then(|c| c.split("*/").next()).ok_or("clockconfig: no frequency comment")?;
    let nums: Vec<u32> = comment.split(|c: char| !c.is_ascii_digit()).filter_map(|w| w.parse().ok()).collect();
    match nums.as_slice() {
        [pll, d, mhz] if *d == div && pll % div == 0 && pll / div == *mhz => Ok((mhz * 1_000_000, div, start + 1, end + 1)),
        _ => Err(format!("clockconfig: comment `{}` is not `PLL / {div} = MHz` with an exact quotient -- STOP", comment.trim())),
    }
}

/// `#define PX4IO_SERIAL_BITRATE <n>` and its 1-based line.
pub fn io_bitrate(board_config_h: &str) -> Result<(u32, usize), String> {
    board_config_h
        .lines()
        .enumerate()
        .find(|(_, l)| l.split_whitespace().nth(1) == Some("PX4IO_SERIAL_BITRATE"))
        .and_then(|(i, l)| l.split_whitespace().nth(2).and_then(|v| v.parse().ok()).map(|v| (v, i + 1)))
        .ok_or_else(|| "board_config.h: no numeric PX4IO_SERIAL_BITRATE".to_string())
}

pub fn board(spi_cpp: &str, board_h: &str, board_config_h: &str, clockconfig_c: &str) -> Result<Board, String> {
    // The IO link is PX4IO's serial port, and that port is LPUART6.
    let base = board_config_h
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some("PX4IO_SERIAL_BASE"))
        .and_then(|l| l.split_whitespace().nth(2))
        .ok_or("board_config.h: no PX4IO_SERIAL_BASE")?;
    if base != "IMXRT_LPUART6_BASE" {
        return Err(format!("board_config.h: PX4IO_SERIAL_BASE is {base}, not IMXRT_LPUART6_BASE -- STOP"));
    }
    Ok(Board {
        imu2: imu2(spi_cpp)?,
        io_tx: define_pad(board_h, "GPIO_LPUART6_TX")?,
        io_rx: define_pad(board_h, "GPIO_LPUART6_RX")?,
        io_clk: lpuart6_clock(clockconfig_c)?,
        io_baud: io_bitrate(board_config_h)?,
    })
}

pub fn render_board(b: &Board) -> String {
    let files: Vec<String> = BOARD_FILES.iter().map(|(p, blob, h)| format!("#   {p} (blob {blob}, sha256 {h})")).collect();
    let i = &b.imu2;
    format!(
        "# 6X-RT board facts, the THIRD source and the only board-level one: {BOARD_REPO}@{BOARD_COMMIT}\n\
         {}\n\
         # CAVEAT: a flight-stack board port, not the schematic, and not observed on the unit.\n\
         # The pinned {DTS_REPO}@{DTS_COMMIT} has no devicetree for this board.\n\
         # IMU domain 2: the same bus, chip select, DRDY and power GPIO in all {} board revisions\n\
         # of the port; the IMU part differs by revision and is not recorded. Its chip select is\n\
         # a GPIO, not an LPSPI PCS. The IO link is PX4IO's serial port (PX4IO_SERIAL_BASE).\n\
         # GPIO rows: GPIO instance, pin, pad. Regenerate with `cargo xtask import-rt1176`.\n\
         # clock/baud rows (link, value, how, source path:lines): WHAT THE PORT PROGRAMS, not a\n\
         # reset default; they hold only if gale's clock bring-up programs the same mux/div.\n\
         # The clock is SYS_PLL2 / div; SYS_PLL2 = 528 MHz is the port's comment, not its code.\n\
         # kind\tname\ta\tb\tc\n\
         spi_bus\timu2\tLPSPI2\t-\t-\n\
         gpio\timu2_cs\t{}\t{}\t{}\n\
         gpio\timu2_drdy\t{}\t{}\t{}\n\
         gpio\timu2_power\t{}\t{}\t{}\n\
         uart_link\tio_link\tLPUART6\t{}\t{}\n\
         clock\tio_link\t{}\tSYS_PLL2/{}\t{}:{}-{}\n\
         baud\tio_link\t{}\t-\t{}:{}\n",
        files.join("\n"),
        i.revisions,
        i.cs.0, i.cs.1, i.cs.2,
        i.drdy.0, i.drdy.1, i.drdy.2,
        i.power.0, i.power.1, i.power.2,
        b.io_tx, b.io_rx,
        b.io_clk.0, b.io_clk.1, BOARD_FILES[3].0, b.io_clk.2, b.io_clk.3,
        b.io_baud.0, BOARD_FILES[2].0, b.io_baud.1,
    )
}

/// The names the dts table's header records as disagreeing with the SVD.
pub fn recorded_disagreements(dts_table: &str) -> Vec<String> {
    let Some(line) = dts_table.lines().find(|l| l.starts_with("# Disagreeing with the vendor SVD")) else {
        return Vec::new();
    };
    let list = line.split_once(':').map(|x| x.1).unwrap_or("").trim().trim_end_matches('.');
    if list == "none" {
        return Vec::new();
    }
    list.split("; ").filter_map(|e| e.split_whitespace().next()).map(String::from).collect()
}

/// `name<TAB>0xBASE<TAB>0xSIZE` rows; `#` lines are comments.
pub fn parse_dts_table(tsv: &str) -> Result<BTreeMap<String, (u64, u64)>, String> {
    let mut out = BTreeMap::new();
    for (i, line) in tsv.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let hex = |s: &str| s.trim().strip_prefix("0x").and_then(|h| u64::from_str_radix(h, 16).ok());
        match (f.len(), f.get(1).and_then(|s| hex(s)), f.get(2).and_then(|s| hex(s))) {
            (3, Some(b), Some(z)) => {
                out.insert(f[0].trim().to_string(), (b, z));
            }
            _ => return Err(format!("line {}: expected `name<TAB>0xBASE<TAB>0xSIZE`", i + 1)),
        }
    }
    Ok(out)
}

/// Rewrite SHA256SUMS with fresh digests for `names`, keeping every other line.
fn record_digests(dir: &Path, names: &[&str]) -> Result<(), String> {
    let p = dir.join(SUMS);
    let mut lines: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(t) = std::fs::read_to_string(&p) {
        for l in t.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
            let (h, n) = l.split_once(char::is_whitespace).ok_or_else(|| format!("{SUMS}: malformed line `{l}`"))?;
            lines.insert(n.trim().to_string(), h.to_string());
        }
    }
    for n in names {
        let b = std::fs::read(dir.join(n)).map_err(|e| format!("{n}: {e}"))?;
        lines.insert(n.to_string(), sha256::hex(&b));
    }
    let mut s = format!("{SUMS_HEAD}\n");
    for (n, h) in &lines {
        s.push_str(&format!("{h}  {n}\n"));
    }
    std::fs::write(&p, s).map_err(|e| format!("{}: {e}", p.display()))
}

fn read_pinned(path: &Path, want: &str) -> Result<String, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let got = sha256::hex(&b);
    if got != want {
        return Err(format!("{}: sha256 {got} != pinned {want} -- not the pinned source", path.display()));
    }
    String::from_utf8(b).map_err(|_| format!("{}: not UTF-8", path.display()))
}

pub fn main(repo: &Path, args: &[String]) -> i32 {
    let mut svd = None;
    let mut zephyr = None;
    let mut px4 = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--svd" => svd = it.next().cloned(),
            "--zephyr" => zephyr = it.next().cloned(),
            "--px4" => px4 = it.next().cloned(),
            other => {
                eprintln!("import-rt1176: unknown argument `{other}`\nusage: cargo xtask import-rt1176 --svd <{SVD_PATH} at {SVD_COMMIT}> --zephyr <checkout of {DTS_REPO}@{DTS_COMMIT}> --px4 <checkout of {BOARD_REPO}@{BOARD_COMMIT}>");
                return 2;
            }
        }
    }
    let (Some(svd), Some(zephyr), Some(px4)) = (svd, zephyr, px4) else {
        eprintln!("import-rt1176: --svd FILE, --zephyr DIR and --px4 DIR are all required");
        return 2;
    };
    let run = || -> Result<(Tables, Board), String> {
        let svd_text = read_pinned(Path::new(&svd), SVD_SHA256)?;
        let mut dts = Vec::new();
        for (p, h) in DTS_FILES {
            dts.push(read_pinned(&Path::new(&zephyr).join(p), h)?);
        }
        let refs: Vec<&str> = dts.iter().map(String::as_str).collect();
        let t = build(&svd_text, &refs)?;
        let mut f = Vec::new();
        for (p, _, h) in BOARD_FILES {
            f.push(read_pinned(&Path::new(&px4).join(p), h)?);
        }
        Ok((t, board(&f[0], &f[1], &f[2], &f[3])?))
    };
    let (t, b) = match run() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("import-rt1176: REFUSED: {e}");
            return 1;
        }
    };
    let dir = repo.join("targets/reference");
    let w = |n: &str, s: String| std::fs::write(dir.join(n), s).map_err(|e| format!("{n}: {e}"));
    if let Err(e) = w(PERIPHERALS, render_peripherals(&t))
        .and_then(|_| w(DTS, render_dts(&t)))
        .and_then(|_| w(BOARD, render_board(&b)))
        .and_then(|_| record_digests(&dir, &[BOARD, DTS, PERIPHERALS]))
    {
        eprintln!("import-rt1176: {e}");
        return 3;
    }
    println!(
        "import-rt1176: {} SVD peripherals ({} at base 0, not rows), {} devicetree nodes; {} name(s) in both agree, {} disagree{}",
        t.svd.len(),
        t.svd_zero.len(),
        t.dts.len(),
        t.agree,
        t.disagree.len(),
        if t.disagree.is_empty() { String::new() } else { format!(": {:?}", t.disagree.iter().map(|d| &d.0).collect::<Vec<_>>()) }
    );
    for u in USED {
        println!("  {u}\t0x{:08X}\tboth sources", t.svd[*u]);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVD: &str = "<device><peripherals>\
        <peripheral><name>LPUART1</name><baseAddress>0x4007C000</baseAddress><registers><register><name>BAUD</name></register></registers></peripheral>\
        <peripheral derivedFrom=\"LPUART1\"><name>LPUART6</name><baseAddress>0x40090000</baseAddress></peripheral>\
        <peripheral><name>AUDIO_PLL</name><baseAddress>0</baseAddress></peripheral>\
        </peripherals></device>";

    #[test]
    fn svd_reads_names_bases_and_derived() {
        let p = svd_peripherals(SVD).unwrap();
        assert_eq!(p, vec![("LPUART1".into(), 0x4007_C000), ("LPUART6".into(), 0x4009_0000), ("AUDIO_PLL".into(), 0)]);
    }

    #[test]
    fn dts_reads_own_reg_not_childs() {
        let t = "\t\tlpuart6: uart@40090000 {\n\t\t\tcompatible = \"x\";\n\t\t\treg = <0x40090000 0x4000>;\n\t\t};\n\
                 \t\tocram: ocram@20200000 {\n\t\t\treg = <0x20200000 DT_SIZE_K(256)>;\n\t\t\tsub: sub@20200000 {\n\t\t\t\treg = <0x20200000 DT_SIZE_K(128)>;\n\t\t\t};\n\t\t};\n";
        let n = dts_nodes(t).unwrap();
        assert_eq!(n, vec![("LPUART6".into(), 0x4009_0000, 0x4000), ("OCRAM".into(), 0x2020_0000, 0x40000), ("SUB".into(), 0x2020_0000, 0x20000)]);
    }

    #[test]
    fn dts_unit_address_mismatch_is_an_error() {
        assert!(dts_nodes("x: y@40090000 {\nreg = <0x40094000 0x4000>;\n};\n").is_err());
    }

    fn dts_for(lpuart6: &str) -> String {
        let mut s = String::new();
        for (l, a) in [("lpspi1", "40114000"), ("lpspi2", "40118000"), ("lpspi3", "4011c000"), ("lpspi4", "40120000"), ("lpspi5", "40c2c000"), ("lpspi6", "40c30000"), ("lpuart6", lpuart6)] {
            s.push_str(&format!("{l}: n@{a} {{\nreg = <0x{a} 0x4000>;\n}};\n"));
        }
        s
    }

    fn svd_full() -> String {
        let mut s = String::from("<peripherals>");
        for (n, a) in [("LPSPI1", "0x40114000"), ("LPSPI2", "0x40118000"), ("LPSPI3", "0x4011C000"), ("LPSPI4", "0x40120000"), ("LPSPI5", "0x40C2C000"), ("LPSPI6", "0x40C30000"), ("LPUART6", "0x40090000")] {
            s.push_str(&format!("<peripheral><name>{n}</name><baseAddress>{a}</baseAddress></peripheral>"));
        }
        s.push_str("</peripherals>");
        s
    }

    #[test]
    fn agreeing_sources_build() {
        let t = build(&svd_full(), &[&dts_for("40090000")]).unwrap();
        assert_eq!(t.agree, 7);
        assert!(t.disagree.is_empty());
    }

    #[test]
    fn planted_shifted_lpuart6_in_one_source_refuses() {
        let e = build(&svd_full(), &[&dts_for("40094000")]).err().unwrap();
        assert!(e.contains("LPUART6") && e.contains("STOP"), "{e}");
    }

    #[test]
    fn used_peripheral_missing_from_a_source_refuses() {
        let svd = svd_full().replace("<peripheral><name>LPSPI2</name><baseAddress>0x40118000</baseAddress></peripheral>", "");
        assert!(build(&svd, &[&dts_for("40090000")]).is_err());
    }

    const SPI: &str = "\tinitSPIFmumID(V6XRT_0, {\n\
        \t\tinitSPIBus(SPI::Bus::LPSPI2, {\n\
        \t\t\tinitSPIDevice(DRV_IMU_DEVTYPE_ICM42688P, SPI::CS{GPIO::Port3, GPIO::Pin24}, SPI::DRDY{GPIO::Port2, GPIO::Pin7}), /* GPIO_AD_25 GPIO3_IO24, GPIO_EMC_B1_39 GPIO2_IO07 */\n\
        \t\t}, {GPIO::Port1, GPIO::Pin22}), // Power GPIO_EMC_B1_22  GPIO1_IO22\n\
        \tinitSPIFmumID(V6XRT_2, {\n\
        \t\tinitSPIBus(SPI::Bus::LPSPI2, {\n\
        \t\t\tinitSPIDevice(DRV_IMU_DEVTYPE_ICM45686, SPI::CS{GPIO::Port3, GPIO::Pin24}, SPI::DRDY{GPIO::Port2, GPIO::Pin7}), /* GPIO_AD_25 GPIO3_IO24, GPIO_EMC_B1_39 GPIO2_IO07 */\n\
        \t\t}, {GPIO::Port1, GPIO::Pin22}), // Power GPIO_EMC_B1_22  GPIO1_IO22\n";
    const BOARD_H: &str = "#define GPIO_LPUART6_RX  (X|PADMUX_SION)     /* UART6_RX_FROM_IO__NC GPIO_EMC_B1_41 */\n\
        #define GPIO_LPUART6_TX  (Y)                 /* UART6_TX_TO_IO__RC_INPUT GPIO_EMC_B1_40 */\n";
    const CFG_H: &str = "#define PX4IO_SERIAL_BASE              IMXRT_LPUART6_BASE\n\
        #define PX4IO_SERIAL_BITRATE           1500000               /* max */\n";
    const CLK_C: &str = "\t\t.lpuart5_clk_root = /* 528 / 11 = 48Mhz */\n\
        \t\t{\n\
        \t\t\t.enable        = 1,\n\
        \t\t\t.div           = 11,\n\
        \t\t\t.mux           = LPUART5_CLK_ROOT_SYS_PLL2_CLK,\n\
        \t\t},\n\
        \t\t.lpuart6_clk_root = /* 528 / 11 = 48Mhz */\n\
        \t\t{\n\
        \t\t\t.enable        = 1,\n\
        \t\t\t.div           = 11,\n\
        \t\t\t.mux           = LPUART6_CLK_ROOT_SYS_PLL2_CLK,\n\
        \t\t},\n";

    #[test]
    fn lpuart6_clock_and_io_bitrate_read_from_the_port() {
        assert_eq!(lpuart6_clock(CLK_C), Ok((48_000_000, 11, 7, 12)));
        assert_eq!(io_bitrate(CFG_H), Ok((1_500_000, 2)));
        let r = render_board(&board(SPI, BOARD_H, CFG_H, CLK_C).unwrap());
        assert!(r.contains("clock\tio_link\t48000000\tSYS_PLL2/11\tboards/px4/fmu-v6xrt/src/imxrt_clockconfig.c:7-12\n"), "{r}");
        assert!(r.contains("baud\tio_link\t1500000\t-\tboards/px4/fmu-v6xrt/src/board_config.h:2\n"), "{r}");
    }

    #[test]
    fn planted_lpuart6_divider_disagreeing_with_its_comment_refuses() {
        // the LPUART6 block's .div changed to 12 while the comment still says 528 / 11
        let i = CLK_C.find(".lpuart6_clk_root").unwrap();
        let bad = format!("{}{}", &CLK_C[..i], CLK_C[i..].replacen("= 11,", "= 12,", 1));
        assert!(lpuart6_clock(&bad).is_err());
    }

    #[test]
    fn planted_lpuart6_on_another_mux_refuses() {
        assert!(lpuart6_clock(&CLK_C.replace("LPUART6_CLK_ROOT_SYS_PLL2_CLK", "LPUART6_CLK_ROOT_OSC_RC_48M_DIV2")).is_err());
    }

    #[test]
    fn board_port_rows_read_from_the_port() {
        let b = board(SPI, BOARD_H, CFG_H, CLK_C).unwrap();
        assert_eq!(b.imu2.revisions, 2);
        assert_eq!(b.imu2.cs, (3, 24, "GPIO_AD_25".into()));
        assert_eq!(b.imu2.drdy, (2, 7, "GPIO_EMC_B1_39".into()));
        assert_eq!(b.imu2.power, (1, 22, "GPIO_EMC_B1_22".into()));
        assert_eq!((b.io_tx.as_str(), b.io_rx.as_str()), ("GPIO_EMC_B1_40", "GPIO_EMC_B1_41"));
        let r = render_board(&b);
        assert!(r.contains("gpio\timu2_cs\t3\t24\tGPIO_AD_25\n") && r.contains("uart_link\tio_link\tLPUART6\tGPIO_EMC_B1_40\tGPIO_EMC_B1_41\n"));
    }

    #[test]
    fn planted_board_revisions_disagreeing_on_cs_refuses() {
        let bad = SPI.replacen("SPI::CS{GPIO::Port3, GPIO::Pin24}", "SPI::CS{GPIO::Port3, GPIO::Pin25}", 1).replacen("GPIO3_IO24", "GPIO3_IO25", 1);
        assert!(board(&bad, BOARD_H, CFG_H, CLK_C).err().unwrap().contains("STOP"));
    }

    #[test]
    fn planted_comment_naming_another_gpio_refuses() {
        let bad = SPI.replace("GPIO_AD_25 GPIO3_IO24", "GPIO_AD_25 GPIO3_IO23");
        assert!(board(&bad, BOARD_H, CFG_H, CLK_C).is_err());
    }

    #[test]
    fn planted_px4io_on_another_uart_refuses() {
        assert!(board(SPI, BOARD_H, &CFG_H.replace("LPUART6", "LPUART5"), CLK_C).is_err());
    }

    #[test]
    fn dts_table_round_trips_and_records_disagreements() {
        let mut t = build(&svd_full(), &[&dts_for("40090000")]).unwrap();
        t.disagree.push(("IOMUXC_LPSR_GPR".into(), 0x40C0_C000, 0x40C0_8000));
        let r = render_dts(&t);
        assert_eq!(parse_dts_table(&r).unwrap().len(), 7);
        assert_eq!(recorded_disagreements(&r), vec!["IOMUXC_LPSR_GPR".to_string()]);
        t.disagree.clear();
        assert!(recorded_disagreements(&render_dts(&t)).is_empty());
    }
}
