//! StoreKit round 4: localized price formatting, restore
//! flows, subscription status computation, and structured
//! receipt field parsing.
//!
//! Milestone 73. Prices format from integer minor units with
//! per-currency decimal digits, grouping, and symbol
//! placement, so formatting never depends on float rounding.
//! The restore flow drives the real queue: begin, deliver
//! restored transactions to the observer in order, finish
//! them, and report completion, including the empty case. The
//! subscription ledger computes status from purchase and
//! renewal records on a caller-driven clock: active, grace
//! period, billing retry, expired, revoked. Receipt parsing
//! reads structured fields and per-product in-app entries and
//! rejects malformed ones. There is still no App Store behind
//! any of this: the catalog and receipts are the mock ones the
//! host fills in.

use crate::round2::SKProductSubscriptionPeriod;
use crate::{SKPaymentQueue, SKPaymentTransaction, StoreError, TransactionState};
use std::collections::HashMap;

// ------------------------------------------------------------ price formatting

/// Decimal digits and symbol for a currency code. Unknown
/// codes fall back to 2 digits and the code itself as symbol.
fn currency_shape(code: &str) -> (u32, &'static str) {
    match code {
        "USD" => (2, "$"),
        "EUR" => (2, "€"),
        "GBP" => (2, "£"),
        "INR" => (2, "₹"),
        "JPY" => (0, "¥"),
        "KRW" => (0, "₩"),
        "KWD" => (3, "KD"),
        "BHD" => (3, "BD"),
        "AUD" => (2, "A$"),
        "CAD" => (2, "C$"),
        "CHF" => (2, "CHF "),
        "CNY" => (2, "¥"),
        _ => (2, ""),
    }
}

/// Whether the symbol trails the amount in this locale.
fn symbol_trails(locale: &str) -> bool {
    matches!(
        locale.split('_').next().unwrap_or(""),
        "de" | "fr" | "es" | "it" | "nl" | "pl" | "sv" | "da" | "nb" | "fi"
    )
}

/// Group an integer string with commas every three digits.
/// Indian locales group the last three, then pairs.
fn group_digits(digits: &str, indian: bool) -> String {
    if digits.len() <= 3 {
        return digits.to_string();
    }
    if indian {
        let (head, tail) = digits.split_at(digits.len() - 3);
        let mut parts: Vec<String> = Vec::new();
        let mut rest = head;
        while rest.len() > 2 {
            let (h, t) = rest.split_at(rest.len() - 2);
            parts.push(t.to_string());
            rest = h;
        }
        if !rest.is_empty() {
            parts.push(rest.to_string());
        }
        parts.reverse();
        parts.push(tail.to_string());
        return parts.join(",");
    }
    let mut parts: Vec<String> = Vec::new();
    let mut rest = digits;
    while rest.len() > 3 {
        let (h, t) = rest.split_at(rest.len() - 3);
        parts.push(t.to_string());
        rest = h;
    }
    parts.push(rest.to_string());
    parts.reverse();
    parts.join(",")
}

/// Format a price from minor units (cents, paise, yen) for a
/// currency and locale: `format_price(1299, "USD", "en_US")`
/// is `$12.99`; `format_price(1500, "JPY", "ja_JP")` is
/// `¥1,500`; a German locale trails the symbol. Negative
/// amounts lead with `-`.
pub fn format_price(minor_units: i64, currency_code: &str, locale: &str) -> String {
    let (digits, symbol) = currency_shape(currency_code);
    let symbol = if symbol.is_empty() {
        currency_code
    } else {
        symbol
    };
    let negative = minor_units < 0;
    let magnitude = minor_units.unsigned_abs();
    let divisor = 10u64.pow(digits);
    let whole = magnitude / divisor;
    let fraction = magnitude % divisor;
    let indian = locale.ends_with("_IN");
    let mut amount = group_digits(&whole.to_string(), indian);
    if digits > 0 {
        amount.push_str(&format!(".{fraction:0width$}", width = digits as usize));
    }
    let body = if symbol_trails(locale) {
        format!("{amount} {symbol}")
    } else {
        format!("{symbol}{amount}")
    };
    if negative {
        format!("-{body}")
    } else {
        body
    }
}

