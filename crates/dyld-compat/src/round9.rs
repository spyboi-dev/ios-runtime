//! Dyld round 9 (Milestone 98): two-level namespace
//! ordinal resolution, chained-fixup bind ordinal
//! validation, and initializer ordering with cycle
//! reporting.
//!
//! Two-level namespace binding resolves an import in
//! exactly the library its ordinal names: ordinal 0 is
//! the importing image itself, -1 the main executable,
//! -2 flat lookup across every image in load order, -3
//! weak lookup (flat, but a miss binds 0), and a positive
//! ordinal the dependent library at that position. A
//! two-level miss stays unresolved; only the flat
//! specials fall back to searching other images, which is
//! the behavioral difference the namespace exists for.
//!
//! Chained-fixup imports name their library by the same
//! ordinals, so the import table validates before any
//! bind runs: ordinals past the dependent-library count
//! and specials below -3 are refused, and a name imported
//! twice under different ordinals is reported because the
//! two entries would bind different definitions.
//!
//! Initializers run dependencies-first. Ordering is a
//! topological sort with load order breaking ties; when
//! the dependency graph has a cycle the sort refuses and
//! names one cycle path, since no order can run every
//! dependency before its dependents.

use std::collections::HashMap;

pub const ORDINAL_SELF9: i64 = 0;
pub const ORDINAL_MAIN_EXECUTABLE9: i64 = -1;
pub const ORDINAL_FLAT_LOOKUP9: i64 = -2;
pub const ORDINAL_WEAK_LOOKUP9: i64 = -3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image9 {
    pub name: String,
    pub exports: HashMap<String, u64>,
}

