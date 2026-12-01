//! Small frameworks round 4: Safari configuration validation,
//! content-blocker rule matching and a browsing session;
//! MessageUI recipient validation, an attachment budget and a
//! message composer with segment counting; AdSupport identifier
//! rotation history and attribution payloads; a tracking prompt
//! queue with one prompt at a time; LocalAuthentication policy
//! evaluation with passcode fallback and timed lockout.
//!
//! Milestone 72. Nothing here touches the network or a device:
//! Safari loads no page, mail and messages go nowhere, the
//! advertising identifier stays a fixed test UUID, tracking
//! prompts resolve on caller input, and authentication passes
//! or fails on caller-set switches.

use crate::adsupport::IdentifierManager;
use crate::localauth::{AuthContext, AuthPolicy};
use crate::message::{MessageComposeViewController, MessageResult};
use crate::round2::{LABiometryType, MAX_ATTACHMENT_BYTES};
use crate::round3::BiometryLockout;
use crate::safari::SafariViewController;
use crate::tracking::TrackingStatus;
use crate::SmallFrameworkError;
use std::collections::HashMap;

// ---------------------------------------------------------------- SafariServices

/// The dismiss button style of a Safari view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DismissButtonStyle4 {
    #[default]
    Done,
    Close,
    Cancel,
}

/// `SFSafariViewController.Configuration`: reader mode, bar
/// collapsing, dismiss style, and bar/control tints.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SafariConfiguration4 {
    pub enters_reader_if_available: bool,
    pub bar_collapsing_enabled: bool,
    pub dismiss_button_style: DismissButtonStyle4,
    pub preferred_bar_tint: Option<(u8, u8, u8)>,
    pub preferred_control_tint: Option<(u8, u8, u8)>,
}

impl SafariConfiguration4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Two combinations are refused: a control tint with no bar
    /// tint to sit on, and bar collapsing with a Cancel dismiss
    /// button (the collapsed bar would hide the only way out).
    pub fn validate(&self) -> Result<(), SmallFrameworkError> {
        if self.preferred_control_tint.is_some() && self.preferred_bar_tint.is_none() {
            return Err(SmallFrameworkError::InvalidState {
                what: "control tint requires a bar tint".to_string(),
            });
        }
        if self.bar_collapsing_enabled
            && self.dismiss_button_style == DismissButtonStyle4::Cancel
        {
            return Err(SmallFrameworkError::InvalidState {
                what: "bar collapsing cannot hide a Cancel button".to_string(),
            });
        }
        Ok(())
    }

    /// Build a Safari view with this configuration applied.
    pub fn make_controller(
        &self,
        url: &str,
    ) -> Result<SafariViewController, SmallFrameworkError> {
        self.validate()?;
        SafariViewController::with_reader(url, self.enters_reader_if_available)
    }
}

/// What a content-blocker rule does when it matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockerAction4 {
    Block,
    BlockCookies,
    CssDisplayNone(String),
    IgnorePreviousRules,
}

/// One content-blocker rule: a URL substring filter, an
/// optional resource type, and an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerRule4 {
    pub url_filter: String,
    pub resource_type: Option<String>,
    pub action: BlockerAction4,
}

impl BlockerRule4 {
    pub fn new(url_filter: &str, action: BlockerAction4) -> Self {
        Self {
            url_filter: url_filter.to_string(),
            resource_type: None,
            action,
        }
    }

    pub fn for_resource(mut self, resource_type: &str) -> Self {
        self.resource_type = Some(resource_type.to_string());
        self
    }

    fn matches(&self, url: &str, resource_type: &str) -> bool {
        if let Some(want) = &self.resource_type {
            if want != resource_type {
                return false;
            }
        }
        url.contains(&self.url_filter)
    }
}

/// The compiled verdict for one load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockerVerdict4 {
    Allow,
    Block,
    BlockCookies,
    Hide(String),
}

/// A compiled content-blocker rule list. Rules run in order;
/// `IgnorePreviousRules` drops every earlier match, as in
/// WebKit's content blocker semantics.
#[derive(Debug, Clone, PartialEq)]
pub struct ContentBlockerRules4 {
    rules: Vec<BlockerRule4>,
}

