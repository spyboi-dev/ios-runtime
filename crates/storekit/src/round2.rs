//! StoreKit round 3: product discounts and subscription periods,
//! payment discounts and mutable payments, transaction observers
//! and history, review prompts per app version, receipt parsing,
//! and overlay configuration.
//!
//! The mock store still has no App Store behind it: discounts
//! are data the host fills in, the receipt is the fixed string
//! `SKReceiptRefreshRequest` returns, and the observer is an
//! in-process log. What is real is the state machine around
//! them: a discount applies only inside its window, a prompt
//! counts only against its own version, and a receipt that does
//! not parse is rejected.

use crate::{
    MockCatalog, SKPayment, SKPaymentQueue, SKPaymentTransaction, SKProduct, StoreError,
    TransactionState,
};
use std::collections::HashMap;

// ------------------------------------------------------------ products

/// How long one subscription period lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionPeriodUnit {
    Day,
    Week,
    Month,
    Year,
}

/// One subscription period: a unit and how many of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SKProductSubscriptionPeriod {
    pub unit: SubscriptionPeriodUnit,
    pub number_of_units: u32,
}

impl SKProductSubscriptionPeriod {
    pub fn new(unit: SubscriptionPeriodUnit, number_of_units: u32) -> Self {
        Self {
            unit,
            number_of_units,
        }
    }

    /// Days in the period, counting a month as 30 days and a
    /// year as 365.
    pub fn days(&self) -> u32 {
        let per_unit = match self.unit {
            SubscriptionPeriodUnit::Day => 1,
            SubscriptionPeriodUnit::Week => 7,
            SubscriptionPeriodUnit::Month => 30,
            SubscriptionPeriodUnit::Year => 365,
        };
        per_unit * self.number_of_units
    }
}

/// A discount on a product: a price that applies only inside a
/// window, on the caller-controlled clock.
#[derive(Debug, Clone, PartialEq)]
pub struct SKProductDiscount {
    pub price: f64,
    pub price_locale: String,
    pub period: SKProductSubscriptionPeriod,
    /// Start of the window, seconds since 1970.
    pub start: f64,
    /// End of the window, seconds since 1970.
    pub end: f64,
}

impl SKProductDiscount {
    pub fn new(
        price: f64,
        price_locale: &str,
        period: SKProductSubscriptionPeriod,
        start: f64,
        end: f64,
    ) -> Self {
        Self {
            price,
            price_locale: price_locale.to_string(),
            period,
            start,
            end,
        }
    }

    pub fn is_active(&self, now: f64) -> bool {
        now >= self.start && now < self.end
    }

    pub fn formatted_price(&self) -> String {
        format!("{} {:.2}", self.price_locale, self.price)
    }
}

/// A product with its subscription period and discounts.
/// Wraps `SKProduct` instead of changing it.
#[derive(Debug, Clone, PartialEq)]
pub struct SKSubscriptionProduct {
    pub product: SKProduct,
    pub subscription_period: Option<SKProductSubscriptionPeriod>,
    pub introductory_price: Option<SKProductDiscount>,
    pub discounts: Vec<SKProductDiscount>,
}

impl SKSubscriptionProduct {
    pub fn new(product: SKProduct) -> Self {
        Self {
            product,
            subscription_period: None,
            introductory_price: None,
            discounts: Vec::new(),
        }
    }

    pub fn with_period(mut self, period: SKProductSubscriptionPeriod) -> Self {
        self.subscription_period = Some(period);
        self
    }

    pub fn with_introductory(mut self, discount: SKProductDiscount) -> Self {
        self.introductory_price = Some(discount);
        self
    }

    pub fn add_discount(&mut self, discount: SKProductDiscount) {
        self.discounts.push(discount);
    }

    /// The price a buyer pays now: the active introductory
    /// price first, then an active discount, else the list price.
    pub fn current_price(&self, now: f64) -> f64 {
        if let Some(intro) = &self.introductory_price {
            if intro.is_active(now) {
                return intro.price;
            }
        }
        if let Some(d) = self.discounts.iter().find(|d| d.is_active(now)) {
            return d.price;
        }
        self.product.price
    }
}

// ------------------------------------------------------------ payments

/// A signed promotional offer attached to a payment: the offer
/// identifier, its key identifier, and the nonce the host
/// generated. The mock store records them; it cannot verify a
/// signature without an App Store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SKPaymentDiscount {
    pub identifier: String,
    pub key_identifier: String,
    pub nonce: String,
    pub signature: String,
}

impl SKPaymentDiscount {
    pub fn new(identifier: &str, key_identifier: &str, nonce: &str, signature: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            key_identifier: key_identifier.to_string(),
            nonce: nonce.to_string(),
            signature: signature.to_string(),
        }
    }
}