/// A product price ready for display: minor units, currency,
/// and the locale it formats in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizedPrice {
    pub minor_units: i64,
    pub currency_code: String,
    pub locale: String,
}

impl LocalizedPrice {
    pub fn new(minor_units: i64, currency_code: &str, locale: &str) -> Self {
        Self {
            minor_units,
            currency_code: currency_code.to_string(),
            locale: locale.to_string(),
        }
    }

    pub fn formatted(&self) -> String {
        format_price(self.minor_units, &self.currency_code, &self.locale)
    }

    /// The same price in another locale, currency unchanged.
    pub fn in_locale(&self, locale: &str) -> Self {
        Self {
            locale: locale.to_string(),
            ..self.clone()
        }
    }

    /// The price per subscription period, formatted with its
    /// period: `$4.99/month`.
    pub fn formatted_per_period(&self, period: &SKProductSubscriptionPeriod) -> String {
        let unit = match period.unit {
            crate::SubscriptionPeriodUnit::Day => "day",
            crate::SubscriptionPeriodUnit::Week => "week",
            crate::SubscriptionPeriodUnit::Month => "month",
            crate::SubscriptionPeriodUnit::Year => "year",
        };
        if period.number_of_units == 1 {
            format!("{}/{unit}", self.formatted())
        } else {
            format!("{}/{} {unit}s", self.formatted(), period.number_of_units)
        }
    }
}

// ------------------------------------------------------------ restore flow

/// Where a restore flow stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreState {
    Idle,
    Restoring,
    Completed,
    Failed,
}

/// Drives `restoreCompletedTransactions` end to end: begin,
/// receive restored transactions from the queue, finish each
/// one, and complete. The application-username variant
/// requires a non-empty username, matching the real queue's
/// contract that the username identifies the account.
#[derive(Debug)]
pub struct RestoreSession {
    state: RestoreState,
    restored: Vec<SKPaymentTransaction>,
    finished: usize,
    pub log: Vec<String>,
}

impl RestoreSession {
    pub fn new() -> Self {
        Self {
            state: RestoreState::Idle,
            restored: Vec::new(),
            finished: 0,
            log: Vec::new(),
        }
    }

    pub fn state(&self) -> RestoreState {
        self.state
    }

    /// Begin a restore. Fails when payments are not allowed or
    /// a restore is already running. Restoring with no prior
    /// purchases completes with zero transactions.
    pub fn begin(
        &mut self,
        queue: &mut SKPaymentQueue,
        application_username: Option<&str>,
    ) -> Result<usize, StoreError> {
        if self.state == RestoreState::Restoring {
            return Err(StoreError::InvalidState(
                "restore already in progress".to_string(),
            ));
        }
        if let Some(username) = application_username {
            if username.is_empty() {
                return Err(StoreError::InvalidState(
                    "application username is empty".to_string(),
                ));
            }
        }
        if !queue.can_make_payments() {
            self.state = RestoreState::Failed;
            self.log.push("restore failed: payments not allowed".to_string());
            return Err(StoreError::PaymentNotAllowed);
        }
        self.state = RestoreState::Restoring;
        self.restored = queue.restore_completed_transactions();
        self.finished = 0;
        self.log.push(format!(
            "restore began: {} transaction(s) to deliver",
            self.restored.len()
        ));
        Ok(self.restored.len())
    }

    /// The restored transactions not yet finished, in delivery
    /// order.
    pub fn pending(&self) -> &[SKPaymentTransaction] {
        &self.restored[self.finished..]
    }

