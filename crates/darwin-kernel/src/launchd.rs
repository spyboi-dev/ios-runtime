//! launchd service registry, in-process only.
//!
//! Real launchd owns the service directory for the whole system
//! and starts services on demand. There is no launchd here, so
//! this is a registry of service records: register a service,
//! look it up by name, remove it. Nothing is started; the record
//! is what a guest would hand to launchd, and the lookup is what
//! a guest would ask launchd for.

use crate::DarwinError;
use std::collections::HashMap;

/// One launchd service record, as it would appear in a launchd
/// plist: the label, the program arguments, and the two flags
/// guests most often set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchdService {
    pub name: String,
    pub label: String,
    pub program_arguments: Vec<String>,
    pub on_demand: bool,
    pub keep_alive: bool,
}

impl LaunchdService {
    pub fn new(name: impl Into<String>, program: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            label: name.clone(),
            name,
            program_arguments: vec![program.into()],
            on_demand: false,
            keep_alive: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct LaunchdRegistry {
    services: HashMap<String, LaunchdService>,
    /// Successful lookups, in order; a guest asks launchd for a
    /// service by name and gets its record back.
    pub lookup_log: Vec<String>,
}

impl LaunchdRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, service: LaunchdService) -> Result<(), DarwinError> {
        if self.services.contains_key(&service.name) {
            return Err(DarwinError::ServiceAlreadyRegistered(service.name));
        }
        self.services.insert(service.name.clone(), service);
        Ok(())
    }

    pub fn lookup(&mut self, name: &str) -> Result<&LaunchdService, DarwinError> {
        let service = self
            .services
            .get(name)
            .ok_or_else(|| DarwinError::UnknownService(name.to_string()))?;
        self.lookup_log.push(name.to_string());
        Ok(service)
    }

    pub fn remove(&mut self, name: &str) -> Result<LaunchdService, DarwinError> {
        self.services
            .remove(name)
            .ok_or_else(|| DarwinError::UnknownService(name.to_string()))
    }

    pub fn service_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.services.keys().map(|s| s.as_str()).collect();
        names.sort_unstable();
        names
    }

    pub fn service_count(&self) -> usize {
        self.services.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchd_register_lookup_remove_round_trip() {
        let mut registry = LaunchdRegistry::new();
        let mut service = LaunchdService::new("com.spyboy.helper", "/usr/libexec/helper");
        service.on_demand = true;
        service.keep_alive = true;
        registry.register(service).unwrap();
        assert_eq!(registry.service_count(), 1);
        let found = registry.lookup("com.spyboy.helper").unwrap();
        assert_eq!(found.label, "com.spyboy.helper");
        assert_eq!(found.program_arguments, vec!["/usr/libexec/helper"]);
        assert!(found.on_demand);
        assert!(found.keep_alive);
        assert_eq!(registry.lookup_log, vec!["com.spyboy.helper"]);
        let removed = registry.remove("com.spyboy.helper").unwrap();
        assert_eq!(removed.name, "com.spyboy.helper");
        assert_eq!(registry.service_count(), 0);
    }

    #[test]
    fn launchd_unknown_service_and_double_register() {
        let mut registry = LaunchdRegistry::new();
        assert!(matches!(
            registry.lookup("com.spyboy.missing"),
            Err(DarwinError::UnknownService(_))
        ));
        assert!(matches!(
            registry.remove("com.spyboy.missing"),
            Err(DarwinError::UnknownService(_))
        ));
        registry
            .register(LaunchdService::new("com.spyboy.once", "/bin/once"))
            .unwrap();
        assert!(matches!(
            registry.register(LaunchdService::new("com.spyboy.once", "/bin/once")),
            Err(DarwinError::ServiceAlreadyRegistered(_))
        ));
    }

    #[test]
    fn launchd_service_names_are_sorted() {
        let mut registry = LaunchdRegistry::new();
        registry
            .register(LaunchdService::new("com.spyboy.zed", "/bin/zed"))
            .unwrap();
        registry
            .register(LaunchdService::new("com.spyboy.alpha", "/bin/alpha"))
            .unwrap();
        assert_eq!(
            registry.service_names(),
            vec!["com.spyboy.alpha", "com.spyboy.zed"]
        );
    }
}
