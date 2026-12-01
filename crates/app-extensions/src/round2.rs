//! App extensions round 2: WidgetKit families and reload center,
//! BGTask request queue, INPerson/INInteraction/INVocabulary,
//! PassKit payment requests, extension items and contexts, Today
//! widget updates, photo editing requests, and the custom
//! keyboard text proxy.
//!
//! Milestone 55. Everything here is state the host supplies and
//! the extension records. No widget is drawn, no task runs, no
//! payment reaches a network, and no keyboard is shown: the
//! types are the record of what the app asked for, so apps that
//! drive them can run and be tested.

use super::AppExtensionError;
use std::collections::HashMap;

/// Widget sizes and accessory shapes a widget kind can declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetFamily {
    Small,
    Medium,
    Large,
    ExtraLarge,
    AccessoryRectangular,
    AccessoryInline,
    AccessoryCircular,
}

/// The reload center: which widget kinds exist, which families
/// they support, and how many times each kind was reloaded.
#[derive(Debug, Default)]
pub struct WidgetCenter {
    kinds: HashMap<String, Vec<WidgetFamily>>,
    reloads: HashMap<String, u32>,
}

impl WidgetCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a widget kind with the families it supports.
    /// Registering twice replaces the family list and keeps the
    /// reload count.
    pub fn register(&mut self, kind: &str, families: Vec<WidgetFamily>) {
        self.kinds.insert(kind.to_string(), families);
        self.reloads.entry(kind.to_string()).or_insert(0);
    }

    pub fn families(&self, kind: &str) -> Option<&[WidgetFamily]> {
        self.kinds.get(kind).map(|f| f.as_slice())
    }

    /// Reload one kind's timelines. Unknown kind is an error.
    pub fn reload_timelines(&mut self, kind: &str) -> Result<u32, AppExtensionError> {
        match self.reloads.get_mut(kind) {
            Some(count) => {
                *count += 1;
                Ok(*count)
            }
            None => Err(AppExtensionError::UnknownIntent(kind.to_string())),
        }
    }

    /// Reload every registered kind once; returns the total number
    /// of reloads recorded across all kinds.
    pub fn reload_all_timelines(&mut self) -> u32 {
        for count in self.reloads.values_mut() {
            *count += 1;
        }
        self.total_reloads()
    }

    pub fn reloads_for(&self, kind: &str) -> u32 {
        self.reloads.get(kind).copied().unwrap_or(0)
    }

    pub fn total_reloads(&self) -> u32 {
        self.reloads.values().sum()
    }

    pub fn registered_kinds(&self) -> Vec<String> {
        let mut kinds: Vec<String> = self.kinds.keys().cloned().collect();
        kinds.sort();
        kinds
    }
}

/// A background task request: the identifier, the earliest time
/// it may run (seconds on the caller-driven clock), and what it
/// needs from the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BGTaskRequest {
    pub identifier: String,
    pub earliest_begin_date: u64,
    pub requires_network: bool,
    pub requires_external_power: bool,
}

impl BGTaskRequest {
    pub fn new(identifier: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            earliest_begin_date: 0,
            requires_network: false,
            requires_external_power: false,
        }
    }

    pub fn with_earliest_begin_date(mut self, date: u64) -> Self {
        self.earliest_begin_date = date;
        self
    }

    pub fn with_requires_network(mut self, requires: bool) -> Self {
        self.requires_network = requires;
        self
    }

    pub fn with_requires_external_power(mut self, requires: bool) -> Self {
        self.requires_external_power = requires;
        self
    }
}

/// The request queue: submitted requests wait until the host
/// runs them. Submitting the same identifier twice is an error;
/// cancelling an unknown one is too.
#[derive(Debug, Default)]
pub struct BGTaskRequestQueue {
    requests: Vec<BGTaskRequest>,
}

impl BGTaskRequestQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn submit(&mut self, request: BGTaskRequest) -> Result<(), AppExtensionError> {
        if self
            .requests
            .iter()
            .any(|r| r.identifier == request.identifier)
        {
            return Err(AppExtensionError::DuplicateTask(request.identifier));
        }
        self.requests.push(request);
        Ok(())
    }

    pub fn cancel(&mut self, identifier: &str) -> Result<(), AppExtensionError> {
        let before = self.requests.len();
        self.requests.retain(|r| r.identifier != identifier);
        if self.requests.len() == before {
            return Err(AppExtensionError::UnknownTask(identifier.to_string()));
        }
        Ok(())
    }

    /// Requests whose earliest begin date has passed, in
    /// submission order.
    pub fn due_requests(&self, now: u64) -> Vec<&BGTaskRequest> {
        self.requests
            .iter()
            .filter(|r| r.earliest_begin_date <= now)
            .collect()
    }

    pub fn pending_requests(&self) -> &[BGTaskRequest] {
        &self.requests
    }
}

