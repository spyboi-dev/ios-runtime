//! Mach-O loader round 3: export tables from either trie
//! source, cross-image symbol resolution with reexport
//! following, and dependency load order.
//!
//! Newer linkers emit `LC_DYLD_EXPORTS_TRIE` without
//! `LC_DYLD_INFO`; older ones carry the trie inside
//! `LC_DYLD_INFO`. `ImageExports::from_image` reads whichever
//! source the image has, so a trie-only image resolves its
//! exports the same way. `ExportGraph` then resolves a symbol
//! the way dyld does: a reexport is followed into the named
//! library (under its imported name when one is recorded), a
//! stub-and-resolver export resolves to its stub and resolver,
//! and flat lookup prefers a strong definition over a weak
//! one. `load_order` topologically sorts shipped dylibs so
//! dependencies load before their dependents; libraries
//! outside the set (system frameworks) are reported as
//! externals, not errors. Nothing here executes guest code.

use crate::LoaderError;
use macho_parser::round2::{walk_exports, ExportEntry};
use macho_parser::{ExportSymbolKind, MachOImage, Region};
use std::collections::{HashMap, HashSet};

/// Where an image's export trie was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrieSource {
    /// `LC_DYLD_EXPORTS_TRIE` (no `LC_DYLD_INFO` needed).
    ExportsTrieCommand,
    /// The export range inside `LC_DYLD_INFO(_ONLY)`.
    DyldInfo,
    /// The image carries no export trie.
    None,
}

/// One image's exports, resolved against its slide.
#[derive(Debug, Clone)]
pub struct ImageExports {
    entries: Vec<ExportEntry>,
    slide: u64,
    source: TrieSource,
    /// Dependency install names in load-command order;
    /// reexport ordinals index this list 1-based.
    dependencies: Vec<String>,
}

/// What one export resolves to inside its own image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedExport {
    Defined {
        address: u64,
        weak: bool,
        kind: ExportSymbolKind,
    },
    StubAndResolver {
        stub: u64,
        resolver: u64,
    },
    /// The symbol lives in another library. `library` is the
    /// dependency's install name, or `None` for ordinal 0
    /// (the image itself) and out-of-range ordinals.
    /// `imported_name` is the name to look up there.
    Reexport {
        library: Option<String>,
        imported_name: String,
    },
}

impl ImageExports {
    /// Build the export table of `image` from its bytes. The
    /// `LC_DYLD_EXPORTS_TRIE` region wins when present;
    /// otherwise the `LC_DYLD_INFO` export range is used. An
    /// image with neither has an empty table, which is not an
    /// error.
    pub fn from_image(data: &[u8], image: &MachOImage, slide: u64) -> Result<Self, LoaderError> {
        let dependencies: Vec<String> = image
            .dependencies
            .iter()
            .map(|dep| dep.name.clone())
            .collect();
        let (region, source) = match &image.exports_trie {
            Some(region) if region.size > 0 => {
                (Some(region.clone()), TrieSource::ExportsTrieCommand)
            }
            _ => match &image.dyld_info {
                Some(info) if info.export_size > 0 => (
                    Some(Region {
                        offset: info.export_offset,
                        size: info.export_size,
                    }),
                    TrieSource::DyldInfo,
                ),
                _ => (None, TrieSource::None),
            },
        };
        let entries = match region {
            Some(region) => walk_exports(data, region)
                .map_err(|_| LoaderError::NotImplemented("export trie does not walk"))?,
            None => Vec::new(),
        };
        Ok(Self {
            entries,
            slide,
            source,
            dependencies,
        })
    }

    /// Build an export table from already-walked entries (the
    /// prebound guest image manifest carries them, so launch
    /// skips the trie walk). `slide` and `dependencies` carry
    /// the same meaning as in `from_image`.
    pub fn from_entries(
        entries: Vec<ExportEntry>,
        slide: u64,
        dependencies: Vec<String>,
    ) -> Self {
        Self {
            entries,
            slide,
            source: TrieSource::ExportsTrieCommand,
            dependencies,
        }
    }

