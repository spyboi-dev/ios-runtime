//! System services round 2: runners over the round-1 geocoder,
//! Bluetooth central and peripheral, NFC tag and NDEF sessions,
//! visit monitor, beacon monitor, and location/region/significant
//! change tracking.
//!
//! A geocode cache memoizes address lookups, a Bluetooth scanner
//! powers on, scans, connects, and reads battery and heart rate,
//! a peripheral session registers a service and answers ATT
//! reads, an NFC runner detects tags and reads NDEF messages, a
//! visit tracker records stays and answers range queries, a
//! beacon scanner ranges beacons per region, and a location
//! tracker drives one route of locations through the manager,
//! region monitor, and significant-change monitor together.

use super::beacons::{CLBeacon, CLBeaconMonitor, CLBeaconRegion, CLProximity};
use super::bluetooth::{CentralManager, Peripheral};
use super::bluetooth2::{CBCharacteristic, CBCharacteristicProperty, CBPeripheralManager, CBService};
use super::geocoder::{CLGeocoder, CLPlacemark};
use super::nfc::{NfcTag, NfcTagReaderSession};
use super::nfc3::NFCNDEFReaderSession;
use super::ndef::{NFCNDEFPayload, NFCNDEFMessage};
use super::regions::{CLCircularRegion, RegionEvent, RegionEventKind, RegionMonitor};
use super::significant::SignificantChangeMonitor;
use super::{Location, LocationManager, ServiceError, CLVisit, CLVisitMonitor};
use std::collections::HashMap;

// ------------------------------------------------------------ geocode cache

/// Memoizes `CLGeocoder` lookups by query string. A repeat query
/// is answered from the cache and counted as a hit; the cache
/// holds at most `capacity` entries and drops the oldest first.
pub struct GeocodeCache {
    pub geocoder: CLGeocoder,
    capacity: usize,
    cache: HashMap<String, Vec<CLPlacemark>>,
    order: Vec<String>,
    pub hits: usize,
    pub misses: usize,
}

impl GeocodeCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            geocoder: CLGeocoder::new(),
            capacity: capacity.max(1),
            cache: HashMap::new(),
            order: Vec::new(),
            hits: 0,
            misses: 0,
        }
    }

    pub fn geocode(&mut self, query: &str) -> Result<Vec<CLPlacemark>, ServiceError> {
        if let Some(cached) = self.cache.get(query) {
            self.hits += 1;
            return Ok(cached.clone());
        }
        self.misses += 1;
        let result = self.geocoder.geocode_address(query)?;
        self.cache.insert(query.to_string(), result.clone());
        self.order.push(query.to_string());
        while self.order.len() > self.capacity {
            let oldest = self.order.remove(0);
            self.cache.remove(&oldest);
        }
        Ok(result)
    }

    pub fn cached_queries(&self) -> &[String] {
        &self.order
    }
}

// ------------------------------------------------------------ bluetooth scanner

/// Powers the central manager on, scans, connects to every
/// discovered peripheral, and reads battery level (180F/2A19)
/// and heart rate (180D/2A37) from each.
pub struct BluetoothScanner {
    pub manager: CentralManager,
    pub battery_levels: Vec<(String, u8)>,
    pub heart_rates: Vec<(String, u8)>,
}

impl BluetoothScanner {
    pub fn new() -> Self {
        Self {
            manager: CentralManager::new(),
            battery_levels: Vec::new(),
            heart_rates: Vec::new(),
        }
    }

    pub fn with_mock_peripherals(mut self, peripherals: Vec<Peripheral>) -> Self {
        self.manager.set_mock_peripherals(peripherals);
        self
    }

    /// Scan and read every discovered peripheral. Returns the
    /// number of peripherals read.
    pub fn scan_and_read_all(&mut self) -> Result<usize, ServiceError> {
        self.manager.power_on();
        self.manager.scan_for_peripherals()?;
        let ids: Vec<String> = self
            .manager
            .discovered_peripherals()
            .iter()
            .map(|p| p.id.clone())
            .collect();
        for id in &ids {
            self.manager.connect(id)?;
            if let Ok(value) = self.manager.read_characteristic(id, "180F", "2A19") {
                if let Some(&level) = value.first() {
                    self.battery_levels.push((id.clone(), level));
                }
            }
            if let Ok(value) = self.manager.read_characteristic(id, "180D", "2A37") {
                if let Some(&rate) = value.first() {
                    self.heart_rates.push((id.clone(), rate));
                }
            }
            self.manager.disconnect(id)?;
        }
        self.manager.stop_scan();
        Ok(ids.len())
    }
}

