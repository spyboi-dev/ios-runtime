//! CoreLocation beacons and CoreBluetooth ATT: `CLBeaconRegion`,
//! `CLBeacon`, `CBUUID`, `CBATTRequest`, `CBATTError`.
//!
//! Milestone 49. Beacons are ranged by the host: the monitor
//! records the beacons the host reports for a region and answers
//! proximity from accuracy. ATT requests carry a characteristic
//! UUID, an offset, and a value; responding stores the reply.

use std::fmt;

/// Proximity of a ranged beacon, from its accuracy in meters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CLProximity {
    Unknown,
    Immediate,
    Near,
    Far,
}

impl CLProximity {
    pub fn from_accuracy(accuracy: f64) -> Self {
        if accuracy < 0.0 {
            Self::Unknown
        } else if accuracy < 0.5 {
            Self::Immediate
        } else if accuracy < 3.0 {
            Self::Near
        } else {
            Self::Far
        }
    }
}

/// A beacon region: a UUID plus optional major and minor.
/// `None` matches any value in that slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CLBeaconRegion {
    pub uuid: String,
    pub major: Option<u16>,
    pub minor: Option<u16>,
    pub identifier: String,
}

impl CLBeaconRegion {
    pub fn new(uuid: &str, major: Option<u16>, minor: Option<u16>, identifier: &str) -> Self {
        Self {
            uuid: uuid.to_string(),
            major,
            minor,
            identifier: identifier.to_string(),
        }
    }

    /// Whether the beacon belongs to this region.
    pub fn matches(&self, beacon: &CLBeacon) -> bool {
        beacon.uuid == self.uuid
            && self.major.map_or(true, |m| beacon.major == m)
            && self.minor.map_or(true, |m| beacon.minor == m)
    }
}

/// One ranged beacon.
#[derive(Debug, Clone, PartialEq)]
pub struct CLBeacon {
    pub uuid: String,
    pub major: u16,
    pub minor: u16,
    pub accuracy: f64,
    pub rssi: i32,
}

impl CLBeacon {
    pub fn new(uuid: &str, major: u16, minor: u16, accuracy: f64, rssi: i32) -> Self {
        Self {
            uuid: uuid.to_string(),
            major,
            minor,
            accuracy,
            rssi,
        }
    }

    pub fn proximity(&self) -> CLProximity {
        CLProximity::from_accuracy(self.accuracy)
    }
}

/// The beacon monitor: beacons ranged per region, in the order
/// the host reported them.
#[derive(Debug, Default)]
pub struct CLBeaconMonitor {
    ranged: Vec<(CLBeaconRegion, CLBeacon)>,
}

impl CLBeaconMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn range_beacons(&mut self, region: CLBeaconRegion, beacons: Vec<CLBeacon>) {
        for beacon in beacons {
            if region.matches(&beacon) {
                self.ranged.push((region.clone(), beacon));
            }
        }
    }

    pub fn beacons_for(&self, region: &CLBeaconRegion) -> Vec<&CLBeacon> {
        self.ranged
            .iter()
            .filter(|(r, _)| r == region)
            .map(|(_, b)| b)
            .collect()
    }

    pub fn ranged_count(&self) -> usize {
        self.ranged.len()
    }
}

/// A Bluetooth UUID: 16-bit short form or a full 128-bit
/// string. Short forms expand to the Bluetooth base UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CBUUID {
    pub value: String,
}

impl CBUUID {
    pub fn from_16bit(short: u16) -> Self {
        Self {
            value: format!("0000{short:04X}-0000-1000-8000-00805F9B34FB"),
        }
    }

    pub fn from_string(value: &str) -> Self {
        Self {
            value: value.to_string(),
        }
    }
}

impl fmt::Display for CBUUID {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.value)
    }
}

/// ATT error codes, as in CoreBluetooth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CBATTError {
    Success,
    InvalidHandle,
    ReadNotPermitted,
    WriteNotPermitted,
    InvalidPdu,
    InsufficientAuthentication,
    RequestNotSupported,
    InvalidOffset,
    InsufficientAuthorization,
    PrepareQueueFull,
    AttributeNotFound,
    AttributeNotLong,
    InsufficientEncryptionKeySize,
    InvalidAttributeValueLength,
    UnlikelyError,
    InsufficientEncryption,
    UnsupportedGroupType,
    InsufficientResources,
}

