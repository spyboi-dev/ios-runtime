//! securityd, the Darwin security daemon, over the real Keychain.
//!
//! Real securityd owns the keychain and answers SecItem calls
//! from apps over Mach. This routes the same calls to the
//! file-backed Keychain in `persistence` (AES-256-GCM at rest,
//! PBKDF2 over the caller-supplied device secret), and adds the
//! access-group check the real daemon enforces: an item is
//! registered under one access group, and a request naming a
//! different group is denied without touching the item.

use crate::DarwinError;
use persistence::{Keychain, PersistenceError};
use std::collections::HashMap;
use std::path::PathBuf;

/// The security daemon: a Keychain plus an access-group table.
pub struct Securityd {
    keychain: Keychain,
    groups: HashMap<(String, String), String>,
    default_group: String,
}

fn persistence_error(e: PersistenceError) -> DarwinError {
    DarwinError::Persistence(e.to_string())
}

impl Securityd {
    /// Open the daemon on a keychain root. `default_group` is the
    /// access group used when a call names none.
    pub fn new(
        root: PathBuf,
        device_secret: &[u8],
        default_group: &str,
    ) -> Result<Self, DarwinError> {
        let keychain = Keychain::new(root, device_secret).map_err(persistence_error)?;
        Ok(Self {
            keychain,
            groups: HashMap::new(),
            default_group: default_group.to_string(),
        })
    }

    fn group_for(&self, service: &str, account: &str) -> String {
        self.groups
            .get(&(service.to_string(), account.to_string()))
            .cloned()
            .unwrap_or_else(|| self.default_group.clone())
    }

    fn check_group(&self, service: &str, account: &str, group: &str) -> Result<(), DarwinError> {
        let registered = self.group_for(service, account);
        if registered != group {
            return Err(DarwinError::AccessDenied(format!(
                "{service}:{account} belongs to access group {registered}, not {group}"
            )));
        }
        Ok(())
    }

    /// SecItemAdd. An existing item is a duplicate, matching the
    /// Keychain API.
    pub fn add(
        &mut self,
        service: &str,
        account: &str,
        data: &[u8],
        access_group: Option<&str>,
    ) -> Result<(), DarwinError> {
        let group = access_group.unwrap_or(&self.default_group).to_string();
        self.keychain
            .add(service, account, data)
            .map_err(persistence_error)?;
        self.groups
            .insert((service.to_string(), account.to_string()), group);
        Ok(())
    }

    /// SecItemCopyMatching.
    pub fn get(
        &self,
        service: &str,
        account: &str,
        access_group: Option<&str>,
    ) -> Result<Option<Vec<u8>>, DarwinError> {
        let group = access_group.unwrap_or(&self.default_group);
        self.check_group(service, account, group)?;
        self.keychain
            .get(service, account)
            .map_err(persistence_error)
    }

    /// SecItemUpdate.
    pub fn update(
        &self,
        service: &str,
        account: &str,
        data: &[u8],
        access_group: Option<&str>,
    ) -> Result<(), DarwinError> {
        let group = access_group.unwrap_or(&self.default_group);
        self.check_group(service, account, group)?;
        self.keychain
            .update(service, account, data)
            .map_err(persistence_error)
    }

    /// SecItemDelete.
    pub fn delete(
        &mut self,
        service: &str,
        account: &str,
        access_group: Option<&str>,
    ) -> Result<(), DarwinError> {
        let group = access_group.unwrap_or(&self.default_group);
        self.check_group(service, account, group)?;
        self.keychain
            .delete(service, account)
            .map_err(persistence_error)?;
        self.groups.remove(&(service.to_string(), account.to_string()));
        Ok(())
    }

    /// The access group an item is registered under.
    pub fn access_group(&self, service: &str, account: &str) -> String {
        self.group_for(service, account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(name: &str) -> Securityd {
        let dir = std::env::temp_dir().join(format!("ios-runtime-m40-securityd-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        Securityd::new(dir, b"device-secret", "com.spyboy.app").unwrap()
    }

    #[test]
    fn add_get_update_delete_round_trip() {
        let mut daemon = daemon("round-trip");
        daemon
            .add("com.spyboy.svc", "user", b"secret-21", None)
            .unwrap();
        assert_eq!(
            daemon.access_group("com.spyboy.svc", "user"),
            "com.spyboy.app"
        );
        assert_eq!(
            daemon
                .get("com.spyboy.svc", "user", None)
                .unwrap()
                .unwrap(),
            b"secret-21"
        );
        daemon
            .update("com.spyboy.svc", "user", b"secret-42", None)
            .unwrap();
        assert_eq!(
            daemon
                .get("com.spyboy.svc", "user", None)
                .unwrap()
                .unwrap(),
            b"secret-42"
        );
        daemon.delete("com.spyboy.svc", "user", None).unwrap();
        assert_eq!(
            daemon.get("com.spyboy.svc", "user", None).unwrap(),
            None
        );
    }

    #[test]
    fn wrong_access_group_is_denied() {
        let mut daemon = daemon("wrong-group");
        daemon
            .add("com.spyboy.svc", "user", b"secret", Some("com.spyboy.app"))
            .unwrap();
        let err = daemon
            .get("com.spyboy.svc", "user", Some("com.other.app"))
            .unwrap_err();
        assert!(matches!(err, DarwinError::AccessDenied(_)));
        assert!(daemon
            .get("com.spyboy.svc", "user", Some("com.spyboy.app"))
            .unwrap()
            .is_some());
        // The denied read did not touch the item.
        assert_eq!(
            daemon
                .get("com.spyboy.svc", "user", None)
                .unwrap()
                .unwrap(),
            b"secret"
        );
    }

    #[test]
    fn duplicate_add_is_an_error() {
        let mut daemon = daemon("duplicate");
        daemon.add("svc", "acct", b"one", None).unwrap();
        assert!(daemon.add("svc", "acct", b"two", None).is_err());
    }
}