// ------------------------------------------------------------ peripheral session

/// Registers a battery service on a peripheral manager and
/// answers ATT reads for its battery characteristic.
pub struct PeripheralSession {
    pub manager: CBPeripheralManager,
    pub battery_level: u8,
    pub answered: usize,
}

impl PeripheralSession {
    pub fn new() -> Self {
        Self {
            manager: CBPeripheralManager::new(),
            battery_level: 100,
            answered: 0,
        }
    }

    /// Power on and register a battery service (180F) with a
    /// battery level characteristic (2A19) holding `level`.
    pub fn setup_battery_service(&mut self, level: u8) -> Result<(), ServiceError> {
        self.battery_level = level;
        self.manager.power_on();
        let characteristic = CBCharacteristic::new(
            "2A19",
            vec![CBCharacteristicProperty::Read],
            vec![level],
        );
        let service = CBService::new("180F", true, vec![characteristic]);
        self.manager.add_service(service)
    }

    /// Answer every pending ATT request with the battery level
    /// the service was set up with. Returns the count answered.
    pub fn answer_pending_reads(&mut self) -> Result<usize, ServiceError> {
        let mut answered = 0;
        while !self.manager.pending_att_requests().is_empty() {
            let level = vec![self.battery_level];
            self.manager.respond_to_att_request(0, Ok(level))?;
            answered += 1;
        }
        self.answered += answered;
        Ok(answered)
    }
}

// ------------------------------------------------------------ NFC runner

/// Runs an NFC tag session and an NDEF reader session: detect
/// tags, connect to one, and deliver NDEF messages.
pub struct NfcRunner {
    pub tag_session: NfcTagReaderSession,
    pub ndef_session: NFCNDEFReaderSession,
}

impl NfcRunner {
    pub fn new() -> Self {
        Self {
            tag_session: NfcTagReaderSession::new(),
            ndef_session: NFCNDEFReaderSession::new(),
        }
    }

    pub fn begin(&mut self) -> Result<(), ServiceError> {
        self.tag_session.begin()?;
        self.ndef_session.begin()
    }

    /// Detect a tag, connect to it, and read its NDEF text
    /// records back as strings.
    pub fn detect_and_read_text(&mut self, tag: NfcTag) -> Result<Vec<String>, ServiceError> {
        self.tag_session.detect_tag(tag)?;
        let id = self
            .tag_session
            .detected_tags()
            .last()
            .map(|t| t.id.clone())
            .unwrap_or_default();
        self.tag_session.connect_to_tag(&id)?;
        let texts: Vec<String> = self
            .tag_session
            .detected_tags()
            .iter()
            .flat_map(|t| t.records.iter())
            .filter_map(|r| r.text_value())
            .collect();
        Ok(texts)
    }

    /// Deliver an NDEF message to the reader session and return
    /// its decoded text records.
    pub fn deliver_ndef(&mut self, message: NFCNDEFMessage) -> Result<Vec<String>, ServiceError> {
        self.ndef_session.detect_ndef_message(message)?;
        let texts: Vec<String> = self
            .ndef_session
            .detected_messages()
            .iter()
            .flat_map(|m| m.records.iter())
            .filter_map(NFCNDEFPayload::decode_text)
            .map(|(_, text)| text)
            .collect();
        Ok(texts)
    }
}

// ------------------------------------------------------------ visit tracker

/// Records visits and answers range and total queries over them.
#[derive(Debug, Default)]
pub struct VisitTracker {
    pub monitor: CLVisitMonitor,
}

impl VisitTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, visit: CLVisit) {
        self.monitor.record_visit(visit);
    }

    pub fn total_duration(&self) -> f64 {
        self.monitor.total_duration()
    }

    pub fn visits_in_range(&self, start: f64, end: f64) -> Vec<&CLVisit> {
        self.monitor.visits_in_range(start, end)
    }

    /// The longest single visit, if any.
    pub fn longest_visit(&self) -> Option<&CLVisit> {
        self.monitor
            .visits()
            .iter()
            .max_by(|a, b| a.duration().partial_cmp(&b.duration()).unwrap())
    }
}

