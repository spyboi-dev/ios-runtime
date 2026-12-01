//! System services round 7: location sample filtering and track
//! recording, repeating notifications and badge counts, a
//! Bluetooth peripheral registry with a connection queue, and an
//! NFC tag inventory with an NDEF message builder.
//!
//! Everything runs over the real service types: distances come
//! from the region monitor's haversine, repeating notifications
//! deliver through the real `NotificationCenter`, connections go
//! through `CentralManager::connect`, and NDEF records are the
//! session's own `NdefRecord` values.

use crate::bluetooth::{CentralManager, Peripheral};
use crate::nfc::{NdefRecord, NdefRecordKind, NfcTag};
use crate::regions::distance_meters;
use crate::{LocalNotification, Location, NotificationCenter, ServiceError};
use std::collections::HashMap;

// ------------------------------------------------------------ location round 3

/// A location with the quality metadata `CLLocation` carries:
/// horizontal accuracy in metres (negative means invalid, as in
/// CoreLocation) and speed in metres per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocationSample3 {
    pub location: Location,
    pub horizontal_accuracy_m: f64,
    pub speed_mps: f64,
}

impl LocationSample3 {
    pub fn new(location: Location, horizontal_accuracy_m: f64, speed_mps: f64) -> Self {
        Self {
            location,
            horizontal_accuracy_m,
            speed_mps,
        }
    }

    /// A sample is valid when its accuracy is non-negative.
    pub fn is_valid(&self) -> bool {
        self.horizontal_accuracy_m >= 0.0
    }
}

/// A quality gate over a location stream: samples worse than
/// the accuracy ceiling are dropped, and an optional speed
/// floor drops stationary drift. Invalid samples (negative
/// accuracy) never pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocationFilter3 {
    pub max_accuracy_m: f64,
    pub min_speed_mps: Option<f64>,
}

impl LocationFilter3 {
    pub fn new(max_accuracy_m: f64) -> Self {
        Self {
            max_accuracy_m,
            min_speed_mps: None,
        }
    }

    pub fn with_min_speed(mut self, min_speed_mps: f64) -> Self {
        self.min_speed_mps = Some(min_speed_mps);
        self
    }

    pub fn accepts(&self, sample: &LocationSample3) -> bool {
        if !sample.is_valid() || sample.horizontal_accuracy_m > self.max_accuracy_m {
            return false;
        }
        if let Some(min_speed) = self.min_speed_mps {
            if sample.speed_mps < min_speed {
                return false;
            }
        }
        true
    }

    /// The accepted samples, in stream order.
    pub fn filter(&self, samples: &[LocationSample3]) -> Vec<LocationSample3> {
        samples.iter().copied().filter(|s| self.accepts(s)).collect()
    }
}

/// The geographic bounding box of a recorded track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoBounds3 {
    pub min_latitude: f64,
    pub max_latitude: f64,
    pub min_longitude: f64,
    pub max_longitude: f64,
}

/// Records a track of location samples and measures it: total
/// haversine distance between consecutive samples, duration
/// from the sample timestamps, average and peak speed, and the
/// bounding box.
#[derive(Debug, Default)]
pub struct TrackRecorder3 {
    samples: Vec<LocationSample3>,
}

impl TrackRecorder3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, sample: LocationSample3) {
        self.samples.push(sample);
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn samples(&self) -> &[LocationSample3] {
        &self.samples
    }

    /// Total great-circle distance along the track, in metres.
    pub fn total_distance_m(&self) -> f64 {
        self.samples
            .windows(2)
            .map(|pair| distance_meters(pair[0].location, pair[1].location))
            .sum()
    }

    /// Last timestamp minus first, in seconds. Zero with fewer
    /// than two samples.
    pub fn duration_s(&self) -> f64 {
        match (self.samples.first(), self.samples.last()) {
            (Some(first), Some(last)) if self.samples.len() > 1 => {
                last.location.timestamp - first.location.timestamp
            }
            _ => 0.0,
        }
    }

