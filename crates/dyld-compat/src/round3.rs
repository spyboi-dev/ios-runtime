//! Dyld round 6: interposition round 3, arm64e round 3,
//! closure round 3. Cache round 3 lives in `dyld-cache`.
//!
//! Milestone 67. These build on the interpose table, the
//! arm64e fixup codec, and the launch-closure parser that
//! already exist: an ordered interposition chain with cycle
//! detection, a chained-fixup page walker with a ptrauth
//! audit, and a closure audit with per-image depth and
//! initializer counts. Closures stay metadata only; nothing
//! here executes a closure entry point.

use crate::arm64e::{decode_arm64e, Arm64eFixup, PtrauthKey, PtrauthPolicy};
use crate::closure::LaunchClosure;
use crate::DyldError;
use std::collections::HashMap;

// ---------------------------------------------------------------
// Interposition round 3
// ---------------------------------------------------------------

/// One interposer in a chain: the image that provides the
/// replacement and the replacement address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interposer3 {
    pub image: String,
    pub replacement: u64,
}

/// An ordered interposition chain per symbol. Interposers
/// apply in add order; resolution walks the chain and the
/// last interposer wins, the way dyld's interpose tuples
/// stack. The audit reports symbols whose replacement graph
/// cycles (A replaced by B, B replaced by A).
#[derive(Debug, Default)]
pub struct InterposeChain3 {
    chains: HashMap<String, Vec<Interposer3>>,
    /// Replacement graph edges for cycle detection:
    /// symbol -> symbol its replacement forwards to.
    forwards: HashMap<String, String>,
}

impl InterposeChain3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, symbol: &str, image: &str, replacement: u64) {
        self.chains
            .entry(symbol.to_string())
            .or_default()
            .push(Interposer3 {
                image: image.to_string(),
                replacement,
            });
    }

    /// Record that `symbol`'s replacement forwards to
    /// `target` (the replacement calls through to another
    /// interposed symbol).
    pub fn add_forward(&mut self, symbol: &str, target: &str) {
        self.forwards
            .insert(symbol.to_string(), target.to_string());
    }

    pub fn chain_len(&self, symbol: &str) -> usize {
        self.chains.get(symbol).map(Vec::len).unwrap_or(0)
    }

    pub fn symbol_count(&self) -> usize {
        self.chains.len()
    }

    /// Resolve a symbol through its chain: the last
    /// interposer's replacement, or `original` when the
    /// symbol has no chain.
    pub fn resolve(&self, symbol: &str, original: u64) -> u64 {
        match self.chains.get(symbol).and_then(|chain| chain.last()) {
            Some(interposer) => interposer.replacement,
            None => original,
        }
    }

    /// The winning interposer's image, when one exists.
    pub fn winner_image(&self, symbol: &str) -> Option<&str> {
        self.chains
            .get(symbol)
            .and_then(|chain| chain.last())
            .map(|i| i.image.as_str())
    }

    /// Apply the chains to a symbol table, returning the
    /// resolved table and how many symbols changed.
    pub fn apply(&self, table: &HashMap<String, u64>) -> (HashMap<String, u64>, usize) {
        let mut out = table.clone();
        let mut changed = 0usize;
        for (symbol, original) in table {
            let resolved = self.resolve(symbol, *original);
            if resolved != *original {
                out.insert(symbol.clone(), resolved);
                changed += 1;
            }
        }
        (out, changed)
    }

    /// Symbols on a forwarding cycle, sorted. A symbol
    /// forwards to itself through one or more hops.
    pub fn cyclic_symbols(&self) -> Vec<String> {
        let mut out = Vec::new();
        for start in self.forwards.keys() {
            let mut seen: Vec<String> = vec![start.clone()];
            let mut current = start.clone();
            loop {
                match self.forwards.get(&current) {
                    Some(next) => {
                        if next == start {
                            out.push(start.clone());
                            break;
                        }
                        if seen.contains(next) {
                            break;
                        }
                        seen.push(next.clone());
                        current = next.clone();
                    }
                    None => break,
                }
            }
        }
        out.sort();
        out
    }
}

// ---------------------------------------------------------------
// Arm64e round 3
// ---------------------------------------------------------------

/// The result of walking one chained-fixup page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainWalk {
    /// Decoded fixups in walk order.
    pub fixups: Vec<Arm64eFixup>,
    /// Slot indices visited, in walk order.
    pub slots: Vec<usize>,
}

