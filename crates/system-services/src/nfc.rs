//! CoreNFC: tag reader sessions and NDEF records.
//!
//! Milestone 35. An `NFCTagReaderSession` begins, detects tags
//! the host supplies, and invalidates with a message; detection
//! and writes need an active session. Tags carry NDEF records:
//! text records encode a language code and text after one status
//! byte, URI records carry a URL. There is no real NFC radio:
//! the host delivers mock tags, and writes replace the records
//! on a detected tag.

use crate::ServiceError;

/// What an NDEF record carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NdefRecordKind {
    Text,
    Uri,
    Mime(String),
    External(String),
}

/// One NDEF record: a kind and its payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NdefRecord {
    pub kind: NdefRecordKind,
    pub payload: Vec<u8>,
}

impl NdefRecord {
    /// A text record: one status byte (UTF-8, language length),
    /// then the language code, then the text.
    pub fn text(lang: &str, text: &str) -> Self {
        let mut payload = vec![lang.len() as u8];
        payload.extend_from_slice(lang.as_bytes());
        payload.extend_from_slice(text.as_bytes());
        Self {
            kind: NdefRecordKind::Text,
            payload,
        }
    }

    /// A URI record: the payload is the URL as UTF-8.
    pub fn uri(url: &str) -> Self {
        Self {
            kind: NdefRecordKind::Uri,
            payload: url.as_bytes().to_vec(),
        }
    }

    /// The text of a text record, or `None` for other kinds or
    /// a malformed payload.
    pub fn text_value(&self) -> Option<String> {
        if self.kind != NdefRecordKind::Text || self.payload.is_empty() {
            return None;
        }
        let lang_len = self.payload[0] as usize;
        let start = 1 + lang_len;
        if start > self.payload.len() {
            return None;
        }
        String::from_utf8(self.payload[start..].to_vec()).ok()
    }

    /// The URL of a URI record.
    pub fn uri_value(&self) -> Option<String> {
        if self.kind != NdefRecordKind::Uri {
            return None;
        }
        String::from_utf8(self.payload.clone()).ok()
    }
}

/// A detected tag: an identifier and its NDEF records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfcTag {
    pub id: Vec<u8>,
    pub records: Vec<NdefRecord>,
}

