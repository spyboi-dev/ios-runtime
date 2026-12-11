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

/// Dynamic-store key for en0's IPv4 state (addresses, router,
/// subnet mask), present while the guest is joined to Wi-Fi.
pub const EN0_IPV4_KEY: &str = "State:/Network/Interface/en0/IPv4";

/// Dynamic-store key for the global IPv4 state: the primary
/// interface and primary service.
pub const GLOBAL_IPV4_KEY: &str = "State:/Network/Global/IPv4";

/// Dynamic-store key for en0's AirPort state: power, joined
/// SSID, and signal. Present in both access states so a
/// watcher sees the join and the leave as value changes.
pub const EN0_AIRPORT_KEY: &str = "State:/Network/Interface/en0/AirPort";

/// The Wi-Fi network the guest is joined to at boot. The
/// runtime presents one joined network at full signal; the
/// SSID is the runtime's to name because no real radio backs
/// this interface.
pub const JOINED_SSID: &str = "Spyboy Wi-Fi";

/// Signal strength of the joined network, in dBm. -30 is a
/// full-signal reading, so the guest shows full bars instead
/// of searching.
pub const JOINED_RSSI_DBM: i32 = -30;

/// The guest-visible DHCP lease on en0 while joined: a
/// private address, its router, and the subnet mask.
pub const EN0_IPV4_ADDRESS: &str = "192.168.1.2";
pub const EN0_IPV4_ROUTER: &str = "192.168.1.1";
pub const EN0_IPV4_SUBNET_MASK: &str = "255.255.255.0";

/// `SCNetworkReachabilityFlags` bits this layer reports.
/// Values match SystemConfiguration's public constants.
pub mod reachability_flags {
    pub const TRANSIENT_CONNECTION: u32 = 1 << 0;
    pub const REACHABLE: u32 = 1 << 1;
    pub const CONNECTION_REQUIRED: u32 = 1 << 2;
    pub const CONNECTION_ON_TRAFFIC: u32 = 1 << 3;
    pub const INTERVENTION_REQUIRED: u32 = 1 << 4;
    pub const CONNECTION_ON_DEMAND: u32 = 1 << 5;
    pub const IS_LOCAL_ADDRESS: u32 = 1 << 6;
    pub const IS_DIRECT: u32 = 1 << 7;
    pub const IS_WWAN: u32 = 1 << 8;
}

/// What a reachability query asks about: a host name or an
/// address literal, as in `SCNetworkReachabilityCreateWithName`
/// and `SCNetworkReachabilityCreateWithAddress`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReachabilityTarget {
    Name(String),
    Address(String),
}

/// Whether a name or address stays inside this machine:
/// `localhost`, the 127.0.0.0/8 block, and `::1`. Loopback
/// traffic never needs network access.
pub fn is_loopback_target(target: &str) -> bool {
    let target = target.trim().trim_matches(['[', ']']);
    if target.eq_ignore_ascii_case("localhost") || target == "::1" {
        return true;
    }
    match target.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(std::net::IpAddr::V6(v6)) => v6.is_loopback(),
        Err(_) => false,
    }
}

/// The joined Wi-Fi state configd serves for en0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiState {
    /// Radio power: on while guest network access is on.
    pub power_on: bool,
    /// The joined SSID; `None` while access is off.
    pub ssid: Option<String>,
    /// Signal strength in dBm; `None` while not joined.
    pub rssi_dbm: Option<i32>,
}

/// One guest network attempt the access gate refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockedAttempt {
    /// A name lookup past loopback (`getaddrinfo` shape).
    Lookup(String),
    /// A connection past loopback.
    Connect(String),
}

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
    AddressAdded {
        interface: String,
        address: String,
    },
    AddressRemoved {
        interface: String,
        address: String,
    },
    /// Guest network access was toggled; the AirPort power and
    /// link events and the store notifications follow from it.
    NetworkAccessChanged(bool),
    /// The AirPort radio power flipped.
    WifiPowerChanged(bool),
    /// The AirPort link joined (`Some(ssid)`) or left (`None`).
    WifiLinkChanged(Option<String>),
}