impl ContentBlockerRules4 {
    pub fn compile(rules: Vec<BlockerRule4>) -> Result<Self, SmallFrameworkError> {
        for rule in &rules {
            if rule.url_filter.is_empty() {
                return Err(SmallFrameworkError::InvalidState {
                    what: "content blocker rule has an empty URL filter".to_string(),
                });
            }
            if let BlockerAction4::CssDisplayNone(selector) = &rule.action {
                if selector.is_empty() {
                    return Err(SmallFrameworkError::InvalidState {
                        what: "css-display-none rule has an empty selector".to_string(),
                    });
                }
            }
        }
        Ok(Self { rules })
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// The verdict for loading `url` as `resource_type`
    /// ("image", "script", "document", ...). The last matching
    /// action wins; a matched `IgnorePreviousRules` clears all
    /// matches before it.
    pub fn verdict(&self, url: &str, resource_type: &str) -> BlockerVerdict4 {
        let mut verdict = BlockerVerdict4::Allow;
        for rule in &self.rules {
            if !rule.matches(url, resource_type) {
                continue;
            }
            match &rule.action {
                BlockerAction4::Block => verdict = BlockerVerdict4::Block,
                BlockerAction4::BlockCookies => verdict = BlockerVerdict4::BlockCookies,
                BlockerAction4::CssDisplayNone(selector) => {
                    verdict = BlockerVerdict4::Hide(selector.clone())
                }
                BlockerAction4::IgnorePreviousRules => verdict = BlockerVerdict4::Allow,
            }
        }
        verdict
    }
}

/// A browsing session over a Safari view: back/forward history
/// on top of the view's load record.
pub struct SafariSession4 {
    controller: SafariViewController,
    history: Vec<String>,
    index: usize,
}

impl SafariSession4 {
    pub fn new(url: &str) -> Result<Self, SmallFrameworkError> {
        let mut controller = SafariViewController::new(url)?;
        controller.present()?;
        controller.load_url(url)?;
        Ok(Self {
            controller,
            history: vec![url.to_string()],
            index: 0,
        })
    }

    /// Load a URL, dropping any forward history.
    pub fn navigate(&mut self, url: &str) -> Result<(), SmallFrameworkError> {
        self.controller.load_url(url)?;
        self.history.truncate(self.index + 1);
        self.history.push(url.to_string());
        self.index += 1;
        Ok(())
    }

    pub fn go_back(&mut self) -> bool {
        if self.index == 0 {
            return false;
        }
        self.index -= 1;
        true
    }

    pub fn go_forward(&mut self) -> bool {
        if self.index + 1 >= self.history.len() {
            return false;
        }
        self.index += 1;
        true
    }

    pub fn current_url(&self) -> &str {
        &self.history[self.index]
    }

    pub fn can_go_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.index + 1 < self.history.len()
    }

    /// Total page loads the view recorded, history moves not
    /// included.
    pub fn page_count(&self) -> usize {
        self.controller.load_count()
    }
}

// ---------------------------------------------------------------- MessageUI

/// Recipient validation for mail and message composers.
pub struct RecipientValidator4;

impl RecipientValidator4 {
    /// One `@`, a non-empty local part, a dotted domain, no
    /// whitespace.
    pub fn validate_email(address: &str) -> Result<(), SmallFrameworkError> {
        let invalid = || SmallFrameworkError::InvalidState {
            what: format!("invalid email address: {address}"),
        };
        if address.chars().any(char::is_whitespace) {
            return Err(invalid());
        }
        let (local, domain) = address.split_once('@').ok_or_else(invalid)?;
        if local.is_empty() || domain.is_empty() || domain.contains('@') {
            return Err(invalid());
        }
        let (host, tld) = domain.rsplit_once('.').ok_or_else(invalid)?;
        if host.is_empty() || tld.len() < 2 {
            return Err(invalid());
        }
        Ok(())
    }