// ------------------------------------------------------------ beacon scanner

/// Ranges beacons per region and counts them by proximity.
#[derive(Debug, Default)]
pub struct BeaconScanner {
    pub monitor: CLBeaconMonitor,
    ranged: Vec<CLBeacon>,
}

impl BeaconScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn range(&mut self, region: CLBeaconRegion, beacons: Vec<CLBeacon>) {
        let matched: Vec<CLBeacon> = beacons
            .iter()
            .filter(|b| region.matches(b))
            .cloned()
            .collect();
        self.monitor.range_beacons(region, beacons);
        self.ranged.extend(matched);
    }

    pub fn beacons_in(&self, region: &CLBeaconRegion) -> Vec<&CLBeacon> {
        self.monitor.beacons_for(region)
    }

    pub fn count_with_proximity(&self, proximity: CLProximity) -> usize {
        self.ranged
            .iter()
            .filter(|b| b.proximity() == proximity)
            .count()
    }

    pub fn ranged_count(&self) -> usize {
        self.monitor.ranged_count()
    }
}

// ------------------------------------------------------------ location tracker

/// Drives one route of locations through the location manager,
/// region monitor, and significant-change monitor together, the
/// way a moving device would. Region enter/exit events and
/// significant updates are drained after the route.
pub struct LocationTracker {
    pub manager: LocationManager,
    pub regions: RegionMonitor,
    pub significant: SignificantChangeMonitor,
    pub delivered: usize,
}

impl LocationTracker {
    pub fn new() -> Self {
        Self {
            manager: LocationManager::new(),
            regions: RegionMonitor::new(),
            significant: SignificantChangeMonitor::new(),
            delivered: 0,
        }
    }

    pub fn authorize(&mut self) {
        self.manager.request_when_in_use_authorization();
        self.regions.request_authorization();
        self.significant.request_authorization();
    }

    pub fn start(&mut self) -> Result<(), ServiceError> {
        self.manager.start_updating_location()?;
        self.significant.start_monitoring()
    }

    pub fn monitor_region(&mut self, region: CLCircularRegion) -> Result<(), ServiceError> {
        self.regions.start_monitoring(region)
    }

    /// Deliver one location to all three trackers.
    pub fn deliver(&mut self, location: Location) -> Result<(), ServiceError> {
        self.manager.deliver_location(location)?;
        self.regions.update_location(location);
        self.significant.deliver_update(location);
        self.delivered += 1;
        Ok(())
    }

    pub fn take_region_events(&mut self) -> Vec<RegionEvent> {
        self.regions.take_events()
    }

    pub fn region_events_of_kind(&mut self, kind: RegionEventKind) -> usize {
        self.take_region_events()
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }

    pub fn significant_updates(&self) -> usize {
        self.significant.updates().len()
    }

    pub fn stop(&mut self) {
        self.manager.stop_updating_location();
        self.significant.stop_monitoring();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::nfc::NdefRecord;

    fn loc(lat: f64, lon: f64) -> Location {
        Location {
            latitude: lat,
            longitude: lon,
            altitude: 0.0,
            timestamp: 0.0,
        }
    }

    #[test]
    fn geocode_cache_hits_and_evicts_oldest() {
        let mut cache = GeocodeCache::new(2);
        let first = cache.geocode("Apple Park").unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(cache.misses, 1);
        let again = cache.geocode("Apple Park").unwrap();
        assert_eq!(again, first);
        assert_eq!(cache.hits, 1);
        cache.geocode("Eiffel Tower").unwrap();
        cache.geocode("Big Ben").unwrap();
        assert_eq!(cache.cached_queries(), &["Eiffel Tower", "Big Ben"]);
        cache.geocode("Apple Park").unwrap();
        assert_eq!(cache.misses, 4);
    }

    #[test]
    fn bluetooth_scanner_reads_battery_and_heart_rate() {
        let mut scanner = BluetoothScanner::new().with_mock_peripherals(vec![
            Peripheral {
                id: "hrm-1".to_string(),
                name: "Heart Rate Monitor".to_string(),
                rssi: -50,
                services: vec!["180D".to_string(), "180F".to_string()],
            },
            Peripheral {
                id: "watch-1".to_string(),
                name: "Watch".to_string(),
                rssi: -60,
                services: vec!["180D".to_string(), "180F".to_string()],
            },
        ]);
        let count = scanner.scan_and_read_all().unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            scanner.battery_levels,
            vec![
                ("hrm-1".to_string(), 100),
                ("watch-1".to_string(), 100),
            ]
        );
        assert_eq!(
            scanner.heart_rates,
            vec![("hrm-1".to_string(), 72), ("watch-1".to_string(), 72)]
        );
        assert!(!scanner.manager.is_scanning());
    }