impl Image9 {
    pub fn new(name: &str, exports: &[(&str, u64)]) -> Self {
        Self {
            name: name.into(),
            exports: exports.iter().map(|(n, a)| (n.to_string(), *a)).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution9 {
    Bound { image: usize, address: u64 },
    /// A two-level or flat miss: the import does not bind.
    Unresolved,
    /// A weak-lookup miss: binds 0.
    WeakZero,
    /// The ordinal names no library and is no special.
    BadOrdinal,
}

/// Resolve `name` under `ordinal`. `images[0]` is the
/// main executable; positive ordinal `k` names
/// `images[k]` (dependent library `k`), and `importer`
/// is the index of the importing image for the self
/// ordinal.
pub fn resolve_two_level9(
    images: &[Image9],
    importer: usize,
    ordinal: i64,
    name: &str,
) -> Resolution9 {
    let lookup = |index: usize| -> Resolution9 {
        match images.get(index).and_then(|img| img.exports.get(name)) {
            Some(&address) => Resolution9::Bound {
                image: index,
                address,
            },
            None => Resolution9::Unresolved,
        }
    };
    match ordinal {
        ORDINAL_SELF9 => lookup(importer),
        ORDINAL_MAIN_EXECUTABLE9 => lookup(0),
        ORDINAL_FLAT_LOOKUP9 => {
            for index in 0..images.len() {
                let found = lookup(index);
                if found != Resolution9::Unresolved {
                    return found;
                }
            }
            Resolution9::Unresolved
        }
        ORDINAL_WEAK_LOOKUP9 => {
            for index in 0..images.len() {
                let found = lookup(index);
                if found != Resolution9::Unresolved {
                    return found;
                }
            }
            Resolution9::WeakZero
        }
        k if k > 0 => {
            let index = k as usize;
            if index >= images.len() {
                Resolution9::BadOrdinal
            } else {
                lookup(index)
            }
        }
        _ => Resolution9::BadOrdinal,
    }
}

// ---------------------------------------------------------------
// Chained-fixup import ordinal validation
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import9 {
    pub name: String,
    pub ordinal: i64,
    pub weak: bool,
    pub addend: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrdinalIssue9 {
    /// Positive ordinal past the dependent-library count.
    OutOfRange { import: usize, ordinal: i64 },
    /// Negative ordinal below the weakest special (-3).
    BadSpecial { import: usize, ordinal: i64 },
    /// The same name imported under two ordinals: the
    /// entries would bind different definitions.
    DuplicateName {
        name: String,
        first: usize,
        second: usize,
    },
}

/// Validate an import table against the dependent-library
/// count (positive ordinals run 1..=library_count).
pub fn validate_bind_ordinals9(imports: &[Import9], library_count: usize) -> Vec<OrdinalIssue9> {
    let mut issues = Vec::new();
    let mut seen: HashMap<&str, (usize, i64)> = HashMap::new();
    for (index, import) in imports.iter().enumerate() {
        if import.ordinal > library_count as i64 {
            issues.push(OrdinalIssue9::OutOfRange {
                import: index,
                ordinal: import.ordinal,
            });
        } else if import.ordinal < ORDINAL_WEAK_LOOKUP9 {
            issues.push(OrdinalIssue9::BadSpecial {
                import: index,
                ordinal: import.ordinal,
            });
        }
        match seen.get(import.name.as_str()) {
            Some(&(first, first_ordinal)) if first_ordinal != import.ordinal => {
                issues.push(OrdinalIssue9::DuplicateName {
                    name: import.name.clone(),
                    first,
                    second: index,
                });
            }
            Some(_) => {}
            None => {
                seen.insert(import.name.as_str(), (index, import.ordinal));
            }
        }
    }
    issues
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindPlan9 {
    /// (import index, image index, bound address); weak
    /// misses bind address 0 with image `usize::MAX`.
    pub binds: Vec<(usize, usize, u64)>,
    /// Strong imports that did not resolve.
    pub unresolved: Vec<usize>,
}

/// Resolve every import of one image into a bind plan.
/// Weak imports that miss (or use weak lookup) bind 0;
/// strong misses are collected, not bound.
pub fn plan_binds9(images: &[Image9], importer: usize, imports: &[Import9]) -> BindPlan9 {
    let mut binds = Vec::new();
    let mut unresolved = Vec::new();
    for (index, import) in imports.iter().enumerate() {
        match resolve_two_level9(images, importer, import.ordinal, &import.name) {
            Resolution9::Bound { image, address } => {
                binds.push((index, image, address.wrapping_add(import.addend as u64)));
            }
            Resolution9::WeakZero => binds.push((index, usize::MAX, 0)),
            Resolution9::Unresolved | Resolution9::BadOrdinal => {
                if import.weak {
                    binds.push((index, usize::MAX, 0));
                } else {
                    unresolved.push(index);
                }
            }
        }
    }
    BindPlan9 { binds, unresolved }
}

// ---------------------------------------------------------------
// Initializer ordering with cycles
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle9 {
    /// One dependency cycle, as image indices in
    /// dependency order (each entry depends on the next,
    /// the last on the first).
    pub path: Vec<usize>,
}

/// Order images so every dependency's initializers run
/// before its dependents'. `deps[i]` lists the images
/// image `i` depends on. Ties break by image index (load
/// order). A dependency cycle refuses with one cycle
/// path named.
pub fn initializer_order9(deps: &[Vec<usize>]) -> Result<Vec<usize>, Cycle9> {
    let n = deps.len();
    // Kahn's algorithm over dependency edges: an image is
    // ready when all its dependencies are emitted.
    let mut emitted = vec![false; n];
    let mut order = Vec::with_capacity(n);
    loop {
        let mut progressed = false;
        for i in 0..n {
            if emitted[i] {
                continue;
            }
            if deps[i].iter().all(|&d| d >= n || emitted[d]) {
                emitted[i] = true;
                order.push(i);
                progressed = true;
            }
        }
        if order.len() == n {
            return Ok(order);
        }
        if !progressed {
            return Err(Cycle9 {
                path: find_cycle9(deps, &emitted),
            });
        }
    }
}

/// Find one cycle among the unemitted images by walking
/// dependency edges until an image repeats.
fn find_cycle9(deps: &[Vec<usize>], emitted: &[bool]) -> Vec<usize> {
    let start = (0..deps.len())
        .find(|&i| !emitted[i])
        .expect("a cycle exists among unemitted images");
    let mut path: Vec<usize> = Vec::new();
    let mut current = start;
    loop {
        if let Some(pos) = path.iter().position(|&i| i == current) {
            return path[pos..].to_vec();
        }
        path.push(current);
        // Follow an unemitted dependency; one must exist,
        // or Kahn's algorithm would have emitted `current`.
        current = deps[current]
            .iter()
            .copied()
            .find(|&d| d < deps.len() && !emitted[d])
            .expect("unemitted image has an unemitted dependency");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn images() -> Vec<Image9> {
        vec![
            Image9::new("main", &[("main_sym", 0x1000), ("shared", 0x1004)]),
            Image9::new("libA", &[("a_sym", 0x2000), ("shared", 0x2004)]),
            Image9::new("libB", &[("b_sym", 0x3000), ("shared", 0x3004)]),
        ]
    }

    #[test]
    fn two_level_resolves_only_in_named_library() {
        let imgs = images();
        assert_eq!(
            resolve_two_level9(&imgs, 0, 1, "a_sym"),
            Resolution9::Bound {
                image: 1,
                address: 0x2000
            }
        );
        // "shared" exists in libB too, but ordinal 1 binds
        // libA's definition.
        assert_eq!(
            resolve_two_level9(&imgs, 0, 1, "shared"),
            Resolution9::Bound {
                image: 1,
                address: 0x2004
            }
        );
        // A two-level miss does not fall back to flat.
        assert_eq!(
            resolve_two_level9(&imgs, 0, 1, "b_sym"),
            Resolution9::Unresolved
        );
    }

    #[test]
    fn specials_self_main_flat_weak() {
        let imgs = images();
        assert_eq!(
            resolve_two_level9(&imgs, 2, ORDINAL_SELF9, "b_sym"),
            Resolution9::Bound {
                image: 2,
                address: 0x3000
            }
        );
        assert_eq!(
            resolve_two_level9(&imgs, 2, ORDINAL_MAIN_EXECUTABLE9, "shared"),
            Resolution9::Bound {
                image: 0,
                address: 0x1004
            }
        );
        // Flat lookup takes the first definition in load
        // order.
        assert_eq!(
            resolve_two_level9(&imgs, 2, ORDINAL_FLAT_LOOKUP9, "shared"),
            Resolution9::Bound {
                image: 0,
                address: 0x1004
            }
        );
        assert_eq!(
            resolve_two_level9(&imgs, 2, ORDINAL_FLAT_LOOKUP9, "nope"),
            Resolution9::Unresolved
        );
        assert_eq!(
            resolve_two_level9(&imgs, 2, ORDINAL_WEAK_LOOKUP9, "nope"),
            Resolution9::WeakZero
        );
    }

    #[test]
    fn bad_ordinals_refused() {
        let imgs = images();
        assert_eq!(
            resolve_two_level9(&imgs, 0, 3, "a_sym"),
            Resolution9::BadOrdinal
        );
        assert_eq!(
            resolve_two_level9(&imgs, 0, -4, "a_sym"),
            Resolution9::BadOrdinal
        );
    }

    fn import(name: &str, ordinal: i64, weak: bool) -> Import9 {
        Import9 {
            name: name.into(),
            ordinal,
            weak,
            addend: 0,
        }
    }

    #[test]
    fn ordinal_validation_reports_each_issue() {
        let imports = vec![
            import("a_sym", 1, false),
            import("b_sym", 5, false),   // out of range (2 libraries)
            import("c_sym", -9, false),  // bad special
            import("a_sym", 2, false),   // duplicate name, other ordinal
            import("a_sym", 1, false),   // duplicate name, same ordinal: fine
        ];
        let issues = validate_bind_ordinals9(&imports, 2);
        assert_eq!(issues.len(), 3);
        assert!(issues.contains(&OrdinalIssue9::OutOfRange {
            import: 1,
            ordinal: 5
        }));
        assert!(issues.contains(&OrdinalIssue9::BadSpecial {
            import: 2,
            ordinal: -9
        }));
        assert!(issues.contains(&OrdinalIssue9::DuplicateName {
            name: "a_sym".into(),
            first: 0,
            second: 3
        }));
    }

    #[test]
    fn bind_plan_applies_addends_and_weak_zero() {
        let imgs = images();
        let imports = vec![
            Import9 {
                name: "a_sym".into(),
                ordinal: 1,
                weak: false,
                addend: 8,
            },
            import("missing_weak", 2, true),
            import("missing_strong", 2, false),
            import("also_missing", ORDINAL_WEAK_LOOKUP9, false),
        ];
        let plan = plan_binds9(&imgs, 0, &imports);
        assert_eq!(plan.binds.len(), 3);
        assert_eq!(plan.binds[0], (0, 1, 0x2008));
        assert_eq!(plan.binds[1], (1, usize::MAX, 0));
        assert_eq!(plan.binds[2], (3, usize::MAX, 0));
        assert_eq!(plan.unresolved, vec![2]);
    }

    #[test]
    fn initializer_order_dependencies_first() {
        // main(0) -> A(1) -> C(3); main -> B(2) -> C.
        let deps = vec![vec![1, 2], vec![3], vec![3], vec![]];
        let order = initializer_order9(&deps).unwrap();
        assert_eq!(order, vec![3, 1, 2, 0]);
    }

    #[test]
    fn initializer_order_ties_break_by_load_order() {
        let deps = vec![vec![2], vec![], vec![]];
        assert_eq!(initializer_order9(&deps).unwrap(), vec![1, 2, 0]);
        assert_eq!(initializer_order9(&[]).unwrap(), Vec::<usize>::new());
    }

    #[test]
    fn initializer_cycle_named() {
        let deps = vec![vec![1], vec![2], vec![1]];
        let cycle = initializer_order9(&deps).unwrap_err();
        assert_eq!(cycle.path, vec![1, 2]);
        // A self-dependency is a one-image cycle.
        let deps = vec![vec![0]];
        assert_eq!(initializer_order9(&deps).unwrap_err().path, vec![0]);
    }

    #[test]
    fn initializer_cycle_after_acyclic_prefix() {
        // 3 is acyclic; 0->1->2->1 cycles.
        let deps = vec![vec![1], vec![2], vec![1], vec![]];
        let cycle = initializer_order9(&deps).unwrap_err();
        assert_eq!(cycle.path, vec![1, 2]);
    }
}
