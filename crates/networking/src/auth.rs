//! HTTP Basic authentication challenges.
//!
//! Milestone 31. A `CredentialStore` holds one username and
//! password per host, the way `NSURLCredentialStorage` holds
//! credentials per protection space. `UrlSession` answers a
//! 401 with a `Basic` challenge by retrying once with the
//! stored credential for that host; without a credential, the
//! 401 comes back untouched. Only Basic is handled: a Digest
//! challenge is left to the caller, and the retry is a single
//! round trip, never a loop.

use std::collections::HashMap;

/// One username and password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub username: String,
    pub password: String,
}

/// Credentials keyed by host.
#[derive(Debug, Clone, Default)]
pub struct CredentialStore {
    entries: HashMap<String, Credential>,
}

impl CredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a credential for `host`. Storing again replaces
    /// the earlier one.
    pub fn add(&mut self, host: &str, username: &str, password: &str) {
        self.entries.insert(
            host.to_string(),
            Credential {
                username: username.to_string(),
                password: password.to_string(),
            },
        );
    }

    /// The credential for `host`, if one was stored.
    pub fn credential_for(&self, host: &str) -> Option<&Credential> {
        self.entries.get(host)
    }

    /// Drop the credential for `host`. Returns true when one
    /// was stored.
    pub fn remove(&mut self, host: &str) -> bool {
        self.entries.remove(host).is_some()
    }

    pub fn hosts(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
}

/// The `Authorization: Basic ...` header value for a
/// credential.
pub fn basic_auth_header(credential: &Credential) -> String {
    let plain = format!("{}:{}", credential.username, credential.password);
    format!("Basic {}", crate::base64_encode(plain.as_bytes()))
}

/// True when a `WWW-Authenticate` header names the Basic
/// scheme. The check is case-insensitive and accepts a list
/// like `Basic realm="x", Digest realm="y"`.
pub fn challenges_basic(www_authenticate: &str) -> bool {
    www_authenticate
        .split(',')
        .any(|part| part.trim().to_ascii_lowercase().starts_with("basic"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_adds_replaces_and_removes_credentials() {
        let mut store = CredentialStore::new();
        assert_eq!(store.credential_for("example.com"), None);
        store.add("example.com", "alice", "s3cret");
        assert_eq!(
            store.credential_for("example.com"),
            Some(&Credential {
                username: "alice".to_string(),
                password: "s3cret".to_string(),
            })
        );
        store.add("example.com", "bob", "other");
        assert_eq!(
            store.credential_for("example.com").unwrap().username,
            "bob"
        );
        assert!(store.remove("example.com"));
        assert!(!store.remove("example.com"));
        assert_eq!(store.credential_for("example.com"), None);
    }

    #[test]
    fn basic_header_is_base64_of_user_colon_password() {
        let credential = Credential {
            username: "alice".to_string(),
            password: "s3cret".to_string(),
        };
        assert_eq!(
            basic_auth_header(&credential),
            "Basic YWxpY2U6czNjcmV0"
        );
    }

    #[test]
    fn basic_challenge_detection() {
        assert!(challenges_basic("Basic realm=\"example\""));
        assert!(challenges_basic("basic realm=\"example\""));
        assert!(challenges_basic("Digest realm=\"x\", Basic realm=\"y\""));
        assert!(!challenges_basic("Digest realm=\"x\""));
        assert!(!challenges_basic("Bearer"));
    }
}
