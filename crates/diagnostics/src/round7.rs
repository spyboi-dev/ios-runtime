//! Diagnostics round 7 (Milestone 92): crash
//! symbolication with ASLR slide correction over a
//! binary image list matched to dSYMs by UUID and
//! architecture, and disk-write accounting with
//! per-subsystem sliding-window budgets. Round 4
//! symbolicated against symbols embedded in the
//! image list; this round separates the loaded
//! images from their dSYM symbol tables the way a
//! crash reporter does, so a UUID mismatch is a
//! named outcome instead of a silent wrong answer.

use std::collections::HashMap;

use crate::crash::CrashReport;

// ---------------------------------------------------------------------
// UUID helpers
// ---------------------------------------------------------------------

/// Parse a Mach-O UUID: hyphenated
/// (`XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX`) or
/// plain 32-digit hex, case-insensitive.
pub fn parse_uuid7(text: &str) -> Option<[u8; 16]> {
    let text = text.trim();
    let hex: String = if text.contains('-') {
        let groups: Vec<&str> = text.split('-').collect();
        let widths = [8usize, 4, 4, 4, 12];
        if groups.len() != widths.len()
            || groups
                .iter()
                .zip(widths.iter())
                .any(|(group, width)| group.len() != *width)
        {
            return None;
        }
        groups.concat()
    } else {
        text.to_string()
    };
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut uuid = [0u8; 16];
    for (index, byte) in uuid.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(uuid)
}

/// Format a UUID in canonical hyphenated uppercase.
pub fn format_uuid7(uuid: &[u8; 16]) -> String {
    let hex: String = uuid.iter().map(|byte| format!("{byte:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

// ---------------------------------------------------------------------
// Binary images and dSYMs
// ---------------------------------------------------------------------

/// One loaded binary image: where it preferred to
/// load (`preferred_base`), where it actually landed
/// (`load_base`), and the UUID/architecture pair
/// that identifies its dSYM slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryImage7 {
    pub name: String,
    pub uuid: [u8; 16],
    pub preferred_base: u64,
    pub load_base: u64,
    pub size: u64,
    pub arch: String,
}

impl BinaryImage7 {
    pub fn new7(
        name: &str,
        uuid: [u8; 16],
        preferred_base: u64,
        load_base: u64,
        size: u64,
        arch: &str,
    ) -> Self {
        Self {
            name: name.to_string(),
            uuid,
            preferred_base,
            load_base,
            size,
            arch: arch.to_string(),
        }
    }

    /// ASLR slide: `load_base - preferred_base`,
    /// signed so an image loaded below its preferred
    /// base reports a negative slide.
    pub fn slide7(&self) -> i64 {
        self.load_base.wrapping_sub(self.preferred_base) as i64
    }

    /// Whether a runtime address falls inside the
    /// image's loaded range `[load_base, load_base +
    /// size)`.
    pub fn contains_runtime7(&self, addr: u64) -> bool {
        addr >= self.load_base && addr < self.load_base.saturating_add(self.size)
    }

    /// Convert a runtime address to the image's
    /// preferred-layout (file) address by removing
    /// the slide. Only addresses inside the loaded
    /// image convert.
    pub fn to_file_address7(&self, addr: u64) -> Option<u64> {
        if !self.contains_runtime7(addr) {
            return None;
        }
        Some(self.preferred_base.wrapping_add(addr - self.load_base))
    }
}

/// One symbol in a dSYM, at a preferred-layout
/// address. A `size` of 0 means the symbol extends
/// to the next symbol; a sized symbol covers only
/// `[file_address, file_address + size)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEntry7 {
    pub file_address: u64,
    pub size: u64,
    pub name: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

impl SymbolEntry7 {
    pub fn new7(
        file_address: u64,
        size: u64,
        name: &str,
        file: Option<String>,
        line: Option<u32>,
    ) -> Self {
        Self {
            file_address,
            size,
            name: name.to_string(),
            file,
            line,
        }
    }
}

/// A dSYM slice: the symbol table for one UUID and
/// architecture, kept sorted by file address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dsym7 {
    pub uuid: [u8; 16],
    pub arch: String,
    pub symbols: Vec<SymbolEntry7>,
}

impl Dsym7 {
    pub fn new7(uuid: [u8; 16], arch: &str, mut symbols: Vec<SymbolEntry7>) -> Self {
        symbols.sort_by_key(|symbol| symbol.file_address);
        Self {
            uuid,
            arch: arch.to_string(),
            symbols,
        }
    }

    pub fn add_symbol7(&mut self, symbol: SymbolEntry7) {
        self.symbols.push(symbol);
        self.symbols.sort_by_key(|entry| entry.file_address);
    }

    pub fn symbol_count7(&self) -> usize {
        self.symbols.len()
    }

    /// Look up a file address. The nearest symbol at
    /// or below the address is the candidate: an
    /// unsized symbol (size 0) matches up to the next
    /// symbol, a sized symbol matches only inside
    /// its own range, so an address in the gap after
    /// a sized symbol and before the next symbol
    /// matches nothing.
    pub fn lookup7(&self, file_addr: u64) -> Option<(&SymbolEntry7, u64)> {
        let index = self
            .symbols
            .partition_point(|symbol| symbol.file_address <= file_addr)
            .checked_sub(1)?;
        let symbol = &self.symbols[index];
        let offset = file_addr - symbol.file_address;
        if symbol.size > 0 && offset >= symbol.size {
            return None;
        }
        Some((symbol, offset))
    }
}

// ---------------------------------------------------------------------
// Crash symbolication
// ---------------------------------------------------------------------

/// The outcome of symbolicating one frame address.
/// Every variant carries the runtime `address` it
/// resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameResult7 {
    Resolved {
        address: u64,
        image: String,
        symbol: String,
        offset: u64,
        file: Option<String>,
        line: Option<u32>,
        file_address: u64,
    },
    /// No loaded image contains the address.
    UnknownImage { address: u64 },
    /// A dSYM exists for the image's architecture
    /// but its UUID is not the image's UUID:
    /// `expected` is the image UUID, `found` is the
    /// dSYM UUID that was supplied instead.
    UuidMismatch {
        address: u64,
        image: String,
        expected: [u8; 16],
        found: [u8; 16],
    },
    /// The image is known but no symbol covers the
    /// address (no matching dSYM, or the address
    /// falls in a gap between symbols).
    NoSymbol {
        address: u64,
        image: String,
        file_address: u64,
    },
    /// More than one loaded image contains the
    /// address; picking one would be a guess.
    AmbiguousImage {
        address: u64,
        images: Vec<String>,
    },
}

