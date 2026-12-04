//! Dyld round 10 (Milestone 102): lazy-bind stub
//! resolution order, prebinding checksum validation,
//! and interposing table application.
//!
//! A lazy bind defers symbol resolution to the first
//! call through the stub. Stubs resolve in call order,
//! each exactly once: the resolved address is written
//! into the stub's slot and later calls go straight
//! there. A weak import that misses binds 0 and counts
//! as resolved; a strong import that misses is an
//! error and the stub stays unresolved, so a later
//! call retries (the image set may have grown).
//!
//! Prebinding records the addresses an image was
//! prebound against plus a checksum over them. The
//! prebind is usable only when the checksum still
//! matches the addresses the image would bind now,
//! after the slide is applied to each recorded
//! address. A mismatch names the first entry that
//! moved, which is what sends dyld back to full
//! binding.
//!
//! Interposing rewrites bind results: when a bind
//! resolves to an interposed original address, the
//! replacement address is bound instead. Interposes
//! apply in registration order with the last one
//! winning, and an image never interposes its own
//! binds to the original it replaces, which is what
//! keeps a replacement able to call through.

use std::collections::HashMap;

// ---------------------------------------------------------------
// Lazy bind stub resolution
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyStub10 {
    pub name: String,
    /// Library ordinal in the two-level namespace.
    pub ordinal: i64,
    pub addend: i64,
    pub weak: bool,
    /// The image that owns the stub.
    pub owner: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubState10 {
    Unresolved,
    Resolved(u64),
    /// A weak miss: bound to 0, counts as resolved.
    WeakZero,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LazyStats10 {
    pub calls: usize,
    pub resolutions: usize,
    pub weak_zeroes: usize,
    pub failed_resolutions: usize,
    /// Calls that found the stub already resolved.
    pub fast_paths: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LazyError10 {
    UnknownStub(String),
    UnresolvedSymbol { stub: String, name: String },
}

/// Lazy stubs keyed by stub id, resolving through a
/// caller-supplied symbol table keyed by
/// (ordinal, name).
#[derive(Debug, Default)]
pub struct LazyBinder10 {
    stubs: HashMap<String, (LazyStub10, StubState10)>,
    /// Stub ids in first-resolution order.
    resolution_order: Vec<String>,
    stats: LazyStats10,
}

impl LazyBinder10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> LazyStats10 {
        self.stats
    }

    pub fn resolution_order10(&self) -> &[String] {
        &self.resolution_order
    }

    pub fn add_stub10(&mut self, stub_id: &str, stub: LazyStub10) {
        self.stubs
            .insert(stub_id.to_string(), (stub, StubState10::Unresolved));
    }

    pub fn state10(&self, stub_id: &str) -> Option<StubState10> {
        self.stubs.get(stub_id).map(|(_, state)| *state)
    }

    /// Call through a stub: resolve on first use, then
    /// take the fast path. `symbols` maps
    /// (ordinal, name) to the bound address before the
    /// stub's addend is applied.
    pub fn call10(
        &mut self,
        stub_id: &str,
        symbols: &HashMap<(i64, String), u64>,
    ) -> Result<u64, LazyError10> {
        self.stats.calls += 1;
        let (stub, state) = self
            .stubs
            .get_mut(stub_id)
            .ok_or_else(|| LazyError10::UnknownStub(stub_id.to_string()))?;
        match *state {
            StubState10::Resolved(address) => {
                self.stats.fast_paths += 1;
                Ok(address)
            }
            StubState10::WeakZero => {
                self.stats.fast_paths += 1;
                Ok(0)
            }
            StubState10::Unresolved => {
                match symbols.get(&(stub.ordinal, stub.name.clone())) {
                    Some(&base) => {
                        let address = base.wrapping_add(stub.addend as u64);
                        *state = StubState10::Resolved(address);
                        self.stats.resolutions += 1;
                        self.resolution_order.push(stub_id.to_string());
                        Ok(address)
                    }
                    None if stub.weak => {
                        *state = StubState10::WeakZero;
                        self.stats.weak_zeroes += 1;
                        self.stats.resolutions += 1;
                        self.resolution_order.push(stub_id.to_string());
                        Ok(0)
                    }
                    None => {
                        self.stats.failed_resolutions += 1;
                        Err(LazyError10::UnresolvedSymbol {
                            stub: stub_id.to_string(),
                            name: stub.name.clone(),
                        })
                    }
                }
            }
        }
    }

    /// Force a stub back to unresolved, as `dlclose`
    /// of a providing image would.
    pub fn reset10(&mut self, stub_id: &str) -> bool {
        match self.stubs.get_mut(stub_id) {
            Some((_, state)) => {
                *state = StubState10::Unresolved;
                self.resolution_order.retain(|id| id != stub_id);
                true
            }
            None => false,
        }
    }
}

// ---------------------------------------------------------------
// Prebinding checksum validation
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreboundEntry10 {
    pub name: String,
    /// The address recorded at prebind time, before
    /// any slide.
    pub address: u64,
}

/// The checksum dyld-style prebinding stores: a
/// splitmix-style mix over each entry's name bytes
/// and slid address, folded in order.
pub fn prebind_checksum10(entries: &[PreboundEntry10], slide: u64) -> u64 {
    let mut hash: u64 = 0x9E37_79B9_7F4A_7C15;
    for entry in entries {
        for &byte in entry.name.as_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01B3);
        }
        let mut z = entry.address.wrapping_add(slide) ^ hash;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        hash = z ^ (z >> 31);
    }
    hash
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrebindVerdict10 {
    Valid,
    /// The stored checksum does not match the slid
    /// entries; carries the recomputed checksum.
    ChecksumMismatch { stored: u64, computed: u64 },
    /// An entry's current address differs from its
    /// prebound address plus slide; names the first.
    Moved { name: String, expected: u64, found: u64 },
    /// A prebound name no longer resolves.
    Missing { name: String },
}

/// Validate a prebind: every entry must still resolve
/// to its recorded address plus the slide, and the
/// checksum over the slid entries must match the
/// stored one.
pub fn validate_prebind10(
    entries: &[PreboundEntry10],
    stored_checksum: u64,
    slide: u64,
    current: &HashMap<String, u64>,
) -> PrebindVerdict10 {
    for entry in entries {
        match current.get(&entry.name) {
            None => {
                return PrebindVerdict10::Missing {
                    name: entry.name.clone(),
                }
            }
            Some(&found) => {
                let expected = entry.address.wrapping_add(slide);
                if found != expected {
                    return PrebindVerdict10::Moved {
                        name: entry.name.clone(),
                        expected,
                        found,
                    };
                }
            }
        }
    }
    let computed = prebind_checksum10(entries, slide);
    if computed != stored_checksum {
        return PrebindVerdict10::ChecksumMismatch {
            stored: stored_checksum,
            computed,
        };
    }
    PrebindVerdict10::Valid
}

// ---------------------------------------------------------------
// Interposing table application
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpose10 {
    pub original: u64,
    pub replacement: u64,
    /// The image registering the interpose; its own
    /// binds to `original` are not rewritten.
    pub owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindSite10 {
    pub name: String,
    pub resolved: u64,
    /// The image performing the bind.
    pub binder: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InterposeStats10 {
    pub sites: usize,
    pub rewritten: usize,
    /// Binds skipped because the binder owns the
    /// interpose that would have rewritten them.
    pub self_excluded: usize,
}

/// Apply an interposing table to bind sites. Sites
/// resolving to an interposed original bind the
/// replacement instead; when several interposes name
/// one original the last registered wins. A site
/// whose binder owns the winning interpose keeps the
/// original address.
pub fn apply_interpose10(
    sites: &[BindSite10],
    interposes: &[Interpose10],
) -> (Vec<BindSite10>, InterposeStats10) {
    let mut stats = InterposeStats10 {
        sites: sites.len(),
        ..InterposeStats10::default()
    };
    let out = sites
        .iter()
        .map(|site| {
            let winner = interposes
                .iter()
                .rev()
                .find(|i| i.original == site.resolved);
            match winner {
                None => site.clone(),
                Some(interpose) if interpose.owner == site.binder => {
                    stats.self_excluded += 1;
                    site.clone()
                }
                Some(interpose) => {
                    stats.rewritten += 1;
                    BindSite10 {
                        resolved: interpose.replacement,
                        ..site.clone()
                    }
                }
            }
        })
        .collect();
    (out, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbols() -> HashMap<(i64, String), u64> {
        HashMap::from([
            ((1, "malloc".to_string()), 0x1000u64),
            ((1, "free".to_string()), 0x2000u64),
            ((2, "sin".to_string()), 0x3000u64),
        ])
    }

    fn stub(name: &str, ordinal: i64, weak: bool) -> LazyStub10 {
        LazyStub10 {
            name: name.into(),
            ordinal,
            addend: 0,
            weak,
            owner: "app".into(),
        }
    }

    #[test]
    fn stubs_resolve_in_call_order_exactly_once() {
        let mut binder = LazyBinder10::new();
        binder.add_stub10("s_malloc", stub("malloc", 1, false));
        binder.add_stub10("s_sin", stub("sin", 2, false));
        let symbols = symbols();
        assert_eq!(binder.call10("s_sin", &symbols).unwrap(), 0x3000);
        assert_eq!(binder.call10("s_malloc", &symbols).unwrap(), 0x1000);
        assert_eq!(binder.call10("s_sin", &symbols).unwrap(), 0x3000);
        assert_eq!(binder.resolution_order10(), ["s_sin", "s_malloc"]);
        assert_eq!(binder.stats().resolutions, 2);
        assert_eq!(binder.stats().fast_paths, 1);
        assert_eq!(binder.stats().calls, 3);
    }

    #[test]
    fn addend_applies_at_resolution() {
        let mut binder = LazyBinder10::new();
        let mut s = stub("malloc", 1, false);
        s.addend = 16;
        binder.add_stub10("s", s);
        assert_eq!(binder.call10("s", &symbols()).unwrap(), 0x1010);
        assert_eq!(binder.state10("s"), Some(StubState10::Resolved(0x1010)));
    }

    #[test]
    fn weak_miss_binds_zero_and_stays_resolved() {
        let mut binder = LazyBinder10::new();
        binder.add_stub10("s", stub("maybe", 1, true));
        assert_eq!(binder.call10("s", &symbols()).unwrap(), 0);
        assert_eq!(binder.state10("s"), Some(StubState10::WeakZero));
        assert_eq!(binder.call10("s", &symbols()).unwrap(), 0);
        assert_eq!(binder.stats().weak_zeroes, 1);
        assert_eq!(binder.stats().fast_paths, 1);
    }

    #[test]
    fn strong_miss_errors_and_retries_after_the_table_grows() {
        let mut binder = LazyBinder10::new();
        binder.add_stub10("s", stub("late", 1, false));
        let mut symbols = symbols();
        assert_eq!(
            binder.call10("s", &symbols),
            Err(LazyError10::UnresolvedSymbol {
                stub: "s".into(),
                name: "late".into()
            })
        );
        assert_eq!(binder.state10("s"), Some(StubState10::Unresolved));
        symbols.insert((1, "late".to_string()), 0x4000);
        assert_eq!(binder.call10("s", &symbols).unwrap(), 0x4000);
        assert_eq!(binder.stats().failed_resolutions, 1);
    }

    #[test]
    fn reset_returns_a_stub_to_unresolved() {
        let mut binder = LazyBinder10::new();
        binder.add_stub10("s", stub("free", 1, false));
        binder.call10("s", &symbols()).unwrap();
        assert!(binder.reset10("s"));
        assert_eq!(binder.state10("s"), Some(StubState10::Unresolved));
        assert!(binder.resolution_order10().is_empty());
        assert!(!binder.reset10("nope"));
        assert_eq!(
            binder.call10("nope", &symbols()),
            Err(LazyError10::UnknownStub("nope".into()))
        );
    }

    fn entries() -> Vec<PreboundEntry10> {
        vec![
            PreboundEntry10 {
                name: "malloc".into(),
                address: 0x1000,
            },
            PreboundEntry10 {
                name: "free".into(),
                address: 0x2000,
            },
        ]
    }

    #[test]
    fn prebind_validates_at_its_slide() {
        let entries = entries();
        let checksum = prebind_checksum10(&entries, 0x4000);
        let current = HashMap::from([
            ("malloc".to_string(), 0x5000u64),
            ("free".to_string(), 0x6000u64),
        ]);
        assert_eq!(
            validate_prebind10(&entries, checksum, 0x4000, &current),
            PrebindVerdict10::Valid
        );
    }

    #[test]
    fn prebind_names_the_first_moved_entry() {
        let entries = entries();
        let checksum = prebind_checksum10(&entries, 0);
        let current = HashMap::from([
            ("malloc".to_string(), 0x1000u64),
            ("free".to_string(), 0x9999u64),
        ]);
        assert_eq!(
            validate_prebind10(&entries, checksum, 0, &current),
            PrebindVerdict10::Moved {
                name: "free".into(),
                expected: 0x2000,
                found: 0x9999
            }
        );
    }

    #[test]
    fn prebind_reports_missing_and_bad_checksums() {
        let entries = entries();
        let checksum = prebind_checksum10(&entries, 0);
        let missing = HashMap::from([("malloc".to_string(), 0x1000u64)]);
        assert_eq!(
            validate_prebind10(&entries, checksum, 0, &missing),
            PrebindVerdict10::Missing {
                name: "free".into()
            }
        );
        let current = HashMap::from([
            ("malloc".to_string(), 0x1000u64),
            ("free".to_string(), 0x2000u64),
        ]);
        match validate_prebind10(&entries, checksum ^ 1, 0, &current) {
            PrebindVerdict10::ChecksumMismatch { stored, computed } => {
                assert_eq!(stored, checksum ^ 1);
                assert_eq!(computed, checksum);
            }
            other => panic!("expected mismatch, got {other:?}"),
        }
        // The checksum depends on the slide and the
        // entry order.
        assert_ne!(
            prebind_checksum10(&entries, 0),
            prebind_checksum10(&entries, 0x1000)
        );
    }

    fn site(name: &str, resolved: u64, binder: &str) -> BindSite10 {
        BindSite10 {
            name: name.into(),
            resolved,
            binder: binder.into(),
        }
    }

    #[test]
    fn interpose_rewrites_matching_binds() {
        let sites = vec![site("malloc", 0x1000, "app"), site("free", 0x2000, "app")];
        let interposes = vec![Interpose10 {
            original: 0x1000,
            replacement: 0x9000,
            owner: "hook".into(),
        }];
        let (out, stats) = apply_interpose10(&sites, &interposes);
        assert_eq!(out[0].resolved, 0x9000);
        assert_eq!(out[1].resolved, 0x2000);
        assert_eq!(stats.rewritten, 1);
        assert_eq!(stats.sites, 2);
    }

    #[test]
    fn last_interpose_wins_and_owners_call_through() {
        let sites = vec![
            site("malloc", 0x1000, "app"),
            site("malloc", 0x1000, "hook2"),
        ];
        let interposes = vec![
            Interpose10 {
                original: 0x1000,
                replacement: 0x8000,
                owner: "hook1".into(),
            },
            Interpose10 {
                original: 0x1000,
                replacement: 0x9000,
                owner: "hook2".into(),
            },
        ];
        let (out, stats) = apply_interpose10(&sites, &interposes);
        assert_eq!(out[0].resolved, 0x9000);
        // hook2 owns the winning interpose, so its own
        // bind keeps the original to call through.
        assert_eq!(out[1].resolved, 0x1000);
        assert_eq!(stats.rewritten, 1);
        assert_eq!(stats.self_excluded, 1);
    }

    #[test]
    fn empty_interpose_table_changes_nothing() {
        let sites = vec![site("malloc", 0x1000, "app")];
        let (out, stats) = apply_interpose10(&sites, &[]);
        assert_eq!(out, sites);
        assert_eq!(stats.rewritten, 0);
    }
}