    #[test]
    fn peripheral_session_answers_att_reads() {
        use super::super::beacons::{CBUUID, CBATTRequest};
        let mut session = PeripheralSession::new();
        session.setup_battery_service(87).unwrap();
        let request = CBATTRequest::new(
            CBUUID::from_string("2A19"),
            0,
            vec![],
            "central-1",
        );
        session.manager.receive_att_request(request).unwrap();
        assert_eq!(session.answer_pending_reads().unwrap(), 1);
        assert_eq!(session.answered, 1);
        assert!(session.manager.pending_att_requests().is_empty());
    }

    #[test]
    fn nfc_runner_detects_tag_and_reads_text() {
        let mut runner = NfcRunner::new();
        runner.begin().unwrap();
        let tag = NfcTag::new(&[0x04, 0xA1], vec![NdefRecord::text("en", "hello nfc")]);
        let texts = runner.detect_and_read_text(tag).unwrap();
        assert_eq!(texts, vec!["hello nfc"]);
        let message = NFCNDEFMessage::new(vec![NFCNDEFPayload::text_payload("en", "tap me")]);
        let delivered = runner.deliver_ndef(message).unwrap();
        assert_eq!(delivered, vec!["tap me"]);
    }

    #[test]
    fn visit_tracker_answers_ranges_and_longest() {
        let mut tracker = VisitTracker::new();
        tracker.record(CLVisit::new(37.33, -122.00, 100.0, 200.0));
        tracker.record(CLVisit::new(37.34, -122.01, 300.0, 900.0));
        tracker.record(CLVisit::new(37.35, -122.02, 1000.0, 1100.0));
        assert_eq!(tracker.total_duration(), 800.0);
        assert_eq!(tracker.visits_in_range(250.0, 950.0).len(), 1);
        assert_eq!(tracker.longest_visit().unwrap().duration(), 600.0);
    }

    #[test]
    fn beacon_scanner_counts_by_proximity() {
        let mut scanner = BeaconScanner::new();
        let region = CLBeaconRegion::new("uuid-1", None, None, "store");
        scanner.range(
            region.clone(),
            vec![
                CLBeacon::new("uuid-1", 1, 1, 0.3, -50),
                CLBeacon::new("uuid-1", 1, 2, 2.0, -70),
                CLBeacon::new("uuid-1", 1, 3, 10.0, -90),
                CLBeacon::new("other", 1, 1, 0.3, -50),
            ],
        );
        assert_eq!(scanner.ranged_count(), 3);
        assert_eq!(scanner.beacons_in(&region).len(), 3);
        assert_eq!(scanner.count_with_proximity(CLProximity::Immediate), 1);
        assert_eq!(scanner.count_with_proximity(CLProximity::Near), 1);
        assert_eq!(scanner.count_with_proximity(CLProximity::Far), 1);
    }

    #[test]
    fn location_tracker_drives_route_through_all_monitors() {
        let mut tracker = LocationTracker::new();
        tracker.authorize();
        tracker.start().unwrap();
        let region = CLCircularRegion::new("home", loc(37.3349, -122.0090), 100.0).unwrap();
        tracker.monitor_region(region).unwrap();
        // Far away, then inside the region, then far away again.
        tracker.deliver(loc(37.0, -122.0)).unwrap();
        tracker.deliver(loc(37.3349, -122.0090)).unwrap();
        tracker.deliver(loc(37.3349, -122.0090)).unwrap();
        tracker.deliver(loc(37.0, -122.0)).unwrap();
        assert_eq!(tracker.delivered, 4);
        let events = tracker.take_region_events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, RegionEventKind::DidEnter);
        assert_eq!(events[1].kind, RegionEventKind::DidExit);
        // Significant updates fire for the first fix and for
        // each move past 500 m: far, home, far.
        assert_eq!(tracker.significant_updates(), 3);
        tracker.stop();
        assert!(!tracker.manager.is_updating_location());
    }
}
