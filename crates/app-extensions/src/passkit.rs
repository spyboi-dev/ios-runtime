//! PassKit: passes and a mock payment authorization flow.
//!
//! Milestone 23. `PKPass` parses the JSON a `.pkpass` bundle
//! carries (`pass.json`): description, organization, pass type,
//! serial number, and an optional barcode. `PKPaymentAuthorizationViewController`
//! runs the authorization state machine over a mock payment: it
//! presents, authorizes with a fixed test token, and dismisses.
//! No real payment network is involved, and no card data is
//! stored anywhere here.

use super::AppExtensionError;

/// A pass, parsed from its `pass.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PKPass {
    pub description: String,
    pub organization_name: String,
    pub pass_type_identifier: String,
    pub serial_number: String,
    pub barcode_format: Option<String>,
    pub barcode_message: Option<String>,
}

impl PKPass {
    /// Parse `pass.json` text. A missing required field or bad
    /// JSON is a typed error naming the problem.
    pub fn from_json(json: &str) -> Result<Self, AppExtensionError> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|e| AppExtensionError::InvalidPass(e.to_string()))?;
        let field = |name: &str| -> Result<String, AppExtensionError> {
            value
                .get(name)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    AppExtensionError::InvalidPass(format!("missing string field {name}"))
                })
        };
        let barcode = value.get("barcode");
        Ok(Self {
            description: field("description")?,
            organization_name: field("organizationName")?,
            pass_type_identifier: field("passTypeIdentifier")?,
            serial_number: field("serialNumber")?,
            barcode_format: barcode
                .and_then(|b| b.get("format"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            barcode_message: barcode
                .and_then(|b| b.get("message"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        })
    }
}

/// The outcome of a mock payment authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaymentAuthorizationResult {
    /// Authorized, with a fixed test token. No real charge.
    Authorized { token: String },
    Declined,
}

/// The payment authorization view controller: present, authorize,
/// dismiss. `fail_next` makes the next authorization decline,
/// which is how the failure path is tested.
#[derive(Debug)]
pub struct PKPaymentAuthorizationViewController {
    pass: PKPass,
    presented: bool,
    fail_next: bool,
    events: Vec<String>,
}

impl PKPaymentAuthorizationViewController {
    pub fn new(pass: PKPass) -> Self {
        Self {
            pass,
            presented: false,
            fail_next: false,
            events: Vec::new(),
        }
    }

    pub fn pass(&self) -> &PKPass {
        &self.pass
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    pub fn present(&mut self) -> Result<(), AppExtensionError> {
        if self.presented {
            return Err(AppExtensionError::InvalidState {
                what: "payment sheet is already presented".to_string(),
            });
        }
        self.presented = true;
        self.events.push("presented".to_string());
        Ok(())
    }

    /// Authorize a payment of `amount_cents`. The sheet must be
    /// presented. A zero amount is an error; the mock authorizes
    /// any positive amount with the fixed test token.
    pub fn authorize(
        &mut self,
        amount_cents: u64,
    ) -> Result<PaymentAuthorizationResult, AppExtensionError> {
        if !self.presented {
            return Err(AppExtensionError::NotPresented);
        }
        if amount_cents == 0 {
            return Err(AppExtensionError::InvalidState {
                what: "amount is zero".to_string(),
            });
        }
        if self.fail_next {
            self.fail_next = false;
            self.events.push("declined".to_string());
            return Ok(PaymentAuthorizationResult::Declined);
        }
        self.events.push("authorized".to_string());
        Ok(PaymentAuthorizationResult::Authorized {
            token: "test-payment-token".to_string(),
        })
    }

    /// Make the next authorization decline instead of authorizing.
    pub fn fail_next(&mut self) {
        self.fail_next = true;
    }

    pub fn dismiss(&mut self) -> Result<(), AppExtensionError> {
        if !self.presented {
            return Err(AppExtensionError::NotPresented);
        }
        self.presented = false;
        self.events.push("dismissed".to_string());
        Ok(())
    }

    pub fn events(&self) -> &[String] {
        &self.events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS_JSON: &str = r#"{
        "description": "Boarding pass",
        "organizationName": "Spyboy Air",
        "passTypeIdentifier": "pass.com.spyboy.boarding",
        "serialNumber": "SN-42",
        "barcode": { "format": "PKBarcodeFormatQR", "message": "SN-42" }
    }"#;

    fn test_pass() -> PKPass {
        PKPass::from_json(PASS_JSON).unwrap()
    }

    #[test]
    fn pass_parses_from_json() {
        let pass = test_pass();
        assert_eq!(pass.description, "Boarding pass");
        assert_eq!(pass.organization_name, "Spyboy Air");
        assert_eq!(pass.pass_type_identifier, "pass.com.spyboy.boarding");
        assert_eq!(pass.serial_number, "SN-42");
        assert_eq!(pass.barcode_format.as_deref(), Some("PKBarcodeFormatQR"));
        assert_eq!(pass.barcode_message.as_deref(), Some("SN-42"));
    }

    #[test]
    fn pass_without_a_barcode_parses() {
        let json = r#"{
            "description": "Coupon",
            "organizationName": "Spyboy Store",
            "passTypeIdentifier": "pass.com.spyboy.coupon",
            "serialNumber": "SN-7"
        }"#;
        let pass = PKPass::from_json(json).unwrap();
        assert_eq!(pass.barcode_format, None);
        assert_eq!(pass.barcode_message, None);
    }

    #[test]
    fn pass_with_bad_json_or_a_missing_field_is_an_error() {
        assert!(PKPass::from_json("{not json").is_err());
        let json = r#"{
            "description": "Coupon",
            "organizationName": "Spyboy Store",
            "passTypeIdentifier": "pass.com.spyboy.coupon"
        }"#;
        let err = PKPass::from_json(json).unwrap_err();
        assert_eq!(
            err,
            AppExtensionError::InvalidPass(
                "missing string field serialNumber".to_string()
            )
        );
    }

    #[test]
    fn payment_authorizes_with_the_test_token() {
        let mut sheet = PKPaymentAuthorizationViewController::new(test_pass());
        assert_eq!(sheet.pass().serial_number, "SN-42");
        sheet.present().unwrap();
        assert!(sheet.is_presented());
        let result = sheet.authorize(4200).unwrap();
        assert_eq!(
            result,
            PaymentAuthorizationResult::Authorized {
                token: "test-payment-token".to_string(),
            }
        );
        sheet.dismiss().unwrap();
        assert!(!sheet.is_presented());
        assert_eq!(
            sheet.events(),
            &["presented", "authorized", "dismissed"]
        );
    }

    #[test]
    fn fail_next_declines_and_then_authorizing_works_again() {
        let mut sheet = PKPaymentAuthorizationViewController::new(test_pass());
        sheet.present().unwrap();
        sheet.fail_next();
        assert_eq!(
            sheet.authorize(4200).unwrap(),
            PaymentAuthorizationResult::Declined
        );
        assert_eq!(
            sheet.authorize(4200).unwrap(),
            PaymentAuthorizationResult::Authorized {
                token: "test-payment-token".to_string(),
            }
        );
        assert_eq!(sheet.events(), &["presented", "declined", "authorized"]);
    }

    #[test]
    fn authorize_and_dismiss_require_a_presented_sheet() {
        let mut sheet = PKPaymentAuthorizationViewController::new(test_pass());
        assert_eq!(
            sheet.authorize(4200).unwrap_err(),
            AppExtensionError::NotPresented
        );
        assert_eq!(sheet.dismiss().unwrap_err(), AppExtensionError::NotPresented);
        sheet.present().unwrap();
        assert!(sheet.present().is_err());
        assert!(sheet.authorize(0).is_err());
    }
}