    /// Digits with an optional leading `+`; spaces, dashes and
    /// parentheses are separators. 7 to 15 digits.
    pub fn validate_phone(number: &str) -> Result<(), SmallFrameworkError> {
        let digits: String = number.chars().filter(|c| c.is_ascii_digit()).collect();
        let allowed = number
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'));
        if !allowed || !(7..=15).contains(&digits.len()) {
            return Err(SmallFrameworkError::InvalidState {
                what: format!("invalid phone number: {number}"),
            });
        }
        Ok(())
    }

    /// Split recipients into (valid, invalid) by email rules.
    pub fn partition_emails(recipients: &[String]) -> (Vec<String>, Vec<String>) {
        let mut valid = Vec::new();
        let mut invalid = Vec::new();
        for recipient in recipients {
            if Self::validate_email(recipient).is_ok() {
                valid.push(recipient.clone());
            } else {
                invalid.push(recipient.clone());
            }
        }
        (valid, invalid)
    }
}

/// Attachment accounting against the 10 MB mail cap, by name.
#[derive(Debug, Clone, Default)]
pub struct AttachmentBudget4 {
    attachments: Vec<(String, usize)>,
}

impl AttachmentBudget4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn used(&self) -> usize {
        self.attachments.iter().map(|(_, size)| size).sum()
    }

    pub fn remaining(&self) -> usize {
        MAX_ATTACHMENT_BYTES - self.used()
    }

    /// Add an attachment; returns the bytes left. Over the cap
    /// is `CannotSend` and nothing is added.
    pub fn add(&mut self, name: &str, size: usize) -> Result<usize, SmallFrameworkError> {
        if self.used() + size > MAX_ATTACHMENT_BYTES {
            return Err(SmallFrameworkError::CannotSend {
                what: format!("attachment {name} exceeds the 10 MB limit"),
            });
        }
        self.attachments.push((name.to_string(), size));
        Ok(self.remaining())
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.attachments.len();
        self.attachments.retain(|(n, _)| n != name);
        self.attachments.len() != before
    }

    pub fn count(&self) -> usize {
        self.attachments.len()
    }
}

/// SMS segment counting: 160 GSM characters in one segment,
/// 153 per segment once concatenated.
pub fn sms_segment_count(body: &str) -> usize {
    let chars = body.chars().count();
    if chars == 0 {
        return 0;
    }
    if chars <= 160 {
        1
    } else {
        chars.div_ceil(153)
    }
}

/// A message composer over `MFMessageComposeViewController`:
/// recipients validated as phone numbers, body segment-counted,
/// send resolves through the sheet's result.
pub struct MessageComposer4 {
    sheet: MessageComposeViewController,
}

impl MessageComposer4 {
    pub fn new(can_send: bool) -> Self {
        Self {
            sheet: MessageComposeViewController::new(can_send),
        }
    }

    pub fn set_recipients(&mut self, recipients: Vec<String>) -> Result<(), SmallFrameworkError> {
        for recipient in &recipients {
            RecipientValidator4::validate_phone(recipient)?;
        }
        self.sheet.set_recipients(recipients);
        Ok(())
    }

    pub fn set_body(&mut self, body: &str) {
        self.sheet.set_body(body);
    }

    pub fn segment_count(&self) -> usize {
        sms_segment_count(self.sheet.body())
    }

    pub fn present(&mut self) -> Result<(), SmallFrameworkError> {
        self.sheet.present()
    }

    /// Dismiss with a result. Sending with no recipients is
    /// `CannotSend`.
    pub fn finish(&mut self, result: MessageResult) -> Result<MessageResult, SmallFrameworkError> {
        if result == MessageResult::Sent && self.sheet.recipients().is_empty() {
            return Err(SmallFrameworkError::CannotSend {
                what: "message has no recipients".to_string(),
            });
        }
        self.sheet.dismiss(result)?;
        Ok(result)
    }

    pub fn result(&self) -> Option<MessageResult> {
        self.sheet.result()
    }
}

// ---------------------------------------------------------------- AdSupport

/// One identifier rotation: the day it happened and the ids on
/// either side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotationRecord4 {
    pub day: u64,
    pub previous_id: String,
    pub new_id: String,
}

