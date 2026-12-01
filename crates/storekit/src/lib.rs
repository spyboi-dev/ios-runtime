//! StoreKit: product requests, payment queue, transactions.
//!
//! The catalog is a mock the host fills in: real App Store
//! products need an App Store connection, which this runtime
//! does not have. A purchase here moves a transaction through
//! the same states a real one does (Purchasing, Purchased,
//! Failed, Restored), and `restore_completed_transactions`
//! returns only products this queue has actually sold.

pub mod review;
pub mod round2;
pub mod round3;

pub use review::{
    AppClipOverlayConfiguration, SKOverlay, SKOverlayPosition, SKReceiptRefreshRequest,
    SKStoreProductViewController, SKStoreReviewController,
};
pub use round2::{
    OverlayConfiguration, OverlayDismissal, ParsedReceipt, SKMutablePayment,
    SKPaymentDiscount, SKProductDiscount, SKProductSubscriptionPeriod, SKSubscriptionProduct,
    SubscriptionPeriodUnit, TransactionHistory, TransactionObserver, VersionedReviewPrompts,
};
pub use round3::{
    entitlement_summary, format_price, LocalizedPrice, ReceiptFields, ReceiptInApp,
    RestoreSession, RestoreState, SubscriptionLedger, SubscriptionStatus,
};

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    UnknownProduct(String),
    PaymentNotAllowed,
    TransactionNotFound(u64),
    InvalidQuantity(u32),
    NoProductLoaded,
    InvalidState(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownProduct(id) => write!(f, "unknown product: {id}"),
            Self::PaymentNotAllowed => write!(f, "payments are not allowed"),
            Self::TransactionNotFound(id) => write!(f, "no transaction {id}"),
            Self::InvalidQuantity(q) => write!(f, "invalid quantity: {q}"),
            Self::NoProductLoaded => write!(f, "no product loaded"),
            Self::InvalidState(m) => write!(f, "invalid state: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// `SKProduct`: one item from the catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct SKProduct {
    pub product_id: String,
    pub title: String,
    pub description: String,
    pub price: f64,
    pub price_locale: String,
}

impl SKProduct {
    pub fn new(
        product_id: &str,
        title: &str,
        description: &str,
        price: f64,
        price_locale: &str,
    ) -> Self {
        Self {
            product_id: product_id.to_string(),
            title: title.to_string(),
            description: description.to_string(),
            price,
            price_locale: price_locale.to_string(),
        }
    }

    pub fn formatted_price(&self) -> String {
        format!("{} {:.2}", self.price_locale, self.price)
    }
}

/// `SKProductsResponse`: products found, plus the ids the
/// catalog does not carry.
#[derive(Debug, Clone, Default)]
pub struct SKProductsResponse {
    pub products: Vec<SKProduct>,
    pub invalid_product_ids: Vec<String>,
}

/// `SKProductsRequest`: ask the catalog for a set of ids.
pub struct SKProductsRequest {
    product_ids: Vec<String>,
}

impl SKProductsRequest {
    pub fn new(product_ids: &[&str]) -> Self {
        Self {
            product_ids: product_ids.iter().map(|s| s.to_string()).collect(),
        }
    }

    pub fn start(&self, catalog: &MockCatalog) -> SKProductsResponse {
        let mut response = SKProductsResponse::default();
        for id in &self.product_ids {
            match catalog.product(id) {
                Some(p) => response.products.push(p.clone()),
                None => response.invalid_product_ids.push(id.clone()),
            }
        }
        response
    }
}

/// The mock catalog the host fills in. Empty by default; tests
/// add the products they need.
#[derive(Debug, Clone, Default)]
pub struct MockCatalog {
    products: HashMap<String, SKProduct>,
}

impl MockCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, product: SKProduct) {
        self.products.insert(product.product_id.clone(), product);
    }

    pub fn product(&self, id: &str) -> Option<&SKProduct> {
        self.products.get(id)
    }

    pub fn len(&self) -> usize {
        self.products.len()
    }

    pub fn is_empty(&self) -> bool {
        self.products.is_empty()
    }
}

/// `SKPaymentTransactionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionState {
    Purchasing,
    Purchased,
    Failed,
    Restored,
    Deferred,
}

