//! dyld3 launch closure parsing.
//!
//! Milestone 30. A launch closure is the pre-linked state dyld
//! writes for an app (a `.closure` file under
//! `~/Library/Caches/com.apple.dyld/`, or an entry in the shared
//! cache's program closures region): the list of images a launch
//! needs, their load addresses, their dependencies, the
//! initializer order, and the main entry point. The shared cache
//! header points at the program closures with
//! `progClosuresAddr`/`progClosuresSize` and a trie of executable
//! paths to closure offsets at `progClosuresTrieAddr`.
//!
//! Wire layout implemented here, per dyld's
//! `dyld3::closure::LaunchClosure`:
//!
//! ```text
//! header, 48 bytes:
//!   0  u64 size             total closure size in bytes
//!   8  u32 version          must equal kFormatVersion
//!   12 u32 flags
//!   16 u32 images_offset    offset to the image array
//!   20 u32 images_count
//!   24 u32 initializers_offset
//!   28 u32 initializers_count
//!   32 u32 top_image        index of the main executable
//!   36 u32 lib_system_num   index of libSystem, or u32::MAX
//!   40 u32 strings_offset   offset of the string pool
//!   44 u32 strings_size
//! image record, 24 bytes each:
//!   0  u32 path_offset      offset into the string pool
//!   4  u32 flags
//!   8  u64 load_address
//!   16 u32 dependents_offset  offset to a u32 index array
//!   20 u32 dependents_count
//! initializer record, 8 bytes each:
//!   0  u32 image_index
//!   4  u32 function_offset  runtime offset in the image
//! ```
//!
//! Closures are metadata only: the runtime reads the image list
//! and dependency order so it knows what a launch needs, but it
//! never jumps to a closure's entry point and never applies a
//! closure's fixups without going through the normal chained
//! fixup path. Fixtures here are built by this crate's builder
//! in the layout above; no real Apple closure file has been
//! parsed in this workspace.

use crate::{read_cstr, read_u32_at, read_u64_at, read_uleb128, DyldError};

/// `dyld3::closure::kFormatVersion` for launch closures.
pub const CLOSURE_FORMAT_VERSION: u32 = 1;
/// No libSystem image in the closure.
pub const NO_LIB_SYSTEM: u32 = u32::MAX;

const HEADER_SIZE: usize = 48;
const IMAGE_RECORD_SIZE: usize = 24;
const INITIALIZER_RECORD_SIZE: usize = 8;

/// One image in a launch closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureImage {
    /// Filesystem path of the image.
    pub path: String,
    /// Preferred load address (unslid).
    pub load_address: u64,
    /// Indices into the closure's image array this image
    /// depends on, in load order.
    pub dependents: Vec<u32>,
    /// Image flags from the record.
    pub flags: u32,
}

/// One initializer in a launch closure: a function in an image
/// that runs at launch, in array order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosureInitializer {
    pub image_index: u32,
    pub function_offset: u32,
}

/// A parsed dyld3 launch closure: metadata only, never executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchClosure {
    pub size: u64,
    pub version: u32,
    pub flags: u32,
    pub images: Vec<ClosureImage>,
    pub initializers: Vec<ClosureInitializer>,
    /// Index of the main executable in `images`.
    pub top_image: u32,
    /// Index of libSystem in `images`, or `NO_LIB_SYSTEM`.
    pub lib_system_num: u32,
}

impl LaunchClosure {
    /// The main executable image, if `top_image` is in range.
    pub fn main_executable(&self) -> Option<&ClosureImage> {
        self.images.get(self.top_image as usize)
    }

    /// The libSystem image, if present.
    pub fn lib_system(&self) -> Option<&ClosureImage> {
        if self.lib_system_num == NO_LIB_SYSTEM {
            None
        } else {
            self.images.get(self.lib_system_num as usize)
        }
    }