    /// Finish the next restored transaction in the queue.
    /// Returns false when none are left; the session completes
    /// when the last one finishes.
    pub fn finish_next(&mut self, queue: &mut SKPaymentQueue) -> Result<bool, StoreError> {
        if self.state == RestoreState::Completed {
            return Ok(false);
        }
        if self.state != RestoreState::Restoring {
            return Err(StoreError::InvalidState(
                "no restore in progress".to_string(),
            ));
        }
        let Some(transaction) = self.restored.get(self.finished) else {
            self.state = RestoreState::Completed;
            self.log.push("restore completed: nothing to finish".to_string());
            return Ok(false);
        };
        let id = transaction.id;
        let product_id = transaction.product_id.clone();
        queue.finish_transaction(id)?;
        self.finished += 1;
        self.log
            .push(format!("finished restored transaction {id}: {product_id}"));
        if self.finished == self.restored.len() {
            self.state = RestoreState::Completed;
            self.log.push(format!(
                "restore completed: {} transaction(s)",
                self.restored.len()
            ));
        }
        Ok(true)
    }

    /// Finish every pending restored transaction.
    pub fn finish_all(&mut self, queue: &mut SKPaymentQueue) -> Result<usize, StoreError> {
        let mut count = 0;
        while self.finish_next(queue)? {
            count += 1;
        }
        Ok(count)
    }

    /// Restored product ids, in delivery order.
    pub fn restored_product_ids(&self) -> Vec<&str> {
        self.restored.iter().map(|t| t.product_id.as_str()).collect()
    }

    /// Whether every restored transaction is in the Restored
    /// state, as the queue contract requires.
    pub fn all_restored_state(&self) -> bool {
        self.restored
            .iter()
            .all(|t| t.state == TransactionState::Restored)
    }
}

impl Default for RestoreSession {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ subscription status

/// The computed status of a subscription at a moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SubscriptionStatus {
    /// Never purchased.
    None,
    /// Paid and inside the current period.
    Active { expires_at: f64 },
    /// Past expiry but inside the grace window; still entitled.
    InGracePeriod { expires_at: f64, grace_ends_at: f64 },
    /// Past the grace window, renewal payment failing.
    InBillingRetry { expires_at: f64 },
    /// Ended: no entitlement.
    Expired { expires_at: f64 },
    /// Revoked by the store (refund or family removal).
    Revoked { revoked_at: f64 },
}

impl SubscriptionStatus {
    /// Whether the user is entitled right now.
    pub fn is_entitled(&self) -> bool {
        matches!(
            self,
            SubscriptionStatus::Active { .. } | SubscriptionStatus::InGracePeriod { .. }
        )
    }
}

/// One subscription's record: purchases, renewals,
/// cancellations, revocation. Status is computed from the
/// record on a caller-driven clock.
#[derive(Debug, Clone)]
pub struct SubscriptionLedger {
    pub product_id: String,
    pub period: SKProductSubscriptionPeriod,
    /// Grace window after expiry, in seconds.
    pub grace_secs: f64,
    purchased_at: Option<f64>,
    renewals: u32,
    cancelled_at: Option<f64>,
    revoked_at: Option<f64>,
    billing_retry: bool,
}

impl SubscriptionLedger {
    pub fn new(product_id: &str, period: SKProductSubscriptionPeriod, grace_secs: f64) -> Self {
        Self {
            product_id: product_id.to_string(),
            period,
            grace_secs,
            purchased_at: None,
            renewals: 0,
            cancelled_at: None,
            revoked_at: None,
            billing_retry: false,
        }
    }

    pub fn record_purchase(&mut self, at: f64) {
        self.purchased_at = Some(at);
        self.renewals = 0;
        self.cancelled_at = None;
        self.revoked_at = None;
        self.billing_retry = false;
    }

    pub fn record_renewal(&mut self) {
        self.renewals += 1;
        self.billing_retry = false;
    }

    pub fn record_cancellation(&mut self, at: f64) {
        self.cancelled_at = Some(at);
    }

