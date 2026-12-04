//! Round 10: dyld cache patch table application.

use std::collections::{HashMap, HashSet};

/// Cache mapping protection bits.
pub const CACHE_PROT_READ_10: u32 = 1;
pub const CACHE_PROT_WRITE_10: u32 = 2;
pub const CACHE_PROT_EXEC_10: u32 = 4;

#[derive(Debug, Clone, Copy)]
pub struct CacheMapping10 {
    pub addr: u64,
    pub size: u64,
    pub prot: u32,
}

/// One patch: the word at cache offset `offset` currently holds
/// `expected` and must be replaced by the named export's address plus
/// the cache slide plus `addend`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchLocation10 {
    pub image: String,
    pub offset: u64,
    pub expected: u64,
    pub replacement_image: String,
    pub replacement_symbol: String,
    pub addend: i64,
}

#[derive(Debug, Clone, Default)]
pub struct PatchTable10 {
    /// (image, symbol) -> cache address of the export.
    pub exports: HashMap<(String, String), u64>,
    pub locations: Vec<PatchLocation10>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPatch10 {
    pub image: String,
    pub offset: u64,
    pub expected: u64,
    pub replacement: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchPlan10 {
    pub patches: Vec<PlannedPatch10>,
    pub duplicates_skipped: usize,
    pub by_image: Vec<(String, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchError10 {
    Unaligned { offset: u64 },
    NotWritable { offset: u64 },
    UnknownExport { image: String, symbol: String },
    ConflictingPatch { offset: u64 },
    AddressOverflow { offset: u64 },
    MissingWord { offset: u64 },
    ExpectedMismatch { offset: u64, expected: u64, found: u64 },
}

/// Validate a patch table against the cache mappings and produce an
/// application plan. Every location must be 8-byte aligned inside a
/// writable mapping, every replacement export must exist, and two
/// locations at the same offset must agree or the table is refused.
pub fn plan_patches10(
    table: &PatchTable10,
    mappings: &[CacheMapping10],
    slide: u64,
) -> Result<PatchPlan10, PatchError10> {
    let mut plan = PatchPlan10::default();
    let mut by_offset: HashMap<u64, PlannedPatch10> = HashMap::new();
    let mut per_image: HashMap<String, usize> = HashMap::new();
    for location in &table.locations {
        if location.offset % 8 != 0 {
            return Err(PatchError10::Unaligned {
                offset: location.offset,
            });
        }
        let writable = mappings.iter().any(|mapping| {
            mapping.prot & CACHE_PROT_WRITE_10 != 0
                && location.offset >= mapping.addr
                && location.offset + 8 <= mapping.addr + mapping.size
        });
        if !writable {
            return Err(PatchError10::NotWritable {
                offset: location.offset,
            });
        }
        let export_addr = table
            .exports
            .get(&(
                location.replacement_image.clone(),
                location.replacement_symbol.clone(),
            ))
            .copied()
            .ok_or_else(|| PatchError10::UnknownExport {
                image: location.replacement_image.clone(),
                symbol: location.replacement_symbol.clone(),
            })?;
        let replacement = (export_addr as i128 + slide as i128 + location.addend as i128)
            .try_into()
            .map_err(|_| PatchError10::AddressOverflow {
                offset: location.offset,
            })?;
        let planned = PlannedPatch10 {
            image: location.image.clone(),
            offset: location.offset,
            expected: location.expected,
            replacement,
        };
        match by_offset.get(&location.offset) {
            Some(existing) if existing.replacement == replacement
                && existing.expected == location.expected =>
            {
                plan.duplicates_skipped += 1;
            }
            Some(_) => {
                return Err(PatchError10::ConflictingPatch {
                    offset: location.offset,
                });
            }
            None => {
                by_offset.insert(location.offset, planned.clone());
                *per_image.entry(location.image.clone()).or_insert(0) += 1;
                plan.patches.push(planned);
            }
        }
    }
    plan.patches.sort_by_key(|patch| patch.offset);
    let mut by_image: Vec<(String, usize)> = per_image.into_iter().collect();
    by_image.sort();
    plan.by_image = by_image;
    Ok(plan)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PatchReport10 {
    pub patched: usize,
    pub already_patched: usize,
    pub total: usize,
}

/// Apply a plan to the cache word map. All locations are checked first:
/// a word already holding the replacement is counted as already patched
/// (re-application is idempotent), a word holding neither the expected
/// nor the replacement value refuses the whole plan with no writes.
pub fn apply_patches10(
    plan: &PatchPlan10,
    words: &mut HashMap<u64, u64>,
) -> Result<PatchReport10, PatchError10> {
    let mut report = PatchReport10 {
        total: plan.patches.len(),
        ..Default::default()
    };
    let mut writes: Vec<(u64, u64)> = Vec::new();
    for patch in &plan.patches {
        let found = words
            .get(&patch.offset)
            .copied()
            .ok_or(PatchError10::MissingWord {
                offset: patch.offset,
            })?;
        if found == patch.replacement {
            report.already_patched += 1;
        } else if found == patch.expected {
            writes.push((patch.offset, patch.replacement));
        } else {
            return Err(PatchError10::ExpectedMismatch {
                offset: patch.offset,
                expected: patch.expected,
                found,
            });
        }
    }
    for (offset, value) in writes {
        words.insert(offset, value);
        report.patched += 1;
    }
    Ok(report)
}

/// Offsets a plan touches, for callers that snapshot before applying.
pub fn patch_offsets10(plan: &PatchPlan10) -> HashSet<u64> {
    plan.patches.iter().map(|patch| patch.offset).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mappings10() -> Vec<CacheMapping10> {
        vec![
            CacheMapping10 {
                addr: 0,
                size: 0x1_0000,
                prot: CACHE_PROT_READ_10 | CACHE_PROT_EXEC_10,
            },
            CacheMapping10 {
                addr: 0x1_0000,
                size: 0x1_0000,
                prot: CACHE_PROT_READ_10 | CACHE_PROT_WRITE_10,
            },
        ]
    }

    fn table10() -> PatchTable10 {
        let mut table = PatchTable10::default();
        table.exports.insert(
            ("libSystem".to_string(), "malloc".to_string()),
            0x5000,
        );
        table.exports.insert(
            ("libSystem".to_string(), "free".to_string()),
            0x5100,
        );
        table.locations = vec![
            PatchLocation10 {
                image: "App".to_string(),
                offset: 0x1_0000,
                expected: 0x9000,
                replacement_image: "libSystem".to_string(),
                replacement_symbol: "malloc".to_string(),
                addend: 0,
            },
            PatchLocation10 {
                image: "App".to_string(),
                offset: 0x1_0008,
                expected: 0x9008,
                replacement_image: "libSystem".to_string(),
                replacement_symbol: "free".to_string(),
                addend: 16,
            },
        ];
        table
    }

    fn words10() -> HashMap<u64, u64> {
        HashMap::from([(0x1_0000, 0x9000), (0x1_0008, 0x9008)])
    }

    #[test]
    fn patch_plan_and_apply_with_slide_and_addend10() {
        let plan = plan_patches10(&table10(), &mappings10(), 0x2_0000).unwrap();
        assert_eq!(plan.patches.len(), 2);
        assert_eq!(plan.patches[0].replacement, 0x2_5000);
        assert_eq!(plan.patches[1].replacement, 0x2_5110);
        assert_eq!(plan.by_image, vec![("App".to_string(), 2)]);
        let mut words = words10();
        let report = apply_patches10(&plan, &mut words).unwrap();
        assert_eq!(report.patched, 2);
        assert_eq!(words[&0x1_0000], 0x2_5000);
        assert_eq!(words[&0x1_0008], 0x2_5110);
    }

    #[test]
    fn patch_reapply_is_idempotent10() {
        let plan = plan_patches10(&table10(), &mappings10(), 0).unwrap();
        let mut words = words10();
        apply_patches10(&plan, &mut words).unwrap();
        let report = apply_patches10(&plan, &mut words).unwrap();
        assert_eq!(report.patched, 0);
        assert_eq!(report.already_patched, 2);
    }

    #[test]
    fn patch_expected_mismatch_is_atomic10() {
        let plan = plan_patches10(&table10(), &mappings10(), 0).unwrap();
        let mut words = words10();
        words.insert(0x1_0008, 0x7777);
        let before = words.clone();
        assert_eq!(
            apply_patches10(&plan, &mut words),
            Err(PatchError10::ExpectedMismatch {
                offset: 0x1_0008,
                expected: 0x9008,
                found: 0x7777,
            })
        );
        assert_eq!(words, before);
    }

    #[test]
    fn patch_plan_refuses_readonly_and_unaligned10() {
        let mut table = table10();
        table.locations[0].offset = 0x8000;
        assert_eq!(
            plan_patches10(&table, &mappings10(), 0),
            Err(PatchError10::NotWritable { offset: 0x8000 })
        );
        table.locations[0].offset = 0x1_0004;
        assert_eq!(
            plan_patches10(&table, &mappings10(), 0),
            Err(PatchError10::Unaligned { offset: 0x1_0004 })
        );
    }

    #[test]
    fn patch_plan_refuses_unknown_export_and_conflicts10() {
        let mut table = table10();
        table.locations[0].replacement_symbol = "nope".to_string();
        assert_eq!(
            plan_patches10(&table, &mappings10(), 0),
            Err(PatchError10::UnknownExport {
                image: "libSystem".to_string(),
                symbol: "nope".to_string(),
            })
        );
        let mut table = table10();
        let mut conflicting = table.locations[0].clone();
        conflicting.replacement_symbol = "free".to_string();
        table.locations.push(conflicting);
        assert_eq!(
            plan_patches10(&table, &mappings10(), 0),
            Err(PatchError10::ConflictingPatch { offset: 0x1_0000 })
        );
    }

    #[test]
    fn patch_plan_dedupes_identical_locations10() {
        let mut table = table10();
        let duplicate = table.locations[0].clone();
        table.locations.push(duplicate);
        let plan = plan_patches10(&table, &mappings10(), 0).unwrap();
        assert_eq!(plan.patches.len(), 2);
        assert_eq!(plan.duplicates_skipped, 1);
        assert_eq!(patch_offsets10(&plan).len(), 2);
    }

    #[test]
    fn patch_missing_word_refused10() {
        let plan = plan_patches10(&table10(), &mappings10(), 0).unwrap();
        let mut words = HashMap::from([(0x1_0000, 0x9000)]);
        assert_eq!(
            apply_patches10(&plan, &mut words),
            Err(PatchError10::MissingWord { offset: 0x1_0008 })
        );
    }

    #[test]
    fn patch_negative_addend_overflow_refused10() {
        let mut table = table10();
        table.locations[0].addend = -0x6000;
        assert_eq!(
            plan_patches10(&table, &mappings10(), 0),
            Err(PatchError10::AddressOverflow { offset: 0x1_0000 })
        );
    }
}