    /// Image indices in an order where every image comes after
    /// its dependents (dependencies first). The main executable
    /// is last. Errors on a dependency cycle or an out-of-range
    /// dependent index.
    pub fn load_order(&self) -> Result<Vec<u32>, DyldError> {
        let mut order = Vec::with_capacity(self.images.len());
        // 0 = unvisited, 1 = in progress, 2 = done.
        let mut state = vec![0u8; self.images.len()];
        fn visit(
            closure: &LaunchClosure,
            index: usize,
            state: &mut [u8],
            order: &mut Vec<u32>,
        ) -> Result<(), DyldError> {
            if state[index] == 2 {
                return Ok(());
            }
            if state[index] == 1 {
                return Err(DyldError::InvalidFixups {
                    field: "closure dependency cycle",
                    offset: index,
                });
            }
            state[index] = 1;
            for &dep in &closure.images[index].dependents {
                let dep = dep as usize;
                if dep >= closure.images.len() {
                    return Err(DyldError::InvalidFixups {
                        field: "closure dependent index out of range",
                        offset: dep,
                    });
                }
                visit(closure, dep, state, order)?;
            }
            state[index] = 2;
            order.push(index as u32);
            Ok(())
        }
        for i in 0..self.images.len() {
            visit(self, i, &mut state, &mut order)?;
        }
        Ok(order)
    }

    /// Initializers in launch order: the closure's initializer
    /// array order, which dyld already sorted dependency-first.
    pub fn initializers_in_order(&self) -> &[ClosureInitializer] {
        &self.initializers
    }
}

/// Parse a launch closure from its bytes. Every offset is
/// bounds-checked; the `size` field must match the buffer
/// length and `version` must be `CLOSURE_FORMAT_VERSION`.
pub fn parse_launch_closure(data: &[u8]) -> Result<LaunchClosure, DyldError> {
    if data.len() < HEADER_SIZE {
        return Err(DyldError::Truncated {
            field: "launch closure header",
            offset: data.len(),
        });
    }
    let size = read_u64_at(data, 0, "closure size")?;
    if size as usize != data.len() {
        return Err(DyldError::InvalidFixups {
            field: "closure size does not match buffer",
            offset: size as usize,
        });
    }
    let version = read_u32_at(data, 8, "closure version")?;
    if version != CLOSURE_FORMAT_VERSION {
        return Err(DyldError::InvalidFixups {
            field: "closure version mismatch",
            offset: version as usize,
        });
    }
    let flags = read_u32_at(data, 12, "closure flags")?;
    let images_offset = read_u32_at(data, 16, "closure images_offset")? as usize;
    let images_count = read_u32_at(data, 20, "closure images_count")? as usize;
    let initializers_offset =
        read_u32_at(data, 24, "closure initializers_offset")? as usize;
    let initializers_count =
        read_u32_at(data, 28, "closure initializers_count")? as usize;
    let top_image = read_u32_at(data, 32, "closure top_image")?;
    let lib_system_num = read_u32_at(data, 36, "closure lib_system_num")?;
    let strings_offset = read_u32_at(data, 40, "closure strings_offset")? as usize;
    let strings_size = read_u32_at(data, 44, "closure strings_size")? as usize;
    if images_count > 100_000 || initializers_count > 100_000 {
        return Err(DyldError::InvalidFixups {
            field: "closure count oversized",
            offset: images_count.max(initializers_count),
        });
    }
    let strings_end = strings_offset.checked_add(strings_size).ok_or(
        DyldError::InvalidFixups {
            field: "closure strings range overflow",
            offset: strings_offset,
        },
    )?;
    if strings_end > data.len() {
        return Err(DyldError::Truncated {
            field: "closure string pool",
            offset: strings_end,
        });
    }
    let mut images = Vec::with_capacity(images_count);
    for i in 0..images_count {
        let rec = images_offset
            .checked_add(i * IMAGE_RECORD_SIZE)
            .ok_or(DyldError::InvalidFixups {
                field: "closure image record overflow",
                offset: i,
            })?;
        if rec + IMAGE_RECORD_SIZE > data.len() {
            return Err(DyldError::Truncated {
                field: "closure image record",
                offset: rec,
            });
        }
        let path_offset = read_u32_at(data, rec, "closure image path_offset")? as usize;
        let img_flags = read_u32_at(data, rec + 4, "closure image flags")?;
        let load_address = read_u64_at(data, rec + 8, "closure image load_address")?;
        let dependents_offset =
            read_u32_at(data, rec + 16, "closure image dependents_offset")? as usize;
        let dependents_count =
            read_u32_at(data, rec + 20, "closure image dependents_count")? as usize;
        if dependents_count > 100_000 {
            return Err(DyldError::InvalidFixups {
                field: "closure dependents count oversized",
                offset: dependents_count,
            });
        }
        let path_start = strings_offset.checked_add(path_offset).ok_or(
            DyldError::InvalidFixups {
                field: "closure image path offset overflow",
                offset: path_offset,
            },
        )?;
        if path_start >= strings_end {
            return Err(DyldError::InvalidFixups {
                field: "closure image path out of range",
                offset: path_start,
            });
        }
        let (path, _) = read_cstr(data, path_start).map_err(|_| {
            DyldError::InvalidFixups {
                field: "closure image path not NUL-terminated",
                offset: path_start,
            }
        })?;
        let mut dependents = Vec::with_capacity(dependents_count);
        for d in 0..dependents_count {
            let off = dependents_offset.checked_add(d * 4).ok_or(
                DyldError::InvalidFixups {
                    field: "closure dependents offset overflow",
                    offset: d,
                },
            )?;
            dependents.push(read_u32_at(data, off, "closure dependent index")?);
        }
        images.push(ClosureImage {
            path,
            load_address,
            dependents,
            flags: img_flags,
        });
    }
    if top_image as usize >= images.len() && !images.is_empty() {
        return Err(DyldError::InvalidFixups {
            field: "closure top_image out of range",
            offset: top_image as usize,
        });
    }
    let mut initializers = Vec::with_capacity(initializers_count);
    for i in 0..initializers_count {
        let rec = initializers_offset
            .checked_add(i * INITIALIZER_RECORD_SIZE)
            .ok_or(DyldError::InvalidFixups {
                field: "closure initializer record overflow",
                offset: i,
            })?;
        if rec + INITIALIZER_RECORD_SIZE > data.len() {
            return Err(DyldError::Truncated {
                field: "closure initializer record",
                offset: rec,
            });
        }
        initializers.push(ClosureInitializer {
            image_index: read_u32_at(data, rec, "closure initializer image")?,
            function_offset: read_u32_at(data, rec + 4, "closure initializer offset")?,
        });
    }
    Ok(LaunchClosure {
        size,
        version,
        flags,
        images,
        initializers,
        top_image,
        lib_system_num,
    })
}

