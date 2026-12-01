//! CoreLocation region monitoring.
//!
//! Milestone 35. A `CLCircularRegion` is a circle on the map;
//! the monitor watches the device location (supplied by the
//! host, like the fixed test coordinate) and reports an enter
//! event when the device crosses into a region and an exit event
//! when it crosses out. Events fire once per crossing: staying
//! inside a region produces no further events. Distances use the
//! haversine formula over WGS84.

use crate::{Location, ServiceError};
use std::collections::{HashMap, HashSet};

/// Earth radius in metres, for haversine distances.
const EARTH_RADIUS_M: f64 = 6_371_000.0;

/// Great-circle distance between two locations, in metres.
pub fn distance_meters(a: Location, b: Location) -> f64 {
    let lat1 = a.latitude.to_radians();
    let lat2 = b.latitude.to_radians();
    let dlat = (b.latitude - a.latitude).to_radians();
    let dlon = (b.longitude - a.longitude).to_radians();
    let h = (dlat / 2.0).sin().powi(2)
        + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

/// A circular geofence: an identifier, a center, and a radius in
/// metres. Radius must be positive.
#[derive(Debug, Clone, PartialEq)]
pub struct CLCircularRegion {
    pub identifier: String,
    pub center: Location,
    pub radius: f64,
}

impl CLCircularRegion {
    pub fn new(identifier: &str, center: Location, radius: f64) -> Result<Self, ServiceError> {
        if radius <= 0.0 {
            return Err(ServiceError::Invalid(format!(
                "region radius must be positive, got {radius}"
            )));
        }
        Ok(Self {
            identifier: identifier.to_string(),
            center,
            radius,
        })
    }

    /// Whether a location is inside the region, boundary included.
    pub fn contains(&self, location: Location) -> bool {
        distance_meters(self.center, location) <= self.radius
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionEventKind {
    DidEnter,
    DidExit,
}

/// One region crossing, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionEvent {
    pub region: String,
    pub kind: RegionEventKind,
}

/// Monitors circular regions against host-supplied locations.
/// Monitoring needs location authorization; the host delivers
/// locations through `update_location`, which is what produces
/// the enter and exit events.
pub struct RegionMonitor {
    authorized: bool,
    regions: HashMap<String, CLCircularRegion>,
    inside: HashSet<String>,
    events: Vec<RegionEvent>,
}

impl RegionMonitor {
    pub fn new() -> Self {
        Self {
            authorized: false,
            regions: HashMap::new(),
            inside: HashSet::new(),
            events: Vec::new(),
        }
    }

    pub fn request_authorization(&mut self) {
        self.authorized = true;
    }

    pub fn is_authorized(&self) -> bool {
        self.authorized
    }

    pub fn start_monitoring(&mut self, region: CLCircularRegion) -> Result<(), ServiceError> {
        if !self.authorized {
            return Err(ServiceError::NotAuthorized(
                "region monitoring needs location authorization".to_string(),
            ));
        }
        self.regions
            .insert(region.identifier.clone(), region);
        Ok(())
    }

    /// Stop monitoring a region. An exit event is not fired for
    /// the stop itself; the region just stops being watched.
    pub fn stop_monitoring(&mut self, identifier: &str) -> Result<(), ServiceError> {
        if self.regions.remove(identifier).is_none() {
            return Err(ServiceError::NotFound(identifier.to_string()));
        }
        self.inside.remove(identifier);
        Ok(())
    }

    pub fn monitored_regions(&self) -> Vec<&CLCircularRegion> {
        let mut regions: Vec<&CLCircularRegion> = self.regions.values().collect();
        regions.sort_by(|a, b| a.identifier.cmp(&b.identifier));
        regions
    }

    /// Deliver a location update. Regions the device just entered
    /// or just left produce one event each, in identifier order.
    pub fn update_location(&mut self, location: Location) {
        let mut ids: Vec<String> = self.regions.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let region = &self.regions[&id];
            let now_inside = region.contains(location);
            let was_inside = self.inside.contains(&id);
            if now_inside && !was_inside {
                self.inside.insert(id.clone());
                self.events.push(RegionEvent {
                    region: id,
                    kind: RegionEventKind::DidEnter,
                });
            } else if !now_inside && was_inside {
                self.inside.remove(&id);
                self.events.push(RegionEvent {
                    region: id,
                    kind: RegionEventKind::DidExit,
                });
            }
        }
    }

    /// Events since the last drain, in the order they fired.
    pub fn take_events(&mut self) -> Vec<RegionEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn is_inside(&self, identifier: &str) -> bool {
        self.inside.contains(identifier)
    }
}

impl Default for RegionMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TEST_LOCATION;

    fn apple_park() -> Location {
        TEST_LOCATION
    }

    fn far_away() -> Location {
        Location {
            latitude: 0.0,
            longitude: 0.0,
            altitude: 0.0,
            timestamp: 0.0,
        }
    }

    #[test]
    fn region_enter_and_exit_fire_once_per_crossing() {
        let mut monitor = RegionMonitor::new();
        let region =
            CLCircularRegion::new("home", apple_park(), 100.0).unwrap();
        assert!(matches!(
            monitor.start_monitoring(region.clone()),
            Err(ServiceError::NotAuthorized(_))
        ));
        monitor.request_authorization();
        monitor.start_monitoring(region).unwrap();
        // Outside: no event.
        monitor.update_location(far_away());
        assert_eq!(monitor.take_events(), vec![]);
        // Entering fires once; staying inside fires nothing.
        monitor.update_location(apple_park());
        assert_eq!(
            monitor.take_events(),
            vec![RegionEvent {
                region: "home".to_string(),
                kind: RegionEventKind::DidEnter,
            }]
        );
        assert!(monitor.is_inside("home"));
        monitor.update_location(apple_park());
        assert_eq!(monitor.take_events(), vec![]);
        // Leaving fires an exit.
        monitor.update_location(far_away());
        assert_eq!(
            monitor.take_events(),
            vec![RegionEvent {
                region: "home".to_string(),
                kind: RegionEventKind::DidExit,
            }]
        );
        assert!(!monitor.is_inside("home"));
    }

    #[test]
    fn region_contains_uses_real_distance() {
        // Apple Park to Cupertino city center is about 3 km.
        let region = CLCircularRegion::new("home", apple_park(), 100.0).unwrap();
        let cupertino = Location {
            latitude: 37.3230,
            longitude: -122.0322,
            altitude: 0.0,
            timestamp: 0.0,
        };
        assert!(!region.contains(cupertino));
        assert!(region.contains(apple_park()));
        assert!(matches!(
            CLCircularRegion::new("bad", apple_park(), 0.0),
            Err(ServiceError::Invalid(_))
        ));
    }

    #[test]
    fn stop_monitoring_removes_region() {
        let mut monitor = RegionMonitor::new();
        monitor.request_authorization();
        monitor
            .start_monitoring(CLCircularRegion::new("home", apple_park(), 100.0).unwrap())
            .unwrap();
        monitor.update_location(apple_park());
        assert_eq!(monitor.take_events().len(), 1);
        monitor.stop_monitoring("home").unwrap();
        assert_eq!(monitor.monitored_regions().len(), 0);
        assert!(matches!(
            monitor.stop_monitoring("home"),
            Err(ServiceError::NotFound(_))
        ));
        monitor.update_location(far_away());
        assert_eq!(monitor.take_events(), vec![]);
    }
}
