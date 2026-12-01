//! CoreNFC NDEF: `NFCNDEFTag`, `NFCNDEFMessage`,
//! `NFCNDEFPayload`, `NFCNDEFRecord`.
//!
//! Milestone 49. NDEF records are the NFC Forum well-known
//! types: text and URI payloads. A message is a list of records
//! with a length-prefixed byte encoding that round-trips. A tag
//! holds one message; writing replaces it when the tag is
//! writable. This is separate from the `nfc` module's session
//! types: those model the reader session, these model the data
//! on the tag.

use std::fmt;

/// Type name format of an NDEF record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NFCTypeNameFormat {
    Empty,
    WellKnown,
    MimeMedia,
    AbsoluteURI,
    External,
    Unknown,
    Unchanged,
}

impl NFCTypeNameFormat {
    pub fn code(&self) -> u8 {
        match self {
            Self::Empty => 0,
            Self::WellKnown => 1,
            Self::MimeMedia => 2,
            Self::AbsoluteURI => 3,
            Self::External => 4,
            Self::Unknown => 5,
            Self::Unchanged => 6,
        }
    }
}

/// One NDEF record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NFCNDEFRecord {
    pub type_name_format: NFCTypeNameFormat,
    pub record_type: Vec<u8>,
    pub identifier: Vec<u8>,
    pub payload: Vec<u8>,
}

impl NFCNDEFRecord {
    pub fn new(
        type_name_format: NFCTypeNameFormat,
        record_type: &[u8],
        identifier: &[u8],
        payload: &[u8],
    ) -> Self {
        Self {
            type_name_format,
            record_type: record_type.to_vec(),
            identifier: identifier.to_vec(),
            payload: payload.to_vec(),
        }
    }
}

/// Payload helpers for the well-known text and URI records.
pub struct NFCNDEFPayload;

impl NFCNDEFPayload {
    /// A text payload: one status byte (language length, UTF-8),
    /// the language code, then the text.
    pub fn text_payload(language: &str, text: &str) -> NFCNDEFRecord {
        let mut payload = vec![language.len() as u8];
        payload.extend_from_slice(language.as_bytes());
        payload.extend_from_slice(text.as_bytes());
        NFCNDEFRecord::new(NFCTypeNameFormat::WellKnown, b"T", &[], &payload)
    }

    /// A URI payload: one identifier byte (0x00 means no prefix),
    /// then the URI.
    pub fn uri_payload(uri: &str) -> NFCNDEFRecord {
        let mut payload = vec![0x00];
        payload.extend_from_slice(uri.as_bytes());
        NFCNDEFRecord::new(NFCTypeNameFormat::WellKnown, b"U", &[], &payload)
    }

    /// Decode a text payload back to (language, text).
    pub fn decode_text(record: &NFCNDEFRecord) -> Option<(String, String)> {
        if record.record_type != b"T" || record.payload.is_empty() {
            return None;
        }
        let lang_len = record.payload[0] as usize;
        let payload = &record.payload[1..];
        if payload.len() < lang_len {
            return None;
        }
        let language = String::from_utf8(payload[..lang_len].to_vec()).ok()?;
        let text = String::from_utf8(payload[lang_len..].to_vec()).ok()?;
        Some((language, text))
    }

    /// Decode a URI payload back to the URI string.
    pub fn decode_uri(record: &NFCNDEFRecord) -> Option<String> {
        if record.record_type != b"U" || record.payload.is_empty() {
            return None;
        }
        String::from_utf8(record.payload[1..].to_vec()).ok()
    }
}

/// An NDEF message: a list of records. The byte encoding is
/// length-prefixed per field: type length, identifier length,
/// payload length, then the bytes. It is the runtime's own
/// framing, not the NFC Forum wire format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NFCNDEFMessage {
    pub records: Vec<NFCNDEFRecord>,
}