impl CBATTError {
    pub fn code(&self) -> u8 {
        match self {
            Self::Success => 0x00,
            Self::InvalidHandle => 0x01,
            Self::ReadNotPermitted => 0x02,
            Self::WriteNotPermitted => 0x03,
            Self::InvalidPdu => 0x04,
            Self::InsufficientAuthentication => 0x05,
            Self::RequestNotSupported => 0x06,
            Self::InvalidOffset => 0x07,
            Self::InsufficientAuthorization => 0x08,
            Self::PrepareQueueFull => 0x09,
            Self::AttributeNotFound => 0x0A,
            Self::AttributeNotLong => 0x0B,
            Self::InsufficientEncryptionKeySize => 0x0C,
            Self::InvalidAttributeValueLength => 0x0D,
            Self::UnlikelyError => 0x0E,
            Self::InsufficientEncryption => 0x0F,
            Self::UnsupportedGroupType => 0x10,
            Self::InsufficientResources => 0x11,
        }
    }
}

/// One ATT request on a characteristic: the central that made
/// it, the offset, and the value so far. `respond` stores the
/// reply; `respond_with_error` stores the error instead.
#[derive(Debug, Clone)]
pub struct CBATTRequest {
    pub characteristic_uuid: CBUUID,
    pub offset: usize,
    pub value: Vec<u8>,
    pub central: String,
    pub response: Option<Vec<u8>>,
    pub error: Option<CBATTError>,
}

impl CBATTRequest {
    pub fn new(characteristic_uuid: CBUUID, offset: usize, value: Vec<u8>, central: &str) -> Self {
        Self {
            characteristic_uuid,
            offset,
            value,
            central: central.to_string(),
            response: None,
            error: None,
        }
    }

    pub fn respond(&mut self, value: Vec<u8>) {
        self.response = Some(value);
        self.error = None;
    }

    pub fn respond_with_error(&mut self, error: CBATTError) {
        self.error = Some(error);
        self.response = None;
    }

    pub fn answered(&self) -> bool {
        self.response.is_some() || self.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_region_matches_by_uuid_and_slots() {
        let region = CLBeaconRegion::new("E2C56DB5-DFFB-48D2-B060-D0F5A71096E0", Some(1), None, "shop");
        let in_region = CLBeacon::new("E2C56DB5-DFFB-48D2-B060-D0F5A71096E0", 1, 7, 0.2, -50);
        let wrong_major = CLBeacon::new("E2C56DB5-DFFB-48D2-B060-D0F5A71096E0", 2, 7, 0.2, -50);
        assert!(region.matches(&in_region));
        assert!(!region.matches(&wrong_major));
        assert_eq!(in_region.proximity(), CLProximity::Immediate);
        assert_eq!(
            CLBeacon::new("u", 1, 1, 2.0, -70).proximity(),
            CLProximity::Near
        );
        assert_eq!(
            CLBeacon::new("u", 1, 1, 10.0, -90).proximity(),
            CLProximity::Far
        );
    }

    #[test]
    fn beacon_monitor_counts_ranged_beacons() {
        let region = CLBeaconRegion::new("E2C56DB5-DFFB-48D2-B060-D0F5A71096E0", None, None, "all");
        let mut monitor = CLBeaconMonitor::new();
        let beacons: Vec<CLBeacon> = (0..21)
            .map(|i| {
                CLBeacon::new("E2C56DB5-DFFB-48D2-B060-D0F5A71096E0", 1, i, 1.0, -60)
            })
            .collect();
        monitor.range_beacons(region.clone(), beacons);
        assert_eq!(monitor.ranged_count(), 21);
        assert_eq!(monitor.beacons_for(&region).len(), 21);
    }

    #[test]
    fn cbuuid_expands_the_short_form() {
        let uuid = CBUUID::from_16bit(0x180D);
        assert_eq!(uuid.to_string(), "0000180D-0000-1000-8000-00805F9B34FB");
    }

    #[test]
    fn att_request_records_its_answer() {
        let mut request = CBATTRequest::new(CBUUID::from_16bit(0x2A37), 0, vec![72], "central-1");
        assert!(!request.answered());
        request.respond(vec![72, 0]);
        assert_eq!(request.response, Some(vec![72, 0]));
        assert!(request.answered());
        let mut denied = CBATTRequest::new(CBUUID::from_16bit(0x2A37), 0, vec![], "central-1");
        denied.respond_with_error(CBATTError::ReadNotPermitted);
        assert_eq!(denied.error, Some(CBATTError::ReadNotPermitted));
        assert_eq!(CBATTError::ReadNotPermitted.code(), 0x02);
    }
}