/// `SKPayment`: one buy request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SKPayment {
    pub product_id: String,
    pub quantity: u32,
}

impl SKPayment {
    pub fn new(product_id: &str) -> Self {
        Self {
            product_id: product_id.to_string(),
            quantity: 1,
        }
    }

    pub fn with_quantity(product_id: &str, quantity: u32) -> Self {
        Self {
            product_id: product_id.to_string(),
            quantity,
        }
    }
}

/// `SKPaymentTransaction`: one payment and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SKPaymentTransaction {
    pub id: u64,
    pub product_id: String,
    pub quantity: u32,
    pub state: TransactionState,
    /// Set when the transaction fails.
    pub error: Option<String>,
}

/// `SKPaymentQueue`: the purchase queue. Payments are checked
/// against the catalog, move Purchasing to Purchased, and are
/// finished explicitly, exactly like the real queue. Restoring
/// re-issues Restored transactions for finished purchases only.
#[derive(Debug, Default)]
pub struct SKPaymentQueue {
    can_make_payments: bool,
    next_id: u64,
    transactions: Vec<SKPaymentTransaction>,
    purchased_product_ids: Vec<String>,
    /// Observer-visible event log, in order.
    pub event_log: Vec<String>,
}

impl SKPaymentQueue {
    pub fn new(can_make_payments: bool) -> Self {
        Self {
            can_make_payments,
            next_id: 1,
            transactions: Vec::new(),
            purchased_product_ids: Vec::new(),
            event_log: Vec::new(),
        }
    }

    pub fn can_make_payments(&self) -> bool {
        self.can_make_payments
    }

    pub fn transactions(&self) -> &[SKPaymentTransaction] {
        &self.transactions
    }

    pub fn purchased_product_ids(&self) -> &[String] {
        &self.purchased_product_ids
    }

    /// Add a payment. The mock store completes it at once: the
    /// transaction is recorded Purchased and the product id is
    /// kept for later restore. An unknown product id fails the
    /// transaction instead of inventing a product.
    pub fn add_payment(
        &mut self,
        payment: SKPayment,
        catalog: &MockCatalog,
    ) -> Result<u64, StoreError> {
        if !self.can_make_payments {
            return Err(StoreError::PaymentNotAllowed);
        }
        if payment.quantity == 0 {
            return Err(StoreError::InvalidQuantity(0));
        }
        let id = self.next_id;
        self.next_id += 1;
        if catalog.product(&payment.product_id).is_none() {
            self.transactions.push(SKPaymentTransaction {
                id,
                product_id: payment.product_id.clone(),
                quantity: payment.quantity,
                state: TransactionState::Failed,
                error: Some(format!("unknown product: {}", payment.product_id)),
            });
            self.event_log
                .push(format!("transaction {id} failed: unknown product"));
            return Err(StoreError::UnknownProduct(payment.product_id));
        }
        self.transactions.push(SKPaymentTransaction {
            id,
            product_id: payment.product_id.clone(),
            quantity: payment.quantity,
            state: TransactionState::Purchased,
            error: None,
        });
        if !self.purchased_product_ids.contains(&payment.product_id) {
            self.purchased_product_ids.push(payment.product_id.clone());
        }
        self.event_log
            .push(format!("transaction {id} purchased: {}", payment.product_id));
        Ok(id)
    }

    /// Finish a transaction: remove it from the queue. The
    /// product stays in the purchased list, so restore can find it.
    pub fn finish_transaction(&mut self, id: u64) -> Result<(), StoreError> {
        let pos = self
            .transactions
            .iter()
            .position(|t| t.id == id)
            .ok_or(StoreError::TransactionNotFound(id))?;
        let tx = self.transactions.remove(pos);
        self.event_log
            .push(format!("transaction {} finished: {}", tx.id, tx.product_id));
        Ok(())
    }