impl FrameResult7 {
    pub fn is_resolved7(&self) -> bool {
        matches!(self, FrameResult7::Resolved { .. })
    }

    pub fn address7(&self) -> u64 {
        match self {
            FrameResult7::Resolved { address, .. }
            | FrameResult7::UnknownImage { address }
            | FrameResult7::UuidMismatch { address, .. }
            | FrameResult7::NoSymbol { address, .. }
            | FrameResult7::AmbiguousImage { address, .. } => *address,
        }
    }
}

/// One line of a symbolicated crash report, e.g.
/// `0x10400502a MyApp main + 42 (main.m:12)`.
pub fn format_frame7(result: &FrameResult7) -> String {
    match result {
        FrameResult7::Resolved {
            address,
            image,
            symbol,
            offset,
            file,
            line,
            ..
        } => {
            let mut out = format!("{address:#x} {image} {symbol} + {offset}");
            match (file, line) {
                (Some(file), Some(line)) => out.push_str(&format!(" ({file}:{line})")),
                (Some(file), None) => out.push_str(&format!(" ({file})")),
                (None, Some(line)) => out.push_str(&format!(" (?:{line})")),
                (None, None) => {}
            }
            out
        }
        FrameResult7::UnknownImage { address } => {
            format!("{address:#x} <unknown image>")
        }
        FrameResult7::UuidMismatch {
            address,
            image,
            expected,
            found,
        } => format!(
            "{address:#x} {image} <uuid mismatch: expected {} found {}>",
            format_uuid7(expected),
            format_uuid7(found)
        ),
        FrameResult7::NoSymbol {
            address, image, ..
        } => format!("{address:#x} {image} <no symbol>"),
        FrameResult7::AmbiguousImage { address, images } => {
            format!("{address:#x} <ambiguous image: {}>", images.join(", "))
        }
    }
}

