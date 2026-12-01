//! Dyld round 2.
//!
//! Milestone 57. Second pass over the loader surface: an
//! export-trie builder that round-trips through the existing
//! `lookup_export`, a fixup-chain page builder over the
//! existing arm64e encoders, a launch-closure builder that
//! round-trips through `parse_launch_closure`, an interposition
//! registry, a lazy-binding table, a weak-import table, an
//! `@rpath` expander, a re-export resolver, and an initializer
//! ordering. Builders emit the real wire formats; nothing here
//! copies an Apple cache or closure.

use crate::arm64e::{decode_arm64e, encode_bind, encode_rebase, Arm64eFixup};
use crate::closure::{
    parse_launch_closure, ClosureImage, ClosureInitializer, LaunchClosure,
    CLOSURE_FORMAT_VERSION, NO_LIB_SYSTEM,
};
use crate::{lookup_export, DyldError};
use std::collections::{HashMap, HashSet};

fn write_uleb128(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

// ------------------------------------------------------------ Export trie builder

/// Build a dyld export trie: a real prefix trie, one node per
/// character, so a symbol that is a prefix of another (for
/// example `_answer1` and `_answer10`) still resolves: the
/// shorter symbol's node carries its terminal and a child for
/// the next character. `build` output round-trips through
/// `lookup_export` and `walk_exports`.
#[derive(Debug, Default)]
pub struct ExportTrieBuilder {
    symbols: Vec<(String, u64, u64)>,
}

#[derive(Debug, Clone)]
struct TrieNode {
    terminal: Option<(u64, u64)>,
    children: Vec<(u8, usize)>,
}

impl ExportTrieBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a symbol. Returns false when the name is already
    /// present.
    pub fn add(&mut self, name: &str, flags: u64, address: u64) -> bool {
        if self.symbols.iter().any(|(n, _, _)| n == name) {
            return false;
        }
        self.symbols.push((name.to_string(), flags, address));
        true
    }

    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    /// Serialize the trie. Node layout: terminal size (uleb),
    /// terminal bytes (uleb flags, uleb address), child count
    /// (one byte), then per child a one-byte label, NUL, and
    /// the child node's offset (uleb).
    pub fn build(&self) -> Vec<u8> {
        // Build the prefix tree.
        let mut nodes: Vec<TrieNode> = vec![TrieNode {
            terminal: None,
            children: Vec::new(),
        }];
        for (name, flags, address) in &self.symbols {
            let mut current = 0usize;
            for &byte in name.as_bytes() {
                let next = match nodes[current]
                    .children
                    .iter()
                    .find(|(b, _)| *b == byte)
                {
                    Some((_, index)) => *index,
                    None => {
                        let index = nodes.len();
                        nodes.push(TrieNode {
                            terminal: None,
                            children: Vec::new(),
                        });
                        nodes[current].children.push((byte, index));
                        index
                    }
                };
                current = next;
            }
            nodes[current].terminal = Some((*flags, *address));
        }
        // Offsets are variable-length ulebs, so converge with a
        // fixed-point pass.
        let uleb_len = |mut v: u64| -> usize {
            let mut n = 1;
            while v >= 0x80 {
                v >>= 7;
                n += 1;
            }
            n
        };
        let terminal_bytes = |node: &TrieNode| -> Vec<u8> {
            let mut term = Vec::new();
            if let Some((flags, address)) = node.terminal {
                write_uleb128(&mut term, flags);
                write_uleb128(&mut term, address);
            }
            term
        };
        let node_size = |node: &TrieNode, offsets: &[usize]| -> usize {
            let term = terminal_bytes(node);
            let mut size = uleb_len(term.len() as u64) + term.len() + 1;
            for (_, child) in &node.children {
                size += 1 + 1 + uleb_len(offsets[*child] as u64);
            }
            size
        };
        let mut offsets = vec![0usize; nodes.len()];
        for _ in 0..5 {
            let mut pos = 0usize;
            for (i, node) in nodes.iter().enumerate() {
                offsets[i] = pos;
                pos += node_size(node, &offsets);
            }
        }
        // Emit the nodes in order.
        let mut out = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            debug_assert_eq!(out.len(), offsets[i]);
            let term = terminal_bytes(node);
            write_uleb128(&mut out, term.len() as u64);
            out.extend_from_slice(&term);
            out.push(node.children.len() as u8);
            for (byte, child) in &node.children {
                out.push(*byte);
                out.push(0);
                write_uleb128(&mut out, offsets[*child] as u64);
            }
        }
        out
    }

    /// Look a symbol up in a trie built by this builder.
    pub fn lookup(trie: &[u8], symbol: &str) -> Result<Option<u64>, DyldError> {
        Ok(lookup_export(trie, symbol)?.map(|s| s.address))
    }
}

