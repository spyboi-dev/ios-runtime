//! MapKit: MKMapView, annotations, region, user location.
//!
//! The user location is a fixed test coordinate (Apple Park,
//! Cupertino) until a host location provider is wired in; the
//! docs say so. Regions are clamped to valid latitude and
//! longitude ranges.

use crate::FrameworkError;

/// A geographic coordinate in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CLLocationCoordinate2D {
    pub latitude: f64,
    pub longitude: f64,
}

impl CLLocationCoordinate2D {
    pub fn new(latitude: f64, longitude: f64) -> Self {
        Self {
            latitude,
            longitude,
        }
    }

    pub fn is_valid(&self) -> bool {
        (-90.0..=90.0).contains(&self.latitude) && (-180.0..=180.0).contains(&self.longitude)
    }
}

/// The fixed test coordinate, Apple Park, Cupertino.
pub const TEST_COORDINATE: CLLocationCoordinate2D = CLLocationCoordinate2D {
    latitude: 37.3349,
    longitude: -122.0090,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MKCoordinateSpan {
    pub latitude_delta: f64,
    pub longitude_delta: f64,
}

impl MKCoordinateSpan {
    pub fn new(latitude_delta: f64, longitude_delta: f64) -> Self {
        Self {
            latitude_delta,
            longitude_delta,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MKCoordinateRegion {
    pub center: CLLocationCoordinate2D,
    pub span: MKCoordinateSpan,
}

impl MKCoordinateRegion {
    pub fn new(center: CLLocationCoordinate2D, span: MKCoordinateSpan) -> Self {
        Self { center, span }
    }

    /// Clamp the center to valid latitude/longitude and the span
    /// deltas to (0, 180].
    pub fn clamped(&self) -> Self {
        Self {
            center: CLLocationCoordinate2D {
                latitude: self.center.latitude.clamp(-90.0, 90.0),
                longitude: self.center.longitude.clamp(-180.0, 180.0),
            },
            span: MKCoordinateSpan {
                latitude_delta: self.span.latitude_delta.clamp(0.0, 180.0),
                longitude_delta: self.span.longitude_delta.clamp(0.0, 180.0),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MKMapType {
    Standard,
    Satellite,
    Hybrid,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MKPointAnnotation {
    pub coordinate: CLLocationCoordinate2D,
    pub title: Option<String>,
    pub subtitle: Option<String>,
}

impl MKPointAnnotation {
    pub fn new(coordinate: CLLocationCoordinate2D) -> Self {
        Self {
            coordinate,
            title: None,
            subtitle: None,
        }
    }

    pub fn with_title(mut self, title: &str) -> Self {
        self.title = Some(title.to_string());
        self
    }
}

/// `MKMapView`. Annotations are kept in insertion order.
#[derive(Debug)]
pub struct MKMapView {
    region: MKCoordinateRegion,
    annotations: Vec<MKPointAnnotation>,
    shows_user_location: bool,
    map_type: MKMapType,
}

impl Default for MKMapView {
    fn default() -> Self {
        Self::new()
    }
}

impl MKMapView {
    pub fn new() -> Self {
        Self {
            region: MKCoordinateRegion::new(
                TEST_COORDINATE,
                MKCoordinateSpan::new(0.1, 0.1),
            ),
            annotations: Vec::new(),
            shows_user_location: false,
            map_type: MKMapType::Standard,
        }
    }

    pub fn region(&self) -> MKCoordinateRegion {
        self.region
    }

    pub fn set_region(&mut self, region: MKCoordinateRegion) {
        self.region = region.clamped();
    }

    pub fn add_annotation(&mut self, annotation: MKPointAnnotation) {
        self.annotations.push(annotation);
    }

    pub fn remove_annotation(&mut self, index: usize) -> Result<MKPointAnnotation, FrameworkError> {
        if index >= self.annotations.len() {
            return Err(FrameworkError::NotFound(format!(
                "annotation index {index} out of range"
            )));
        }
        Ok(self.annotations.remove(index))
    }

    pub fn annotations(&self) -> &[MKPointAnnotation] {
        &self.annotations
    }

    pub fn annotation_count(&self) -> usize {
        self.annotations.len()
    }

    pub fn set_shows_user_location(&mut self, show: bool) {
        self.shows_user_location = show;
    }

    pub fn shows_user_location(&self) -> bool {
        self.shows_user_location
    }

    /// The user location, when shown. Fixed test coordinate until
    /// a host location provider is wired in.
    pub fn user_location(&self) -> Option<CLLocationCoordinate2D> {
        if self.shows_user_location {
            Some(TEST_COORDINATE)
        } else {
            None
        }
    }

    pub fn map_type(&self) -> MKMapType {
        self.map_type
    }

    pub fn set_map_type(&mut self, map_type: MKMapType) {
        self.map_type = map_type;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_region_is_apple_park() {
        let map = MKMapView::new();
        assert_eq!(map.region().center, TEST_COORDINATE);
        assert_eq!(map.annotation_count(), 0);
        assert_eq!(map.user_location(), None);
        assert_eq!(map.map_type(), MKMapType::Standard);
    }

    #[test]
    fn annotations_add_and_remove_in_order() {
        let mut map = MKMapView::new();
        map.add_annotation(
            MKPointAnnotation::new(CLLocationCoordinate2D::new(37.3349, -122.0090))
                .with_title("Apple Park"),
        );
        map.add_annotation(MKPointAnnotation::new(CLLocationCoordinate2D::new(
            37.7749, -122.4194,
        )));
        assert_eq!(map.annotation_count(), 2);
        assert_eq!(
            map.annotations()[0].title.as_deref(),
            Some("Apple Park")
        );
        let removed = map.remove_annotation(0).unwrap();
        assert_eq!(removed.title.as_deref(), Some("Apple Park"));
        assert_eq!(map.annotation_count(), 1);
        assert!(map.remove_annotation(5).is_err());
    }

    #[test]
    fn set_region_clamps_latitude_and_longitude() {
        let mut map = MKMapView::new();
        map.set_region(MKCoordinateRegion::new(
            CLLocationCoordinate2D::new(120.0, 400.0),
            MKCoordinateSpan::new(500.0, -5.0),
        ));
        assert_eq!(map.region().center.latitude, 90.0);
        assert_eq!(map.region().center.longitude, 180.0);
        assert_eq!(map.region().span.latitude_delta, 180.0);
        assert_eq!(map.region().span.longitude_delta, 0.0);
    }

    #[test]
    fn user_location_appears_when_shown() {
        let mut map = MKMapView::new();
        map.set_shows_user_location(true);
        assert_eq!(map.user_location(), Some(TEST_COORDINATE));
        map.set_shows_user_location(false);
        assert_eq!(map.user_location(), None);
    }

    #[test]
    fn coordinate_validity() {
        assert!(CLLocationCoordinate2D::new(0.0, 0.0).is_valid());
        assert!(!CLLocationCoordinate2D::new(91.0, 0.0).is_valid());
        assert!(!CLLocationCoordinate2D::new(0.0, 181.0).is_valid());
    }
}