/// A person an intent talks about: display name and handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct INPerson {
    pub display_name: String,
    pub handle: String,
}

impl INPerson {
    pub fn new(display_name: &str, handle: &str) -> Self {
        Self {
            display_name: display_name.to_string(),
            handle: handle.to_string(),
        }
    }
}

/// One donated interaction: the intent, its response code, and
/// the date it ran (seconds on the caller-driven clock).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct INInteraction {
    pub intent_name: String,
    pub response_code: i32,
    pub date: u64,
}

impl INInteraction {
    pub fn new(intent_name: &str, response_code: i32, date: u64) -> Self {
        Self {
            intent_name: intent_name.to_string(),
            response_code,
            date,
        }
    }
}

/// What kind of strings a vocabulary entry holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum INVocabularyStringType {
    ContactNames,
    PhotoAlbumTitles,
    WorkoutActivityNames,
    CarNames,
    PaymentsOrganizationNames,
}

/// The recorded interactions and vocabulary an app donated.
#[derive(Debug, Default)]
pub struct InteractionCenter {
    interactions: Vec<INInteraction>,
    vocabulary: HashMap<INVocabularyStringType, Vec<String>>,
}

impl InteractionCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn donate(&mut self, interaction: INInteraction) {
        self.interactions.push(interaction);
    }

    pub fn interactions(&self) -> &[INInteraction] {
        &self.interactions
    }

    pub fn interactions_for(&self, intent_name: &str) -> Vec<&INInteraction> {
        self.interactions
            .iter()
            .filter(|i| i.intent_name == intent_name)
            .collect()
    }

    pub fn set_vocabulary(&mut self, ty: INVocabularyStringType, terms: Vec<String>) {
        self.vocabulary.insert(ty, terms);
    }

    pub fn vocabulary(&self, ty: INVocabularyStringType) -> &[String] {
        self.vocabulary
            .get(&ty)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
}

/// One line on a payment sheet: a label and an amount in the
/// request's currency.
#[derive(Debug, Clone, PartialEq)]
pub struct PKPaymentSummaryItem {
    pub label: String,
    pub amount: f64,
}

impl PKPaymentSummaryItem {
    pub fn new(label: &str, amount: f64) -> Self {
        Self {
            label: label.to_string(),
            amount,
        }
    }
}

/// A payment request: merchant, country, currency, and the
/// summary items whose amounts add up to the total.
#[derive(Debug, Clone, PartialEq)]
pub struct PKPaymentRequest {
    pub merchant_identifier: String,
    pub country_code: String,
    pub currency_code: String,
    pub summary_items: Vec<PKPaymentSummaryItem>,
}

impl PKPaymentRequest {
    pub fn new(merchant_identifier: &str, country_code: &str, currency_code: &str) -> Self {
        Self {
            merchant_identifier: merchant_identifier.to_string(),
            country_code: country_code.to_string(),
            currency_code: currency_code.to_string(),
            summary_items: Vec::new(),
        }
    }

    pub fn add_summary_item(&mut self, item: PKPaymentSummaryItem) {
        self.summary_items.push(item);
    }

    /// The total is the sum of the summary items. An empty
    /// request totals zero.
    pub fn total(&self) -> f64 {
        self.summary_items.iter().map(|i| i.amount).sum()
    }
}

/// A completed payment: the token the mock payment network
/// returns. The token is fixed test data, not a real payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PKPayment {
    pub token: String,
}

impl PKPayment {
    pub fn new(token: &str) -> Self {
        Self {
            token: token.to_string(),
        }
    }
}

/// Payment sheet state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PKPaymentAuthorizationState {
    NotPresented,
    Presented,
    Authorized,
    Dismissed,
}

/// The payment authorization controller: present, authorize with
/// a fixed test token, dismiss. Authorizing before presenting is
/// an error.
#[derive(Debug)]
pub struct PKPaymentAuthorizationController {
    request: PKPaymentRequest,
    state: PKPaymentAuthorizationState,
}