/// A whole crash report after symbolication.
/// `top_symbol` is the symbol of the innermost
/// (first) frame when that frame resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolicationReport7 {
    pub frames: Vec<FrameResult7>,
    pub resolved: usize,
    pub unresolved: usize,
    pub top_symbol: Option<String>,
}

/// Symbolicators over a loaded image list and the
/// dSYMs supplied for them. A frame resolves by
/// finding its image, unsliding the address into
/// the image's preferred layout, matching the dSYM
/// by UUID and architecture, and looking the file
/// address up in that dSYM.
#[derive(Debug, Default)]
pub struct CrashSymbolicator7 {
    images: Vec<BinaryImage7>,
    dsyms: Vec<Dsym7>,
}

impl CrashSymbolicator7 {
    pub fn new7() -> Self {
        Self::default()
    }

    pub fn add_image7(&mut self, image: BinaryImage7) {
        self.images.push(image);
    }

    pub fn add_dsym7(&mut self, dsym: Dsym7) {
        self.dsyms.push(dsym);
    }

    pub fn images7(&self) -> &[BinaryImage7] {
        &self.images
    }

    pub fn dsyms7(&self) -> &[Dsym7] {
        &self.dsyms
    }

    pub fn symbolicate_frame7(&self, addr: u64) -> FrameResult7 {
        let containing: Vec<&BinaryImage7> = self
            .images
            .iter()
            .filter(|image| image.contains_runtime7(addr))
            .collect();
        let image = match containing.len() {
            0 => return FrameResult7::UnknownImage { address: addr },
            1 => containing[0],
            _ => {
                return FrameResult7::AmbiguousImage {
                    address: addr,
                    images: containing
                        .iter()
                        .map(|image| image.name.clone())
                        .collect(),
                };
            }
        };
        let file_address = image
            .to_file_address7(addr)
            .expect("containing image converts its addresses");
        let arch_dsyms: Vec<&Dsym7> = self
            .dsyms
            .iter()
            .filter(|dsym| dsym.arch == image.arch)
            .collect();
        let Some(dsym) = arch_dsyms.iter().find(|dsym| dsym.uuid == image.uuid) else {
            return match arch_dsyms.first() {
                Some(found) => FrameResult7::UuidMismatch {
                    address: addr,
                    image: image.name.clone(),
                    expected: image.uuid,
                    found: found.uuid,
                },
                None => FrameResult7::NoSymbol {
                    address: addr,
                    image: image.name.clone(),
                    file_address,
                },
            };
        };
        match dsym.lookup7(file_address) {
            Some((symbol, offset)) => FrameResult7::Resolved {
                address: addr,
                image: image.name.clone(),
                symbol: symbol.name.clone(),
                offset,
                file: symbol.file.clone(),
                line: symbol.line,
                file_address,
            },
            None => FrameResult7::NoSymbol {
                address: addr,
                image: image.name.clone(),
                file_address,
            },
        }
    }

    pub fn symbolicate_report7(&self, report: &CrashReport) -> SymbolicationReport7 {
        let frames: Vec<FrameResult7> = report
            .frames
            .iter()
            .map(|frame| self.symbolicate_frame7(frame.address))
            .collect();
        let resolved = frames.iter().filter(|frame| frame.is_resolved7()).count();
        let top_symbol = match frames.first() {
            Some(FrameResult7::Resolved { symbol, .. }) => Some(symbol.clone()),
            _ => None,
        };
        SymbolicationReport7 {
            unresolved: frames.len() - resolved,
            frames,
            resolved,
            top_symbol,
        }
    }
}

// ---------------------------------------------------------------------
// Disk write accounting
// ---------------------------------------------------------------------

/// Sliding window used for subsystems with no
/// budget window configured.
pub const DEFAULT_WINDOW_MS7: u64 = 60_000;

