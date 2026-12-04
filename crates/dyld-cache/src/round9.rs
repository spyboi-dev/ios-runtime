//! Dyld cache round 9 (Milestone 106): closure
//! dependency sorting for cache launches.
//!
//! A closure is the transitive set of cache images
//! a root image needs. The sort emits them
//! dependencies-first so initializers can run in
//! order, groups them into parallel load waves by
//! longest-chain depth (every image in a wave
//! depends only on earlier waves), reports missing
//! dependencies without refusing the closure, and
//! names the exact cycle when the dependency
//! graph loops.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheDep9 {
    pub install_name: String,
    pub deps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closure9 {
    /// Dependencies-first load order; the root is
    /// last.
    pub order: Vec<String>,
    /// Parallel load waves by depth: wave 0 holds
    /// images with no in-closure dependencies.
    pub levels: Vec<Vec<String>>,
    /// Dependencies named by closure images but
    /// absent from the cache, sorted.
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosureError9 {
    UnknownRoot(String),
    Duplicate(String),
    Cycle(Vec<String>),
}

impl Closure9 {
    pub fn contains9(&self, install_name: &str) -> bool {
        self.order.iter().any(|name| name == install_name)
    }

    pub fn len9(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty9(&self) -> bool {
        self.order.is_empty()
    }
}

/// Compute the closure for `root`: dependencies
/// first, waves by longest-chain depth, missing
/// dependencies collected rather than fatal.
pub fn closure_order9(images: &[CacheDep9], root: &str) -> Result<Closure9, ClosureError9> {
    let mut by_name: HashMap<&str, &CacheDep9> = HashMap::new();
    for image in images {
        if by_name.insert(image.install_name.as_str(), image).is_some() {
            return Err(ClosureError9::Duplicate(image.install_name.clone()));
        }
    }
    if !by_name.contains_key(root) {
        return Err(ClosureError9::UnknownRoot(root.to_string()));
    }
    let mut order = Vec::new();
    let mut missing: HashSet<String> = HashSet::new();
    let mut state: HashMap<String, u8> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    fn visit(
        by_name: &HashMap<&str, &CacheDep9>,
        name: &str,
        state: &mut HashMap<String, u8>,
        stack: &mut Vec<String>,
        order: &mut Vec<String>,
        missing: &mut HashSet<String>,
    ) -> Result<(), ClosureError9> {
        match state.get(name).copied().unwrap_or(0) {
            2 => return Ok(()),
            1 => {
                let index = stack.iter().position(|n| n == name).unwrap();
                let mut cycle = stack[index..].to_vec();
                cycle.push(name.to_string());
                return Err(ClosureError9::Cycle(cycle));
            }
            _ => {}
        }
        let image = by_name[name];
        state.insert(name.to_string(), 1);
        stack.push(name.to_string());
        for dep in &image.deps {
            if by_name.contains_key(dep.as_str()) {
                visit(by_name, dep, state, stack, order, missing)?;
            } else {
                missing.insert(dep.clone());
            }
        }
        stack.pop();
        state.insert(name.to_string(), 2);
        order.push(name.to_string());
        Ok(())
    }
    visit(
        &by_name,
        root,
        &mut state,
        &mut stack,
        &mut order,
        &mut missing,
    )?;

    // Depth = longest chain of in-closure deps.
    let in_closure: HashSet<&str> = order.iter().map(|n| n.as_str()).collect();
    let mut depth: HashMap<String, usize> = HashMap::new();
    for name in &order {
        let mut level = 0;
        for dep in &by_name[name.as_str()].deps {
            if in_closure.contains(dep.as_str()) {
                level = level.max(depth[dep] + 1);
            }
        }
        depth.insert(name.clone(), level);
    }
    let max_level = depth.values().copied().max().unwrap_or(0);
    let mut levels: Vec<Vec<String>> = vec![Vec::new(); max_level + 1];
    for name in &order {
        levels[depth[name]].push(name.clone());
    }
    for level in &mut levels {
        level.sort();
    }
    let mut missing: Vec<String> = missing.into_iter().collect();
    missing.sort();
    Ok(Closure9 {
        order,
        levels,
        missing,
    })
}

/// Images in `a` that `b` does not need, in `a`'s
/// load order: what a launch of `b` saves over
/// `a`.
pub fn closure_diff9(a: &Closure9, b: &Closure9) -> Vec<String> {
    let b_set: HashSet<&str> = b.order.iter().map(|n| n.as_str()).collect();
    a.order
        .iter()
        .filter(|name| !b_set.contains(name.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image9(name: &str, deps: &[&str]) -> CacheDep9 {
        CacheDep9 {
            install_name: name.to_string(),
            deps: deps.iter().map(|d| d.to_string()).collect(),
        }
    }

    fn cache9() -> Vec<CacheDep9> {
        vec![
            image9("libSystem", &[]),
            image9("libobjc", &["libSystem"]),
            image9("Foundation", &["libobjc", "libSystem"]),
            image9("UIKit", &["Foundation", "libobjc"]),
            image9("App", &["UIKit", "Foundation"]),
            image9("SideLib", &["libSystem"]),
        ]
    }

    #[test]
    fn closure_orders_dependencies_first() {
        let closure = closure_order9(&cache9(), "App").unwrap();
        assert_eq!(
            closure.order,
            vec!["libSystem", "libobjc", "Foundation", "UIKit", "App"]
        );
        assert!(closure.missing.is_empty());
        assert!(!closure.contains9("SideLib"));
        assert_eq!(closure.len9(), 5);
    }

    #[test]
    fn levels_group_parallel_waves() {
        let closure = closure_order9(&cache9(), "App").unwrap();
        assert_eq!(
            closure.levels,
            vec![
                vec!["libSystem"],
                vec!["libobjc"],
                vec!["Foundation"],
                vec!["UIKit"],
                vec!["App"],
            ]
        );
        let images = vec![
            image9("a", &[]),
            image9("b", &[]),
            image9("c", &["a", "b"]),
            image9("root", &["c", "a"]),
        ];
        let closure = closure_order9(&images, "root").unwrap();
        assert_eq!(closure.levels[0], vec!["a", "b"]);
        assert_eq!(closure.levels[1], vec!["c"]);
        assert_eq!(closure.levels[2], vec!["root"]);
    }

    #[test]
    fn missing_dependencies_collected_not_fatal() {
        let images = vec![
            image9("root", &["present", "absent"]),
            image9("present", &["also-absent"]),
        ];
        let closure = closure_order9(&images, "root").unwrap();
        assert_eq!(closure.order, vec!["present", "root"]);
        assert_eq!(closure.missing, vec!["absent", "also-absent"]);
        assert_eq!(closure.levels, vec![vec!["present"], vec!["root"]]);
    }

    #[test]
    fn cycle_names_the_loop() {
        let images = vec![image9("a", &["b"]), image9("b", &["c"]), image9("c", &["a"])];
        let error = closure_order9(&images, "a").unwrap_err();
        assert_eq!(
            error,
            ClosureError9::Cycle(vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "a".to_string(),
            ])
        );
    }

    #[test]
    fn unknown_root_and_duplicate_refused() {
        assert_eq!(
            closure_order9(&cache9(), "Nope").unwrap_err(),
            ClosureError9::UnknownRoot("Nope".to_string())
        );
        let images = vec![image9("a", &[]), image9("a", &[])];
        assert_eq!(
            closure_order9(&images, "a").unwrap_err(),
            ClosureError9::Duplicate("a".to_string())
        );
    }

    #[test]
    fn diff_names_what_the_other_launch_saves() {
        let app = closure_order9(&cache9(), "App").unwrap();
        let side = closure_order9(&cache9(), "SideLib").unwrap();
        assert_eq!(
            closure_diff9(&app, &side),
            vec!["libobjc", "Foundation", "UIKit", "App"]
        );
        assert_eq!(closure_diff9(&side, &app), vec!["SideLib"]);
        assert!(closure_diff9(&app, &app).is_empty());
    }

    #[test]
    fn diamond_dependency_loads_once() {
        let images = vec![
            image9("base", &[]),
            image9("left", &["base"]),
            image9("right", &["base"]),
            image9("root", &["left", "right"]),
        ];
        let closure = closure_order9(&images, "root").unwrap();
        assert_eq!(closure.order, vec!["base", "left", "right", "root"]);
        assert_eq!(
            closure.order.iter().filter(|n| *n == "base").count(),
            1
        );
    }
}
