//! Prebound guest system image: fixups applied once at
//! packaging time so launch skips per-image symbol work for
//! system dylibs (the iDroid `fwprep cache` shape; see
//! `docs/reference/idroid.md`).
//!
//! At packaging time every system dylib is rebased at its
//! fixed slide and its intra-system two-level binds are
//! resolved to final addresses. The patched dylibs ship in
//! the image under `prebound/<label>` beside
//! `prebind-manifest.txt`, which records per image: the
//! slide, SHA-256 of the original and patched bytes, the
//! walked export table (launch builds the export graph
//! without trie walks), the symbols bound offline, and the
//! binds left for launch (flat binds, two-level misses, and
//! HLE/bulk territory) as plain (file offset, addend,
//! ordinal, weak, symbol) records. Launch verifies the
//! manifest against the discovered image set and falls back
//! to the classic bind path on any mismatch.

use macho_parser::{ExportEntry, ExportSymbolKind};

/// Manifest file name at the image root.
pub const MANIFEST_NAME: &str = "prebind-manifest.txt";
/// Directory prefix holding patched dylibs, mirroring the
/// image-relative label of each original.
pub const PREBOUND_PREFIX: &str = "prebound/";

const FORMAT_HEADER: &str = "ios-runtime-prebind 1";

/// One bind left for launch: write `resolved + addend` at
/// `offset` in the patched file bytes, or `unresolved_value`
/// when the import is weak and nothing resolves it (the
/// value the classic path writes: the addend sum for chained
/// fixups, 0 for classic opcode binds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrebindBind {
    pub offset: u64,
    pub addend: i64,
    pub unresolved_value: u64,
    pub ordinal: i64,
    pub weak: bool,
    /// The system graph provably misses this symbol with no
    /// reexport hop that could land in a shipped image, so
    /// launch may skip graph resolution (HLE/bulk directly)
    /// whenever no shipped image defines the symbol.
    pub skip_graph: bool,
    pub symbol: String,
}

/// One prebound system image.
#[derive(Debug, Clone)]
pub struct PrebindImage {
    /// Image-relative path (`System/Library/Frameworks/...`).
    pub label: String,
    pub install_name: String,
    pub slide: u64,
    pub orig_sha256: String,
    pub patched_sha256: String,
    pub dependencies: Vec<String>,
    pub exports: Vec<ExportEntry>,
    /// Bind slots resolved offline (rebase slots excluded;
    /// rebases are always offline at the fixed slide).
    pub prebound_slots: usize,
    /// Symbols whose binds were resolved offline (for the
    /// launch report's system-bound set).
    pub prebound_symbols: Vec<String>,
    /// Binds resolved offline through flat lookup (flat
    /// binds and two-level misses). Their slots already hold
    /// final values; launch rewrites a slot only when a
    /// shipped image defines the same symbol, which is the
    /// one case where flat resolution could differ.
    pub flatbinds: Vec<PrebindBind>,
    pub binds: Vec<PrebindBind>,
}

/// The parsed manifest.
#[derive(Debug, Clone)]
pub struct PrebindManifest {
    pub images: Vec<PrebindImage>,
}

impl PrebindManifest {
    pub fn image(&self, install_name: &str) -> Option<&PrebindImage> {
        self.images.iter().find(|i| i.install_name == install_name)
    }

    pub fn prebound_bind_count(&self) -> usize {
        // Offline-resolved slots are not recorded one by one;
        // the count the report wants is binds removed from
        // launch work, tracked per image at build time in
        // `prebound_slots`.
        self.images.iter().map(|i| i.prebound_slots).sum()
    }

    pub fn remaining_bind_count(&self) -> usize {
        self.images.iter().map(|i| i.binds.len()).sum()
    }
}

fn kind_code(kind: ExportSymbolKind) -> u64 {
    match kind {
        ExportSymbolKind::Regular => 0,
        ExportSymbolKind::ThreadLocal => 1,
        ExportSymbolKind::Absolute => 2,
    }
}