// ------------------------------------------------------------ Fixup chain builder

/// Build one page of `DYLD_CHAINED_PTR_ARM64E` fixups from
/// the existing encoders, and decode it back.
#[derive(Debug, Default)]
pub struct FixupChainBuilder {
    entries: Vec<u64>,
}

impl FixupChainBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a rebase fixup. `next` is the stride in 4-byte
    /// units to the next fixup in the page, or 0 for the last.
    pub fn add_rebase(&mut self, target: u64, next: u64) {
        self.entries.push(encode_rebase(target, next));
    }

    /// Append a bind fixup.
    pub fn add_bind(&mut self, ordinal: u16, addend: i64, next: u64) {
        self.entries.push(encode_bind(ordinal, addend, next));
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// The raw page: one `u64` per fixup.
    pub fn build_page(&self) -> Vec<u64> {
        self.entries.clone()
    }

    /// Decode every entry in a page built by this builder.
    pub fn decode_page(page: &[u64]) -> Vec<Arm64eFixup> {
        page.iter().map(|raw| decode_arm64e(*raw)).collect()
    }
}

// ------------------------------------------------------------ Closure builder

/// Build a dyld3 launch closure in the wire layout
/// `parse_launch_closure` reads, so a built closure parses
/// back to the same images and initializers.
#[derive(Debug, Default)]
pub struct ClosureBuilder {
    images: Vec<ClosureImage>,
    initializers: Vec<ClosureInitializer>,
    top_image: u32,
    lib_system_num: u32,
}

impl ClosureBuilder {
    pub fn new() -> Self {
        Self {
            lib_system_num: NO_LIB_SYSTEM,
            ..Default::default()
        }
    }

    /// Add an image. Returns its index.
    pub fn add_image(&mut self, path: &str, load_address: u64, dependents: &[u32]) -> u32 {
        let index = self.images.len() as u32;
        self.images.push(ClosureImage {
            path: path.to_string(),
            load_address,
            dependents: dependents.to_vec(),
            flags: 0,
        });
        index
    }

    pub fn add_initializer(&mut self, image_index: u32, function_offset: u32) {
        self.initializers.push(ClosureInitializer {
            image_index,
            function_offset,
        });
    }

    pub fn set_top_image(&mut self, index: u32) {
        self.top_image = index;
    }

