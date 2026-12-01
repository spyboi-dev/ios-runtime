//! NetworkExtension: `NEVPNManager`, `NEDNSProxyManager`,
//! `NEAppProxyProvider`.
//!
//! Milestone 45. These are state machines over mock network
//! extensions: a VPN manager connects and disconnects on
//! demand, a DNS proxy manager starts and stops with its
//! settings, and an app proxy provider records the flows it
//! handles. No packets move and no tunnel is opened: the
//! connection state, the status log, and the errors are the
//! part being modeled, so guest code that drives them the wrong
//! way gets the same failure it would on device.

use crate::NetworkError;

/// VPN tunnel status, as `NEVPNStatus` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NEVPNStatus {
    Invalid,
    Disconnected,
    Connecting,
    Connected,
    Reasserting,
    Disconnecting,
}

/// A VPN protocol configuration: the server, the username, and
/// whether the tunnel uses TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NEVPNProtocol {
    pub server_address: String,
    pub username: String,
    pub use_tls: bool,
}

impl NEVPNProtocol {
    pub fn new(server_address: &str, username: &str) -> Self {
        Self {
            server_address: server_address.to_string(),
            username: username.to_string(),
            use_tls: true,
        }
    }
}

/// `NEVPNManager`. `load_from_preferences` reads the stored
/// configuration (here: it starts disconnected with no
/// protocol); `connect` needs a protocol and `enabled`, and
/// moves Disconnected to Connected through Connecting.
/// `disconnect` returns to Disconnected. Every status change is
/// recorded in `status_log`, and `connect_count` counts the
/// connections.
pub struct NEVPNManager {
    protocol: Option<NEVPNProtocol>,
    enabled: bool,
    on_demand: bool,
    status: NEVPNStatus,
    status_log: Vec<NEVPNStatus>,
    connect_count: usize,
}

impl NEVPNManager {
    pub fn new() -> Self {
        Self {
            protocol: None,
            enabled: false,
            on_demand: false,
            status: NEVPNStatus::Invalid,
            status_log: Vec::new(),
            connect_count: 0,
        }
    }

    /// Load the stored configuration. There is none yet, so the
    /// manager starts disconnected with no protocol.
    pub fn load_from_preferences(&mut self) {
        self.status = NEVPNStatus::Disconnected;
        self.status_log.push(NEVPNStatus::Disconnected);
    }

    pub fn save_to_preferences(&self) -> Result<(), NetworkError> {
        if self.protocol.is_none() {
            return Err(NetworkError::InvalidUrl(
                "cannot save a VPN configuration with no protocol".to_string(),
            ));
        }
        Ok(())
    }

    pub fn set_protocol(&mut self, protocol: NEVPNProtocol) {
        self.protocol = Some(protocol);
    }

    pub fn protocol(&self) -> Option<&NEVPNProtocol> {
        self.protocol.as_ref()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_on_demand(&mut self, on_demand: bool) {
        self.on_demand = on_demand;
    }

    pub fn is_on_demand(&self) -> bool {
        self.on_demand
    }

    pub fn status(&self) -> NEVPNStatus {
        self.status
    }

    pub fn status_log(&self) -> &[NEVPNStatus] {
        &self.status_log
    }

    pub fn connect_count(&self) -> usize {
        self.connect_count
    }

    fn set_status(&mut self, status: NEVPNStatus) {
        self.status = status;
        self.status_log.push(status);
    }

    /// Connect the tunnel. Needs a protocol, `enabled`, and the
    /// Disconnected status.
    pub fn connect(&mut self) -> Result<(), NetworkError> {
        if self.protocol.is_none() {
            return Err(NetworkError::InvalidUrl(
                "cannot connect a VPN with no protocol".to_string(),
            ));
        }
        if !self.enabled {
            return Err(NetworkError::Transport(
                "VPN manager is not enabled".to_string(),
            ));
        }
        if self.status != NEVPNStatus::Disconnected {
            return Err(NetworkError::Transport(format!(
                "cannot connect a VPN from status {:?}",
                self.status
            )));
        }
        self.set_status(NEVPNStatus::Connecting);
        self.set_status(NEVPNStatus::Connected);
        self.connect_count += 1;
        Ok(())
    }

    /// Disconnect the tunnel. Needs the Connected status.
    pub fn disconnect(&mut self) -> Result<(), NetworkError> {
        if self.status != NEVPNStatus::Connected {
            return Err(NetworkError::Transport(format!(
                "cannot disconnect a VPN from status {:?}",
                self.status
            )));
        }
        self.set_status(NEVPNStatus::Disconnecting);
        self.set_status(NEVPNStatus::Disconnected);
        Ok(())
    }

    /// Reassert the tunnel: Connected to Reasserting and back.
    pub fn reassert(&mut self) -> Result<(), NetworkError> {
        if self.status != NEVPNStatus::Connected {
            return Err(NetworkError::Transport(format!(
                "cannot reassert a VPN from status {:?}",
                self.status
            )));
        }
        self.set_status(NEVPNStatus::Reasserting);
        self.set_status(NEVPNStatus::Connected);
        Ok(())
    }
}

impl Default for NEVPNManager {
    fn default() -> Self {
        Self::new()
    }
}

/// DNS settings for a DNS proxy: the servers to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NEDNSSettings {
    pub servers: Vec<String>,
    pub search_domains: Vec<String>,
}

impl NEDNSSettings {
    pub fn new(servers: Vec<String>) -> Self {
        Self {
            servers,
            search_domains: Vec::new(),
        }
    }
}

