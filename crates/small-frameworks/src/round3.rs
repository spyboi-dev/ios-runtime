//! Small frameworks round 3: Safari share-sheet activities and
//! extensions, universal links, structured mail messages and
//! message filtering, ad attribution tokens, tracking request
//! history, biometry lockout, and LocalAuthentication access
//! control.
//!
//! Milestone 65. Nothing here touches the network or a device:
//! Safari activities only record what was performed, extensions
//! are a registry, universal links match against a caller-given
//! domain list, mail is validated but never sent, the filter is
//! a caller-given sender list, attribution tokens are parsed
//! strings, and authentication state is counted in memory.

use crate::{MailAttachment, SmallFrameworkError, TrackingStatus, MAX_ATTACHMENT_BYTES};
use std::collections::{HashMap, HashSet};

/// A custom activity in the Safari share sheet: the title it
/// shows, the activity type, and the URL schemes it accepts.
/// Performing records the call; it never leaves the process.
#[derive(Debug)]
pub struct SafariActivity {
    title: String,
    activity_type: String,
    schemes: Vec<String>,
    performed: u32,
}

impl SafariActivity {
    pub fn new(title: &str, activity_type: &str, schemes: Vec<String>) -> Self {
        Self {
            title: title.to_string(),
            activity_type: activity_type.to_string(),
            schemes,
            performed: 0,
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn activity_type(&self) -> &str {
        &self.activity_type
    }

    /// True when the URL has a scheme this activity accepts.
    pub fn can_perform(&self, url: &str) -> bool {
        let Some(scheme) = url.split("://").next() else {
            return false;
        };
        self.schemes.iter().any(|s| s == scheme)
    }

    /// Perform the activity on a URL it accepts. A URL with an
    /// unlisted scheme is an error and performs nothing.
    pub fn perform(&mut self, url: &str) -> Result<(), SmallFrameworkError> {
        if !self.can_perform(url) {
            return Err(SmallFrameworkError::InvalidUrl(url.to_string()));
        }
        self.performed += 1;
        Ok(())
    }

    pub fn performed(&self) -> u32 {
        self.performed
    }
}

/// One Safari extension: its identifier, enabled state, and the
/// permissions it holds.
#[derive(Debug, Clone)]
pub struct SFSafariExtension {
    pub identifier: String,
    pub enabled: bool,
    pub permissions: Vec<String>,
}

impl SFSafariExtension {
    pub fn new(identifier: &str, permissions: Vec<String>) -> Self {
        Self {
            identifier: identifier.to_string(),
            enabled: false,
            permissions,
        }
    }
}

/// Registry of Safari extensions: register, enable or disable,
/// and check permissions. Enabling an unknown extension is an
/// error.
#[derive(Debug, Default)]
pub struct SafariExtensionManager {
    extensions: HashMap<String, SFSafariExtension>,
}

impl SafariExtensionManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, extension: SFSafariExtension) {
        self.extensions
            .insert(extension.identifier.clone(), extension);
    }

    pub fn set_enabled(
        &mut self,
        identifier: &str,
        enabled: bool,
    ) -> Result<(), SmallFrameworkError> {
        match self.extensions.get_mut(identifier) {
            Some(ext) => {
                ext.enabled = enabled;
                Ok(())
            }
            None => Err(SmallFrameworkError::InvalidState {
                what: format!("unknown Safari extension {identifier}"),
            }),
        }
    }

    pub fn is_enabled(&self, identifier: &str) -> bool {
        self.extensions
            .get(identifier)
            .map(|e| e.enabled)
            .unwrap_or(false)
    }

    pub fn enabled_extensions(&self) -> Vec<&SFSafariExtension> {
        let mut list: Vec<&SFSafariExtension> =
            self.extensions.values().filter(|e| e.enabled).collect();
        list.sort_by(|a, b| a.identifier.cmp(&b.identifier));
        list
    }

    pub fn has_permission(&self, identifier: &str, permission: &str) -> bool {
        self.extensions
            .get(identifier)
            .map(|e| e.permissions.iter().any(|p| p == permission))
            .unwrap_or(false)
    }
}

/// Universal link checker: a list of associated domains. A URL
/// handles when its host matches a domain exactly or a wildcard
/// entry `*.domain`.
#[derive(Debug, Default)]
pub struct UniversalLinkChecker {
    domains: Vec<String>,
}