impl PKPaymentAuthorizationController {
    pub fn new(request: PKPaymentRequest) -> Self {
        Self {
            request,
            state: PKPaymentAuthorizationState::NotPresented,
        }
    }

    pub fn request(&self) -> &PKPaymentRequest {
        &self.request
    }

    pub fn state(&self) -> PKPaymentAuthorizationState {
        self.state
    }

    pub fn present(&mut self) -> Result<(), AppExtensionError> {
        if self.state != PKPaymentAuthorizationState::NotPresented {
            return Err(AppExtensionError::InvalidState {
                what: "payment controller already presented".to_string(),
            });
        }
        self.state = PKPaymentAuthorizationState::Presented;
        Ok(())
    }

    pub fn authorize(&mut self) -> Result<PKPayment, AppExtensionError> {
        if self.state != PKPaymentAuthorizationState::Presented {
            return Err(AppExtensionError::InvalidState {
                what: "payment controller not presented".to_string(),
            });
        }
        self.state = PKPaymentAuthorizationState::Authorized;
        Ok(PKPayment::new("test-payment-token-42"))
    }

    pub fn dismiss(&mut self) -> Result<(), AppExtensionError> {
        if self.state == PKPaymentAuthorizationState::NotPresented {
            return Err(AppExtensionError::InvalidState {
                what: "payment controller not presented".to_string(),
            });
        }
        self.state = PKPaymentAuthorizationState::Dismissed;
        Ok(())
    }
}

/// One attachment on an extension item: its UTI and bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionAttachment {
    pub uti: String,
    pub data: Vec<u8>,
}

impl ExtensionAttachment {
    pub fn new(uti: &str, data: Vec<u8>) -> Self {
        Self {
            uti: uti.to_string(),
            data,
        }
    }
}

/// An item handed to or from an extension: attachments keyed by
/// UTI, plus an optional attributed title.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionItem {
    pub attachments: Vec<ExtensionAttachment>,
    pub title: Option<String>,
}

impl ExtensionItem {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_title(mut self, title: &str) -> Self {
        self.title = Some(title.to_string());
        self
    }

    pub fn add_attachment(&mut self, attachment: ExtensionAttachment) {
        self.attachments.push(attachment);
    }

    pub fn attachment_for(&self, uti: &str) -> Option<&ExtensionAttachment> {
        self.attachments.iter().find(|a| a.uti == uti)
    }
}

/// How an extension context finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExtensionOutcome {
    #[default]
    NotFinished,
    Completed,
    Cancelled,
}

/// The context an extension runs in: input items in, output
/// items out. Completing or cancelling twice is an error.
#[derive(Debug, Default)]
pub struct ExtensionContext {
    input_items: Vec<ExtensionItem>,
    output_items: Vec<ExtensionItem>,
    outcome: ExtensionOutcome,
}

impl ExtensionContext {
    pub fn new(input_items: Vec<ExtensionItem>) -> Self {
        Self {
            input_items,
            output_items: Vec::new(),
            outcome: ExtensionOutcome::NotFinished,
        }
    }

    pub fn input_items(&self) -> &[ExtensionItem] {
        &self.input_items
    }

    pub fn output_items(&self) -> &[ExtensionItem] {
        &self.output_items
    }

    pub fn outcome(&self) -> ExtensionOutcome {
        self.outcome
    }

    pub fn complete_request(
        &mut self,
        output_items: Vec<ExtensionItem>,
    ) -> Result<(), AppExtensionError> {
        if self.outcome != ExtensionOutcome::NotFinished {
            return Err(AppExtensionError::InvalidState {
                what: "extension context already finished".to_string(),
            });
        }
        self.output_items = output_items;
        self.outcome = ExtensionOutcome::Completed;
        Ok(())
    }

    pub fn cancel_request(&mut self) -> Result<(), AppExtensionError> {
        if self.outcome != ExtensionOutcome::NotFinished {
            return Err(AppExtensionError::InvalidState {
                what: "extension context already finished".to_string(),
            });
        }
        self.outcome = ExtensionOutcome::Cancelled;
        Ok(())
    }
}

/// What a Today widget update found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NCUpdateResult {
    NewData,
    NoData,
    Failed,
}

/// Compact or expanded Today widget display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NCWidgetDisplayMode {
    Compact,
    Expanded,
}

/// A Today widget updater: the display mode and the last update
/// result. Updating with new content reports NewData, without
/// it NoData.
#[derive(Debug)]
pub struct TodayWidgetUpdater {
    display_mode: NCWidgetDisplayMode,
    last_result: Option<NCUpdateResult>,
    updates: u32,
}

