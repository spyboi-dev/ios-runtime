//! CoreNFC round 2: `NFCNDEFReaderSession`.
//!
//! Milestone 54. The NDEF reader session is the read-only half
//! of CoreNFC: it begins, the host delivers NDEF messages it
//! read from tags, and it invalidates with a message. It shares
//! the session state enum with the tag reader session. There is
//! no real NFC radio: the host delivers mock messages.

use crate::ndef::NFCNDEFMessage;
use crate::{NfcSessionState, ServiceError};

/// `NFCNDEFReaderSession`. `begin` activates it; the host
/// delivers messages through `detect_ndef_message`; `invalidate`
/// ends it with a message for the user.
pub struct NFCNDEFReaderSession {
    state: NfcSessionState,
    alert_message: Option<String>,
    invalidate_message: Option<String>,
    detected: Vec<NFCNDEFMessage>,
}

impl NFCNDEFReaderSession {
    pub fn new() -> Self {
        Self {
            state: NfcSessionState::Inactive,
            alert_message: None,
            invalidate_message: None,
            detected: Vec::new(),
        }
    }

    pub fn state(&self) -> NfcSessionState {
        self.state
    }

    /// The message shown while the session scans. Needs an
    /// active session.
    pub fn set_alert_message(&mut self, message: &str) -> Result<(), ServiceError> {
        if self.state != NfcSessionState::Active {
            return Err(ServiceError::NotAuthorized(
                "NFC session is not active".to_string(),
            ));
        }
        self.alert_message = Some(message.to_string());
        Ok(())
    }

    pub fn alert_message(&self) -> Option<&str> {
        self.alert_message.as_deref()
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

    /// Deliver an NDEF message read from a tag. Needs an active
    /// session.
    pub fn detect_ndef_message(&mut self, message: NFCNDEFMessage) -> Result<(), ServiceError> {
        if self.state != NfcSessionState::Active {
            return Err(ServiceError::NotAuthorized(
                "NFC session is not active".to_string(),
            ));
        }
        self.detected.push(message);
        Ok(())
    }

    pub fn detected_messages(&self) -> &[NFCNDEFMessage] {
        &self.detected
    }
}

impl Default for NFCNDEFReaderSession {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndef::NFCNDEFPayload;

    fn message_with_text(text: &str) -> NFCNDEFMessage {
        NFCNDEFMessage::new(vec![NFCNDEFPayload::text_payload("en", text)])
    }

    #[test]
    fn ndef_reader_session_delivers_messages() {
        let mut session = NFCNDEFReaderSession::new();
        assert!(matches!(
            session.detect_ndef_message(message_with_text("21")),
            Err(ServiceError::NotAuthorized(_))
        ));
        assert!(matches!(
            session.set_alert_message("Scan"),
            Err(ServiceError::NotAuthorized(_))
        ));
        session.begin().unwrap();
        session.set_alert_message("Hold near tag").unwrap();
        assert_eq!(session.alert_message(), Some("Hold near tag"));
        session.detect_ndef_message(message_with_text("21")).unwrap();
        session.detect_ndef_message(message_with_text("42")).unwrap();
        assert_eq!(session.detected_messages().len(), 2);
        assert_eq!(
            NFCNDEFPayload::decode_text(&session.detected_messages()[0].records[0])
                .map(|(_, text)| text)
                .as_deref(),
            Some("21")
        );
        session.invalidate("Done");
        assert_eq!(session.state(), NfcSessionState::Invalidated);
        assert_eq!(session.invalidate_message(), Some("Done"));
        assert!(matches!(
            session.detect_ndef_message(message_with_text("x")),
            Err(ServiceError::NotAuthorized(_))
        ));
    }
}