impl UniversalLinkChecker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_domain(&mut self, domain: &str) {
        if !self.domains.iter().any(|d| d == domain) {
            self.domains.push(domain.to_string());
        }
    }

    pub fn domains(&self) -> &[String] {
        &self.domains
    }

    /// The host part of a URL, or None when the URL has none.
    fn host_of(url: &str) -> Option<&str> {
        let after_scheme = url.split("://").nth(1)?;
        let host = after_scheme.split(['/', '?', '#']).next()?;
        if host.is_empty() {
            None
        } else {
            Some(host)
        }
    }

    pub fn handles(&self, url: &str) -> bool {
        let Some(host) = Self::host_of(url) else {
            return false;
        };
        self.domains.iter().any(|domain| {
            if let Some(suffix) = domain.strip_prefix("*.") {
                host == suffix || host.ends_with(&format!(".{suffix}"))
            } else {
                host == domain
            }
        })
    }
}

/// A structured mail message: recipients, subject, body, and
/// attachments. Validation needs at least one recipient and a
/// total attachment size within the 10 MB cap.
#[derive(Debug, Clone)]
pub struct MailMessage {
    pub recipients: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<MailAttachment>,
}

impl MailMessage {
    pub fn new(recipients: Vec<String>, subject: &str, body: &str) -> Self {
        Self {
            recipients,
            cc: Vec::new(),
            subject: subject.to_string(),
            body: body.to_string(),
            attachments: Vec::new(),
        }
    }

    pub fn total_attachment_bytes(&self) -> usize {
        self.attachments.iter().map(|a| a.size()).sum()
    }

    pub fn validate(&self) -> Result<(), SmallFrameworkError> {
        if self.recipients.is_empty() {
            return Err(SmallFrameworkError::CannotSend {
                what: "mail message has no recipients".to_string(),
            });
        }
        if self.total_attachment_bytes() > MAX_ATTACHMENT_BYTES {
            return Err(SmallFrameworkError::CannotSend {
                what: format!(
                    "attachments total {} bytes, over the {} byte cap",
                    self.total_attachment_bytes(),
                    MAX_ATTACHMENT_BYTES
                ),
            });
        }
        Ok(())
    }
}

/// A mail composer that validates messages and records the ones
/// it sent. Sending goes nowhere; `sent` is the record.
#[derive(Debug)]
pub struct MailComposer {
    can_send: bool,
    sent: Vec<MailMessage>,
}

impl MailComposer {
    pub fn new(can_send: bool) -> Self {
        Self {
            can_send,
            sent: Vec::new(),
        }
    }

    pub fn can_send_mail(&self) -> bool {
        self.can_send
    }

    pub fn send(&mut self, message: MailMessage) -> Result<(), SmallFrameworkError> {
        if !self.can_send {
            return Err(SmallFrameworkError::CannotSend {
                what: "mail is not available on this device".to_string(),
            });
        }
        message.validate()?;
        self.sent.push(message);
        Ok(())
    }

    pub fn sent(&self) -> &[MailMessage] {
        &self.sent
    }

    pub fn sent_count(&self) -> usize {
        self.sent.len()
    }
}

/// What a message filter says about a sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterVerdict {
    Allowed,
    Junk,
    Unknown,
}

/// A message filter over caller-given sender lists: known
/// senders pass, listed junk senders are junk, everyone else is
/// unknown.
#[derive(Debug, Default)]
pub struct MessageFilter {
    known: HashSet<String>,
    junk: HashSet<String>,
}

impl MessageFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_known(&mut self, sender: &str) {
        self.known.insert(sender.to_string());
    }

    pub fn add_junk(&mut self, sender: &str) {
        self.junk.insert(sender.to_string());
    }

    pub fn verdict(&self, sender: &str) -> FilterVerdict {
        if self.junk.contains(sender) {
            FilterVerdict::Junk
        } else if self.known.contains(sender) {
            FilterVerdict::Allowed
        } else {
            FilterVerdict::Unknown
        }
    }
}

/// An ad attribution token: `v<version>:<campaign>:<nonce>`.
/// Parsing is strict; anything else is an invalid URL error
/// naming the bad token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdAttribution {
    version: u32,
    campaign_id: String,
    nonce: String,
}

