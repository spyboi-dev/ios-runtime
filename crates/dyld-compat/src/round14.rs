//! Round 14: two-level namespace lookup with reexport ordinal
//! remapping, interposing table application over bind plans,
//! prebound symbol validation and application.

use std::collections::{HashMap, HashSet};

// ---------- Two-level namespace lookup ----------

/// Bind ordinals, as in dyld's bind opcodes and chained
/// fixup imports.
pub const ORDINAL_SELF_14: i64 = 0;
pub const ORDINAL_MAIN_14: i64 = -1;
pub const ORDINAL_FLAT_14: i64 = -2;
pub const ORDINAL_WEAK_14: i64 = -3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Export14 {
    Defined { addr: u64, weak: bool },
    /// Reexport through this image's dependency ordinal,
    /// optionally under a different name.
    Reexport { ordinal: i64, import_name: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image14 {
    pub name: String,
    pub exports: HashMap<String, Export14>,
    /// Dependency image names in ordinal order (ordinal 1 is
    /// the first entry).
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwoLevelOutcome14 {
    Found {
        image: String,
        addr: u64,
        weak: bool,
        /// Images the lookup passed through, starting with
        /// the image the ordinal named.
        via: Vec<String>,
    },
    NotFound,
    BadOrdinal(i64),
    Cycle { path: Vec<String> },
    UnknownImage(String),
}

/// Two-level namespace lookup. A positive ordinal names one
/// dependency of the referencing image and the search stays
/// in that library: a miss there is a miss even when another
/// loaded image exports the symbol, which is the whole
/// point of two-level namespaces. Reexports are followed
/// with the ordinal remapped into the reexporting image's
/// own dependency list. The special ordinals select the
/// referencing image itself, the main executable, flat
/// lookup over every image in load order, or weak lookup,
/// which prefers a strong definition anywhere over a weak
/// one in load order.
#[derive(Debug, Default)]
pub struct TwoLevel14 {
    images: Vec<Image14>,
    main_executable: Option<String>,
}

impl TwoLevel14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn add_image14(&mut self, image: Image14) {
        self.images.push(image);
    }

    pub fn set_main14(&mut self, name: &str) {
        self.main_executable = Some(name.to_string());
    }

    fn image14(&self, name: &str) -> Option<&Image14> {
        self.images.iter().find(|i| i.name == name)
    }

    fn lookup_in_image14(
        &self,
        image_name: &str,
        symbol: &str,
        via: &mut Vec<String>,
        seen: &mut HashSet<(String, String)>,
    ) -> TwoLevelOutcome14 {
        let Some(image) = self.image14(image_name) else {
            return TwoLevelOutcome14::UnknownImage(image_name.to_string());
        };
        via.push(image_name.to_string());
        if !seen.insert((image_name.to_string(), symbol.to_string())) {
            return TwoLevelOutcome14::Cycle { path: via.clone() };
        }
        match image.exports.get(symbol) {
            Some(Export14::Defined { addr, weak }) => TwoLevelOutcome14::Found {
                image: image_name.to_string(),
                addr: *addr,
                weak: *weak,
                via: via.clone(),
            },
            Some(Export14::Reexport {
                ordinal,
                import_name,
            }) => {
                let next_symbol = import_name.clone().unwrap_or_else(|| symbol.to_string());
                match self.resolve_ordinal14(image, *ordinal) {
                    Ok(target) => self.lookup_in_image14(&target, &next_symbol, via, seen),
                    Err(outcome) => outcome,
                }
            }
            None => TwoLevelOutcome14::NotFound,
        }
    }

    fn resolve_ordinal14(
        &self,
        from: &Image14,
        ordinal: i64,
    ) -> Result<String, TwoLevelOutcome14> {
        match ordinal {
            ORDINAL_SELF_14 => Ok(from.name.clone()),
            ORDINAL_MAIN_14 => self
                .main_executable
                .clone()
                .ok_or(TwoLevelOutcome14::BadOrdinal(ordinal)),
            ORDINAL_FLAT_14 | ORDINAL_WEAK_14 => Err(TwoLevelOutcome14::BadOrdinal(ordinal)),
            positive if positive >= 1 => from
                .dependencies
                .get((positive - 1) as usize)
                .cloned()
                .ok_or(TwoLevelOutcome14::BadOrdinal(ordinal)),
            _ => Err(TwoLevelOutcome14::BadOrdinal(ordinal)),
        }
    }

    fn flat_lookup14(&self, symbol: &str, weak_lookup: bool) -> TwoLevelOutcome14 {
        let mut weak_hit: Option<TwoLevelOutcome14> = None;
        for image in &self.images {
            let mut via = Vec::new();
            let mut seen = HashSet::new();
            let outcome = self.lookup_in_image14(&image.name, symbol, &mut via, &mut seen);
            match outcome {
                TwoLevelOutcome14::Found { weak, .. } => {
                    if !weak_lookup || !weak {
                        return outcome;
                    }
                    if weak_hit.is_none() {
                        weak_hit = Some(outcome);
                    }
                }
                TwoLevelOutcome14::Cycle { .. } => return outcome,
                _ => {}
            }
        }
        weak_hit.unwrap_or(TwoLevelOutcome14::NotFound)
    }

    /// Look up `symbol` as referenced from `from_image` with
    /// the given bind ordinal.
    pub fn lookup14(&self, from_image: &str, ordinal: i64, symbol: &str) -> TwoLevelOutcome14 {
        let Some(from) = self.image14(from_image) else {
            return TwoLevelOutcome14::UnknownImage(from_image.to_string());
        };
        match ordinal {
            ORDINAL_FLAT_14 => self.flat_lookup14(symbol, false),
            ORDINAL_WEAK_14 => self.flat_lookup14(symbol, true),
            _ => match self.resolve_ordinal14(from, ordinal) {
                Ok(target) => {
                    let mut via = Vec::new();
                    let mut seen = HashSet::new();
                    self.lookup_in_image14(&target, symbol, &mut via, &mut seen)
                }
                Err(outcome) => outcome,
            },
        }
    }
}

// ---------- Interposing table application ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpose14 {
    /// The replacement implementation's address.
    pub replacement: u64,
    /// The symbol being interposed.
    pub replacee_symbol: String,
    /// The image that declares the interpose.
    pub interposer_image: String,
    /// True for interposes from DYLD_INSERT_LIBRARIES
    /// libraries, which apply before the main executable's
    /// own interposes.
    pub from_inserted_library: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindSite14 {
    pub image: String,
    pub symbol: String,
    pub resolved: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterposeReport14 {
    pub rewritten: Vec<BindSite14>,
    pub interposed_count: usize,
    /// Interposes whose replacee no bind referenced.
    pub unused: Vec<String>,
    /// Interpose chains that looped, named by symbol.
    pub cycles: Vec<String>,
}

/// Interposing table application. Binds to an interposed
/// symbol are rewritten to the replacement, except binds
/// inside the interposing image itself, which keep the
/// original so the replacement can call through. Among
/// several interposes of one symbol the last one wins, with
/// inserted-library interposes ordered before the main
/// executable's. A replacement that is itself interposed
/// resolves through the chain; a chain that loops leaves
/// the bind at its original target and is reported.
#[derive(Debug, Default)]
pub struct InterposeTable14 {
    interposes: Vec<Interpose14>,
}

impl InterposeTable14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn add14(&mut self, interpose: Interpose14) {
        self.interposes.push(interpose);
    }

    fn ordered14(&self) -> Vec<&Interpose14> {
        let mut inserted: Vec<&Interpose14> = self
            .interposes
            .iter()
            .filter(|i| i.from_inserted_library)
            .collect();
        let mut rest: Vec<&Interpose14> = self
            .interposes
            .iter()
            .filter(|i| !i.from_inserted_library)
            .collect();
        inserted.append(&mut rest);
        inserted
    }

    /// The winning interpose for a symbol as seen from
    /// `from_image`, or None. The interposer's own binds are
    /// exempt.
    fn winner14(&self, symbol: &str, from_image: &str) -> Option<&Interpose14> {
        self.ordered14()
            .into_iter()
            .rev()
            .find(|i| i.replacee_symbol == symbol && i.interposer_image != from_image)
    }

    /// Resolve a replacement address through further
    /// interposes of the replacement's own symbol, when the
    /// replacement is itself a replacee. The chain is keyed
    /// by replacement address -> symbol through `addr_symbol`.
    fn resolve_chain14(
        &self,
        start: &Interpose14,
        from_image: &str,
        addr_symbol: &HashMap<u64, String>,
        cycles: &mut Vec<String>,
    ) -> u64 {
        let mut current = start.replacement;
        let mut seen: HashSet<String> = HashSet::from([start.replacee_symbol.clone()]);
        loop {
            let Some(symbol) = addr_symbol.get(&current) else {
                return current;
            };
            if !seen.insert(symbol.clone()) {
                if !cycles.contains(symbol) {
                    cycles.push(symbol.clone());
                }
                return start.replacement;
            }
            match self.winner14(symbol, from_image) {
                Some(next) => current = next.replacement,
                None => return current,
            }
        }
    }

    pub fn apply14(
        &self,
        binds: &[BindSite14],
        addr_symbol: &HashMap<u64, String>,
    ) -> InterposeReport14 {
        let mut rewritten = Vec::new();
        let mut interposed_count = 0usize;
        let mut cycles = Vec::new();
        let mut used: HashSet<String> = HashSet::new();
        for bind in binds {
            match self.winner14(&bind.symbol, &bind.image) {
                Some(winner) => {
                    used.insert(winner.replacee_symbol.clone());
                    let target = self.resolve_chain14(winner, &bind.image, addr_symbol, &mut cycles);
                    if target != bind.resolved {
                        interposed_count += 1;
                    }
                    rewritten.push(BindSite14 {
                        image: bind.image.clone(),
                        symbol: bind.symbol.clone(),
                        resolved: target,
                    });
                }
                None => rewritten.push(bind.clone()),
            }
        }
        let unused: Vec<String> = self
            .ordered14()
            .iter()
            .map(|i| i.replacee_symbol.clone())
            .filter(|symbol| !used.contains(symbol))
            .collect();
        InterposeReport14 {
            rewritten,
            interposed_count,
            unused,
            cycles,
        }
    }
}

// ---------- Prebound symbol resolution ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreboundEntry14 {
    pub symbol: String,
    pub ordinal: i64,
    /// The address recorded at prebind time, before slide.
    pub address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryVersion14 {
    pub name: String,
    pub current_version: u32,
    pub compat_version: u32,
    pub timestamp: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrebindVerdict14 {
    Valid,
    /// The library changed since prebinding; every entry
    /// falls back to normal binding.
    LibraryChanged { library: String },
    /// Individual entries moved or vanished; those entries
    /// fall back, the rest apply.
    Stale { symbols: Vec<String> },
    ChecksumMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrebindReport14 {
    pub verdict: PrebindVerdict14,
    /// (symbol, slid address) pairs that applied.
    pub applied: Vec<(String, u64)>,
    /// Symbols that need normal binding instead.
    pub fallback: Vec<String>,
}

/// FNV-1a over the prebound entries and the library stamp,
/// the shape of dyld's prebinding checksum.
pub fn prebind_checksum14(entries: &[PreboundEntry14], library: &LibraryVersion14) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(library.name.as_bytes());
    mix(&library.current_version.to_le_bytes());
    mix(&library.timestamp.to_le_bytes());
    for entry in entries {
        mix(entry.symbol.as_bytes());
        mix(&entry.ordinal.to_le_bytes());
        mix(&entry.address.to_le_bytes());
    }
    hash
}

/// Validate and apply prebound symbols. The checksum must
/// match the entries and the library stamp recorded at
/// prebind time. A library whose current version is older
/// than the recorded compatibility version, or whose
/// timestamp moved, invalidates the whole prebinding.
/// Otherwise each entry is checked against the library's
/// current exports: entries that still resolve to the
/// recorded address apply with the slide added, entries
/// that moved or vanished fall back to normal binding.
pub fn apply_prebind14(
    entries: &[PreboundEntry14],
    recorded_library: &LibraryVersion14,
    current_library: &LibraryVersion14,
    recorded_checksum: u64,
    current_exports: &HashMap<String, u64>,
    slide: u64,
) -> PrebindReport14 {
    if prebind_checksum14(entries, recorded_library) != recorded_checksum {
        return PrebindReport14 {
            verdict: PrebindVerdict14::ChecksumMismatch,
            applied: Vec::new(),
            fallback: entries.iter().map(|e| e.symbol.clone()).collect(),
        };
    }
    if current_library.current_version < recorded_library.compat_version
        || current_library.timestamp != recorded_library.timestamp
    {
        return PrebindReport14 {
            verdict: PrebindVerdict14::LibraryChanged {
                library: recorded_library.name.clone(),
            },
            applied: Vec::new(),
            fallback: entries.iter().map(|e| e.symbol.clone()).collect(),
        };
    }
    let mut applied = Vec::new();
    let mut stale = Vec::new();
    for entry in entries {
        match current_exports.get(&entry.symbol) {
            Some(&address) if address == entry.address => {
                applied.push((entry.symbol.clone(), address + slide));
            }
            _ => stale.push(entry.symbol.clone()),
        }
    }
    let verdict = if stale.is_empty() {
        PrebindVerdict14::Valid
    } else {
        PrebindVerdict14::Stale {
            symbols: stale.clone(),
        }
    };
    PrebindReport14 {
        verdict,
        applied,
        fallback: stale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image14(
        name: &str,
        exports: Vec<(&str, Export14)>,
        dependencies: Vec<&str>,
    ) -> Image14 {
        Image14 {
            name: name.to_string(),
            exports: exports
                .into_iter()
                .map(|(s, e)| (s.to_string(), e))
                .collect(),
            dependencies: dependencies.into_iter().map(|d| d.to_string()).collect(),
        }
    }

    fn defined14(addr: u64) -> Export14 {
        Export14::Defined { addr, weak: false }
    }

    fn world14() -> TwoLevel14 {
        let mut world = TwoLevel14::new14();
        world.add_image14(image14(
            "libA",
            vec![("foo", defined14(0x1000)), ("shared", defined14(0x1100))],
            vec![],
        ));
        world.add_image14(image14(
            "libB",
            vec![
                ("bar", defined14(0x2000)),
                (
                    "shared",
                    Export14::Defined {
                        addr: 0x2100,
                        weak: true,
                    },
                ),
            ],
            vec![],
        ));
        world.add_image14(image14(
            "app",
            vec![("main", defined14(0x3000))],
            vec!["libA", "libB"],
        ));
        world.set_main14("app");
        world
    }

    #[test]
    fn two_level_lookup_stays_in_named_library() {
        let world = world14();
        // foo is in libA (ordinal 1), not libB (ordinal 2):
        // the ordinal-2 lookup misses even though libA
        // exports foo.
        assert!(matches!(
            world.lookup14("app", 1, "foo"),
            TwoLevelOutcome14::Found { addr: 0x1000, .. }
        ));
        assert_eq!(world.lookup14("app", 2, "foo"), TwoLevelOutcome14::NotFound);
        assert!(matches!(
            world.lookup14("app", 2, "bar"),
            TwoLevelOutcome14::Found { addr: 0x2000, .. }
        ));
    }

    #[test]
    fn special_ordinals_resolve() {
        let world = world14();
        assert!(matches!(
            world.lookup14("app", ORDINAL_SELF_14, "main"),
            TwoLevelOutcome14::Found { addr: 0x3000, .. }
        ));
        assert!(matches!(
            world.lookup14("libA", ORDINAL_MAIN_14, "main"),
            TwoLevelOutcome14::Found { addr: 0x3000, .. }
        ));
        assert_eq!(
            world.lookup14("app", 9, "foo"),
            TwoLevelOutcome14::BadOrdinal(9)
        );
        assert_eq!(
            world.lookup14("nope", 1, "foo"),
            TwoLevelOutcome14::UnknownImage("nope".into())
        );
    }

    #[test]
    fn flat_lookup_uses_load_order() {
        let world = world14();
        match world.lookup14("app", ORDINAL_FLAT_14, "shared") {
            TwoLevelOutcome14::Found { image, addr, .. } => {
                assert_eq!(image, "libA");
                assert_eq!(addr, 0x1100);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            world.lookup14("app", ORDINAL_FLAT_14, "bar"),
            TwoLevelOutcome14::Found { addr: 0x2000, .. }
        ));
        assert_eq!(
            world.lookup14("app", ORDINAL_FLAT_14, "missing"),
            TwoLevelOutcome14::NotFound
        );
    }

    #[test]
    fn weak_lookup_prefers_strong_anywhere() {
        let mut world = TwoLevel14::new14();
        world.add_image14(image14(
            "libWeak",
            vec![(
                "sym",
                Export14::Defined {
                    addr: 0x100,
                    weak: true,
                },
            )],
            vec![],
        ));
        world.add_image14(image14("libStrong", vec![("sym", defined14(0x200))], vec![]));
        world.add_image14(image14("app", vec![], vec!["libWeak", "libStrong"]));
        // Flat lookup takes the first definition (the weak
        // one); weak lookup prefers the strong one.
        assert!(matches!(
            world.lookup14("app", ORDINAL_FLAT_14, "sym"),
            TwoLevelOutcome14::Found { addr: 0x100, weak: true, .. }
        ));
        assert!(matches!(
            world.lookup14("app", ORDINAL_WEAK_14, "sym"),
            TwoLevelOutcome14::Found { addr: 0x200, weak: false, .. }
        ));
        // Two-level lookup into libWeak binds its weak
        // definition, not the strong one elsewhere.
        assert!(matches!(
            world.lookup14("app", 1, "sym"),
            TwoLevelOutcome14::Found { addr: 0x100, weak: true, .. }
        ));
    }

    #[test]
    fn reexport_remaps_ordinal_and_name() {
        let mut world = TwoLevel14::new14();
        world.add_image14(image14("libReal", vec![("realFoo", defined14(0x5000))], vec![]));
        world.add_image14(image14(
            "libFacade",
            vec![(
                "foo",
                Export14::Reexport {
                    ordinal: 1,
                    import_name: Some("realFoo".into()),
                },
            )],
            vec!["libReal"],
        ));
        world.add_image14(image14("app", vec![], vec!["libFacade"]));
        match world.lookup14("app", 1, "foo") {
            TwoLevelOutcome14::Found { image, addr, via, .. } => {
                assert_eq!(image, "libReal");
                assert_eq!(addr, 0x5000);
                assert_eq!(via, vec!["libFacade".to_string(), "libReal".to_string()]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn reexport_cycle_is_reported() {
        let mut world = TwoLevel14::new14();
        world.add_image14(image14(
            "libX",
            vec![(
                "sym",
                Export14::Reexport {
                    ordinal: 1,
                    import_name: None,
                },
            )],
            vec!["libY"],
        ));
        world.add_image14(image14(
            "libY",
            vec![(
                "sym",
                Export14::Reexport {
                    ordinal: 1,
                    import_name: None,
                },
            )],
            vec!["libX"],
        ));
        world.add_image14(image14("app", vec![], vec!["libX"]));
        assert!(matches!(
            world.lookup14("app", 1, "sym"),
            TwoLevelOutcome14::Cycle { .. }
        ));
    }

    fn interpose14(
        replacement: u64,
        symbol: &str,
        interposer: &str,
        inserted: bool,
    ) -> Interpose14 {
        Interpose14 {
            replacement,
            replacee_symbol: symbol.to_string(),
            interposer_image: interposer.to_string(),
            from_inserted_library: inserted,
        }
    }

    #[test]
    fn interpose_rewrites_binds_except_interposers_own() {
        let mut table = InterposeTable14::new14();
        table.add14(interpose14(0x9000, "malloc", "libHook", true));
        let binds = vec![
            BindSite14 {
                image: "app".into(),
                symbol: "malloc".into(),
                resolved: 0x1000,
            },
            BindSite14 {
                image: "libHook".into(),
                symbol: "malloc".into(),
                resolved: 0x1000,
            },
            BindSite14 {
                image: "app".into(),
                symbol: "free".into(),
                resolved: 0x1100,
            },
        ];
        let report = table.apply14(&binds, &HashMap::new());
        assert_eq!(report.rewritten[0].resolved, 0x9000);
        assert_eq!(report.rewritten[1].resolved, 0x1000);
        assert_eq!(report.rewritten[2].resolved, 0x1100);
        assert_eq!(report.interposed_count, 1);
        assert!(report.unused.is_empty());
    }

    #[test]
    fn last_interpose_wins_and_unused_reported() {
        let mut table = InterposeTable14::new14();
        table.add14(interpose14(0x9000, "malloc", "libHook", true));
        table.add14(interpose14(0xa000, "malloc", "app", false));
        table.add14(interpose14(0xb000, "neverBound", "libHook", true));
        let binds = vec![BindSite14 {
            image: "libOther".into(),
            symbol: "malloc".into(),
            resolved: 0x1000,
        }];
        let report = table.apply14(&binds, &HashMap::new());
        assert_eq!(report.rewritten[0].resolved, 0xa000);
        assert_eq!(report.unused, vec!["neverBound".to_string()]);
    }

    #[test]
    fn interpose_chain_resolves_through_replacement() {
        let mut table = InterposeTable14::new14();
        // malloc -> hookMalloc (0x9000); hookMalloc itself is
        // interposed by auditMalloc (0xa000).
        table.add14(interpose14(0x9000, "malloc", "libHook", true));
        table.add14(interpose14(0xa000, "hookMalloc", "libAudit", true));
        let addr_symbol = HashMap::from([(0x9000u64, "hookMalloc".to_string())]);
        let binds = vec![BindSite14 {
            image: "app".into(),
            symbol: "malloc".into(),
            resolved: 0x1000,
        }];
        let report = table.apply14(&binds, &addr_symbol);
        assert_eq!(report.rewritten[0].resolved, 0xa000);
        assert!(report.cycles.is_empty());
    }

    #[test]
    fn interpose_cycle_leaves_original_replacement() {
        let mut table = InterposeTable14::new14();
        table.add14(interpose14(0x9000, "a", "libHook", true));
        table.add14(interpose14(0xa000, "b", "libHook", true));
        // 0x9000 is b, 0xa000 is a: a -> b -> a loops.
        let addr_symbol = HashMap::from([
            (0x9000u64, "b".to_string()),
            (0xa000u64, "a".to_string()),
        ]);
        let binds = vec![BindSite14 {
            image: "app".into(),
            symbol: "a".into(),
            resolved: 0x1000,
        }];
        let report = table.apply14(&binds, &addr_symbol);
        assert_eq!(report.rewritten[0].resolved, 0x9000);
        assert_eq!(report.cycles.len(), 1);
    }

    fn library14() -> LibraryVersion14 {
        LibraryVersion14 {
            name: "libSystem".into(),
            current_version: 100,
            compat_version: 90,
            timestamp: 12345,
        }
    }

    fn entries14() -> Vec<PreboundEntry14> {
        vec![
            PreboundEntry14 {
                symbol: "foo".into(),
                ordinal: 1,
                address: 0x1000,
            },
            PreboundEntry14 {
                symbol: "bar".into(),
                ordinal: 1,
                address: 0x2000,
            },
        ]
    }

    #[test]
    fn valid_prebind_applies_with_slide() {
        let entries = entries14();
        let library = library14();
        let checksum = prebind_checksum14(&entries, &library);
        let exports = HashMap::from([("foo".to_string(), 0x1000u64), ("bar".to_string(), 0x2000)]);
        let report = apply_prebind14(&entries, &library, &library, checksum, &exports, 0x4000);
        assert_eq!(report.verdict, PrebindVerdict14::Valid);
        assert_eq!(
            report.applied,
            vec![("foo".to_string(), 0x5000), ("bar".to_string(), 0x6000)]
        );
        assert!(report.fallback.is_empty());
    }

    #[test]
    fn moved_entry_falls_back_alone() {
        let entries = entries14();
        let library = library14();
        let checksum = prebind_checksum14(&entries, &library);
        let exports = HashMap::from([("foo".to_string(), 0x1000u64), ("bar".to_string(), 0x2400)]);
        let report = apply_prebind14(&entries, &library, &library, checksum, &exports, 0);
        assert_eq!(
            report.verdict,
            PrebindVerdict14::Stale {
                symbols: vec!["bar".to_string()]
            }
        );
        assert_eq!(report.applied.len(), 1);
        assert_eq!(report.fallback, vec!["bar".to_string()]);
        // A vanished export is stale too.
        let exports = HashMap::from([("foo".to_string(), 0x1000u64)]);
        let report = apply_prebind14(&entries, &library, &library, checksum, &exports, 0);
        assert_eq!(report.fallback, vec!["bar".to_string()]);
    }

    #[test]
    fn changed_library_invalidates_everything() {
        let entries = entries14();
        let library = library14();
        let checksum = prebind_checksum14(&entries, &library);
        let exports = HashMap::from([("foo".to_string(), 0x1000u64), ("bar".to_string(), 0x2000)]);
        let mut moved = library.clone();
        moved.timestamp = 99999;
        let report = apply_prebind14(&entries, &library, &moved, checksum, &exports, 0);
        assert!(matches!(
            report.verdict,
            PrebindVerdict14::LibraryChanged { .. }
        ));
        assert!(report.applied.is_empty());
        assert_eq!(report.fallback.len(), 2);
        let mut old = library.clone();
        old.current_version = 80;
        let report = apply_prebind14(&entries, &library, &old, checksum, &exports, 0);
        assert!(matches!(
            report.verdict,
            PrebindVerdict14::LibraryChanged { .. }
        ));
    }

    #[test]
    fn checksum_mismatch_refuses_all() {
        let entries = entries14();
        let library = library14();
        let exports = HashMap::from([("foo".to_string(), 0x1000u64), ("bar".to_string(), 0x2000)]);
        let report = apply_prebind14(&entries, &library, &library, 0xdead, &exports, 0);
        assert_eq!(report.verdict, PrebindVerdict14::ChecksumMismatch);
        assert!(report.applied.is_empty());
        assert_eq!(report.fallback.len(), 2);
        // The checksum is sensitive to entry addresses.
        let mut changed = entries.clone();
        changed[0].address = 0x1004;
        assert_ne!(
            prebind_checksum14(&changed, &library),
            prebind_checksum14(&entries, &library)
        );
    }
}
