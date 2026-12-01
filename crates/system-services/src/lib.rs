//! System services: local notifications, location, battery.
//!
//! All three are state machines over values the host supplies.
//! The clock is caller-controlled (`advance_time`) so tests are
//! deterministic: notifications fire when the clock passes their
//! `fire_time`, never on a real timer. Location comes from a fixed
//! test coordinate (Apple Park, Cupertino) until a host location
//! provider is wired in; the docs say so.

pub mod bluetooth;
pub mod bluetooth2;
pub mod bluetooth3;
pub mod beacons;
pub mod geocoder;
pub mod ndef;
pub mod nfc;
pub mod nfc2;
pub mod nfc3;
pub mod regions;
pub mod round2;
pub mod round3;
pub mod significant;
pub mod visits;

pub use beacons::{
    CBATTError, CBATTRequest, CBUUID, CLBeacon, CLBeaconMonitor, CLBeaconRegion, CLProximity,
};
pub use bluetooth::{CentralManager, CentralManagerState, Peripheral};
pub use bluetooth2::{CBCharacteristic, CBCharacteristicProperty, CBPeripheralManager, CBService};
pub use bluetooth3::CBDescriptor;
pub use nfc3::NFCNDEFReaderSession;
pub use geocoder::{CLGeocoder, CLPlacemark};
pub use ndef::{NFCNDEFMessage, NFCNDEFPayload, NFCNDEFRecord, NFCNDEFTag, NFCTypeNameFormat, NdefError};
pub use visits::{CLVisit, CLVisitMonitor};
pub use nfc::{NdefRecord, NdefRecordKind, NfcSessionState, NfcTag, NfcTagReaderSession};
pub use nfc2::{MifareFamily, NFCFeliCaTag, NFCISO7816Tag, NFCMiFareTag};
pub use regions::{distance_meters, CLCircularRegion, RegionEvent, RegionEventKind, RegionMonitor};
pub use round2::{
    BeaconScanner, BluetoothScanner, GeocodeCache, LocationTracker, NfcRunner, PeripheralSession,
    VisitTracker,
};
pub use significant::{SignificantChangeMonitor, SIGNIFICANT_DISTANCE_M};

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    NotAuthorized(String),
    NotFound(String),
    Invalid(String),
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAuthorized(m) => write!(f, "not authorized: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Invalid(m) => write!(f, "invalid: {m}"),
        }
    }
}

impl std::error::Error for ServiceError {}

// ---------------------------------------------------------------- Notifications

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationAuthorization {
    NotDetermined,
    Denied,
    Authorized,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalNotification {
    pub id: String,
    pub title: String,
    pub body: String,
    /// Seconds since 1970, on the caller-controlled clock.
    pub fire_time: f64,
}

impl LocalNotification {
    pub fn new(id: &str, title: &str, body: &str, fire_time: f64) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            fire_time,
        }
    }
}

/// `UNUserNotificationCenter`. `request_authorization` grants
/// here; a host that denies would call `deny_authorization`.
/// `advance_time` moves due notifications from pending to
/// delivered, in fire-time order.
pub struct NotificationCenter {
    authorization: NotificationAuthorization,
    pending: Vec<LocalNotification>,
    delivered: Vec<LocalNotification>,
    now: f64,
}

impl NotificationCenter {
    pub fn new() -> Self {
        Self {
            authorization: NotificationAuthorization::NotDetermined,
            pending: Vec::new(),
            delivered: Vec::new(),
            now: 0.0,
        }
    }

    pub fn authorization_status(&self) -> NotificationAuthorization {
        self.authorization
    }

    pub fn request_authorization(&mut self) -> bool {
        self.authorization = NotificationAuthorization::Authorized;
        true
    }

    pub fn deny_authorization(&mut self) {
        self.authorization = NotificationAuthorization::Denied;
    }

    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn schedule(&mut self, notification: LocalNotification) -> Result<(), ServiceError> {
        if self.authorization != NotificationAuthorization::Authorized {
            return Err(ServiceError::NotAuthorized(
                "notifications are not authorized".to_string(),
            ));
        }
        if self
            .pending
            .iter()
            .any(|n| n.id == notification.id)
            || self.delivered.iter().any(|n| n.id == notification.id)
        {
            return Err(ServiceError::Invalid(format!(
                "notification id {} already exists",
                notification.id
            )));
        }
        self.pending.push(notification);
        Ok(())
    }