fn kind_from_code(code: u64) -> Option<ExportSymbolKind> {
    match code {
        0 => Some(ExportSymbolKind::Regular),
        1 => Some(ExportSymbolKind::ThreadLocal),
        2 => Some(ExportSymbolKind::Absolute),
        _ => None,
    }
}

/// Serialize the manifest. Tab-separated fields; symbol and
/// path fields never contain tabs or newlines in Mach-O
/// metadata.
pub fn serialize_manifest(manifest: &PrebindManifest) -> String {
    let mut out = String::new();
    out.push_str(FORMAT_HEADER);
    out.push('\n');
    for image in &manifest.images {
        out.push_str(&format!(
            "image\t{}\t{}\t{:x}\t{}\t{}\t{}\n",
            image.label,
            image.install_name,
            image.slide,
            image.orig_sha256,
            image.patched_sha256,
            image.prebound_slots
        ));
        for dep in &image.dependencies {
            out.push_str(&format!("dep\t{dep}\n"));
        }
        for entry in &image.exports {
            out.push_str(&format!(
                "export\t{}\t{}\t{}\t{}\t{}\t{}\n",
                entry.flags,
                entry.address,
                kind_code(entry.kind),
                entry
                    .resolver
                    .map(|r| r.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                entry.reexport_from.as_deref().unwrap_or("-"),
                entry.name
            ));
        }
        for symbol in &image.prebound_symbols {
            out.push_str(&format!("prebound\t{symbol}\n"));
        }
        for bind in &image.flatbinds {
            out.push_str(&format!(
                "flatbind\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                bind.offset,
                bind.addend,
                bind.unresolved_value,
                bind.ordinal,
                u8::from(bind.weak),
                u8::from(bind.skip_graph),
                bind.symbol
            ));
        }
        for bind in &image.binds {
            out.push_str(&format!(
                "bind\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                bind.offset,
                bind.addend,
                bind.unresolved_value,
                bind.ordinal,
                u8::from(bind.weak),
                u8::from(bind.skip_graph),
                bind.symbol
            ));
        }
        out.push_str("end\n");
    }
    out
}

/// Parse a manifest. Any malformed line rejects the whole
/// manifest; the caller falls back to the classic bind path.
pub fn parse_manifest(text: &str) -> Option<PrebindManifest> {
    let mut lines = text.lines();
    if lines.next()? != FORMAT_HEADER {
        return None;
    }
    let mut images: Vec<PrebindImage> = Vec::new();
    let mut current: Option<PrebindImage> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        match fields.next()? {
            "image" => {
                if current.is_some() {
                    return None;
                }
                current = Some(PrebindImage {
                    label: fields.next()?.to_string(),
                    install_name: fields.next()?.to_string(),
                    slide: u64::from_str_radix(fields.next()?, 16).ok()?,
                    orig_sha256: fields.next()?.to_string(),
                    patched_sha256: fields.next()?.to_string(),
                    prebound_slots: fields.next()?.parse().ok()?,
                    dependencies: Vec::new(),
                    exports: Vec::new(),
                    prebound_symbols: Vec::new(),
                    flatbinds: Vec::new(),
                    binds: Vec::new(),
                });
            }
            "dep" => current.as_mut()?.dependencies.push(fields.next()?.to_string()),
            "export" => {
                let flags: u64 = fields.next()?.parse().ok()?;
                let address: u64 = fields.next()?.parse().ok()?;
                let kind = kind_from_code(fields.next()?.parse().ok()?)?;
                let resolver = match fields.next()? {
                    "-" => None,
                    value => Some(value.parse().ok()?),
                };
                let reexport_from = match fields.next()? {
                    "-" => None,
                    value => Some(value.to_string()),
                };
                let name = fields.next()?.to_string();
                current.as_mut()?.exports.push(ExportEntry {
                    name,
                    flags,
                    kind,
                    address,
                    reexport_from,
                    resolver,
                });
            }
            "prebound" => current
                .as_mut()?
                .prebound_symbols
                .push(fields.next()?.to_string()),
            "bind" | "flatbind" => {
                let flat = line.starts_with("flatbind\t");
                let offset: u64 = fields.next()?.parse().ok()?;
                let addend: i64 = fields.next()?.parse().ok()?;
                let unresolved_value: u64 = fields.next()?.parse().ok()?;
                let ordinal: i64 = fields.next()?.parse().ok()?;
                let weak = match fields.next()? {
                    "0" => false,
                    "1" => true,
                    _ => return None,
                };
                let skip_graph = match fields.next()? {
                    "0" => false,
                    "1" => true,
                    _ => return None,
                };
                let symbol = fields.next()?.to_string();
                let bind = PrebindBind {
                    offset,
                    addend,
                    unresolved_value,
                    ordinal,
                    weak,
                    skip_graph,
                    symbol,
                };
                if flat {
                    current.as_mut()?.flatbinds.push(bind);
                } else {
                    current.as_mut()?.binds.push(bind);
                }
            }
            "end" => images.push(current.take()?),
            _ => return None,
        }
    }
    if current.is_some() || images.is_empty() {
        return None;
    }
    Some(PrebindManifest { images })
}

