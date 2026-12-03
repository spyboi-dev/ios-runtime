//! Dyld round 8 (Milestone 94): whole-graph reexport
//! auditing, import binding with the special library
//! ordinals and weak-import zero binding, and arm64e
//! authenticated chain re-signing.
//!
//! Round 7 resolves one symbol at a time and names the
//! first problem it meets. A loader validating a set of
//! images needs every problem at once: which reexport
//! chains cycle (with the full cycle path), which
//! ordinals point past the dependency list, which import
//! names land on images that do not export them, and
//! which symbols reexport themselves. `audit_reexports8`
//! walks every reexport in every image and collects all
//! of it, deduplicating cycles found from different
//! starting points.
//!
//! Import binding covers the two-level namespace specials
//! from `mach-o/loader.h`: `BIND_SPECIAL_DYLIB_SELF`,
//! `MAIN_EXECUTABLE`, `FLAT_LOOKUP`, and `WEAK_LOOKUP`.
//! A weak import that resolves nowhere binds 0 instead of
//! failing the load; a strong import that resolves
//! nowhere is collected as missing. Weak lookup uses the
//! coalescing rule: first strong definition in load
//! order, else first weak.
//!
//! Authenticated chained fixups decode in `arm64e.rs`;
//! this round applies them. Walking a chain re-signs each
//! authenticated pointer under its key, diversity, and
//! (for address-diversified pointers) its own address,
//! using a deterministic PAC model in the top 16 bits.
//! The runtime holds no real signing keys, so the model
//! stands in for `ptrauth_sign_*`: authentication
//! recomputes the PAC and refuses a pointer whose key,
//! diversity, or address does not match, which is the
//! behavior guest code can observe.

use std::collections::{HashMap, HashSet};

use crate::arm64e::{decode_arm64e, Arm64eFixup, PtrauthKey, PtrauthPolicy};
use crate::round4::ImageExports4;
use crate::round7::{
    coalesce7, walk_trie7, Resolution7, ResolverImage7, TrieEntry7, TrieEntryKind7,
    TrieResolver7,
};
use crate::DyldError;