impl NFCNDEFMessage {
    pub fn new(records: Vec<NFCNDEFRecord>) -> Self {
        Self { records }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.records.len() as u32).to_be_bytes());
        for record in &self.records {
            out.push(record.type_name_format.code());
            out.extend_from_slice(&(record.record_type.len() as u32).to_be_bytes());
            out.extend_from_slice(&record.record_type);
            out.extend_from_slice(&(record.identifier.len() as u32).to_be_bytes());
            out.extend_from_slice(&record.identifier);
            out.extend_from_slice(&(record.payload.len() as u32).to_be_bytes());
            out.extend_from_slice(&record.payload);
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut offset = 0usize;
        let take = |bytes: &[u8], offset: &mut usize, n: usize| -> Option<Vec<u8>> {
            if *offset + n > bytes.len() {
                return None;
            }
            let out = bytes[*offset..*offset + n].to_vec();
            *offset += n;
            Some(out)
        };
        let count_bytes = take(bytes, &mut offset, 4)?;
        let count = u32::from_be_bytes(count_bytes.try_into().ok()?) as usize;
        let mut records = Vec::with_capacity(count);
        for _ in 0..count {
            let format = take(bytes, &mut offset, 1)?[0];
            let type_name_format = match format {
                0 => NFCTypeNameFormat::Empty,
                1 => NFCTypeNameFormat::WellKnown,
                2 => NFCTypeNameFormat::MimeMedia,
                3 => NFCTypeNameFormat::AbsoluteURI,
                4 => NFCTypeNameFormat::External,
                5 => NFCTypeNameFormat::Unknown,
                6 => NFCTypeNameFormat::Unchanged,
                _ => return None,
            };
            let type_len = u32::from_be_bytes(take(bytes, &mut offset, 4)?.try_into().ok()?) as usize;
            let record_type = take(bytes, &mut offset, type_len)?;
            let id_len = u32::from_be_bytes(take(bytes, &mut offset, 4)?.try_into().ok()?) as usize;
            let identifier = take(bytes, &mut offset, id_len)?;
            let payload_len =
                u32::from_be_bytes(take(bytes, &mut offset, 4)?.try_into().ok()?) as usize;
            let payload = take(bytes, &mut offset, payload_len)?;
            records.push(NFCNDEFRecord {
                type_name_format,
                record_type,
                identifier,
                payload,
            });
        }
        Some(Self { records })
    }
}

/// An NDEF tag: one message, writable or read-only.
#[derive(Debug, Clone)]
pub struct NFCNDEFTag {
    message: Option<NFCNDEFMessage>,
    writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NdefError {
    ReadOnly,
    Empty,
}

impl fmt::Display for NdefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => write!(f, "tag is read-only"),
            Self::Empty => write!(f, "tag has no message"),
        }
    }
}

impl std::error::Error for NdefError {}

impl NFCNDEFTag {
    pub fn new(message: Option<NFCNDEFMessage>, writable: bool) -> Self {
        Self { message, writable }
    }

    pub fn is_writable(&self) -> bool {
        self.writable
    }

    pub fn read_ndef(&self) -> Result<&NFCNDEFMessage, NdefError> {
        self.message.as_ref().ok_or(NdefError::Empty)
    }

    pub fn write_ndef(&mut self, message: NFCNDEFMessage) -> Result<(), NdefError> {
        if !self.writable {
            return Err(NdefError::ReadOnly);
        }
        self.message = Some(message);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_payload_round_trips() {
        let record = NFCNDEFPayload::text_payload("en", "hello");
        let (language, text) = NFCNDEFPayload::decode_text(&record).unwrap();
        assert_eq!(language, "en");
        assert_eq!(text, "hello");
        assert_eq!(NFCNDEFPayload::decode_uri(&record), None);
    }

    #[test]
    fn uri_payload_round_trips() {
        let record = NFCNDEFPayload::uri_payload("https://spytube.in");
        assert_eq!(
            NFCNDEFPayload::decode_uri(&record).unwrap(),
            "https://spytube.in"
        );
    }

    #[test]
    fn message_bytes_round_trip() {
        let message = NFCNDEFMessage::new(vec![
            NFCNDEFPayload::text_payload("en", "hello"),
            NFCNDEFPayload::uri_payload("https://spytube.in"),
        ]);
        let bytes = message.to_bytes();
        let back = NFCNDEFMessage::from_bytes(&bytes).unwrap();
        assert_eq!(back, message);
        assert_eq!(NFCNDEFMessage::from_bytes(&bytes[..4]), None);
    }

    #[test]
    fn tag_write_requires_writable() {
        let mut read_only = NFCNDEFTag::new(None, false);
        assert_eq!(read_only.read_ndef(), Err(NdefError::Empty));
        assert_eq!(
            read_only.write_ndef(NFCNDEFMessage::new(vec![])),
            Err(NdefError::ReadOnly)
        );
        let mut tag = NFCNDEFTag::new(None, true);
        let message = NFCNDEFMessage::new(vec![NFCNDEFPayload::text_payload("en", "hi")]);
        tag.write_ndef(message).unwrap();
        assert_eq!(tag.read_ndef().unwrap().records.len(), 1);
    }
}
