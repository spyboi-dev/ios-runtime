//! configd, the Darwin network configuration daemon, mock.
//!
//! Real configd watches the kernel for interface changes and
//! publishes them through the dynamic store. This keeps the same
//! shape — an interface list with up/down state and addresses,
//! a primary interface, and a change log — but it reads no real
//! network state: the caller adds interfaces and flips them, and
//! every change is recorded in order.

/// The kind of a network interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceKind {
    Wifi,
    Cellular,
    Wired,
    Loopback,
    Other,
}

/// One network interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterface {
    pub name: String,
    pub kind: InterfaceKind,
    pub up: bool,
    pub addresses: Vec<String>,
    pub expensive: bool,
}

impl NetworkInterface {
    pub fn new(name: &str, kind: InterfaceKind) -> Self {
        Self {
            name: name.to_string(),
            kind,
            up: false,
            addresses: Vec::new(),
            expensive: matches!(kind, InterfaceKind::Cellular),
        }
    }

    pub fn has_address(&self, address: &str) -> bool {
        self.addresses.iter().any(|a| a == address)
    }
}

/// One recorded configuration change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigChange {
    InterfaceAdded(String),
    InterfaceUp(String),
    InterfaceDown(String),
    AddressAdded { interface: String, address: String },
    AddressRemoved { interface: String, address: String },
}

/// The configuration store: interfaces plus the change log.
#[derive(Debug, Default)]
pub struct Configd {
    interfaces: Vec<NetworkInterface>,
    changes: Vec<ConfigChange>,
}

impl Configd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an interface. Returns false when the name exists.
    pub fn add_interface(&mut self, interface: NetworkInterface) -> bool {
        if self.interfaces.iter().any(|i| i.name == interface.name) {
            return false;
        }
        let name = interface.name.clone();
        self.interfaces.push(interface);
        self.changes.push(ConfigChange::InterfaceAdded(name));
        true
    }

    /// Bring an interface up or down. Returns false when unknown,
    /// or when it is already in that state (no change is logged).
    pub fn set_up(&mut self, name: &str, up: bool) -> bool {
        let Some(interface) = self.interfaces.iter_mut().find(|i| i.name == name) else {
            return false;
        };
        if interface.up == up {
            return false;
        }
        interface.up = up;
        self.changes.push(if up {
            ConfigChange::InterfaceUp(name.to_string())
        } else {
            ConfigChange::InterfaceDown(name.to_string())
        });
        true
    }

    /// Attach an address to an interface. Returns false when the
    /// interface is unknown or already has the address.
    pub fn add_address(&mut self, name: &str, address: &str) -> bool {
        let Some(interface) = self.interfaces.iter_mut().find(|i| i.name == name) else {
            return false;
        };
        if interface.has_address(address) {
            return false;
        }
        interface.addresses.push(address.to_string());
        self.changes.push(ConfigChange::AddressAdded {
            interface: name.to_string(),
            address: address.to_string(),
        });
        true
    }

    /// Detach an address. Returns false when unknown or absent.
    pub fn remove_address(&mut self, name: &str, address: &str) -> bool {
        let Some(interface) = self.interfaces.iter_mut().find(|i| i.name == name) else {
            return false;
        };
        let before = interface.addresses.len();
        interface.addresses.retain(|a| a != address);
        if interface.addresses.len() == before {
            return false;
        }
        self.changes.push(ConfigChange::AddressRemoved {
            interface: name.to_string(),
            address: address.to_string(),
        });
        true
    }

    pub fn interface(&self, name: &str) -> Option<&NetworkInterface> {
        self.interfaces.iter().find(|i| i.name == name)
    }

    pub fn interfaces(&self) -> &[NetworkInterface] {
        &self.interfaces
    }

    pub fn up_interfaces(&self) -> Vec<&NetworkInterface> {
        self.interfaces.iter().filter(|i| i.up).collect()
    }

    /// The primary interface: the first up interface that is not
    /// loopback, else the loopback interface when it is up, else
    /// none.
    pub fn primary_interface(&self) -> Option<&NetworkInterface> {
        self.interfaces
            .iter()
            .find(|i| i.up && i.kind != InterfaceKind::Loopback)
            .or_else(|| {
                self.interfaces
                    .iter()
                    .find(|i| i.up && i.kind == InterfaceKind::Loopback)
            })
    }

    /// The change log, in order.
    pub fn change_log(&self) -> &[ConfigChange] {
        &self.changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Configd {
        let mut config = Configd::new();
        assert!(config.add_interface(NetworkInterface::new("lo0", InterfaceKind::Loopback)));
        assert!(config.add_interface(NetworkInterface::new("en0", InterfaceKind::Wifi)));
        assert!(config.add_interface(NetworkInterface::new(
            "pdp_ip0",
            InterfaceKind::Cellular
        )));
        assert!(!config.add_interface(NetworkInterface::new("en0", InterfaceKind::Wifi)));
        config
    }

    #[test]
    fn primary_is_first_up_non_loopback() {
        let mut config = store();
        assert!(config.primary_interface().is_none());
        assert!(config.set_up("lo0", true));
        assert_eq!(config.primary_interface().unwrap().name, "lo0");
        assert!(config.set_up("en0", true));
        assert_eq!(config.primary_interface().unwrap().name, "en0");
        assert!(config.set_up("en0", false));
        assert_eq!(config.primary_interface().unwrap().name, "lo0");
        assert!(!config.set_up("en0", false));
        assert!(!config.set_up("nope", true));
    }

    #[test]
    fn addresses_and_change_log() {
        let mut config = store();
        assert!(config.add_address("en0", "192.168.1.2"));
        assert!(!config.add_address("en0", "192.168.1.2"));
        assert!(!config.add_address("nope", "10.0.0.1"));
        assert!(config.interface("en0").unwrap().has_address("192.168.1.2"));
        assert!(config.interface("pdp_ip0").unwrap().expensive);
        assert!(!config.interface("en0").unwrap().expensive);
        assert!(config.remove_address("en0", "192.168.1.2"));
        assert!(!config.remove_address("en0", "192.168.1.2"));
        assert_eq!(
            config.change_log(),
            &[
                ConfigChange::InterfaceAdded("lo0".to_string()),
                ConfigChange::InterfaceAdded("en0".to_string()),
                ConfigChange::InterfaceAdded("pdp_ip0".to_string()),
                ConfigChange::AddressAdded {
                    interface: "en0".to_string(),
                    address: "192.168.1.2".to_string(),
                },
                ConfigChange::AddressRemoved {
                    interface: "en0".to_string(),
                    address: "192.168.1.2".to_string(),
                },
            ]
        );
    }
}
