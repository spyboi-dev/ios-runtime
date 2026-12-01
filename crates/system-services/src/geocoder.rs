//! CoreLocation geocoding: `CLGeocoder` and `CLPlacemark`.
//!
//! Milestone 45. The geocoder answers from a canned table of 21
//! world landmarks, so `geocode_address` and `reverse_geocode`
//! are deterministic. A query matches placemarks whose name,
//! locality, or country contains it (case-insensitive); an empty
//! query returns the whole table. `reverse_geocode` returns the
//! nearest placemark within 1 km, or `NotFound`. There is no
//! network lookup: a real geocoder needs one, this one does not.

use crate::regions::distance_meters;
use crate::{Location, ServiceError};

/// One reverse-geocoded result: a named place with its address
/// parts and coordinate. Round 2 adds the street-level parts
/// (`thoroughfare`, `sub_thoroughfare`, `sub_locality`,
/// `sub_administrative_area`, `iso_country_code`) and the water
/// bodies (`ocean`, `inland_water`); the canned table leaves
/// them empty and callers fill in what they know.
#[derive(Debug, Clone, PartialEq)]
pub struct CLPlacemark {
    pub name: String,
    pub thoroughfare: String,
    pub sub_thoroughfare: String,
    pub locality: String,
    pub sub_locality: String,
    pub administrative_area: String,
    pub sub_administrative_area: String,
    pub country: String,
    pub iso_country_code: String,
    pub postal_code: String,
    pub ocean: String,
    pub inland_water: String,
    pub coordinate: Location,
}

impl CLPlacemark {
    pub fn new(
        name: &str,
        locality: &str,
        administrative_area: &str,
        country: &str,
        postal_code: &str,
        latitude: f64,
        longitude: f64,
    ) -> Self {
        Self {
            name: name.to_string(),
            thoroughfare: String::new(),
            sub_thoroughfare: String::new(),
            locality: locality.to_string(),
            sub_locality: String::new(),
            administrative_area: administrative_area.to_string(),
            sub_administrative_area: String::new(),
            country: country.to_string(),
            iso_country_code: String::new(),
            postal_code: postal_code.to_string(),
            ocean: String::new(),
            inland_water: String::new(),
            coordinate: Location {
                latitude,
                longitude,
                altitude: 0.0,
                timestamp: 0.0,
            },
        }
    }

    /// Fill in the street-level parts at once.
    pub fn set_address_parts(
        &mut self,
        thoroughfare: &str,
        sub_thoroughfare: &str,
        sub_locality: &str,
        sub_administrative_area: &str,
        iso_country_code: &str,
    ) {
        self.thoroughfare = thoroughfare.to_string();
        self.sub_thoroughfare = sub_thoroughfare.to_string();
        self.sub_locality = sub_locality.to_string();
        self.sub_administrative_area = sub_administrative_area.to_string();
        self.iso_country_code = iso_country_code.to_string();
    }

    /// The non-empty address parts as (key, value) pairs, in
    /// the order a real address dictionary lists them.
    pub fn address_dictionary(&self) -> Vec<(String, String)> {
        let parts = [
            ("Name", &self.name),
            ("Thoroughfare", &self.thoroughfare),
            ("SubThoroughfare", &self.sub_thoroughfare),
            ("Locality", &self.locality),
            ("SubLocality", &self.sub_locality),
            ("AdministrativeArea", &self.administrative_area),
            ("SubAdministrativeArea", &self.sub_administrative_area),
            ("Country", &self.country),
            ("CountryCode", &self.iso_country_code),
            ("PostalCode", &self.postal_code),
            ("Ocean", &self.ocean),
            ("InlandWater", &self.inland_water),
        ];
        parts
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.to_string(), (*v).clone()))
            .collect()
    }

    /// A one-line address: name, locality, area, postal code,
    /// country.
    pub fn formatted_address(&self) -> String {
        format!(
            "{}, {}, {}, {}, {}",
            self.name, self.locality, self.administrative_area, self.postal_code, self.country
        )
    }
}

/// The canned table: 21 landmarks with real coordinates.
fn canned_placemarks() -> Vec<CLPlacemark> {
    vec![
        CLPlacemark::new("Apple Park", "Cupertino", "CA", "United States", "95014", 37.3349, -122.0090),
        CLPlacemark::new("1 Infinite Loop", "Cupertino", "CA", "United States", "95014", 37.3318, -122.0312),
        CLPlacemark::new("Eiffel Tower", "Paris", "Ile-de-France", "France", "75007", 48.8584, 2.2945),
        CLPlacemark::new("Big Ben", "London", "England", "United Kingdom", "SW1A 0AA", 51.5007, -0.1246),
        CLPlacemark::new("Sydney Opera House", "Sydney", "NSW", "Australia", "2000", -33.8568, 151.2153),
        CLPlacemark::new("Tokyo Tower", "Tokyo", "Tokyo", "Japan", "105-0011", 35.6586, 139.7454),
        CLPlacemark::new("Statue of Liberty", "New York", "NY", "United States", "10004", 40.6892, -74.0445),
        CLPlacemark::new("Golden Gate Bridge", "San Francisco", "CA", "United States", "94129", 37.8199, -122.4783),
        CLPlacemark::new("Colosseum", "Rome", "Lazio", "Italy", "00184", 41.8902, 12.4922),
        CLPlacemark::new("Great Wall", "Beijing", "Beijing", "China", "102112", 40.4319, 116.5704),
        CLPlacemark::new("Taj Mahal", "Agra", "Uttar Pradesh", "India", "282001", 27.1751, 78.0421),
        CLPlacemark::new("Machu Picchu", "Cusco", "Cusco", "Peru", "08680", -13.1631, -72.5450),
        CLPlacemark::new("Pyramids of Giza", "Giza", "Giza", "Egypt", "12511", 29.9792, 31.1342),
        CLPlacemark::new("Brandenburg Gate", "Berlin", "Berlin", "Germany", "10117", 52.5163, 13.3777),
        CLPlacemark::new("Sagrada Familia", "Barcelona", "Catalonia", "Spain", "08013", 41.4036, 2.1744),
        CLPlacemark::new("Burj Khalifa", "Dubai", "Dubai", "United Arab Emirates", "", 25.1972, 55.2744),
        CLPlacemark::new("CN Tower", "Toronto", "ON", "Canada", "M5V 3L9", 43.6426, -79.3871),
        CLPlacemark::new("Christ the Redeemer", "Rio de Janeiro", "RJ", "Brazil", "22241-120", -22.9519, -43.2105),
        CLPlacemark::new("Acropolis", "Athens", "Attica", "Greece", "105 58", 37.9715, 23.7267),
        CLPlacemark::new("Mount Fuji", "Fujiyoshida", "Shizuoka", "Japan", "418-0112", 35.3606, 138.7274),
        CLPlacemark::new("Times Square", "New York", "NY", "United States", "10036", 40.7580, -73.9855),
    ]
}