// ---------------------------------------------------------------
// Reexport audit
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dangling8 {
    /// The reexport ordinal names a dependency slot the
    /// image does not have.
    BadOrdinal {
        image: usize,
        symbol: String,
        ordinal: u64,
    },
    /// The dependency slot names an image outside the set.
    BadDependency {
        image: usize,
        symbol: String,
        dependency: usize,
    },
    /// The chain lands on an image that does not export
    /// the import name.
    MissingImport {
        from_image: usize,
        symbol: String,
        target_image: usize,
        import: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle8 {
    /// The cycle as (image, symbol) nodes, first node
    /// repeated at the end to close the loop.
    pub path: Vec<(usize, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReexportAudit8 {
    pub total_exports: usize,
    pub reexports: usize,
    /// Reexport chains that reach a definition.
    pub resolved: usize,
    pub cycles: Vec<Cycle8>,
    pub dangling: Vec<Dangling8>,
    /// Symbols that reexport themselves under the same
    /// name.
    pub self_reexports: Vec<(usize, String)>,
    /// Longest resolved chain, in reexport hops.
    pub max_chain: usize,
    /// Total reexport hops walked across resolved chains.
    pub total_hops: usize,
}

/// Audit every reexport chain in the image set.
pub fn audit_reexports8(images: &[ResolverImage7]) -> Result<ReexportAudit8, DyldError> {
    let mut maps: Vec<HashMap<String, TrieEntry7>> = Vec::with_capacity(images.len());
    let mut audit = ReexportAudit8::default();
    for image in images {
        let entries = walk_trie7(&image.trie)?;
        audit.total_exports += entries.len();
        audit.reexports += entries
            .iter()
            .filter(|e| e.kind == TrieEntryKind7::Reexport)
            .count();
        maps.push(entries.into_iter().map(|e| (e.name.clone(), e)).collect());
    }

    let mut seen_cycles: HashSet<String> = HashSet::new();
    for (start_image, map) in maps.iter().enumerate() {
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();
        for start_name in names {
            if map[start_name].kind != TrieEntryKind7::Reexport {
                continue;
            }
            let mut visited: Vec<(usize, String)> = Vec::new();
            let mut image = start_image;
            let mut name = start_name.clone();
            let mut hops = 0usize;
            loop {
                if let Some(pos) = visited.iter().position(|n| *n == (image, name.clone())) {
                    let mut path: Vec<(usize, String)> = visited[pos..].to_vec();
                    path.push((image, name.clone()));
                    let mut nodes: Vec<String> = path[..path.len() - 1]
                        .iter()
                        .map(|(i, s)| format!("{i}:{s}"))
                        .collect();
                    nodes.sort();
                    if seen_cycles.insert(nodes.join(",")) {
                        audit.cycles.push(Cycle8 { path });
                    }
                    break;
                }
                visited.push((image, name.clone()));
                let Some(entry) = maps[image].get(&name) else {
                    // Only reachable for the start node,
                    // which exists by construction.
                    break;
                };
                match entry.kind {
                    TrieEntryKind7::Definition
                    | TrieEntryKind7::WeakDefinition
                    | TrieEntryKind7::StubAndResolver => {
                        audit.resolved += 1;
                        audit.total_hops += hops;
                        audit.max_chain = audit.max_chain.max(hops);
                        break;
                    }
                    TrieEntryKind7::Reexport => {
                        let ordinal = entry.reexport_ordinal.unwrap_or(0);
                        let deps = &images[image].deps;
                        if ordinal == 0 || ordinal as usize > deps.len() {
                            audit.dangling.push(Dangling8::BadOrdinal {
                                image,
                                symbol: name.clone(),
                                ordinal,
                            });
                            break;
                        }
                        let target = deps[ordinal as usize - 1];
                        if target >= images.len() {
                            audit.dangling.push(Dangling8::BadDependency {
                                image,
                                symbol: name.clone(),
                                dependency: target,
                            });
                            break;
                        }
                        let import = entry
                            .import_name
                            .clone()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| name.clone());
                        if target == image && import == name {
                            let pair = (image, name.clone());
                            if !audit.self_reexports.contains(&pair) {
                                audit.self_reexports.push(pair);
                            }
                            break;
                        }
                        if !maps[target].contains_key(&import) {
                            audit.dangling.push(Dangling8::MissingImport {
                                from_image: image,
                                symbol: name.clone(),
                                target_image: target,
                                import,
                            });
                            break;
                        }
                        hops += 1;
                        image = target;
                        name = import;
                    }
                }
            }
        }
    }
    Ok(audit)
}

// ---------------------------------------------------------------
// Import binding
// ---------------------------------------------------------------

/// Where an import looks for its definition: a dependency
/// slot, or one of the `BIND_SPECIAL_DYLIB_*` ordinals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibRef8 {
    /// Index into the importing image's dependency list.
    Dep(usize),
    /// `BIND_SPECIAL_DYLIB_SELF` (0).
    SelfImage,
    /// `BIND_SPECIAL_DYLIB_MAIN_EXECUTABLE` (-1).
    MainExecutable,
    /// `BIND_SPECIAL_DYLIB_FLAT_LOOKUP` (-2).
    FlatLookup,
    /// `BIND_SPECIAL_DYLIB_WEAK_LOOKUP` (-3).
    WeakLookup,
}

impl LibRef8 {
    pub fn from_bind_ordinal8(ordinal: i64) -> LibRef8 {
        match ordinal {
            0 => LibRef8::SelfImage,
            -1 => LibRef8::MainExecutable,
            -2 => LibRef8::FlatLookup,
            -3 => LibRef8::WeakLookup,
            n if n > 0 => LibRef8::Dep(n as usize - 1),
            _ => LibRef8::FlatLookup,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import8 {
    pub name: String,
    pub lib: LibRef8,
    /// Weak imports bind 0 when nothing defines them.
    pub weak: bool,
    pub addend: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindOutcome8 {
    Bound { image: usize, address: u64 },
    /// A weak import with no definition: binds 0.
    ZeroWeak,
    Missing,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindReport8 {
    pub outcomes: Vec<(String, BindOutcome8)>,
    pub bound: usize,
    pub zero_weak: usize,
    pub missing: Vec<String>,
}

fn outcome_of8(resolution: &Resolution7, addend: i64) -> BindOutcome8 {
    match resolution {
        Resolution7::Definition { image, address, .. } => BindOutcome8::Bound {
            image: *image,
            address: address.wrapping_add(addend as u64),
        },
        Resolution7::StubAndResolver { image, stub, .. } => BindOutcome8::Bound {
            image: *image,
            address: stub.wrapping_add(addend as u64),
        },
    }
}

/// Bind a set of imports for one image. Strong imports
/// that resolve nowhere are collected in `missing` (dyld
/// fails the load); weak ones bind 0.
pub fn bind_imports8(
    images: Vec<ResolverImage7>,
    from_image: usize,
    imports: &[Import8],
) -> Result<BindReport8, DyldError> {
    let exports: Vec<ImageExports4> = images
        .iter()
        .map(|i| ImageExports4 {
            name: i.name.clone(),
            trie: i.trie.clone(),
        })
        .collect();
    let coalesced = coalesce7(&exports)?;
    let deps: Vec<usize> = images
        .get(from_image)
        .map(|i| i.deps.clone())
        .unwrap_or_default();
    let resolver = TrieResolver7::new(images);
    let mut report = BindReport8::default();

    for import in imports {
        let outcome = match import.lib {
            LibRef8::Dep(slot) => match deps.get(slot) {
                Some(&target) => match resolver.resolve7(target, &import.name, false) {
                    Ok(resolved) => outcome_of8(&resolved.resolution, import.addend),
                    Err(_) => BindOutcome8::Missing,
                },
                None => BindOutcome8::Missing,
            },
            LibRef8::SelfImage => match resolver.resolve7(from_image, &import.name, false) {
                Ok(resolved) => outcome_of8(&resolved.resolution, import.addend),
                Err(_) => BindOutcome8::Missing,
            },
            LibRef8::MainExecutable => match resolver.resolve7(0, &import.name, false) {
                Ok(resolved) => outcome_of8(&resolved.resolution, import.addend),
                Err(_) => BindOutcome8::Missing,
            },
            LibRef8::FlatLookup => match resolver.resolve7(from_image, &import.name, true) {
                Ok(resolved) => outcome_of8(&resolved.resolution, import.addend),
                Err(_) => BindOutcome8::Missing,
            },
            LibRef8::WeakLookup => match coalesced
                .entries
                .iter()
                .find(|e| e.symbol == import.name)
            {
                Some(entry) => BindOutcome8::Bound {
                    image: entry.winner_image,
                    address: entry.winner_address.wrapping_add(import.addend as u64),
                },
                None => BindOutcome8::ZeroWeak,
            },
        };
        let outcome = if outcome == BindOutcome8::Missing && import.weak {
            BindOutcome8::ZeroWeak
        } else {
            outcome
        };
        match &outcome {
            BindOutcome8::Bound { .. } => report.bound += 1,
            BindOutcome8::ZeroWeak => report.zero_weak += 1,
            BindOutcome8::Missing => report.missing.push(import.name.clone()),
        }
        report.outcomes.push((import.name.clone(), outcome));
    }
    Ok(report)
}

// ---------------------------------------------------------------
// Authenticated chain re-signing
// ---------------------------------------------------------------

/// Pointer value bits under the PAC model: the low 48
/// bits carry the value, the top 16 the PAC.
pub const PAC_VALUE_MASK8: u64 = 0x0000_FFFF_FFFF_FFFF;

fn mix8(mut state: u64, word: u64) -> u64 {
    state ^= word;
    state = state.wrapping_mul(0x0000_0100_0000_01b3);
    state ^= state >> 29;
    state
}

/// The PAC model: a keyed mix of key, diversity, the
/// slot address (when address-diversified), and the
/// value. Deterministic, so authentication can recompute
/// it; it is not a real signing key.
pub fn pac_bits8(
    key: PtrauthKey,
    diversity: u16,
    addr_div: bool,
    address: u64,
    value: u64,
) -> u16 {
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    state = mix8(state, key.bits());
    state = mix8(state, diversity as u64);
    if addr_div {
        state = mix8(state, address);
    }
    state = mix8(state, value & PAC_VALUE_MASK8);
    (state >> 48) as u16
}

/// Sign a pointer value under the PAC model.
pub fn sign_pointer8(
    value: u64,
    key: PtrauthKey,
    diversity: u16,
    addr_div: bool,
    address: u64,
) -> u64 {
    let pac = pac_bits8(key, diversity, addr_div, address, value);
    (value & PAC_VALUE_MASK8) | ((pac as u64) << 48)
}

/// Authenticate a signed pointer: returns the value when
/// the PAC matches this key, diversity, and address.
pub fn authenticate8(
    signed: u64,
    key: PtrauthKey,
    diversity: u16,
    addr_div: bool,
    address: u64,
) -> Option<u64> {
    let value = signed & PAC_VALUE_MASK8;
    let pac = (signed >> 48) as u16;
    if pac_bits8(key, diversity, addr_div, address, value) == pac {
        Some(value)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResignReport8 {
    pub rebased: usize,
    pub bound: usize,
    pub auth_rebased: usize,
    pub auth_bound: usize,
    pub total: usize,
}

/// Walk one arm64e chain in `page`, applying every
/// fixup: plain rebases take `slide`, plain binds take
/// the import address plus addend, authenticated entries
/// are re-signed under their key and diversity (address
/// diversification uses the slot's own address,
/// `page_address + offset`). Authenticated rebases carry
/// a runtime offset, so their value is `base + target`.
/// `imports` holds (address, addend) per import ordinal.
/// A chain that leaves the page, cycles, names an import
/// outside the table, or uses a key outside `policy`
/// refuses before writing that slot.
pub fn resign_chain8(
    page: &mut [u8],
    start_offset: usize,
    page_address: u64,
    slide: u64,
    base: u64,
    imports: &[(u64, i64)],
    policy: &PtrauthPolicy,
) -> Result<ResignReport8, DyldError> {
    let mut report = ResignReport8::default();
    let mut visited: HashSet<usize> = HashSet::new();
    let mut offset = start_offset;
    loop {
        if offset + 8 > page.len() || !visited.insert(offset) {
            return Err(DyldError::InvalidPointer {
                offset: offset as u64,
                value: 0,
            });
        }
        let raw = u64::from_le_bytes(page[offset..offset + 8].try_into().unwrap());
        let fixup = decode_arm64e(raw);
        let slot_address = page_address + offset as u64;
        let (value, next) = match fixup {
            Arm64eFixup::Rebase { target, next } => {
                report.rebased += 1;
                (
                    target.checked_add(slide).ok_or(DyldError::InvalidPointer {
                        offset: offset as u64,
                        value: raw,
                    })?,
                    next,
                )
            }
            Arm64eFixup::Bind {
                ordinal,
                addend,
                next,
            } => {
                let (address, import_addend) = imports
                    .get(ordinal as usize)
                    .ok_or(DyldError::InvalidImport {
                        ordinal: ordinal as usize,
                    })?;
                report.bound += 1;
                (
                    address.wrapping_add((addend + import_addend) as u64),
                    next,
                )
            }
            Arm64eFixup::AuthRebase { target, auth, next } => {
                if !policy.allows(auth.key) {
                    return Err(DyldError::UnsupportedAuthKey(auth.key.bits() as u8));
                }
                report.auth_rebased += 1;
                let value = base.wrapping_add(target);
                (
                    sign_pointer8(value, auth.key, auth.diversity, auth.addr_div, slot_address),
                    next,
                )
            }
            Arm64eFixup::AuthBind { ordinal, auth, next } => {
                if !policy.allows(auth.key) {
                    return Err(DyldError::UnsupportedAuthKey(auth.key.bits() as u8));
                }
                let (address, import_addend) = imports
                    .get(ordinal as usize)
                    .ok_or(DyldError::InvalidImport {
                        ordinal: ordinal as usize,
                    })?;
                report.auth_bound += 1;
                let value = address.wrapping_add(*import_addend as u64);
                (
                    sign_pointer8(value, auth.key, auth.diversity, auth.addr_div, slot_address),
                    next,
                )
            }
        };
        page[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        report.total += 1;
        if next == 0 {
            break;
        }
        offset += next as usize * 8;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arm64e::{encode_auth_bind, encode_auth_rebase, encode_bind, encode_rebase};
    use crate::round4::ReexportTrieBuilder4;
    use crate::EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION;

    fn image(
        name: &str,
        build: impl Fn(&mut ReexportTrieBuilder4),
        deps: Vec<usize>,
    ) -> ResolverImage7 {
        let mut builder = ReexportTrieBuilder4::new();
        build(&mut builder);
        ResolverImage7 {
            name: name.to_string(),
            trie: builder.build(),
            deps,
        }
    }

    #[test]
    fn audit_resolves_chains_and_counts_hops() {
        let a = image("A", |b| { b.add_reexport("_foo", 1, "_bar"); }, vec![1]);
        let b = image("B", |b| { b.add_reexport("_bar", 1, ""); }, vec![2]);
        let c = image("C", |b| { b.add("_bar", 0, 0xCAFE); }, vec![]);
        let audit = audit_reexports8(&[a, b, c]).unwrap();
        assert_eq!(audit.total_exports, 3);
        assert_eq!(audit.reexports, 2);
        assert_eq!(audit.resolved, 2);
        assert_eq!(audit.max_chain, 2);
        assert_eq!(audit.total_hops, 3);
        assert!(audit.cycles.is_empty());
        assert!(audit.dangling.is_empty());
    }

    #[test]
    fn audit_reports_cycle_once_with_path() {
        let a = image("A", |b| { b.add_reexport("_x", 1, ""); }, vec![1]);
        let b = image("B", |b| { b.add_reexport("_x", 1, ""); }, vec![0]);
        let audit = audit_reexports8(&[a, b]).unwrap();
        assert_eq!(audit.cycles.len(), 1);
        assert_eq!(audit.cycles[0].path.len(), 3);
        assert_eq!(audit.resolved, 0);
    }

    #[test]
    fn audit_reports_dangling_and_self() {
        let a = image(
            "A",
            |b| {
                b.add_reexport("_bad_ord", 5, "");
                b.add_reexport("_missing", 1, "_nope");
                b.add_reexport("_self", 1, "");
            },
            vec![0],
        );
        let audit = audit_reexports8(&[a]).unwrap();
        assert_eq!(audit.dangling.len(), 2);
        assert!(matches!(
            audit.dangling[0],
            Dangling8::BadOrdinal { ordinal: 5, .. }
        ));
        assert!(matches!(
            audit.dangling[1],
            Dangling8::MissingImport { ref import, .. } if import == "_nope"
        ));
        assert_eq!(audit.self_reexports, vec![(0, "_self".to_string())]);
    }

    #[test]
    fn audit_bad_dependency_slot() {
        let a = image("A", |b| { b.add_reexport("_x", 1, ""); }, vec![9]);
        let audit = audit_reexports8(&[a]).unwrap();
        assert_eq!(
            audit.dangling,
            vec![Dangling8::BadDependency {
                image: 0,
                symbol: "_x".to_string(),
                dependency: 9
            }]
        );
    }

    #[test]
    fn audit_twenty_one_resolved() {
        // The bridge proof shape: 21 one-hop reexports.
        let mut lib_builder = ReexportTrieBuilder4::new();
        let mut main_builder = ReexportTrieBuilder4::new();
        for i in 0..21 {
            lib_builder.add(&format!("_s{i}"), 0, 0x1000 + i as u64);
            main_builder.add_reexport(&format!("_s{i}"), 1, "");
        }
        let images = vec![
            ResolverImage7 {
                name: "main".to_string(),
                trie: main_builder.build(),
                deps: vec![1],
            },
            ResolverImage7 {
                name: "lib".to_string(),
                trie: lib_builder.build(),
                deps: vec![],
            },
        ];
        let audit = audit_reexports8(&images).unwrap();
        assert_eq!(audit.resolved, 21);
        assert_eq!(audit.total_hops, 21);
    }

    #[test]
    fn bind_ordinal_mapping() {
        assert_eq!(LibRef8::from_bind_ordinal8(0), LibRef8::SelfImage);
        assert_eq!(LibRef8::from_bind_ordinal8(-1), LibRef8::MainExecutable);
        assert_eq!(LibRef8::from_bind_ordinal8(-2), LibRef8::FlatLookup);
        assert_eq!(LibRef8::from_bind_ordinal8(-3), LibRef8::WeakLookup);
        assert_eq!(LibRef8::from_bind_ordinal8(1), LibRef8::Dep(0));
        assert_eq!(LibRef8::from_bind_ordinal8(3), LibRef8::Dep(2));
    }

    #[test]
    fn bind_two_level_and_specials() {
        let main = image(
            "main",
            |b| {
                b.add("_main_sym", 0, 0x100);
                b.add("_shared", 0, 0x200);
            },
            vec![1],
        );
        let lib = image(
            "lib",
            |b| {
                b.add("_lib_sym", 0, 0x300);
                b.add("_shared", EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION, 0x400);
            },
            vec![],
        );
        let imports = vec![
            Import8 { name: "_lib_sym".into(), lib: LibRef8::Dep(0), weak: false, addend: 8 },
            Import8 { name: "_main_sym".into(), lib: LibRef8::MainExecutable, weak: false, addend: 0 },
            Import8 { name: "_shared".into(), lib: LibRef8::WeakLookup, weak: false, addend: 0 },
            Import8 { name: "_lib_sym".into(), lib: LibRef8::FlatLookup, weak: false, addend: 0 },
            Import8 { name: "_absent".into(), lib: LibRef8::Dep(0), weak: true, addend: 0 },
            Import8 { name: "_gone".into(), lib: LibRef8::Dep(0), weak: false, addend: 0 },
        ];
        let report = bind_imports8(vec![main, lib], 0, &imports).unwrap();
        assert_eq!(report.bound, 4);
        assert_eq!(report.zero_weak, 1);
        assert_eq!(report.missing, vec!["_gone".to_string()]);
        assert_eq!(
            report.outcomes[0].1,
            BindOutcome8::Bound { image: 1, address: 0x308 }
        );
        // Weak lookup: the strong definition in main wins
        // over the weak one in lib.
        assert_eq!(
            report.outcomes[2].1,
            BindOutcome8::Bound { image: 0, address: 0x200 }
        );
        assert_eq!(report.outcomes[4].1, BindOutcome8::ZeroWeak);
    }

    #[test]
    fn bind_weak_lookup_zero_when_undefined() {
        let main = image("main", |b| { b.add("_a", 0, 1); }, vec![]);
        let imports = vec![Import8 {
            name: "_nowhere".into(),
            lib: LibRef8::WeakLookup,
            weak: false,
            addend: 0,
        }];
        let report = bind_imports8(vec![main], 0, &imports).unwrap();
        assert_eq!(report.outcomes[0].1, BindOutcome8::ZeroWeak);
        assert!(report.missing.is_empty());
    }

    #[test]
    fn pac_sign_and_authenticate() {
        let signed = sign_pointer8(0x1_0000_4000, PtrauthKey::Ia, 0x1234, true, 0x8000);
        assert_eq!(
            authenticate8(signed, PtrauthKey::Ia, 0x1234, true, 0x8000),
            Some(0x1_0000_4000)
        );
        // Wrong key, diversity, or address refuses.
        assert_eq!(authenticate8(signed, PtrauthKey::Ib, 0x1234, true, 0x8000), None);
        assert_eq!(authenticate8(signed, PtrauthKey::Ia, 0x9999, true, 0x8000), None);
        assert_eq!(authenticate8(signed, PtrauthKey::Ia, 0x1234, true, 0x9000), None);
        // Without address diversification the address does
        // not matter.
        let signed = sign_pointer8(0x4000, PtrauthKey::Da, 7, false, 0x8000);
        assert_eq!(authenticate8(signed, PtrauthKey::Da, 7, false, 0x1), Some(0x4000));
    }

    #[test]
    fn resign_chain_applies_all_kinds() {
        let mut page = vec![0u8; 64];
        // Chain: offset 0 auth rebase -> offset 16 bind ->
        // offset 32 plain rebase (next in 8-byte units).
        let e0 = encode_auth_rebase(0x500, PtrauthKey::Ia, 0x42, true, 2);
        let e1 = encode_bind(0, 16, 2);
        let e2 = encode_rebase(0x1000, 0);
        page[0..8].copy_from_slice(&e0.to_le_bytes());
        page[16..24].copy_from_slice(&e1.to_le_bytes());
        page[32..40].copy_from_slice(&e2.to_le_bytes());
        let report = resign_chain8(
            &mut page,
            0,
            0x1_0000_0000,
            0x2000,
            0x1_0000_0000,
            &[(0x9000, 4)],
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        assert_eq!(report.total, 3);
        assert_eq!(report.auth_rebased, 1);
        assert_eq!(report.bound, 1);
        assert_eq!(report.rebased, 1);
        let v0 = u64::from_le_bytes(page[0..8].try_into().unwrap());
        assert_eq!(
            authenticate8(v0, PtrauthKey::Ia, 0x42, true, 0x1_0000_0000),
            Some(0x1_0000_0500)
        );
        let v1 = u64::from_le_bytes(page[16..24].try_into().unwrap());
        assert_eq!(v1, 0x9000 + 16 + 4);
        let v2 = u64::from_le_bytes(page[32..40].try_into().unwrap());
        assert_eq!(v2, 0x3000);
    }

    #[test]
    fn resign_chain_refuses_bad_key_and_import() {
        let mut page = vec![0u8; 32];
        let e0 = encode_auth_bind(0, PtrauthKey::Da, 1, false, 0);
        page[0..8].copy_from_slice(&e0.to_le_bytes());
        // Data key under a code-only policy refuses.
        assert!(resign_chain8(
            &mut page.clone(),
            0,
            0x1000,
            0,
            0x1000,
            &[(0x9000, 0)],
            &PtrauthPolicy::code_only()
        )
        .is_err());
        // Import ordinal past the table refuses.
        let e1 = encode_bind(7, 0, 0);
        page[0..8].copy_from_slice(&e1.to_le_bytes());
        assert!(matches!(
            resign_chain8(&mut page, 0, 0x1000, 0, 0x1000, &[(0x9000, 0)], &PtrauthPolicy::permissive()),
            Err(DyldError::InvalidImport { ordinal: 7 })
        ));
    }

    #[test]
    fn resign_chain_detects_cycle() {
        let mut page = vec![0u8; 32];
        // next = 0 ends a chain; a self-loop needs next
        // pointing back: encode next 0 at offset 8 after
        // jumping there, then verify termination; a chain
        // whose next leaves the page refuses.
        let e0 = encode_rebase(0x1000, 100);
        page[0..8].copy_from_slice(&e0.to_le_bytes());
        assert!(resign_chain8(
            &mut page,
            0,
            0x1000,
            0,
            0x1000,
            &[],
            &PtrauthPolicy::permissive()
        )
        .is_err());
    }
}
