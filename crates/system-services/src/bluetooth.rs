//! CoreBluetooth: central manager and mock peripherals.
//!
//! Milestone 35. The central manager is a state machine:
//! scanning, connecting, and service discovery all need the
//! `PoweredOn` state, and connecting needs a discovered
//! peripheral. There is no real radio here: scanning returns a
//! fixed set of mock peripherals, and characteristic reads return
//! canned bytes. The state machine and the errors are the part
//! being modeled, so guest code that drives it the wrong way
//! gets the same failure it would on device.

use crate::ServiceError;
use std::collections::HashSet;

/// Bluetooth radio state, as `CBManagerState` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CentralManagerState {
    Unknown,
    Resetting,
    Unsupported,
    Unauthorized,
    PoweredOff,
    PoweredOn,
}

/// A discovered peripheral. `services` are the UUIDs it
/// advertises; `rssi` is the received signal strength.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peripheral {
    pub id: String,
    pub name: String,
    pub rssi: i16,
    pub services: Vec<String>,
}

/// `CBCentralManager` over mock peripherals. `power_on` moves the
/// manager to `PoweredOn`; scanning then discovers the canned
/// peripherals, and `connect`/`discover_services` work on them.
pub struct CentralManager {
    state: CentralManagerState,
    scanning: bool,
    discovered: Vec<Peripheral>,
    connected: HashSet<String>,
    /// A host-supplied peripheral set, used by the next scan
    /// instead of the canned set.
    host_peripherals: Option<Vec<Peripheral>>,
}

fn mock_peripherals() -> Vec<Peripheral> {
    vec![
        Peripheral {
            id: "periph-1".to_string(),
            name: "Heart Rate Monitor".to_string(),
            rssi: -42,
            services: vec!["180D".to_string(), "180F".to_string()],
        },
        Peripheral {
            id: "periph-2".to_string(),
            name: "AirPods".to_string(),
            rssi: -60,
            services: vec!["180A".to_string()],
        },
    ]
}

impl CentralManager {
    pub fn new() -> Self {
        Self {
            state: CentralManagerState::Unknown,
            scanning: false,
            discovered: Vec::new(),
            connected: HashSet::new(),
            host_peripherals: None,
        }
    }

    pub fn state(&self) -> CentralManagerState {
        self.state
    }

    /// Power the radio on. Scanning, connecting, and discovery
    /// need this state.
    pub fn power_on(&mut self) {
        self.state = CentralManagerState::PoweredOn;
    }

    pub fn power_off(&mut self) {
        self.state = CentralManagerState::PoweredOff;
        self.scanning = false;
        self.connected.clear();
    }

    fn require_powered_on(&self) -> Result<(), ServiceError> {
        if self.state != CentralManagerState::PoweredOn {
            return Err(ServiceError::NotAuthorized(format!(
                "bluetooth is not powered on (state {:?})",
                self.state
            )));
        }
        Ok(())
    }

    /// Replace the canned peripheral set with one the host
    /// supplies. The next scan discovers these instead.
    pub fn set_mock_peripherals(&mut self, peripherals: Vec<Peripheral>) {
        self.host_peripherals = Some(peripherals);
    }

    /// Start scanning. Discovers the mock peripherals at once;
    /// real radios deliver them over time. A host-supplied set
    /// from `set_mock_peripherals` is kept; otherwise the canned
    /// set is used.
    pub fn scan_for_peripherals(&mut self) -> Result<(), ServiceError> {
        self.require_powered_on()?;
        self.scanning = true;
        self.discovered = match &self.host_peripherals {
            Some(peripherals) => peripherals.clone(),
            None => mock_peripherals(),
        };
        Ok(())
    }

    pub fn stop_scan(&mut self) {
        self.scanning = false;
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning
    }

    pub fn discovered_peripherals(&self) -> &[Peripheral] {
        &self.discovered
    }