    pub fn pending(&self) -> &[LocalNotification] {
        &self.pending
    }

    pub fn delivered(&self) -> &[LocalNotification] {
        &self.delivered
    }

    /// Move the clock forward and deliver every pending
    /// notification whose fire time has passed, in fire-time order.
    pub fn advance_time(&mut self, now: f64) {
        self.now = now;
        let mut due: Vec<LocalNotification> = self
            .pending
            .iter()
            .filter(|n| n.fire_time <= now)
            .cloned()
            .collect();
        due.sort_by(|a, b| a.fire_time.partial_cmp(&b.fire_time).unwrap());
        self.pending.retain(|n| n.fire_time > now);
        self.delivered.extend(due);
    }

    pub fn remove_delivered(&mut self, id: &str) -> Result<(), ServiceError> {
        let pos = self
            .delivered
            .iter()
            .position(|n| n.id == id)
            .ok_or_else(|| ServiceError::NotFound(id.to_string()))?;
        self.delivered.remove(pos);
        Ok(())
    }

    pub fn remove_pending(&mut self, id: &str) -> Result<(), ServiceError> {
        let pos = self
            .pending
            .iter()
            .position(|n| n.id == id)
            .ok_or_else(|| ServiceError::NotFound(id.to_string()))?;
        self.pending.remove(pos);
        Ok(())
    }
}

impl Default for NotificationCenter {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Location

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationAuthorization {
    NotDetermined,
    Denied,
    AuthorizedWhenInUse,
    AuthorizedAlways,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Location {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f64,
    /// Seconds since 1970.
    pub timestamp: f64,
}

/// Apple Park, Cupertino: the fixed test coordinate until a host
/// location provider is wired in.
pub const TEST_LOCATION: Location = Location {
    latitude: 37.3349,
    longitude: -122.0090,
    altitude: 0.0,
    timestamp: 0.0,
};

/// Desired location accuracy, as `CLLocationManager` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CLLocationAccuracy {
    Best,
    BestForNavigation,
    NearestTenMeters,
    HundredMeters,
    Kilometer,
    ThreeKilometers,
}

/// `CLLocationManager`. Authorization starts NotDetermined and
/// moves to AuthorizedWhenInUse on request. `request_location`
/// fills `last_location` with the fixed test coordinate.
/// Round 2: continuous updates. The host pushes locations
/// through `deliver_location` while updating is on; the
/// distance filter drops locations closer than the filter to
/// the last delivered one, the way the real manager does.
pub struct LocationManager {
    authorization: LocationAuthorization,
    last_location: Option<Location>,
    updating: bool,
    locations: Vec<Location>,
    desired_accuracy: CLLocationAccuracy,
    distance_filter: f64,
    allows_background_location_updates: bool,
}

impl LocationManager {
    pub fn new() -> Self {
        Self {
            authorization: LocationAuthorization::NotDetermined,
            last_location: None,
            updating: false,
            locations: Vec::new(),
            desired_accuracy: CLLocationAccuracy::Best,
            distance_filter: 0.0,
            allows_background_location_updates: false,
        }
    }

    pub fn authorization_status(&self) -> LocationAuthorization {
        self.authorization
    }

    pub fn request_when_in_use_authorization(&mut self) {
        self.authorization = LocationAuthorization::AuthorizedWhenInUse;
    }

    pub fn deny_authorization(&mut self) {
        self.authorization = LocationAuthorization::Denied;
    }

    pub fn request_location(&mut self, now: f64) -> Result<Location, ServiceError> {
        match self.authorization {
            LocationAuthorization::AuthorizedWhenInUse
            | LocationAuthorization::AuthorizedAlways => {
                let mut loc = TEST_LOCATION;
                loc.timestamp = now;
                self.last_location = Some(loc);
                Ok(loc)
            }
            _ => Err(ServiceError::NotAuthorized(
                "location is not authorized".to_string(),
            )),
        }
    }

    pub fn last_location(&self) -> Option<Location> {
        self.last_location
    }

    pub fn request_always_authorization(&mut self) {
        self.authorization = LocationAuthorization::AuthorizedAlways;
    }

    pub fn desired_accuracy(&self) -> CLLocationAccuracy {
        self.desired_accuracy
    }