impl AdAttribution {
    pub fn parse(token: &str) -> Result<Self, SmallFrameworkError> {
        let parts: Vec<&str> = token.split(':').collect();
        if parts.len() != 3 {
            return Err(SmallFrameworkError::InvalidUrl(token.to_string()));
        }
        let version = parts[0]
            .strip_prefix('v')
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| SmallFrameworkError::InvalidUrl(token.to_string()))?;
        if parts[1].is_empty() || parts[2].is_empty() {
            return Err(SmallFrameworkError::InvalidUrl(token.to_string()));
        }
        Ok(Self {
            version,
            campaign_id: parts[1].to_string(),
            nonce: parts[2].to_string(),
        })
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn campaign_id(&self) -> &str {
        &self.campaign_id
    }

    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}

/// One tracking authorization request, recorded per app: the app
/// identifier, the status it resolved to, and the day it was
/// recorded on (days since the epoch, caller-driven).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingRequest {
    pub app: String,
    pub status: TrackingStatus,
    pub day: u64,
}

/// History of tracking authorization requests, per app.
#[derive(Debug, Default)]
pub struct TrackingRequestLog {
    entries: Vec<TrackingRequest>,
}

impl TrackingRequestLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, app: &str, status: TrackingStatus, day: u64) {
        self.entries.push(TrackingRequest {
            app: app.to_string(),
            status,
            day,
        });
    }

    pub fn requests_for(&self, app: &str) -> Vec<&TrackingRequest> {
        self.entries.iter().filter(|e| e.app == app).collect()
    }

    pub fn latest(&self, app: &str) -> Option<&TrackingRequest> {
        self.entries.iter().rev().find(|e| e.app == app)
    }

    pub fn total(&self) -> usize {
        self.entries.len()
    }
}

/// Biometry lockout: failed attempts count up, and the fifth
/// failure locks biometry until it is reset.
#[derive(Debug, Default)]
pub struct BiometryLockout {
    failures: u32,
    locked: bool,
}

/// Failures that lock biometry out.
pub const LOCKOUT_AFTER_FAILURES: u32 = 5;

impl BiometryLockout {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_failure(&mut self) {
        self.failures += 1;
        if self.failures >= LOCKOUT_AFTER_FAILURES {
            self.locked = true;
        }
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn reset(&mut self) {
        self.failures = 0;
        self.locked = false;
    }
}

/// LocalAuthentication access control: which factors the
/// protected item accepts. Biometry, device passcode, and watch
/// unlock are independent flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LAAccessControl {
    pub biometry: bool,
    pub passcode: bool,
    pub watch: bool,
}

impl LAAccessControl {
    pub fn new(biometry: bool, passcode: bool, watch: bool) -> Self {
        Self {
            biometry,
            passcode,
            watch,
        }
    }

    /// Biometry alone, no passcode fallback.
    pub fn biometry_only() -> Self {
        Self::new(true, false, false)
    }

    /// Passcode fallback, no biometry.
    pub fn passcode_only() -> Self {
        Self::new(false, true, false)
    }

    pub fn requires_biometry(&self) -> bool {
        self.biometry
    }

    pub fn allows_passcode_fallback(&self) -> bool {
        self.passcode
    }

