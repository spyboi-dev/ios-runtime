//! Dyld round 11 (Milestone 106): authenticated
//! chained-fixup application over page-start and
//! overflow tables, weak-definition coalescing
//! order, and `dlopen` handle reference counting.
//!
//! Chained fixups walk one chain per page start; a
//! page whose starts overflow the inline table
//! carries a `DYLD_CHAINED_PTR_START_MULTI` index
//! into the overflow table, which lists several
//! chain starts for that page. This round plans
//! every write across every page before applying
//! any of them: a cycle, an out-of-page stride, a
//! bad import ordinal, or a refused signing key
//! anywhere refuses the whole application with the
//! pages untouched. Authenticated entries re-sign
//! under their key and diversity, with address
//! diversification taken from the slot's own
//! address, and a verification pass authenticates
//! every signed slot after the writes land.
//!
//! Weak definitions coalesce across the load
//! order: a strong definition beats every weak
//! one, the first weak definition wins among
//! weaks, duplicate strong definitions and size
//! disagreements are reported, and binds resolve
//! against the coalesced winner (weak imports
//! binding 0 when no definition exists).
//!
//! `dlopen` reference-counts images: loading an
//! image loads its dependencies first and runs
//! initializers in that order, each dependency
//! held by its dependents. `dlclose` drops the
//! handle's reference and unloads whatever reaches
//! zero, terminators in reverse load order, except
//! nodelete images. `dlsym` searches a handle's
//! image and its dependencies breadth-first;
//! `RTLD_DEFAULT` searches the global scope, and
//! `RTLD_NEXT` searches past the caller's image.

use std::collections::{HashMap, HashSet};

use crate::arm64e::{decode_arm64e, Arm64eFixup, PtrauthInfo, PtrauthPolicy};
use crate::round8::{authenticate8, sign_pointer8, PAC_VALUE_MASK8};

// ---------------------------------------------------------------
// Authenticated chain application
// ---------------------------------------------------------------

