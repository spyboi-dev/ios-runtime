//! configd, the Darwin network configuration daemon, mock.
//!
//! Real configd watches the kernel for interface changes and
//! publishes them through the dynamic store. This keeps the same
//! shape — an interface list with up/down state and addresses,
//! a primary interface, and a change log — but it reads no real
//! network state: the caller adds interfaces and flips them, and
//! every change is recorded in order.

/// Dynamic-store key configd's InterfaceNamer publishes once
/// interface naming settles. `SCNetworkInterfaceCopyAll` waits
/// on this key holding a terminal value before it returns.
pub const INTERFACE_NAMER_KEY: &str = "State:/Plugin/InterfaceNamer";

/// Terminal InterfaceNamer states: each ends the
/// `SCNetworkInterfaceCopyAll` wait. `Quiet` is the pre-naming
/// settled state, `Complete` once interfaces are named, and
/// `Timeout` when naming gave up waiting for the network stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceNamerState {
    Quiet,
    Complete,
    Timeout,
}

impl InterfaceNamerState {
    pub fn as_str(&self) -> &'static str {
        match self {
            InterfaceNamerState::Quiet => "*QUIET*",
            InterfaceNamerState::Complete => "*COMPLETE*",
            InterfaceNamerState::Timeout => "*TIMEOUT*",
        }
    }

    /// Every published state ends the copy-all wait; the hang
    /// shape is the key being absent, not a non-terminal value.
    pub fn is_terminal(&self) -> bool {
        true
    }
}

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

    /// The `SCNetworkInterfaceGetInterfaceType` string for
    /// this interface's kind.
    pub fn sc_interface_type(&self) -> &'static str {
        match self.kind {
            InterfaceKind::Wifi => "IEEE80211",
            InterfaceKind::Cellular => "WWAN",
            InterfaceKind::Wired => "Ethernet",
            InterfaceKind::Loopback => "Loopback",
            InterfaceKind::Other => "Other",
        }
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
    /// Published InterfaceNamer state; `None` until naming
    /// settles. An absent key is what makes
    /// `SCNetworkInterfaceCopyAll` block.
    namer: Option<InterfaceNamerState>,
}

impl Configd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Boot state: the interfaces this runtime provides are
    /// named and up, and InterfaceNamer has published
    /// `*COMPLETE*`. Loopback carries its real addresses; en0
    /// is up with no address claimed, since the host address
    /// is not this layer's to invent.
    pub fn boot() -> Self {
        let mut config = Self::new();
        config.add_interface(NetworkInterface::new("lo0", InterfaceKind::Loopback));
        config.set_up("lo0", true);
        config.add_address("lo0", "127.0.0.1");
        config.add_address("lo0", "::1");
        config.add_interface(NetworkInterface::new("en0", InterfaceKind::Wifi));
        config.set_up("en0", true);
        config.name_interfaces();
        config
    }

    /// Mark naming settled: interfaces in the list are named,
    /// so InterfaceNamer publishes `*COMPLETE*`.
    pub fn name_interfaces(&mut self) {
        self.namer = Some(InterfaceNamerState::Complete);
    }

    pub fn interface_namer_state(&self) -> Option<InterfaceNamerState> {
        self.namer
    }

    /// The value `SCDynamicStoreCopyValue` answers for
    /// [`INTERFACE_NAMER_KEY`], when published.
    pub fn interface_namer_value(&self) -> Option<&'static str> {
        self.namer.map(|state| state.as_str())
    }

    /// Write the InterfaceNamer key into a dynamic store.
    /// Returns false when naming has not settled yet.
    pub fn publish_interface_namer(&self, store: &mut crate::round2::DynamicStore) -> bool {
        match self.interface_namer_value() {
            Some(value) => {
                store.set(INTERFACE_NAMER_KEY, value);
                true
            }
            None => false,
        }
    }

    /// `SCNetworkInterfaceCopyAll`: every interface, returned
    /// as soon as the InterfaceNamer key is terminal. Naming
    /// is synchronous in this runtime (the network stack is
    /// published at boot), so an unpublished key settles here
    /// instead of waiting out a stack timeout: the call never
    /// blocks, sleeps, or polls.
    pub fn sc_network_interface_copy_all(&mut self) -> Vec<NetworkInterface> {
        if self.namer.is_none() {
            self.name_interfaces();
        }
        self.interfaces.clone()
    }

    /// `SCNetworkInterfaceCopyAllWithPreferences`: same list;
    /// preferences do not change which interfaces exist.
    pub fn sc_network_interface_copy_all_with_preferences(
        &mut self,
    ) -> Vec<NetworkInterface> {
        self.sc_network_interface_copy_all()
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
    fn boot_publishes_complete_and_copy_all_returns_interfaces() {
        let mut config = Configd::boot();
        assert_eq!(
            config.interface_namer_state(),
            Some(InterfaceNamerState::Complete)
        );
        assert_eq!(config.interface_namer_value(), Some("*COMPLETE*"));
        let mut dynamic = crate::round2::DynamicStore::new();
        assert!(config.publish_interface_namer(&mut dynamic));
        assert_eq!(dynamic.get(INTERFACE_NAMER_KEY), Some("*COMPLETE*"));

        let all = config.sc_network_interface_copy_all();
        let names: Vec<&str> = all.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["lo0", "en0"]);
        assert!(all.iter().all(|i| i.up));
        assert_eq!(all[0].sc_interface_type(), "Loopback");
        assert_eq!(all[1].sc_interface_type(), "IEEE80211");
        assert_eq!(
            config.sc_network_interface_copy_all_with_preferences(),
            all
        );
    }

    #[test]
    fn unpublished_namer_settles_instead_of_blocking() {
        // The pre-fix shape: no InterfaceNamer key published.
        // CopyAll settles naming synchronously and returns the
        // interfaces rather than waiting for a stack timeout.
        let mut config = store();
        assert_eq!(config.interface_namer_value(), None);
        let mut dynamic = crate::round2::DynamicStore::new();
        assert!(!config.publish_interface_namer(&mut dynamic));
        assert_eq!(dynamic.get(INTERFACE_NAMER_KEY), None);

        let all = config.sc_network_interface_copy_all();
        assert_eq!(all.len(), 3);
        assert_eq!(config.interface_namer_value(), Some("*COMPLETE*"));
        assert!(config.publish_interface_namer(&mut dynamic));
        assert_eq!(dynamic.get(INTERFACE_NAMER_KEY), Some("*COMPLETE*"));
        assert!(InterfaceNamerState::Quiet.is_terminal());
        assert!(InterfaceNamerState::Timeout.is_terminal());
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