/// `CLGeocoder` over the canned table.
pub struct CLGeocoder;

impl CLGeocoder {
    pub fn new() -> Self {
        Self
    }

    /// Placemarks matching the query. An empty query returns the
    /// whole table; a query with no match is `NotFound`.
    pub fn geocode_address(&self, query: &str) -> Result<Vec<CLPlacemark>, ServiceError> {
        let query = query.trim().to_lowercase();
        let all = canned_placemarks();
        if query.is_empty() {
            return Ok(all);
        }
        let matches: Vec<CLPlacemark> = all
            .into_iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&query)
                    || p.locality.to_lowercase().contains(&query)
                    || p.country.to_lowercase().contains(&query)
            })
            .collect();
        if matches.is_empty() {
            return Err(ServiceError::NotFound(format!(
                "no placemark matches {query:?}"
            )));
        }
        Ok(matches)
    }

    /// The nearest placemark within 1 km of the location, or
    /// `NotFound` when nothing in the table is that close.
    pub fn reverse_geocode(&self, location: Location) -> Result<CLPlacemark, ServiceError> {
        let mut best: Option<(f64, CLPlacemark)> = None;
        for placemark in canned_placemarks() {
            let distance = distance_meters(location, placemark.coordinate);
            if distance <= 1_000.0
                && best.as_ref().map(|(d, _)| distance < *d).unwrap_or(true)
            {
                best = Some((distance, placemark));
            }
        }
        best.map(|(_, p)| p).ok_or_else(|| {
            ServiceError::NotFound(format!(
                "no placemark within 1 km of {}, {}",
                location.latitude, location.longitude
            ))
        })
    }
}

impl Default for CLGeocoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_returns_all_21_landmarks() {
        let geocoder = CLGeocoder::new();
        let places = geocoder.geocode_address("").unwrap();
        assert_eq!(places.len(), 21);
        assert_eq!(places[0].name, "Apple Park");
        assert_eq!(places[0].locality, "Cupertino");
    }

    #[test]
    fn query_matches_name_locality_or_country() {
        let geocoder = CLGeocoder::new();
        let cupertino = geocoder.geocode_address("cupertino").unwrap();
        assert_eq!(cupertino.len(), 2);
        let japan = geocoder.geocode_address("JAPAN").unwrap();
        assert_eq!(japan.len(), 2);
        assert!(matches!(
            geocoder.geocode_address("nowhere"),
            Err(ServiceError::NotFound(_))
        ));
    }

    #[test]
    fn placemark_address_parts_and_dictionary() {
        let mut place = CLPlacemark::new(
            "Apple Park",
            "Cupertino",
            "CA",
            "United States",
            "95014",
            37.3349,
            -122.0090,
        );
        assert_eq!(place.thoroughfare, "");
        assert_eq!(place.address_dictionary().len(), 5);
        place.set_address_parts("Apple Park Way", "1", "North Cupertino", "", "US");
        place.ocean = String::new();
        place.inland_water = String::new();
        let dict = place.address_dictionary();
        let get = |key: &str| {
            dict.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("Thoroughfare").as_deref(), Some("Apple Park Way"));
        assert_eq!(get("SubThoroughfare").as_deref(), Some("1"));
        assert_eq!(get("SubLocality").as_deref(), Some("North Cupertino"));
        assert_eq!(get("CountryCode").as_deref(), Some("US"));
        assert_eq!(get("Ocean"), None);
        assert_eq!(get("PostalCode").as_deref(), Some("95014"));
    }

    #[test]
    fn reverse_geocode_finds_apple_park() {
        let geocoder = CLGeocoder::new();
        let place = geocoder
            .reverse_geocode(Location {
                latitude: 37.3349,
                longitude: -122.0090,
                altitude: 0.0,
                timestamp: 0.0,
            })
            .unwrap();
        assert_eq!(place.name, "Apple Park");
        assert_eq!(
            place.formatted_address(),
            "Apple Park, Cupertino, CA, 95014, United States"
        );
        assert!(matches!(
            geocoder.reverse_geocode(Location {
                latitude: 0.0,
                longitude: 0.0,
                altitude: 0.0,
                timestamp: 0.0,
            }),
            Err(ServiceError::NotFound(_))
        ));
    }
}