    pub fn set_lib_system(&mut self, index: u32) {
        self.lib_system_num = index;
    }

    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// Serialize the closure.
    pub fn build(&self) -> Vec<u8> {
        // String pool: every path, NUL-terminated, in order.
        let mut strings = Vec::new();
        let mut path_offsets = Vec::new();
        for image in &self.images {
            path_offsets.push(strings.len() as u32);
            strings.extend_from_slice(image.path.as_bytes());
            strings.push(0);
        }
        let images_offset = 48u32;
        let images_size = (self.images.len() * 24) as u32;
        let initializers_offset = images_offset + images_size;
        let initializers_size = (self.initializers.len() * 8) as u32;
        // Dependents arrays follow the initializer records.
        let dependents_base = initializers_offset + initializers_size;
        let mut dependents_offsets = Vec::new();
        let mut dependents_bytes = Vec::new();
        for image in &self.images {
            dependents_offsets.push(dependents_base + dependents_bytes.len() as u32);
            for dep in &image.dependents {
                dependents_bytes.extend_from_slice(&dep.to_le_bytes());
            }
        }
        let strings_offset = dependents_base + dependents_bytes.len() as u32;
        let total = strings_offset + strings.len() as u32;

        let mut out = Vec::with_capacity(total as usize);
        write_u64(&mut out, total as u64);
        write_u32(&mut out, CLOSURE_FORMAT_VERSION);
        write_u32(&mut out, 0);
        write_u32(&mut out, images_offset);
        write_u32(&mut out, self.images.len() as u32);
        write_u32(&mut out, initializers_offset);
        write_u32(&mut out, self.initializers.len() as u32);
        write_u32(&mut out, self.top_image);
        write_u32(&mut out, self.lib_system_num);
        write_u32(&mut out, strings_offset);
        write_u32(&mut out, strings.len() as u32);
        debug_assert_eq!(out.len(), 48);
        for (i, image) in self.images.iter().enumerate() {
            write_u32(&mut out, path_offsets[i]);
            write_u32(&mut out, image.flags);
            write_u64(&mut out, image.load_address);
            write_u32(&mut out, dependents_offsets[i]);
            write_u32(&mut out, image.dependents.len() as u32);
        }
        for init in &self.initializers {
            write_u32(&mut out, init.image_index);
            write_u32(&mut out, init.function_offset);
        }
        out.extend_from_slice(&dependents_bytes);
        out.extend_from_slice(&strings);
        debug_assert_eq!(out.len(), total as usize);
        out
    }

    /// Build and parse back.
    pub fn build_and_parse(&self) -> Result<LaunchClosure, DyldError> {
        parse_launch_closure(&self.build())
    }
}

// ------------------------------------------------------------ Interposition

/// An interposition registry: `dyld_dynamic_interpose`
/// records mapping a symbol to a replacement implementation,
/// applied over a symbol table.
#[derive(Debug, Default)]
pub struct InterposeRegistry {
    records: Vec<(String, u64, u64)>,
}

impl InterposeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an interposition: `symbol` is replaced by
    /// `replacement`, and `original` is the address the
    /// replacement can call through to.
    pub fn add(&mut self, symbol: &str, replacement: u64, original: u64) {
        self.records
            .push((symbol.to_string(), replacement, original));
    }

    /// The replacement for a symbol, if one is registered.
    pub fn replacement_for(&self, symbol: &str) -> Option<u64> {
        self.records
            .iter()
            .find(|(s, _, _)| s == symbol)
            .map(|(_, r, _)| *r)
    }

    /// The original address a replacement calls through to.
    pub fn original_for(&self, symbol: &str) -> Option<u64> {
        self.records
            .iter()
            .find(|(s, _, _)| s == symbol)
            .map(|(_, _, o)| *o)
    }

    /// Apply every record to a symbol table, returning the
    /// table with interposed symbols replaced. The input table
    /// is not modified.
    pub fn apply(&self, table: &HashMap<String, u64>) -> HashMap<String, u64> {
        let mut out = table.clone();
        for (symbol, replacement, _) in &self.records {
            if out.contains_key(symbol) {
                out.insert(symbol.clone(), *replacement);
            }
        }
        out
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }
}

// ------------------------------------------------------------ Lazy binding

/// A lazy-binding table: stubs start unbound and resolve on
/// first use through a resolver closure, recording the call
/// count per symbol.
#[derive(Debug, Default)]
pub struct LazyBindingTable {
    slots: HashMap<String, Option<u64>>,
    calls: HashMap<String, u64>,
}