/// `NEDNSProxyManager`. `save_to_preferences` stores the
/// settings (they must name at least one server); `start`
/// enables the proxy, `stop` disables it.
pub struct NEDNSProxyManager {
    enabled: bool,
    provider_bundle_id: Option<String>,
    dns_settings: Option<NEDNSSettings>,
    running: bool,
}

impl NEDNSProxyManager {
    pub fn new() -> Self {
        Self {
            enabled: false,
            provider_bundle_id: None,
            dns_settings: None,
            running: false,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_provider_bundle_id(&mut self, bundle_id: &str) {
        self.provider_bundle_id = Some(bundle_id.to_string());
    }

    pub fn set_dns_settings(&mut self, settings: NEDNSSettings) {
        self.dns_settings = Some(settings);
    }

    pub fn dns_settings(&self) -> Option<&NEDNSSettings> {
        self.dns_settings.as_ref()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Save the configuration. Needs at least one DNS server.
    pub fn save_to_preferences(&self) -> Result<(), NetworkError> {
        match &self.dns_settings {
            Some(settings) if !settings.servers.is_empty() => Ok(()),
            _ => Err(NetworkError::InvalidUrl(
                "DNS proxy needs at least one server".to_string(),
            )),
        }
    }

    /// Start the proxy. Needs `enabled` and saved settings.
    pub fn start(&mut self) -> Result<(), NetworkError> {
        if !self.enabled {
            return Err(NetworkError::Transport(
                "DNS proxy manager is not enabled".to_string(),
            ));
        }
        self.save_to_preferences()?;
        self.running = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.running = false;
    }
}

impl Default for NEDNSProxyManager {
    fn default() -> Self {
        Self::new()
    }
}

/// `NEAppProxyProvider`. `start` brings the provider up;
/// `handle_new_flow` records a network flow the provider
/// handles; `stop` brings it down.
pub struct NEAppProxyProvider {
    running: bool,
    flows: Vec<String>,
}

impl NEAppProxyProvider {
    pub fn new() -> Self {
        Self {
            running: false,
            flows: Vec::new(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn start(&mut self) {
        self.running = true;
    }

    pub fn stop(&mut self) {
        self.running = false;
    }

    /// Handle a new flow. Needs a running provider; the flow id
    /// is recorded.
    pub fn handle_new_flow(&mut self, flow_id: &str) -> Result<(), NetworkError> {
        if !self.running {
            return Err(NetworkError::Transport(
                "app proxy provider is not running".to_string(),
            ));
        }
        self.flows.push(flow_id.to_string());
        Ok(())
    }

    pub fn flows(&self) -> &[String] {
        &self.flows
    }

    pub fn flow_count(&self) -> usize {
        self.flows.len()
    }
}

impl Default for NEAppProxyProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpn_connect_disconnect_reassert() {
        let mut manager = NEVPNManager::new();
        assert_eq!(manager.status(), NEVPNStatus::Invalid);
        manager.load_from_preferences();
        assert_eq!(manager.status(), NEVPNStatus::Disconnected);
        assert!(matches!(
            manager.connect(),
            Err(NetworkError::InvalidUrl(_))
        ));
        manager.set_protocol(NEVPNProtocol::new("vpn.example.com", "spyboy"));
        assert!(matches!(
            manager.connect(),
            Err(NetworkError::Transport(_))
        ));
        manager.set_enabled(true);
        manager.connect().unwrap();
        assert_eq!(manager.status(), NEVPNStatus::Connected);
        assert_eq!(manager.connect_count(), 1);
        manager.reassert().unwrap();
        assert_eq!(manager.status(), NEVPNStatus::Connected);
        manager.disconnect().unwrap();
        assert_eq!(manager.status(), NEVPNStatus::Disconnected);
        assert_eq!(
            manager.status_log(),
            &[
                NEVPNStatus::Disconnected,
                NEVPNStatus::Connecting,
                NEVPNStatus::Connected,
                NEVPNStatus::Reasserting,
                NEVPNStatus::Connected,
                NEVPNStatus::Disconnecting,
                NEVPNStatus::Disconnected,
            ]
        );
        assert!(matches!(
            manager.disconnect(),
            Err(NetworkError::Transport(_))
        ));
    }

    #[test]
    fn dns_proxy_needs_server_and_enabled() {
        let mut proxy = NEDNSProxyManager::new();
        assert!(matches!(
            proxy.save_to_preferences(),
            Err(NetworkError::InvalidUrl(_))
        ));
        proxy.set_dns_settings(NEDNSSettings::new(vec!["1.1.1.1".to_string()]));
        proxy.save_to_preferences().unwrap();
        assert!(matches!(proxy.start(), Err(NetworkError::Transport(_))));
        proxy.set_enabled(true);
        proxy.start().unwrap();
        assert!(proxy.is_running());
        proxy.stop();
        assert!(!proxy.is_running());
    }

    #[test]
    fn app_proxy_records_flows() {
        let mut provider = NEAppProxyProvider::new();
        assert!(matches!(
            provider.handle_new_flow("flow-1"),
            Err(NetworkError::Transport(_))
        ));
        provider.start();
        provider.handle_new_flow("flow-1").unwrap();
        provider.handle_new_flow("flow-2").unwrap();
        assert_eq!(provider.flow_count(), 2);
        assert_eq!(provider.flows(), &["flow-1".to_string(), "flow-2".to_string()]);
        provider.stop();
        assert!(!provider.is_running());
    }
}
