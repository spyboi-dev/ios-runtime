//! Symbolication: map instruction addresses back to symbol
//! names, files, and lines. The symbol table is filled by the
//! caller from the binary's own symbol data; lookup is an exact
//! address match, with a nearest-lower fallback so an address
//! inside a function still resolves to that function.

use super::crash::StackFrame;

/// One entry in the symbol table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub address: u64,
    pub name: String,
    pub file: String,
    pub line: u32,
}

impl Symbol {
    pub fn new(address: u64, name: &str, file: &str, line: u32) -> Self {
        Self {
            address,
            name: name.to_string(),
            file: file.to_string(),
            line: line as u32,
        }
    }
}

/// A frame with its symbol resolved, or the raw address when
/// nothing in the table covers it.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolicatedFrame {
    pub address: u64,
    pub symbol: Option<Symbol>,
}

impl SymbolicatedFrame {
    pub fn display(&self) -> String {
        match &self.symbol {
            Some(s) => format!("{:#x} {} ({}:{})", self.address, s.name, s.file, s.line),
            None => format!("{:#x} <unknown>", self.address),
        }
    }
}

/// An address-keyed symbol table.
#[derive(Debug, Default)]
pub struct Symbolicator {
    symbols: Vec<Symbol>,
}

impl Symbolicator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_symbol(&mut self, symbol: Symbol) {
        if let Some(existing) = self.symbols.iter_mut().find(|s| s.address == symbol.address) {
            *existing = symbol;
        } else {
            self.symbols.push(symbol);
        }
        self.symbols.sort_by_key(|s| s.address);
    }

    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    /// Exact match, else the symbol with the greatest address
    /// below `address`. Nothing below it means no symbol.
    pub fn lookup(&self, address: u64) -> Option<&Symbol> {
        self.symbols
            .iter()
            .rev()
            .find(|s| s.address <= address)
    }

    /// Resolve every frame of a captured stack.
    pub fn symbolicate(&self, frames: &[StackFrame]) -> Vec<SymbolicatedFrame> {
        frames
            .iter()
            .map(|f| SymbolicatedFrame {
                address: f.address,
                symbol: self.lookup(f.address).cloned(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_nearest_lower_lookup() {
        let mut sym = Symbolicator::new();
        sym.add_symbol(Symbol::new(0x1000, "main", "main.m", 12));
        sym.add_symbol(Symbol::new(0x2000, "start", "start.c", 3));
        assert_eq!(sym.lookup(0x1000).unwrap().name, "main");
        assert_eq!(sym.lookup(0x1800).unwrap().name, "main");
        assert_eq!(sym.lookup(0x2000).unwrap().name, "start");
        assert!(sym.lookup(0x0800).is_none());
        assert_eq!(sym.symbol_count(), 2);
    }

    #[test]
    fn re_adding_an_address_replaces() {
        let mut sym = Symbolicator::new();
        sym.add_symbol(Symbol::new(0x1000, "old", "a.m", 1));
        sym.add_symbol(Symbol::new(0x1000, "new", "b.m", 2));
        assert_eq!(sym.symbol_count(), 1);
        assert_eq!(sym.lookup(0x1000).unwrap().name, "new");
    }

    #[test]
    fn symbolicate_marks_unknown_frames() {
        let mut sym = Symbolicator::new();
        sym.add_symbol(Symbol::new(0x1000, "main", "main.m", 12));
        let frames = vec![StackFrame::new(0x1000), StackFrame::new(0x0800)];
        let out = sym.symbolicate(&frames);
        assert_eq!(out.len(), 2);
        assert!(out[0].symbol.is_some());
        assert!(out[1].symbol.is_none());
        assert!(out[0].display().contains("main"));
        assert!(out[1].display().contains("<unknown>"));
    }
}