/// Walk a chained-fixup page from slot `start`, following
/// each entry's `next` stride (in 8-byte slots) until an
/// entry with `next == 0` ends the chain. A stride that
/// lands outside the page, or a walk that revisits a slot,
/// is an error, never a silent stop.
pub fn walk_chain(page: &[u64], start: usize) -> Result<ChainWalk, DyldError> {
    let mut walk = ChainWalk {
        fixups: Vec::new(),
        slots: Vec::new(),
    };
    let mut slot = start;
    loop {
        let raw = page.get(slot).ok_or(DyldError::InvalidFixups {
            field: "chain slot out of page",
            offset: slot,
        })?;
        if walk.slots.contains(&slot) {
            return Err(DyldError::InvalidFixups {
                field: "chain revisits a slot",
                offset: slot,
            });
        }
        let fixup = decode_arm64e(*raw);
        let next = match fixup {
            Arm64eFixup::Rebase { next, .. } => next,
            Arm64eFixup::Bind { next, .. } => next,
            Arm64eFixup::AuthRebase { next, .. } => next,
            Arm64eFixup::AuthBind { next, .. } => next,
        };
        walk.fixups.push(fixup);
        walk.slots.push(slot);
        if next == 0 {
            return Ok(walk);
        }
        slot += next as usize;
    }
}

/// Counts from a ptrauth audit over decoded fixups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PtrauthAudit {
    pub rebases: usize,
    pub binds: usize,
    pub auth_rebases: usize,
    pub auth_binds: usize,
    /// Authenticated entries per key, in IA/IB/DA/DB order.
    pub per_key: [usize; 4],
    /// Authenticated entries whose key the policy rejects.
    pub rejected: usize,
}

pub fn audit_ptrauth(fixups: &[Arm64eFixup], policy: &PtrauthPolicy) -> PtrauthAudit {
    let mut audit = PtrauthAudit::default();
    for fixup in fixups {
        match fixup {
            Arm64eFixup::Rebase { .. } => audit.rebases += 1,
            Arm64eFixup::Bind { .. } => audit.binds += 1,
            Arm64eFixup::AuthRebase { auth, .. } => {
                audit.auth_rebases += 1;
                audit.per_key[auth.key.bits() as usize] += 1;
                if !policy.allows(auth.key) {
                    audit.rejected += 1;
                }
            }
            Arm64eFixup::AuthBind { auth, .. } => {
                audit.auth_binds += 1;
                audit.per_key[auth.key.bits() as usize] += 1;
                if !policy.allows(auth.key) {
                    audit.rejected += 1;
                }
            }
        }
    }
    audit
}

/// The distinct authentication keys a fixup set uses, in
/// IA/IB/DA/DB order.
pub fn keys_used(fixups: &[Arm64eFixup]) -> Vec<PtrauthKey> {
    let mut used = [false; 4];
    for fixup in fixups {
        let key = match fixup {
            Arm64eFixup::AuthRebase { auth, .. } => Some(auth.key),
            Arm64eFixup::AuthBind { auth, .. } => Some(auth.key),
            _ => None,
        };
        if let Some(key) = key {
            used[key.bits() as usize] = true;
        }
    }
    [PtrauthKey::Ia, PtrauthKey::Ib, PtrauthKey::Da, PtrauthKey::Db]
        .into_iter()
        .filter(|key| used[key.bits() as usize])
        .collect()
}

// ---------------------------------------------------------------
// Closure round 3
// ---------------------------------------------------------------

/// An audit over a parsed launch closure: per-image
/// dependency depth, leaf images, initializer counts, and
/// structural validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureAudit {
    pub image_count: usize,
    pub initializer_count: usize,
    /// Images with no dependents (leaves of the graph).
    pub leaves: Vec<u32>,
    /// Longest dependency chain length over all images.
    pub max_depth: usize,
}

impl ClosureAudit {
    pub fn capture(closure: &LaunchClosure) -> Self {
        let leaves: Vec<u32> = closure
            .images
            .iter()
            .enumerate()
            .filter(|(_, image)| image.dependents.is_empty())
            .map(|(i, _)| i as u32)
            .collect();
        let max_depth = (0..closure.images.len())
            .map(|i| depth_of(closure, i))
            .max()
            .unwrap_or(0);
        Self {
            image_count: closure.images.len(),
            initializer_count: closure.initializers.len(),
            leaves,
            max_depth,
        }
    }
}

