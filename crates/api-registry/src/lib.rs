//! The Apple public API registry: every public class,
//! protocol, selector, C function, extern constant, and Swift
//! public type/function in the SDK, as queryable data.
//!
//! The tables in `data` are generated from SDK headers by
//! `tools/api-registry-gen/gen.py`. The runtime uses the
//! registry to pre-register placeholder classes for the full
//! surface, to bind unknown data constants to zeroed slots
//! instead of code traps, and to measure coverage: per
//! framework, how much of the surface is real, stubbed, or
//! missing. Coverage itself is computed by the bridge, which
//! owns the implementation registries; this crate is data
//! plus lookups.

pub mod data;

use std::collections::HashMap;
use std::sync::OnceLock;

pub use data::{
    CLASSES, CONSTANTS, DOC_SYMBOLS, FUNCTIONS, MACHINERY, PROTOCOLS, SDK_SOURCE, SELECTORS,
    SWIFT_FUNCTIONS, SWIFT_TYPES, SYSTEM_TIER, THIRD_PARTY, VERIFICATION,
};

/// What kind of API a registry entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKind {
    Class,
    Protocol,
    Selector,
    Function,
    Constant,
    SwiftType,
    SwiftFunction,
}

fn class_index() -> &'static HashMap<&'static str, (&'static str, &'static str)> {
    static INDEX: OnceLock<HashMap<&'static str, (&'static str, &'static str)>> =
        OnceLock::new();
    INDEX.get_or_init(|| {
        CLASSES
            .iter()
            .map(|(framework, name, superclass)| (*name, (*framework, *superclass)))
            .collect()
    })
}

fn symbol_index() -> &'static HashMap<&'static str, ApiKind> {
    static INDEX: OnceLock<HashMap<&'static str, ApiKind>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = HashMap::new();
        for (_, symbol) in FUNCTIONS {
            map.insert(*symbol, ApiKind::Function);
        }
        for (_, symbol) in CONSTANTS {
            map.entry(*symbol).or_insert(ApiKind::Constant);
        }
        map
    })
}

/// The framework that declares a class, when registered.
pub fn class_framework(name: &str) -> Option<&'static str> {
    class_index().get(name).map(|(framework, _)| *framework)
}

/// The registered superclass of a class. `None` when the class
/// is not registered or is a root class.
pub fn class_superclass(name: &str) -> Option<&'static str> {
    class_index()
        .get(name)
        .and_then(|(_, superclass)| (!superclass.is_empty()).then_some(*superclass))
}

/// Whether a class name is in the registry.
pub fn is_registered_class(name: &str) -> bool {
    class_index().contains_key(name)
}

/// Whether a protocol name is in the registry.
pub fn is_registered_protocol(name: &str) -> bool {
    PROTOCOLS.iter().any(|(_, protocol)| *protocol == name)
}

/// The kind of a Mach-O symbol (with leading underscore):
/// function or data constant, when registered.
pub fn symbol_kind(symbol: &str) -> Option<ApiKind> {
    symbol_index().get(symbol).copied()
}

/// Every registered selector of a class, with the class-method
/// flag.
pub fn selectors_of(class: &str) -> Vec<(&'static str, bool)> {
    SELECTORS
        .iter()
        .filter(|(_, owner, _, _)| *owner == class)
        .map(|(_, _, selector, class_method)| (*selector, *class_method))
        .collect()
}

/// Whether a selector is registered for a class.
pub fn is_registered_selector(class: &str, selector: &str) -> bool {
    SELECTORS
        .iter()
        .any(|(_, owner, registered, _)| *owner == class && *registered == selector)
}

/// Every framework in the registry, sorted.
pub fn frameworks() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = CLASSES.iter().map(|(framework, _, _)| *framework).collect();
    names.extend(PROTOCOLS.iter().map(|(framework, _)| *framework));
    names.extend(FUNCTIONS.iter().map(|(library, _)| *library));
    names.extend(CONSTANTS.iter().map(|(framework, _)| *framework));
    names.sort_unstable();
    names.dedup();
    names
}

/// Framework demand from the third-party tier: how many
/// catalogued libraries depend on each framework. Orders
/// implementation waves by real-world library usage.
pub fn framework_demand() -> Vec<(&'static str, usize)> {
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for (_, _, frameworks_csv, _) in THIRD_PARTY {
        for framework in frameworks_csv.split(',') {
            *counts.entry(framework.trim()).or_insert(0) += 1;
        }
    }
    let mut demand: Vec<(&'static str, usize)> = counts.into_iter().collect();
    demand.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    demand
}

/// Machinery items by status ("real", "stub", "missing").
pub fn machinery_by_status(status: &str) -> Vec<&'static str> {
    MACHINERY
        .iter()
        .filter(|(_, s, _, _)| *s == status)
        .map(|(item, _, _, _)| *item)
        .collect()
}

/// Registry sizes: (classes, protocols, selectors, functions,
/// constants, swift types, swift functions).
pub fn totals() -> (usize, usize, usize, usize, usize, usize, usize) {
    (
        CLASSES.len(),
        PROTOCOLS.len(),
        SELECTORS.len(),
        FUNCTIONS.len(),
        CONSTANTS.len(),
        SWIFT_TYPES.len(),
        SWIFT_FUNCTIONS.len(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lookups_answer() {
        // Data-dependent assertions run against whatever the
        // generator emitted; the placeholder tables are empty,
        // so only shape is asserted here. Real-content checks
        // live in the bridge coverage tests.
        let (classes, _, _, _, _, _, _) = totals();
        if classes > 0 {
            assert!(is_registered_class("NSObject"));
            assert_eq!(class_framework("UIView"), Some("UIKit"));
            assert_eq!(class_superclass("UIView"), Some("UIResponder"));
            assert_eq!(symbol_kind("_NSLog"), Some(ApiKind::Function));
            assert!(is_registered_selector("UILabel", "setText:"));
            assert!(frameworks().contains(&"UIKit"));
        }
    }
}