/// The configuration store: interfaces plus the change log.
#[derive(Debug)]
pub struct Configd {
    interfaces: Vec<NetworkInterface>,
    changes: Vec<ConfigChange>,
    /// Published InterfaceNamer state; `None` until naming
    /// settles. An absent key is what makes
    /// `SCNetworkInterfaceCopyAll` block.
    namer: Option<InterfaceNamerState>,
    /// Guest network access: on at boot, so the guest starts
    /// joined to Wi-Fi. Toggling it drives the AirPort power
    /// and link events, the store keys, reachability, and the
    /// lookup/connect gate together.
    network_access: bool,
    /// Guest lookups and connections past loopback that the
    /// access gate refused while access was off, in order.
    /// Boot records none: publishing state is not an attempt.
    /// Daemon attempts are not excluded yet — this layer has
    /// no app/daemon process class to tell them apart, so
    /// every guest attempt counts until multiproc wiring
    /// supplies the class.
    blocked_attempts: Vec<BlockedAttempt>,
}

impl Default for Configd {
    fn default() -> Self {
        Self {
            interfaces: Vec::new(),
            changes: Vec::new(),
            namer: None,
            // Access starts on: a guest that boots before any
            // toggle sees the joined Wi-Fi state, not a search.
            network_access: true,
            blocked_attempts: Vec::new(),
        }
    }
}