    /// Distance over duration. Zero when the track has no
    /// duration.
    pub fn average_speed_mps(&self) -> f64 {
        let duration = self.duration_s();
        if duration <= 0.0 {
            0.0
        } else {
            self.total_distance_m() / duration
        }
    }

    pub fn max_speed_mps(&self) -> f64 {
        self.samples
            .iter()
            .map(|s| s.speed_mps)
            .fold(0.0, f64::max)
    }

    pub fn bounds(&self) -> Option<GeoBounds3> {
        let first = self.samples.first()?;
        let mut bounds = GeoBounds3 {
            min_latitude: first.location.latitude,
            max_latitude: first.location.latitude,
            min_longitude: first.location.longitude,
            max_longitude: first.location.longitude,
        };
        for sample in &self.samples[1..] {
            bounds.min_latitude = bounds.min_latitude.min(sample.location.latitude);
            bounds.max_latitude = bounds.max_latitude.max(sample.location.latitude);
            bounds.min_longitude = bounds.min_longitude.min(sample.location.longitude);
            bounds.max_longitude = bounds.max_longitude.max(sample.location.longitude);
        }
        Some(bounds)
    }
}

// ------------------------------------------------------------ notifications round 3

struct RepeatingEntry3 {
    id: String,
    title: String,
    body: String,
    next_fire: f64,
    interval: f64,
    max_occurrences: Option<usize>,
    fired: usize,
}

/// Repeating local notifications over the real
/// `NotificationCenter`: a repeating entry fires at its first
/// time and then every interval, optionally capped at a maximum
/// occurrence count. Each occurrence is delivered through the
/// center under the id `{id}#{n}`. `advance` moves the clock
/// and returns the occurrences that fired.
pub struct NotificationScheduler3 {
    center: NotificationCenter,
    repeating: Vec<RepeatingEntry3>,
}

impl NotificationScheduler3 {
    pub fn new() -> Self {
        let mut center = NotificationCenter::new();
        center.request_authorization();
        Self {
            center,
            repeating: Vec::new(),
        }
    }

    pub fn schedule_repeating(
        &mut self,
        id: &str,
        title: &str,
        body: &str,
        first_fire: f64,
        interval: f64,
        max_occurrences: Option<usize>,
    ) -> Result<(), ServiceError> {
        if interval <= 0.0 {
            return Err(ServiceError::Invalid(format!(
                "repeat interval must be positive, got {interval}"
            )));
        }
        if self.repeating.iter().any(|entry| entry.id == id) {
            return Err(ServiceError::Invalid(format!(
                "repeating notification {id} already exists"
            )));
        }
        self.repeating.push(RepeatingEntry3 {
            id: id.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            next_fire: first_fire,
            interval,
            max_occurrences,
            fired: 0,
        });
        Ok(())
    }

    /// Move the clock to `now`, firing every due occurrence.
    /// Returns the notifications delivered by this advance, in
    /// fire-time order.
    pub fn advance(&mut self, now: f64) -> Vec<LocalNotification> {
        let mut due: Vec<(f64, LocalNotification)> = Vec::new();
        for entry in &mut self.repeating {
            while entry.next_fire <= now
                && entry
                    .max_occurrences
                    .map_or(true, |max| entry.fired < max)
            {
                entry.fired += 1;
                let notification = LocalNotification::new(
                    &format!("{}#{}", entry.id, entry.fired),
                    &entry.title,
                    &entry.body,
                    entry.next_fire,
                );
                due.push((entry.next_fire, notification));
                entry.next_fire += entry.interval;
            }
        }
        due.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut fired = Vec::new();
        for (_, notification) in due {
            if self.center.schedule(notification.clone()).is_ok() {
                fired.push(notification);
            }
        }
        self.center.advance_time(now);
        fired
    }

    /// Stop a repeating entry: no further occurrences fire.
    /// Already-delivered occurrences stay delivered.
    pub fn cancel(&mut self, id: &str) -> Result<(), ServiceError> {
        let pos = self
            .repeating
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(|| ServiceError::NotFound(id.to_string()))?;
        self.repeating.remove(pos);
        Ok(())
    }