/// One subsystem's usage at a moment: write bytes
/// inside the current sliding window, lifetime
/// totals, and the window write rate. Reads are
/// tracked alongside so callers can form a
/// read/write ratio.
#[derive(Debug, Clone, PartialEq)]
pub struct Usage7 {
    pub window_bytes: u64,
    pub total_bytes: u64,
    /// Write operations inside the window.
    pub writes: u64,
    pub rate_bytes_per_sec: f64,
    pub window_read_bytes: u64,
    pub total_read_bytes: u64,
    /// Read operations inside the window.
    pub reads: u64,
    pub total_writes: u64,
    pub window_ms: u64,
}

/// Whether a subsystem's window writes fit its
/// budget. Writing exactly the budget is within
/// budget with nothing remaining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetStatus7 {
    WithinBudget { remaining: u64 },
    Exceeded { over_by: u64 },
    NoBudget,
}

/// One line of a top-writers ranking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopWriter7 {
    pub subsystem: String,
    pub window_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
struct LedgerEntry7 {
    at_ms: u64,
    bytes: u64,
    write: bool,
}

#[derive(Debug, Default)]
struct SubsystemLedger7 {
    entries: Vec<LedgerEntry7>,
    total_write_bytes: u64,
    total_read_bytes: u64,
    total_writes: u64,
    total_reads: u64,
    budget: Option<(u64, u64)>, // (bytes per window, window ms)
}

impl SubsystemLedger7 {
    fn window_ms(&self) -> u64 {
        self.budget.map(|(_, window)| window).unwrap_or(DEFAULT_WINDOW_MS7)
    }

    /// Drop entries at or past the window edge
    /// relative to `now_ms`. Entries timestamped in
    /// the future are kept but do not count toward
    /// the current window.
    fn prune(&mut self, now_ms: u64) {
        let window = self.window_ms();
        self.entries
            .retain(|entry| now_ms.saturating_sub(entry.at_ms) < window);
    }

    fn window_totals(&self, now_ms: u64) -> (u64, u64, u64, u64) {
        let mut write_bytes = 0u64;
        let mut read_bytes = 0u64;
        let mut writes = 0u64;
        let mut reads = 0u64;
        for entry in &self.entries {
            if entry.at_ms > now_ms {
                continue;
            }
            if entry.write {
                write_bytes = write_bytes.saturating_add(entry.bytes);
                writes += 1;
            } else {
                read_bytes = read_bytes.saturating_add(entry.bytes);
                reads += 1;
            }
        }
        (write_bytes, read_bytes, writes, reads)
    }
}

/// Per-subsystem disk write accounting over a
/// sliding window, with optional write budgets.
/// Entries are pruned lazily on access; lifetime
/// totals survive pruning. Resetting a subsystem
/// clears its entries and totals but keeps its
/// budget configuration.
#[derive(Debug, Default)]
pub struct DiskWriteLedger7 {
    subsystems: HashMap<String, SubsystemLedger7>,
}

impl DiskWriteLedger7 {
    pub fn new7() -> Self {
        Self::default()
    }

    fn record(&mut self, subsystem: &str, bytes: u64, now_ms: u64, write: bool) {
        let state = self.subsystems.entry(subsystem.to_string()).or_default();
        state.prune(now_ms);
        state.entries.push(LedgerEntry7 {
            at_ms: now_ms,
            bytes,
            write,
        });
        if write {
            state.total_write_bytes = state.total_write_bytes.saturating_add(bytes);
            state.total_writes += 1;
        } else {
            state.total_read_bytes = state.total_read_bytes.saturating_add(bytes);
            state.total_reads += 1;
        }
    }

    pub fn record_write7(&mut self, subsystem: &str, bytes: u64, now_ms: u64) {
        self.record(subsystem, bytes, now_ms, true);
    }

    pub fn record_read7(&mut self, subsystem: &str, bytes: u64, now_ms: u64) {
        self.record(subsystem, bytes, now_ms, false);
    }

    /// Set a write budget: at most
    /// `bytes_per_window` write bytes inside any
    /// sliding `window_ms` window. A zero window is
    /// treated as 1 ms.
    pub fn set_budget7(&mut self, subsystem: &str, bytes_per_window: u64, window_ms: u64) {
        self.subsystems
            .entry(subsystem.to_string())
            .or_default()
            .budget = Some((bytes_per_window, window_ms.max(1)));
    }

