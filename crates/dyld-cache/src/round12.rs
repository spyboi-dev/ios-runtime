//! Round 12: dyld cache image list ordering — address order
//! for lookup, dependency load waves, subcache grouping, and
//! image list validation.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheImage12 {
    pub path: String,
    pub load_address: u64,
    pub text_size: u64,
    pub uuid: u128,
    /// Install names of dependencies that live in the cache.
    pub dependencies: Vec<String>,
    /// Install names of dependencies outside the cache.
    pub external_dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageListError12 {
    DuplicatePath(String),
    DuplicateUuid(u128),
    OverlappingImages { first: String, second: String },
    MissingDependency { image: String, dependency: String },
    DependencyCycle { path: Vec<String> },
    EmptyImage(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageOrder12 {
    /// Paths sorted by load address, the order address
    /// lookup binary-searches.
    pub address_order: Vec<String>,
    /// Load waves: wave 0 has no in-cache dependencies,
    /// each later wave depends only on earlier waves.
    pub load_waves: Vec<Vec<String>>,
    /// Path -> index in `address_order`.
    pub address_index: HashMap<String, usize>,
}

/// Validate a cache image list and compute its orderings.
/// Paths and UUIDs must be unique, image text ranges must
/// not overlap, and every in-cache dependency must be
/// present. Address order sorts by load address for binary
/// search. Load waves group images by longest dependency
/// chain depth, so a wave can load once every earlier wave
/// has; ties inside a wave sort by path for determinism.
/// Dependency cycles are refused with the cycle named.
pub fn order_images12(images: &[CacheImage12]) -> Result<ImageOrder12, ImageListError12> {
    let mut paths = HashSet::new();
    let mut uuids = HashSet::new();
    for image in images {
        if image.text_size == 0 {
            return Err(ImageListError12::EmptyImage(image.path.clone()));
        }
        if !paths.insert(image.path.clone()) {
            return Err(ImageListError12::DuplicatePath(image.path.clone()));
        }
        if !uuids.insert(image.uuid) {
            return Err(ImageListError12::DuplicateUuid(image.uuid));
        }
    }
    let by_path: HashMap<&str, &CacheImage12> =
        images.iter().map(|i| (i.path.as_str(), i)).collect();
    for image in images {
        for dependency in &image.dependencies {
            if !by_path.contains_key(dependency.as_str()) {
                return Err(ImageListError12::MissingDependency {
                    image: image.path.clone(),
                    dependency: dependency.clone(),
                });
            }
        }
    }

    let mut sorted: Vec<&CacheImage12> = images.iter().collect();
    sorted.sort_by_key(|i| i.load_address);
    for pair in sorted.windows(2) {
        let first = pair[0];
        let second = pair[1];
        if first.load_address + first.text_size > second.load_address {
            return Err(ImageListError12::OverlappingImages {
                first: first.path.clone(),
                second: second.path.clone(),
            });
        }
    }
    let address_order: Vec<String> = sorted.iter().map(|i| i.path.clone()).collect();
    let address_index: HashMap<String, usize> = address_order
        .iter()
        .enumerate()
        .map(|(index, path)| (path.clone(), index))
        .collect();

    // Longest-chain depth per image, with cycle detection.
    fn depth12(
        path: &str,
        by_path: &HashMap<&str, &CacheImage12>,
        memo: &mut HashMap<String, usize>,
        stack: &mut Vec<String>,
    ) -> Result<usize, ImageListError12> {
        if let Some(depth) = memo.get(path) {
            return Ok(*depth);
        }
        if stack.iter().any(|p| p == path) {
            let start = stack.iter().position(|p| p == path).unwrap_or(0);
            let mut cycle = stack[start..].to_vec();
            cycle.push(path.to_string());
            return Err(ImageListError12::DependencyCycle { path: cycle });
        }
        stack.push(path.to_string());
        let image = by_path[path];
        let mut depth = 0usize;
        for dependency in &image.dependencies {
            depth = depth.max(depth12(dependency, by_path, memo, stack)? + 1);
        }
        stack.pop();
        memo.insert(path.to_string(), depth);
        Ok(depth)
    }

    let mut memo = HashMap::new();
    let mut waves: Vec<Vec<String>> = Vec::new();
    for image in images {
        let mut stack = Vec::new();
        let depth = depth12(&image.path, &by_path, &mut memo, &mut stack)?;
        while waves.len() <= depth {
            waves.push(Vec::new());
        }
        waves[depth].push(image.path.clone());
    }
    for wave in &mut waves {
        wave.sort();
    }

    Ok(ImageOrder12 {
        address_order,
        load_waves: waves,
        address_index,
    })
}

/// Binary-search the address-ordered image list for the
/// image containing `address` (before slide). Returns the
/// path and the offset into its text.
pub fn image_at12(
    images: &[CacheImage12],
    order: &ImageOrder12,
    address: u64,
) -> Option<(String, u64)> {
    let by_path: HashMap<&str, &CacheImage12> =
        images.iter().map(|i| (i.path.as_str(), i)).collect();
    let mut lo = 0usize;
    let mut hi = order.address_order.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        let image = by_path[order.address_order[mid].as_str()];
        if address < image.load_address {
            hi = mid;
        } else if address >= image.load_address + image.text_size {
            lo = mid + 1;
        } else {
            return Some((image.path.clone(), address - image.load_address));
        }
    }
    None
}

/// Group images by the subcache whose address range holds
/// them. Ranges are (base, size) pairs in subcache order;
/// an image belongs to the first range containing its load
/// address. Images in no range are reported separately.
pub fn group_by_subcache12(
    images: &[CacheImage12],
    subcache_ranges: &[(u64, u64)],
) -> (Vec<Vec<String>>, Vec<String>) {
    let mut groups: Vec<Vec<String>> = vec![Vec::new(); subcache_ranges.len()];
    let mut ungrouped = Vec::new();
    let mut sorted: Vec<&CacheImage12> = images.iter().collect();
    sorted.sort_by_key(|i| i.load_address);
    for image in sorted {
        let mut placed = false;
        for (index, (base, size)) in subcache_ranges.iter().enumerate() {
            if image.load_address >= *base && image.load_address < base + size {
                groups[index].push(image.path.clone());
                placed = true;
                break;
            }
        }
        if !placed {
            ungrouped.push(image.path.clone());
        }
    }
    (groups, ungrouped)
}

/// The transitive in-cache closure of a root image in load
/// order (dependencies first), with external dependencies
/// collected. Deterministic: dependencies are visited in
/// path order.
pub fn closure_order12(
    images: &[CacheImage12],
    root: &str,
) -> Result<(Vec<String>, Vec<String>), ImageListError12> {
    let by_path: HashMap<&str, &CacheImage12> =
        images.iter().map(|i| (i.path.as_str(), i)).collect();
    if !by_path.contains_key(root) {
        return Err(ImageListError12::MissingDependency {
            image: root.to_string(),
            dependency: root.to_string(),
        });
    }
    let mut order = Vec::new();
    let mut external: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = Vec::new();

    fn visit12(
        path: &str,
        by_path: &HashMap<&str, &CacheImage12>,
        visited: &mut HashSet<String>,
        stack: &mut Vec<String>,
        order: &mut Vec<String>,
        external: &mut Vec<String>,
    ) -> Result<(), ImageListError12> {
        if visited.contains(path) {
            return Ok(());
        }
        if stack.iter().any(|p| p == path) {
            let start = stack.iter().position(|p| p == path).unwrap_or(0);
            let mut cycle = stack[start..].to_vec();
            cycle.push(path.to_string());
            return Err(ImageListError12::DependencyCycle { path: cycle });
        }
        let image = by_path.get(path).ok_or_else(|| {
            ImageListError12::MissingDependency {
                image: stack.last().cloned().unwrap_or_default(),
                dependency: path.to_string(),
            }
        })?;
        stack.push(path.to_string());
        let mut dependencies = image.dependencies.clone();
        dependencies.sort();
        for dependency in &dependencies {
            visit12(dependency, by_path, visited, stack, order, external)?;
        }
        for ext in &image.external_dependencies {
            if !external.contains(ext) {
                external.push(ext.clone());
            }
        }
        stack.pop();
        visited.insert(path.to_string());
        order.push(path.to_string());
        Ok(())
    }

    visit12(root, &by_path, &mut visited, &mut stack, &mut order, &mut external)?;
    external.sort();
    Ok((order, external))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image12(path: &str, address: u64, deps: Vec<&str>) -> CacheImage12 {
        CacheImage12 {
            path: path.to_string(),
            load_address: address,
            text_size: 0x4000,
            uuid: address as u128,
            dependencies: deps.into_iter().map(|d| d.to_string()).collect(),
            external_dependencies: vec![],
        }
    }

    fn images12() -> Vec<CacheImage12> {
        vec![
            image12("/usr/lib/libSystem.B.dylib", 0x10000, vec![]),
            image12(
                "/System/Library/Frameworks/Foundation.framework/Foundation",
                0x20000,
                vec!["/usr/lib/libSystem.B.dylib"],
            ),
            image12(
                "/System/Library/Frameworks/UIKit.framework/UIKit",
                0x30000,
                vec![
                    "/usr/lib/libSystem.B.dylib",
                    "/System/Library/Frameworks/Foundation.framework/Foundation",
                ],
            ),
            image12("/usr/lib/libobjc.A.dylib", 0x18000, vec!["/usr/lib/libSystem.B.dylib"]),
        ]
    }

    #[test]
    fn address_order_sorts_by_load_address() {
        let order = order_images12(&images12()).unwrap();
        assert_eq!(
            order.address_order,
            vec![
                "/usr/lib/libSystem.B.dylib".to_string(),
                "/usr/lib/libobjc.A.dylib".to_string(),
                "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
                "/System/Library/Frameworks/UIKit.framework/UIKit".to_string(),
            ]
        );
        assert_eq!(order.address_index["/usr/lib/libobjc.A.dylib"], 1);
    }

    #[test]
    fn load_waves_group_by_dependency_depth() {
        let order = order_images12(&images12()).unwrap();
        assert_eq!(order.load_waves.len(), 3);
        assert_eq!(order.load_waves[0], vec!["/usr/lib/libSystem.B.dylib".to_string()]);
        assert_eq!(
            order.load_waves[1],
            vec![
                "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
                "/usr/lib/libobjc.A.dylib".to_string(),
            ]
        );
        assert_eq!(
            order.load_waves[2],
            vec!["/System/Library/Frameworks/UIKit.framework/UIKit".to_string()]
        );
    }

    #[test]
    fn image_at_binary_searches_ranges() {
        let images = images12();
        let order = order_images12(&images).unwrap();
        assert_eq!(
            image_at12(&images, &order, 0x18010),
            Some(("/usr/lib/libobjc.A.dylib".to_string(), 0x10))
        );
        assert_eq!(
            image_at12(&images, &order, 0x33fff),
            Some((
                "/System/Library/Frameworks/UIKit.framework/UIKit".to_string(),
                0x3fff
            ))
        );
        assert_eq!(image_at12(&images, &order, 0x34000), None);
        assert_eq!(image_at12(&images, &order, 0x0fff), None);
    }

    #[test]
    fn duplicate_and_overlap_refusals() {
        let mut images = images12();
        images.push(image12("/usr/lib/libobjc.A.dylib", 0x50000, vec![]));
        assert!(matches!(
            order_images12(&images),
            Err(ImageListError12::DuplicatePath(_))
        ));

        let mut images = images12();
        let mut dup_uuid = image12("/usr/lib/libdup.dylib", 0x50000, vec![]);
        dup_uuid.uuid = images[0].uuid;
        images.push(dup_uuid);
        assert!(matches!(
            order_images12(&images),
            Err(ImageListError12::DuplicateUuid(_))
        ));

        let mut images = images12();
        images.push(image12("/usr/lib/liboverlap.dylib", 0x11000, vec![]));
        assert!(matches!(
            order_images12(&images),
            Err(ImageListError12::OverlappingImages { .. })
        ));

        let mut images = images12();
        images[0].text_size = 0;
        assert!(matches!(
            order_images12(&images),
            Err(ImageListError12::EmptyImage(_))
        ));
    }

    #[test]
    fn missing_dependency_and_cycle_refusals() {
        let mut images = images12();
        images[1].dependencies.push("/usr/lib/libmissing.dylib".into());
        assert!(matches!(
            order_images12(&images),
            Err(ImageListError12::MissingDependency { .. })
        ));

        let cyclic = vec![
            image12("/a", 0x10000, vec!["/b"]),
            image12("/b", 0x20000, vec!["/a"]),
        ];
        match order_images12(&cyclic) {
            Err(ImageListError12::DependencyCycle { path }) => {
                assert_eq!(path.first(), path.last());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn subcache_grouping_by_address_range() {
        let images = images12();
        let (groups, ungrouped) =
            group_by_subcache12(&images, &[(0x10000, 0x10000), (0x20000, 0x20000)]);
        assert_eq!(groups[0].len(), 2);
        assert_eq!(groups[1].len(), 2);
        assert!(ungrouped.is_empty());
        let (groups, ungrouped) = group_by_subcache12(&images, &[(0x10000, 0x8000)]);
        assert_eq!(groups[0].len(), 1);
        assert_eq!(ungrouped.len(), 3);
    }

    #[test]
    fn closure_order_is_dependencies_first() {
        let mut images = images12();
        images[2].external_dependencies = vec!["/System/Library/Frameworks/QuartzCore.framework/QuartzCore".into()];
        let (order, external) = closure_order12(
            &images,
            "/System/Library/Frameworks/UIKit.framework/UIKit",
        )
        .unwrap();
        assert_eq!(
            order,
            vec![
                "/usr/lib/libSystem.B.dylib".to_string(),
                "/System/Library/Frameworks/Foundation.framework/Foundation".to_string(),
                "/System/Library/Frameworks/UIKit.framework/UIKit".to_string(),
            ]
        );
        assert_eq!(
            external,
            vec!["/System/Library/Frameworks/QuartzCore.framework/QuartzCore".to_string()]
        );
        assert!(closure_order12(&images, "/nope").is_err());
    }

    #[test]
    fn closure_detects_cycles() {
        let cyclic = vec![
            image12("/a", 0x10000, vec!["/b"]),
            image12("/b", 0x20000, vec!["/a"]),
        ];
        assert!(matches!(
            closure_order12(&cyclic, "/a"),
            Err(ImageListError12::DependencyCycle { .. })
        ));
    }
}