impl Configd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Boot state: the interfaces this runtime provides are
    /// named and up, and InterfaceNamer has published
    /// `*COMPLETE*`. Loopback carries its real addresses; en0
    /// is joined to Wi-Fi with its DHCP lease, so the guest
    /// sees a connected network at full signal. Boot makes no
    /// lookup or connection attempt, so the blocked-attempt
    /// count starts at zero.
    pub fn boot() -> Self {
        let mut config = Self::new();
        config.add_interface(NetworkInterface::new("lo0", InterfaceKind::Loopback));
        config.set_up("lo0", true);
        config.add_address("lo0", "127.0.0.1");
        config.add_address("lo0", "::1");
        config.add_interface(NetworkInterface::new("en0", InterfaceKind::Wifi));
        config.set_up("en0", true);
        config.add_address("en0", EN0_IPV4_ADDRESS);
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

    /// Whether guest network access is on.
    pub fn network_access(&self) -> bool {
        self.network_access
    }

    /// The AirPort state the guest reads for en0: powered and
    /// joined at full signal while access is on, powered off
    /// and unjoined while it is off.
    pub fn wifi_state(&self) -> WifiState {
        if self.network_access {
            WifiState {
                power_on: true,
                ssid: Some(JOINED_SSID.to_string()),
                rssi_dbm: Some(JOINED_RSSI_DBM),
            }
        } else {
            WifiState {
                power_on: false,
                ssid: None,
                rssi_dbm: None,
            }
        }
    }

    /// The value served for [`EN0_IPV4_KEY`] while joined:
    /// `key=value` lines for the lease. `None` while access
    /// is off — an unjoined interface has no IPv4 state.
    pub fn en0_ipv4_value(&self) -> Option<String> {
        if !self.network_access {
            return None;
        }
        Some(format!(
            "Addresses={EN0_IPV4_ADDRESS}\nRouter={EN0_IPV4_ROUTER}\nSubnetMasks={EN0_IPV4_SUBNET_MASK}"
        ))
    }

    /// The value served for [`GLOBAL_IPV4_KEY`]: the primary
    /// interface is en0 while joined and falls back to lo0
    /// while access is off.
    pub fn global_ipv4_value(&self) -> String {
        let primary = if self.network_access { "en0" } else { "lo0" };
        format!("PrimaryInterface={primary}\nPrimaryService={primary}")
    }

    /// The value served for [`EN0_AIRPORT_KEY`]: power, and
    /// while joined the SSID and signal strength.
    pub fn en0_airport_value(&self) -> String {
        let wifi = self.wifi_state();
        let mut value = format!("Power={}", if wifi.power_on { "On" } else { "Off" });
        if let (Some(ssid), Some(rssi)) = (wifi.ssid, wifi.rssi_dbm) {
            value.push_str(&format!("\nSSID_STR={ssid}\nRSSI={rssi}"));
        }
        value
    }

    /// Publish the full network state into a dynamic store:
    /// the InterfaceNamer key, en0's IPv4 and AirPort keys,
    /// and the global IPv4 key. While access is off the IPv4
    /// key is removed, so watchers drain the leave as a
    /// change on every key that moved.
    pub fn publish_network_state(&self, store: &mut crate::round2::DynamicStore) {
        self.publish_interface_namer(store);
        match self.en0_ipv4_value() {
            Some(value) => store.set(EN0_IPV4_KEY, &value),
            None => {
                store.remove(EN0_IPV4_KEY);
            }
        }
        store.set(GLOBAL_IPV4_KEY, &self.global_ipv4_value());
        store.set(EN0_AIRPORT_KEY, &self.en0_airport_value());
    }

    /// Toggle guest network access. The change reaches the
    /// running guest at once: the AirPort power and link
    /// events land in the change log, en0 takes or drops its
    /// lease and link state, and the store keys are
    /// republished so watchers drain the change. Returns
    /// false when access is already in that state.
    pub fn set_network_access(
        &mut self,
        on: bool,
        store: &mut crate::round2::DynamicStore,
    ) -> bool {
        if self.network_access == on {
            return false;
        }
        self.network_access = on;
        self.changes.push(ConfigChange::NetworkAccessChanged(on));
        self.changes.push(ConfigChange::WifiPowerChanged(on));
        if on {
            self.set_up("en0", true);
            self.add_address("en0", EN0_IPV4_ADDRESS);
            self.changes
                .push(ConfigChange::WifiLinkChanged(Some(JOINED_SSID.to_string())));
        } else {
            self.changes.push(ConfigChange::WifiLinkChanged(None));
            self.remove_address("en0", EN0_IPV4_ADDRESS);
            self.set_up("en0", false);
        }
        self.publish_network_state(store);
        true
    }

    /// `SCNetworkReachabilityGetFlags` for one target. A
    /// loopback target is always reachable and local. Past
    /// loopback, the internet is reachable through Wi-Fi
    /// while access is on — reachable, no connection
    /// required, not WWAN — and unreachable while it is off.
    pub fn reachability_flags(&self, target: &ReachabilityTarget) -> u32 {
        use reachability_flags as flags;
        let host = match target {
            ReachabilityTarget::Name(name) => name.as_str(),
            ReachabilityTarget::Address(address) => address.as_str(),
        };
        if is_loopback_target(host) {
            return flags::REACHABLE | flags::IS_LOCAL_ADDRESS | flags::IS_DIRECT;
        }
        if self.network_access {
            flags::REACHABLE
        } else {
            0
        }
    }

    /// `SCNetworkCheckReachabilityByName`: whether the name
    /// is reachable under the current access state.
    pub fn check_reachability_by_name(&self, name: &str) -> bool {
        self.reachability_flags(&ReachabilityTarget::Name(name.to_string()))
            & reachability_flags::REACHABLE
            != 0
    }

    /// `SCNetworkCheckReachabilityByAddress`: whether the
    /// address is reachable under the current access state.
    pub fn check_reachability_by_address(&self, address: &str) -> bool {
        self.reachability_flags(&ReachabilityTarget::Address(address.to_string()))
            & reachability_flags::REACHABLE
            != 0
    }

    /// The access gate for a guest name lookup. Loopback
    /// names always pass. Past loopback, the lookup passes
    /// while access is on; while it is off the lookup fails
    /// and the attempt is counted.
    pub fn gate_lookup(&mut self, name: &str) -> Result<(), BlockedAttempt> {
        if is_loopback_target(name) || self.network_access {
            return Ok(());
        }
        let attempt = BlockedAttempt::Lookup(name.to_string());
        self.blocked_attempts.push(attempt.clone());
        Err(attempt)
    }

    /// The access gate for a guest connection, same rule as
    /// [`Configd::gate_lookup`].
    pub fn gate_connect(&mut self, target: &str) -> Result<(), BlockedAttempt> {
        if is_loopback_target(target) || self.network_access {
            return Ok(());
        }
        let attempt = BlockedAttempt::Connect(target.to_string());
        self.blocked_attempts.push(attempt.clone());
        Err(attempt)
    }

    /// Guest attempts the gate has refused, in order. Every
    /// guest attempt counts for now: this layer cannot yet
    /// tell an app process from a daemon process, so the
    /// daemon exclusion waits on multiproc wiring rather
    /// than being faked here.
    pub fn blocked_attempts(&self) -> &[BlockedAttempt] {
        &self.blocked_attempts
    }

    /// How many guest attempts the gate has refused.
    pub fn blocked_attempt_count(&self) -> usize {
        self.blocked_attempts.len()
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
    fn boot_serves_joined_wifi_state_through_store_keys() {
        let config = Configd::boot();
        assert!(config.network_access());
        let wifi = config.wifi_state();
        assert!(wifi.power_on);
        assert_eq!(wifi.ssid.as_deref(), Some(JOINED_SSID));
        assert_eq!(wifi.rssi_dbm, Some(JOINED_RSSI_DBM));
        assert_eq!(config.primary_interface().unwrap().name, "en0");
        assert!(config
            .interface("en0")
            .unwrap()
            .has_address(EN0_IPV4_ADDRESS));

        let mut dynamic = crate::round2::DynamicStore::new();
        config.publish_network_state(&mut dynamic);
        let ipv4 = dynamic.get(EN0_IPV4_KEY).unwrap();
        assert!(ipv4.contains(&format!("Addresses={EN0_IPV4_ADDRESS}")));
        assert!(ipv4.contains(&format!("Router={EN0_IPV4_ROUTER}")));
        assert!(dynamic
            .get(GLOBAL_IPV4_KEY)
            .unwrap()
            .contains("PrimaryInterface=en0"));
        let airport = dynamic.get(EN0_AIRPORT_KEY).unwrap();
        assert!(airport.contains("Power=On"));
        assert!(airport.contains(&format!("SSID_STR={JOINED_SSID}")));
        assert!(airport.contains(&format!("RSSI={JOINED_RSSI_DBM}")));
    }

    #[test]
    fn toggle_notifies_watchers_and_flips_state() {
        let mut config = Configd::boot();
        let mut dynamic = crate::round2::DynamicStore::new();
        config.publish_network_state(&mut dynamic);
        let watcher = dynamic.watch("State:/Network/*");
        assert!(dynamic.drain_changes(watcher).is_empty());

        assert!(config.set_network_access(false, &mut dynamic));
        assert!(!config.set_network_access(false, &mut dynamic));
        let notified = dynamic.drain_changes(watcher);
        assert!(notified.iter().any(|k| k == EN0_IPV4_KEY));
        assert!(notified.iter().any(|k| k == GLOBAL_IPV4_KEY));
        assert!(notified.iter().any(|k| k == EN0_AIRPORT_KEY));
        assert_eq!(dynamic.get(EN0_IPV4_KEY), None);
        assert!(dynamic
            .get(GLOBAL_IPV4_KEY)
            .unwrap()
            .contains("PrimaryInterface=lo0"));
        assert!(dynamic.get(EN0_AIRPORT_KEY).unwrap().contains("Power=Off"));
        assert!(!config.interface("en0").unwrap().up);
        assert!(!config
            .interface("en0")
            .unwrap()
            .has_address(EN0_IPV4_ADDRESS));
        assert_eq!(config.primary_interface().unwrap().name, "lo0");
        assert!(config
            .change_log()
            .contains(&ConfigChange::NetworkAccessChanged(false)));
        assert!(config
            .change_log()
            .contains(&ConfigChange::WifiPowerChanged(false)));
        assert!(config
            .change_log()
            .contains(&ConfigChange::WifiLinkChanged(None)));

        assert!(config.set_network_access(true, &mut dynamic));
        let notified = dynamic.drain_changes(watcher);
        assert!(notified.iter().any(|k| k == EN0_IPV4_KEY));
        assert!(dynamic.get(EN0_IPV4_KEY).is_some());
        assert!(config.interface("en0").unwrap().up);
        assert!(config
            .interface("en0")
            .unwrap()
            .has_address(EN0_IPV4_ADDRESS));
        assert!(config
            .change_log()
            .contains(&ConfigChange::WifiLinkChanged(Some(
                JOINED_SSID.to_string()
            ))));
    }

    #[test]
    fn reachability_flags_flip_with_access_state() {
        use reachability_flags as flags;
        let mut config = Configd::boot();
        let mut dynamic = crate::round2::DynamicStore::new();
        let internet = ReachabilityTarget::Name("example.com".to_string());
        let on_flags = config.reachability_flags(&internet);
        assert!(on_flags & flags::REACHABLE != 0);
        assert!(on_flags & flags::IS_WWAN == 0);
        assert!(on_flags & flags::CONNECTION_REQUIRED == 0);
        assert!(config.check_reachability_by_name("example.com"));
        assert!(config.check_reachability_by_address("93.184.216.34"));

        config.set_network_access(false, &mut dynamic);
        assert_eq!(config.reachability_flags(&internet), 0);
        assert!(!config.check_reachability_by_name("example.com"));
        assert!(!config.check_reachability_by_address("93.184.216.34"));

        // Loopback stays reachable in both states.
        for target in [
            ReachabilityTarget::Name("localhost".to_string()),
            ReachabilityTarget::Address("127.0.0.1".to_string()),
            ReachabilityTarget::Address("::1".to_string()),
        ] {
            let loopback_flags = config.reachability_flags(&target);
            assert!(loopback_flags & flags::REACHABLE != 0);
            assert!(loopback_flags & flags::IS_LOCAL_ADDRESS != 0);
            assert!(loopback_flags & flags::IS_DIRECT != 0);
        }
    }

    #[test]
    fn off_state_gate_fails_and_counts_past_loopback_only() {
        let mut config = Configd::boot();
        let mut dynamic = crate::round2::DynamicStore::new();
        // Idle boot counts nothing, and on-state attempts pass.
        assert_eq!(config.blocked_attempt_count(), 0);
        assert!(config.gate_lookup("example.com").is_ok());
        assert!(config.gate_connect("93.184.216.34").is_ok());
        assert_eq!(config.blocked_attempt_count(), 0);

        config.set_network_access(false, &mut dynamic);
        assert_eq!(
            config.gate_lookup("example.com"),
            Err(BlockedAttempt::Lookup("example.com".to_string()))
        );
        assert_eq!(
            config.gate_connect("93.184.216.34"),
            Err(BlockedAttempt::Connect("93.184.216.34".to_string()))
        );
        assert_eq!(config.blocked_attempt_count(), 2);
        // Loopback still works while off and is not counted.
        assert!(config.gate_lookup("localhost").is_ok());
        assert!(config.gate_connect("127.0.0.1").is_ok());
        assert!(config.gate_connect("::1").is_ok());
        assert_eq!(config.blocked_attempt_count(), 2);

        config.set_network_access(true, &mut dynamic);
        assert!(config.gate_lookup("example.com").is_ok());
        assert_eq!(config.blocked_attempt_count(), 2);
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
