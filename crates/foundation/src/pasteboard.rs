//! UIPasteboard: the general pasteboard, backed by real items.
//!
//! Milestone 32. A pasteboard holds items; each item maps a UTI
//! to bytes. Every mutation bumps `change_count`, as on iOS.
//! The well-known text UTI is `public.utf8-plain-text`.

use std::collections::HashMap;
use std::fmt;

/// What can go wrong on a pasteboard.
#[derive(Debug)]
pub enum PasteboardError {
    EmptyItems,
    InvalidUtf8,
}

impl fmt::Display for PasteboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyItems => write!(f, "pasteboard items must not be empty"),
            Self::InvalidUtf8 => write!(f, "pasteboard string is not valid UTF-8"),
        }
    }
}

impl std::error::Error for PasteboardError {}

pub const UTI_PLAIN_TEXT: &str = "public.utf8-plain-text";
pub const UTI_URL: &str = "public.url";
pub const UTI_PNG: &str = "public.png";

/// UIPasteboard: named, with items and a change count.
#[derive(Debug, Clone)]
pub struct UIPasteboard {
    pub name: String,
    items: Vec<HashMap<String, Vec<u8>>>,
    change_count: u64,
}

impl UIPasteboard {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            items: Vec::new(),
            change_count: 0,
        }
    }

    /// The general pasteboard, the one apps share.
    pub fn general() -> Self {
        Self::new("general")
    }

    pub fn change_count(&self) -> u64 {
        self.change_count
    }

    pub fn items(&self) -> &[HashMap<String, Vec<u8>>] {
        &self.items
    }

    pub fn number_of_items(&self) -> usize {
        self.items.len()
    }

    /// Replace the items. An empty list is an error: the
    /// pasteboard keeps its old items.
    pub fn set_items(
        &mut self,
        items: Vec<HashMap<String, Vec<u8>>>,
    ) -> Result<(), PasteboardError> {
        if items.is_empty() {
            return Err(PasteboardError::EmptyItems);
        }
        self.items = items;
        self.change_count += 1;
        Ok(())
    }

    /// Put a plain-text string on the pasteboard as a single
    /// item. The change count bumps on every call.
    pub fn set_string(&mut self, text: &str) {
        let mut item = HashMap::new();
        item.insert(UTI_PLAIN_TEXT.to_string(), text.as_bytes().to_vec());
        self.items = vec![item];
        self.change_count += 1;
    }

    /// The plain-text string of the first item that has one.
    pub fn string(&self) -> Option<Result<String, PasteboardError>> {
        self.data_for_uti(UTI_PLAIN_TEXT).map(|bytes| {
            String::from_utf8(bytes.to_vec()).map_err(|_| PasteboardError::InvalidUtf8)
        })
    }

    /// Put data for a UTI on the first item, creating one when
    /// the pasteboard is empty.
    pub fn set_data(&mut self, uti: &str, data: Vec<u8>) {
        if self.items.is_empty() {
            self.items.push(HashMap::new());
        }
        self.items[0].insert(uti.to_string(), data);
        self.change_count += 1;
    }

    /// The data for a UTI from the first item that has it.
    pub fn data_for_uti(&self, uti: &str) -> Option<&[u8]> {
        self.items
            .iter()
            .find_map(|item| item.get(uti).map(|b| b.as_slice()))
    }

    pub fn has_strings(&self) -> bool {
        self.items.iter().any(|item| item.contains_key(UTI_PLAIN_TEXT))
    }

    pub fn has_urls(&self) -> bool {
        self.items.iter().any(|item| item.contains_key(UTI_URL))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_round_trips_and_bumps_the_change_count() {
        let mut board = UIPasteboard::general();
        assert_eq!(board.change_count(), 0);
        assert!(!board.has_strings());
        board.set_string("21");
        assert_eq!(board.change_count(), 1);
        assert!(board.has_strings());
        assert_eq!(board.string().unwrap().unwrap(), "21");
        board.set_string("42");
        assert_eq!(board.change_count(), 2);
        assert_eq!(board.string().unwrap().unwrap(), "42");
    }

    #[test]
    fn uti_data_round_trips_and_items_replace() {
        let mut board = UIPasteboard::new("test");
        board.set_data(UTI_PNG, vec![0x89, 0x50, 0x4e, 0x47]);
        assert_eq!(
            board.data_for_uti(UTI_PNG),
            Some([0x89, 0x50, 0x4e, 0x47].as_slice())
        );
        assert_eq!(board.number_of_items(), 1);
        let items = vec![
            HashMap::from([(
                UTI_URL.to_string(),
                b"https://example.com".to_vec(),
            )]),
            HashMap::from([(
                UTI_PLAIN_TEXT.to_string(),
                b"hello".to_vec(),
            )]),
        ];
        board.set_items(items).unwrap();
        assert_eq!(board.number_of_items(), 2);
        assert!(board.has_urls());
        assert!(board.has_strings());
        assert_eq!(board.string().unwrap().unwrap(), "hello");
        assert!(board.set_items(vec![]).is_err());
        assert_eq!(board.number_of_items(), 2);
    }
}
