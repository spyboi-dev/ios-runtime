//! App extensions round 6: WidgetKit timeline plans with
//! reload scheduling and per-family value fitting;
//! BGTaskScheduler task windows with expiration and a schedule
//! planner over earliest begin dates; Intents response-code
//! tables and routing; PassKit pass fields with pass.json
//! output, barcode payloads, and payment totals with tax and
//! shipping.
//!
//! Milestone 72. Nothing here touches the network, a device,
//! or a payment network: timelines and task windows run on
//! caller-driven clocks, intents are a table lookup, and
//! payment totals are arithmetic over summary items.

use crate::background::{BGTaskScheduler, BGTaskState};
use crate::intents::{INIntent, INIntentResponse, IntentResponseCode};
use crate::passkit::PKPass;
use crate::round2::{BGTaskRequest, PKPaymentSummaryItem, WidgetFamily};
use crate::widget::{TimelineEntry, TimelinePolicy};
use crate::AppExtensionError;
use std::collections::HashMap;

// ---------------------------------------------------------------- WidgetKit

/// A timeline plan: entries plus a reload policy, with the
/// scheduling math the system would do. Entries are kept in
/// date order; a second entry at the same date replaces the
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelinePlan4 {
    entries: Vec<TimelineEntry>,
    policy: TimelinePolicy,
}

impl TimelinePlan4 {
    pub fn new(policy: TimelinePolicy) -> Self {
        Self {
            entries: Vec::new(),
            policy,
        }
    }

    pub fn add_entry(&mut self, date: u64, value: &str) {
        if let Some(existing) = self.entries.iter_mut().find(|e| e.date == date) {
            existing.value = value.to_string();
            return;
        }
        self.entries.push(TimelineEntry {
            date,
            value: value.to_string(),
        });
        self.entries.sort_by_key(|e| e.date);
    }

    pub fn entries(&self) -> &[TimelineEntry] {
        &self.entries
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// The entry in force at `date`: the latest entry not
    /// after it.
    pub fn entry_at(&self, date: u64) -> Option<&TimelineEntry> {
        self.entries.iter().rev().find(|e| e.date <= date)
    }

    /// Entries with dates in `[start, end)`.
    pub fn entries_between(&self, start: u64, end: u64) -> Vec<&TimelineEntry> {
        self.entries
            .iter()
            .filter(|e| e.date >= start && e.date < end)
            .collect()
    }

    /// Drop entries before `date`, keeping the one in force
    /// at `date`. Returns how many were dropped.
    pub fn prune_before(&mut self, date: u64) -> usize {
        let keep_from = self
            .entries
            .iter()
            .rposition(|e| e.date <= date)
            .unwrap_or(0);
        let dropped = keep_from;
        self.entries.drain(..keep_from);
        dropped
    }

    /// When the system should ask for a fresh timeline, given
    /// the plan was loaded at `loaded_at`. `AtEnd` reloads at
    /// the last entry's date; an empty plan reloads at once.
    pub fn next_reload(&self, loaded_at: u64) -> Option<u64> {
        match self.policy {
            TimelinePolicy::AtEnd => Some(
                self.entries
                    .last()
                    .map(|e| e.date)
                    .unwrap_or(loaded_at),
            ),
            TimelinePolicy::After(date) => Some(date),
            TimelinePolicy::Never => None,
        }
    }

    pub fn should_reload(&self, loaded_at: u64, now: u64) -> bool {
        match self.next_reload(loaded_at) {
            Some(at) => now >= at,
            None => false,
        }
    }
}

/// How much text a widget family shows: values are truncated
/// with an ellipsis past the family's budget.
pub struct FamilyLayout4;

impl FamilyLayout4 {
    pub fn value_budget(family: WidgetFamily) -> usize {
        match family {
            WidgetFamily::Small => 20,
            WidgetFamily::Medium => 60,
            WidgetFamily::Large => 140,
            WidgetFamily::ExtraLarge => 220,
            WidgetFamily::AccessoryRectangular => 40,
            WidgetFamily::AccessoryInline => 24,
            WidgetFamily::AccessoryCircular => 8,
        }
    }

    /// The value as the family shows it: unchanged within the
    /// budget, truncated with a trailing ellipsis past it.
    pub fn fit_value(family: WidgetFamily, value: &str) -> String {
        let budget = Self::value_budget(family);
        if value.chars().count() <= budget {
            return value.to_string();
        }
        let kept: String = value.chars().take(budget.saturating_sub(1)).collect();
        format!("{kept}…")
    }