    pub fn source(&self) -> TrieSource {
        self.source
    }

    pub fn entries(&self) -> &[ExportEntry] {
        &self.entries
    }

    pub fn defined_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.is_reexport()).count()
    }

    pub fn reexport_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_reexport()).count()
    }

    /// Resolve `name` inside this image.
    pub fn resolve(&self, name: &str) -> Option<ResolvedExport> {
        let entry = self.entries.iter().find(|entry| entry.name == name)?;
        Some(self.resolve_entry(entry))
    }

    fn resolve_entry(&self, entry: &ExportEntry) -> ResolvedExport {
        if entry.is_reexport() {
            let ordinal = entry.address;
            let library = if ordinal >= 1 {
                self.dependencies
                    .get((ordinal - 1) as usize)
                    .cloned()
            } else {
                None
            };
            let imported_name = match &entry.reexport_from {
                Some(name) if !name.is_empty() => name.clone(),
                _ => entry.name.clone(),
            };
            ResolvedExport::Reexport {
                library,
                imported_name,
            }
        } else if entry.is_stub_and_resolver() {
            ResolvedExport::StubAndResolver {
                stub: self.slide + entry.address,
                resolver: self.slide + entry.resolver.unwrap_or(0),
            }
        } else {
            ResolvedExport::Defined {
                // Absolute symbols carry their value in the
                // trie address (e.g. __swiftImmortalRefCount);
                // the slide must not be added.
                address: if entry.kind == ExportSymbolKind::Absolute {
                    entry.address
                } else {
                    self.slide + entry.address
                },
                weak: entry.is_weak_definition(),
                kind: entry.kind,
            }
        }
    }
}

/// The outcome of resolving a symbol across images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphResolution {
    Defined {
        image: String,
        address: u64,
        weak: bool,
    },
    StubAndResolver {
        image: String,
        stub: u64,
        resolver: u64,
    },
    /// No image in the graph defines the symbol (or the
    /// reexport chain cycles). `hops` counts reexport follows
    /// before giving up.
    Unresolved { name: String, hops: usize },
}

/// A set of images keyed by install name, for cross-image
/// symbol resolution.
#[derive(Debug, Default)]
pub struct ExportGraph {
    /// Insertion order is the flat-lookup search order.
    order: Vec<String>,
    images: HashMap<String, ImageExports>,
}

/// Maximum reexport follows before a chain is given up as
/// cyclic.
pub const MAX_REEXPORT_HOPS: usize = 64;