/// Identifier rotation history over `ASIdentifierManager`.
pub struct IdentifierRotation4 {
    manager: IdentifierManager,
    log: Vec<RotationRecord4>,
}

impl IdentifierRotation4 {
    pub fn new() -> Self {
        Self {
            manager: IdentifierManager::shared(),
            log: Vec::new(),
        }
    }

    pub fn current_id(&self) -> &str {
        self.manager.advertising_identifier()
    }

    /// Rotate the identifier on `day` (caller-driven).
    pub fn rotate(&mut self, day: u64) -> &RotationRecord4 {
        let previous_id = self.manager.advertising_identifier().to_string();
        self.manager.reset_advertising_identifier();
        let new_id = self.manager.advertising_identifier().to_string();
        self.log.push(RotationRecord4 {
            day,
            previous_id,
            new_id,
        });
        self.log.last().unwrap()
    }

    pub fn rotations(&self) -> &[RotationRecord4] {
        &self.log
    }

    /// The identifier in effect on `day`: the initial test UUID
    /// before the first rotation.
    pub fn identifier_on(&self, day: u64) -> String {
        let mut id = crate::adsupport::TEST_ADVERTISING_ID.to_string();
        for record in &self.log {
            if record.day <= day {
                id = record.new_id.clone();
            }
        }
        id
    }
}

impl Default for IdentifierRotation4 {
    fn default() -> Self {
        Self::new()
    }
}

/// A parsed attribution payload: `campaign=..;source=..` with
/// optional medium and term. Campaign and source are required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributionPayload4 {
    pub campaign: String,
    pub source: String,
    pub medium: Option<String>,
    pub term: Option<String>,
}

impl AttributionPayload4 {
    pub fn parse(payload: &str) -> Result<Self, SmallFrameworkError> {
        let invalid = || SmallFrameworkError::InvalidUrl(payload.to_string());
        let mut campaign = None;
        let mut source = None;
        let mut medium = None;
        let mut term = None;
        for pair in payload.split(';') {
            let (key, value) = pair.split_once('=').ok_or_else(invalid)?;
            if value.is_empty() {
                return Err(invalid());
            }
            match key {
                "campaign" => campaign = Some(value.to_string()),
                "source" => source = Some(value.to_string()),
                "medium" => medium = Some(value.to_string()),
                "term" => term = Some(value.to_string()),
                _ => return Err(invalid()),
            }
        }
        Ok(Self {
            campaign: campaign.ok_or_else(invalid)?,
            source: source.ok_or_else(invalid)?,
            medium,
            term,
        })
    }

    pub fn to_payload(&self) -> String {
        let mut out = format!("campaign={};source={}", self.campaign, self.source);
        if let Some(medium) = &self.medium {
            out.push_str(&format!(";medium={medium}"));
        }
        if let Some(term) = &self.term {
            out.push_str(&format!(";term={term}"));
        }
        out
    }
}

// ---------------------------------------------------------------- AppTrackingTransparency

/// Where one app's tracking request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptState4 {
    Queued(usize),
    Prompting,
    Decided(TrackingStatus),
}

/// The tracking prompt queue: apps ask one at a time, decided
/// apps answer immediately, and `reset` lets an app ask again.
#[derive(Debug, Default)]
pub struct TrackingPromptQueue4 {
    queue: Vec<String>,
    prompting: Option<String>,
    decided: HashMap<String, TrackingStatus>,
}