fn depth_of(closure: &LaunchClosure, index: usize) -> usize {
    fn visit(closure: &LaunchClosure, index: usize, seen: &mut Vec<usize>) -> usize {
        if seen.contains(&index) || index >= closure.images.len() {
            return 0;
        }
        seen.push(index);
        let deepest = closure.images[index]
            .dependents
            .iter()
            .map(|dep| visit(closure, *dep as usize, seen))
            .max()
            .unwrap_or(0);
        seen.pop();
        deepest + 1
    }
    visit(closure, index, &mut Vec::new())
}

/// Dependency depth of one image: a leaf is 1, an image
/// depending on a leaf is 2, and so on.
pub fn closure_image_depth(closure: &LaunchClosure, index: usize) -> usize {
    depth_of(closure, index)
}

/// Initializer count per image index.
pub fn initializers_per_image(closure: &LaunchClosure) -> Vec<usize> {
    let mut counts = vec![0usize; closure.images.len()];
    for initializer in &closure.initializers {
        if let Some(count) = counts.get_mut(initializer.image_index as usize) {
            *count += 1;
        }
    }
    counts
}

/// Image paths in load order (dependencies first).
pub fn closure_load_order_names(closure: &LaunchClosure) -> Result<Vec<String>, DyldError> {
    Ok(closure
        .load_order()?
        .iter()
        .map(|index| closure.images[*index as usize].path.clone())
        .collect())
}

