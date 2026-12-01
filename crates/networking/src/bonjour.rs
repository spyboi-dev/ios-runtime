//! Bonjour / mDNS service discovery, matching `NetService` and
//! `NetServiceBrowser`.
//!
//! Milestone 36. There is no real mDNS socket here: the runtime
//! has no multicast group to join on this VM, and a guest
//! browsing for services would see nothing. Instead services
//! publish into a shared in-memory `ServiceRegistry`, and a
//! browser searches it. The API shape is the real one: a service
//! has a name, a type like `_http._tcp`, a domain, a port, and
//! TXT records; publishing registers it, browsing reports found
//! and lost events, and resolving returns the host and port.
//! A registry shared between two browsers is how two apps in the
//! same guest find each other in tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// One published service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetService {
    pub name: String,
    /// Service type, e.g. `_http._tcp`.
    pub service_type: String,
    pub domain: String,
    pub host: String,
    pub port: u16,
    /// TXT record key/value pairs.
    pub txt: Vec<(String, String)>,
}

impl NetService {
    pub fn new(name: &str, service_type: &str, domain: &str, port: u16) -> Self {
        Self {
            name: name.to_string(),
            service_type: service_type.to_string(),
            domain: domain.to_string(),
            host: "localhost".to_string(),
            port,
            txt: Vec::new(),
        }
    }

    pub fn with_txt(mut self, key: &str, value: &str) -> Self {
        self.txt.push((key.to_string(), value.to_string()));
        self
    }

    pub fn txt_value(&self, key: &str) -> Option<&str> {
        self.txt
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn key(&self) -> (String, String, String) {
        (
            self.name.clone(),
            self.service_type.clone(),
            self.domain.clone(),
        )
    }
}

/// The shared registry services publish into and browsers read.
/// Clone it to share one registry between publishers and browsers.
#[derive(Debug, Clone, Default)]
pub struct ServiceRegistry {
    inner: Arc<Mutex<HashMap<(String, String, String), NetService>>>,
}

impl ServiceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, service: NetService) {
        self.inner.lock().unwrap().insert(service.key(), service);
    }

    pub fn remove(&self, name: &str, service_type: &str, domain: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .remove(&(
                name.to_string(),
                service_type.to_string(),
                domain.to_string(),
            ))
            .is_some()
    }

    pub fn lookup(&self, name: &str, service_type: &str, domain: &str) -> Option<NetService> {
        self.inner
            .lock()
            .unwrap()
            .get(&(
                name.to_string(),
                service_type.to_string(),
                domain.to_string(),
            ))
            .cloned()
    }

    fn matching(&self, service_type: &str, domain: &str) -> Vec<NetService> {
        self.inner
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.service_type == service_type && s.domain == domain)
            .cloned()
            .collect()
    }
}

/// A browser event, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceBrowserEvent {
    Found(NetService),
    Lost(NetService),
}

/// Browses one service type in one domain. `search` snapshots
/// the registry and reports every match as Found; `refresh`
/// reports services that vanished since the last search as Lost
/// and newly appeared ones as Found. `resolve` returns the
/// service's host and port, the way `NetService.resolve` does.
pub struct ServiceBrowser {
    registry: ServiceRegistry,
    service_type: String,
    domain: String,
    known: HashMap<(String, String, String), NetService>,
    events: Vec<ServiceBrowserEvent>,
}

impl ServiceBrowser {
    pub fn new(registry: ServiceRegistry, service_type: &str, domain: &str) -> Self {
        Self {
            registry,
            service_type: service_type.to_string(),
            domain: domain.to_string(),
            known: HashMap::new(),
            events: Vec::new(),
        }
    }

    /// Search now: every matching service is a Found event.
    pub fn search(&mut self) -> Vec<ServiceBrowserEvent> {
        let found = self
            .registry
            .matching(&self.service_type, &self.domain);
        for service in found {
            self.known.insert(service.key(), service.clone());
            self.events.push(ServiceBrowserEvent::Found(service));
        }
        self.drain_events()
    }

    /// Re-read the registry: new services are Found, services
    /// that disappeared are Lost.
    pub fn refresh(&mut self) -> Vec<ServiceBrowserEvent> {
        let current = self
            .registry
            .matching(&self.service_type, &self.domain);
        let current_keys: Vec<_> = current.iter().map(|s| s.key()).collect();
        for service in current {
            if !self.known.contains_key(&service.key()) {
                self.known.insert(service.key(), service.clone());
                self.events.push(ServiceBrowserEvent::Found(service));
            }
        }
        let gone: Vec<_> = self
            .known
            .keys()
            .filter(|k| !current_keys.contains(k))
            .cloned()
            .collect();
        for key in gone {
            if let Some(service) = self.known.remove(&key) {
                self.events.push(ServiceBrowserEvent::Lost(service));
            }
        }
        self.drain_events()
    }

    pub fn drain_events(&mut self) -> Vec<ServiceBrowserEvent> {
        std::mem::take(&mut self.events)
    }

    /// Resolve a service to its host and port.
    pub fn resolve(&self, service: &NetService) -> Option<(String, u16)> {
        self.registry
            .lookup(&service.name, &service.service_type, &service.domain)
            .map(|s| (s.host, s.port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_search_and_resolve() {
        let registry = ServiceRegistry::new();
        let service = NetService::new("Printer", "_ipp._tcp", "local.", 631)
            .with_txt("model", "LaserJet");
        registry.publish(service.clone());
        let mut browser = ServiceBrowser::new(registry.clone(), "_ipp._tcp", "local.");
        let events = browser.search();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0], ServiceBrowserEvent::Found(service.clone()));
        assert_eq!(browser.resolve(&service), Some(("localhost".to_string(), 631)));
        assert_eq!(service.txt_value("model"), Some("LaserJet"));
        assert_eq!(service.txt_value("missing"), None);
    }

    #[test]
    fn browser_only_sees_its_type_and_domain() {
        let registry = ServiceRegistry::new();
        registry.publish(NetService::new("A", "_http._tcp", "local.", 80));
        registry.publish(NetService::new("B", "_http._tcp", "other.", 80));
        registry.publish(NetService::new("C", "_ipp._tcp", "local.", 631));
        let mut browser = ServiceBrowser::new(registry, "_http._tcp", "local.");
        let events = browser.search();
        assert_eq!(events.len(), 1);
        match &events[0] {
            ServiceBrowserEvent::Found(s) => assert_eq!(s.name, "A"),
            _ => panic!("expected Found"),
        }
    }

    #[test]
    fn refresh_reports_found_and_lost() {
        let registry = ServiceRegistry::new();
        registry.publish(NetService::new("A", "_http._tcp", "local.", 80));
        let mut browser = ServiceBrowser::new(registry.clone(), "_http._tcp", "local.");
        assert_eq!(browser.search().len(), 1);
        registry.publish(NetService::new("B", "_http._tcp", "local.", 8080));
        registry.remove("A", "_http._tcp", "local.");
        let events = browser.refresh();
        assert_eq!(events.len(), 2);
        assert!(events
            .iter()
            .any(|e| matches!(e, ServiceBrowserEvent::Found(s) if s.name == "B")));
        assert!(events
            .iter()
            .any(|e| matches!(e, ServiceBrowserEvent::Lost(s) if s.name == "A")));
        assert!(browser.refresh().is_empty());
    }
}
