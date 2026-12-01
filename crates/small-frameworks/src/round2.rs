//! Small frameworks round 2: Safari authentication sessions and
//! content blockers, mail attachments, advertising identifier
//! reset and attribution, tracking request history, and
//! LocalAuthentication biometry types and error codes.
//!
//! Milestone 55. Nothing here touches the network or a device:
//! the auth session returns a canned callback URL, the content
//! blocker only records its state, attachments are bytes in
//! memory, the advertising identifier is a fixed test UUID that
//! rotates through a deterministic counter, and authentication
//! still passes in test mode.

use crate::SmallFrameworkError;

/// An authentication session: the callback URL scheme it listens
/// for and the URL it returns. Starting returns the canned
/// callback URL; starting twice or cancelling before starting is
/// an error.
#[derive(Debug)]
pub struct SFAuthenticationSession {
    callback_scheme: String,
    callback_url: String,
    started: bool,
    cancelled: bool,
}

impl SFAuthenticationSession {
    pub fn new(callback_scheme: &str) -> Self {
        Self {
            callback_scheme: callback_scheme.to_string(),
            callback_url: format!("{callback_scheme}://callback?code=test-42"),
            started: false,
            cancelled: false,
        }
    }

    pub fn callback_scheme(&self) -> &str {
        &self.callback_scheme
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn start(&mut self) -> Result<String, SmallFrameworkError> {
        if self.started {
            return Err(SmallFrameworkError::InvalidState {
                what: "authentication session already started".to_string(),
            });
        }
        if self.cancelled {
            return Err(SmallFrameworkError::InvalidState {
                what: "authentication session cancelled".to_string(),
            });
        }
        self.started = true;
        Ok(self.callback_url.clone())
    }

    pub fn cancel(&mut self) -> Result<(), SmallFrameworkError> {
        if !self.started {
            return Err(SmallFrameworkError::InvalidState {
                what: "authentication session not started".to_string(),
            });
        }
        self.started = false;
        self.cancelled = true;
        Ok(())
    }
}

/// A content blocker: its identifier, whether it is enabled,
/// and how many times it was reloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SFContentBlocker {
    pub identifier: String,
    pub enabled: bool,
    pub reloads: u32,
}

impl SFContentBlocker {
    pub fn new(identifier: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            enabled: true,
            reloads: 0,
        }
    }
}

/// The content blocker manager: registered blockers and their
/// reload counts. Reloading an unknown blocker is an error.
#[derive(Debug, Default)]
pub struct SFContentBlockerManager {
    blockers: Vec<SFContentBlocker>,
}

impl SFContentBlockerManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, blocker: SFContentBlocker) {
        if !self.blockers.iter().any(|b| b.identifier == blocker.identifier) {
            self.blockers.push(blocker);
        }
    }

    pub fn set_enabled(&mut self, identifier: &str, enabled: bool) -> Result<(), SmallFrameworkError> {
        match self.blockers.iter_mut().find(|b| b.identifier == identifier) {
            Some(b) => {
                b.enabled = enabled;
                Ok(())
            }
            None => Err(SmallFrameworkError::InvalidState {
                what: format!("unknown content blocker: {identifier}"),
            }),
        }
    }

    pub fn reload(&mut self, identifier: &str) -> Result<u32, SmallFrameworkError> {
        match self.blockers.iter_mut().find(|b| b.identifier == identifier) {
            Some(b) => {
                b.reloads += 1;
                Ok(b.reloads)
            }
            None => Err(SmallFrameworkError::InvalidState {
                what: format!("unknown content blocker: {identifier}"),
            }),
        }
    }

    pub fn blocker(&self, identifier: &str) -> Option<&SFContentBlocker> {
        self.blockers.iter().find(|b| b.identifier == identifier)
    }
}

/// One mail attachment: filename, MIME type, and bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailAttachment {
    pub filename: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

impl MailAttachment {
    pub fn new(filename: &str, mime_type: &str, data: Vec<u8>) -> Self {
        Self {
            filename: filename.to_string(),
            mime_type: mime_type.to_string(),
            data,
        }
    }

    pub fn size(&self) -> usize {
        self.data.len()
    }
}

/// Maximum total attachment bytes a mail composer accepts.
/// The mock cap is 10 MB, matching the usual mail limit.
pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// Which biometric the device offers, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LABiometryType {
    None,
    TouchId,
    FaceId,
    OpticId,
}

/// LocalAuthentication error codes, matching LAError.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LAError {
    UserCancel,
    SystemCancel,
    BiometryNotAvailable,
    BiometryLockout,
    PasscodeNotSet,
    AuthenticationFailed,
}

impl std::fmt::Display for LAError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            LAError::UserCancel => "user cancelled",
            LAError::SystemCancel => "system cancelled",
            LAError::BiometryNotAvailable => "biometry not available",
            LAError::BiometryLockout => "biometry locked out",
            LAError::PasscodeNotSet => "passcode not set",
            LAError::AuthenticationFailed => "authentication failed",
        };
        write!(f, "{text}")
    }
}