    /// How many occurrences of one entry have fired.
    pub fn fired_count(&self, id: &str) -> usize {
        self.repeating
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.fired)
            .unwrap_or(0)
    }

    pub fn delivered(&self) -> &[LocalNotification] {
        self.center.delivered()
    }

    pub fn active_count(&self) -> usize {
        self.repeating.len()
    }
}

impl Default for NotificationScheduler3 {
    fn default() -> Self {
        Self::new()
    }
}

/// Badge counts per category, as an app maintains them for
/// `applicationIconBadgeNumber` across notification categories.
/// Counts clamp at zero; the total is the sum over categories.
#[derive(Debug, Default)]
pub struct BadgeManager3 {
    counts: HashMap<String, u32>,
}

impl BadgeManager3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn increment(&mut self, category: &str) -> u32 {
        let count = self.counts.entry(category.to_string()).or_insert(0);
        *count += 1;
        *count
    }

    /// Decrement, clamped at zero. Returns the new count.
    pub fn decrement(&mut self, category: &str) -> u32 {
        let count = self.counts.entry(category.to_string()).or_insert(0);
        *count = count.saturating_sub(1);
        *count
    }

    pub fn set(&mut self, category: &str, count: u32) {
        self.counts.insert(category.to_string(), count);
    }

    pub fn count(&self, category: &str) -> u32 {
        self.counts.get(category).copied().unwrap_or(0)
    }

    pub fn total(&self) -> u32 {
        self.counts.values().sum()
    }

    pub fn clear(&mut self, category: &str) {
        self.counts.remove(category);
    }

    pub fn clear_all(&mut self) {
        self.counts.clear();
    }

    /// Categories holding a count, sorted.
    pub fn categories(&self) -> Vec<String> {
        let mut categories: Vec<String> = self.counts.keys().cloned().collect();
        categories.sort();
        categories
    }
}

// ------------------------------------------------------------ bluetooth round 3

#[derive(Debug)]
struct RegistryEntry3 {
    peripheral: Peripheral,
    seen: usize,
}

/// A registry over scan discoveries: peripherals are deduped
/// by id, keeping the strongest-RSSI sighting, and counted by
/// how often they were seen. Queries sort by signal strength
/// or filter by advertised service.
#[derive(Debug, Default)]
pub struct PeripheralRegistry3 {
    entries: HashMap<String, RegistryEntry3>,
}

impl PeripheralRegistry3 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingest one scan's discoveries. A peripheral already in
    /// the registry keeps the stronger sighting; its seen count
    /// grows either way.
    pub fn ingest(&mut self, peripherals: &[Peripheral]) {
        for peripheral in peripherals {
            match self.entries.get_mut(&peripheral.id) {
                Some(entry) => {
                    entry.seen += 1;
                    if peripheral.rssi > entry.peripheral.rssi {
                        entry.peripheral = peripheral.clone();
                    }
                }
                None => {
                    self.entries.insert(
                        peripheral.id.clone(),
                        RegistryEntry3 {
                            peripheral: peripheral.clone(),
                            seen: 1,
                        },
                    );
                }
            }
        }
    }

    /// Every registered peripheral, strongest signal first.
    pub fn all(&self) -> Vec<&Peripheral> {
        let mut all: Vec<&Peripheral> =
            self.entries.values().map(|e| &e.peripheral).collect();
        all.sort_by(|a, b| b.rssi.cmp(&a.rssi).then_with(|| a.id.cmp(&b.id)));
        all
    }

    pub fn with_service(&self, service_uuid: &str) -> Vec<&Peripheral> {
        self.all()
            .into_iter()
            .filter(|p| p.services.iter().any(|s| s == service_uuid))
            .collect()
    }

    pub fn strongest(&self) -> Option<&Peripheral> {
        self.all().into_iter().next()
    }

    pub fn seen_count(&self, id: &str) -> usize {
        self.entries.get(id).map(|e| e.seen).unwrap_or(0)
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    pub fn forget(&mut self, id: &str) -> bool {
        self.entries.remove(id).is_some()
    }
}

