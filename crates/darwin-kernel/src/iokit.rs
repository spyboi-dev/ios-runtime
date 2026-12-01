//! IOKit: a mock device registry in the shape of
//! `IORegistryEntry` / `IOService`.
//!
//! Milestone 43. A real IOKit registry is a tree of device
//! objects with properties, parents, and children, matched by
//! class and name. This registry keeps that shape in process:
//! services register with a class name and string properties,
//! children attach to parents, and lookups run by name, by
//! class, or by parent. It is a registry, not a driver: no
//! hardware is probed, and the properties are the ones the
//! caller registered. The well-known service names here
//! (`IOPlatformExpertDevice`, `AppleARMPE`, and the rest) are
//! the names iOS device trees use; the registry only holds
//! entries the runtime or a test put there.

use std::collections::HashMap;

/// One registered device: name, IOKit class, string properties,
/// and its place in the tree.
#[derive(Debug, Clone)]
pub struct IOService {
    pub name: String,
    pub class_name: String,
    pub properties: HashMap<String, String>,
    pub parent: Option<String>,
    pub children: Vec<String>,
}

impl IOService {
    pub fn new(name: &str, class_name: &str) -> Self {
        Self {
            name: name.to_string(),
            class_name: class_name.to_string(),
            properties: HashMap::new(),
            parent: None,
            children: Vec::new(),
        }
    }

    pub fn set_property(&mut self, key: &str, value: &str) {
        self.properties.insert(key.to_string(), value.to_string());
    }

    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(|s| s.as_str())
    }
}

/// The registry: services by name, in registration order.
#[derive(Debug, Default)]
pub struct IORegistry {
    services: HashMap<String, IOService>,
    order: Vec<String>,
}

impl IORegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a service. Registering the same name twice
    /// replaces the first entry but keeps its position.
    pub fn register(&mut self, service: IOService) {
        if !self.services.contains_key(&service.name) {
            self.order.push(service.name.clone());
        }
        self.services.insert(service.name.clone(), service);
    }

    /// Register a service as a child of an existing parent.
    /// Returns false when the parent is not registered.
    pub fn register_child(&mut self, parent: &str, mut service: IOService) -> bool {
        if !self.services.contains_key(parent) {
            return false;
        }
        service.parent = Some(parent.to_string());
        let name = service.name.clone();
        self.register(service);
        if let Some(p) = self.services.get_mut(parent) {
            if !p.children.contains(&name) {
                p.children.push(name);
            }
        }
        true
    }

    /// Look a service up by name.
    pub fn find_service(&self, name: &str) -> Option<&IOService> {
        self.services.get(name)
    }

    /// Mutable lookup by name.
    pub fn find_service_mut(&mut self, name: &str) -> Option<&mut IOService> {
        self.services.get_mut(name)
    }

    /// Every service whose IOKit class matches, in
    /// registration order.
    pub fn find_by_class(&self, class_name: &str) -> Vec<&IOService> {
        self.order
            .iter()
            .filter_map(|name| self.services.get(name))
            .filter(|s| s.class_name == class_name)
            .collect()
    }

    /// The children of a service, in registration order.
    pub fn children_of(&self, name: &str) -> Vec<&IOService> {
        let Some(service) = self.services.get(name) else {
            return Vec::new();
        };
        service
            .children
            .iter()
            .filter_map(|child| self.services.get(child))
            .collect()
    }

    /// Remove a service and detach it from its parent. Its
    /// children stay registered, orphaned.
    pub fn remove(&mut self, name: &str) -> Option<IOService> {
        let removed = self.services.remove(name)?;
        self.order.retain(|n| n != name);
        if let Some(parent) = removed.parent.as_deref() {
            if let Some(p) = self.services.get_mut(parent) {
                p.children.retain(|c| c != name);
            }
        }
        Some(removed)
    }

    /// How many services are registered.
    pub fn service_count(&self) -> usize {
        self.services.len()
    }

    /// Service names in registration order.
    pub fn service_names(&self) -> &[String] {
        &self.order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with_devices() -> IORegistry {
        let mut reg = IORegistry::new();
        let mut root = IOService::new("Root", "IORegistryEntry");
        root.set_property("model", "iPhone15,3");
        reg.register(root);
        let mut pe = IOService::new("AppleARMPE", "IOPlatformExpertDevice");
        pe.set_property("platform-name", "t8112");
        reg.register_child("Root", pe);
        for i in 0..3 {
            let mut dev = IOService::new(&format!("display-{i}"), "IODisplay");
            dev.set_property("width", "1179");
            reg.register_child("AppleARMPE", dev);
        }
        reg
    }

    #[test]
    fn find_by_name_and_class() {
        let reg = registry_with_devices();
        assert_eq!(reg.service_count(), 5);
        let pe = reg.find_service("AppleARMPE").unwrap();
        assert_eq!(pe.class_name, "IOPlatformExpertDevice");
        assert_eq!(pe.property("platform-name"), Some("t8112"));
        assert_eq!(pe.parent.as_deref(), Some("Root"));
        assert!(reg.find_service("Missing").is_none());
        let displays = reg.find_by_class("IODisplay");
        assert_eq!(displays.len(), 3);
        assert_eq!(displays[0].name, "display-0");
        assert!(reg.find_by_class("IONetwork").is_empty());
    }

    #[test]
    fn children_attach_to_parents() {
        let reg = registry_with_devices();
        let children = reg.children_of("AppleARMPE");
        assert_eq!(children.len(), 3);
        assert_eq!(children[2].name, "display-2");
        let root_children = reg.children_of("Root");
        assert_eq!(root_children.len(), 1);
        assert_eq!(root_children[0].name, "AppleARMPE");
        assert!(reg.children_of("Missing").is_empty());
    }

    #[test]
    fn child_of_unknown_parent_is_rejected() {
        let mut reg = IORegistry::new();
        let dev = IOService::new("orphan", "IODisplay");
        assert!(!reg.register_child("Missing", dev));
        assert_eq!(reg.service_count(), 0);
    }

    #[test]
    fn remove_detaches_from_parent() {
        let mut reg = registry_with_devices();
        let removed = reg.remove("display-1").unwrap();
        assert_eq!(removed.name, "display-1");
        assert_eq!(reg.service_count(), 4);
        let pe = reg.find_service("AppleARMPE").unwrap();
        assert_eq!(pe.children, vec!["display-0", "display-2"]);
        assert!(reg.remove("display-1").is_none());
        // Re-registering a removed name appends it at the end.
        reg.register(IOService::new("display-1", "IODisplay"));
        assert_eq!(reg.service_count(), 5);
        assert_eq!(reg.service_names()[4], "display-1");
    }
}
