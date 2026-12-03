//! Dyld round 7 (Milestone 90): export trie walks with
//! reexport ordinal resolution, weak definition coalescing
//! applied to bind sites, and initializer ordering with
//! terminator registration.
//!
//! Resolution walks the real trie bytes through
//! `lookup_export`. A reexport terminal carries a 1-based
//! library ordinal into the reexporting image's dependent
//! library list; the walk follows it (with the import name
//! when present), detects cycles by visited
//! (image, symbol) pairs, and falls back to a flat
//! load-order search only when the caller asks for it, the
//! way `BIND_SPECIAL_DYLIB_FLAT_LOOKUP` binds do.
//! Stub-and-resolver terminals resolve to the stub, with
//! the resolver address reported alongside.
//!
//! Coalescing follows dyld's weak definition rule: the
//! first strong definition in load order wins; with no
//! strong definition the first weak one wins. Later
//! definitions are shadowed, and weak bind sites rewrite
//! to the winner.
//!
//! Initializers run in dependency order; a failing
//! initializer marks its image failed and every dependent
//! is skipped, while images that already initialized keep
//! their terminators. Terminators run in reverse
//! initialization order, last-registered first within an
//! image (`__cxa_atexit` order).

use std::collections::HashMap;

use crate::round4::ImageExports4;
use crate::{
    lookup_export, walk_exports, DyldError, ExportSymbol,
    EXPORT_SYMBOL_FLAGS_REEXPORT, EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER,
    EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION,
};

// ---------------------------------------------------------------
// Trie walks and reexport ordinal resolution
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrieEntryKind7 {
    Definition,
    WeakDefinition,
    Reexport,
    StubAndResolver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrieEntry7 {
    pub name: String,
    pub kind: TrieEntryKind7,
    pub address: u64,
    pub reexport_ordinal: Option<u64>,
    pub import_name: Option<String>,
    pub resolver: Option<u64>,
}

/// Enumerate a trie through `walk_exports`, classifying
/// each terminal.
pub fn walk_trie7(trie: &[u8]) -> Result<Vec<TrieEntry7>, DyldError> {
    let symbols = walk_exports(trie)?;
    Ok(symbols.iter().map(classify7).collect())
}

fn classify7(symbol: &ExportSymbol) -> TrieEntry7 {
    let kind = if symbol.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
        TrieEntryKind7::StubAndResolver
    } else if symbol.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
        TrieEntryKind7::Reexport
    } else if symbol.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION != 0 {
        TrieEntryKind7::WeakDefinition
    } else {
        TrieEntryKind7::Definition
    };
    TrieEntry7 {
        name: symbol.name.clone(),
        kind,
        address: symbol.address,
        reexport_ordinal: if kind == TrieEntryKind7::Reexport {
            Some(symbol.address)
        } else {
            None
        },
        import_name: symbol.reexport.clone(),
        resolver: symbol.stub_and_resolver.map(|(_, resolver)| resolver),
    }
}