impl LazyBindingTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, symbol: &str) {
        self.slots.entry(symbol.to_string()).or_insert(None);
    }

    /// Resolve on first use: the resolver runs once, and later
    /// calls return the cached address.
    pub fn bind_on_first_use<F: FnOnce(&str) -> u64>(
        &mut self,
        symbol: &str,
        resolver: F,
    ) -> u64 {
        *self.calls.entry(symbol.to_string()).or_insert(0) += 1;
        let slot = self.slots.entry(symbol.to_string()).or_insert(None);
        match slot {
            Some(addr) => *addr,
            None => {
                let addr = resolver(symbol);
                *slot = Some(addr);
                addr
            }
        }
    }

    pub fn is_bound(&self, symbol: &str) -> bool {
        self.slots.get(symbol).copied().flatten().is_some()
    }

    pub fn calls(&self, symbol: &str) -> u64 {
        self.calls.get(symbol).copied().unwrap_or(0)
    }

    pub fn bound_address(&self, symbol: &str) -> Option<u64> {
        self.slots.get(symbol).copied().flatten()
    }
}

// ------------------------------------------------------------ Weak imports

/// A weak-import table: symbols that may be absent resolve to
/// 0 instead of erroring, as weak imports do at runtime.
#[derive(Debug, Default)]
pub struct WeakImportTable {
    imports: HashMap<String, Option<u64>>,
}

impl WeakImportTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a weak import. `address` is `None` when the
    /// exporting image does not provide the symbol.
    pub fn register(&mut self, symbol: &str, address: Option<u64>) {
        self.imports.insert(symbol.to_string(), address);
    }

    /// Resolve: the address, or 0 when absent. Never errors.
    pub fn resolve(&self, symbol: &str) -> u64 {
        self.imports
            .get(symbol)
            .copied()
            .flatten()
            .unwrap_or(0)
    }

    pub fn is_present(&self, symbol: &str) -> bool {
        self.imports.get(symbol).copied().flatten().is_some()
    }

    pub fn import_count(&self) -> usize {
        self.imports.len()
    }
}

// ------------------------------------------------------------ Rpath expander

/// Expand `@rpath`, `@loader_path`, and `@executable_path`
/// prefixes against a loader path, an executable path, and the
/// run-path list, in dyld's search order. `existing` is the
/// set of paths that actually exist, so `find_image` can prove
/// a candidate resolves.
#[derive(Debug, Default)]
pub struct RpathExpander {
    rpaths: Vec<String>,
    existing: HashSet<String>,
}

impl RpathExpander {
    pub fn new(rpaths: &[&str]) -> Self {
        Self {
            rpaths: rpaths.iter().map(|s| s.to_string()).collect(),
            existing: HashSet::new(),
        }
    }

    pub fn add_existing(&mut self, path: &str) {
        self.existing.insert(path.to_string());
    }

    /// Candidate paths for an install name, in search order:
    /// `@loader_path` and `@executable_path` expand directly,
    /// `@rpath` expands against every run path in order.
    pub fn expand(&self, install_name: &str, loader_path: &str, executable_path: &str) -> Vec<String> {
        if let Some(rest) = install_name.strip_prefix("@rpath/") {
            return self
                .rpaths
                .iter()
                .map(|r| format!("{r}/{rest}"))
                .collect();
        }
        if let Some(rest) = install_name.strip_prefix("@loader_path/") {
            let dir = loader_path
                .rsplit_once('/')
                .map(|(d, _)| d)
                .unwrap_or("");
            return vec![format!("{dir}/{rest}")];
        }
        if let Some(rest) = install_name.strip_prefix("@executable_path/") {
            let dir = executable_path
                .rsplit_once('/')
                .map(|(d, _)| d)
                .unwrap_or("");
            return vec![format!("{dir}/{rest}")];
        }
        vec![install_name.to_string()]
    }