impl TodayWidgetUpdater {
    pub fn new() -> Self {
        Self {
            display_mode: NCWidgetDisplayMode::Compact,
            last_result: None,
            updates: 0,
        }
    }

    pub fn display_mode(&self) -> NCWidgetDisplayMode {
        self.display_mode
    }

    pub fn set_display_mode(&mut self, mode: NCWidgetDisplayMode) {
        self.display_mode = mode;
    }

    pub fn perform_update(&mut self, has_new_data: bool) -> NCUpdateResult {
        self.updates += 1;
        let result = if has_new_data {
            NCUpdateResult::NewData
        } else {
            NCUpdateResult::NoData
        };
        self.last_result = Some(result);
        result
    }

    pub fn last_result(&self) -> Option<NCUpdateResult> {
        self.last_result
    }

    pub fn updates(&self) -> u32 {
        self.updates
    }
}

/// A photo editing request: the input image bytes and the
/// adjustment data the editor recorded. Finishing applies the
/// recorded adjustments to the output bytes: each adjustment
/// byte is added to the matching input byte, wrapping.
#[derive(Debug, Clone)]
pub struct PhotoEditingRequest {
    pub input: Vec<u8>,
    pub adjustment_data: Vec<u8>,
}

impl PhotoEditingRequest {
    pub fn new(input: Vec<u8>, adjustment_data: Vec<u8>) -> Self {
        Self {
            input,
            adjustment_data,
        }
    }

    /// The edited output: input bytes with the adjustment bytes
    /// added, wrapping, up to the shorter of the two.
    pub fn finish_content_editing(&self) -> Vec<u8> {
        let mut out = self.input.clone();
        for (i, adj) in self.adjustment_data.iter().enumerate() {
            if i < out.len() {
                out[i] = out[i].wrapping_add(*adj);
            }
        }
        out
    }
}

/// The text proxy a custom keyboard writes through: inserted
/// text accumulates, delete removes the last character, and
/// advancing to the next input mode counts.
#[derive(Debug, Default)]
pub struct KeyboardProxy {
    text: String,
    input_mode_advances: u32,
}