impl TrackingPromptQueue4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask for `app`. Decided apps return their status at
    /// once; the first undecided app prompts, the rest queue
    /// in arrival order.
    pub fn request(&mut self, app: &str) -> PromptState4 {
        if let Some(status) = self.decided.get(app) {
            return PromptState4::Decided(*status);
        }
        if self.prompting.as_deref() == Some(app) {
            return PromptState4::Prompting;
        }
        if let Some(position) = self.queue.iter().position(|a| a == app) {
            return PromptState4::Queued(position);
        }
        if self.prompting.is_none() {
            self.prompting = Some(app.to_string());
            PromptState4::Prompting
        } else {
            self.queue.push(app.to_string());
            PromptState4::Queued(self.queue.len() - 1)
        }
    }

    /// Resolve the current prompt with `status`; the next
    /// queued app starts prompting. Returns the decided app.
    pub fn resolve_current(
        &mut self,
        status: TrackingStatus,
    ) -> Result<String, SmallFrameworkError> {
        let app = self.prompting.take().ok_or_else(|| {
            SmallFrameworkError::InvalidState {
                what: "no tracking prompt is showing".to_string(),
            }
        })?;
        self.decided.insert(app.clone(), status);
        if !self.queue.is_empty() {
            self.prompting = Some(self.queue.remove(0));
        }
        Ok(app)
    }

    pub fn prompting_app(&self) -> Option<&str> {
        self.prompting.as_deref()
    }

    pub fn status_of(&self, app: &str) -> Option<TrackingStatus> {
        self.decided.get(app).copied()
    }

    /// Forget an app's decision so it can ask again.
    pub fn reset(&mut self, app: &str) {
        self.decided.remove(app);
    }

    pub fn queued_count(&self) -> usize {
        self.queue.len()
    }
}

// ---------------------------------------------------------------- LocalAuthentication

/// Which factor satisfied an evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod4 {
    Biometry,
    Passcode,
}

/// A successful evaluation: the method used, and whether the
/// passcode fallback title was shown on the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthOutcome4 {
    pub method: AuthMethod4,
    pub fallback_title_shown: Option<String>,
}

/// Policy evaluation with passcode fallback and timed lockout.
///
/// `DeviceOwnerAuthenticationWithBiometrics` is biometry only.
/// `DeviceOwnerAuthentication` tries biometry first and falls
/// back to the passcode, showing `fallback_title`. Failed
/// biometry attempts feed the lockout: after
/// `LOCKOUT_AFTER_FAILURES` failures biometry locks for 30
/// seconds, doubling per lockout episode. The clock is
/// caller-driven (`now`, seconds).
pub struct PolicyEvaluator4 {
    context: AuthContext,
    lockout: BiometryLockout,
    fallback_title: String,
    passcode_fails: bool,
    locked_until: f64,
    lockout_episodes: u32,
}

impl PolicyEvaluator4 {
    pub fn new(can_evaluate: bool, fallback_title: &str) -> Result<Self, SmallFrameworkError> {
        if fallback_title.is_empty() || fallback_title.chars().count() > 30 {
            return Err(SmallFrameworkError::InvalidState {
                what: "fallback title must be 1 to 30 characters".to_string(),
            });
        }
        Ok(Self {
            context: AuthContext::new(can_evaluate),
            lockout: BiometryLockout::new(),
            fallback_title: fallback_title.to_string(),
            passcode_fails: false,
            locked_until: 0.0,
            lockout_episodes: 0,
        })
    }

    pub fn set_biometry_type(&mut self, biometry_type: LABiometryType) {
        self.context.set_biometry_type(biometry_type);
    }

    /// Make the next biometry attempt fail.
    pub fn set_biometry_fails_next(&mut self, fail: bool) {
        self.context.set_fail_next(fail);
    }

    /// Make passcode fallback fail too.
    pub fn set_passcode_fails(&mut self, fail: bool) {
        self.passcode_fails = fail;
    }

    pub fn is_locked(&self, now: f64) -> bool {
        now < self.locked_until
    }

    pub fn failures(&self) -> u32 {
        self.lockout.failures()
    }

    fn biometry_available(&self) -> bool {
        self.context.biometry_type() != LABiometryType::None
    }