    pub fn allows_watch(&self) -> bool {
        self.watch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safari_activity_performs_only_for_listed_schemes() {
        let mut activity = SafariActivity::new(
            "Save PDF",
            "com.spyboy.save-pdf",
            vec!["https".to_string()],
        );
        assert!(activity.can_perform("https://example.com/doc"));
        assert!(!activity.can_perform("ftp://example.com/doc"));
        assert!(activity.perform("https://example.com/doc").is_ok());
        assert!(activity.perform("ftp://example.com/doc").is_err());
        assert_eq!(activity.performed(), 1);
    }

    #[test]
    fn extension_manager_enable_disable_and_permissions() {
        let mut manager = SafariExtensionManager::new();
        manager.register(SFSafariExtension::new(
            "com.spyboy.blocker",
            vec!["webNavigation".to_string(), "tabs".to_string()],
        ));
        manager.register(SFSafariExtension::new("com.spyboy.reader", vec![]));
        assert!(manager
            .set_enabled("com.spyboy.blocker", true)
            .is_ok());
        assert!(manager.set_enabled("com.spyboy.ghost", true).is_err());
        assert!(manager.is_enabled("com.spyboy.blocker"));
        assert!(!manager.is_enabled("com.spyboy.reader"));
        assert_eq!(manager.enabled_extensions().len(), 1);
        assert!(manager.has_permission("com.spyboy.blocker", "tabs"));
        assert!(!manager.has_permission("com.spyboy.blocker", "cookies"));
        assert!(!manager.has_permission("com.spyboy.ghost", "tabs"));
    }

    #[test]
    fn universal_link_matches_exact_and_wildcard_domains() {
        let mut checker = UniversalLinkChecker::new();
        checker.register_domain("spytube.in");
        checker.register_domain("*.example.com");
        checker.register_domain("spytube.in");
        assert_eq!(checker.domains().len(), 2);
        assert!(checker.handles("https://spytube.in/watch/42"));
        assert!(checker.handles("https://app.example.com/item"));
        assert!(checker.handles("https://example.com/item"));
        assert!(!checker.handles("https://other.com/item"));
        assert!(!checker.handles("not-a-url"));
    }

    #[test]
    fn mail_message_validates_recipients_and_attachment_cap() {
        let mut composer = MailComposer::new(true);
        let no_recipients = MailMessage::new(vec![], "Hi", "body");
        assert!(composer.send(no_recipients).is_err());
        let mut big = MailMessage::new(
            vec!["a@example.com".to_string()],
            "Hi",
            "body",
        );
        big.attachments
            .push(MailAttachment::new("big.bin", "application/octet-stream", vec![0u8; 11 * 1024 * 1024]));
        assert!(composer.send(big).is_err());
        let mut ok = MailMessage::new(
            vec!["a@example.com".to_string()],
            "Hi",
            "body",
        );
        ok.attachments
            .push(MailAttachment::new("small.txt", "text/plain", b"hello".to_vec()));
        assert!(composer.send(ok).is_ok());
        assert_eq!(composer.sent_count(), 1);

        let mut offline = MailComposer::new(false);
        let msg = MailMessage::new(vec!["a@example.com".to_string()], "Hi", "body");
        assert!(offline.send(msg).is_err());
    }

    #[test]
    fn message_filter_known_junk_and_unknown() {
        let mut filter = MessageFilter::new();
        filter.add_known("+91-90000-00000");
        filter.add_junk("spam-sender");
        assert_eq!(filter.verdict("+91-90000-00000"), FilterVerdict::Allowed);
        assert_eq!(filter.verdict("spam-sender"), FilterVerdict::Junk);
        assert_eq!(filter.verdict("stranger"), FilterVerdict::Unknown);
    }

    #[test]
    fn ad_attribution_parses_version_campaign_nonce() {
        let token = AdAttribution::parse("v3:summer-sale:abc123").unwrap();
        assert_eq!(token.version(), 3);
        assert_eq!(token.campaign_id(), "summer-sale");
        assert_eq!(token.nonce(), "abc123");
        assert!(AdAttribution::parse("v3:summer-sale").is_err());
        assert!(AdAttribution::parse("3:summer-sale:abc123").is_err());
        assert!(AdAttribution::parse("v3::abc123").is_err());
    }

    #[test]
    fn tracking_log_records_per_app_and_latest() {
        let mut log = TrackingRequestLog::new();
        log.record("com.spyboy.app", TrackingStatus::Authorized, 20_000);
        log.record("com.spyboy.app", TrackingStatus::Denied, 20_001);
        log.record("com.other.app", TrackingStatus::Authorized, 20_001);
        assert_eq!(log.total(), 3);
        assert_eq!(log.requests_for("com.spyboy.app").len(), 2);
        let latest = log.latest("com.spyboy.app").unwrap();
        assert_eq!(latest.status, TrackingStatus::Denied);
        assert_eq!(latest.day, 20_001);
        assert!(log.latest("com.missing.app").is_none());
    }

    #[test]
    fn biometry_lockout_after_five_failures() {
        let mut lockout = BiometryLockout::new();
        for _ in 0..4 {
            lockout.record_failure();
        }
        assert!(!lockout.is_locked());
        lockout.record_failure();
        assert!(lockout.is_locked());
        assert_eq!(lockout.failures(), 5);
        lockout.reset();
        assert!(!lockout.is_locked());
        assert_eq!(lockout.failures(), 0);
    }

    #[test]
    fn access_control_flags() {
        let bio = LAAccessControl::biometry_only();
        assert!(bio.requires_biometry());
        assert!(!bio.allows_passcode_fallback());
        assert!(!bio.allows_watch());
        let pass = LAAccessControl::passcode_only();
        assert!(!pass.requires_biometry());
        assert!(pass.allows_passcode_fallback());
        let watch = LAAccessControl::new(true, true, true);
        assert!(watch.allows_watch());
    }
}