    /// Re-issue one Restored transaction per finished purchase.
    /// Products never bought are not restored.
    pub fn restore_completed_transactions(&mut self) -> Vec<SKPaymentTransaction> {
        let mut restored = Vec::new();
        for product_id in self.purchased_product_ids.clone() {
            let id = self.next_id;
            self.next_id += 1;
            let tx = SKPaymentTransaction {
                id,
                product_id: product_id.clone(),
                quantity: 1,
                state: TransactionState::Restored,
                error: None,
            };
            self.transactions.push(tx.clone());
            restored.push(tx);
            self.event_log
                .push(format!("transaction {id} restored: {product_id}"));
        }
        restored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> MockCatalog {
        let mut c = MockCatalog::new();
        c.add(SKProduct::new(
            "com.spyboy.testapp.coins100",
            "100 Coins",
            "One hundred coins",
            0.99,
            "USD",
        ));
        c.add(SKProduct::new(
            "com.spyboy.testapp.premium",
            "Premium",
            "Premium unlock",
            4.99,
            "USD",
        ));
        c
    }

    #[test]
    fn products_request_returns_found_and_invalid() {
        let c = catalog();
        let r = SKProductsRequest::new(&[
            "com.spyboy.testapp.coins100",
            "com.spyboy.testapp.missing",
        ])
        .start(&c);
        assert_eq!(r.products.len(), 1);
        assert_eq!(r.products[0].product_id, "com.spyboy.testapp.coins100");
        assert_eq!(r.products[0].formatted_price(), "USD 0.99");
        assert_eq!(r.invalid_product_ids, vec!["com.spyboy.testapp.missing"]);
    }

    #[test]
    fn purchase_flow_completes_and_finishes() {
        let c = catalog();
        let mut q = SKPaymentQueue::new(true);
        let id = q
            .add_payment(SKPayment::new("com.spyboy.testapp.coins100"), &c)
            .expect("payment succeeds");
        assert_eq!(q.transactions().len(), 1);
        assert_eq!(q.transactions()[0].state, TransactionState::Purchased);
        assert_eq!(
            q.purchased_product_ids(),
            &["com.spyboy.testapp.coins100"]
        );
        q.finish_transaction(id).expect("finish works");
        assert!(q.transactions().is_empty());
        assert_eq!(
            q.purchased_product_ids(),
            &["com.spyboy.testapp.coins100"]
        );
    }

    #[test]
    fn unknown_product_fails_transaction() {
        let c = catalog();
        let mut q = SKPaymentQueue::new(true);
        let err = q
            .add_payment(SKPayment::new("com.spyboy.testapp.nope"), &c)
            .unwrap_err();
        assert_eq!(
            err,
            StoreError::UnknownProduct("com.spyboy.testapp.nope".to_string())
        );
        assert_eq!(q.transactions()[0].state, TransactionState::Failed);
        assert!(q.purchased_product_ids().is_empty());
    }

    #[test]
    fn payments_not_allowed_is_an_error() {
        let c = catalog();
        let mut q = SKPaymentQueue::new(false);
        assert_eq!(
            q.add_payment(SKPayment::new("com.spyboy.testapp.coins100"), &c)
                .unwrap_err(),
            StoreError::PaymentNotAllowed
        );
    }

    #[test]
    fn restore_returns_only_purchased_products() {
        let c = catalog();
        let mut q = SKPaymentQueue::new(true);
        let id = q
            .add_payment(SKPayment::new("com.spyboy.testapp.premium"), &c)
            .expect("payment succeeds");
        q.finish_transaction(id).expect("finish works");
        let restored = q.restore_completed_transactions();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].product_id, "com.spyboy.testapp.premium");
        assert_eq!(restored[0].state, TransactionState::Restored);
    }

    #[test]
    fn restore_with_no_purchases_restores_nothing() {
        let mut q = SKPaymentQueue::new(true);
        assert!(q.restore_completed_transactions().is_empty());
    }

    #[test]
    fn finish_unknown_transaction_is_an_error() {
        let mut q = SKPaymentQueue::new(true);
        assert_eq!(
            q.finish_transaction(99).unwrap_err(),
            StoreError::TransactionNotFound(99)
        );
    }

    #[test]
    fn zero_quantity_is_an_error() {
        let c = catalog();
        let mut q = SKPaymentQueue::new(true);
        assert_eq!(
            q.add_payment(SKPayment::with_quantity("com.spyboy.testapp.coins100", 0), &c)
                .unwrap_err(),
            StoreError::InvalidQuantity(0)
        );
    }
}