    pub fn usage7(&mut self, subsystem: &str, now_ms: u64) -> Usage7 {
        let Some(state) = self.subsystems.get_mut(subsystem) else {
            return Usage7 {
                window_bytes: 0,
                total_bytes: 0,
                writes: 0,
                rate_bytes_per_sec: 0.0,
                window_read_bytes: 0,
                total_read_bytes: 0,
                reads: 0,
                total_writes: 0,
                window_ms: DEFAULT_WINDOW_MS7,
            };
        };
        state.prune(now_ms);
        let (window_bytes, window_read_bytes, writes, reads) = state.window_totals(now_ms);
        let window_ms = state.window_ms();
        Usage7 {
            window_bytes,
            total_bytes: state.total_write_bytes,
            writes,
            rate_bytes_per_sec: window_bytes as f64 * 1000.0 / window_ms as f64,
            window_read_bytes,
            total_read_bytes: state.total_read_bytes,
            reads,
            total_writes: state.total_writes,
            window_ms,
        }
    }

    pub fn budget_status7(&mut self, subsystem: &str, now_ms: u64) -> BudgetStatus7 {
        let Some(state) = self.subsystems.get_mut(subsystem) else {
            return BudgetStatus7::NoBudget;
        };
        let Some((budget, _)) = state.budget else {
            return BudgetStatus7::NoBudget;
        };
        state.prune(now_ms);
        let (window_bytes, _, _, _) = state.window_totals(now_ms);
        if window_bytes > budget {
            BudgetStatus7::Exceeded {
                over_by: window_bytes - budget,
            }
        } else {
            BudgetStatus7::WithinBudget {
                remaining: budget - window_bytes,
            }
        }
    }

    /// Subsystems ranked by write bytes in the
    /// current window, largest first; ties break by
    /// subsystem name so the order is stable.
    /// Subsystems with no window writes are omitted.
    pub fn top_writers7(&mut self, now_ms: u64, n: usize) -> Vec<TopWriter7> {
        let mut writers = Vec::new();
        for (name, state) in self.subsystems.iter_mut() {
            state.prune(now_ms);
            let (window_bytes, _, _, _) = state.window_totals(now_ms);
            if window_bytes > 0 {
                writers.push(TopWriter7 {
                    subsystem: name.clone(),
                    window_bytes,
                    total_bytes: state.total_write_bytes,
                });
            }
        }
        writers.sort_by(|a, b| {
            b.window_bytes
                .cmp(&a.window_bytes)
                .then_with(|| a.subsystem.cmp(&b.subsystem))
        });
        writers.truncate(n);
        writers
    }

    /// Clear a subsystem's entries and lifetime
    /// totals. Its budget, if any, is kept.
    pub fn reset7(&mut self, subsystem: &str) {
        if let Some(state) = self.subsystems.get_mut(subsystem) {
            state.entries.clear();
            state.total_write_bytes = 0;
            state.total_read_bytes = 0;
            state.total_writes = 0;
            state.total_reads = 0;
        }
    }

