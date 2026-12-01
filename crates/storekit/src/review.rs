//! StoreKit round 2: receipt refresh, review requests, the
//! store product view controller, and the App Clip overlay.
//!
//! Milestone 54. `SKReceiptRefreshRequest` returns a canned
//! receipt: there is no App Store to refresh against, so the
//! receipt is a fixed string and the request finishes at once.
//! `SKStoreReviewController` enforces the real three-prompts-a-year
//! limit on a caller-controlled clock. `SKStoreProductViewController`
//! loads a product from the mock catalog and presents it.
//! `SKOverlay` presents an App Clip overlay configuration. The
//! existing product, payment, queue, and transaction types live
//! in `lib.rs` since Milestone 13 and are not duplicated here.

use crate::{MockCatalog, StoreError};

/// `SKReceiptRefreshRequest`: ask the store for a fresh receipt.
/// The mock store hands back a fixed receipt string at once.
pub struct SKReceiptRefreshRequest {
    receipt: Option<String>,
    did_finish: bool,
}

impl SKReceiptRefreshRequest {
    pub fn new() -> Self {
        Self {
            receipt: None,
            did_finish: false,
        }
    }

    /// Refresh the receipt. Always succeeds in the mock store.
    pub fn start(&mut self) {
        self.receipt = Some("bW9jay1yZWNlaXB0LXNweWJveQ==".to_string());
        self.did_finish = true;
    }

    pub fn receipt_data(&self) -> Option<&str> {
        self.receipt.as_deref()
    }

    pub fn did_finish(&self) -> bool {
        self.did_finish
    }
}

impl Default for SKReceiptRefreshRequest {
    fn default() -> Self {
        Self::new()
    }
}

/// `SKStoreReviewController`: request a review prompt. The real
/// controller shows at most three prompts in 365 days; this one
/// enforces the same limit on the caller-controlled clock and
/// returns whether the prompt was shown.
#[derive(Debug, Default)]
pub struct SKStoreReviewController {
    requests: Vec<f64>,
}

impl SKStoreReviewController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request a review at time `now` (seconds since 1970).
    /// Returns true when the prompt was shown, false when the
    /// three-per-year limit was already hit.
    pub fn request_review(&mut self, now: f64) -> bool {
        self.requests.retain(|t| now - t < 365.0 * 24.0 * 3600.0);
        if self.requests.len() >= 3 {
            return false;
        }
        self.requests.push(now);
        true
    }

    pub fn request_count(&self) -> usize {
        self.requests.len()
    }
}

/// Where an App Clip overlay appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SKOverlayPosition {
    Bottom,
    BottomRaised,
}

/// `SKOverlay.AppClipOverlayConfiguration`: which app clip the
/// overlay opens, and where it sits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppClipOverlayConfiguration {
    pub app_identifier: String,
    pub position: SKOverlayPosition,
}

impl AppClipOverlayConfiguration {
    pub fn new(app_identifier: &str, position: SKOverlayPosition) -> Self {
        Self {
            app_identifier: app_identifier.to_string(),
            position,
        }
    }
}

/// `SKOverlay`: present an App Clip overlay. Presenting while
/// one is already presented is a no-op that returns false.
#[derive(Debug, Default)]
pub struct SKOverlay {
    presented: bool,
    configuration: Option<AppClipOverlayConfiguration>,
}

impl SKOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn present(&mut self, configuration: AppClipOverlayConfiguration) -> bool {
        if self.presented {
            return false;
        }
        self.presented = true;
        self.configuration = Some(configuration);
        true
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
        self.configuration = None;
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    pub fn configuration(&self) -> Option<&AppClipOverlayConfiguration> {
        self.configuration.as_ref()
    }
}

/// `SKStoreProductViewController`: load a product from the
/// catalog and present its store page. Loading an unknown
/// product id is a typed error; presenting with nothing loaded
/// is a typed error too.
#[derive(Debug, Default)]
pub struct SKStoreProductViewController {
    loaded_product_id: Option<String>,
    presented: bool,
    /// Observer-visible event log, in order.
    pub event_log: Vec<String>,
}