    /// Connect to a discovered peripheral.
    pub fn connect(&mut self, id: &str) -> Result<(), ServiceError> {
        self.require_powered_on()?;
        if !self.discovered.iter().any(|p| p.id == id) {
            return Err(ServiceError::NotFound(format!(
                "peripheral {id} was not discovered"
            )));
        }
        self.connected.insert(id.to_string());
        Ok(())
    }

    pub fn disconnect(&mut self, id: &str) -> Result<(), ServiceError> {
        if !self.connected.remove(id) {
            return Err(ServiceError::NotFound(format!(
                "peripheral {id} is not connected"
            )));
        }
        Ok(())
    }

    pub fn is_connected(&self, id: &str) -> bool {
        self.connected.contains(id)
    }

    /// Services of a connected peripheral.
    pub fn discover_services(&self, id: &str) -> Result<Vec<String>, ServiceError> {
        if !self.connected.contains(id) {
            return Err(ServiceError::NotFound(format!(
                "peripheral {id} is not connected"
            )));
        }
        Ok(self
            .discovered
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.services.clone())
            .unwrap_or_default())
    }

    /// Read a characteristic. The battery service (`180F`,
    /// characteristic `2A19`) returns the level 100; the heart
    /// rate service (`180D`, `2A37`) returns 72 bpm. Anything
    /// else is not found.
    pub fn read_characteristic(
        &self,
        id: &str,
        service: &str,
        characteristic: &str,
    ) -> Result<Vec<u8>, ServiceError> {
        if !self.connected.contains(id) {
            return Err(ServiceError::NotFound(format!(
                "peripheral {id} is not connected"
            )));
        }
        match (service, characteristic) {
            ("180F", "2A19") => Ok(vec![100]),
            ("180D", "2A37") => Ok(vec![72]),
            _ => Err(ServiceError::NotFound(format!(
                "characteristic {characteristic} on service {service}"
            ))),
        }
    }
}

impl Default for CentralManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_needs_power() {
        let mut manager = CentralManager::new();
        assert_eq!(manager.state(), CentralManagerState::Unknown);
        assert!(matches!(
            manager.scan_for_peripherals(),
            Err(ServiceError::NotAuthorized(_))
        ));
        manager.power_on();
        assert_eq!(manager.state(), CentralManagerState::PoweredOn);
        manager.scan_for_peripherals().unwrap();
        assert!(manager.is_scanning());
        assert_eq!(manager.discovered_peripherals().len(), 2);
        assert_eq!(
            manager.discovered_peripherals()[0].name,
            "Heart Rate Monitor"
        );
    }

    #[test]
    fn connect_discover_and_read() {
        let mut manager = CentralManager::new();
        manager.power_on();
        manager.scan_for_peripherals().unwrap();
        assert!(matches!(
            manager.connect("periph-9"),
            Err(ServiceError::NotFound(_))
        ));
        manager.connect("periph-1").unwrap();
        assert!(manager.is_connected("periph-1"));
        assert_eq!(
            manager.discover_services("periph-1").unwrap(),
            vec!["180D".to_string(), "180F".to_string()]
        );
        assert_eq!(
            manager
                .read_characteristic("periph-1", "180F", "2A19")
                .unwrap(),
            vec![100]
        );
        assert_eq!(
            manager
                .read_characteristic("periph-1", "180D", "2A37")
                .unwrap(),
            vec![72]
        );
        assert!(matches!(
            manager.read_characteristic("periph-1", "180D", "2A38"),
            Err(ServiceError::NotFound(_))
        ));
        manager.disconnect("periph-1").unwrap();
        assert!(!manager.is_connected("periph-1"));
        assert!(matches!(
            manager.discover_services("periph-1"),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn power_off_clears_connections() {
        let mut manager = CentralManager::new();
        manager.power_on();
        manager.scan_for_peripherals().unwrap();
        manager.connect("periph-2").unwrap();
        manager.power_off();
        assert_eq!(manager.state(), CentralManagerState::PoweredOff);
        assert!(!manager.is_scanning());
        assert!(!manager.is_connected("periph-2"));
    }
}