    /// Whether the family shows the value without truncation.
    pub fn fits(family: WidgetFamily, value: &str) -> bool {
        value.chars().count() <= Self::value_budget(family)
    }
}

// ---------------------------------------------------------------- BGTaskScheduler

/// A running task's time window: a budget in seconds from its
/// begin time. Completing after the budget expires the task
/// instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWindow4 {
    pub identifier: String,
    pub budget_secs: u64,
    began_at: Option<u64>,
    finished: bool,
}

impl TaskWindow4 {
    pub fn new(identifier: &str, budget_secs: u64) -> Self {
        Self {
            identifier: identifier.to_string(),
            budget_secs,
            began_at: None,
            finished: false,
        }
    }

    pub fn begin(&mut self, scheduler: &mut BGTaskScheduler, now: u64) -> Result<(), AppExtensionError> {
        if scheduler.state(&self.identifier).is_none() {
            scheduler.register(&self.identifier)?;
        }
        if scheduler.state(&self.identifier) == Some(BGTaskState::Registered) {
            scheduler.submit(&self.identifier)?;
        }
        scheduler.begin(&self.identifier)?;
        self.began_at = Some(now);
        Ok(())
    }

    pub fn deadline(&self) -> Option<u64> {
        self.began_at.map(|began| began + self.budget_secs)
    }

    pub fn remaining(&self, now: u64) -> u64 {
        match self.deadline() {
            Some(deadline) => deadline.saturating_sub(now),
            None => self.budget_secs,
        }
    }

    pub fn progress(&self, now: u64) -> f64 {
        match self.began_at {
            Some(began) if self.budget_secs > 0 => {
                ((now.saturating_sub(began)) as f64 / self.budget_secs as f64).min(1.0)
            }
            _ => 0.0,
        }
    }

    pub fn is_overdue(&self, now: u64) -> bool {
        !self.finished
            && self
                .deadline()
                .map(|deadline| now > deadline)
                .unwrap_or(false)
    }

    /// Expire the task if its window has passed. Returns true
    /// when this call expired it.
    pub fn expire_if_overdue(
        &mut self,
        scheduler: &mut BGTaskScheduler,
        now: u64,
    ) -> Result<bool, AppExtensionError> {
        if self.is_overdue(now) {
            scheduler.expire(&self.identifier)?;
            self.finished = true;
            return Ok(true);
        }
        Ok(false)
    }