    pub fn record_revocation(&mut self, at: f64) {
        self.revoked_at = Some(at);
    }

    pub fn set_billing_retry(&mut self, retrying: bool) {
        self.billing_retry = retrying;
    }

    /// End of the paid period: purchase plus one period per
    /// renewal and the initial purchase.
    pub fn expires_at(&self) -> Option<f64> {
        let purchased = self.purchased_at?;
        let period_secs = self.period.days() as f64 * 86_400.0;
        Some(purchased + period_secs * (self.renewals as f64 + 1.0))
    }

    /// The next renewal moment, when the subscription is live
    /// and not cancelled.
    pub fn next_renewal_at(&self, now: f64) -> Option<f64> {
        if self.cancelled_at.is_some() || self.revoked_at.is_some() {
            return None;
        }
        let expires = self.expires_at()?;
        (now < expires).then_some(expires)
    }

    /// Compute the status at `now`.
    pub fn status_at(&self, now: f64) -> SubscriptionStatus {
        if let Some(revoked_at) = self.revoked_at {
            if now >= revoked_at {
                return SubscriptionStatus::Revoked { revoked_at };
            }
        }
        let Some(expires_at) = self.expires_at() else {
            return SubscriptionStatus::None;
        };
        if now < expires_at {
            return SubscriptionStatus::Active { expires_at };
        }
        let grace_ends_at = expires_at + self.grace_secs;
        if now < grace_ends_at {
            return SubscriptionStatus::InGracePeriod {
                expires_at,
                grace_ends_at,
            };
        }
        if self.billing_retry {
            return SubscriptionStatus::InBillingRetry { expires_at };
        }
        SubscriptionStatus::Expired { expires_at }
    }

    pub fn is_entitled_at(&self, now: f64) -> bool {
        self.status_at(now).is_entitled()
    }
}

// ------------------------------------------------------------ receipt fields

/// One in-app purchase entry inside a receipt.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptInApp {
    pub product_id: String,
    pub transaction_id: String,
    pub purchase_unix: f64,
    pub expires_unix: Option<f64>,
    pub cancellation_unix: Option<f64>,
    pub quantity: u32,
}

impl ReceiptInApp {
    /// Whether this entry grants entitlement at `now`: bought,
    /// not cancelled, and not expired.
    pub fn is_entitled_at(&self, now: f64) -> bool {
        if now < self.purchase_unix {
            return false;
        }
        if self.cancellation_unix.is_some_and(|c| now >= c) {
            return false;
        }
        self.expires_unix.is_none_or(|expires| now < expires)
    }
}

/// A receipt parsed into structured fields. The mock receipt
/// format extends the earlier `bundle=…;products=…` string
/// with `app_version=`, `original_purchase=`, and repeatable
/// `iap=<product>:<transaction>:<purchase>:<expires|->:<cancel|->:<quantity>`
/// entries.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptFields {
    pub bundle_id: String,
    pub app_version: String,
    pub original_purchase_unix: Option<f64>,
    pub in_app: Vec<ReceiptInApp>,
}

impl ReceiptFields {
    pub fn parse(receipt: &str) -> Result<Self, StoreError> {
        let mut bundle_id = None;
        let mut app_version = String::new();
        let mut original_purchase_unix = None;
        let mut in_app = Vec::new();
        for part in receipt.split(';') {
            if part.is_empty() {
                continue;
            }
            let (key, value) = part.split_once('=').ok_or_else(|| {
                StoreError::InvalidState(format!("bad receipt part: {part}"))
            })?;
            match key {
                "bundle" => bundle_id = Some(value.to_string()),
                "app_version" => app_version = value.to_string(),
                "original_purchase" => {
                    original_purchase_unix = Some(parse_unix(value, part)?);
                }
                "iap" => in_app.push(parse_in_app(value)?),
                _ => {}
            }
        }
        Ok(Self {
            bundle_id: bundle_id
                .ok_or_else(|| StoreError::InvalidState("receipt has no bundle id".to_string()))?,
            app_version,
            original_purchase_unix,
            in_app,
        })
    }

