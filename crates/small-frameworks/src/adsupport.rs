//! ASIdentifierManager: the advertising identifier. The value is a
//! fixed test UUID, not a device identifier, and tracking is off
//! until a test turns it on.

/// Fixed test advertising identifier. Never a real device value.
pub const TEST_ADVERTISING_ID: &str = "00000000-0000-0000-0000-000000000042";

pub struct IdentifierManager {
    advertising_identifier: String,
    tracking_enabled: bool,
    resets: u32,
}

impl IdentifierManager {
    pub fn shared() -> Self {
        Self {
            advertising_identifier: TEST_ADVERTISING_ID.to_string(),
            tracking_enabled: false,
            resets: 0,
        }
    }

    /// Rotate the advertising identifier to the next deterministic
    /// test UUID. The value stays a fixed test UUID, never a real
    /// device identifier.
    pub fn reset_advertising_identifier(&mut self) {
        self.resets += 1;
        self.advertising_identifier = format!(
            "00000000-0000-0000-0000-{:012}",
            self.resets
        );
    }

    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// A fixed test attribution token. No ad network is involved.
    pub fn attribution_token() -> &'static str {
        "test-attribution-token-42"
    }

    pub fn advertising_identifier(&self) -> &str {
        &self.advertising_identifier
    }

    pub fn is_advertising_tracking_enabled(&self) -> bool {
        self.tracking_enabled
    }

    pub fn set_tracking_enabled(&mut self, enabled: bool) {
        self.tracking_enabled = enabled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_is_the_fixed_test_uuid_and_tracking_starts_off() {
        let mut m = IdentifierManager::shared();
        assert_eq!(m.advertising_identifier(), TEST_ADVERTISING_ID);
        assert!(!m.is_advertising_tracking_enabled());
        m.set_tracking_enabled(true);
        assert!(m.is_advertising_tracking_enabled());
    }
}