/// A mutable payment: `SKPayment` plus the fields a guest sets
/// before adding it to the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SKMutablePayment {
    pub payment: SKPayment,
    pub application_username: Option<String>,
    pub payment_discount: Option<SKPaymentDiscount>,
}

impl SKMutablePayment {
    pub fn new(product_id: &str) -> Self {
        Self {
            payment: SKPayment::new(product_id),
            application_username: None,
            payment_discount: None,
        }
    }

    pub fn with_quantity(mut self, quantity: u32) -> Self {
        self.payment.quantity = quantity;
        self
    }

    pub fn with_username(mut self, username: &str) -> Self {
        self.application_username = Some(username.to_string());
        self
    }

    pub fn with_discount(mut self, discount: SKPaymentDiscount) -> Self {
        self.payment_discount = Some(discount);
        self
    }

    /// Add this payment to a queue, recording the discount id
    /// in the queue log when one is attached.
    pub fn add_to_queue(
        &self,
        queue: &mut SKPaymentQueue,
        catalog: &MockCatalog,
    ) -> Result<u64, StoreError> {
        let id = queue.add_payment(self.payment.clone(), catalog)?;
        if let Some(d) = &self.payment_discount {
            queue
                .event_log
                .push(format!("transaction {id} used offer {}", d.identifier));
        }
        Ok(id)
    }
}

// ------------------------------------------------------------ transactions

/// A transaction observer: records every transaction update it
/// sees, in order, and counts them per product.
#[derive(Debug, Default)]
pub struct TransactionObserver {
    updates: Vec<SKPaymentTransaction>,
}

impl TransactionObserver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn updated_transactions(&mut self, transactions: &[SKPaymentTransaction]) {
        self.updates.extend_from_slice(transactions);
    }

    pub fn updates(&self) -> &[SKPaymentTransaction] {
        &self.updates
    }

    pub fn update_count(&self) -> usize {
        self.updates.len()
    }

    pub fn updates_for(&self, product_id: &str) -> Vec<&SKPaymentTransaction> {
        self.updates
            .iter()
            .filter(|t| t.product_id == product_id)
            .collect()
    }
}

/// Every transaction a queue ever produced, kept after finishing
/// so a guest can total what was bought.
#[derive(Debug, Default)]
pub struct TransactionHistory {
    finished: Vec<SKPaymentTransaction>,
}

impl TransactionHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move transactions out of a queue into history: each id is
    /// copied from the queue, then finished there, so the queue
    /// keeps only what is still open.
    pub fn record_finished(&mut self, queue: &mut SKPaymentQueue, ids: &[u64]) {
        for id in ids {
            if let Some(tx) = queue.transactions().iter().find(|t| t.id == *id).cloned() {
                self.finished.push(tx);
                let _ = queue.finish_transaction(*id);
            }
        }
    }

    pub fn record(&mut self, transaction: SKPaymentTransaction) {
        self.finished.push(transaction);
    }

    pub fn finished(&self) -> &[SKPaymentTransaction] {
        &self.finished
    }

    pub fn total_spent(&self, catalog: &MockCatalog) -> f64 {
        self.finished
            .iter()
            .filter(|t| t.state == TransactionState::Purchased)
            .filter_map(|t| {
                catalog
                    .product(&t.product_id)
                    .map(|p| p.price * t.quantity as f64)
            })
            .sum()
    }

    pub fn purchased_count(&self, product_id: &str) -> usize {
        self.finished
            .iter()
            .filter(|t| t.product_id == product_id && t.state == TransactionState::Purchased)
            .count()
    }
}

// ------------------------------------------------------------ review

/// Review prompts counted per app version: the three-per-year
/// limit applies to the app, but a guest that only wants one
/// prompt per version tracks that here.
#[derive(Debug, Default)]
pub struct VersionedReviewPrompts {
    prompts: HashMap<String, Vec<f64>>,
}

impl VersionedReviewPrompts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request a prompt for one version at time `now`. Returns
    /// true when this version has not been prompted yet.
    pub fn request_for_version(&mut self, version: &str, now: f64) -> bool {
        let list = self.prompts.entry(version.to_string()).or_default();
        if list.iter().any(|t| now - t < 365.0 * 24.0 * 3600.0) {
            return false;
        }
        list.push(now);
        true
    }

    pub fn prompt_count(&self, version: &str) -> usize {
        self.prompts.get(version).map(Vec::len).unwrap_or(0)
    }

    pub fn version_count(&self) -> usize {
        self.prompts.len()
    }
}

// ------------------------------------------------------------ receipt