    /// Whether the receipt belongs to `bundle_id`.
    pub fn matches_bundle(&self, bundle_id: &str) -> bool {
        self.bundle_id == bundle_id
    }

    /// Entries for one product, oldest first.
    pub fn entries_for(&self, product_id: &str) -> Vec<&ReceiptInApp> {
        let mut entries: Vec<&ReceiptInApp> = self
            .in_app
            .iter()
            .filter(|entry| entry.product_id == product_id)
            .collect();
        entries.sort_by(|a, b| a.purchase_unix.total_cmp(&b.purchase_unix));
        entries
    }

    /// The latest expiry across a product's entries.
    pub fn latest_expiry(&self, product_id: &str) -> Option<f64> {
        self.in_app
            .iter()
            .filter(|entry| entry.product_id == product_id)
            .filter_map(|entry| entry.expires_unix)
            .fold(None, |latest: Option<f64>, expires| {
                Some(latest.map_or(expires, |l| l.max(expires)))
            })
    }

    /// Whether any entry for the product entitles at `now`.
    pub fn is_entitled(&self, product_id: &str, now: f64) -> bool {
        self.in_app
            .iter()
            .filter(|entry| entry.product_id == product_id)
            .any(|entry| entry.is_entitled_at(now))
    }

    /// Total quantity purchased across the receipt.
    pub fn total_quantity(&self) -> u32 {
        self.in_app.iter().map(|entry| entry.quantity).sum()
    }

    /// Product ids present, sorted and deduplicated.
    pub fn product_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.in_app.iter().map(|e| e.product_id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    }
}

fn parse_unix(value: &str, part: &str) -> Result<f64, StoreError> {
    value
        .parse::<f64>()
        .map_err(|_| StoreError::InvalidState(format!("bad receipt time in part: {part}")))
}

fn parse_optional_unix(value: &str, part: &str) -> Result<Option<f64>, StoreError> {
    if value == "-" || value.is_empty() {
        Ok(None)
    } else {
        parse_unix(value, part).map(Some)
    }
}

fn parse_in_app(value: &str) -> Result<ReceiptInApp, StoreError> {
    let fields: Vec<&str> = value.split(':').collect();
    if fields.len() != 6 {
        return Err(StoreError::InvalidState(format!(
            "bad receipt iap entry: {value}"
        )));
    }
    let quantity = fields[5].parse::<u32>().map_err(|_| {
        StoreError::InvalidState(format!("bad receipt quantity in entry: {value}"))
    })?;
    if quantity == 0 {
        return Err(StoreError::InvalidState(format!(
            "receipt quantity is zero in entry: {value}"
        )));
    }
    Ok(ReceiptInApp {
        product_id: fields[0].to_string(),
        transaction_id: fields[1].to_string(),
        purchase_unix: parse_unix(fields[2], value)?,
        expires_unix: parse_optional_unix(fields[3], value)?,
        cancellation_unix: parse_optional_unix(fields[4], value)?,
        quantity,
    })
}