impl ExportGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_image(&mut self, install_name: &str, exports: ImageExports) {
        if !self.images.contains_key(install_name) {
            self.order.push(install_name.to_string());
        }
        self.images.insert(install_name.to_string(), exports);
    }

    pub fn image_count(&self) -> usize {
        self.order.len()
    }

    fn find_image(&self, library: &str) -> Option<&str> {
        if self.images.contains_key(library) {
            return self.order.iter().map(|s| s.as_str()).find(|n| *n == library);
        }
        // Dependencies record full paths (/usr/lib/libSystem.B.dylib)
        // while graphs key images by install name; match on the
        // final path component too.
        let base = library.rsplit('/').next().unwrap_or(library);
        self.order
            .iter()
            .map(|s| s.as_str())
            .find(|name| name.rsplit('/').next().unwrap_or(name) == base)
    }

    /// Two-level resolution: look `name` up in `image`, then
    /// follow reexports into the libraries they name. A
    /// reexport cycle ends as `Unresolved`, not a hang.
    pub fn resolve_in(&self, image: &str, name: &str) -> GraphResolution {
        // Dependencies name images by load-command path
        // (@rpath/libswiftCore.dylib, /usr/lib/libSystem.B.dylib)
        // while the graph keys by LC_ID_DYLIB; canonicalize the
        // entry image the same way reexport hops do.
        let mut current_image = self
            .find_image(image)
            .map(|found| found.to_string())
            .unwrap_or_else(|| image.to_string());
        let mut current_name = name.to_string();
        let mut visited: HashSet<(String, String)> = HashSet::new();
        let mut hops = 0usize;
        loop {
            if !visited.insert((current_image.clone(), current_name.clone()))
                || hops > MAX_REEXPORT_HOPS
            {
                return GraphResolution::Unresolved {
                    name: name.to_string(),
                    hops,
                };
            }
            let Some(exports) = self.images.get(&current_image) else {
                return GraphResolution::Unresolved {
                    name: name.to_string(),
                    hops,
                };
            };
            match exports.resolve(&current_name) {
                Some(ResolvedExport::Defined { address, weak, .. }) => {
                    return GraphResolution::Defined {
                        image: current_image,
                        address,
                        weak,
                    };
                }
                Some(ResolvedExport::StubAndResolver { stub, resolver }) => {
                    return GraphResolution::StubAndResolver {
                        image: current_image,
                        stub,
                        resolver,
                    };
                }
                Some(ResolvedExport::Reexport {
                    library,
                    imported_name,
                }) => {
                    hops += 1;
                    match library.and_then(|lib| self.find_image(&lib).map(|s| s.to_string())) {
                        Some(next) => {
                            current_image = next;
                            current_name = imported_name;
                        }
                        None => {
                            return GraphResolution::Unresolved {
                                name: name.to_string(),
                                hops,
                            };
                        }
                    }
                }
                None => {
                    return GraphResolution::Unresolved {
                        name: name.to_string(),
                        hops,
                    };
                }
            }
        }
    }

    /// Flat lookup across every image in insertion order,
    /// following reexports. A strong definition anywhere beats
    /// a weak one found earlier, the way dyld's flat search
    /// coalesces weak definitions.
    pub fn resolve_flat(&self, name: &str) -> GraphResolution {
        let mut weak_hit: Option<GraphResolution> = None;
        for image in &self.order {
            match self.resolve_in(image, name) {
                hit @ GraphResolution::Defined { weak: false, .. } => return hit,
                hit @ GraphResolution::StubAndResolver { .. } => return hit,
                hit @ GraphResolution::Defined { weak: true, .. } => {
                    if weak_hit.is_none() {
                        weak_hit = Some(hit);
                    }
                }
                GraphResolution::Unresolved { .. } => {}
            }
        }
        weak_hit.unwrap_or(GraphResolution::Unresolved {
            name: name.to_string(),
            hops: 0,
        })
    }
}

// ---------------------------------------------------------------------
// Dependency load order
// ---------------------------------------------------------------------

/// One image in a load-order problem: its install name and
/// the install names it depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageNode {
    pub install_name: String,
    pub dependencies: Vec<String>,
}

impl ImageNode {
    pub fn from_image(image: &MachOImage) -> Self {
        Self {
            install_name: image.install_name.clone().unwrap_or_default(),
            dependencies: image
                .dependencies
                .iter()
                .map(|dep| dep.name.clone())
                .collect(),
        }
    }
}

/// A computed load plan: images in dependency-first order,
/// plus the dependencies that name libraries outside the set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadPlan {
    pub order: Vec<String>,
    pub externals: Vec<String>,
}