/// A parsed receipt: the bundle id, the product ids it
/// contains, and the expiry of the latest subscription, if any.
/// The mock receipt is a `;`-separated string:
/// `bundle=<id>;products=<a>,<b>;expires=<unix>`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedReceipt {
    pub bundle_id: String,
    pub product_ids: Vec<String>,
    pub expires_unix: Option<f64>,
}

impl ParsedReceipt {
    /// Parse a receipt string. Rejects anything without a
    /// bundle id.
    pub fn parse(receipt: &str) -> Result<Self, StoreError> {
        let mut bundle_id = None;
        let mut product_ids = Vec::new();
        let mut expires_unix = None;
        for part in receipt.split(';') {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| StoreError::InvalidState(format!("bad receipt part: {part}")))?;
            match key {
                "bundle" => bundle_id = Some(value.to_string()),
                "products" => {
                    if !value.is_empty() {
                        product_ids = value.split(',').map(str::to_string).collect();
                    }
                }
                "expires" => {
                    expires_unix = value.parse::<f64>().ok();
                }
                _ => {}
            }
        }
        Ok(Self {
            bundle_id: bundle_id
                .ok_or_else(|| StoreError::InvalidState("receipt has no bundle id".to_string()))?,
            product_ids,
            expires_unix,
        })
    }

    pub fn contains(&self, product_id: &str) -> bool {
        self.product_ids.iter().any(|p| p == product_id)
    }

    /// Whether a subscription in this receipt is still live at
    /// `now`. A receipt with no expiry never expires.
    pub fn is_active(&self, now: f64) -> bool {
        match self.expires_unix {
            Some(expires) => now < expires,
            None => true,
        }
    }
}

// ------------------------------------------------------------ overlay

/// What an `SKOverlay` dismisses to: the App Clip, the App
/// Store, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayDismissal {
    AppClip,
    AppStore,
    None,
}

/// Configuration for presenting an overlay: where it appears
/// and what dismissing it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayConfiguration {
    pub position: crate::SKOverlayPosition,
    pub dismissal: OverlayDismissal,
}

impl OverlayConfiguration {
    pub fn new(position: crate::SKOverlayPosition, dismissal: OverlayDismissal) -> Self {
        Self {
            position,
            dismissal,
        }
    }