    pub fn set_desired_accuracy(&mut self, accuracy: CLLocationAccuracy) {
        self.desired_accuracy = accuracy;
    }

    /// Minimum movement, in meters, before a delivered location
    /// is recorded. 0.0 records every location.
    pub fn distance_filter(&self) -> f64 {
        self.distance_filter
    }

    pub fn set_distance_filter(&mut self, meters: f64) {
        self.distance_filter = meters.max(0.0);
    }

    pub fn allows_background_location_updates(&self) -> bool {
        self.allows_background_location_updates
    }

    pub fn set_allows_background_location_updates(&mut self, allows: bool) {
        self.allows_background_location_updates = allows;
    }

    /// Start continuous updates. Needs authorization.
    pub fn start_updating_location(&mut self) -> Result<(), ServiceError> {
        match self.authorization {
            LocationAuthorization::AuthorizedWhenInUse
            | LocationAuthorization::AuthorizedAlways => {
                self.updating = true;
                Ok(())
            }
            _ => Err(ServiceError::NotAuthorized(
                "location is not authorized".to_string(),
            )),
        }
    }

    pub fn stop_updating_location(&mut self) {
        self.updating = false;
    }

    pub fn is_updating_location(&self) -> bool {
        self.updating
    }

    /// Deliver a location from the host. Needs updating on.
    /// Locations closer than the distance filter to the last
    /// delivered one are dropped, not recorded.
    pub fn deliver_location(&mut self, location: Location) -> Result<(), ServiceError> {
        if !self.updating {
            return Err(ServiceError::NotAuthorized(
                "location updates are not running".to_string(),
            ));
        }
        if self.distance_filter > 0.0 {
            if let Some(last) = self.locations.last() {
                if regions::distance_meters(*last, location) < self.distance_filter {
                    return Ok(());
                }
            }
        }
        self.locations.push(location);
        self.last_location = Some(location);
        Ok(())
    }

    /// Locations delivered since updates started, in order.
    pub fn locations(&self) -> &[Location] {
        &self.locations
    }
}

impl Default for LocationManager {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Battery

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryState {
    Unknown,
    Unplugged,
    Charging,
    Full,
}

/// `UIDevice` battery state. The host sets the values; the
/// defaults are a half-charged, unplugged device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceBattery {
    pub level: f32,
    pub state: BatteryState,
}

impl DeviceBattery {
    pub fn new(level: f32, state: BatteryState) -> Self {
        Self {
            level: level.clamp(0.0, 1.0),
            state,
        }
    }

    pub fn is_charging(&self) -> bool {
        matches!(self.state, BatteryState::Charging | BatteryState::Full)
    }

