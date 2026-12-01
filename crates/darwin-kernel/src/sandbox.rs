//! Sandbox profiles: mock entitlement checks.
//!
//! Real sandboxd enforces the app's entitlements in the kernel:
//! an operation the profile does not allow is denied before it
//! runs. This checks an operation against the profile applied to
//! a bundle id and denies what the profile does not allow, with
//! every check recorded in a log. It enforces nothing on the host;
//! it is the model the HLE consults before it performs the same
//! operation on the app's behalf.

use crate::DarwinError;
use std::collections::{HashMap, HashSet};

/// One operation a sandbox profile may allow or deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SandboxOperation {
    NetworkOutbound,
    NetworkInbound,
    FileRead,
    FileWrite,
    KeychainAccess,
    LocationAccess,
    CameraAccess,
    MicrophoneAccess,
    PushRegistration,
    BackgroundFetch,
}

impl SandboxOperation {
    pub fn name(self) -> &'static str {
        match self {
            Self::NetworkOutbound => "network-outbound",
            Self::NetworkInbound => "network-inbound",
            Self::FileRead => "file-read",
            Self::FileWrite => "file-write",
            Self::KeychainAccess => "keychain-access",
            Self::LocationAccess => "location-access",
            Self::CameraAccess => "camera-access",
            Self::MicrophoneAccess => "microphone-access",
            Self::PushRegistration => "push-registration",
            Self::BackgroundFetch => "background-fetch",
        }
    }
}

/// A sandbox profile: a name plus the operations it allows.
#[derive(Debug, Clone)]
pub struct SandboxProfile {
    pub name: String,
    allowed: HashSet<SandboxOperation>,
}

impl SandboxProfile {
    pub fn new(name: &str, allowed: &[SandboxOperation]) -> Self {
        Self {
            name: name.to_string(),
            allowed: allowed.iter().copied().collect(),
        }
    }

    /// A normal app: its own files, the keychain, outbound
    /// network, push registration, and background fetch. No
    /// inbound network, no camera, microphone, or location.
    pub fn default_app() -> Self {
        Self::new(
            "default-app",
            &[
                SandboxOperation::NetworkOutbound,
                SandboxOperation::FileRead,
                SandboxOperation::FileWrite,
                SandboxOperation::KeychainAccess,
                SandboxOperation::PushRegistration,
                SandboxOperation::BackgroundFetch,
            ],
        )
    }

    /// An app extension: its own files and the keychain only.
    pub fn app_extension() -> Self {
        Self::new(
            "app-extension",
            &[
                SandboxOperation::FileRead,
                SandboxOperation::FileWrite,
                SandboxOperation::KeychainAccess,
            ],
        )
    }

    /// Nothing is allowed.
    pub fn empty() -> Self {
        Self::new("empty", &[])
    }

    pub fn allows(&self, operation: SandboxOperation) -> bool {
        self.allowed.contains(&operation)
    }

    pub fn allowed_count(&self) -> usize {
        self.allowed.len()
    }
}

/// The sandbox: bundle id to profile, plus the check log.
#[derive(Debug, Default)]
pub struct Sandbox {
    profiles: HashMap<String, SandboxProfile>,
    log: Vec<(String, SandboxOperation, bool)>,
}

impl Sandbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a profile to a bundle id, replacing any old one.
    pub fn apply(&mut self, bundle_id: &str, profile: SandboxProfile) {
        self.profiles.insert(bundle_id.to_string(), profile);
    }

    /// Remove a bundle id's profile.
    pub fn remove(&mut self, bundle_id: &str) -> bool {
        self.profiles.remove(bundle_id).is_some()
    }

    /// Check an operation against the bundle id's profile. A
    /// bundle id with no profile is denied. Every check is logged.
    pub fn check(
        &mut self,
        bundle_id: &str,
        operation: SandboxOperation,
    ) -> Result<(), DarwinError> {
        let allowed = self
            .profiles
            .get(bundle_id)
            .map(|p| p.allows(operation))
            .unwrap_or(false);
        self.log
            .push((bundle_id.to_string(), operation, allowed));
        if allowed {
            Ok(())
        } else {
            let profile = self
                .profiles
                .get(bundle_id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "none".to_string());
            Err(DarwinError::SandboxDenied {
                operation: operation.name().to_string(),
                profile,
            })
        }
    }

    /// The profile applied to a bundle id, if any.
    pub fn profile_for(&self, bundle_id: &str) -> Option<&SandboxProfile> {
        self.profiles.get(bundle_id)
    }

    /// The check log: bundle id, operation, allowed.
    pub fn check_log(&self) -> &[(String, SandboxOperation, bool)] {
        &self.log
    }

    pub fn denied_count(&self) -> usize {
        self.log.iter().filter(|(_, _, allowed)| !allowed).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_app_allows_its_own_work() {
        let mut sandbox = Sandbox::new();
        sandbox.apply("com.spyboy.testapp", SandboxProfile::default_app());
        assert!(sandbox
            .check("com.spyboy.testapp", SandboxOperation::NetworkOutbound)
            .is_ok());
        assert!(sandbox
            .check("com.spyboy.testapp", SandboxOperation::FileWrite)
            .is_ok());
        assert!(sandbox
            .check("com.spyboy.testapp", SandboxOperation::KeychainAccess)
            .is_ok());
        let err = sandbox
            .check("com.spyboy.testapp", SandboxOperation::CameraAccess)
            .unwrap_err();
        assert!(matches!(
            err,
            DarwinError::SandboxDenied { operation, .. } if operation == "camera-access"
        ));
        // No profile at all is denied too.
        assert!(sandbox
            .check("com.spyboy.other", SandboxOperation::FileRead)
            .is_err());
        assert_eq!(sandbox.denied_count(), 2);
    }

    #[test]
    fn app_extension_has_no_network() {
        let mut sandbox = Sandbox::new();
        sandbox.apply("com.spyboy.widget", SandboxProfile::app_extension());
        assert!(sandbox
            .check("com.spyboy.widget", SandboxOperation::FileRead)
            .is_ok());
        assert!(sandbox
            .check("com.spyboy.widget", SandboxOperation::NetworkOutbound)
            .is_err());
        assert!(sandbox.remove("com.spyboy.widget"));
        assert!(!sandbox.remove("com.spyboy.widget"));
        assert!(sandbox.profile_for("com.spyboy.widget").is_none());
    }

    #[test]
    fn empty_profile_denies_everything() {
        let mut sandbox = Sandbox::new();
        sandbox.apply("com.spyboy.locked", SandboxProfile::empty());
        for op in [
            SandboxOperation::NetworkOutbound,
            SandboxOperation::FileRead,
            SandboxOperation::KeychainAccess,
        ] {
            assert!(sandbox.check("com.spyboy.locked", op).is_err());
        }
        assert_eq!(sandbox.check_log().len(), 3);
    }
}