    pub fn app_clip(position: crate::SKOverlayPosition) -> Self {
        Self::new(position, OverlayDismissal::AppClip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::SKStoreReviewController;

    fn catalog() -> MockCatalog {
        let mut c = MockCatalog::new();
        c.add(SKProduct::new(
            "com.spyboy.testapp.premium",
            "Premium",
            "Premium unlock",
            4.99,
            "USD",
        ));
        c.add(SKProduct::new(
            "com.spyboy.testapp.coins100",
            "100 Coins",
            "One hundred coins",
            0.99,
            "USD",
        ));
        c
    }

    fn monthly() -> SKProductSubscriptionPeriod {
        SKProductSubscriptionPeriod::new(SubscriptionPeriodUnit::Month, 1)
    }

    #[test]
    fn subscription_period_days_and_intro_price_window() {
        assert_eq!(monthly().days(), 30);
        assert_eq!(
            SKProductSubscriptionPeriod::new(SubscriptionPeriodUnit::Year, 2).days(),
            730
        );
        let product = SKSubscriptionProduct::new(
            SKProduct::new("com.spyboy.testapp.premium", "Premium", "", 4.99, "USD"),
        )
        .with_period(monthly())
        .with_introductory(SKProductDiscount::new(
            0.99,
            "USD",
            monthly(),
            1_700_000_000.0,
            1_700_100_000.0,
        ));
        assert_eq!(product.current_price(1_700_000_000.0), 0.99);
        assert_eq!(product.current_price(1_700_050_000.0), 0.99);
        assert_eq!(product.current_price(1_700_100_000.0), 4.99);
        assert_eq!(product.current_price(1_699_999_999.0), 4.99);
    }

    #[test]
    fn discount_falls_back_to_list_price_outside_window() {
        let mut product = SKSubscriptionProduct::new(SKProduct::new(
            "com.spyboy.testapp.coins100",
            "100 Coins",
            "",
            0.99,
            "USD",
        ));
        product.add_discount(SKProductDiscount::new(
            0.49,
            "USD",
            monthly(),
            1_700_000_000.0,
            1_700_010_000.0,
        ));
        assert_eq!(product.current_price(1_700_005_000.0), 0.49);
        assert_eq!(product.current_price(1_700_020_000.0), 0.99);
    }

    #[test]
    fn mutable_payment_with_offer_logs_the_offer() {
        let c = catalog();
        let mut queue = SKPaymentQueue::new(true);
        let payment = SKMutablePayment::new("com.spyboy.testapp.premium")
            .with_quantity(1)
            .with_username("spyboy")
            .with_discount(SKPaymentDiscount::new(
                "offer-spring",
                "key-1",
                "nonce-9",
                "sig-9",
            ));
        let id = payment.add_to_queue(&mut queue, &c).expect("payment succeeds");
        assert_eq!(queue.transactions()[0].id, id);
        assert!(queue
            .event_log
            .iter()
            .any(|e| e.contains("offer-spring")));
    }

    #[test]
    fn observer_records_updates_and_filters_by_product() {
        let c = catalog();
        let mut queue = SKPaymentQueue::new(true);
        let a = queue
            .add_payment(SKPayment::new("com.spyboy.testapp.premium"), &c)
            .unwrap();
        let b = queue
            .add_payment(SKPayment::new("com.spyboy.testapp.coins100"), &c)
            .unwrap();
        let mut observer = TransactionObserver::new();
        observer.updated_transactions(queue.transactions());
        assert_eq!(observer.update_count(), 2);
        assert_eq!(observer.updates_for("com.spyboy.testapp.premium").len(), 1);
        assert_eq!(observer.updates_for("com.spyboy.testapp.premium")[0].id, a);
        assert_eq!(observer.updates_for("com.spyboy.testapp.coins100")[0].id, b);
    }

    #[test]
    fn transaction_history_totals_purchases() {
        let c = catalog();
        let mut queue = SKPaymentQueue::new(true);
        let id = queue
            .add_payment(SKPayment::new("com.spyboy.testapp.premium"), &c)
            .unwrap();
        let tx = queue
            .transactions()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .clone();
        let mut history = TransactionHistory::new();
        history.record(tx);
        assert_eq!(history.purchased_count("com.spyboy.testapp.premium"), 1);
        assert!((history.total_spent(&c) - 4.99).abs() < 1e-9);
        assert_eq!(history.purchased_count("com.spyboy.testapp.coins100"), 0);
    }

    #[test]
    fn versioned_review_prompts_once_per_version() {
        let mut prompts = VersionedReviewPrompts::new();
        assert!(prompts.request_for_version("1.0", 1_700_000_000.0));
        assert!(!prompts.request_for_version("1.0", 1_700_000_100.0));
        assert!(prompts.request_for_version("1.1", 1_700_000_100.0));
        assert_eq!(prompts.prompt_count("1.0"), 1);
        assert_eq!(prompts.version_count(), 2);
        // A year later the same version may prompt again.
        assert!(prompts.request_for_version("1.0", 1_700_000_000.0 + 366.0 * 24.0 * 3600.0));
        // The three-per-year limit in the real controller still
        // holds on its own clock.
        let mut controller = SKStoreReviewController::new();
        assert!(controller.request_review(1_700_000_000.0));
        assert!(controller.request_review(1_700_000_001.0));
        assert!(controller.request_review(1_700_000_002.0));
        assert!(!controller.request_review(1_700_000_003.0));
    }

    #[test]
    fn receipt_parses_and_reports_expiry() {
        let receipt = ParsedReceipt::parse(
            "bundle=com.spyboy.testapp;products=com.spyboy.testapp.premium,com.spyboy.testapp.coins100;expires=1700100000",
        )
        .unwrap();
        assert_eq!(receipt.bundle_id, "com.spyboy.testapp");
        assert!(receipt.contains("com.spyboy.testapp.premium"));
        assert!(!receipt.contains("com.spyboy.testapp.missing"));
        assert!(receipt.is_active(1_700_050_000.0));
        assert!(!receipt.is_active(1_700_100_000.0));

        let no_expiry = ParsedReceipt::parse("bundle=com.spyboy.testapp;products=").unwrap();
        assert!(no_expiry.product_ids.is_empty());
        assert!(no_expiry.is_active(9_999_999_999.0));

        assert!(ParsedReceipt::parse("products=com.spyboy.testapp.premium").is_err());
        assert!(ParsedReceipt::parse("garbage").is_err());
    }

    #[test]
    fn overlay_configuration_records_position_and_dismissal() {
        let config = OverlayConfiguration::app_clip(crate::SKOverlayPosition::Bottom);
        assert_eq!(config.position, crate::SKOverlayPosition::Bottom);
        assert_eq!(config.dismissal, OverlayDismissal::AppClip);
        let other =
            OverlayConfiguration::new(crate::SKOverlayPosition::BottomRaised, OverlayDismissal::None);
        assert_eq!(other.dismissal, OverlayDismissal::None);
    }
}