    /// Complete the task. Past the deadline the completion is
    /// refused and the task expires instead.
    pub fn complete(
        &mut self,
        scheduler: &mut BGTaskScheduler,
        now: u64,
    ) -> Result<(), AppExtensionError> {
        if self.is_overdue(now) {
            scheduler.expire(&self.identifier)?;
            self.finished = true;
            return Err(AppExtensionError::InvalidState {
                what: format!("task {} completed after its window", self.identifier),
            });
        }
        scheduler.complete(&self.identifier)?;
        self.finished = true;
        Ok(())
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

/// A schedule planner over task requests: due requests run
/// earliest-begin first, up to a per-pass budget.
#[derive(Debug, Default)]
pub struct SchedulePlanner4 {
    requests: Vec<BGTaskRequest>,
    ran: Vec<String>,
}

impl SchedulePlanner4 {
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

    /// Requests whose earliest begin date has arrived, in
    /// begin-date order (ties keep submission order).
    pub fn due(&self, now: u64) -> Vec<&BGTaskRequest> {
        let mut due: Vec<&BGTaskRequest> = self
            .requests
            .iter()
            .filter(|r| r.earliest_begin_date <= now)
            .collect();
        due.sort_by_key(|r| r.earliest_begin_date);
        due
    }

    /// The next begin date among pending requests.
    pub fn next_due_time(&self) -> Option<u64> {
        self.requests.iter().map(|r| r.earliest_begin_date).min()
    }

    /// Run up to `budget` due requests: each begins and
    /// completes through the scheduler (registered on demand).
    /// Returns the identifiers that ran, in run order.
    pub fn run_due(
        &mut self,
        scheduler: &mut BGTaskScheduler,
        now: u64,
        budget: usize,
    ) -> Result<Vec<String>, AppExtensionError> {
        let due_ids: Vec<String> = self
            .due(now)
            .into_iter()
            .take(budget)
            .map(|r| r.identifier.clone())
            .collect();
        for id in &due_ids {
            if scheduler.state(id).is_none() {
                scheduler.register(id)?;
            }
            if scheduler.state(id) == Some(BGTaskState::Registered) {
                scheduler.submit(id)?;
            }
            scheduler.begin(id)?;
            scheduler.complete(id)?;
            self.ran.push(id.clone());
        }
        self.requests
            .retain(|r| !due_ids.contains(&r.identifier));
        Ok(due_ids)
    }

    pub fn ran(&self) -> &[String] {
        &self.ran
    }

    pub fn pending_count(&self) -> usize {
        self.requests.len()
    }
}

// ---------------------------------------------------------------- Intents

/// Whether a response code ends the interaction.
pub fn response_is_terminal(code: IntentResponseCode) -> bool {
    matches!(code, IntentResponseCode::Success | IntentResponseCode::Failure)
}

/// The stable name of a response code.
pub fn response_code_name(code: IntentResponseCode) -> &'static str {
    match code {
        IntentResponseCode::Success => "success",
        IntentResponseCode::ContinueInApp => "continueInApp",
        IntentResponseCode::Failure => "failure",
        IntentResponseCode::NeedsValue => "needsValue",
        IntentResponseCode::InProgress => "inProgress",
        IntentResponseCode::Ready => "ready",
    }
}

/// A response-code table: each intent name maps to the code a
/// complete intent returns and the parameters it requires.
/// Handling an intent with a missing parameter answers
/// `NeedsValue` naming the parameter instead of failing.
#[derive(Debug, Default)]
pub struct ResponseCodeTable4 {
    entries: HashMap<String, (IntentResponseCode, Vec<String>)>,
}

impl ResponseCodeTable4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        intent_name: &str,
        code: IntentResponseCode,
        required_parameters: &[&str],
    ) {
        self.entries.insert(
            intent_name.to_string(),
            (
                code,
                required_parameters.iter().map(|p| p.to_string()).collect(),
            ),
        );
    }

    pub fn handle(&self, intent: &INIntent) -> Result<INIntentResponse, AppExtensionError> {
        let (code, required) = self.entries.get(&intent.name).ok_or_else(|| {
            AppExtensionError::UnknownIntent(intent.name.clone())
        })?;
        for parameter in required {
            if intent.parameter(parameter).is_none() {
                return Ok(INIntentResponse::new(
                    IntentResponseCode::NeedsValue,
                    &format!("missing parameter: {parameter}"),
                ));
            }
        }
        Ok(INIntentResponse::new(
            *code,
            &format!("{} handled", intent.name),
        ))
    }

    pub fn registered(&self, intent_name: &str) -> bool {
        self.entries.contains_key(intent_name)
    }
}

/// Intent routing: intent names map to handler identifiers,
/// with one fallback handler for unmapped names.
#[derive(Debug, Default)]
pub struct IntentRouter4 {
    routes: HashMap<String, String>,
    fallback: Option<String>,
    routed_counts: HashMap<String, u32>,
}

impl IntentRouter4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn route_to(&mut self, intent_name: &str, handler: &str) {
        self.routes
            .insert(intent_name.to_string(), handler.to_string());
    }

    pub fn set_fallback(&mut self, handler: &str) {
        self.fallback = Some(handler.to_string());
    }

    /// Route an intent to its handler and count the routing.
    pub fn route(&mut self, intent: &INIntent) -> Result<String, AppExtensionError> {
        let handler = self
            .routes
            .get(&intent.name)
            .cloned()
            .or_else(|| self.fallback.clone())
            .ok_or_else(|| AppExtensionError::UnknownIntent(intent.name.clone()))?;
        *self.routed_counts.entry(handler.clone()).or_insert(0) += 1;
        Ok(handler)
    }

    pub fn routed_count(&self, handler: &str) -> u32 {
        self.routed_counts.get(handler).copied().unwrap_or(0)
    }
}

// ---------------------------------------------------------------- PassKit

/// One labelled field on a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassField4 {
    pub key: String,
    pub label: String,
    pub value: String,
}

impl PassField4 {
    pub fn new(key: &str, label: &str, value: &str) -> Self {
        Self {
            key: key.to_string(),
            label: label.to_string(),
            value: value.to_string(),
        }
    }
}