/// Structural validation beyond parsing: the top image and
/// libSystem indices are in range, no image depends on
/// itself, and every initializer names a real image.
pub fn validate_closure(closure: &LaunchClosure) -> Result<(), DyldError> {
    if closure.top_image as usize >= closure.images.len() {
        return Err(DyldError::InvalidFixups {
            field: "closure top image out of range",
            offset: closure.top_image as usize,
        });
    }
    if closure.lib_system_num != crate::closure::NO_LIB_SYSTEM
        && closure.lib_system_num as usize >= closure.images.len()
    {
        return Err(DyldError::InvalidFixups {
            field: "closure libSystem out of range",
            offset: closure.lib_system_num as usize,
        });
    }
    for (i, image) in closure.images.iter().enumerate() {
        if image.dependents.contains(&(i as u32)) {
            return Err(DyldError::InvalidFixups {
                field: "closure image depends on itself",
                offset: i,
            });
        }
    }
    for initializer in &closure.initializers {
        if initializer.image_index as usize >= closure.images.len() {
            return Err(DyldError::InvalidFixups {
                field: "closure initializer image out of range",
                offset: initializer.image_index as usize,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arm64e::{encode_auth_bind, encode_auth_rebase, encode_bind, encode_rebase};
    use crate::closure::{ClosureImage, ClosureInitializer};

    #[test]
    fn interpose_chain_last_wins() {
        let mut chain = InterposeChain3::new();
        chain.add("_malloc", "/usr/lib/libA.dylib", 0x1000);
        chain.add("_malloc", "/usr/lib/libB.dylib", 0x2000);
        chain.add("_free", "/usr/lib/libA.dylib", 0x3000);
        assert_eq!(chain.chain_len("_malloc"), 2);
        assert_eq!(chain.symbol_count(), 2);
        assert_eq!(chain.resolve("_malloc", 0x9000), 0x2000);
        assert_eq!(chain.resolve("_calloc", 0x9000), 0x9000);
        assert_eq!(chain.winner_image("_malloc"), Some("/usr/lib/libB.dylib"));
        assert_eq!(chain.winner_image("_calloc"), None);
    }

    #[test]
    fn interpose_chain_apply_and_cycles() {
        let mut chain = InterposeChain3::new();
        chain.add("_a", "libX", 10);
        chain.add("_b", "libX", 20);
        let mut table = HashMap::new();
        table.insert("_a".to_string(), 1u64);
        table.insert("_b".to_string(), 20u64);
        table.insert("_c".to_string(), 3u64);
        let (resolved, changed) = chain.apply(&table);
        assert_eq!(changed, 1); // _b already resolves to 20
        assert_eq!(resolved["_a"], 10);
        assert_eq!(resolved["_c"], 3);

        chain.add_forward("_a", "_b");
        chain.add_forward("_b", "_a");
        chain.add_forward("_c", "_a");
        assert_eq!(chain.cyclic_symbols(), vec!["_a", "_b"]);
    }

    #[test]
    fn walk_chain_follows_strides() {
        // Slots 0 -> 2 -> 3 -> end.
        let page = vec![
            encode_rebase(0x1000, 2),
            0,
            encode_bind(3, 16, 1),
            encode_rebase(0x2000, 0),
        ];
        let walk = walk_chain(&page, 0).unwrap();
        assert_eq!(walk.slots, vec![0, 2, 3]);
        assert_eq!(walk.fixups.len(), 3);
        assert!(matches!(
            walk.fixups[0],
            Arm64eFixup::Rebase { target: 0x1000, .. }
        ));
        assert!(matches!(
            walk.fixups[1],
            Arm64eFixup::Bind {
                ordinal: 3,
                addend: 16,
                ..
            }
        ));
    }

    #[test]
    fn walk_chain_rejects_bad_pages() {
        // Stride lands outside the page.
        let page = vec![encode_rebase(0x1000, 5)];
        assert!(walk_chain(&page, 0).is_err());
        // Start outside the page.
        assert!(walk_chain(&page, 9).is_err());
        // A zero word decodes as a rebase with next 0: a
        // one-entry chain, not an error.
        let walk = walk_chain(&[0], 0).unwrap();
        assert_eq!(walk.slots, vec![0]);
    }

    #[test]
    fn ptrauth_audit_counts() {
        let fixups = vec![
            decode_arm64e(encode_rebase(0x1000, 0)),
            decode_arm64e(encode_bind(1, 0, 0)),
            decode_arm64e(encode_auth_rebase(0x2000, PtrauthKey::Ia, 7, false, 0)),
            decode_arm64e(encode_auth_bind(2, PtrauthKey::Da, 9, true, 0)),
            decode_arm64e(encode_auth_bind(3, PtrauthKey::Da, 9, true, 0)),
        ];
        let audit = audit_ptrauth(&fixups, &PtrauthPolicy::code_only());
        assert_eq!(audit.rebases, 1);
        assert_eq!(audit.binds, 1);
        assert_eq!(audit.auth_rebases, 1);
        assert_eq!(audit.auth_binds, 2);
        assert_eq!(audit.per_key, [1, 0, 2, 0]);
        // code_only rejects the two DA binds.
        assert_eq!(audit.rejected, 2);
        assert_eq!(keys_used(&fixups), vec![PtrauthKey::Ia, PtrauthKey::Da]);
    }

    fn sample_closure() -> LaunchClosure {
        LaunchClosure {
            size: 0,
            version: 1,
            flags: 0,
            images: vec![
                ClosureImage {
                    path: "/App".to_string(),
                    load_address: 0x1000,
                    dependents: vec![1, 2],
                    flags: 0,
                },
                ClosureImage {
                    path: "/libA".to_string(),
                    load_address: 0x2000,
                    dependents: vec![2],
                    flags: 0,
                },
                ClosureImage {
                    path: "/libSystem".to_string(),
                    load_address: 0x3000,
                    dependents: vec![],
                    flags: 0,
                },
            ],
            initializers: vec![
                ClosureInitializer {
                    image_index: 2,
                    function_offset: 0x100,
                },
                ClosureInitializer {
                    image_index: 1,
                    function_offset: 0x200,
                },
                ClosureInitializer {
                    image_index: 1,
                    function_offset: 0x300,
                },
            ],
            top_image: 0,
            lib_system_num: 2,
        }
    }

    #[test]
    fn closure_audit_depth_and_leaves() {
        let closure = sample_closure();
        let audit = ClosureAudit::capture(&closure);
        assert_eq!(audit.image_count, 3);
        assert_eq!(audit.initializer_count, 3);
        assert_eq!(audit.leaves, vec![2]);
        assert_eq!(audit.max_depth, 3);
        assert_eq!(closure_image_depth(&closure, 2), 1);
        assert_eq!(closure_image_depth(&closure, 1), 2);
        assert_eq!(closure_image_depth(&closure, 0), 3);
        assert_eq!(initializers_per_image(&closure), vec![0, 2, 1]);
    }

    #[test]
    fn closure_load_order_names_and_validation() {
        let closure = sample_closure();
        assert_eq!(
            closure_load_order_names(&closure).unwrap(),
            vec!["/libSystem", "/libA", "/App"]
        );
        assert!(validate_closure(&closure).is_ok());

        let mut bad = sample_closure();
        bad.images[1].dependents = vec![1];
        assert!(validate_closure(&bad).is_err());

        let mut bad = sample_closure();
        bad.top_image = 9;
        assert!(validate_closure(&bad).is_err());

        let mut bad = sample_closure();
        bad.initializers.push(ClosureInitializer {
            image_index: 7,
            function_offset: 0,
        });
        assert!(validate_closure(&bad).is_err());
    }
}