/// Entitlement summary across a receipt: product id to
/// entitled-or-not at `now`.
pub fn entitlement_summary(receipt: &ReceiptFields, now: f64) -> HashMap<String, bool> {
    receipt
        .product_ids()
        .into_iter()
        .map(|product_id| {
            let entitled = receipt.is_entitled(&product_id, now);
            (product_id, entitled)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MockCatalog, SKPayment, SKProduct, SubscriptionPeriodUnit};

    #[test]
    fn price_formatting_covers_currencies_and_locales() {
        assert_eq!(format_price(1299, "USD", "en_US"), "$12.99");
        assert_eq!(format_price(123456789, "USD", "en_US"), "$1,234,567.89");
        assert_eq!(format_price(1500, "JPY", "ja_JP"), "¥1,500");
        assert_eq!(format_price(12345, "KWD", "ar_KW"), "KD12.345");
        assert_eq!(format_price(123456, "EUR", "de_DE"), "1,234.56 €");
        assert_eq!(format_price(-500, "USD", "en_US"), "-$5.00");
        assert_eq!(format_price(0, "USD", "en_US"), "$0.00");
        assert_eq!(format_price(5, "USD", "en_US"), "$0.05");
        // Indian grouping: last three digits, then pairs.
        assert_eq!(format_price(123456789, "INR", "en_IN"), "₹12,34,567.89");
        // Unknown currency falls back to its code.
        assert_eq!(format_price(100, "XYZ", "en_US"), "XYZ1.00");
    }

    #[test]
    fn localized_price_formats_per_period() {
        let price = LocalizedPrice::new(499, "USD", "en_US");
        assert_eq!(price.formatted(), "$4.99");
        let monthly = SKProductSubscriptionPeriod::new(SubscriptionPeriodUnit::Month, 1);
        assert_eq!(price.formatted_per_period(&monthly), "$4.99/month");
        let quarterly = SKProductSubscriptionPeriod::new(SubscriptionPeriodUnit::Month, 3);
        assert_eq!(price.formatted_per_period(&quarterly), "$4.99/3 months");
        assert_eq!(price.in_locale("de_DE").formatted(), "4.99 $");
    }

    fn stocked_queue() -> (SKPaymentQueue, MockCatalog) {
        let mut catalog = MockCatalog::new();
        for id in ["coins", "gems", "pro"] {
            catalog.add(SKProduct::new(id, id, "desc", 0.99, "en_US"));
        }
        (SKPaymentQueue::new(true), catalog)
    }

    #[test]
    fn restore_flow_delivers_and_finishes() {
        let (mut queue, catalog) = stocked_queue();
        for id in ["coins", "gems", "pro"] {
            let tx = queue.add_payment(SKPayment::new(id), &catalog).unwrap();
            queue.finish_transaction(tx).unwrap();
        }
        let mut session = RestoreSession::new();
        assert_eq!(session.begin(&mut queue, None).unwrap(), 3);
        assert!(session.all_restored_state());
        assert_eq!(session.pending().len(), 3);
        assert_eq!(session.finish_all(&mut queue).unwrap(), 3);
        assert_eq!(session.state(), RestoreState::Completed);
        assert!(queue.transactions().is_empty());
        assert_eq!(
            session.restored_product_ids(),
            vec!["coins", "gems", "pro"]
        );
    }

    #[test]
    fn restore_flow_handles_empty_and_errors() {
        let (mut queue, _catalog) = stocked_queue();
        let mut session = RestoreSession::new();
        assert_eq!(session.begin(&mut queue, Some("user-1")).unwrap(), 0);
        assert!(!session.finish_next(&mut queue).unwrap());
        assert_eq!(session.state(), RestoreState::Completed);
        // Empty username is rejected.
        let mut session = RestoreSession::new();
        assert!(matches!(
            session.begin(&mut queue, Some("")),
            Err(StoreError::InvalidState(_))
        ));
        // Payments disallowed fails the restore.
        let mut blocked = SKPaymentQueue::new(false);
        let mut session = RestoreSession::new();
        assert_eq!(
            session.begin(&mut blocked, None),
            Err(StoreError::PaymentNotAllowed)
        );
        assert_eq!(session.state(), RestoreState::Failed);
    }

    #[test]
    fn subscription_status_walks_the_lifecycle() {
        let period = SKProductSubscriptionPeriod::new(SubscriptionPeriodUnit::Month, 1);
        let day = 86_400.0;
        let mut ledger = SubscriptionLedger::new("pro", period, 16.0 * day);
        assert_eq!(ledger.status_at(0.0), SubscriptionStatus::None);
        ledger.record_purchase(0.0);
        // Month is 30 days in the period model.
        assert!(ledger.is_entitled_at(29.0 * day));
        assert_eq!(ledger.next_renewal_at(29.0 * day), Some(30.0 * day));
        // Grace: entitled until day 46.
        assert!(matches!(
            ledger.status_at(31.0 * day),
            SubscriptionStatus::InGracePeriod { .. }
        ));
        assert!(ledger.is_entitled_at(45.0 * day));
        // Past grace with billing retry.
        ledger.set_billing_retry(true);
        assert!(matches!(
            ledger.status_at(47.0 * day),
            SubscriptionStatus::InBillingRetry { .. }
        ));
        assert!(!ledger.is_entitled_at(47.0 * day));
        // A renewal extends the paid period and clears retry.
        ledger.record_renewal();
        assert!(ledger.is_entitled_at(47.0 * day));
        assert_eq!(ledger.expires_at(), Some(60.0 * day));
        // Cancellation stops the next renewal but keeps the
        // paid period.
        ledger.record_cancellation(50.0 * day);
        assert_eq!(ledger.next_renewal_at(50.0 * day), None);
        assert!(ledger.is_entitled_at(59.0 * day));
        // Revocation ends entitlement at once.
        ledger.record_revocation(55.0 * day);
        assert!(!ledger.is_entitled_at(56.0 * day));
        assert!(matches!(
            ledger.status_at(56.0 * day),
            SubscriptionStatus::Revoked { .. }
        ));
    }

    #[test]
    fn receipt_fields_parse_and_entitle() {
        let receipt = "bundle=com.example.app;app_version=1.2;original_purchase=1000;\
            iap=coins:tx1:1000:-:-:1;iap=pro:tx2:2000:5000:-:1;iap=pro:tx3:5000:9000:-:1;\
            iap=gems:tx4:3000:-:4000:2";
        let fields = ReceiptFields::parse(receipt).unwrap();
        assert!(fields.matches_bundle("com.example.app"));
        assert!(!fields.matches_bundle("com.other.app"));
        assert_eq!(fields.app_version, "1.2");
        assert_eq!(fields.original_purchase_unix, Some(1000.0));
        assert_eq!(fields.product_ids(), vec!["coins", "gems", "pro"]);
        assert_eq!(fields.total_quantity(), 5);
        assert_eq!(fields.latest_expiry("pro"), Some(9000.0));
        assert_eq!(fields.entries_for("pro").len(), 2);
        // Non-expiring purchase entitles after purchase.
        assert!(fields.is_entitled("coins", 1500.0));
        assert!(!fields.is_entitled("coins", 500.0));
        // Subscription entitles inside either window.
        assert!(fields.is_entitled("pro", 4500.0));
        assert!(fields.is_entitled("pro", 6000.0));
        assert!(!fields.is_entitled("pro", 9500.0));
        // Cancelled purchase stops entitling at cancellation.
        assert!(fields.is_entitled("gems", 3500.0));
        assert!(!fields.is_entitled("gems", 4500.0));
        let summary = entitlement_summary(&fields, 4500.0);
        assert_eq!(summary["coins"], true);
        assert_eq!(summary["gems"], false);
        assert_eq!(summary["pro"], true);
    }

    #[test]
    fn receipt_fields_reject_malformed_entries() {
        assert!(ReceiptFields::parse("app_version=1.0").is_err());
        assert!(ReceiptFields::parse("bundle=com.example.app;iap=pro:tx1:1000").is_err());
        assert!(ReceiptFields::parse("bundle=com.example.app;iap=pro:tx1:1000:-:-:0").is_err());
        assert!(ReceiptFields::parse("bundle=com.example.app;iap=pro:tx1:soon:-:-:1").is_err());
        assert!(ReceiptFields::parse("bundle=com.example.app;original_purchase=soon").is_err());
        assert!(ReceiptFields::parse("not-a-field").is_err());
    }
}