/// A pass's fields in the three PassKit bands, with the
/// band limits checked: at most 3 primary, 4 secondary, and
/// 5 auxiliary fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PassFields4 {
    pub primary: Vec<PassField4>,
    pub secondary: Vec<PassField4>,
    pub auxiliary: Vec<PassField4>,
}

impl PassFields4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn field_count(&self) -> usize {
        self.primary.len() + self.secondary.len() + self.auxiliary.len()
    }

    pub fn validate(&self) -> Result<(), AppExtensionError> {
        let bands = [
            ("primary", self.primary.len(), 3),
            ("secondary", self.secondary.len(), 4),
            ("auxiliary", self.auxiliary.len(), 5),
        ];
        for (band, count, max) in bands {
            if count > max {
                return Err(AppExtensionError::InvalidPass(format!(
                    "{band} fields: {count} exceeds the limit of {max}"
                )));
            }
        }
        for field in self
            .primary
            .iter()
            .chain(self.secondary.iter())
            .chain(self.auxiliary.iter())
        {
            if field.key.is_empty() || field.value.is_empty() {
                return Err(AppExtensionError::InvalidPass(
                    "pass field with an empty key or value".to_string(),
                ));
            }
        }
        Ok(())
    }

    fn band_json(fields: &[PassField4]) -> String {
        let items: Vec<String> = fields
            .iter()
            .map(|f| {
                format!(
                    "{{\"key\":{},\"label\":{},\"value\":{}}}",
                    json_string(&f.key),
                    json_string(&f.label),
                    json_string(&f.value)
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    /// `pass.json` text for a generic pass carrying these
    /// fields. The required identity fields round-trip through
    /// `PKPass::from_json`.
    pub fn to_pass_json(
        &self,
        description: &str,
        organization_name: &str,
        pass_type_identifier: &str,
        serial_number: &str,
        barcode: Option<(&str, &str)>,
    ) -> Result<String, AppExtensionError> {
        self.validate()?;
        let barcode_json = match barcode {
            Some((format, message)) => format!(
                ",\"barcode\":{{\"format\":{},\"message\":{}}}",
                json_string(format),
                json_string(message)
            ),
            None => String::new(),
        };
        Ok(format!(
            "{{\"description\":{},\"organizationName\":{},\"passTypeIdentifier\":{},\"serialNumber\":{},\"generic\":{{\"primaryFields\":{},\"secondaryFields\":{},\"auxiliaryFields\":{}}}{}}}",
            json_string(description),
            json_string(organization_name),
            json_string(pass_type_identifier),
            json_string(serial_number),
            Self::band_json(&self.primary),
            Self::band_json(&self.secondary),
            Self::band_json(&self.auxiliary),
            barcode_json,
        ))
    }

    /// Build the pass and parse it back, proving the JSON is
    /// one `PKPass` accepts.
    pub fn to_pass(
        &self,
        description: &str,
        organization_name: &str,
        pass_type_identifier: &str,
        serial_number: &str,
        barcode: Option<(&str, &str)>,
    ) -> Result<PKPass, AppExtensionError> {
        let json = self.to_pass_json(
            description,
            organization_name,
            pass_type_identifier,
            serial_number,
            barcode,
        )?;
        PKPass::from_json(&json)
    }
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A barcode format a pass can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarcodeFormat4 {
    Qr,
    Pdf417,
    Aztec,
    Code128,
}

impl BarcodeFormat4 {
    pub fn passkit_name(&self) -> &'static str {
        match self {
            Self::Qr => "PKBarcodeFormatQR",
            Self::Pdf417 => "PKBarcodeFormatPDF417",
            Self::Aztec => "PKBarcodeFormatAztec",
            Self::Code128 => "PKBarcodeFormatCode128",
        }
    }

    pub fn from_passkit_name(name: &str) -> Option<Self> {
        match name {
            "PKBarcodeFormatQR" => Some(Self::Qr),
            "PKBarcodeFormatPDF417" => Some(Self::Pdf417),
            "PKBarcodeFormatAztec" => Some(Self::Aztec),
            "PKBarcodeFormatCode128" => Some(Self::Code128),
            _ => None,
        }
    }
}

/// A barcode payload: format plus message, encoded as
/// `FORMAT:message` text with a checksum. Code128 messages
/// must be printable ASCII; the other formats accept any
/// non-empty text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarcodePayload4 {
    pub format: BarcodeFormat4,
    pub message: String,
}

impl BarcodePayload4 {
    pub fn new(format: BarcodeFormat4, message: &str) -> Result<Self, AppExtensionError> {
        if message.is_empty() {
            return Err(AppExtensionError::InvalidPass(
                "barcode message is empty".to_string(),
            ));
        }
        if format == BarcodeFormat4::Code128
            && !message.chars().all(|c| (' '..='~').contains(&c))
        {
            return Err(AppExtensionError::InvalidPass(
                "Code128 message must be printable ASCII".to_string(),
            ));
        }
        Ok(Self {
            format,
            message: message.to_string(),
        })
    }

    /// FNV-1a checksum of the message, for payload integrity.
    pub fn checksum(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in self.message.bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    pub fn encode(&self) -> String {
        format!("{}:{}", self.format.passkit_name(), self.message)
    }

    pub fn parse(encoded: &str) -> Result<Self, AppExtensionError> {
        let (format, message) = encoded.split_once(':').ok_or_else(|| {
            AppExtensionError::InvalidPass(format!("bad barcode payload: {encoded}"))
        })?;
        let format = BarcodeFormat4::from_passkit_name(format).ok_or_else(|| {
            AppExtensionError::InvalidPass(format!("unknown barcode format: {format}"))
        })?;
        Self::new(format, message)
    }
}

/// Payment totals over summary items: subtotal, tax at a
/// rate, shipping, and a discount.
#[derive(Debug, Clone, PartialEq)]
pub struct PaymentTotals4 {
    pub currency_code: String,
    pub items: Vec<PKPaymentSummaryItem>,
    pub tax_rate: f64,
    pub shipping: f64,
    pub discount: f64,
}

impl PaymentTotals4 {
    pub fn new(currency_code: &str) -> Self {
        Self {
            currency_code: currency_code.to_string(),
            items: Vec::new(),
            tax_rate: 0.0,
            shipping: 0.0,
            discount: 0.0,
        }
    }

    pub fn add_item(&mut self, label: &str, amount: f64) {
        self.items.push(PKPaymentSummaryItem::new(label, amount));
    }

    pub fn subtotal(&self) -> f64 {
        self.items.iter().map(|i| i.amount).sum()
    }

    pub fn tax(&self) -> f64 {
        self.subtotal() * self.tax_rate
    }

    pub fn grand_total(&self) -> f64 {
        self.subtotal() + self.tax() + self.shipping - self.discount
    }

    /// A payable total needs at least one item and a positive
    /// grand total.
    pub fn validate(&self) -> Result<(), AppExtensionError> {
        if self.items.is_empty() {
            return Err(AppExtensionError::InvalidState {
                what: "payment has no summary items".to_string(),
            });
        }
        if self.grand_total() <= 0.0 {
            return Err(AppExtensionError::InvalidState {
                what: "payment total is not positive".to_string(),
            });
        }
        Ok(())
    }

    /// The summary lines a payment sheet shows, ending with
    /// the grand total.
    pub fn summary_lines(&self) -> Vec<PKPaymentSummaryItem> {
        let mut lines = self.items.clone();
        if self.tax_rate > 0.0 {
            lines.push(PKPaymentSummaryItem::new("Tax", self.tax()));
        }
        if self.shipping > 0.0 {
            lines.push(PKPaymentSummaryItem::new("Shipping", self.shipping));
        }
        if self.discount > 0.0 {
            lines.push(PKPaymentSummaryItem::new("Discount", -self.discount));
        }
        lines.push(PKPaymentSummaryItem::new("Total", self.grand_total()));
        lines
    }

    pub fn formatted_total(&self) -> String {
        format!("{} {:.2}", self.currency_code, self.grand_total())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_plan_entries_reload_and_prune() {
        let mut plan = TimelinePlan4::new(TimelinePolicy::AtEnd);
        for i in 0..21u64 {
            plan.add_entry(100 + i * 60, &format!("v{i}"));
        }
        assert_eq!(plan.entry_count(), 21);
        assert_eq!(plan.entry_at(100 + 5 * 60 + 30).unwrap().value, "v5");
        assert!(plan.entry_at(50).is_none());
        assert_eq!(plan.entries_between(100, 100 + 3 * 60).len(), 3);
        assert_eq!(plan.next_reload(100), Some(100 + 20 * 60));
        assert!(!plan.should_reload(100, 100 + 19 * 60));
        assert!(plan.should_reload(100, 100 + 20 * 60));
        // A second entry at the same date replaces the first.
        plan.add_entry(100, "first");
        assert_eq!(plan.entry_count(), 21);
        assert_eq!(plan.entry_at(100).unwrap().value, "first");
        let dropped = plan.prune_before(100 + 10 * 60);
        assert_eq!(dropped, 10);
        assert_eq!(plan.entry_at(100 + 10 * 60).unwrap().value, "v10");

        let after = TimelinePlan4::new(TimelinePolicy::After(500));
        assert_eq!(after.next_reload(0), Some(500));
        let never = TimelinePlan4::new(TimelinePolicy::Never);
        assert_eq!(never.next_reload(0), None);
        assert!(!never.should_reload(0, u64::MAX));
    }

    #[test]
    fn family_layout_fits_values_to_budgets() {
        let long = "x".repeat(50);
        assert!(FamilyLayout4::fits(WidgetFamily::Medium, &long));
        assert!(!FamilyLayout4::fits(WidgetFamily::Small, &long));
        let fitted = FamilyLayout4::fit_value(WidgetFamily::Small, &long);
        assert_eq!(fitted.chars().count(), 20);
        assert!(fitted.ends_with('…'));
        assert_eq!(FamilyLayout4::fit_value(WidgetFamily::Large, "short"), "short");
        assert_eq!(
            FamilyLayout4::fit_value(WidgetFamily::AccessoryCircular, "123456789"),
            "1234567…"
        );
    }

    #[test]
    fn task_window_expires_and_completes() {
        let mut scheduler = BGTaskScheduler::new();
        let mut window = TaskWindow4::new("refresh", 30);
        window.begin(&mut scheduler, 100).unwrap();
        assert_eq!(window.deadline(), Some(130));
        assert_eq!(window.remaining(110), 20);
        assert_eq!(window.progress(115), 0.5);
        assert!(!window.expire_if_overdue(&mut scheduler, 120).unwrap());
        window.complete(&mut scheduler, 125).unwrap();
        assert_eq!(
            scheduler.state("refresh"),
            Some(BGTaskState::Completed)
        );

        let mut late = TaskWindow4::new("sync", 10);
        late.begin(&mut scheduler, 200).unwrap();
        assert!(late.is_overdue(215));
        assert!(late.complete(&mut scheduler, 215).is_err());
        assert_eq!(scheduler.state("sync"), Some(BGTaskState::Expired));

        let mut expiring = TaskWindow4::new("fetch", 5);
        expiring.begin(&mut scheduler, 300).unwrap();
        assert!(expiring.expire_if_overdue(&mut scheduler, 306).unwrap());
        assert_eq!(scheduler.state("fetch"), Some(BGTaskState::Expired));
    }

    #[test]
    fn schedule_planner_runs_due_in_begin_order() {
        let mut planner = SchedulePlanner4::new();
        planner
            .submit(BGTaskRequest::new("late").with_earliest_begin_date(500))
            .unwrap();
        planner
            .submit(BGTaskRequest::new("early").with_earliest_begin_date(100))
            .unwrap();
        planner
            .submit(BGTaskRequest::new("mid").with_earliest_begin_date(300))
            .unwrap();
        assert!(planner.submit(BGTaskRequest::new("early")).is_err());
        assert_eq!(planner.next_due_time(), Some(100));
        assert_eq!(planner.due(250).len(), 1);

        let mut scheduler = BGTaskScheduler::new();
        let ran = planner.run_due(&mut scheduler, 400, 1).unwrap();
        assert_eq!(ran, vec!["early".to_string()]);
        let ran = planner.run_due(&mut scheduler, 400, 5).unwrap();
        assert_eq!(ran, vec!["mid".to_string()]);
        assert_eq!(planner.pending_count(), 1);
        assert_eq!(planner.ran().len(), 2);
        assert_eq!(scheduler.state("early"), Some(BGTaskState::Completed));
    }

    #[test]
    fn response_code_table_needs_value_and_codes() {
        assert!(response_is_terminal(IntentResponseCode::Success));
        assert!(!response_is_terminal(IntentResponseCode::NeedsValue));
        assert_eq!(response_code_name(IntentResponseCode::Ready), "ready");

        let mut table = ResponseCodeTable4::new();
        table.register("SendMessage", IntentResponseCode::Success, &["recipient", "message"]);
        let complete = INIntent::new("SendMessage")
            .with_parameter("recipient", "ada")
            .with_parameter("message", "hi");
        let response = table.handle(&complete).unwrap();
        assert_eq!(response.code, IntentResponseCode::Success);
        let incomplete = INIntent::new("SendMessage").with_parameter("recipient", "ada");
        let response = table.handle(&incomplete).unwrap();
        assert_eq!(response.code, IntentResponseCode::NeedsValue);
        assert!(response.message.contains("message"));
        assert!(table.handle(&INIntent::new("Unknown")).is_err());
    }

    #[test]
    fn intent_router_routes_with_fallback_and_counts() {
        let mut router = IntentRouter4::new();
        router.route_to("SendMessage", "messaging");
        router.set_fallback("default");
        assert_eq!(
            router.route(&INIntent::new("SendMessage")).unwrap(),
            "messaging"
        );
        assert_eq!(
            router.route(&INIntent::new("PlayMedia")).unwrap(),
            "default"
        );
        router.route(&INIntent::new("SendMessage")).unwrap();
        assert_eq!(router.routed_count("messaging"), 2);
        assert_eq!(router.routed_count("default"), 1);

        let mut bare = IntentRouter4::new();
        assert!(bare.route(&INIntent::new("SendMessage")).is_err());
    }

    #[test]
    fn pass_fields_validate_and_round_trip_through_pkpass() {
        let mut fields = PassFields4::new();
        fields.primary.push(PassField4::new("event", "Event", "Keynote"));
        fields
            .secondary
            .push(PassField4::new("seat", "Seat", "A12"));
        fields
            .auxiliary
            .push(PassField4::new("gate", "Gate", "B"));
        assert_eq!(fields.field_count(), 3);
        let pass = fields
            .to_pass(
                "Conference pass",
                "Spyboy Conf",
                "pass.com.example.conf",
                "SER-42",
                Some(("PKBarcodeFormatQR", "ticket-42")),
            )
            .unwrap();
        assert_eq!(pass.serial_number, "SER-42");
        assert_eq!(pass.barcode_message.as_deref(), Some("ticket-42"));

        let mut over = PassFields4::new();
        for i in 0..4 {
            over.primary
                .push(PassField4::new(&format!("f{i}"), "L", "V"));
        }
        assert!(over.validate().is_err());
    }

    #[test]
    fn barcode_payloads_encode_parse_and_checksum() {
        let payload = BarcodePayload4::new(BarcodeFormat4::Qr, "ticket-42").unwrap();
        assert_eq!(payload.encode(), "PKBarcodeFormatQR:ticket-42");
        let parsed = BarcodePayload4::parse(&payload.encode()).unwrap();
        assert_eq!(parsed, payload);
        assert_ne!(payload.checksum(), 0);
        let other = BarcodePayload4::new(BarcodeFormat4::Qr, "ticket-43").unwrap();
        assert_ne!(payload.checksum(), other.checksum());
        assert!(BarcodePayload4::new(BarcodeFormat4::Code128, "café").is_err());
        assert!(BarcodePayload4::new(BarcodeFormat4::Qr, "").is_err());
        assert!(BarcodePayload4::parse("nocolon").is_err());
        assert!(BarcodePayload4::parse("PKBarcodeFormatNope:x").is_err());
    }

    #[test]
    fn payment_totals_tax_shipping_discount() {
        let mut totals = PaymentTotals4::new("USD");
        totals.add_item("Book", 20.0);
        totals.add_item("Pen", 5.0);
        totals.tax_rate = 0.1;
        totals.shipping = 4.0;
        totals.discount = 1.5;
        assert_eq!(totals.subtotal(), 25.0);
        assert_eq!(totals.tax(), 2.5);
        assert_eq!(totals.grand_total(), 30.0);
        assert_eq!(totals.formatted_total(), "USD 30.00");
        let lines = totals.summary_lines();
        assert_eq!(lines.len(), 6);
        assert_eq!(lines.last().unwrap().label, "Total");
        assert!(totals.validate().is_ok());

        let empty = PaymentTotals4::new("USD");
        assert!(empty.validate().is_err());
        let mut negative = PaymentTotals4::new("USD");
        negative.add_item("Refund", -5.0);
        assert!(negative.validate().is_err());
    }
}