impl SKStoreProductViewController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_product(
        &mut self,
        product_id: &str,
        catalog: &MockCatalog,
    ) -> Result<(), StoreError> {
        if catalog.product(product_id).is_none() {
            return Err(StoreError::UnknownProduct(product_id.to_string()));
        }
        self.loaded_product_id = Some(product_id.to_string());
        self.event_log
            .push(format!("loaded product {product_id}"));
        Ok(())
    }

    pub fn loaded_product_id(&self) -> Option<&str> {
        self.loaded_product_id.as_deref()
    }

    pub fn present(&mut self) -> Result<(), StoreError> {
        let id = self
            .loaded_product_id
            .clone()
            .ok_or(StoreError::NoProductLoaded)?;
        if self.presented {
            return Err(StoreError::InvalidState(
                "store product view is already presented".to_string(),
            ));
        }
        self.presented = true;
        self.event_log.push(format!("presented product {id}"));
        Ok(())
    }

    pub fn dismiss(&mut self) {
        if self.presented {
            self.presented = false;
            self.event_log.push("dismissed store product view".to_string());
        }
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SKProduct;

    fn catalog() -> MockCatalog {
        let mut c = MockCatalog::new();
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
    fn receipt_refresh_returns_a_fixed_receipt() {
        let mut request = SKReceiptRefreshRequest::new();
        assert!(!request.did_finish());
        assert_eq!(request.receipt_data(), None);
        request.start();
        assert!(request.did_finish());
        assert_eq!(
            request.receipt_data(),
            Some("bW9jay1yZWNlaXB0LXNweWJveQ==")
        );
    }

    #[test]
    fn review_controller_limits_to_three_per_year() {
        let mut controller = SKStoreReviewController::new();
        assert!(controller.request_review(0.0));
        assert!(controller.request_review(1.0));
        assert!(controller.request_review(2.0));
        assert!(!controller.request_review(3.0));
        assert_eq!(controller.request_count(), 3);
        // A year later the window slides and prompts resume.
        assert!(controller.request_review(366.0 * 24.0 * 3600.0));
        assert_eq!(controller.request_count(), 1);
    }

    #[test]
    fn store_product_view_loads_presents_and_dismisses() {
        let c = catalog();
        let mut view = SKStoreProductViewController::new();
        assert_eq!(
            view.present().unwrap_err(),
            StoreError::NoProductLoaded
        );
        assert_eq!(
            view.load_product("com.spyboy.testapp.missing", &c)
                .unwrap_err(),
            StoreError::UnknownProduct("com.spyboy.testapp.missing".to_string())
        );
        view.load_product("com.spyboy.testapp.premium", &c)
            .unwrap();
        assert_eq!(
            view.loaded_product_id(),
            Some("com.spyboy.testapp.premium")
        );
        view.present().unwrap();
        assert!(view.is_presented());
        assert!(matches!(
            view.present(),
            Err(StoreError::InvalidState(_))
        ));
        view.dismiss();
        assert!(!view.is_presented());
        assert_eq!(view.event_log.len(), 3);
    }

    #[test]
    fn overlay_present_and_dismiss() {
        let mut overlay = SKOverlay::new();
        assert!(!overlay.is_presented());
        assert!(overlay.present(AppClipOverlayConfiguration::new(
            "com.spyboy.testapp.clip",
            SKOverlayPosition::BottomRaised,
        )));
        assert!(overlay.is_presented());
        assert_eq!(
            overlay.configuration().unwrap().app_identifier,
            "com.spyboy.testapp.clip"
        );
        assert_eq!(
            overlay.configuration().unwrap().position,
            SKOverlayPosition::BottomRaised
        );
        assert!(!overlay.present(AppClipOverlayConfiguration::new(
            "com.spyboy.testapp.clip",
            SKOverlayPosition::Bottom,
        )));
        overlay.dismiss();
        assert!(!overlay.is_presented());
        assert_eq!(overlay.configuration(), None);
    }
}