/// One page's entry in the starts table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageStart11 {
    None,
    /// Byte offset of the page's single chain.
    Offset(u16),
    /// Index into the overflow table, which lists
    /// the page's chain starts.
    Multi(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainWrite11 {
    pub page: usize,
    pub offset: usize,
    pub value: u64,
    pub auth: Option<PtrauthInfo>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuthReport11 {
    pub rebased: usize,
    pub bound: usize,
    pub auth_rebased: usize,
    pub auth_bound: usize,
    pub total: usize,
    /// Authenticated slots that verified after the
    /// writes landed.
    pub verified: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError11 {
    StartsMismatch,
    BadStart { page: usize },
    OverflowIndex { page: usize, index: usize },
    Cycle { page: usize, offset: usize },
    OutOfPage { page: usize, offset: usize },
    BadOrdinal { page: usize, offset: usize, ordinal: u16 },
    KeyRefused { page: usize, offset: usize, key: u8 },
    AddressOverflow { page: usize, offset: usize },
    VerifyFailed { page: usize, offset: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainPlan11 {
    pub writes: Vec<ChainWrite11>,
    pub report: AuthReport11,
}

fn checked_addend11(address: u64, addend: i64) -> Option<u64> {
    let value = address as i128 + addend as i128;
    u64::try_from(value).ok()
}

/// Plan every chained-fixup write across all pages
/// without touching them. `imports` holds
/// (address, addend) per import ordinal;
/// authenticated binds take their addend from the
/// imports table. `page_addresses` gives each
/// page's runtime address for address
/// diversification.
pub fn plan_auth_chains11(
    pages: &[Vec<u8>],
    starts: &[PageStart11],
    overflow: &[Vec<u16>],
    page_addresses: &[u64],
    slide: u64,
    base: u64,
    imports: &[(u64, i64)],
    policy: &PtrauthPolicy,
) -> Result<ChainPlan11, AuthError11> {
    if starts.len() != pages.len() || page_addresses.len() != pages.len() {
        return Err(AuthError11::StartsMismatch);
    }
    let mut writes = Vec::new();
    let mut report = AuthReport11::default();
    for (page_index, page) in pages.iter().enumerate() {
        let chain_starts: Vec<u16> = match starts[page_index] {
            PageStart11::None => Vec::new(),
            PageStart11::Offset(offset) => vec![offset],
            PageStart11::Multi(index) => overflow
                .get(index)
                .ok_or(AuthError11::OverflowIndex {
                    page: page_index,
                    index,
                })?
                .clone(),
        };
        let mut visited: HashSet<usize> = HashSet::new();
        for start in chain_starts {
            let mut offset = start as usize;
            loop {
                if offset % 8 != 0 {
                    return Err(AuthError11::BadStart { page: page_index });
                }
                if offset + 8 > page.len() {
                    return Err(AuthError11::OutOfPage {
                        page: page_index,
                        offset,
                    });
                }
                if !visited.insert(offset) {
                    return Err(AuthError11::Cycle {
                        page: page_index,
                        offset,
                    });
                }
                let raw = u64::from_le_bytes(page[offset..offset + 8].try_into().unwrap());
                let slot_address = page_addresses[page_index] + offset as u64;
                let (value, auth, next) = match decode_arm64e(raw) {
                    Arm64eFixup::Rebase { target, next } => {
                        report.rebased += 1;
                        let value = target.checked_add(slide).ok_or(
                            AuthError11::AddressOverflow {
                                page: page_index,
                                offset,
                            },
                        )?;
                        (value, None, next)
                    }
                    Arm64eFixup::Bind {
                        ordinal,
                        addend,
                        next,
                    } => {
                        report.bound += 1;
                        let (address, _) = imports.get(ordinal as usize).ok_or(
                            AuthError11::BadOrdinal {
                                page: page_index,
                                offset,
                                ordinal,
                            },
                        )?;
                        let value = checked_addend11(*address, addend).ok_or(
                            AuthError11::AddressOverflow {
                                page: page_index,
                                offset,
                            },
                        )?;
                        (value, None, next)
                    }
                    Arm64eFixup::AuthRebase {
                        target,
                        auth,
                        next,
                    } => {
                        if !policy.allows(auth.key) {
                            return Err(AuthError11::KeyRefused {
                                page: page_index,
                                offset,
                                key: auth.key.bits() as u8,
                            });
                        }
                        report.auth_rebased += 1;
                        let plain = base.checked_add(target).ok_or(
                            AuthError11::AddressOverflow {
                                page: page_index,
                                offset,
                            },
                        )?;
                        let value = sign_pointer8(
                            plain,
                            auth.key,
                            auth.diversity,
                            auth.addr_div,
                            slot_address,
                        );
                        (value, Some(auth), next)
                    }
                    Arm64eFixup::AuthBind {
                        ordinal,
                        auth,
                        next,
                    } => {
                        if !policy.allows(auth.key) {
                            return Err(AuthError11::KeyRefused {
                                page: page_index,
                                offset,
                                key: auth.key.bits() as u8,
                            });
                        }
                        report.auth_bound += 1;
                        let (address, addend) = imports.get(ordinal as usize).ok_or(
                            AuthError11::BadOrdinal {
                                page: page_index,
                                offset,
                                ordinal,
                            },
                        )?;
                        let plain = checked_addend11(*address, *addend).ok_or(
                            AuthError11::AddressOverflow {
                                page: page_index,
                                offset,
                            },
                        )?;
                        let value = sign_pointer8(
                            plain,
                            auth.key,
                            auth.diversity,
                            auth.addr_div,
                            slot_address,
                        );
                        (value, Some(auth), next)
                    }
                };
                report.total += 1;
                writes.push(ChainWrite11 {
                    page: page_index,
                    offset,
                    value,
                    auth,
                });
                if next == 0 {
                    break;
                }
                offset += next as usize * 8;
            }
        }
    }
    Ok(ChainPlan11 { writes, report })
}

/// Apply a plan's writes.
pub fn apply_auth_plan11(pages: &mut [Vec<u8>], plan: &ChainPlan11) {
    for write in &plan.writes {
        pages[write.page][write.offset..write.offset + 8]
            .copy_from_slice(&write.value.to_le_bytes());
    }
}

/// Authenticate every signed slot in the pages
/// against the plan: the slot must hold the
/// planned value and authenticate under its key,
/// diversity, and slot address. Returns verified
/// slots.
pub fn verify_auth_plan11(
    pages: &[Vec<u8>],
    plan: &ChainPlan11,
    page_addresses: &[u64],
) -> Result<usize, AuthError11> {
    let mut verified = 0;
    for write in &plan.writes {
        let Some(auth) = write.auth else {
            continue;
        };
        let slot = u64::from_le_bytes(
            pages[write.page][write.offset..write.offset + 8]
                .try_into()
                .unwrap(),
        );
        let slot_address = page_addresses[write.page] + write.offset as u64;
        let authenticated = authenticate8(
            slot,
            auth.key,
            auth.diversity,
            auth.addr_div,
            slot_address,
        );
        if slot != write.value
            || authenticated != Some(write.value & PAC_VALUE_MASK8)
        {
            return Err(AuthError11::VerifyFailed {
                page: write.page,
                offset: write.offset,
            });
        }
        verified += 1;
    }
    Ok(verified)
}

/// Plan, apply, and verify in one step. A planning
/// refusal leaves every page untouched.
pub fn apply_auth_chains11(
    pages: &mut [Vec<u8>],
    starts: &[PageStart11],
    overflow: &[Vec<u16>],
    page_addresses: &[u64],
    slide: u64,
    base: u64,
    imports: &[(u64, i64)],
    policy: &PtrauthPolicy,
) -> Result<AuthReport11, AuthError11> {
    let plan = plan_auth_chains11(
        pages,
        starts,
        overflow,
        page_addresses,
        slide,
        base,
        imports,
        policy,
    )?;
    apply_auth_plan11(pages, &plan);
    let verified = verify_auth_plan11(pages, &plan, page_addresses)?;
    let mut report = plan.report;
    report.verified = verified;
    Ok(report)
}

// ---------------------------------------------------------------
// Weak-definition coalescing order
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeakDef11 {
    pub image: String,
    pub symbol: String,
    pub address: u64,
    pub weak: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coalesced11 {
    pub symbol: String,
    pub winner_image: String,
    pub address: u64,
    pub winner_weak: bool,
    pub definitions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalesceReport11 {
    /// Winners in first-seen symbol order.
    pub winners: Vec<Coalesced11>,
    /// Symbols with more than one strong definition.
    pub duplicate_strong: Vec<String>,
    /// Symbols whose definitions disagree on size.
    pub size_mismatches: Vec<String>,
}

/// Coalesce weak definitions in load order: the
/// first strong definition wins when one exists,
/// otherwise the first weak definition.
pub fn coalesce_weak11(defs: &[WeakDef11]) -> CoalesceReport11 {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&WeakDef11>> = HashMap::new();
    for def in defs {
        if !groups.contains_key(&def.symbol) {
            order.push(def.symbol.clone());
        }
        groups.entry(def.symbol.clone()).or_default().push(def);
    }
    let mut winners = Vec::new();
    let mut duplicate_strong = Vec::new();
    let mut size_mismatches = Vec::new();
    for symbol in &order {
        let group = &groups[symbol];
        let strong: Vec<&&WeakDef11> = group.iter().filter(|def| !def.weak).collect();
        if strong.len() > 1 {
            duplicate_strong.push(symbol.clone());
        }
        let mut sizes: Vec<u64> = group.iter().map(|def| def.size).collect();
        sizes.sort_unstable();
        sizes.dedup();
        if sizes.len() > 1 {
            size_mismatches.push(symbol.clone());
        }
        let winner = strong.first().copied().unwrap_or(&group[0]);
        winners.push(Coalesced11 {
            symbol: symbol.clone(),
            winner_image: winner.image.clone(),
            address: winner.address,
            winner_weak: winner.weak,
            definitions: group.len(),
        });
    }
    CoalesceReport11 {
        winners,
        duplicate_strong,
        size_mismatches,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeakBind11 {
    pub image: String,
    pub symbol: String,
    pub weak: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeakBindOutcome11 {
    /// (image, symbol, address) for every resolved
    /// bind, weak zeroes included at 0.
    pub bound: Vec<(String, String, u64)>,
    pub weak_zeroes: Vec<(String, String)>,
    pub unresolved: Vec<(String, String)>,
}

/// Bind imports against the coalesced winners.
pub fn bind_weak11(report: &CoalesceReport11, binds: &[WeakBind11]) -> WeakBindOutcome11 {
    let winners: HashMap<&str, u64> = report
        .winners
        .iter()
        .map(|winner| (winner.symbol.as_str(), winner.address))
        .collect();
    let mut outcome = WeakBindOutcome11 {
        bound: Vec::new(),
        weak_zeroes: Vec::new(),
        unresolved: Vec::new(),
    };
    for bind in binds {
        match winners.get(bind.symbol.as_str()) {
            Some(address) => {
                outcome
                    .bound
                    .push((bind.image.clone(), bind.symbol.clone(), *address));
            }
            None if bind.weak => {
                outcome
                    .bound
                    .push((bind.image.clone(), bind.symbol.clone(), 0));
                outcome
                    .weak_zeroes
                    .push((bind.image.clone(), bind.symbol.clone()));
            }
            None => {
                outcome
                    .unresolved
                    .push((bind.image.clone(), bind.symbol.clone()));
            }
        }
    }
    outcome
}

// ---------------------------------------------------------------
// dlopen handle reference counting
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image11 {
    pub path: String,
    pub deps: Vec<String>,
    pub symbols: Vec<(String, u64)>,
    pub nodelete: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DlFlags11 {
    pub global: bool,
    pub noload: bool,
    pub nodelete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadReport11 {
    pub handle: u64,
    /// Newly loaded images, dependencies first.
    pub loaded: Vec<String>,
    /// Initializers that ran, in load order.
    pub initializers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnloadReport11 {
    /// Unloaded images, terminators in reverse
    /// load order.
    pub unloaded: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DlError11 {
    UnknownImage(String),
    UnknownHandle(u64),
    NotLoaded(String),
    SymbolNotFound(String),
    Cycle(Vec<String>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DlStats11 {
    pub opens: usize,
    pub closes: usize,
    pub loads: usize,
    pub unloads: usize,
    pub lookups: usize,
}

#[derive(Debug)]
struct Loaded11 {
    refcount: u32,
    global: bool,
    nodelete: bool,
}

/// `dlopen`/`dlclose`/`dlsym` over a registered
/// image set with dependency reference counting.
#[derive(Debug, Default)]
pub struct Dlopen11 {
    images: HashMap<String, Image11>,
    loaded: HashMap<String, Loaded11>,
    handles: HashMap<u64, String>,
    next_handle: u64,
    load_order: Vec<String>,
    stats: DlStats11,
}

impl Dlopen11 {
    pub fn new11() -> Self {
        Self {
            next_handle: 1,
            ..Default::default()
        }
    }

    pub fn stats11(&self) -> DlStats11 {
        self.stats
    }

    pub fn register_image11(&mut self, image: Image11) {
        self.images.insert(image.path.clone(), image);
    }

    pub fn is_loaded11(&self, path: &str) -> bool {
        self.loaded.contains_key(path)
    }

    pub fn refcount11(&self, path: &str) -> u32 {
        self.loaded.get(path).map(|l| l.refcount).unwrap_or(0)
    }

    pub fn load_order11(&self) -> &[String] {
        &self.load_order
    }

    /// Plan a load: dependencies-first order for the
    /// not-yet-loaded closure, refusing cycles and
    /// missing images before anything loads.
    fn plan_load11(&self, root: &str) -> Result<Vec<String>, DlError11> {
        let mut order = Vec::new();
        let mut state: HashMap<String, u8> = HashMap::new();
        fn visit(
            world: &Dlopen11,
            path: &str,
            state: &mut HashMap<String, u8>,
            order: &mut Vec<String>,
            stack: &mut Vec<String>,
        ) -> Result<(), DlError11> {
            match state.get(path).copied().unwrap_or(0) {
                2 => return Ok(()),
                1 => {
                    let index = stack.iter().position(|p| p == path).unwrap();
                    let mut cycle = stack[index..].to_vec();
                    cycle.push(path.to_string());
                    return Err(DlError11::Cycle(cycle));
                }
                _ => {}
            }
            let image = world
                .images
                .get(path)
                .ok_or_else(|| DlError11::UnknownImage(path.to_string()))?;
            state.insert(path.to_string(), 1);
            stack.push(path.to_string());
            for dep in &image.deps {
                visit(world, dep, state, order, stack)?;
            }
            stack.pop();
            state.insert(path.to_string(), 2);
            if !world.loaded.contains_key(path) {
                order.push(path.to_string());
            }
            Ok(())
        }
        visit(self, root, &mut state, &mut order, &mut Vec::new())?;
        Ok(order)
    }

    /// Open an image: load its closure dependencies
    /// first, take a handle reference on the image
    /// and a dependent reference on each dependency
    /// edge from a newly loaded image. Reopening a
    /// loaded image adds a handle reference and
    /// promotes it to global when asked.
    pub fn dlopen11(&mut self, path: &str, flags: DlFlags11) -> Result<LoadReport11, DlError11> {
        self.stats.opens += 1;
        if let Some(loaded) = self.loaded.get_mut(path) {
            loaded.refcount += 1;
            if flags.global {
                loaded.global = true;
            }
            if flags.nodelete {
                loaded.nodelete = true;
            }
            let handle = self.next_handle;
            self.next_handle += 1;
            self.handles.insert(handle, path.to_string());
            return Ok(LoadReport11 {
                handle,
                loaded: Vec::new(),
                initializers: Vec::new(),
            });
        }
        if flags.noload {
            return Err(DlError11::NotLoaded(path.to_string()));
        }
        let plan = self.plan_load11(path)?;
        for image_path in &plan {
            let image = &self.images[image_path];
            self.loaded.insert(
                image_path.clone(),
                Loaded11 {
                    refcount: 0,
                    global: flags.global,
                    nodelete: image.nodelete || (flags.nodelete && image_path == path),
                },
            );
            self.load_order.push(image_path.clone());
            self.stats.loads += 1;
        }
        // Dependent references: every loaded image
        // holds its dependencies.
        for image_path in &plan {
            for dep in &self.images[image_path].deps.clone() {
                if let Some(loaded) = self.loaded.get_mut(dep) {
                    loaded.refcount += 1;
                }
            }
        }
        self.loaded.get_mut(path).unwrap().refcount += 1;
        let handle = self.next_handle;
        self.next_handle += 1;
        self.handles.insert(handle, path.to_string());
        Ok(LoadReport11 {
            handle,
            loaded: plan.clone(),
            initializers: plan,
        })
    }

    /// Close a handle: drop its reference and unload
    /// whatever reaches zero with no loaded
    /// dependents, cascading through dependencies.
    /// Nodelete images stay loaded at zero.
    pub fn dlclose11(&mut self, handle: u64) -> Result<UnloadReport11, DlError11> {
        let path = self
            .handles
            .remove(&handle)
            .ok_or(DlError11::UnknownHandle(handle))?;
        self.stats.closes += 1;
        if let Some(loaded) = self.loaded.get_mut(&path) {
            loaded.refcount = loaded.refcount.saturating_sub(1);
        }
        let mut unloaded = Vec::new();
        loop {
            let candidate = self.load_order.iter().rev().find(|candidate| {
                let loaded = &self.loaded[*candidate];
                loaded.refcount == 0
                    && !loaded.nodelete
                    && !self.load_order.iter().any(|other| {
                        other != *candidate
                            && self.images[other].deps.contains(candidate)
                    })
            }).cloned();
            let Some(candidate) = candidate else {
                break;
            };
            self.loaded.remove(&candidate);
            self.load_order.retain(|p| p != &candidate);
            self.stats.unloads += 1;
            for dep in &self.images[&candidate].deps.clone() {
                if let Some(loaded) = self.loaded.get_mut(dep) {
                    loaded.refcount = loaded.refcount.saturating_sub(1);
                }
            }
            unloaded.push(candidate);
        }
        Ok(UnloadReport11 { unloaded })
    }

    fn symbol_in11(&self, path: &str, symbol: &str) -> Option<u64> {
        self.images
            .get(path)
            .and_then(|image| {
                image
                    .symbols
                    .iter()
                    .find(|(name, _)| name == symbol)
                    .map(|(_, address)| *address)
            })
    }

    /// `dlsym` on a handle: the image, then its
    /// dependencies breadth-first.
    pub fn dlsym11(&mut self, handle: u64, symbol: &str) -> Result<u64, DlError11> {
        self.stats.lookups += 1;
        let root = self
            .handles
            .get(&handle)
            .cloned()
            .ok_or(DlError11::UnknownHandle(handle))?;
        let mut queue = vec![root];
        let mut seen: HashSet<String> = HashSet::new();
        let mut index = 0;
        while index < queue.len() {
            let current = queue[index].clone();
            index += 1;
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(address) = self.symbol_in11(&current, symbol) {
                return Ok(address);
            }
            if let Some(image) = self.images.get(&current) {
                queue.extend(image.deps.iter().cloned());
            }
        }
        Err(DlError11::SymbolNotFound(symbol.to_string()))
    }

    /// `RTLD_DEFAULT`: global-scope images in load
    /// order.
    pub fn dlsym_default11(&mut self, symbol: &str) -> Result<u64, DlError11> {
        self.stats.lookups += 1;
        for path in &self.load_order {
            if self.loaded[path].global {
                if let Some(address) = self.symbol_in11(path, symbol) {
                    return Ok(address);
                }
            }
        }
        Err(DlError11::SymbolNotFound(symbol.to_string()))
    }

    /// `RTLD_NEXT`: images after the caller's in
    /// load order.
    pub fn dlsym_next11(&mut self, caller: &str, symbol: &str) -> Result<u64, DlError11> {
        self.stats.lookups += 1;
        let position = self
            .load_order
            .iter()
            .position(|path| path == caller)
            .ok_or_else(|| DlError11::NotLoaded(caller.to_string()))?;
        for path in &self.load_order[position + 1..] {
            if let Some(address) = self.symbol_in11(path, symbol) {
                return Ok(address);
            }
        }
        Err(DlError11::SymbolNotFound(symbol.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arm64e::{
        encode_auth_bind, encode_auth_rebase, encode_bind, encode_rebase, PtrauthKey,
    };

    fn page_with11(slots: &[(usize, u64)]) -> Vec<u8> {
        let mut page = vec![0u8; 4096];
        for (offset, raw) in slots {
            page[*offset..*offset + 8].copy_from_slice(&raw.to_le_bytes());
        }
        page
    }

    fn slot11(page: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(page[offset..offset + 8].try_into().unwrap())
    }

    #[test]
    fn multi_page_overflow_chains_apply_and_verify() {
        let mut pages = vec![
            page_with11(&[
                (0, encode_rebase(0x1000, 1)),
                (8, encode_bind(0, 4, 0)),
                (64, encode_auth_rebase(0x200, PtrauthKey::Ia, 7, true, 0)),
            ]),
            page_with11(&[(16, encode_auth_bind(1, PtrauthKey::Da, 3, false, 0))]),
        ];
        let starts = vec![PageStart11::Multi(0), PageStart11::Offset(16)];
        let overflow = vec![vec![0u16, 64]];
        let addresses = vec![0x1_0000_0000u64, 0x1_0001_0000];
        let imports = vec![(0x5000u64, 0i64), (0x6000, 16)];
        let report = apply_auth_chains11(
            &mut pages,
            &starts,
            &overflow,
            &addresses,
            0x100,
            0x1_0000_0000,
            &imports,
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        assert_eq!(report.total, 4);
        assert_eq!(report.verified, 2);
        assert_eq!(slot11(&pages[0], 0), 0x1100);
        assert_eq!(slot11(&pages[0], 8), 0x5004);
        assert_eq!(
            authenticate8(slot11(&pages[0], 64), PtrauthKey::Ia, 7, true, addresses[0] + 64),
            Some(0x1_0000_0200 & PAC_VALUE_MASK8)
        );
        assert_eq!(
            authenticate8(slot11(&pages[1], 16), PtrauthKey::Da, 3, false, 0),
            Some(0x6010)
        );
    }

    #[test]
    fn planning_refusal_leaves_pages_untouched() {
        let mut pages = vec![
            page_with11(&[(0, encode_rebase(0x1000, 0))]),
            page_with11(&[(0, encode_bind(9, 0, 0))]),
        ];
        let original = pages.clone();
        let starts = vec![PageStart11::Offset(0), PageStart11::Offset(0)];
        let addresses = vec![0x10000u64, 0x20000];
        let error = apply_auth_chains11(
            &mut pages,
            &starts,
            &[],
            &addresses,
            0,
            0x10000,
            &[(0x5000, 0)],
            &PtrauthPolicy::permissive(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            AuthError11::BadOrdinal {
                page: 1,
                offset: 0,
                ordinal: 9,
            }
        );
        assert_eq!(pages, original);
    }

    #[test]
    fn cycle_and_key_refusal() {
        // Two overflow chains on one page: the
        // second walks into the first chain's slots.
        let pages = vec![page_with11(&[
            (0, encode_rebase(0x1000, 1)),
            (8, encode_rebase(0x2000, 0)),
        ])];
        let starts = vec![PageStart11::Multi(0)];
        let overflow = vec![vec![0u16, 0]];
        let addresses = vec![0x10000u64];
        let error = plan_auth_chains11(
            &pages,
            &starts,
            &overflow,
            &addresses,
            0,
            0x10000,
            &[],
            &PtrauthPolicy::permissive(),
        )
        .unwrap_err();
        assert_eq!(error, AuthError11::Cycle { page: 0, offset: 0 });

        let pages = vec![page_with11(&[(
            0,
            encode_auth_rebase(0x100, PtrauthKey::Da, 1, false, 0),
        )])];
        let starts = vec![PageStart11::Offset(0)];
        let error = plan_auth_chains11(
            &pages,
            &starts,
            &[],
            &addresses,
            0,
            0x10000,
            &[],
            &PtrauthPolicy::code_only(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            AuthError11::KeyRefused {
                page: 0,
                offset: 0,
                key: 2,
            }
        );
    }

    #[test]
    fn address_diversification_binds_slot_address() {
        let pages = vec![page_with11(&[(
            0,
            encode_auth_rebase(0x100, PtrauthKey::Ia, 5, true, 0),
        )])];
        let starts = vec![PageStart11::Offset(0)];
        let plan = plan_auth_chains11(
            &pages,
            &starts,
            &[],
            &[0x10000],
            0,
            0x10000,
            &[],
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        let mut applied = pages.clone();
        apply_auth_plan11(&mut applied, &plan);
        assert_eq!(verify_auth_plan11(&applied, &plan, &[0x10000]).unwrap(), 1);
        // The same bytes at a different page address
        // fail authentication.
        assert!(matches!(
            verify_auth_plan11(&applied, &plan, &[0x1_0000_0000]),
            Err(AuthError11::VerifyFailed { .. })
        ));
    }

    fn def11(image: &str, symbol: &str, address: u64, weak: bool, size: u64) -> WeakDef11 {
        WeakDef11 {
            image: image.to_string(),
            symbol: symbol.to_string(),
            address,
            weak,
            size,
        }
    }

    #[test]
    fn first_weak_wins_and_strong_beats_weak() {
        let report = coalesce_weak11(&[
            def11("a", "f", 100, true, 16),
            def11("b", "f", 200, true, 16),
            def11("a", "g", 300, true, 8),
            def11("b", "g", 400, false, 8),
        ]);
        assert_eq!(report.winners[0].address, 100);
        assert!(report.winners[0].winner_weak);
        assert_eq!(report.winners[1].address, 400);
        assert!(!report.winners[1].winner_weak);
        assert_eq!(report.winners[1].winner_image, "b");
    }

    #[test]
    fn duplicate_strong_and_size_mismatch_reported() {
        let report = coalesce_weak11(&[
            def11("a", "f", 100, false, 16),
            def11("b", "f", 200, false, 24),
            def11("c", "h", 300, true, 8),
        ]);
        assert_eq!(report.duplicate_strong, vec!["f".to_string()]);
        assert_eq!(report.size_mismatches, vec!["f".to_string()]);
        assert_eq!(report.winners[0].address, 100);
    }

    #[test]
    fn weak_binds_resolve_zero_and_unresolved() {
        let report = coalesce_weak11(&[def11("a", "f", 100, true, 16)]);
        let outcome = bind_weak11(
            &report,
            &[
                WeakBind11 {
                    image: "x".to_string(),
                    symbol: "f".to_string(),
                    weak: false,
                },
                WeakBind11 {
                    image: "x".to_string(),
                    symbol: "missing".to_string(),
                    weak: true,
                },
                WeakBind11 {
                    image: "y".to_string(),
                    symbol: "gone".to_string(),
                    weak: false,
                },
            ],
        );
        assert_eq!(outcome.bound.len(), 2);
        assert_eq!(outcome.weak_zeroes.len(), 1);
        assert_eq!(
            outcome.unresolved,
            vec![("y".to_string(), "gone".to_string())]
        );
    }

    fn dl_world11() -> Dlopen11 {
        let mut world = Dlopen11::new11();
        let image = |path: &str, deps: &[&str], symbols: &[(&str, u64)]| Image11 {
            path: path.to_string(),
            deps: deps.iter().map(|d| d.to_string()).collect(),
            symbols: symbols
                .iter()
                .map(|(name, address)| (name.to_string(), *address))
                .collect(),
            nodelete: false,
        };
        world.register_image11(image("libbase", &[], &[("base_fn", 100)]));
        world.register_image11(image("libmid", &["libbase"], &[("mid_fn", 200)]));
        world.register_image11(image(
            "libtop",
            &["libmid"],
            &[("top_fn", 300), ("base_fn", 999)],
        ));
        world.register_image11(image("libside", &["libbase"], &[("side_fn", 400)]));
        world
    }

    #[test]
    fn dlopen_loads_dependencies_first() {
        let mut world = dl_world11();
        let report = world.dlopen11("libtop", DlFlags11::default()).unwrap();
        assert_eq!(report.loaded, vec!["libbase", "libmid", "libtop"]);
        assert_eq!(report.initializers, report.loaded);
        assert_eq!(world.refcount11("libtop"), 1);
        assert_eq!(world.refcount11("libmid"), 1);
        assert_eq!(world.refcount11("libbase"), 1);
        assert_eq!(world.dlsym11(report.handle, "base_fn").unwrap(), 999);
        assert_eq!(world.dlsym11(report.handle, "mid_fn").unwrap(), 200);
    }

    #[test]
    fn dlclose_cascades_in_reverse_order() {
        let mut world = dl_world11();
        let top = world.dlopen11("libtop", DlFlags11::default()).unwrap();
        let side = world.dlopen11("libside", DlFlags11::default()).unwrap();
        assert_eq!(world.refcount11("libbase"), 2);
        let report = world.dlclose11(top.handle).unwrap();
        assert_eq!(report.unloaded, vec!["libtop", "libmid"]);
        assert!(world.is_loaded11("libbase"));
        let report = world.dlclose11(side.handle).unwrap();
        assert_eq!(report.unloaded, vec!["libside", "libbase"]);
        assert!(world.load_order11().is_empty());
        assert!(world.dlclose11(side.handle).is_err());
    }

    #[test]
    fn noload_global_scope_and_next() {
        let mut world = dl_world11();
        assert!(matches!(
            world.dlopen11(
                "libtop",
                DlFlags11 {
                    noload: true,
                    ..Default::default()
                }
            ),
            Err(DlError11::NotLoaded(_))
        ));
        let top = world.dlopen11("libtop", DlFlags11::default()).unwrap();
        assert!(world.dlsym_default11("mid_fn").is_err());
        let reopened = world
            .dlopen11(
                "libtop",
                DlFlags11 {
                    global: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(reopened.loaded.is_empty());
        assert_eq!(world.refcount11("libtop"), 2);
        assert_eq!(world.dlsym_default11("top_fn").unwrap(), 300);
        // libmid and libbase stay local: only the
        // promoted image joins the global scope.
        assert!(world.dlsym_default11("mid_fn").is_err());
        assert_eq!(world.dlsym_next11("libbase", "base_fn").unwrap(), 999);
        world.dlclose11(top.handle).unwrap();
        world.dlclose11(reopened.handle).unwrap();
    }

    #[test]
    fn nodelete_image_stays_loaded() {
        let mut world = dl_world11();
        let report = world
            .dlopen11(
                "libside",
                DlFlags11 {
                    nodelete: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let unloaded = world.dlclose11(report.handle).unwrap();
        // The nodelete image stays loaded and keeps
        // holding its dependency, so nothing unloads.
        assert!(unloaded.unloaded.is_empty());
        assert!(world.is_loaded11("libside"));
        assert!(world.is_loaded11("libbase"));
        assert_eq!(world.refcount11("libside"), 0);
        assert_eq!(world.refcount11("libbase"), 1);
    }

    #[test]
    fn dlopen_cycle_refused_atomically() {
        let mut world = Dlopen11::new11();
        let image = |path: &str, deps: &[&str]| Image11 {
            path: path.to_string(),
            deps: deps.iter().map(|d| d.to_string()).collect(),
            symbols: Vec::new(),
            nodelete: false,
        };
        world.register_image11(image("a", &["b"]));
        world.register_image11(image("b", &["a"]));
        assert!(matches!(
            world.dlopen11("a", DlFlags11::default()),
            Err(DlError11::Cycle(_))
        ));
        assert!(!world.is_loaded11("a"));
        assert!(matches!(
            world.dlopen11("nope", DlFlags11::default()),
            Err(DlError11::UnknownImage(_))
        ));
    }
}
