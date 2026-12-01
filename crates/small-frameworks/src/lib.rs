//! Small iOS frameworks: SafariServices, MessageUI, AdSupport,
//! AppTrackingTransparency, and LocalAuthentication. Each one keeps
//! real state and fails with a typed error outside its state machine.
//! Nothing here touches the network or a device: the Safari view
//! loads no page, mail and messages go nowhere, the advertising
//! identifier is a fixed test UUID, tracking authorization is
//! caller-controlled, and authentication passes in test mode.

pub mod adsupport;
pub mod localauth;
pub mod message;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod safari;
pub mod tracking;

pub use adsupport::IdentifierManager;
pub use localauth::{AuthContext, AuthPolicy};
pub use message::{MailComposeViewController, MailResult, MessageComposeViewController, MessageResult};
pub use round2::{
    LABiometryType, LAError, MailAttachment, MAX_ATTACHMENT_BYTES, SFContentBlocker,
    SFContentBlockerManager, SFAuthenticationSession,
};
pub use round3::{
    AdAttribution, BiometryLockout, FilterVerdict, LAAccessControl, LOCKOUT_AFTER_FAILURES,
    MailComposer, MailMessage, MessageFilter, SafariActivity, SafariExtensionManager,
    SFSafariExtension, TrackingRequest, TrackingRequestLog, UniversalLinkChecker,
};
pub use round4::{
    AttachmentBudget4, AttributionPayload4, AuthMethod4, AuthOutcome4, BlockerAction4,
    BlockerRule4, BlockerVerdict4, ContentBlockerRules4, DismissButtonStyle4,
    IdentifierRotation4, MessageComposer4, PolicyEvaluator4, PromptState4,
    RecipientValidator4, RotationRecord4, SafariConfiguration4, SafariSession4,
    TrackingPromptQueue4, sms_segment_count,
};
pub use safari::SafariViewController;
pub use tracking::{TrackingManager, TrackingStatus};

use std::fmt;

/// One error type for the small frameworks. Every failure names the
/// framework state that refused the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmallFrameworkError {
    InvalidUrl(String),
    InvalidState { what: String },
    CannotSend { what: String },
    NotAvailable { what: String },
    AuthenticationFailed,
}

impl fmt::Display for SmallFrameworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SmallFrameworkError::InvalidUrl(url) => write!(f, "invalid URL: {url}"),
            SmallFrameworkError::InvalidState { what } => write!(f, "invalid state: {what}"),
            SmallFrameworkError::CannotSend { what } => write!(f, "cannot send: {what}"),
            SmallFrameworkError::NotAvailable { what } => write!(f, "not available: {what}"),
            SmallFrameworkError::AuthenticationFailed => write!(f, "authentication failed"),
        }
    }
}

impl std::error::Error for SmallFrameworkError {}

#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use guest_memory::RealMapping;
    use ipa_loader::launch_ipa;
    use native_executor::{enter_guest, GuestState};

    const GUEST_42: &[u8] = &[0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    /// Launch, tracking authorization, Safari view, guest return.
    /// The launched IPA is the project's own test IPA: the real
    /// calculator IPA is not used here because its view controller
    /// does not compile against the stub SDK (see
    /// docs/ARCHITECTURE.md, "Real app attempt"), and the cloned
    /// app code was not built or run after it failed an
    /// execution-risk check.
    #[test]
    fn launch_tracking_safari_guest_returns_42() {
        let dir = std::env::temp_dir().join("ios-runtime-m17-launch");
        let _ = std::fs::remove_dir_all(&dir);
        let ipa = include_bytes!("../../../tests/fixtures/test-app.ipa");
        let launched = launch_ipa(ipa, &dir, 2).expect("launch works");
        assert_eq!(launched.bundle_id, "com.spyboy.testapp");
        assert!(launched.window_visible);
        assert_eq!(
            launched.log,
            vec![
                "ipa_parsed",
                "frameworks_resolved",
                "initializers_run",
                "didFinishLaunching",
                "didBecomeActive",
                "window_key_and_visible",
                "run_loop_started",
                "run_loop_finished",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);

        let mut tracking = TrackingManager::new();
        assert_eq!(tracking.status(), TrackingStatus::NotDetermined);
        assert_eq!(
            tracking.request_tracking_authorization(),
            TrackingStatus::Authorized
        );
        assert_eq!(tracking.status(), TrackingStatus::Authorized);

        let mut safari = SafariViewController::new("https://example.com").unwrap();
        safari.present().unwrap();
        assert!(safari.is_presented());
        safari.dismiss().unwrap();
        assert!(!safari.is_presented());
        assert_eq!(safari.events(), &["presented", "dismissed"]);

        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }
}