/// Look up an executable path in a program closures trie (the
/// trie at `progClosuresTrieAddr` in the shared cache header).
/// The terminal value is a ULEB128 closure offset into the
/// program closures region. Returns `None` when the path has no
/// closure. This is the same trie walk as the export trie, with
/// a plain offset as the terminal payload.
pub fn find_closure_offset(trie: &[u8], executable_path: &str) -> Result<Option<u64>, DyldError> {
    if trie.is_empty() {
        return Ok(None);
    }
    let mut node_offset = 0usize;
    let mut name = executable_path;
    let mut depth = 0usize;
    loop {
        depth += 1;
        if depth > 256 {
            return Err(DyldError::InvalidTrie {
                field: "closure trie depth exceeded",
                offset: node_offset,
            });
        }
        let mut pos = node_offset;
        let terminal_size = read_uleb128(trie, &mut pos)? as usize;
        let terminal_start = pos;
        let terminal_end = terminal_start.checked_add(terminal_size).ok_or(
            DyldError::InvalidTrie {
                field: "closure terminal size overflow",
                offset: node_offset,
            },
        )?;
        if terminal_end > trie.len() {
            return Err(DyldError::Truncated {
                field: "closure terminal",
                offset: terminal_end,
            });
        }
        let children_pos = terminal_end;
        if name.is_empty() {
            if terminal_size == 0 {
                return Ok(None);
            }
            let mut tpos = terminal_start;
            let offset = read_uleb128(trie, &mut tpos)?;
            return Ok(Some(offset));
        }
        let children_count = *trie.get(children_pos).ok_or(DyldError::Truncated {
            field: "closure trie children count",
            offset: children_pos,
        })? as usize;
        let mut child_pos = children_pos + 1;
        let mut next_node = None;
        for _ in 0..children_count {
            let (label, after_label) = read_cstr(trie, child_pos)?;
            let mut off_pos = after_label;
            let child_offset = read_uleb128(trie, &mut off_pos)? as usize;
            if child_offset >= trie.len() && child_offset != 0 {
                return Err(DyldError::InvalidTrie {
                    field: "closure child node offset out of range",
                    offset: child_offset,
                });
            }
            if name.starts_with(&label) {
                next_node = Some((child_offset, &name[label.len()..]));
                break;
            }
            child_pos = off_pos;
        }
        match next_node {
            Some((off, rest)) => {
                node_offset = off;
                name = rest;
            }
            None => return Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a closure in the wire layout above. `images` is
    /// (path, load_address, dependents). Returns the bytes.
    fn build_closure(
        images: &[(&str, u64, &[u32])],
        initializers: &[(u32, u32)],
        top_image: u32,
    ) -> Vec<u8> {
        let header_size = HEADER_SIZE;
        let images_offset = header_size;
        let images_size = images.len() * IMAGE_RECORD_SIZE;
        let initializers_offset = images_offset + images_size;
        let initializers_size = initializers.len() * INITIALIZER_RECORD_SIZE;
        // Dependents arrays follow the initializer array.
        let mut dependents_offset = initializers_offset + initializers_size;
        let mut dependents_bytes: Vec<u8> = Vec::new();
        let mut dep_offsets: Vec<u32> = Vec::new();
        for (_, _, deps) in images {
            dep_offsets.push(dependents_offset as u32);
            for d in *deps {
                dependents_bytes.extend_from_slice(&d.to_le_bytes());
            }
            dependents_offset += deps.len() * 4;
        }
        let strings_offset = dependents_offset;
        let mut strings: Vec<u8> = Vec::new();
        let mut path_offsets: Vec<u32> = Vec::new();
        for (path, _, _) in images {
            path_offsets.push(strings.len() as u32);
            strings.extend_from_slice(path.as_bytes());
            strings.push(0);
        }
        let total = strings_offset + strings.len();
        let mut data = Vec::with_capacity(total);
        data.extend_from_slice(&(total as u64).to_le_bytes());
        data.extend_from_slice(&CLOSURE_FORMAT_VERSION.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes()); // flags
        data.extend_from_slice(&(images_offset as u32).to_le_bytes());
        data.extend_from_slice(&(images.len() as u32).to_le_bytes());
        data.extend_from_slice(&(initializers_offset as u32).to_le_bytes());
        data.extend_from_slice(&(initializers.len() as u32).to_le_bytes());
        data.extend_from_slice(&top_image.to_le_bytes());
        data.extend_from_slice(&NO_LIB_SYSTEM.to_le_bytes());
        data.extend_from_slice(&(strings_offset as u32).to_le_bytes());
        data.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        debug_assert_eq!(data.len(), header_size);
        for (i, (_, addr, _)) in images.iter().enumerate() {
            data.extend_from_slice(&path_offsets[i].to_le_bytes());
            data.extend_from_slice(&0u32.to_le_bytes()); // flags
            data.extend_from_slice(&addr.to_le_bytes());
            data.extend_from_slice(&dep_offsets[i].to_le_bytes());
            data.extend_from_slice(&(images[i].2.len() as u32).to_le_bytes());
        }
        for (image_index, function_offset) in initializers {
            data.extend_from_slice(&image_index.to_le_bytes());
            data.extend_from_slice(&function_offset.to_le_bytes());
        }
        data.extend_from_slice(&dependents_bytes);
        data.extend_from_slice(&strings);
        debug_assert_eq!(data.len(), total);
        data
    }

    #[test]
    fn closure_parses_image_list_and_dependencies() {
        let bytes = build_closure(
            &[
                ("/Test.app/Test", 0x1000_0000, &[1, 2]),
                ("/usr/lib/libSystem.B.dylib", 0x1800_0000, &[]),
                ("/usr/lib/libobjc.A.dylib", 0x1900_0000, &[1]),
            ],
            &[(1, 0x100), (0, 0x200)],
            0,
        );
        let closure = parse_launch_closure(&bytes).unwrap();
        assert_eq!(closure.version, CLOSURE_FORMAT_VERSION);
        assert_eq!(closure.images.len(), 3);
        assert_eq!(closure.images[0].path, "/Test.app/Test");
        assert_eq!(closure.images[0].dependents, vec![1, 2]);
        assert_eq!(closure.images[2].dependents, vec![1]);
        assert_eq!(closure.main_executable().unwrap().path, "/Test.app/Test");
        assert_eq!(closure.lib_system(), None);
        assert_eq!(
            closure.initializers,
            vec![
                ClosureInitializer {
                    image_index: 1,
                    function_offset: 0x100
                },
                ClosureInitializer {
                    image_index: 0,
                    function_offset: 0x200
                },
            ]
        );
        // Dependencies first, main executable last.
        assert_eq!(closure.load_order().unwrap(), vec![1, 2, 0]);
    }

    #[test]
    fn closure_load_order_rejects_cycle() {
        let bytes = build_closure(
            &[
                ("/a", 0x1000, &[1]),
                ("/b", 0x2000, &[0]),
            ],
            &[],
            0,
        );
        let closure = parse_launch_closure(&bytes).unwrap();
        assert!(matches!(
            closure.load_order(),
            Err(DyldError::InvalidFixups { .. })
        ));
    }

    #[test]
    fn closure_rejects_version_mismatch() {
        let mut bytes = build_closure(&[("/a", 0x1000, &[])], &[], 0);
        bytes[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(
            parse_launch_closure(&bytes),
            Err(DyldError::InvalidFixups { .. })
        ));
    }

    #[test]
    fn closure_rejects_size_mismatch_and_truncation() {
        let bytes = build_closure(&[("/a", 0x1000, &[])], &[], 0);
        assert!(matches!(
            parse_launch_closure(&bytes[..20]),
            Err(DyldError::Truncated { .. })
        ));
        let mut wrong_size = bytes.clone();
        wrong_size[0..8].copy_from_slice(&9999u64.to_le_bytes());
        assert!(matches!(
            parse_launch_closure(&wrong_size),
            Err(DyldError::InvalidFixups { .. })
        ));
    }

    /// Build a one-entry trie: root node with one child edge
    /// labelled with the full path, terminal holding the offset.
    fn build_closure_trie(path: &str, offset: u64) -> Vec<u8> {
        // Root: terminal size 0, one child.
        // Child node: terminal size = uleb(offset) length, then
        // the offset, then 0 children.
        let mut off_uleb = Vec::new();
        let mut v = offset;
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            off_uleb.push(b);
            if v == 0 {
                break;
            }
        }
        let child_terminal = off_uleb.len() as u8;
        let child_len = 1 + child_terminal as usize + 1;
        let child_offset = 1 + 1 + path.len() + 1 + 1; // root header + edge label + uleb
        let mut data = Vec::new();
        data.push(0); // root terminal size
        data.push(1); // root children
        data.extend_from_slice(path.as_bytes());
        data.push(0);
        // uleb of child offset
        let mut off = child_offset;
        loop {
            let mut b = (off & 0x7f) as u8;
            off >>= 7;
            if off != 0 {
                b |= 0x80;
            }
            data.push(b);
            if off == 0 {
                break;
            }
        }
        debug_assert_eq!(data.len(), child_offset);
        data.push(child_terminal);
        data.extend_from_slice(&off_uleb);
        data.push(0); // child has no children
        debug_assert_eq!(data.len(), child_offset + child_len);
        data
    }

    #[test]
    fn closure_trie_lookup_finds_offset() {
        let trie = build_closure_trie("/Test.app/Test", 0x1234);
        assert_eq!(
            find_closure_offset(&trie, "/Test.app/Test").unwrap(),
            Some(0x1234)
        );
        assert_eq!(
            find_closure_offset(&trie, "/Test.app/Other").unwrap(),
            None
        );
        assert_eq!(find_closure_offset(&[], "/Test.app/Test").unwrap(), None);
    }
}