/// The outcome of one queued connection attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionResult3 {
    pub id: String,
    pub connected: bool,
    pub error: Option<String>,
}

/// A queue of connection requests, processed in enqueue order
/// against the real central manager. Enqueueing an id that is
/// already pending is a no-op. Failures keep the manager's
/// error message.
#[derive(Debug, Default)]
pub struct ConnectionQueue3 {
    pending: Vec<String>,
    connected: Vec<String>,
    results: Vec<ConnectionResult3>,
}

impl ConnectionQueue3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, id: &str) {
        if !self.pending.iter().any(|p| p == id) {
            self.pending.push(id.to_string());
        }
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Attempt every pending connection in order. Returns the
    /// results of this batch; the full history stays available
    /// through `results`.
    pub fn process(&mut self, central: &mut CentralManager) -> Vec<ConnectionResult3> {
        let queue = std::mem::take(&mut self.pending);
        let mut batch = Vec::new();
        for id in queue {
            let result = match central.connect(&id) {
                Ok(()) => {
                    if !self.connected.contains(&id) {
                        self.connected.push(id.clone());
                    }
                    ConnectionResult3 {
                        id,
                        connected: true,
                        error: None,
                    }
                }
                Err(e) => ConnectionResult3 {
                    id,
                    connected: false,
                    error: Some(e.to_string()),
                },
            };
            batch.push(result.clone());
            self.results.push(result);
        }
        batch
    }

    pub fn connected_ids(&self) -> &[String] {
        &self.connected
    }

    pub fn results(&self) -> &[ConnectionResult3] {
        &self.results
    }

    pub fn failure_count(&self) -> usize {
        self.results.iter().filter(|r| !r.connected).count()
    }
}

// ------------------------------------------------------------ NFC round 3

/// An inventory of detected tags, deduped by id: re-detecting
/// a tag replaces its records with the latest sighting. Queries
/// find URI-bearing tags and count records by kind.
#[derive(Debug, Default)]
pub struct TagInventory3 {
    tags: HashMap<Vec<u8>, NfcTag>,
}

