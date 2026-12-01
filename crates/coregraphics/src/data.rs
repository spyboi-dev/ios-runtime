//! `CGDataProvider` and `CGDataConsumer`: the byte source and
//! byte sink behind images, PDFs, and fonts. Both hold real bytes
//! in memory; a provider created from a slice copies it, the way
//! `CGDataProviderCreateWithData` takes ownership of its copy.

/// A read-only byte source.
#[derive(Debug, Clone)]
pub struct CGDataProvider {
    data: Vec<u8>,
}

impl CGDataProvider {
    /// Take ownership of `data`.
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// Copy `data` into a new provider.
    pub fn with_bytes(data: &[u8]) -> Self {
        Self {
            data: data.to_vec(),
        }
    }

    /// The whole buffer.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// A fresh copy of the whole buffer.
    pub fn copy_data(&self) -> Vec<u8> {
        self.data.clone()
    }

    /// Byte count.
    pub fn length(&self) -> usize {
        self.data.len()
    }

    /// True when there are no bytes.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The byte at `index`, or `None` past the end.
    pub fn byte_at(&self, index: usize) -> Option<u8> {
        self.data.get(index).copied()
    }

    /// The bytes in `range`, or `None` when it runs past the end.
    pub fn subrange(&self, range: std::ops::Range<usize>) -> Option<&[u8]> {
        self.data.get(range)
    }
}

/// A write-only byte sink.
#[derive(Debug, Clone, Default)]
pub struct CGDataConsumer {
    bytes: Vec<u8>,
}

impl CGDataConsumer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append `data`, returning the bytes written.
    pub fn put_bytes(&mut self, data: &[u8]) -> usize {
        self.bytes.extend_from_slice(data);
        data.len()
    }

    /// Append one byte.
    pub fn put_byte(&mut self, byte: u8) {
        self.bytes.push(byte);
    }

    /// Bytes written so far.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Byte count written so far.
    pub fn count(&self) -> usize {
        self.bytes.len()
    }

    /// True when nothing has been written.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Drop everything written.
    pub fn clear(&mut self) {
        self.bytes.clear();
    }

    /// Take the bytes out, leaving the consumer empty.
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_copies_and_indexes() {
        let provider = CGDataProvider::with_bytes(b"hello");
        assert_eq!(provider.length(), 5);
        assert_eq!(provider.data(), b"hello");
        assert_eq!(provider.byte_at(1), Some(b'e'));
        assert_eq!(provider.byte_at(5), None);
        assert_eq!(provider.subrange(1..4), Some(b"ell".as_slice()));
        assert_eq!(provider.subrange(0..6), None);
        let copy = provider.copy_data();
        assert_eq!(copy, b"hello");
        let empty = CGDataProvider::new(Vec::new());
        assert!(empty.is_empty());
    }

    #[test]
    fn consumer_accumulates_and_takes() {
        let mut consumer = CGDataConsumer::new();
        assert!(consumer.is_empty());
        assert_eq!(consumer.put_bytes(b"ab"), 2);
        consumer.put_byte(b'c');
        assert_eq!(consumer.count(), 3);
        assert_eq!(consumer.bytes(), b"abc");
        let taken = consumer.take_bytes();
        assert_eq!(taken, b"abc");
        assert!(consumer.is_empty());
        consumer.put_bytes(b"z");
        consumer.clear();
        assert_eq!(consumer.count(), 0);
    }
}