    /// Lifetime write bytes across all subsystems.
    pub fn total_written7(&self) -> u64 {
        self.subsystems
            .values()
            .map(|state| state.total_write_bytes)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crash::StackFrame;

    const APP_UUID: [u8; 16] = [0x11; 16];
    const OTHER_UUID: [u8; 16] = [0x22; 16];

    fn symbolicator7() -> CrashSymbolicator7 {
        // MyApp prefers 0x100000000 and loaded at
        // preferred + 0x4000.
        let mut symbolicator = CrashSymbolicator7::new7();
        symbolicator.add_image7(BinaryImage7::new7(
            "MyApp",
            APP_UUID,
            0x1_0000_0000,
            0x1_0000_4000,
            0x1_0000,
            "arm64",
        ));
        symbolicator.add_dsym7(Dsym7::new7(
            APP_UUID,
            "arm64",
            vec![
                SymbolEntry7::new7(
                    0x1_0000_1000,
                    0,
                    "main",
                    Some("main.m".to_string()),
                    Some(12),
                ),
                SymbolEntry7::new7(
                    0x1_0000_2000,
                    0x100,
                    "render",
                    Some("render.m".to_string()),
                    Some(40),
                ),
                SymbolEntry7::new7(0x1_0000_3000, 0, "helper", None, None),
            ],
        ));
        symbolicator
    }

    #[test]
    fn slide_correction_resolves_runtime_frame() {
        let image = BinaryImage7::new7(
            "MyApp",
            APP_UUID,
            0x1_0000_0000,
            0x1_0000_4000,
            0x1_0000,
            "arm64",
        );
        assert_eq!(image.slide7(), 0x4000);
        assert!(image.contains_runtime7(0x1_0000_4000));
        assert!(!image.contains_runtime7(0x1_0000_3fff));
        assert_eq!(
            image.to_file_address7(0x1_0000_502a),
            Some(0x1_0000_102a)
        );
        assert_eq!(image.to_file_address7(0x1_0000_0000), None);

        let symbolicator = symbolicator7();
        // main is at file 0x100001000; runtime is
        // file + slide. +42 bytes into main.
        let result = symbolicator.symbolicate_frame7(0x1_0000_502a);
        assert_eq!(
            result,
            FrameResult7::Resolved {
                address: 0x1_0000_502a,
                image: "MyApp".to_string(),
                symbol: "main".to_string(),
                offset: 42,
                file: Some("main.m".to_string()),
                line: Some(12),
                file_address: 0x1_0000_102a,
            }
        );
        assert_eq!(
            format_frame7(&result),
            "0x10000502a MyApp main + 42 (main.m:12)"
        );
    }

    #[test]
    fn negative_slide_and_frame_below_load_base() {
        // Loaded below its preferred base: slide is
        // negative and unsliding still lands on the
        // file address.
        let image = BinaryImage7::new7("Lib", APP_UUID, 0x2000_0000, 0x1fff_0000, 0x8000, "arm64");
        assert_eq!(image.slide7(), -0x1_0000);
        assert_eq!(image.to_file_address7(0x1fff_0100), Some(0x2000_0100));

        let symbolicator = symbolicator7();
        // Below MyApp's load base, and at its
        // preferred base (not loaded there).
        assert_eq!(
            symbolicator.symbolicate_frame7(0x1_0000_0000),
            FrameResult7::UnknownImage {
                address: 0x1_0000_0000
            }
        );
        assert!(matches!(
            symbolicator.symbolicate_frame7(0x5000),
            FrameResult7::UnknownImage { .. }
        ));
    }

    #[test]
    fn uuid_mismatch_is_named() {
        let mut symbolicator = CrashSymbolicator7::new7();
        symbolicator.add_image7(BinaryImage7::new7(
            "MyApp",
            APP_UUID,
            0x1_0000_0000,
            0x1_0000_0000,
            0x1_0000,
            "arm64",
        ));
        // A dSYM for the same architecture but a
        // different build.
        symbolicator.add_dsym7(Dsym7::new7(
            OTHER_UUID,
            "arm64",
            vec![SymbolEntry7::new7(0x1_0000_1000, 0, "main", None, None)],
        ));
        let result = symbolicator.symbolicate_frame7(0x1_0000_1000);
        assert_eq!(
            result,
            FrameResult7::UuidMismatch {
                address: 0x1_0000_1000,
                image: "MyApp".to_string(),
                expected: APP_UUID,
                found: OTHER_UUID,
            }
        );
        assert!(format_frame7(&result).contains("uuid mismatch"));
        // No dSYM at all for the architecture is
        // NoSymbol, not a mismatch.
        let mut bare = CrashSymbolicator7::new7();
        bare.add_image7(BinaryImage7::new7(
            "MyApp",
            APP_UUID,
            0x1_0000_0000,
            0x1_0000_0000,
            0x1_0000,
            "arm64",
        ));
        assert!(matches!(
            bare.symbolicate_frame7(0x1_0000_1000),
            FrameResult7::NoSymbol { .. }
        ));
    }

    #[test]
    fn overlapping_images_are_ambiguous() {
        let mut symbolicator = symbolicator7();
        symbolicator.add_image7(BinaryImage7::new7(
            "Overlap",
            OTHER_UUID,
            0x1_0000_8000,
            0x1_0000_8000,
            0x1_0000,
            "arm64",
        ));
        // 0x100008000 is inside both MyApp's loaded
        // range and Overlap's.
        let result = symbolicator.symbolicate_frame7(0x1_0000_8000);
        assert_eq!(
            result,
            FrameResult7::AmbiguousImage {
                address: 0x1_0000_8000,
                images: vec!["MyApp".to_string(), "Overlap".to_string()],
            }
        );
        // An address only MyApp contains still
        // resolves.
        assert!(symbolicator
            .symbolicate_frame7(0x1_0000_502a)
            .is_resolved7());
    }

    #[test]
    fn sized_symbol_gap_and_unsized_extent() {
        let dsym = Dsym7::new7(
            APP_UUID,
            "arm64",
            vec![
                SymbolEntry7::new7(0x1000, 0, "open", None, None),
                SymbolEntry7::new7(0x2000, 0x100, "sized", None, None),
                SymbolEntry7::new7(0x3000, 0, "tail", None, None),
            ],
        );
        // Unsized: extends to the next symbol.
        assert_eq!(dsym.lookup7(0x1fff).map(|(s, o)| (s.name.as_str(), o)), Some(("open", 0xfff)));
        // Sized: inside its range only.
        assert_eq!(dsym.lookup7(0x20ff).map(|(s, o)| (s.name.as_str(), o)), Some(("sized", 0xff)));
        // Past the sized symbol's end, before the
        // next symbol: no match.
        assert_eq!(dsym.lookup7(0x2100), None);
        assert_eq!(dsym.lookup7(0x2fff), None);
        // Before the first symbol: no match.
        assert_eq!(dsym.lookup7(0x0800), None);
        // The gap also surfaces as NoSymbol through
        // the symbolicator.
        let symbolicator = symbolicator7();
        // render is sized 0x100 at file 0x100002000;
        // file 0x100002500 is in the gap.
        assert_eq!(
            symbolicator.symbolicate_frame7(0x1_0000_6500),
            FrameResult7::NoSymbol {
                address: 0x1_0000_6500,
                image: "MyApp".to_string(),
                file_address: 0x1_0000_2500,
            }
        );
    }

    #[test]
    fn uuid_parse_and_format_round_trip() {
        let uuid = parse_uuid7("00112233-4455-6677-8899-aabbccddeeff").unwrap();
        assert_eq!(uuid[0], 0x00);
        assert_eq!(uuid[15], 0xff);
        assert_eq!(
            format_uuid7(&uuid),
            "00112233-4455-6677-8899-AABBCCDDEEFF"
        );
        assert_eq!(parse_uuid7(&format_uuid7(&uuid)), Some(uuid));
        assert_eq!(
            parse_uuid7("00112233445566778899AABBCCDDEEFF"),
            Some(uuid)
        );
        assert_eq!(parse_uuid7("not-a-uuid"), None);
        assert_eq!(parse_uuid7("00112233-4455-6677-8899"), None);
        assert_eq!(parse_uuid7("00112233445566778899aabbccddeefg"), None);
        assert_eq!(parse_uuid7(""), None);
    }

    #[test]
    fn report_symbolication_counts_and_top_symbol() {
        let symbolicator = symbolicator7();
        let report = CrashReport::new(
            "SIGSEGV",
            11,
            vec![
                StackFrame::new(0x1_0000_502a),
                StackFrame::new(0x1_0000_6500),
                StackFrame::new(0xdead_0000),
            ],
        );
        let out = symbolicator.symbolicate_report7(&report);
        assert_eq!(out.frames.len(), 3);
        assert_eq!(out.resolved, 1);
        assert_eq!(out.unresolved, 2);
        assert_eq!(out.top_symbol.as_deref(), Some("main"));
        // An unresolved top frame reports no top
        // symbol even when a lower frame resolves.
        let report = CrashReport::new(
            "SIGSEGV",
            11,
            vec![StackFrame::new(0xdead_0000), StackFrame::new(0x1_0000_502a)],
        );
        let out = symbolicator.symbolicate_report7(&report);
        assert_eq!(out.resolved, 1);
        assert_eq!(out.top_symbol, None);
    }

    #[test]
    fn disk_window_expiry_and_rate() {
        let mut ledger = DiskWriteLedger7::new7();
        ledger.set_budget7("cache", 1_000_000, 10_000);
        ledger.record_write7("cache", 500, 0);
        ledger.record_write7("cache", 300, 5_000);
        ledger.record_read7("cache", 200, 5_000);
        let usage = ledger.usage7("cache", 9_999);
        assert_eq!(usage.window_bytes, 800);
        assert_eq!(usage.total_bytes, 800);
        assert_eq!(usage.writes, 2);
        assert_eq!(usage.window_read_bytes, 200);
        assert_eq!(usage.reads, 1);
        assert!((usage.rate_bytes_per_sec - 80.0).abs() < 1e-9);
        // At t=10000 the first write is exactly one
        // window old and expires.
        let usage = ledger.usage7("cache", 10_000);
        assert_eq!(usage.window_bytes, 300);
        assert_eq!(usage.writes, 1);
        assert_eq!(usage.total_bytes, 800, "lifetime total survives pruning");
        assert_eq!(usage.total_writes, 2);
        // Everything expires eventually.
        let usage = ledger.usage7("cache", 20_000);
        assert_eq!(usage.window_bytes, 0);
        assert_eq!(usage.rate_bytes_per_sec, 0.0);
        // Unknown subsystems report zeros.
        let usage = ledger.usage7("missing", 0);
        assert_eq!(usage.window_bytes, 0);
        assert_eq!(usage.window_ms, DEFAULT_WINDOW_MS7);
    }

    #[test]
    fn disk_budget_crossing_and_recovery() {
        let mut ledger = DiskWriteLedger7::new7();
        assert_eq!(ledger.budget_status7("db", 0), BudgetStatus7::NoBudget);
        ledger.set_budget7("db", 1_000, 10_000);
        ledger.record_write7("db", 600, 0);
        assert_eq!(
            ledger.budget_status7("db", 0),
            BudgetStatus7::WithinBudget { remaining: 400 }
        );
        // Exactly at budget is still within.
        ledger.record_write7("db", 400, 100);
        assert_eq!(
            ledger.budget_status7("db", 100),
            BudgetStatus7::WithinBudget { remaining: 0 }
        );
        // One byte over crosses it.
        ledger.record_write7("db", 1, 200);
        assert_eq!(
            ledger.budget_status7("db", 200),
            BudgetStatus7::Exceeded { over_by: 1 }
        );
        // Reads do not count against the write
        // budget.
        ledger.record_read7("db", 5_000, 200);
        assert_eq!(
            ledger.budget_status7("db", 200),
            BudgetStatus7::Exceeded { over_by: 1 }
        );
        // The window slides past the early writes
        // and the subsystem is back within budget.
        assert_eq!(
            ledger.budget_status7("db", 10_150),
            BudgetStatus7::WithinBudget { remaining: 999 }
        );
    }

    #[test]
    fn disk_top_writers_order_ties_and_reset() {
        let mut ledger = DiskWriteLedger7::new7();
        ledger.record_write7("beta", 300, 0);
        ledger.record_write7("alpha", 300, 0);
        ledger.record_write7("gamma", 900, 0);
        ledger.record_write7("gamma", 100, 1_000);
        ledger.record_read7("alpha", 10_000, 0);
        let top = ledger.top_writers7(1_000, 10);
        assert_eq!(
            top.iter()
                .map(|writer| (writer.subsystem.as_str(), writer.window_bytes))
                .collect::<Vec<_>>(),
            vec![("gamma", 1000), ("alpha", 300), ("beta", 300)],
            "window bytes desc, ties by name"
        );
        assert_eq!(ledger.top_writers7(1_000, 1).len(), 1);
        assert_eq!(ledger.total_written7(), 1600);
        // Reset clears accounting but keeps the
        // budget.
        ledger.set_budget7("gamma", 50, 10_000);
        ledger.reset7("gamma");
        assert_eq!(ledger.usage7("gamma", 1_000).window_bytes, 0);
        assert_eq!(ledger.total_written7(), 600);
        ledger.record_write7("gamma", 60, 2_000);
        assert_eq!(
            ledger.budget_status7("gamma", 2_000),
            BudgetStatus7::Exceeded { over_by: 10 }
        );
        // Resetting an unknown subsystem is a no-op.
        ledger.reset7("missing");
    }
}