    /// First candidate that exists, or `None`.
    pub fn find_image(
        &self,
        install_name: &str,
        loader_path: &str,
        executable_path: &str,
    ) -> Option<String> {
        self.expand(install_name, loader_path, executable_path)
            .into_iter()
            .find(|p| self.existing.contains(p))
    }
}

// ------------------------------------------------------------ Re-export resolver

/// Resolve re-export chains: image A re-exports a symbol from
/// image B, which may re-export it again. Cycles are a typed
/// error, never an infinite loop.
#[derive(Debug, Default)]
pub struct ReexportResolver {
    /// Direct exports: symbol -> (image, address).
    exports: HashMap<String, (String, u64)>,
    /// Re-exports: symbol -> the symbol it is re-exported from.
    reexports: HashMap<String, String>,
}

impl ReexportResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a direct export: `symbol` lives in `image` at
    /// `address`.
    pub fn add_export(&mut self, symbol: &str, image: &str, address: u64) {
        self.exports
            .insert(symbol.to_string(), (image.to_string(), address));
    }

    /// Register a re-export: `image` re-exports `symbol` from
    /// `target_symbol`.
    pub fn add_reexport(&mut self, symbol: &str, _image: &str, target_symbol: &str) {
        self.reexports
            .insert(symbol.to_string(), target_symbol.to_string());
    }

    /// Resolve a symbol, following re-exports. Returns the
    /// image and address, or an error on a cycle or a missing
    /// symbol.
    pub fn resolve(&self, symbol: &str) -> Result<(String, u64), DyldError> {
        let mut seen = HashSet::new();
        let mut current = symbol.to_string();
        loop {
            if !seen.insert(current.clone()) {
                return Err(DyldError::InvalidFixups {
                    field: "re-export cycle",
                    offset: 0,
                });
            }
            if let Some((image, address)) = self.exports.get(&current) {
                return Ok((image.clone(), *address));
            }
            match self.reexports.get(&current) {
                Some(next) => current = next.clone(),
                None => return Err(DyldError::SymbolNotFound(current)),
            }
        }
    }
}

// ------------------------------------------------------------ Initializer order

/// Topologically order image initializers: every image runs
/// after its dependencies. Cycles are a typed error.
#[derive(Debug, Default)]
pub struct InitializerOrder {
    deps: HashMap<String, Vec<String>>,
}