    fn try_biometry(&mut self, now: f64) -> Result<(), SmallFrameworkError> {
        if self.is_locked(now) {
            return Err(SmallFrameworkError::NotAvailable {
                what: format!(
                    "biometry locked for {} more seconds",
                    (self.locked_until - now).ceil() as u64
                ),
            });
        }
        if !self.biometry_available() {
            return Err(SmallFrameworkError::NotAvailable {
                what: "no biometry on this device".to_string(),
            });
        }
        match self
            .context
            .evaluate_policy(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, "unlock")
        {
            Ok(_) => {
                self.lockout.reset();
                Ok(())
            }
            Err(SmallFrameworkError::AuthenticationFailed) => {
                self.lockout.record_failure();
                if self.lockout.is_locked() {
                    self.lockout_episodes += 1;
                    let seconds = 30.0 * 2f64.powi((self.lockout_episodes - 1) as i32);
                    self.locked_until = now + seconds;
                    self.lockout.reset();
                }
                Err(SmallFrameworkError::AuthenticationFailed)
            }
            Err(other) => Err(other),
        }
    }

    pub fn evaluate(
        &mut self,
        policy: AuthPolicy,
        now: f64,
    ) -> Result<AuthOutcome4, SmallFrameworkError> {
        match policy {
            AuthPolicy::DeviceOwnerAuthenticationWithBiometrics => {
                self.try_biometry(now)?;
                Ok(AuthOutcome4 {
                    method: AuthMethod4::Biometry,
                    fallback_title_shown: None,
                })
            }
            AuthPolicy::DeviceOwnerAuthentication => match self.try_biometry(now) {
                Ok(()) => Ok(AuthOutcome4 {
                    method: AuthMethod4::Biometry,
                    fallback_title_shown: None,
                }),
                Err(_) => {
                    if self.passcode_fails {
                        return Err(SmallFrameworkError::AuthenticationFailed);
                    }
                    Ok(AuthOutcome4 {
                        method: AuthMethod4::Passcode,
                        fallback_title_shown: Some(self.fallback_title.clone()),
                    })
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safari_configuration_validation_rules() {
        let mut config = SafariConfiguration4::new();
        config.preferred_control_tint = Some((255, 255, 255));
        assert!(config.validate().is_err());
        config.preferred_bar_tint = Some((0, 0, 0));
        assert!(config.validate().is_ok());

        let mut collapsing = SafariConfiguration4::new();
        collapsing.bar_collapsing_enabled = true;
        collapsing.dismiss_button_style = DismissButtonStyle4::Cancel;
        assert!(collapsing.validate().is_err());
        collapsing.dismiss_button_style = DismissButtonStyle4::Done;
        let controller = collapsing
            .make_controller("https://example.com")
            .unwrap();
        assert_eq!(controller.url(), "https://example.com");
    }

    #[test]
    fn content_blocker_rules_apply_in_order_with_ignore() {
        let rules = ContentBlockerRules4::compile(vec![
            BlockerRule4::new("ads.example", BlockerAction4::Block),
            BlockerRule4::new("ads.example/allowed", BlockerAction4::IgnorePreviousRules),
            BlockerRule4::new(
                "tracker",
                BlockerAction4::CssDisplayNone(".tracker".to_string()),
            )
            .for_resource("document"),
            BlockerRule4::new("cdn.example", BlockerAction4::BlockCookies),
        ])
        .unwrap();
        assert_eq!(rules.rule_count(), 4);
        assert_eq!(
            rules.verdict("https://ads.example/banner.js", "script"),
            BlockerVerdict4::Block
        );
        assert_eq!(
            rules.verdict("https://ads.example/allowed/pixel.gif", "image"),
            BlockerVerdict4::Allow
        );
        assert_eq!(
            rules.verdict("https://news.example/tracker", "document"),
            BlockerVerdict4::Hide(".tracker".to_string())
        );
        assert_eq!(
            rules.verdict("https://news.example/tracker", "script"),
            BlockerVerdict4::Allow
        );
        assert_eq!(
            rules.verdict("https://cdn.example/lib.js", "script"),
            BlockerVerdict4::BlockCookies
        );
        assert!(ContentBlockerRules4::compile(vec![BlockerRule4::new(
            "",
            BlockerAction4::Block
        )])
        .is_err());
    }

    #[test]
    fn safari_session_history_back_forward() {
        let mut session = SafariSession4::new("https://example.com/1").unwrap();
        for i in 2..=21 {
            session
                .navigate(&format!("https://example.com/{i}"))
                .unwrap();
        }
        assert_eq!(session.page_count(), 21);
        assert_eq!(session.current_url(), "https://example.com/21");
        assert!(session.go_back());
        assert_eq!(session.current_url(), "https://example.com/20");
        assert!(session.can_go_forward());
        // A fresh navigation drops forward history.
        session.navigate("https://example.com/new").unwrap();
        assert!(!session.can_go_forward());
        assert_eq!(session.current_url(), "https://example.com/new");
        assert_eq!(session.page_count(), 22);
    }

    #[test]
    fn recipient_validation_email_and_phone() {
        assert!(RecipientValidator4::validate_email("ada@example.com").is_ok());
        assert!(RecipientValidator4::validate_email("ada.example.com").is_err());
        assert!(RecipientValidator4::validate_email("ada@example").is_err());
        assert!(RecipientValidator4::validate_email("a da@example.com").is_err());
        assert!(RecipientValidator4::validate_email("@example.com").is_err());
        assert!(RecipientValidator4::validate_phone("+1 (555) 010-0100").is_ok());
        assert!(RecipientValidator4::validate_phone("123").is_err());
        assert!(RecipientValidator4::validate_phone("call-me").is_err());

        let (valid, invalid) = RecipientValidator4::partition_emails(&[
            "ada@example.com".to_string(),
            "broken".to_string(),
            "alan@other.org".to_string(),
        ]);
        assert_eq!(valid.len(), 2);
        assert_eq!(invalid, vec!["broken".to_string()]);
    }

    #[test]
    fn attachment_budget_tracks_the_cap() {
        let mut budget = AttachmentBudget4::new();
        let left = budget.add("photo.png", 1024).unwrap();
        assert_eq!(left, MAX_ATTACHMENT_BYTES - 1024);
        assert_eq!(budget.used(), 1024);
        assert!(budget.add("huge.mov", MAX_ATTACHMENT_BYTES).is_err());
        assert_eq!(budget.count(), 1);
        assert!(budget.remove("photo.png"));
        assert_eq!(budget.used(), 0);
        assert!(!budget.remove("photo.png"));
    }

    #[test]
    fn message_composer_validates_and_counts_segments() {
        assert_eq!(sms_segment_count(""), 0);
        assert_eq!(sms_segment_count(&"a".repeat(160)), 1);
        assert_eq!(sms_segment_count(&"a".repeat(161)), 2);
        assert_eq!(sms_segment_count(&"a".repeat(306)), 2);
        assert_eq!(sms_segment_count(&"a".repeat(307)), 3);

        let mut composer = MessageComposer4::new(true);
        assert!(composer
            .set_recipients(vec!["not-a-number".to_string()])
            .is_err());
        composer
            .set_recipients(vec!["+1 555 010 0100".to_string()])
            .unwrap();
        composer.set_body("hello");
        assert_eq!(composer.segment_count(), 1);
        composer.present().unwrap();
        assert_eq!(
            composer.finish(MessageResult::Sent).unwrap(),
            MessageResult::Sent
        );
        assert_eq!(composer.result(), Some(MessageResult::Sent));

        let mut empty = MessageComposer4::new(true);
        empty.present().unwrap();
        assert!(empty.finish(MessageResult::Sent).is_err());
    }

    #[test]
    fn identifier_rotation_history_by_day() {
        let mut rotation = IdentifierRotation4::new();
        let first = rotation.current_id().to_string();
        rotation.rotate(10);
        let second = rotation.current_id().to_string();
        rotation.rotate(20);
        assert_ne!(first, second);
        assert_eq!(rotation.rotations().len(), 2);
        assert_eq!(rotation.identifier_on(5), first);
        assert_eq!(rotation.identifier_on(15), second);
        assert_eq!(rotation.identifier_on(25), rotation.current_id());
    }

    #[test]
    fn attribution_payload_parse_and_round_trip() {
        let payload =
            AttributionPayload4::parse("campaign=spring;source=search;medium=cpc;term=shoes")
                .unwrap();
        assert_eq!(payload.campaign, "spring");
        assert_eq!(payload.medium.as_deref(), Some("cpc"));
        assert_eq!(
            payload.to_payload(),
            "campaign=spring;source=search;medium=cpc;term=shoes"
        );
        assert!(AttributionPayload4::parse("source=search").is_err());
        assert!(AttributionPayload4::parse("campaign=x;source=y;extra=z").is_err());
        assert!(AttributionPayload4::parse("campaign=;source=y").is_err());
    }

    #[test]
    fn tracking_prompt_queue_one_at_a_time() {
        let mut queue = TrackingPromptQueue4::new();
        assert_eq!(queue.request("app-a"), PromptState4::Prompting);
        assert_eq!(queue.request("app-b"), PromptState4::Queued(0));
        assert_eq!(queue.request("app-c"), PromptState4::Queued(1));
        assert_eq!(queue.request("app-b"), PromptState4::Queued(0));
        let decided = queue.resolve_current(TrackingStatus::Authorized).unwrap();
        assert_eq!(decided, "app-a");
        assert_eq!(queue.prompting_app(), Some("app-b"));
        assert_eq!(
            queue.request("app-a"),
            PromptState4::Decided(TrackingStatus::Authorized)
        );
        queue.resolve_current(TrackingStatus::Denied).unwrap();
        assert_eq!(queue.status_of("app-b"), Some(TrackingStatus::Denied));
        queue.reset("app-b");
        assert_eq!(queue.status_of("app-b"), None);
        // app-c is prompting now; app-b queues behind it.
        assert_eq!(queue.request("app-b"), PromptState4::Queued(0));
        queue.resolve_current(TrackingStatus::Restricted).unwrap();
        assert_eq!(queue.prompting_app(), Some("app-b"));
        assert!(TrackingPromptQueue4::new()
            .resolve_current(TrackingStatus::Authorized)
            .is_err());
    }

    #[test]
    fn policy_evaluator_biometry_fallback_and_lockout() {
        assert!(PolicyEvaluator4::new(true, "").is_err());
        let mut evaluator = PolicyEvaluator4::new(true, "Enter Passcode").unwrap();
        evaluator.set_biometry_type(LABiometryType::FaceId);

        let outcome = evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, 0.0)
            .unwrap();
        assert_eq!(outcome.method, AuthMethod4::Biometry);
        assert!(outcome.fallback_title_shown.is_none());

        // Biometry fails: the biometrics-only policy fails, the
        // owner policy falls back to the passcode.
        evaluator.set_biometry_fails_next(true);
        assert!(evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, 1.0)
            .is_err());
        evaluator.set_biometry_fails_next(true);
        let outcome = evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthentication, 2.0)
            .unwrap();
        assert_eq!(outcome.method, AuthMethod4::Passcode);
        assert_eq!(
            outcome.fallback_title_shown.as_deref(),
            Some("Enter Passcode")
        );

        // Five failures lock biometry for 30 seconds.
        for i in 0..5 {
            evaluator.set_biometry_fails_next(true);
            let _ = evaluator
                .evaluate(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, 10.0 + i as f64);
        }
        assert!(evaluator.is_locked(20.0));
        assert!(evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, 20.0)
            .is_err());
        // The owner policy still reaches the passcode while locked.
        let outcome = evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthentication, 20.0)
            .unwrap();
        assert_eq!(outcome.method, AuthMethod4::Passcode);
        // After the lockout window biometry works again. The
        // failure queued during lockout was never consumed, so
        // clear it first.
        evaluator.set_biometry_fails_next(false);
        let outcome = evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, 100.0)
            .unwrap();
        assert_eq!(outcome.method, AuthMethod4::Biometry);
    }

    #[test]
    fn policy_evaluator_without_biometry_uses_passcode() {
        let mut evaluator = PolicyEvaluator4::new(true, "Enter Passcode").unwrap();
        assert!(evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics, 0.0)
            .is_err());
        let outcome = evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthentication, 0.0)
            .unwrap();
        assert_eq!(outcome.method, AuthMethod4::Passcode);
        evaluator.set_passcode_fails(true);
        assert!(evaluator
            .evaluate(AuthPolicy::DeviceOwnerAuthentication, 1.0)
            .is_err());
    }
}