impl TagInventory3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ingest(&mut self, tags: &[NfcTag]) {
        for tag in tags {
            self.tags.insert(tag.id.clone(), tag.clone());
        }
    }

    pub fn count(&self) -> usize {
        self.tags.len()
    }

    pub fn find(&self, id: &[u8]) -> Option<&NfcTag> {
        self.tags.get(id)
    }

    /// Ids of tags carrying at least one URI record, sorted.
    pub fn tags_with_uri(&self) -> Vec<Vec<u8>> {
        let mut ids: Vec<Vec<u8>> = self
            .tags
            .values()
            .filter(|tag| {
                tag.records
                    .iter()
                    .any(|r| r.kind == NdefRecordKind::Uri)
            })
            .map(|tag| tag.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Record counts by kind across every tag: text, URI, MIME,
    /// and external, in that order.
    pub fn record_counts_by_kind(&self) -> Vec<(&'static str, usize)> {
        let mut text = 0;
        let mut uri = 0;
        let mut mime = 0;
        let mut external = 0;
        for tag in self.tags.values() {
            for record in &tag.records {
                match record.kind {
                    NdefRecordKind::Text => text += 1,
                    NdefRecordKind::Uri => uri += 1,
                    NdefRecordKind::Mime(_) => mime += 1,
                    NdefRecordKind::External(_) => external += 1,
                }
            }
        }
        vec![
            ("text", text),
            ("uri", uri),
            ("mime", mime),
            ("external", external),
        ]
    }

    pub fn total_records(&self) -> usize {
        self.tags.values().map(|t| t.records.len()).sum()
    }
}

/// Builds an NDEF message under record-count and payload-size
/// limits, the way a tag write is bounded by the tag's memory.
/// `build` validates: an empty message, too many records, or an
/// oversized payload is a typed error naming the limit.
#[derive(Debug, Clone)]
pub struct NdefMessageBuilder3 {
    records: Vec<NdefRecord>,
    max_records: usize,
    max_payload_bytes: usize,
}

impl NdefMessageBuilder3 {
    pub fn new(max_records: usize, max_payload_bytes: usize) -> Self {
        Self {
            records: Vec::new(),
            max_records,
            max_payload_bytes,
        }
    }

    pub fn add_text(&mut self, lang: &str, text: &str) -> Result<(), ServiceError> {
        if lang.is_empty() {
            return Err(ServiceError::Invalid(
                "text record language must not be empty".to_string(),
            ));
        }
        self.records.push(NdefRecord::text(lang, text));
        Ok(())
    }

    pub fn add_uri(&mut self, url: &str) -> Result<(), ServiceError> {
        if url.is_empty() {
            return Err(ServiceError::Invalid(
                "URI record must not be empty".to_string(),
            ));
        }
        self.records.push(NdefRecord::uri(url));
        Ok(())
    }

    pub fn add_mime(&mut self, mime: &str, payload: &[u8]) -> Result<(), ServiceError> {
        if mime.is_empty() {
            return Err(ServiceError::Invalid(
                "MIME record type must not be empty".to_string(),
            ));
        }
        self.records.push(NdefRecord {
            kind: NdefRecordKind::Mime(mime.to_string()),
            payload: payload.to_vec(),
        });
        Ok(())
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    pub fn total_payload_bytes(&self) -> usize {
        self.records.iter().map(|r| r.payload.len()).sum()
    }

    pub fn build(&self) -> Result<Vec<NdefRecord>, ServiceError> {
        if self.records.is_empty() {
            return Err(ServiceError::Invalid(
                "NDEF message must hold at least one record".to_string(),
            ));
        }
        if self.records.len() > self.max_records {
            return Err(ServiceError::Invalid(format!(
                "NDEF message holds {} records, over the {} record limit",
                self.records.len(),
                self.max_records
            )));
        }
        let payload = self.total_payload_bytes();
        if payload > self.max_payload_bytes {
            return Err(ServiceError::Invalid(format!(
                "NDEF payload is {payload} bytes, over the {} byte limit",
                self.max_payload_bytes
            )));
        }
        Ok(self.records.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(latitude: f64, longitude: f64, timestamp: f64) -> Location {
        Location {
            latitude,
            longitude,
            altitude: 0.0,
            timestamp,
        }
    }

    #[test]
    fn location_filter_gates_on_accuracy_and_speed() {
        let filter = LocationFilter3::new(50.0);
        let good = LocationSample3::new(location(0.0, 0.0, 0.0), 10.0, 0.0);
        let coarse = LocationSample3::new(location(0.0, 0.0, 1.0), 80.0, 0.0);
        let invalid = LocationSample3::new(location(0.0, 0.0, 2.0), -1.0, 5.0);
        assert!(filter.accepts(&good));
        assert!(!filter.accepts(&coarse));
        assert!(!filter.accepts(&invalid));
        assert_eq!(filter.filter(&[good, coarse, invalid]).len(), 1);

        let moving = LocationFilter3::new(50.0).with_min_speed(1.0);
        assert!(!moving.accepts(&good));
        let fast = LocationSample3::new(location(0.0, 0.0, 3.0), 10.0, 3.5);
        assert!(moving.accepts(&fast));
    }

    #[test]
    fn track_recorder_measures_distance_duration_and_bounds() {
        let mut track = TrackRecorder3::new();
        assert_eq!(track.total_distance_m(), 0.0);
        assert_eq!(track.bounds(), None);
        // One degree of longitude at the equator is about
        // 111.19 km.
        track.record(LocationSample3::new(location(0.0, 0.0, 100.0), 5.0, 30.0));
        track.record(LocationSample3::new(location(0.0, 1.0, 200.0), 5.0, 25.0));
        track.record(LocationSample3::new(location(1.0, 1.0, 300.0), 5.0, 20.0));
        let distance = track.total_distance_m();
        assert!(
            (222_000.0..222_600.0).contains(&distance),
            "two degrees of arc, got {distance}"
        );
        assert_eq!(track.duration_s(), 200.0);
        let average = track.average_speed_mps();
        assert!((average - distance / 200.0).abs() < 0.001);
        assert_eq!(track.max_speed_mps(), 30.0);
        let bounds = track.bounds().unwrap();
        assert_eq!(bounds.min_latitude, 0.0);
        assert_eq!(bounds.max_latitude, 1.0);
        assert_eq!(bounds.min_longitude, 0.0);
        assert_eq!(bounds.max_longitude, 1.0);
        assert_eq!(track.sample_count(), 3);
    }

    #[test]
    fn repeating_notifications_fire_on_schedule() {
        let mut scheduler = NotificationScheduler3::new();
        scheduler
            .schedule_repeating("standup", "Standup", "Daily sync", 10.0, 30.0, None)
            .unwrap();
        assert!(scheduler
            .schedule_repeating("standup", "Dup", "Dup", 0.0, 5.0, None)
            .is_err());
        assert!(scheduler
            .schedule_repeating("bad", "Bad", "Bad", 0.0, 0.0, None)
            .is_err());

        let fired = scheduler.advance(100.0);
        assert_eq!(fired.len(), 4);
        assert_eq!(fired[0].id, "standup#1");
        assert_eq!(fired[0].fire_time, 10.0);
        assert_eq!(fired[3].fire_time, 100.0);
        assert_eq!(scheduler.fired_count("standup"), 4);
        assert_eq!(scheduler.delivered().len(), 4);

        // Nothing new before the next occurrence.
        assert!(scheduler.advance(120.0).is_empty());
        assert_eq!(scheduler.advance(130.0).len(), 1);

        scheduler.cancel("standup").unwrap();
        assert!(scheduler.advance(500.0).is_empty());
        assert!(scheduler.cancel("standup").is_err());

        // A capped entry stops at its maximum.
        scheduler
            .schedule_repeating("capped", "C", "C", 0.0, 10.0, Some(2))
            .unwrap();
        assert_eq!(scheduler.advance(1000.0).len(), 2);
        assert_eq!(scheduler.fired_count("capped"), 2);
    }

    #[test]
    fn badge_manager_clamps_and_totals() {
        let mut badges = BadgeManager3::new();
        assert_eq!(badges.increment("mail"), 1);
        assert_eq!(badges.increment("mail"), 2);
        assert_eq!(badges.increment("chat"), 1);
        assert_eq!(badges.total(), 3);
        assert_eq!(badges.decrement("mail"), 1);
        assert_eq!(badges.decrement("mail"), 0);
        assert_eq!(badges.decrement("mail"), 0);
        badges.set("alerts", 5);
        assert_eq!(badges.total(), 6);
        assert_eq!(
            badges.categories(),
            vec!["alerts".to_string(), "chat".to_string(), "mail".to_string()]
        );
        badges.clear("alerts");
        assert_eq!(badges.total(), 1);
        badges.clear_all();
        assert_eq!(badges.total(), 0);
    }

    #[test]
    fn peripheral_registry_dedupes_by_strongest_rssi() {
        let mut registry = PeripheralRegistry3::new();
        registry.ingest(&[
            Peripheral {
                id: "p1".to_string(),
                name: "HRM".to_string(),
                rssi: -70,
                services: vec!["180D".to_string()],
            },
            Peripheral {
                id: "p2".to_string(),
                name: "Buds".to_string(),
                rssi: -55,
                services: vec!["180A".to_string()],
            },
        ]);
        registry.ingest(&[Peripheral {
            id: "p1".to_string(),
            name: "HRM".to_string(),
            rssi: -40,
            services: vec!["180D".to_string(), "180F".to_string()],
        }]);
        assert_eq!(registry.count(), 2);
        assert_eq!(registry.seen_count("p1"), 2);
        assert_eq!(registry.strongest().unwrap().id, "p1");
        assert_eq!(registry.strongest().unwrap().rssi, -40);
        let ordered: Vec<&str> = registry.all().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ordered, vec!["p1", "p2"]);
        assert_eq!(registry.with_service("180F").len(), 1);
        assert_eq!(registry.with_service("180D").len(), 1);
        assert!(registry.forget("p2"));
        assert!(!registry.forget("p2"));
        assert_eq!(registry.count(), 1);
    }

    #[test]
    fn connection_queue_processes_in_order() {
        let mut central = CentralManager::new();
        let mut queue = ConnectionQueue3::new();
        queue.enqueue("periph-1");
        queue.enqueue("periph-1");
        queue.enqueue("ghost");
        assert_eq!(queue.pending_count(), 2);

        // Powered off: every attempt fails with the manager's
        // reason.
        let batch = queue.process(&mut central);
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().all(|r| !r.connected));
        assert!(batch[0].error.as_ref().unwrap().contains("not powered on"));
        assert_eq!(queue.pending_count(), 0);

        central.power_on();
        central.scan_for_peripherals().unwrap();
        queue.enqueue("periph-1");
        queue.enqueue("ghost");
        let batch = queue.process(&mut central);
        assert!(batch[0].connected);
        assert!(!batch[1].connected);
        assert!(batch[1].error.as_ref().unwrap().contains("not discovered"));
        assert_eq!(queue.connected_ids(), &["periph-1".to_string()]);
        assert_eq!(queue.failure_count(), 3);
        assert!(central.is_connected("periph-1"));
    }

    #[test]
    fn tag_inventory_dedupes_and_counts_kinds() {
        let mut inventory = TagInventory3::new();
        inventory.ingest(&[
            NfcTag::new(
                &[0x01],
                vec![NdefRecord::text("en", "hello"), NdefRecord::uri("https://a.example")],
            ),
            NfcTag::new(&[0x02], vec![NdefRecord::text("en", "world")]),
        ]);
        // Re-detecting tag 1 replaces its records.
        inventory.ingest(&[NfcTag::new(
            &[0x01],
            vec![NdefRecord::uri("https://b.example")],
        )]);
        assert_eq!(inventory.count(), 2);
        assert_eq!(inventory.total_records(), 2);
        assert_eq!(inventory.tags_with_uri(), vec![vec![0x01]]);
        assert_eq!(
            inventory.record_counts_by_kind(),
            vec![("text", 1), ("uri", 1), ("mime", 0), ("external", 0)]
        );
        let tag = inventory.find(&[0x01]).unwrap();
        assert_eq!(tag.records[0].uri_value().as_deref(), Some("https://b.example"));
        assert!(inventory.find(&[0x09]).is_none());
    }

    #[test]
    fn ndef_builder_validates_limits() {
        let mut builder = NdefMessageBuilder3::new(2, 32);
        assert!(builder.build().is_err());
        assert!(builder.add_text("", "x").is_err());
        assert!(builder.add_uri("").is_err());
        builder.add_text("en", "hi").unwrap();
        builder.add_uri("https://example.com").unwrap();
        assert_eq!(builder.record_count(), 2);
        // text: 1 status + 2 lang + 2 text = 5; uri: 19 bytes.
        assert_eq!(builder.total_payload_bytes(), 24);
        let message = builder.build().unwrap();
        assert_eq!(message.len(), 2);
        assert_eq!(message[0].text_value().as_deref(), Some("hi"));

        builder.add_mime("text/plain", b"more").unwrap();
        let err = builder.build().unwrap_err();
        assert!(err.to_string().contains("record limit"), "got: {err}");

        let mut big = NdefMessageBuilder3::new(4, 8);
        big.add_uri("https://example.com/answer").unwrap();
        let err = big.build().unwrap_err();
        assert!(err.to_string().contains("byte limit"), "got: {err}");
    }
}
