//! DYLD_INSERT_LIBRARIES, function interposition, and weak
//! definition coalescing.
//!
//! dyld loads the libraries named by `DYLD_INSERT_LIBRARIES`
//! before the main image's own dependencies, and their exports
//! win over the same symbol from any other image.
//! `dyld_dynamic_interpose` replaces one implementation with
//! another at bind time. When the same weak symbol is defined in
//! several images, the first definition in load order wins; that
//! is coalescing.

/// One interposition: calls to `symbol` from `only_image` (or
/// from any image when `None`) run `replacement` instead. The
/// pair (replacement, replacee) is dyld's
/// `dyld_dynamic_interpose` tuple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interposition {
    pub symbol: String,
    pub replacement: u64,
    pub only_image: Option<String>,
}

/// Ordered interposition table. The first entry matching a
/// (symbol, image) pair wins; a global entry matches every image.
#[derive(Debug, Default, Clone)]
pub struct InterposeTable {
    entries: Vec<Interposition>,
}

impl InterposeTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace `symbol` with `replacement` for every caller.
    pub fn interpose(&mut self, symbol: &str, replacement: u64) {
        self.entries.push(Interposition {
            symbol: symbol.to_string(),
            replacement,
            only_image: None,
        });
    }

    /// Replace `symbol` with `replacement` only for callers in
    /// the image named `image`.
    pub fn interpose_for_image(&mut self, symbol: &str, replacement: u64, image: &str) {
        self.entries.push(Interposition {
            symbol: symbol.to_string(),
            replacement,
            only_image: Some(image.to_string()),
        });
    }

    /// The replacement for `symbol` as seen from `image`, if any.
    /// A per-image entry only fires for its own image; a global
    /// entry fires for every image, including an unnamed caller.
    pub fn peek(&self, symbol: &str, image: Option<&str>) -> Option<u64> {
        for entry in &self.entries {
            if entry.symbol != symbol {
                continue;
            }
            let matches = match (&entry.only_image, image) {
                (None, _) => true,
                (Some(want), Some(have)) => want == have,
                (Some(_), None) => false,
            };
            if matches {
                return Some(entry.replacement);
            }
        }
        None
    }

    pub fn entries(&self) -> &[Interposition] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// `DYLD_INSERT_LIBRARIES`: colon-separated library paths. An
/// inserted library loads before the main image's dependencies
/// and its exports take precedence over the same symbol from any
/// other image.
#[derive(Debug, Default, Clone)]
pub struct InsertLibraries {
    pub paths: Vec<String>,
    /// Install names of inserted libraries actually loaded, in
    /// the order they loaded.
    pub loaded: Vec<String>,
}

impl InsertLibraries {
    pub fn new(paths: Vec<String>) -> Self {
        Self {
            paths,
            loaded: Vec::new(),
        }
    }

    /// Parse a `DYLD_INSERT_LIBRARIES` value: colon-separated
    /// paths, empty segments dropped.
    pub fn from_env(value: &str) -> Self {
        Self::new(
            value
                .split(':')
                .filter(|p| !p.is_empty())
                .map(|p| p.to_string())
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}