    pub fn is_low_power(&self) -> bool {
        self.level < 0.2 && self.state == BatteryState::Unplugged
    }
}

impl Default for DeviceBattery {
    fn default() -> Self {
        Self {
            level: 0.5,
            state: BatteryState::Unplugged,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_authorization_and_delivery() {
        let mut center = NotificationCenter::new();
        assert_eq!(
            center.authorization_status(),
            NotificationAuthorization::NotDetermined
        );
        assert!(matches!(
            center.schedule(LocalNotification::new("n1", "Hi", "body", 10.0)),
            Err(ServiceError::NotAuthorized(_))
        ));
        assert!(center.request_authorization());
        assert_eq!(
            center.authorization_status(),
            NotificationAuthorization::Authorized
        );
        center
            .schedule(LocalNotification::new("n1", "Hi", "body", 10.0))
            .unwrap();
        center
            .schedule(LocalNotification::new("n2", "Later", "body", 20.0))
            .unwrap();
        assert_eq!(center.pending().len(), 2);
        assert_eq!(center.delivered().len(), 0);
        center.advance_time(5.0);
        assert_eq!(center.delivered().len(), 0);
        center.advance_time(15.0);
        assert_eq!(center.delivered().len(), 1);
        assert_eq!(center.delivered()[0].id, "n1");
        assert_eq!(center.pending().len(), 1);
        center.advance_time(25.0);
        assert_eq!(center.delivered().len(), 2);
        assert_eq!(center.delivered()[1].id, "n2");
        center.remove_delivered("n1").unwrap();
        assert_eq!(center.delivered().len(), 1);
        assert!(matches!(
            center.remove_delivered("n1"),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn notification_duplicate_id_and_denied() {
        let mut center = NotificationCenter::new();
        center.request_authorization();
        center
            .schedule(LocalNotification::new("n1", "Hi", "body", 10.0))
            .unwrap();
        assert!(matches!(
            center.schedule(LocalNotification::new("n1", "Hi", "body", 20.0)),
            Err(ServiceError::Invalid(_))
        ));
        let mut denied = NotificationCenter::new();
        denied.deny_authorization();
        assert!(matches!(
            denied.schedule(LocalNotification::new("n1", "Hi", "body", 10.0)),
            Err(ServiceError::NotAuthorized(_))
        ));
    }

    #[test]
    fn location_authorization_flow() {
        let mut manager = LocationManager::new();
        assert_eq!(
            manager.authorization_status(),
            LocationAuthorization::NotDetermined
        );
        assert!(matches!(
            manager.request_location(1000.0),
            Err(ServiceError::NotAuthorized(_))
        ));
        manager.request_when_in_use_authorization();
        assert_eq!(
            manager.authorization_status(),
            LocationAuthorization::AuthorizedWhenInUse
        );
        let loc = manager.request_location(1000.0).unwrap();
        assert_eq!(loc.latitude, 37.3349);
        assert_eq!(loc.longitude, -122.0090);
        assert_eq!(loc.timestamp, 1000.0);
        assert_eq!(manager.last_location(), Some(loc));
        let mut denied = LocationManager::new();
        denied.deny_authorization();
        assert!(matches!(
            denied.request_location(1000.0),
            Err(ServiceError::NotAuthorized(_))
        ));
    }

    #[test]
    fn continuous_location_updates_with_distance_filter() {
        let mut manager = LocationManager::new();
        assert!(matches!(
            manager.start_updating_location(),
            Err(ServiceError::NotAuthorized(_))
        ));
        manager.request_when_in_use_authorization();
        manager.set_desired_accuracy(CLLocationAccuracy::NearestTenMeters);
        manager.set_distance_filter(100.0);
        assert_eq!(manager.desired_accuracy(), CLLocationAccuracy::NearestTenMeters);
        assert_eq!(manager.distance_filter(), 100.0);
        manager.start_updating_location().unwrap();
        assert!(manager.is_updating_location());
        // Apple Park, then 50 m away (dropped by the filter),
        // then 200 m away (recorded).
        let base = Location {
            latitude: 37.3349,
            longitude: -122.0090,
            altitude: 0.0,
            timestamp: 0.0,
        };
        manager.deliver_location(base).unwrap();
        manager
            .deliver_location(Location {
                latitude: 37.3353,
                longitude: -122.0090,
                altitude: 0.0,
                timestamp: 1.0,
            })
            .unwrap();
        manager
            .deliver_location(Location {
                latitude: 37.3367,
                longitude: -122.0090,
                altitude: 0.0,
                timestamp: 2.0,
            })
            .unwrap();
        assert_eq!(manager.locations().len(), 2);
        assert_eq!(manager.last_location().unwrap().timestamp, 2.0);
        manager.stop_updating_location();
        assert!(!manager.is_updating_location());
        assert!(matches!(
            manager.deliver_location(base),
            Err(ServiceError::NotAuthorized(_))
        ));
        manager.request_always_authorization();
        assert_eq!(
            manager.authorization_status(),
            LocationAuthorization::AuthorizedAlways
        );
        manager.set_allows_background_location_updates(true);
        assert!(manager.allows_background_location_updates());
        manager.set_distance_filter(-5.0);
        assert_eq!(manager.distance_filter(), 0.0);
    }

    #[test]
    fn battery_state() {
        let battery = DeviceBattery::default();
        assert_eq!(battery.level, 0.5);
        assert_eq!(battery.state, BatteryState::Unplugged);
        assert!(!battery.is_charging());
        assert!(!battery.is_low_power());
        let low = DeviceBattery::new(0.1, BatteryState::Unplugged);
        assert!(low.is_low_power());
        let charging = DeviceBattery::new(0.9, BatteryState::Charging);
        assert!(charging.is_charging());
        assert!(!charging.is_low_power());
        let clamped = DeviceBattery::new(1.5, BatteryState::Full);
        assert_eq!(clamped.level, 1.0);
    }
}