impl KeyboardProxy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_text(&mut self, text: &str) {
        self.text.push_str(text);
    }

    pub fn delete_backward(&mut self) {
        self.text.pop();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn advance_to_next_input_mode(&mut self) {
        self.input_mode_advances += 1;
    }

    pub fn input_mode_advances(&self) -> u32 {
        self.input_mode_advances
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_center_registers_kinds_and_counts_reloads() {
        let mut center = WidgetCenter::new();
        center.register(
            "com.spyboy.stats",
            vec![WidgetFamily::Small, WidgetFamily::Medium],
        );
        center.register("com.spyboy.chart", vec![WidgetFamily::Large]);
        assert_eq!(
            center.families("com.spyboy.stats"),
            Some(&[WidgetFamily::Small, WidgetFamily::Medium][..])
        );
        assert_eq!(center.reload_timelines("com.spyboy.stats").unwrap(), 1);
        assert_eq!(center.reload_all_timelines(), 3);
        assert_eq!(center.reloads_for("com.spyboy.stats"), 2);
        assert_eq!(center.reloads_for("com.spyboy.chart"), 1);
        assert_eq!(center.total_reloads(), 3);
        assert_eq!(
            center.registered_kinds(),
            vec!["com.spyboy.chart", "com.spyboy.stats"]
        );
        assert!(center.reload_timelines("com.spyboy.missing").is_err());
    }

    #[test]
    fn task_request_queue_dedupes_and_reports_due() {
        let mut queue = BGTaskRequestQueue::new();
        queue
            .submit(
                BGTaskRequest::new("com.spyboy.refresh")
                    .with_earliest_begin_date(100)
                    .with_requires_network(true),
            )
            .unwrap();
        queue
            .submit(BGTaskRequest::new("com.spyboy.cleanup").with_earliest_begin_date(500))
            .unwrap();
        assert!(queue
            .submit(BGTaskRequest::new("com.spyboy.refresh"))
            .is_err());
        assert_eq!(queue.due_requests(99).len(), 0);
        assert_eq!(queue.due_requests(100).len(), 1);
        assert_eq!(queue.due_requests(1000).len(), 2);
        queue.cancel("com.spyboy.cleanup").unwrap();
        assert_eq!(queue.pending_requests().len(), 1);
        assert!(queue.cancel("com.spyboy.missing").is_err());
    }

    #[test]
    fn interaction_center_donates_and_looks_up_vocabulary() {
        let mut center = InteractionCenter::new();
        center.donate(INInteraction::new("SendMessage", 0, 1000));
        center.donate(INInteraction::new("SendMessage", 0, 2000));
        center.donate(INInteraction::new("StartWorkout", 0, 3000));
        assert_eq!(center.interactions().len(), 3);
        assert_eq!(center.interactions_for("SendMessage").len(), 2);
        center.set_vocabulary(
            INVocabularyStringType::ContactNames,
            vec!["Ana".to_string(), "Ben".to_string()],
        );
        assert_eq!(
            center.vocabulary(INVocabularyStringType::ContactNames),
            &["Ana", "Ben"]
        );
        assert!(center
            .vocabulary(INVocabularyStringType::CarNames)
            .is_empty());
        let person = INPerson::new("Ana", "ana@example.com");
        assert_eq!(person.display_name, "Ana");
    }

    #[test]
    fn payment_request_totals_and_authorizes_with_fixed_token() {
        let mut request = PKPaymentRequest::new("merchant.spyboy", "IN", "INR");
        request.add_summary_item(PKPaymentSummaryItem::new("Widget", 21.0));
        request.add_summary_item(PKPaymentSummaryItem::new("Tax", 21.0));
        assert_eq!(request.total(), 42.0);
        let mut controller = PKPaymentAuthorizationController::new(request);
        assert!(controller.authorize().is_err());
        controller.present().unwrap();
        let payment = controller.authorize().unwrap();
        assert_eq!(payment.token, "test-payment-token-42");
        assert_eq!(
            controller.state(),
            PKPaymentAuthorizationState::Authorized
        );
        controller.dismiss().unwrap();
        assert_eq!(
            controller.state(),
            PKPaymentAuthorizationState::Dismissed
        );
    }

    #[test]
    fn extension_context_completes_once_and_hands_items_back() {
        let mut input = ExtensionItem::new().with_title("photo");
        input.add_attachment(ExtensionAttachment::new(
            "public.jpeg",
            vec![1, 2, 3],
        ));
        let mut ctx = ExtensionContext::new(vec![input]);
        assert_eq!(
            ctx.input_items()[0]
                .attachment_for("public.jpeg")
                .unwrap()
                .data,
            vec![1, 2, 3]
        );
        let mut output = ExtensionItem::new();
        output.add_attachment(ExtensionAttachment::new("public.text", b"done".to_vec()));
        ctx.complete_request(vec![output]).unwrap();
        assert_eq!(ctx.outcome(), ExtensionOutcome::Completed);
        assert_eq!(ctx.output_items().len(), 1);
        assert!(ctx.complete_request(vec![]).is_err());
        let mut cancelled = ExtensionContext::new(vec![]);
        cancelled.cancel_request().unwrap();
        assert_eq!(cancelled.outcome(), ExtensionOutcome::Cancelled);
    }

    #[test]
    fn today_updater_reports_new_data_and_tracks_mode() {
        let mut updater = TodayWidgetUpdater::new();
        assert_eq!(updater.display_mode(), NCWidgetDisplayMode::Compact);
        assert_eq!(updater.perform_update(false), NCUpdateResult::NoData);
        assert_eq!(updater.perform_update(true), NCUpdateResult::NewData);
        assert_eq!(updater.last_result(), Some(NCUpdateResult::NewData));
        assert_eq!(updater.updates(), 2);
        updater.set_display_mode(NCWidgetDisplayMode::Expanded);
        assert_eq!(updater.display_mode(), NCWidgetDisplayMode::Expanded);
    }

    #[test]
    fn photo_editing_adds_adjustments_and_keyboard_proxy_edits_text() {
        let request = PhotoEditingRequest::new(vec![10, 20, 30], vec![1, 2]);
        assert_eq!(request.finish_content_editing(), vec![11, 22, 30]);
        let mut proxy = KeyboardProxy::new();
        proxy.insert_text("hello");
        proxy.insert_text(" world");
        proxy.delete_backward();
        assert_eq!(proxy.text(), "hello worl");
        proxy.advance_to_next_input_mode();
        proxy.advance_to_next_input_mode();
        assert_eq!(proxy.input_mode_advances(), 2);
    }
}