impl NfcTag {
    pub fn new(id: &[u8], records: Vec<NdefRecord>) -> Self {
        Self {
            id: id.to_vec(),
            records,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NfcSessionState {
    Inactive,
    Active,
    Invalidated,
}

/// `NFCTagReaderSession`. `begin` activates it; the host
/// delivers tags through `detect_tag`; `invalidate` ends it with
/// a message for the user. Round 2 adds tag connection and
/// polling restarts: `connect_to_tag` picks one detected tag as
/// the connected one, `restart_polling` counts the restarts.
pub struct NfcTagReaderSession {
    state: NfcSessionState,
    detected: Vec<NfcTag>,
    invalidate_message: Option<String>,
    connected_tag: Option<Vec<u8>>,
    poll_count: u32,
}

impl NfcTagReaderSession {
    pub fn new() -> Self {
        Self {
            state: NfcSessionState::Inactive,
            detected: Vec::new(),
            invalidate_message: None,
            connected_tag: None,
            poll_count: 0,
        }
    }

    pub fn state(&self) -> NfcSessionState {
        self.state
    }

    pub fn begin(&mut self) -> Result<(), ServiceError> {
        if self.state == NfcSessionState::Active {
            return Err(ServiceError::Invalid(
                "NFC session is already active".to_string(),
            ));
        }
        self.state = NfcSessionState::Active;
        Ok(())
    }

    /// End the session. The message is shown to the user.
    pub fn invalidate(&mut self, message: &str) {
        self.state = NfcSessionState::Invalidated;
        self.invalidate_message = Some(message.to_string());
    }

    pub fn invalidate_message(&self) -> Option<&str> {
        self.invalidate_message.as_deref()
    }

    /// Deliver a detected tag. Needs an active session.
    pub fn detect_tag(&mut self, tag: NfcTag) -> Result<(), ServiceError> {
        if self.state != NfcSessionState::Active {
            return Err(ServiceError::NotAuthorized(
                "NFC session is not active".to_string(),
            ));
        }
        self.detected.push(tag);
        Ok(())
    }

    pub fn detected_tags(&self) -> &[NfcTag] {
        &self.detected
    }

    /// Connect to a detected tag. Needs an active session and a
    /// tag that was detected.
    pub fn connect_to_tag(&mut self, tag_id: &[u8]) -> Result<(), ServiceError> {
        if self.state != NfcSessionState::Active {
            return Err(ServiceError::NotAuthorized(
                "NFC session is not active".to_string(),
            ));
        }
        if !self.detected.iter().any(|t| t.id == tag_id) {
            return Err(ServiceError::NotFound("tag was not detected".to_string()));
        }
        self.connected_tag = Some(tag_id.to_vec());
        Ok(())
    }

    pub fn connected_tag(&self) -> Option<&[u8]> {
        self.connected_tag.as_deref()
    }

    /// Restart tag polling. Needs an active session; the
    /// connected tag is dropped.
    pub fn restart_polling(&mut self) -> Result<(), ServiceError> {
        if self.state != NfcSessionState::Active {
            return Err(ServiceError::NotAuthorized(
                "NFC session is not active".to_string(),
            ));
        }
        self.poll_count += 1;
        self.connected_tag = None;
        Ok(())
    }

    pub fn poll_count(&self) -> u32 {
        self.poll_count
    }

    /// Replace the NDEF records on a detected tag. Needs an
    /// active session and a tag that was detected.
    pub fn write_ndef(
        &mut self,
        tag_id: &[u8],
        records: Vec<NdefRecord>,
    ) -> Result<(), ServiceError> {
        if self.state != NfcSessionState::Active {
            return Err(ServiceError::NotAuthorized(
                "NFC session is not active".to_string(),
            ));
        }
        let tag = self
            .detected
            .iter_mut()
            .find(|t| t.id == tag_id)
            .ok_or_else(|| ServiceError::NotFound("tag was not detected".to_string()))?;
        tag.records = records;
        Ok(())
    }
}

impl Default for NfcTagReaderSession {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndef_text_record_round_trip() {
        let record = NdefRecord::text("en", "Hello NFC");
        assert_eq!(record.text_value().as_deref(), Some("Hello NFC"));
        assert_eq!(record.uri_value(), None);
        let uri = NdefRecord::uri("https://example.com/answer");
        assert_eq!(
            uri.uri_value().as_deref(),
            Some("https://example.com/answer")
        );
        assert_eq!(uri.text_value(), None);
    }

    #[test]
    fn session_detects_tags_and_writes_ndef() {
        let mut session = NfcTagReaderSession::new();
        let tag = NfcTag::new(&[0x04, 0xA2, 0x3B], vec![NdefRecord::text("en", "21")]);
        assert!(matches!(
            session.detect_tag(tag.clone()),
            Err(ServiceError::NotAuthorized(_))
        ));
        session.begin().unwrap();
        assert_eq!(session.state(), NfcSessionState::Active);
        session.detect_tag(tag).unwrap();
        assert_eq!(session.detected_tags().len(), 1);
        assert_eq!(
            session.detected_tags()[0].records[0]
                .text_value()
                .as_deref(),
            Some("21")
        );
        session
            .write_ndef(&[0x04, 0xA2, 0x3B], vec![NdefRecord::text("en", "42")])
            .unwrap();
        assert_eq!(
            session.detected_tags()[0].records[0]
                .text_value()
                .as_deref(),
            Some("42")
        );
        assert!(matches!(
            session.write_ndef(&[0x00], vec![]),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn connect_to_tag_and_restart_polling() {
        let mut session = NfcTagReaderSession::new();
        assert!(matches!(
            session.connect_to_tag(&[0x04]),
            Err(ServiceError::NotAuthorized(_))
        ));
        session.begin().unwrap();
        let tag = NfcTag::new(&[0x04, 0xA2], vec![NdefRecord::text("en", "21")]);
        session.detect_tag(tag).unwrap();
        assert!(matches!(
            session.connect_to_tag(&[0x09]),
            Err(ServiceError::NotFound(_))
        ));
        session.connect_to_tag(&[0x04, 0xA2]).unwrap();
        assert_eq!(session.connected_tag(), Some(&[0x04, 0xA2][..]));
        session.restart_polling().unwrap();
        assert_eq!(session.poll_count(), 1);
        assert_eq!(session.connected_tag(), None);
        assert_eq!(session.detected_tags().len(), 1);
    }

    #[test]
    fn invalidate_ends_the_session() {
        let mut session = NfcTagReaderSession::new();
        session.begin().unwrap();
        session.invalidate("Done");
        assert_eq!(session.state(), NfcSessionState::Invalidated);
        assert_eq!(session.invalidate_message(), Some("Done"));
        assert!(matches!(
            session.detect_tag(NfcTag::new(&[1], vec![])),
            Err(ServiceError::NotAuthorized(_))
        ));
        assert!(matches!(
            session.begin(),
            Ok(())
        ));
    }
}