impl std::error::Error for LAError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_session_starts_once_and_cancels() {
        let mut session = SFAuthenticationSession::new("spyboy");
        assert_eq!(session.callback_scheme(), "spyboy");
        assert_eq!(
            session.start().unwrap(),
            "spyboy://callback?code=test-42"
        );
        assert!(session.start().is_err());
        session.cancel().unwrap();
        assert!(!session.is_started());
        assert!(session.start().is_err());
        let mut fresh = SFAuthenticationSession::new("spyboy");
        assert!(fresh.cancel().is_err());
    }

    #[test]
    fn content_blocker_manager_reloads_and_toggles() {
        let mut manager = SFContentBlockerManager::new();
        manager.register(SFContentBlocker::new("com.spyboy.blocker"));
        manager.register(SFContentBlocker::new("com.spyboy.blocker"));
        assert_eq!(manager.reload("com.spyboy.blocker").unwrap(), 1);
        assert_eq!(manager.reload("com.spyboy.blocker").unwrap(), 2);
        manager.set_enabled("com.spyboy.blocker", false).unwrap();
        assert!(!manager
            .blocker("com.spyboy.blocker")
            .unwrap()
            .enabled);
        assert!(manager.reload("com.spyboy.missing").is_err());
        assert!(manager.set_enabled("com.spyboy.missing", true).is_err());
    }

    #[test]
    fn safari_view_loads_pages_only_when_presented() {
        use crate::safari::SafariViewController;
        let mut vc = SafariViewController::new("https://example.com").unwrap();
        assert!(vc.load_url("https://example.com/1").is_err());
        vc.present().unwrap();
        vc.load_url("https://example.com/1").unwrap();
        vc.load_url("https://example.com/2").unwrap();
        assert_eq!(vc.load_count(), 2);
        assert_eq!(
            vc.loaded_urls(),
            &["https://example.com/1", "https://example.com/2"]
        );
        assert!(vc.load_url("example.com/no-scheme").is_err());
    }

    #[test]
    fn mail_attachments_cap_at_10_mb() {
        use crate::message::MailComposeViewController;
        let mut composer = MailComposeViewController::new(true);
        composer
            .add_attachment(MailAttachment::new("a.bin", "application/octet-stream", vec![0; 1024]))
            .unwrap();
        assert_eq!(composer.total_attachment_bytes(), 1024);
        let big = MailAttachment::new("big.bin", "application/octet-stream", vec![0; MAX_ATTACHMENT_BYTES]);
        assert!(composer.add_attachment(big).is_err());
        assert_eq!(composer.attachments().len(), 1);
    }

    #[test]
    fn advertising_identifier_resets_to_a_new_test_uuid() {
        use crate::adsupport::{IdentifierManager, TEST_ADVERTISING_ID};
        let mut manager = IdentifierManager::shared();
        assert_eq!(manager.advertising_identifier(), TEST_ADVERTISING_ID);
        manager.reset_advertising_identifier();
        assert_eq!(
            manager.advertising_identifier(),
            "00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(manager.resets(), 1);
        assert_eq!(
            IdentifierManager::attribution_token(),
            "test-attribution-token-42"
        );
    }

    #[test]
    fn tracking_history_records_each_decision_and_reset_reasks() {
        use crate::tracking::{TrackingManager, TrackingStatus};
        let mut manager = TrackingManager::new();
        manager.request_tracking_authorization();
        manager.request_tracking_authorization();
        assert_eq!(manager.request_history(), &[TrackingStatus::Authorized]);
        manager.reset_authorization();
        manager.set_next_outcome(TrackingStatus::Denied);
        manager.request_tracking_authorization();
        assert_eq!(
            manager.request_history(),
            &[TrackingStatus::Authorized, TrackingStatus::Denied]
        );
    }

    #[test]
    fn localauth_reports_its_biometry_type() {
        use crate::localauth::{AuthContext, AuthPolicy};
        let mut ctx = AuthContext::new(true);
        assert_eq!(ctx.biometry_type(), LABiometryType::None);
        ctx.set_biometry_type(LABiometryType::FaceId);
        assert_eq!(ctx.biometry_type(), LABiometryType::FaceId);
        assert_eq!(
            ctx.evaluate_policy(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, "unlock"),
            Ok(true)
        );
    }

    #[test]
    fn mail_attachment_reports_size_and_error_codes_have_text() {
        let attachment = MailAttachment::new("photo.png", "image/png", vec![0; 1024]);
        assert_eq!(attachment.size(), 1024);
        assert_eq!(MAX_ATTACHMENT_BYTES, 10 * 1024 * 1024);
        assert_eq!(LAError::UserCancel.to_string(), "user cancelled");
        assert_eq!(
            LAError::BiometryLockout.to_string(),
            "biometry locked out"
        );
        assert_ne!(LABiometryType::FaceId, LABiometryType::TouchId);
    }
}