/// One image in the resolver's load list: its exports and
/// its dependent libraries as indices into the same list
/// (ordinal 1 is `deps[0]`).
#[derive(Debug, Clone)]
pub struct ResolverImage7 {
    pub name: String,
    pub trie: Vec<u8>,
    pub deps: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution7 {
    Definition {
        image: usize,
        address: u64,
        weak: bool,
    },
    StubAndResolver {
        image: usize,
        stub: u64,
        resolver: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop7 {
    pub image: usize,
    pub symbol: String,
    /// The reexport ordinal followed out of this image,
    /// when this hop reexported.
    pub via_ordinal: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved7 {
    pub resolution: Resolution7,
    pub hops: Vec<Hop7>,
    pub flat_fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError7 {
    Cycle(Vec<(usize, String)>),
    NotFound(String),
    BadOrdinal { image: usize, ordinal: u64 },
    Trie(DyldError),
}

impl From<DyldError> for ResolveError7 {
    fn from(err: DyldError) -> Self {
        ResolveError7::Trie(err)
    }
}

/// Resolves symbols across images by walking export tries
/// and following reexport ordinals.
pub struct TrieResolver7 {
    images: Vec<ResolverImage7>,
}

impl TrieResolver7 {
    pub fn new(images: Vec<ResolverImage7>) -> Self {
        Self { images }
    }

    pub fn image_count7(&self) -> usize {
        self.images.len()
    }

    /// Resolve `symbol` as seen from image `from_image`.
    /// With `flat_fallback`, a chain that ends without a
    /// definition retries as a flat load-order search.
    pub fn resolve7(
        &self,
        from_image: usize,
        symbol: &str,
        flat_fallback: bool,
    ) -> Result<Resolved7, ResolveError7> {
        match self.resolve_chain7(from_image, symbol) {
            Ok(resolved) => Ok(resolved),
            Err(ResolveError7::NotFound(_)) if flat_fallback => {
                self.resolve_flat7(symbol)
            }
            Err(err) => Err(err),
        }
    }

    fn resolve_chain7(
        &self,
        from_image: usize,
        symbol: &str,
    ) -> Result<Resolved7, ResolveError7> {
        let mut hops: Vec<Hop7> = Vec::new();
        let mut visited: Vec<(usize, String)> = Vec::new();
        let mut image = from_image;
        let mut name = symbol.to_string();
        loop {
            if visited.contains(&(image, name.clone())) {
                let mut cycle = visited.clone();
                cycle.push((image, name));
                return Err(ResolveError7::Cycle(cycle));
            }
            visited.push((image, name.clone()));
            let Some(img) = self.images.get(image) else {
                return Err(ResolveError7::BadOrdinal {
                    image,
                    ordinal: 0,
                });
            };
            let Some(found) = lookup_export(&img.trie, &name)? else {
                return Err(ResolveError7::NotFound(name));
            };
            if found.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
                let (stub, resolver) = found.stub_and_resolver.unwrap_or((found.address, 0));
                hops.push(Hop7 {
                    image,
                    symbol: name,
                    via_ordinal: None,
                });
                return Ok(Resolved7 {
                    resolution: Resolution7::StubAndResolver {
                        image,
                        stub,
                        resolver,
                    },
                    hops,
                    flat_fallback: false,
                });
            }
            if found.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
                let ordinal = found.address;
                hops.push(Hop7 {
                    image,
                    symbol: name.clone(),
                    via_ordinal: Some(ordinal),
                });
                if ordinal == 0 || ordinal as usize > img.deps.len() {
                    return Err(ResolveError7::BadOrdinal { image, ordinal });
                }
                let next = img.deps[ordinal as usize - 1];
                if let Some(import) = &found.reexport {
                    if !import.is_empty() {
                        name = import.clone();
                    }
                }
                image = next;
                continue;
            }
            hops.push(Hop7 {
                image,
                symbol: name,
                via_ordinal: None,
            });
            return Ok(Resolved7 {
                resolution: Resolution7::Definition {
                    image,
                    address: found.address,
                    weak: found.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION != 0,
                },
                hops,
                flat_fallback: false,
            });
        }
    }

    fn resolve_flat7(&self, symbol: &str) -> Result<Resolved7, ResolveError7> {
        for (index, img) in self.images.iter().enumerate() {
            if let Some(found) = lookup_export(&img.trie, symbol)? {
                if found.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
                    continue;
                }
                let resolution = if found.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
                    let (stub, resolver) =
                        found.stub_and_resolver.unwrap_or((found.address, 0));
                    Resolution7::StubAndResolver {
                        image: index,
                        stub,
                        resolver,
                    }
                } else {
                    Resolution7::Definition {
                        image: index,
                        address: found.address,
                        weak: found.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION != 0,
                    }
                };
                return Ok(Resolved7 {
                    resolution,
                    hops: vec![Hop7 {
                        image: index,
                        symbol: symbol.to_string(),
                        via_ordinal: None,
                    }],
                    flat_fallback: true,
                });
            }
        }
        Err(ResolveError7::NotFound(symbol.to_string()))
    }
}

// ---------------------------------------------------------------
// Weak definition coalescing
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalesceEntry7 {
    pub symbol: String,
    pub winner_image: usize,
    pub winner_address: u64,
    pub winner_weak: bool,
    /// Images whose definitions lost, in load order.
    pub shadowed: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalesceReport7 {
    pub entries: Vec<CoalesceEntry7>,
    /// Symbols with more than one definition.
    pub contested: usize,
}

/// Coalesce weak definitions across images in load order:
/// the first strong definition wins; with no strong
/// definition, the first weak one wins. Reexports and
/// stub-and-resolver terminals are not definitions and do
/// not compete.
pub fn coalesce7(images: &[ImageExports4]) -> Result<CoalesceReport7, DyldError> {
    let mut by_symbol: HashMap<String, Vec<(usize, u64, bool)>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for (index, image) in images.iter().enumerate() {
        for symbol in walk_exports(&image.trie)? {
            if symbol.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0
                || symbol.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0
            {
                continue;
            }
            let weak = symbol.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION != 0;
            let entry = by_symbol.entry(symbol.name.clone()).or_default();
            if entry.is_empty() {
                order.push(symbol.name.clone());
            }
            entry.push((index, symbol.address, weak));
        }
    }
    let mut entries = Vec::new();
    let mut contested = 0;
    for name in order {
        let defs = &by_symbol[&name];
        if defs.len() > 1 {
            contested += 1;
        }
        let winner = defs
            .iter()
            .find(|(_, _, weak)| !weak)
            .copied()
            .unwrap_or(defs[0]);
        let shadowed: Vec<usize> = defs
            .iter()
            .filter(|(image, _, _)| *image != winner.0)
            .map(|(image, _, _)| *image)
            .collect();
        entries.push(CoalesceEntry7 {
            symbol: name,
            winner_image: winner.0,
            winner_address: winner.1,
            winner_weak: winner.2,
            shadowed,
        });
    }
    Ok(CoalesceReport7 { entries, contested })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindSite7 {
    pub image: usize,
    pub symbol: String,
    pub address: u64,
    pub weak: bool,
}

/// Rewrite weak bind sites to their coalesced winner
/// addresses. Strong binds and symbols with no coalesced
/// entry are untouched. Returns the rewrite count.
pub fn apply_coalesce7(binds: &mut [BindSite7], report: &CoalesceReport7) -> usize {
    let mut rewritten = 0;
    for bind in binds.iter_mut() {
        if !bind.weak {
            continue;
        }
        if let Some(entry) = report.entries.iter().find(|e| e.symbol == bind.symbol) {
            if bind.address != entry.winner_address {
                bind.address = entry.winner_address;
                rewritten += 1;
            }
        }
    }
    rewritten
}

// ---------------------------------------------------------------
// Initializers and terminators
// ---------------------------------------------------------------

/// One initializer: a name, whether it succeeds, and the
/// terminators it registers (`__cxa_atexit` calls) in
/// registration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Initializer7 {
    pub name: String,
    pub succeeds: bool,
    pub terminators: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitImage7 {
    pub name: String,
    pub deps: Vec<usize>,
    pub initializers: Vec<Initializer7>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitStatus7 {
    Initialized,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport7 {
    /// Image indices in initialization completion order.
    pub order: Vec<usize>,
    pub status: Vec<InitStatus7>,
    /// (image, terminator) in registration order.
    pub registered_terminators: Vec<(usize, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitError7 {
    Cycle(Vec<usize>),
    BadDependency { image: usize, dep: usize },
}

/// Run initializers in dependency order (dependencies
/// first, ties by load order). An image whose initializer
/// fails is `Failed`; every image depending on it,
/// directly or transitively, is `Skipped` and its
/// initializers never run. Terminators register only from
/// initializers that ran.
pub fn run_initializers7(images: &[InitImage7]) -> Result<InitReport7, InitError7> {
    for (index, image) in images.iter().enumerate() {
        for dep in &image.deps {
            if *dep >= images.len() {
                return Err(InitError7::BadDependency {
                    image: index,
                    dep: *dep,
                });
            }
        }
    }
    // Kahn's algorithm with load-order tie-breaking; a
    // leftover set means a cycle.
    let mut indegree: Vec<usize> = images.iter().map(|i| i.deps.len()).collect();
    let mut ready: Vec<usize> = (0..images.len()).filter(|i| indegree[*i] == 0).collect();
    let mut topo: Vec<usize> = Vec::new();
    while !ready.is_empty() {
        ready.sort_unstable();
        let next = ready.remove(0);
        topo.push(next);
        for (index, image) in images.iter().enumerate() {
            if image.deps.contains(&next) {
                indegree[index] -= 1;
                if indegree[index] == 0 {
                    ready.push(index);
                }
            }
        }
    }
    if topo.len() != images.len() {
        let cycle: Vec<usize> = (0..images.len())
            .filter(|i| !topo.contains(i))
            .collect();
        return Err(InitError7::Cycle(cycle));
    }
    let mut status = vec![InitStatus7::Skipped; images.len()];
    let mut order = Vec::new();
    let mut registered: Vec<(usize, String)> = Vec::new();
    for &index in &topo {
        let image = &images[index];
        if image
            .deps
            .iter()
            .any(|dep| status[*dep] != InitStatus7::Initialized)
        {
            status[index] = InitStatus7::Skipped;
            continue;
        }
        let mut failed = false;
        for initializer in &image.initializers {
            for terminator in &initializer.terminators {
                registered.push((index, terminator.clone()));
            }
            if !initializer.succeeds {
                failed = true;
                break;
            }
        }
        if failed {
            status[index] = InitStatus7::Failed;
        } else {
            status[index] = InitStatus7::Initialized;
            order.push(index);
        }
    }
    Ok(InitReport7 {
        order,
        status,
        registered_terminators: registered,
    })
}

/// Run terminators in reverse registration order, the
/// `__cxa_atexit` stack discipline: for initialized
/// images that is reverse completion order with
/// last-registered first inside an image. Terminators
/// from a failed image's initializers that ran before
/// the failure still run (they registered); skipped
/// images registered nothing.
pub fn run_terminators7(report: &InitReport7) -> Vec<(usize, String)> {
    report.registered_terminators.iter().rev().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round4::ReexportTrieBuilder4;
    use crate::{
        EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION as WEAK, EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER,
    };

    fn image(name: &str, build: impl Fn(&mut ReexportTrieBuilder4), deps: Vec<usize>) -> ResolverImage7 {
        let mut builder = ReexportTrieBuilder4::new();
        build(&mut builder);
        ResolverImage7 {
            name: name.to_string(),
            trie: builder.build(),
            deps,
        }
    }

    #[test]
    fn walk_trie_classifies_terminals() {
        let img = image(
            "A",
            |b| {
                b.add("_strong", 0, 0x1000);
                b.add("_weak", WEAK, 0x2000);
                b.add_reexport("_re", 1, "_target");
            },
            vec![],
        );
        let entries = walk_trie7(&img.trie).unwrap();
        assert_eq!(entries.len(), 3);
        let by_name = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert_eq!(by_name("_strong").kind, TrieEntryKind7::Definition);
        assert_eq!(by_name("_weak").kind, TrieEntryKind7::WeakDefinition);
        assert_eq!(by_name("_re").kind, TrieEntryKind7::Reexport);
        assert_eq!(by_name("_re").reexport_ordinal, Some(1));
        assert_eq!(by_name("_re").import_name.as_deref(), Some("_target"));
    }

    #[test]
    fn resolve_follows_reexport_ordinals_with_import_names() {
        // A reexports _foo as _bar from its dep B (ordinal
        // 1); B reexports _bar from its dep C (ordinal 1);
        // C defines _bar.
        let a = image("A", |b| { b.add_reexport("_foo", 1, "_bar"); }, vec![1]);
        let b = image("B", |b| { b.add_reexport("_bar", 1, ""); }, vec![2]);
        let c = image("C", |b| { b.add("_bar", 0, 0xCAFE); }, vec![]);
        let resolver = TrieResolver7::new(vec![a, b, c]);
        let resolved = resolver.resolve7(0, "_foo", false).unwrap();
        assert_eq!(
            resolved.resolution,
            Resolution7::Definition {
                image: 2,
                address: 0xCAFE,
                weak: false
            }
        );
        assert_eq!(resolved.hops.len(), 3);
        assert_eq!(resolved.hops[0].via_ordinal, Some(1));
        assert_eq!(resolved.hops[1].symbol, "_bar");
        assert!(!resolved.flat_fallback);
    }

    #[test]
    fn resolve_cycle_and_bad_ordinal_are_named() {
        let a = image("A", |b| { b.add_reexport("_x", 1, ""); }, vec![1]);
        let b = image("B", |b| { b.add_reexport("_x", 1, ""); }, vec![0]);
        let resolver = TrieResolver7::new(vec![a, b]);
        match resolver.resolve7(0, "_x", false) {
            Err(ResolveError7::Cycle(cycle)) => {
                assert_eq!(cycle.len(), 3);
                assert_eq!(cycle[0], (0, "_x".to_string()));
            }
            other => panic!("expected cycle, got {other:?}"),
        }
        let c = image("C", |b| { b.add_reexport("_y", 3, ""); }, vec![0]);
        let resolver = TrieResolver7::new(vec![c]);
        assert_eq!(
            resolver.resolve7(0, "_y", false),
            Err(ResolveError7::BadOrdinal {
                image: 0,
                ordinal: 3
            })
        );
        assert_eq!(
            resolver.resolve7(0, "_missing", false),
            Err(ResolveError7::NotFound("_missing".to_string()))
        );
    }

    #[test]
    fn resolve_flat_fallback_and_stub_resolver() {
        let a = image("A", |b| { b.add("_only_a", 0, 0xA0); }, vec![]);
        let mut builder = ReexportTrieBuilder4::new();
        builder.add("_only_b", 0, 0xB0);
        // Stub-and-resolver terminal via a raw symbol.
        let b = ResolverImage7 {
            name: "B".to_string(),
            trie: builder.build(),
            deps: vec![],
        };
        let resolver = TrieResolver7::new(vec![a, b]);
        // From A, _only_b is not in A's chain; flat finds B.
        let resolved = resolver.resolve7(0, "_only_b", true).unwrap();
        assert!(resolved.flat_fallback);
        assert_eq!(
            resolved.resolution,
            Resolution7::Definition {
                image: 1,
                address: 0xB0,
                weak: false
            }
        );
        assert!(resolver.resolve7(0, "_only_b", false).is_err());
    }

    #[test]
    fn resolve_stub_and_resolver_terminal() {
        // The builder writes stub/resolver words (0, 0)
        // when the flag is set without a pair.
        let mut builder = ReexportTrieBuilder4::new();
        builder.add("_stubbed", EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER, 0x5000);
        let img = ResolverImage7 {
            name: "S".to_string(),
            trie: builder.build(),
            deps: vec![],
        };
        let entries = walk_trie7(&img.trie).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, TrieEntryKind7::StubAndResolver);
        assert_eq!(entries[0].resolver, Some(0));
        let resolver = TrieResolver7::new(vec![img]);
        let resolved = resolver.resolve7(0, "_stubbed", false).unwrap();
        assert_eq!(
            resolved.resolution,
            Resolution7::StubAndResolver {
                image: 0,
                stub: 0,
                resolver: 0
            }
        );
    }

    #[test]
    fn coalesce_first_strong_wins_then_first_weak() {
        let mk = |name: &str, defs: &[(&str, u64, u64)]| {
            let mut builder = ReexportTrieBuilder4::new();
            for (sym, flags, addr) in defs {
                builder.add(sym, *flags, *addr);
            }
            ImageExports4 {
                name: name.to_string(),
                trie: builder.build(),
            }
        };
        let images = vec![
            mk("A", &[("_tmpl", WEAK, 0x1111), ("_both", WEAK, 0x1000)]),
            mk("B", &[("_tmpl", WEAK, 0x2222), ("_both", 0, 0x2000)]),
            mk("C", &[("_both", 0, 0x3000)]),
        ];
        let report = coalesce7(&images).unwrap();
        assert_eq!(report.contested, 2);
        let tmpl = report.entries.iter().find(|e| e.symbol == "_tmpl").unwrap();
        // No strong definition: first weak wins.
        assert_eq!(tmpl.winner_image, 0);
        assert_eq!(tmpl.winner_address, 0x1111);
        assert!(tmpl.winner_weak);
        assert_eq!(tmpl.shadowed, vec![1]);
        let both = report.entries.iter().find(|e| e.symbol == "_both").unwrap();
        // First strong (B) beats the earlier weak and the
        // later strong.
        assert_eq!(both.winner_image, 1);
        assert_eq!(both.winner_address, 0x2000);
        assert!(!both.winner_weak);
        assert_eq!(both.shadowed, vec![0, 2]);
    }

    #[test]
    fn coalesce_rewrites_weak_binds_only() {
        let mk = |defs: &[(&str, u64, u64)]| {
            let mut builder = ReexportTrieBuilder4::new();
            for (sym, flags, addr) in defs {
                builder.add(sym, *flags, *addr);
            }
            ImageExports4 {
                name: "X".to_string(),
                trie: builder.build(),
            }
        };
        let images = vec![
            mk(&[("_tmpl", WEAK, 0x1111)]),
            mk(&[("_tmpl", 0, 0x2222)]),
        ];
        let report = coalesce7(&images).unwrap();
        let mut binds = vec![
            BindSite7 {
                image: 0,
                symbol: "_tmpl".to_string(),
                address: 0x1111,
                weak: true,
            },
            BindSite7 {
                image: 1,
                symbol: "_tmpl".to_string(),
                address: 0x2222,
                weak: false,
            },
            BindSite7 {
                image: 0,
                symbol: "_other".to_string(),
                address: 0x9999,
                weak: true,
            },
        ];
        assert_eq!(apply_coalesce7(&mut binds, &report), 1);
        assert_eq!(binds[0].address, 0x2222);
        assert_eq!(binds[1].address, 0x2222);
        assert_eq!(binds[2].address, 0x9999);
    }

    fn init_image(name: &str, deps: Vec<usize>, inits: Vec<Initializer7>) -> InitImage7 {
        InitImage7 {
            name: name.to_string(),
            deps,
            initializers: inits,
        }
    }

    fn init(name: &str, succeeds: bool, terms: &[&str]) -> Initializer7 {
        Initializer7 {
            name: name.to_string(),
            succeeds,
            terminators: terms.iter().map(|t| t.to_string()).collect(),
        }
    }

    #[test]
    fn initializers_run_in_dependency_order() {
        let images = vec![
            init_image("App", vec![1], vec![init("app_init", true, &["app_term"])]),
            init_image("Lib", vec![2], vec![init("lib_init", true, &["lib_term"])]),
            init_image("Core", vec![], vec![init("core_init", true, &["core_term"])]),
        ];
        let report = run_initializers7(&images).unwrap();
        assert_eq!(report.order, vec![2, 1, 0]);
        assert!(report
            .status
            .iter()
            .all(|s| *s == InitStatus7::Initialized));
        let terms = run_terminators7(&report);
        assert_eq!(
            terms,
            vec![
                (0, "app_term".to_string()),
                (1, "lib_term".to_string()),
                (2, "core_term".to_string())
            ]
        );
    }

    #[test]
    fn initializer_failure_skips_dependents_but_keeps_terminators() {
        let images = vec![
            init_image("App", vec![1], vec![init("app_init", true, &["app_term"])]),
            init_image(
                "Lib",
                vec![],
                vec![
                    init("lib_a", true, &["lib_term_a"]),
                    init("lib_b", false, &["lib_term_b"]),
                    init("lib_c", true, &["lib_term_c"]),
                ],
            ),
            init_image("Solo", vec![], vec![init("solo_init", true, &["solo_term"])]),
        ];
        let report = run_initializers7(&images).unwrap();
        assert_eq!(report.status[1], InitStatus7::Failed);
        assert_eq!(report.status[0], InitStatus7::Skipped);
        assert_eq!(report.status[2], InitStatus7::Initialized);
        assert_eq!(report.order, vec![2]);
        // lib_c never ran; its terminator never registered.
        assert!(!report
            .registered_terminators
            .iter()
            .any(|(_, t)| t == "lib_term_c"));
        let terms = run_terminators7(&report);
        // Solo (initialized) terminates before Lib's
        // registered terminators; Lib's run LIFO.
        assert_eq!(
            terms,
            vec![
                (2, "solo_term".to_string()),
                (1, "lib_term_b".to_string()),
                (1, "lib_term_a".to_string())
            ]
        );
    }

    #[test]
    fn initializer_cycle_and_bad_dep_are_errors() {
        let images = vec![
            init_image("A", vec![1], vec![]),
            init_image("B", vec![0], vec![]),
        ];
        assert_eq!(
            run_initializers7(&images),
            Err(InitError7::Cycle(vec![0, 1]))
        );
        let images = vec![init_image("A", vec![5], vec![])];
        assert_eq!(
            run_initializers7(&images),
            Err(InitError7::BadDependency { image: 0, dep: 5 })
        );
    }
}