/// Topologically sort `nodes` so every image loads after the
/// images it depends on. Ties keep input order, so the plan
/// is deterministic. Dependencies naming libraries outside
/// the set are collected as externals (system frameworks load
/// from the HLE, not from the bundle). A dependency cycle is
/// a typed error naming the images left in the cycle.
pub fn load_order(nodes: &[ImageNode]) -> Result<LoadPlan, LoaderError> {
    let known: HashSet<&str> = nodes.iter().map(|n| n.install_name.as_str()).collect();
    // Dependencies record load-command paths (@rpath/libswiftCore.dylib)
    // while nodes key by LC_ID_DYLIB; canonicalize a dependency to
    // the node whose install name shares its final component when
    // that match is unique, so edges and externals reflect the set.
    let canonical = |dep: &str| -> Option<&str> {
        if known.contains(dep) {
            return nodes
                .iter()
                .map(|n| n.install_name.as_str())
                .find(|name| *name == dep);
        }
        let base = dep.rsplit('/').next().unwrap_or(dep);
        let mut hits = nodes
            .iter()
            .map(|n| n.install_name.as_str())
            .filter(|name| name.rsplit('/').next().unwrap_or(name) == base);
        match (hits.next(), hits.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    };
    let mut externals: Vec<String> = Vec::new();
    let mut remaining: Vec<&ImageNode> = nodes.iter().collect();
    let mut placed: HashSet<&str> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    for node in nodes {
        for dep in &node.dependencies {
            if canonical(dep).is_none() && !externals.contains(dep) {
                externals.push(dep.clone());
            }
        }
    }
    while !remaining.is_empty() {
        let before = remaining.len();
        let mut next: Vec<&ImageNode> = Vec::new();
        for node in remaining {
            let ready = node.dependencies.iter().all(|dep| match canonical(dep) {
                Some(name) => placed.contains(name),
                None => true,
            });
            if ready {
                placed.insert(node.install_name.as_str());
                order.push(node.install_name.clone());
            } else {
                next.push(node);
            }
        }
        if next.len() == before {
            let cycle: Vec<String> = next.iter().map(|n| n.install_name.clone()).collect();
            return Err(LoaderError::DependencyCycle(cycle));
        }
        remaining = next;
    }
    Ok(LoadPlan { order, externals })
}

#[cfg(test)]
mod tests {
    use super::*;
    use macho_parser::{Architecture, Dependency, DyldInfo, FileType, Region};

    fn push_uleb(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if v == 0 {
                return;
            }
        }
    }

    fn push_cstr(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    }

    /// A trie exporting `_answer` (defined, 0x100), `_weak`
    /// (weak definition, 0x200), `_fwd` (reexport of `_real`
    /// from dependency 1), and `_stubbed` (stub 0x300,
    /// resolver 0x400). Root has four children; offsets are
    /// computed by building nodes into a list first.
    fn rich_trie() -> Vec<u8> {
        fn terminal(flags: u64, fields: &[u64], name: Option<&str>) -> Vec<u8> {
            let mut term = Vec::new();
            push_uleb(&mut term, flags);
            for field in fields {
                push_uleb(&mut term, *field);
            }
            if let Some(name) = name {
                push_cstr(&mut term, name);
            }
            let mut node = Vec::new();
            push_uleb(&mut node, term.len() as u64);
            node.extend_from_slice(&term);
            node.push(0); // no children
            node
        }
        let nodes = [
            ("_answer", terminal(0, &[0x100], None)),
            ("_weak", terminal(0x04, &[0x200], None)),
            ("_fwd", terminal(0x08, &[1], Some("_real"))),
            ("_stubbed", terminal(0x10, &[0x300, 0x400], None)),
        ];
        // Root: terminal 0, 4 children. Compute child offsets.
        let mut root = Vec::new();
        root.push(0);
        root.push(4);
        let mut offsets = Vec::new();
        // Root size depends on the offsets' uleb sizes; all
        // offsets here fit one byte, so root is fixed-size.
        let root_len = 2 + nodes.iter().map(|(label, _)| label.len() + 2).sum::<usize>();
        let mut cursor = root_len;
        for (_, node) in &nodes {
            offsets.push(cursor);
            cursor += node.len();
        }
        for ((label, _), offset) in nodes.iter().zip(&offsets) {
            push_cstr(&mut root, label);
            push_uleb(&mut root, *offset as u64);
        }
        assert_eq!(root.len(), root_len);
        let mut trie = root;
        for (_, node) in &nodes {
            trie.extend_from_slice(node);
        }
        trie
    }

    fn test_image(exports_trie: Option<Region>, dyld_info: Option<DyldInfo>) -> MachOImage {
        MachOImage {
            architecture: Architecture::Arm64,
            file_type: FileType::Dylib,
            flags: 0,
            segments: Vec::new(),
            dependencies: vec![Dependency {
                name: "/usr/lib/libReal.dylib".to_string(),
                weak: false,
                timestamp: 0,
                current_version: 0,
                compatibility_version: 0,
            }],
            install_name: Some("@rpath/libTest.dylib".to_string()),
            rpaths: Vec::new(),
            exports_trie,
            chained_fixups: None,
            dyld_info,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: Vec::new(),
        }
    }

    #[test]
    fn exports_from_trie_command_without_dyld_info() {
        let trie = rich_trie();
        let region = Region {
            offset: 0,
            size: trie.len() as u32,
        };
        let image = test_image(Some(region), None);
        let exports = ImageExports::from_image(&trie, &image, 0x1000_0000).expect("builds");
        assert_eq!(exports.source(), TrieSource::ExportsTrieCommand);
        assert_eq!(exports.defined_count(), 3);
        assert_eq!(exports.reexport_count(), 1);
        assert_eq!(
            exports.resolve("_answer"),
            Some(ResolvedExport::Defined {
                address: 0x1000_0100,
                weak: false,
                kind: ExportSymbolKind::Regular,
            })
        );
        assert_eq!(
            exports.resolve("_weak"),
            Some(ResolvedExport::Defined {
                address: 0x1000_0200,
                weak: true,
                kind: ExportSymbolKind::Regular,
            })
        );
        assert_eq!(
            exports.resolve("_stubbed"),
            Some(ResolvedExport::StubAndResolver {
                stub: 0x1000_0300,
                resolver: 0x1000_0400,
            })
        );
        assert_eq!(
            exports.resolve("_fwd"),
            Some(ResolvedExport::Reexport {
                library: Some("/usr/lib/libReal.dylib".to_string()),
                imported_name: "_real".to_string(),
            })
        );
        assert_eq!(exports.resolve("_missing"), None);
    }

    #[test]
    fn exports_fall_back_to_dyld_info_range() {
        let trie = rich_trie();
        let info = DyldInfo {
            rebase_offset: 0,
            rebase_size: 0,
            bind_offset: 0,
            bind_size: 0,
            weak_bind_offset: 0,
            weak_bind_size: 0,
            lazy_bind_offset: 0,
            lazy_bind_size: 0,
            export_offset: 0,
            export_size: trie.len() as u32,
        };
        let image = test_image(None, Some(info));
        let exports = ImageExports::from_image(&trie, &image, 0).expect("builds");
        assert_eq!(exports.source(), TrieSource::DyldInfo);
        assert!(matches!(
            exports.resolve("_answer"),
            Some(ResolvedExport::Defined { address: 0x100, .. })
        ));
        // No trie anywhere: empty table, not an error.
        let image = test_image(None, None);
        let exports = ImageExports::from_image(&trie, &image, 0).expect("builds");
        assert_eq!(exports.source(), TrieSource::None);
        assert_eq!(exports.resolve("_answer"), None);
    }

    fn exports_of(trie: &[u8], slide: u64) -> ImageExports {
        let region = Region {
            offset: 0,
            size: trie.len() as u32,
        };
        ImageExports::from_image(trie, &test_image(Some(region), None), slide).expect("builds")
    }

    fn simple_trie(entries: &[(&str, u64, u64)]) -> Vec<u8> {
        // entries: (name, flags, address). Root + leaf nodes.
        let mut nodes: Vec<Vec<u8>> = Vec::new();
        for (_, flags, address) in entries {
            let mut term = Vec::new();
            push_uleb(&mut term, *flags);
            push_uleb(&mut term, *address);
            let mut node = Vec::new();
            push_uleb(&mut node, term.len() as u64);
            node.extend_from_slice(&term);
            node.push(0);
            nodes.push(node);
        }
        let root_len = 2 + entries.iter().map(|(n, _, _)| n.len() + 2).sum::<usize>();
        let mut root = Vec::new();
        root.push(0);
        root.push(entries.len() as u8);
        let mut cursor = root_len;
        let mut offsets = Vec::new();
        for node in &nodes {
            offsets.push(cursor);
            cursor += node.len();
        }
        for ((name, _, _), offset) in entries.iter().zip(&offsets) {
            push_cstr(&mut root, name);
            push_uleb(&mut root, *offset as u64);
        }
        let mut trie = root;
        for node in nodes {
            trie.extend_from_slice(&node);
        }
        trie
    }

    #[test]
    fn graph_follows_reexport_into_named_library() {
        let mut graph = ExportGraph::new();
        graph.add_image("libTest.dylib", exports_of(&rich_trie(), 0x1000_0000));
        graph.add_image(
            "libReal.dylib",
            exports_of(&simple_trie(&[("_real", 0, 0x500)]), 0x2000_0000),
        );
        assert_eq!(
            graph.resolve_in("libTest.dylib", "_fwd"),
            GraphResolution::Defined {
                image: "libReal.dylib".to_string(),
                address: 0x2000_0500,
                weak: false,
            }
        );
        assert_eq!(
            graph.resolve_in("libTest.dylib", "_stubbed"),
            GraphResolution::StubAndResolver {
                image: "libTest.dylib".to_string(),
                stub: 0x1000_0300,
                resolver: 0x1000_0400,
            }
        );
        assert!(matches!(
            graph.resolve_in("libTest.dylib", "_nope"),
            GraphResolution::Unresolved { .. }
        ));
    }

    #[test]
    fn graph_flat_lookup_prefers_strong_over_weak() {
        let mut graph = ExportGraph::new();
        graph.add_image(
            "libWeak.dylib",
            exports_of(&simple_trie(&[("_shared", 0x04, 0x10)]), 0x1000_0000),
        );
        graph.add_image(
            "libStrong.dylib",
            exports_of(&simple_trie(&[("_shared", 0, 0x20)]), 0x2000_0000),
        );
        assert_eq!(
            graph.resolve_flat("_shared"),
            GraphResolution::Defined {
                image: "libStrong.dylib".to_string(),
                address: 0x2000_0020,
                weak: false,
            }
        );
        // With only the weak definition present, it wins.
        let mut graph = ExportGraph::new();
        graph.add_image(
            "libWeak.dylib",
            exports_of(&simple_trie(&[("_shared", 0x04, 0x10)]), 0x1000_0000),
        );
        assert_eq!(
            graph.resolve_flat("_shared"),
            GraphResolution::Defined {
                image: "libWeak.dylib".to_string(),
                address: 0x1000_0010,
                weak: true,
            }
        );
    }

    #[test]
    fn graph_reexport_cycle_ends_unresolved() {
        // libA reexports _x from libB; libB reexports _x from libA.
        fn reexport_trie(ordinal: u64) -> Vec<u8> {
            let mut term = Vec::new();
            push_uleb(&mut term, 0x08);
            push_uleb(&mut term, ordinal);
            push_cstr(&mut term, ""); // same name
            let mut node = Vec::new();
            push_uleb(&mut node, term.len() as u64);
            node.extend_from_slice(&term);
            node.push(0);
            let mut trie = Vec::new();
            trie.push(0);
            trie.push(1);
            push_cstr(&mut trie, "_x");
            // Child node follows this offset byte: 0,1,"_x\0",5.
            push_uleb(&mut trie, 6);
            trie.extend_from_slice(&node);
            trie
        }
        fn image_with_dep(dep: &str) -> MachOImage {
            let mut image = test_image(None, None);
            image.dependencies = vec![Dependency {
                name: dep.to_string(),
                weak: false,
                timestamp: 0,
                current_version: 0,
                compatibility_version: 0,
            }];
            image
        }
        let trie_a = reexport_trie(1);
        let trie_b = reexport_trie(1);
        let region = |t: &[u8]| Region {
            offset: 0,
            size: t.len() as u32,
        };
        let mut graph = ExportGraph::new();
        graph.add_image(
            "libA.dylib",
            ImageExports::from_image(
                &trie_a,
                &{
                    let mut img = image_with_dep("libB.dylib");
                    img.exports_trie = Some(region(&trie_a));
                    img
                },
                0,
            )
            .expect("builds"),
        );
        graph.add_image(
            "libB.dylib",
            ImageExports::from_image(
                &trie_b,
                &{
                    let mut img = image_with_dep("libA.dylib");
                    img.exports_trie = Some(region(&trie_b));
                    img
                },
                0,
            )
            .expect("builds"),
        );
        assert!(matches!(
            graph.resolve_in("libA.dylib", "_x"),
            GraphResolution::Unresolved { .. }
        ));
    }

    fn node(name: &str, deps: &[&str]) -> ImageNode {
        ImageNode {
            install_name: name.to_string(),
            dependencies: deps.iter().map(|d| d.to_string()).collect(),
        }
    }

    #[test]
    fn load_order_sorts_dependencies_first() {
        let nodes = vec![
            node("App", &["libB.dylib", "libC.dylib", "/usr/lib/libSystem.B.dylib"]),
            node("libB.dylib", &["libC.dylib"]),
            node("libC.dylib", &[]),
        ];
        let plan = load_order(&nodes).expect("orders");
        assert_eq!(
            plan.order,
            vec!["libC.dylib".to_string(), "libB.dylib".to_string(), "App".to_string()]
        );
        assert_eq!(plan.externals, vec!["/usr/lib/libSystem.B.dylib".to_string()]);
    }

    #[test]
    fn load_order_is_stable_and_detects_cycles() {
        // Independent images keep input order.
        let nodes = vec![node("b", &[]), node("a", &[]), node("c", &["a"])];
        let plan = load_order(&nodes).expect("orders");
        assert_eq!(
            plan.order,
            vec!["b".to_string(), "a".to_string(), "c".to_string()]
        );
        // A cycle is a typed error naming the stuck images.
        let nodes = vec![node("x", &["y"]), node("y", &["x"]), node("z", &[])];
        match load_order(&nodes) {
            Err(LoaderError::DependencyCycle(names)) => {
                assert_eq!(names.len(), 2);
                assert!(names.contains(&"x".to_string()));
                assert!(names.contains(&"y".to_string()));
            }
            other => panic!("expected cycle error, got {other:?}"),
        }
        // Empty input orders to an empty plan.
        let plan = load_order(&[]).expect("orders");
        assert!(plan.order.is_empty() && plan.externals.is_empty());
    }

    #[test]
    fn absolute_exports_resolve_without_slide() {
        let exports = ImageExports {
            entries: vec![
                ExportEntry {
                    name: "__swiftImmortalRefCount".to_string(),
                    flags: 2,
                    kind: ExportSymbolKind::Absolute,
                    address: 0x8000_0004_ffff_ffff,
                    reexport_from: None,
                    resolver: None,
                },
                ExportEntry {
                    name: "_regular".to_string(),
                    flags: 0,
                    kind: ExportSymbolKind::Regular,
                    address: 0x1234,
                    reexport_from: None,
                    resolver: None,
                },
            ],
            slide: 0x5e00_0000,
            source: TrieSource::ExportsTrieCommand,
            dependencies: Vec::new(),
        };
        assert_eq!(
            exports.resolve("__swiftImmortalRefCount"),
            Some(ResolvedExport::Defined {
                address: 0x8000_0004_ffff_ffff,
                weak: false,
                kind: ExportSymbolKind::Absolute,
            })
        );
        assert_eq!(
            exports.resolve("_regular"),
            Some(ResolvedExport::Defined {
                address: 0x5e00_1234,
                weak: false,
                kind: ExportSymbolKind::Regular,
            })
        );
    }
}