impl InitializerOrder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_image(&mut self, image: &str, dependencies: &[&str]) {
        self.deps.insert(
            image.to_string(),
            dependencies.iter().map(|d| d.to_string()).collect(),
        );
    }

    /// Images in initializer order: dependencies first.
    pub fn order(&self) -> Result<Vec<String>, DyldError> {
        let mut order = Vec::new();
        let mut state: HashMap<&str, u8> = HashMap::new();
        fn visit<'a>(
            orderer: &'a InitializerOrder,
            image: &'a str,
            state: &mut HashMap<&'a str, u8>,
            order: &mut Vec<String>,
        ) -> Result<(), DyldError> {
            match state.get(image).copied().unwrap_or(0) {
                2 => return Ok(()),
                1 => {
                    return Err(DyldError::InvalidFixups {
                        field: "initializer dependency cycle",
                        offset: 0,
                    })
                }
                _ => {}
            }
            state.insert(image, 1);
            if let Some(deps) = orderer.deps.get(image) {
                for dep in deps {
                    visit(orderer, dep, state, order)?;
                }
            }
            state.insert(image, 2);
            order.push(image.to_string());
            Ok(())
        }
        let mut images: Vec<&str> = self.deps.keys().map(|s| s.as_str()).collect();
        images.sort_unstable();
        for image in images {
            visit(self, image, &mut state, &mut order)?;
        }
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_trie_builder_round_trips() {
        let mut builder = ExportTrieBuilder::new();
        assert!(builder.add("_answer", 0, 0x1000));
        assert!(builder.add("_hello", 0, 0x2000));
        assert!(!builder.add("_answer", 0, 0x3000));
        // A symbol that is a prefix of another must still
        // resolve: the trie is a real prefix trie, not a flat
        // sibling list.
        assert!(builder.add("_answer1", 0, 0x1001));
        assert!(builder.add("_answer10", 0, 0x1002));
        assert_eq!(builder.symbol_count(), 4);
        let trie = builder.build();
        assert_eq!(ExportTrieBuilder::lookup(&trie, "_answer").unwrap(), Some(0x1000));
        assert_eq!(ExportTrieBuilder::lookup(&trie, "_hello").unwrap(), Some(0x2000));
        assert_eq!(ExportTrieBuilder::lookup(&trie, "_answer1").unwrap(), Some(0x1001));
        assert_eq!(ExportTrieBuilder::lookup(&trie, "_answer10").unwrap(), Some(0x1002));
        assert_eq!(ExportTrieBuilder::lookup(&trie, "_missing").unwrap(), None);
        let walked = crate::walk_exports(&trie).unwrap();
        assert_eq!(walked.len(), 4);
        assert!(walked.iter().any(|s| s.name == "_answer" && s.address == 0x1000));
        assert!(walked.iter().any(|s| s.name == "_answer10" && s.address == 0x1002));
    }

    #[test]
    fn fixup_chain_builder_encodes_and_decodes() {
        let mut builder = FixupChainBuilder::new();
        builder.add_rebase(0x1000, 1);
        builder.add_bind(3, -8, 0);
        assert_eq!(builder.entry_count(), 2);
        let page = builder.build_page();
        let decoded = FixupChainBuilder::decode_page(&page);
        assert_eq!(decoded.len(), 2);
        assert!(matches!(
            decoded[0],
            Arm64eFixup::Rebase { target: 0x1000, next: 1 }
        ));
        assert!(matches!(
            decoded[1],
            Arm64eFixup::Bind { ordinal: 3, addend: -8, next: 0 }
        ));
    }

    #[test]
    fn closure_builder_round_trips() {
        let mut builder = ClosureBuilder::new();
        let lib = builder.add_image("/usr/lib/libSystem.dylib", 0x180000000, &[]);
        let app = builder.add_image("/Test.app/Test", 0x100000000, &[lib]);
        builder.set_top_image(app);
        builder.set_lib_system(lib);
        builder.add_initializer(app, 0x100);
        builder.add_initializer(lib, 0x80);
        let closure = builder.build_and_parse().unwrap();
        assert_eq!(closure.images.len(), 2);
        assert_eq!(closure.main_executable().unwrap().path, "/Test.app/Test");
        assert_eq!(closure.lib_system().unwrap().path, "/usr/lib/libSystem.dylib");
        assert_eq!(closure.load_order().unwrap(), vec![lib, app]);
        assert_eq!(closure.initializers.len(), 2);
        assert_eq!(closure.initializers[0].function_offset, 0x100);
    }

    #[test]
    fn interpose_registry_replaces_in_table() {
        let mut registry = InterposeRegistry::new();
        registry.add("_malloc", 0x9000, 0x1000);
        assert_eq!(registry.replacement_for("_malloc"), Some(0x9000));
        assert_eq!(registry.original_for("_malloc"), Some(0x1000));
        assert_eq!(registry.replacement_for("_free"), None);
        let mut table = HashMap::new();
        table.insert("_malloc".to_string(), 0x1000);
        table.insert("_free".to_string(), 0x2000);
        let applied = registry.apply(&table);
        assert_eq!(applied["_malloc"], 0x9000);
        assert_eq!(applied["_free"], 0x2000);
        assert_eq!(table["_malloc"], 0x1000);
        assert_eq!(registry.record_count(), 1);
    }

    #[test]
    fn lazy_binding_table_resolves_once() {
        let mut table = LazyBindingTable::new();
        table.register("_puts");
        assert!(!table.is_bound("_puts"));
        let mut resolutions = 0;
        let addr = table.bind_on_first_use("_puts", |_| {
            resolutions += 1;
            0x5000
        });
        assert_eq!(addr, 0x5000);
        assert_eq!(resolutions, 1);
        let addr2 = table.bind_on_first_use("_puts", |_| {
            resolutions += 1;
            0x6000
        });
        assert_eq!(addr2, 0x5000);
        assert_eq!(resolutions, 1);
        assert_eq!(table.calls("_puts"), 2);
        assert_eq!(table.bound_address("_puts"), Some(0x5000));
    }

    #[test]
    fn weak_import_table_resolves_absent_to_zero() {
        let mut table = WeakImportTable::new();
        table.register("_present", Some(0x4000));
        table.register("_absent", None);
        assert_eq!(table.resolve("_present"), 0x4000);
        assert_eq!(table.resolve("_absent"), 0);
        assert_eq!(table.resolve("_never_registered"), 0);
        assert!(table.is_present("_present"));
        assert!(!table.is_present("_absent"));
        assert_eq!(table.import_count(), 2);
    }

    #[test]
    fn rpath_expander_searches_in_order() {
        let mut expander = RpathExpander::new(&["@loader_path/../Frameworks", "/usr/lib"]);
        expander.add_existing("/usr/lib/libTest.dylib");
        expander.add_existing("/app/Frameworks/libTest.dylib");
        let candidates = expander.expand(
            "@rpath/libTest.dylib",
            "/app/Test",
            "/app/Test",
        );
        assert_eq!(
            candidates,
            vec![
                "@loader_path/../Frameworks/libTest.dylib".to_string(),
                "/usr/lib/libTest.dylib".to_string()
            ]
        );
        assert_eq!(
            expander.find_image("@rpath/libTest.dylib", "/app/Test", "/app/Test"),
            Some("/usr/lib/libTest.dylib".to_string())
        );
        assert_eq!(
            expander.expand("@loader_path/libA.dylib", "/app/Test", "/app/Test"),
            vec!["/app/libA.dylib".to_string()]
        );
        assert_eq!(
            expander.expand("@executable_path/libB.dylib", "/app/Test", "/app/Test"),
            vec!["/app/libB.dylib".to_string()]
        );
        assert_eq!(
            expander.find_image("@rpath/libMissing.dylib", "/app/Test", "/app/Test"),
            None
        );
    }

    #[test]
    fn reexport_resolver_follows_chains_and_rejects_cycles() {
        let mut resolver = ReexportResolver::new();
        resolver.add_export("_answer", "libA.dylib", 0x1000);
        resolver.add_reexport("_alias", "libB.dylib", "_answer");
        assert_eq!(
            resolver.resolve("_alias").unwrap(),
            ("libA.dylib".to_string(), 0x1000)
        );
        assert_eq!(
            resolver.resolve("_answer").unwrap(),
            ("libA.dylib".to_string(), 0x1000)
        );
        let mut cyclic = ReexportResolver::new();
        cyclic.add_reexport("_x", "libA.dylib", "_y");
        cyclic.add_reexport("_y", "libB.dylib", "_x");
        assert!(cyclic.resolve("_x").is_err());
        assert!(resolver.resolve("_missing").is_err());
    }

    #[test]
    fn initializer_order_is_dependencies_first() {
        let mut orderer = InitializerOrder::new();
        orderer.add_image("App", &["libA", "libB"]);
        orderer.add_image("libA", &["libSystem"]);
        orderer.add_image("libB", &["libSystem"]);
        orderer.add_image("libSystem", &[]);
        let order = orderer.order().unwrap();
        assert_eq!(order[0], "libSystem");
        assert_eq!(order[order.len() - 1], "App");
        let mut cyclic = InitializerOrder::new();
        cyclic.add_image("A", &["B"]);
        cyclic.add_image("B", &["A"]);
        assert!(cyclic.order().is_err());
    }
}