/// Lowercase hex SHA-256 of `bytes` (macho-loader's FIPS
/// implementation, the same digest the code-signature code
/// uses).
pub fn sha256_hex(bytes: &[u8]) -> String {
    macho_loader::round5::sha256_5(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PrebindManifest {
        PrebindManifest {
            images: vec![PrebindImage {
                label: "usr/lib/libdemo.dylib".to_string(),
                install_name: "/usr/lib/libdemo.dylib".to_string(),
                slide: 0x5_0000_0000,
                orig_sha256: "aa".to_string(),
                patched_sha256: "bb".to_string(),
                prebound_slots: 3,
                dependencies: vec!["/usr/lib/libSystem.B.dylib".to_string()],
                exports: vec![
                    ExportEntry {
                        name: "_demo_fn".to_string(),
                        flags: 0,
                        kind: ExportSymbolKind::Regular,
                        address: 0x3f00,
                        reexport_from: None,
                        resolver: None,
                    },
                    ExportEntry {
                        name: "_demo_re".to_string(),
                        flags: 8,
                        kind: ExportSymbolKind::Regular,
                        address: 1,
                        reexport_from: Some("_other".to_string()),
                        resolver: None,
                    },
                ],
                prebound_symbols: vec!["_sys_fn".to_string()],
                flatbinds: vec![PrebindBind {
                    offset: 0x8010,
                    addend: 0,
                    unresolved_value: 0,
                    ordinal: -2,
                    weak: false,
                    skip_graph: false,
                    symbol: "_flat_fn".to_string(),
                }],
                binds: vec![PrebindBind {
                    offset: 0x8000,
                    addend: 16,
                    unresolved_value: 16,
                    ordinal: -2,
                    weak: true,
                    skip_graph: true,
                    symbol: "_maybe".to_string(),
                }],
            }],
        }
    }

    #[test]
    fn manifest_round_trips() {
        let text = serialize_manifest(&sample());
        let parsed = parse_manifest(&text).expect("parse");
        assert_eq!(parsed.images.len(), 1);
        let image = &parsed.images[0];
        assert_eq!(image.slide, 0x5_0000_0000);
        assert_eq!(image.prebound_slots, 3);
        assert_eq!(image.exports.len(), 2);
        assert_eq!(image.exports[1].reexport_from.as_deref(), Some("_other"));
        assert_eq!(image.binds[0].symbol, "_maybe");
        assert!(image.binds[0].weak);
        assert_eq!(image.flatbinds[0].symbol, "_flat_fn");
        assert_eq!(parsed.remaining_bind_count(), 1);
        assert_eq!(parsed.prebound_bind_count(), 3);
    }

    #[test]
    fn manifest_rejects_garbage() {
        assert!(parse_manifest("nope\n").is_none());
        assert!(parse_manifest("ios-runtime-prebind 1\nimage\tx\n").is_none());
        assert!(parse_manifest("ios-runtime-prebind 1\n").is_none());
    }
}
