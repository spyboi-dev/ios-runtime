//! LAContext: LocalAuthentication. Evaluation passes in test mode
//! when the policy is available. No biometric or passcode hardware
//! is touched; `can_evaluate` and `fail_next` are caller-controlled.

use crate::round2::LABiometryType;
use crate::SmallFrameworkError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPolicy {
    DeviceOwnerAuthentication,
    DeviceOwnerAuthenticationWithBiometrics,
}

pub struct AuthContext {
    can_evaluate: bool,
    fail_next: bool,
    evaluated: bool,
    biometry_type: LABiometryType,
}

impl AuthContext {
    pub fn new(can_evaluate: bool) -> Self {
        Self {
            can_evaluate,
            fail_next: false,
            evaluated: false,
            biometry_type: LABiometryType::None,
        }
    }

    /// Which biometric the device offers. Tests set it directly;
    /// a real device would read it from the hardware.
    pub fn set_biometry_type(&mut self, biometry_type: LABiometryType) {
        self.biometry_type = biometry_type;
    }

    pub fn biometry_type(&self) -> LABiometryType {
        self.biometry_type
    }

    pub fn can_evaluate_policy(&self, _policy: AuthPolicy) -> Result<bool, SmallFrameworkError> {
        Ok(self.can_evaluate)
    }

    /// Make the next evaluation fail with AuthenticationFailed.
    /// Tests use this for the failure path.
    pub fn set_fail_next(&mut self, fail: bool) {
        self.fail_next = fail;
    }

    pub fn evaluate_policy(
        &mut self,
        _policy: AuthPolicy,
        _reason: &str,
    ) -> Result<bool, SmallFrameworkError> {
        if !self.can_evaluate {
            return Err(SmallFrameworkError::NotAvailable {
                what: "no authentication method available".to_string(),
            });
        }
        if self.fail_next {
            self.fail_next = false;
            return Err(SmallFrameworkError::AuthenticationFailed);
        }
        self.evaluated = true;
        Ok(true)
    }

    pub fn evaluated(&self) -> bool {
        self.evaluated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluation_passes_and_records_it() {
        let mut ctx = AuthContext::new(true);
        assert_eq!(
            ctx.can_evaluate_policy(AuthPolicy::DeviceOwnerAuthenticationWithBiometrics),
            Ok(true)
        );
        assert_eq!(
            ctx.evaluate_policy(
                AuthPolicy::DeviceOwnerAuthenticationWithBiometrics,
                "unlock"
            ),
            Ok(true)
        );
        assert!(ctx.evaluated());
    }

    #[test]
    fn evaluation_fails_when_unavailable() {
        let mut ctx = AuthContext::new(false);
        assert_eq!(
            ctx.can_evaluate_policy(AuthPolicy::DeviceOwnerAuthentication),
            Ok(false)
        );
        assert!(matches!(
            ctx.evaluate_policy(AuthPolicy::DeviceOwnerAuthentication, "unlock"),
            Err(SmallFrameworkError::NotAvailable { .. })
        ));
        assert!(!ctx.evaluated());
    }

    #[test]
    fn fail_next_returns_authentication_failed_once() {
        let mut ctx = AuthContext::new(true);
        ctx.set_fail_next(true);
        assert_eq!(
            ctx.evaluate_policy(AuthPolicy::DeviceOwnerAuthentication, "unlock"),
            Err(SmallFrameworkError::AuthenticationFailed)
        );
        assert_eq!(
            ctx.evaluate_policy(AuthPolicy::DeviceOwnerAuthentication, "unlock"),
            Ok(true)
        );
    }
}
