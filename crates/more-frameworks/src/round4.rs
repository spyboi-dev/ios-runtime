//! More frameworks round 4: MapKit region math, annotation
//! clustering, tile URL templates and local search; EventKit
//! predicates, reminder statistics and recurrence exceptions;
//! Contacts predicates, groups and vCard; SpriteKit action
//! timelines, a physics world and scene queries; SceneKit
//! traversal, action timing and a physics world; GameCenter
//! leaderboard sets, achievement persistence and a matchmaker
//! queue; CloudKit zones with change tags, query paging and
//! share roles.
//!
//! Milestone 72. MapKit still has no tile or search service
//! behind it: tiles are template strings and local search runs
//! over a canned place table. GameCenter and CloudKit stay in
//! memory, and nothing here touches a network.

use crate::cloudkit::{CKDatabase, CKRecord, CKValue};
use crate::contacts::{CNContact, CNContactStore};
use crate::eventkit::{EKEvent, EKEventStore, EKReminder};
use crate::gamecenter::{GKAchievement, GKScore};
use crate::mapkit::{CLLocationCoordinate2D, MKCoordinateRegion, MKCoordinateSpan, MKPointAnnotation};
use crate::round2::{haversine, EKRecurrenceRule, SCNAction, SCNActionTarget};
use crate::scenekit::{SCNNode, SCNScene, SCNVector3};
use crate::spritekit::{ActionRunner, SKAction, SKPhysicsBody, SKScene, SKSpriteNode};
use crate::FrameworkError;
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------- MapKit

/// True when `coordinate` lies inside `region`, edges included.
/// Longitude wraps: a region centered at 179 with a 4 degree
/// span covers -179.
pub fn region_contains(region: &MKCoordinateRegion, coordinate: CLLocationCoordinate2D) -> bool {
    let half_lat = region.span.latitude_delta / 2.0;
    if (coordinate.latitude - region.center.latitude).abs() > half_lat {
        return false;
    }
    let half_lon = region.span.longitude_delta / 2.0;
    let mut diff = (coordinate.longitude - region.center.longitude).abs();
    if diff > 180.0 {
        diff = 360.0 - diff;
    }
    diff <= half_lon
}

/// The smallest region covering every coordinate, grown by
/// `padding` (0.1 adds ten percent on each side). `None` for an
/// empty input. A single coordinate gets a 0.01 degree span.
pub fn region_fitting(
    coordinates: &[CLLocationCoordinate2D],
    padding: f64,
) -> Option<MKCoordinateRegion> {
    if coordinates.is_empty() {
        return None;
    }
    let mut min_lat = f64::MAX;
    let mut max_lat = f64::MIN;
    let mut min_lon = f64::MAX;
    let mut max_lon = f64::MIN;
    for c in coordinates {
        min_lat = min_lat.min(c.latitude);
        max_lat = max_lat.max(c.latitude);
        min_lon = min_lon.min(c.longitude);
        max_lon = max_lon.max(c.longitude);
    }
    let lat_span = ((max_lat - min_lat) * (1.0 + padding * 2.0)).max(0.01);
    let lon_span = ((max_lon - min_lon) * (1.0 + padding * 2.0)).max(0.01);
    Some(MKCoordinateRegion::new(
        CLLocationCoordinate2D::new((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0),
        MKCoordinateSpan::new(lat_span, lon_span),
    ))
}

/// Ground size of a region in metres: (width, height), measured
/// with the haversine distance across the center.
pub fn region_size_m(region: &MKCoordinateRegion) -> (f64, f64) {
    let half_lat = region.span.latitude_delta / 2.0;
    let half_lon = region.span.longitude_delta / 2.0;
    let west = CLLocationCoordinate2D::new(
        region.center.latitude,
        region.center.longitude - half_lon,
    );
    let east = CLLocationCoordinate2D::new(
        region.center.latitude,
        region.center.longitude + half_lon,
    );
    let south = CLLocationCoordinate2D::new(
        region.center.latitude - half_lat,
        region.center.longitude,
    );
    let north = CLLocationCoordinate2D::new(
        region.center.latitude + half_lat,
        region.center.longitude,
    );
    (haversine(west, east), haversine(south, north))
}

/// A cluster of annotations that fell into one grid cell: the
/// mean coordinate and the member titles in input order.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationCluster4 {
    pub center: CLLocationCoordinate2D,
    pub count: usize,
    pub titles: Vec<String>,
}

/// Group annotations into grid cells of `cell_degrees` on both
/// axes. Clusters come back sorted by count, largest first;
/// ties keep first-seen order.
pub fn cluster_annotations(
    annotations: &[MKPointAnnotation],
    cell_degrees: f64,
) -> Vec<AnnotationCluster4> {
    let cell = if cell_degrees > 0.0 { cell_degrees } else { 1.0 };
    let mut order: Vec<(i64, i64)> = Vec::new();
    let mut cells: HashMap<(i64, i64), Vec<&MKPointAnnotation>> = HashMap::new();
    for annotation in annotations {
        let key = (
            (annotation.coordinate.latitude / cell).floor() as i64,
            (annotation.coordinate.longitude / cell).floor() as i64,
        );
        if !cells.contains_key(&key) {
            order.push(key);
        }
        cells.entry(key).or_default().push(annotation);
    }
    let mut clusters: Vec<AnnotationCluster4> = order
        .iter()
        .map(|key| {
            let members = &cells[key];
            let n = members.len() as f64;
            let center = CLLocationCoordinate2D::new(
                members.iter().map(|a| a.coordinate.latitude).sum::<f64>() / n,
                members.iter().map(|a| a.coordinate.longitude).sum::<f64>() / n,
            );
            AnnotationCluster4 {
                center,
                count: members.len(),
                titles: members
                    .iter()
                    .filter_map(|a| a.title.clone())
                    .collect(),
            }
        })
        .collect();
    clusters.sort_by(|a, b| b.count.cmp(&a.count));
    clusters
}

/// `MKTileOverlayURLTemplate`: a tile URL template with `{x}`,
/// `{y}`, `{z}` and `{s}` (subdomain) placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileTemplate4 {
    pub template: String,
    pub subdomains: Vec<String>,
}

impl TileTemplate4 {
    pub fn new(template: &str) -> Result<Self, FrameworkError> {
        for placeholder in ["{x}", "{y}", "{z}"] {
            if !template.contains(placeholder) {
                return Err(FrameworkError::Invalid(format!(
                    "tile template is missing {placeholder}"
                )));
            }
        }
        Ok(Self {
            template: template.to_string(),
            subdomains: Vec::new(),
        })
    }

    pub fn with_subdomains(mut self, subdomains: &[&str]) -> Self {
        self.subdomains = subdomains.iter().map(|s| s.to_string()).collect();
        self
    }

    /// The URL for tile (x, y) at `zoom`. `{s}` cycles through
    /// the subdomains by (x + y); with none it expands to "".
    pub fn url(&self, x: u32, y: u32, zoom: u32) -> String {
        let subdomain = if self.subdomains.is_empty() {
            ""
        } else {
            &self.subdomains[((x + y) as usize) % self.subdomains.len()]
        };
        self.template
            .replace("{s}", subdomain)
            .replace("{x}", &x.to_string())
            .replace("{y}", &y.to_string())
            .replace("{z}", &zoom.to_string())
    }

    /// Slippy-map tile indices for a coordinate at `zoom`,
    /// clamped to the valid tile range.
    pub fn tile_for_coordinate(&self, coordinate: CLLocationCoordinate2D, zoom: u32) -> (u32, u32) {
        let n = (1u64 << zoom.min(24)) as f64;
        let lon = coordinate.longitude.clamp(-180.0, 180.0);
        let lat = coordinate.latitude.clamp(-85.0511, 85.0511);
        let x = ((lon + 180.0) / 360.0 * n).floor();
        let lat_rad = lat.to_radians();
        let y = ((1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI)
            / 2.0
            * n)
            .floor();
        let max = (n as u32).saturating_sub(1);
        (
            (x as u32).min(max),
            (y as u32).min(max),
        )
    }
}

/// One canned place for local search.
#[derive(Debug, Clone, PartialEq)]
pub struct Place4 {
    pub name: String,
    pub category: String,
    pub coordinate: CLLocationCoordinate2D,
}

/// `MKLocalSearch` over a canned place table: substring match
/// on name or category, optionally restricted to a region,
/// nearest first when a center is given.
#[derive(Debug, Clone, Default)]
pub struct LocalSearch4 {
    places: Vec<Place4>,
}

impl LocalSearch4 {
    /// The canned table: a few Cupertino and San Francisco
    /// places around the fixed test coordinate.
    pub fn canned() -> Self {
        let places = vec![
            Place4 {
                name: "Apple Park".to_string(),
                category: "landmark".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.3349, -122.0090),
            },
            Place4 {
                name: "Apple Park Visitor Center".to_string(),
                category: "landmark".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.3327, -122.0053),
            },
            Place4 {
                name: "Cupertino Library".to_string(),
                category: "library".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.3190, -122.0312),
            },
            Place4 {
                name: "De Anza College".to_string(),
                category: "school".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.3197, -122.0458),
            },
            Place4 {
                name: "Golden Gate Bridge".to_string(),
                category: "landmark".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.8199, -122.4783),
            },
            Place4 {
                name: "Ferry Building".to_string(),
                category: "market".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.7955, -122.3937),
            },
            Place4 {
                name: "Blue Bottle Coffee".to_string(),
                category: "cafe".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.7963, -122.3939),
            },
            Place4 {
                name: "Philz Coffee".to_string(),
                category: "cafe".to_string(),
                coordinate: CLLocationCoordinate2D::new(37.3230, -122.0322),
            },
        ];
        Self { places }
    }

    pub fn add_place(&mut self, place: Place4) {
        self.places.push(place);
    }

    pub fn place_count(&self) -> usize {
        self.places.len()
    }

    /// Places whose name or category contains `query`
    /// (case-insensitive), inside `region` when one is given,
    /// sorted by distance from the region center (or the query
    /// center when no region is given).
    pub fn search(
        &self,
        query: &str,
        region: Option<&MKCoordinateRegion>,
    ) -> Vec<Place4> {
        let needle = query.to_lowercase();
        let mut found: Vec<Place4> = self
            .places
            .iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&needle)
                    || p.category.to_lowercase().contains(&needle)
            })
            .filter(|p| match region {
                Some(r) => region_contains(r, p.coordinate),
                None => true,
            })
            .cloned()
            .collect();
        if let Some(r) = region {
            found.sort_by(|a, b| {
                haversine(r.center, a.coordinate)
                    .partial_cmp(&haversine(r.center, b.coordinate))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        found
    }

    /// The nearest place in `category` to `coordinate`.
    pub fn nearest(&self, coordinate: CLLocationCoordinate2D, category: &str) -> Option<Place4> {
        self.places
            .iter()
            .filter(|p| p.category == category)
            .min_by(|a, b| {
                haversine(coordinate, a.coordinate)
                    .partial_cmp(&haversine(coordinate, b.coordinate))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned()
    }
}

// ---------------------------------------------------------------- EventKit

/// A composable event query: overlap window, calendar filter,
/// and a title substring. All set conditions must hold.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EventPredicate4 {
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub calendar_ids: Vec<String>,
    pub title_contains: Option<String>,
}

impl EventPredicate4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn in_range(mut self, start: f64, end: f64) -> Self {
        self.start = Some(start);
        self.end = Some(end);
        self
    }

    pub fn on_calendars(mut self, calendar_ids: &[&str]) -> Self {
        self.calendar_ids = calendar_ids.iter().map(|s| s.to_string()).collect();
        self
    }

    pub fn title_contains(mut self, needle: &str) -> Self {
        self.title_contains = Some(needle.to_string());
        self
    }

    pub fn matches(&self, event: &EKEvent) -> bool {
        if let (Some(start), Some(end)) = (self.start, self.end) {
            if !(event.start_date < end && event.end_date > start) {
                return false;
            }
        }
        if !self.calendar_ids.is_empty()
            && !self.calendar_ids.iter().any(|id| id == &event.calendar_id)
        {
            return false;
        }
        if let Some(needle) = &self.title_contains {
            if !event
                .title
                .to_lowercase()
                .contains(&needle.to_lowercase())
            {
                return false;
            }
        }
        true
    }

    /// Run the predicate against a store, earliest first.
    pub fn run<'a>(&self, store: &'a EKEventStore) -> Vec<&'a EKEvent> {
        let start = self.start.unwrap_or(f64::MIN / 2.0);
        let end = self.end.unwrap_or(f64::MAX / 2.0);
        let mut events: Vec<&EKEvent> = store
            .events_in_range(start, end)
            .into_iter()
            .filter(|e| self.matches(e))
            .collect();
        events.sort_by(|a, b| {
            a.start_date
                .partial_cmp(&b.start_date)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        events
    }
}

/// Reminder tallies at a caller-supplied `now` (seconds since
/// 1970).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReminderStats4 {
    pub total: usize,
    pub completed: usize,
    pub overdue: usize,
    pub due_within_week: usize,
}

impl ReminderStats4 {
    pub fn of(reminders: &[EKReminder], now: f64) -> Self {
        let mut stats = ReminderStats4 {
            total: reminders.len(),
            completed: 0,
            overdue: 0,
            due_within_week: 0,
        };
        for reminder in reminders {
            if reminder.completed {
                stats.completed += 1;
                continue;
            }
            if let Some(due) = reminder.due_date {
                if due < now {
                    stats.overdue += 1;
                } else if due <= now + 7.0 * 86_400.0 {
                    stats.due_within_week += 1;
                }
            }
        }
        stats
    }

    pub fn completion_rate(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.completed as f64 / self.total as f64
        }
    }
}

/// A recurrence rule with exceptions: occurrence starts to
/// skip, and occurrences moved to a new start.
#[derive(Debug, Clone, PartialEq)]
pub struct RecurrenceExceptions4 {
    pub rule: EKRecurrenceRule,
    pub skipped: HashSet<u64>,
    pub moved: HashMap<u64, f64>,
}

impl RecurrenceExceptions4 {
    pub fn new(rule: EKRecurrenceRule) -> Self {
        Self {
            rule,
            skipped: HashSet::new(),
            moved: HashMap::new(),
        }
    }

    /// Skip the occurrence starting at `start` (exact seconds).
    pub fn skip(&mut self, start: f64) {
        self.skipped.insert(start.to_bits());
    }

    /// Move the occurrence at `from` to start at `to` instead.
    pub fn move_occurrence(&mut self, from: f64, to: f64) {
        self.moved.insert(from.to_bits(), to);
    }

    /// Occurrences from `start`, exceptions applied, sorted.
    /// Moved occurrences keep their slot count: the rule's
    /// count and until still bound the underlying series.
    pub fn occurrences(&self, start: f64, max: usize) -> Vec<f64> {
        let mut out: Vec<f64> = self
            .rule
            .occurrences(start, max + self.skipped.len())
            .into_iter()
            .filter(|occ| !self.skipped.contains(&occ.to_bits()))
            .map(|occ| *self.moved.get(&occ.to_bits()).unwrap_or(&occ))
            .collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        out.truncate(max);
        out
    }
}

// ---------------------------------------------------------------- Contacts

/// One contact filter condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContactPredicate4 {
    NameContains(String),
    EmailDomain(String),
    PhoneSuffix(String),
    HasPhone,
    HasEmail,
}

impl ContactPredicate4 {
    pub fn matches(&self, contact: &CNContact) -> bool {
        match self {
            Self::NameContains(needle) => contact
                .full_name()
                .to_lowercase()
                .contains(&needle.to_lowercase()),
            Self::EmailDomain(domain) => contact
                .email_addresses
                .iter()
                .any(|e| e.to_lowercase().ends_with(&format!("@{}", domain.to_lowercase()))),
            Self::PhoneSuffix(suffix) => contact
                .phone_numbers
                .iter()
                .any(|p| p.replace([' ', '-'], "").ends_with(suffix)),
            Self::HasPhone => !contact.phone_numbers.is_empty(),
            Self::HasEmail => !contact.email_addresses.is_empty(),
        }
    }

    /// Contacts in `store` matching every predicate in
    /// `predicates`, in store order.
    pub fn search<'a>(
        store: &'a CNContactStore,
        predicates: &[ContactPredicate4],
    ) -> Result<Vec<&'a CNContact>, FrameworkError> {
        let all = store.fetch_contacts(None)?;
        Ok(all
            .into_iter()
            .filter(|c| predicates.iter().all(|p| p.matches(c)))
            .collect())
    }
}

/// Named contact groups over a store's contact ids.
#[derive(Debug, Clone, Default)]
pub struct GroupDirectory4 {
    groups: HashMap<String, Vec<String>>,
}

impl GroupDirectory4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_group(&mut self, name: &str) {
        self.groups.entry(name.to_string()).or_default();
    }

    /// Add a contact to a group. The contact must exist in
    /// `store`; adding twice keeps one entry.
    pub fn add_member(
        &mut self,
        store: &CNContactStore,
        group: &str,
        contact_id: &str,
    ) -> Result<(), FrameworkError> {
        if store.contact(contact_id).is_none() {
            return Err(FrameworkError::NotFound(format!(
                "contact {contact_id} not found"
            )));
        }
        let members = self.groups.entry(group.to_string()).or_default();
        if !members.iter().any(|id| id == contact_id) {
            members.push(contact_id.to_string());
        }
        Ok(())
    }

    pub fn remove_member(&mut self, group: &str, contact_id: &str) {
        if let Some(members) = self.groups.get_mut(group) {
            members.retain(|id| id != contact_id);
        }
    }

    pub fn member_ids(&self, group: &str) -> Vec<String> {
        self.groups.get(group).cloned().unwrap_or_default()
    }

    /// Members resolved through `store`; ids the store no
    /// longer has are skipped.
    pub fn members<'a>(&self, store: &'a CNContactStore, group: &str) -> Vec<&'a CNContact> {
        self.member_ids(group)
            .iter()
            .filter_map(|id| store.contact(id))
            .collect()
    }

    pub fn group_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.groups.keys().cloned().collect();
        names.sort();
        names
    }
}

/// Serialize a contact as a vCard 3.0 text block.
pub fn contact_to_vcard(contact: &CNContact) -> String {
    let mut out = String::new();
    out.push_str("BEGIN:VCARD\r\n");
    out.push_str("VERSION:3.0\r\n");
    out.push_str(&format!("FN:{}\r\n", contact.full_name()));
    out.push_str(&format!(
        "N:{};{};;;\r\n",
        contact.family_name, contact.given_name
    ));
    for phone in &contact.phone_numbers {
        out.push_str(&format!("TEL:{phone}\r\n"));
    }
    for email in &contact.email_addresses {
        out.push_str(&format!("EMAIL:{email}\r\n"));
    }
    out.push_str("END:VCARD\r\n");
    out
}

/// Parse the vCard form `contact_to_vcard` writes. The N line
/// wins for the name split; FN is the fallback.
pub fn contact_from_vcard(text: &str) -> Result<CNContact, FrameworkError> {
    if !text.contains("BEGIN:VCARD") || !text.contains("END:VCARD") {
        return Err(FrameworkError::Invalid(
            "vCard is missing BEGIN:VCARD or END:VCARD".to_string(),
        ));
    }
    let mut contact = CNContact::new("", "");
    let mut full_name: Option<String> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(value) = line.strip_prefix("N:") {
            let parts: Vec<&str> = value.split(';').collect();
            if parts.len() >= 2 {
                contact.family_name = parts[0].to_string();
                contact.given_name = parts[1].to_string();
            }
        } else if let Some(value) = line.strip_prefix("FN:") {
            full_name = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("TEL") {
            if let Some((_, number)) = value.split_once(':') {
                contact.phone_numbers.push(number.to_string());
            }
        } else if let Some(value) = line.strip_prefix("EMAIL") {
            if let Some((_, address)) = value.split_once(':') {
                contact.email_addresses.push(address.to_string());
            }
        }
    }
    if contact.given_name.is_empty() && contact.family_name.is_empty() {
        match full_name {
            Some(name) => {
                let mut parts = name.splitn(2, ' ');
                contact.given_name = parts.next().unwrap_or("").to_string();
                contact.family_name = parts.next().unwrap_or("").to_string();
            }
            None => {
                return Err(FrameworkError::Invalid(
                    "vCard has no N or FN line".to_string(),
                ))
            }
        }
    }
    Ok(contact)
}

// ---------------------------------------------------------------- SpriteKit

/// Total seconds an action needs: leaves use their duration,
/// a sequence sums, a group takes the longest, a repeat
/// multiplies.
pub fn action_duration(action: &SKAction) -> f64 {
    match action {
        SKAction::MoveTo { duration, .. }
        | SKAction::MoveBy { duration, .. }
        | SKAction::FadeAlphaTo { duration, .. }
        | SKAction::Wait { duration } => *duration,
        SKAction::Sequence(actions) => actions.iter().map(action_duration).sum(),
        SKAction::Group(actions) => actions
            .iter()
            .map(action_duration)
            .fold(0.0, f64::max),
        SKAction::Repeat { action, count } => action_duration(action) * *count as f64,
    }
}

/// An action run on a caller-driven clock with pause and speed.
/// `advance` moves the clock and steps the underlying runner.
#[derive(Debug)]
pub struct ActionTimeline4 {
    runner: ActionRunner,
    pub total_duration: f64,
    pub speed: f64,
    paused: bool,
    clock: f64,
}

impl ActionTimeline4 {
    pub fn new(action: SKAction, node: &SKSpriteNode) -> Self {
        let total_duration = action_duration(&action);
        Self {
            runner: ActionRunner::new(action, node),
            total_duration,
            speed: 1.0,
            paused: false,
            clock: 0.0,
        }
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn is_done(&self) -> bool {
        self.runner.is_done()
    }

    /// Seconds of action time consumed (pause and speed
    /// applied), capped at the total duration.
    pub fn elapsed(&self) -> f64 {
        self.clock.min(self.total_duration)
    }

    /// Advance by `dt` wall seconds. Returns true while the
    /// action is still running.
    pub fn advance(&mut self, node: &mut SKSpriteNode, dt: f64) -> bool {
        if self.paused {
            return !self.runner.is_done();
        }
        let scaled = dt * self.speed;
        self.clock += scaled;
        self.runner.update(node, scaled)
    }
}

/// A SpriteKit physics world: named bodies with positions,
/// gravity, and a floor at y = 0 with restitution.
#[derive(Debug, Clone)]
pub struct PhysicsWorld4 {
    pub gravity: (f64, f64),
    pub restitution: f64,
    bodies: Vec<(String, SKPhysicsBody, (f64, f64))>,
}

impl PhysicsWorld4 {
    pub fn new(gravity: (f64, f64)) -> Self {
        Self {
            gravity,
            restitution: 0.5,
            bodies: Vec::new(),
        }
    }

    pub fn add_body(&mut self, name: &str, body: SKPhysicsBody, position: (f64, f64)) {
        self.bodies.push((name.to_string(), body, position));
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    pub fn position_of(&self, name: &str) -> Option<(f64, f64)> {
        self.bodies
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, _, p)| *p)
    }

    pub fn velocity_of(&self, name: &str) -> Option<(f64, f64)> {
        self.bodies
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, b, _)| b.velocity)
    }

    /// Apply an impulse to a named body. Unknown names are a
    /// typed error.
    pub fn impulse(&mut self, name: &str, dx: f64, dy: f64) -> Result<(), FrameworkError> {
        match self.bodies.iter_mut().find(|(n, _, _)| n == name) {
            Some((_, body, _)) => {
                body.apply_impulse(dx, dy);
                Ok(())
            }
            None => Err(FrameworkError::NotFound(format!(
                "physics body {name} not found"
            ))),
        }
    }

    /// Step every dynamic body by `dt`: gravity, integrate,
    /// then bounce off the floor at y = 0.
    pub fn step(&mut self, dt: f64) {
        for (_, body, position) in &mut self.bodies {
            if !body.is_dynamic {
                continue;
            }
            if body.affected_by_gravity {
                body.velocity.0 += self.gravity.0 * dt;
                body.velocity.1 += self.gravity.1 * dt;
            }
            position.0 += body.velocity.0 * dt;
            position.1 += body.velocity.1 * dt;
            if position.1 < 0.0 {
                position.1 = 0.0;
                body.velocity.1 = -body.velocity.1 * self.restitution;
            }
        }
    }
}

/// Scene node queries over `SKScene::children`.
pub struct SceneQuery4;

impl SceneQuery4 {
    pub fn nodes_named<'a>(scene: &'a SKScene, name: &str) -> Vec<&'a SKSpriteNode> {
        scene
            .children
            .iter()
            .filter(|n| n.name.as_deref() == Some(name))
            .collect()
    }

    /// Nodes whose position lies in the rect (x, y, w, h),
    /// edges included.
    pub fn nodes_in_rect<'a>(
        scene: &'a SKScene,
        rect: (f64, f64, f64, f64),
    ) -> Vec<&'a SKSpriteNode> {
        let (x, y, w, h) = rect;
        scene
            .children
            .iter()
            .filter(|n| {
                n.position.0 >= x
                    && n.position.0 <= x + w
                    && n.position.1 >= y
                    && n.position.1 <= y + h
            })
            .collect()
    }

    /// The node nearest to `point`, by straight-line distance.
    pub fn nearest_node<'a>(
        scene: &'a SKScene,
        point: (f64, f64),
    ) -> Option<&'a SKSpriteNode> {
        scene.children.iter().min_by(|a, b| {
            let da = (a.position.0 - point.0).powi(2) + (a.position.1 - point.1).powi(2);
            let db = (b.position.0 - point.0).powi(2) + (b.position.1 - point.1).powi(2);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    /// Nodes sorted front to back (highest z first).
    pub fn front_to_back<'a>(scene: &'a SKScene) -> Vec<&'a SKSpriteNode> {
        let mut nodes: Vec<&SKSpriteNode> = scene.children.iter().collect();
        nodes.sort_by(|a, b| {
            b.z_position
                .partial_cmp(&a.z_position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        nodes
    }
}

// ---------------------------------------------------------------- SceneKit

/// Scene graph traversal over an `SCNScene`.
pub struct SceneTraversal4;

impl SceneTraversal4 {
    /// (name, depth) for every node, root first at depth 0.
    /// Unnamed nodes report "".
    pub fn preorder(scene: &SCNScene) -> Vec<(String, usize)> {
        fn walk(node: &SCNNode, depth: usize, out: &mut Vec<(String, usize)>) {
            out.push((node.name.clone().unwrap_or_default(), depth));
            for child in &node.children {
                walk(child, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        walk(&scene.root_node, 0, &mut out);
        out
    }

    pub fn node_count(scene: &SCNScene) -> usize {
        Self::preorder(scene).len()
    }

    pub fn max_depth(scene: &SCNScene) -> usize {
        Self::preorder(scene)
            .iter()
            .map(|(_, d)| *d)
            .max()
            .unwrap_or(0)
    }

    /// Names of nodes carrying geometry, in preorder.
    pub fn nodes_with_geometry(scene: &SCNScene) -> Vec<String> {
        fn walk(node: &SCNNode, out: &mut Vec<String>) {
            if node.geometry.is_some() {
                out.push(node.name.clone().unwrap_or_default());
            }
            for child in &node.children {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        walk(&scene.root_node, &mut out);
        out
    }

    /// The name path from the root to `name`, root first.
    /// `None` when no node carries that name.
    pub fn path_to(scene: &SCNScene, name: &str) -> Option<Vec<String>> {
        fn walk(node: &SCNNode, name: &str, path: &mut Vec<String>) -> bool {
            path.push(node.name.clone().unwrap_or_default());
            if node.name.as_deref() == Some(name) {
                return true;
            }
            for child in &node.children {
                if walk(child, name, path) {
                    return true;
                }
            }
            path.pop();
            false
        }
        let mut path = Vec::new();
        if walk(&scene.root_node, name, &mut path) {
            Some(path)
        } else {
            None
        }
    }
}

/// One timed SceneKit action: sample the target state at any
/// time by interpolating from the start state.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedAction4 {
    pub action: SCNAction,
    pub duration: f64,
}

impl TimedAction4 {
    pub fn new(action: SCNAction) -> Self {
        let duration = match action {
            SCNAction::MoveBy { duration, .. }
            | SCNAction::RotateBy { duration, .. }
            | SCNAction::FadeTo { duration, .. }
            | SCNAction::Wait { duration } => duration as f64,
        };
        Self { action, duration }
    }

    /// The target state at `t` seconds into the action,
    /// starting from `start`. MoveBy and RotateBy interpolate
    /// their deltas; FadeTo interpolates toward its opacity.
    pub fn sample(&self, start: &SCNActionTarget, t: f64) -> SCNActionTarget {
        let f = if self.duration <= 0.0 {
            1.0
        } else {
            (t / self.duration).clamp(0.0, 1.0) as f32
        };
        let mut out = start.clone();
        match self.action {
            SCNAction::MoveBy { dx, dy, dz, .. } => {
                out.position.0 += dx * f;
                out.position.1 += dy * f;
                out.position.2 += dz * f;
            }
            SCNAction::RotateBy { angle, .. } => {
                out.rotation += angle * f;
            }
            SCNAction::FadeTo { opacity, .. } => {
                out.opacity = start.opacity + (opacity.clamp(0.0, 1.0) - start.opacity) * f;
            }
            SCNAction::Wait { .. } => {}
        }
        out
    }
}

/// A sequence of timed actions sampled as one timeline.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionSequence4 {
    pub actions: Vec<TimedAction4>,
}

impl ActionSequence4 {
    pub fn new(actions: Vec<SCNAction>) -> Self {
        Self {
            actions: actions.into_iter().map(TimedAction4::new).collect(),
        }
    }

    pub fn total_duration(&self) -> f64 {
        self.actions.iter().map(|a| a.duration).sum()
    }

    /// The target state at `t` seconds into the sequence.
    pub fn sample(&self, start: &SCNActionTarget, t: f64) -> SCNActionTarget {
        let mut state = start.clone();
        let mut remaining = t;
        for timed in &self.actions {
            if remaining >= timed.duration {
                state = timed.sample(&state, timed.duration);
                remaining -= timed.duration;
            } else {
                state = timed.sample(&state, remaining.max(0.0));
                break;
            }
        }
        state
    }
}

/// A SceneKit physics world: named bodies with positions,
/// gravity, and a ground plane at y = 0.
#[derive(Debug, Clone)]
pub struct SCNPhysicsWorld4 {
    pub gravity: SCNVector3,
    bodies: Vec<(String, SCNVector3, SCNVector3, f32)>,
}

impl SCNPhysicsWorld4 {
    pub fn new() -> Self {
        Self {
            gravity: SCNVector3::new(0.0, -9.8, 0.0),
            bodies: Vec::new(),
        }
    }

    pub fn add_body(&mut self, name: &str, position: SCNVector3, mass: f32) {
        self.bodies
            .push((name.to_string(), position, SCNVector3::zero(), mass));
    }

    pub fn position_of(&self, name: &str) -> Option<SCNVector3> {
        self.bodies
            .iter()
            .find(|(n, _, _, _)| n == name)
            .map(|(_, p, _, _)| *p)
    }

    /// Set a body's velocity directly.
    pub fn set_velocity(
        &mut self,
        name: &str,
        velocity: SCNVector3,
    ) -> Result<(), FrameworkError> {
        match self.bodies.iter_mut().find(|(n, _, _, _)| n == name) {
            Some((_, _, v, _)) => {
                *v = velocity;
                Ok(())
            }
            None => Err(FrameworkError::NotFound(format!(
                "physics body {name} not found"
            ))),
        }
    }

    /// Step by `dt`: gravity, integrate, rest on the ground
    /// plane (y clamped at 0, downward velocity cancelled).
    pub fn step(&mut self, dt: f32) {
        for (_, position, velocity, mass) in &mut self.bodies {
            if *mass <= 0.0 {
                continue;
            }
            velocity.x += self.gravity.x * dt;
            velocity.y += self.gravity.y * dt;
            velocity.z += self.gravity.z * dt;
            position.x += velocity.x * dt;
            position.y += velocity.y * dt;
            position.z += velocity.z * dt;
            if position.y < 0.0 {
                position.y = 0.0;
                if velocity.y < 0.0 {
                    velocity.y = 0.0;
                }
            }
        }
    }
}

impl Default for SCNPhysicsWorld4 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- GameCenter

/// A set of leaderboards, each with an accepted score range.
/// A player's best score per board is kept.
#[derive(Debug, Clone, Default)]
pub struct LeaderboardSet4 {
    boards: HashMap<String, (i64, i64)>,
    best: HashMap<(String, String), GKScore>,
}

impl LeaderboardSet4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_board(&mut self, leaderboard_id: &str, min_score: i64, max_score: i64) {
        self.boards
            .insert(leaderboard_id.to_string(), (min_score, max_score));
    }

    /// Submit a score. Unknown boards and out-of-range values
    /// are typed errors; a lower score than the player's best
    /// is accepted but does not replace it.
    pub fn submit(
        &mut self,
        leaderboard_id: &str,
        player_id: &str,
        value: i64,
        date: f64,
    ) -> Result<(), FrameworkError> {
        let (min, max) = self.boards.get(leaderboard_id).ok_or_else(|| {
            FrameworkError::NotFound(format!("leaderboard {leaderboard_id} not found"))
        })?;
        if value < *min || value > *max {
            return Err(FrameworkError::Invalid(format!(
                "score {value} outside {min}..={max} for {leaderboard_id}"
            )));
        }
        let key = (leaderboard_id.to_string(), player_id.to_string());
        let replace = match self.best.get(&key) {
            Some(existing) => value > existing.value,
            None => true,
        };
        if replace {
            self.best.insert(
                key,
                GKScore {
                    player_id: player_id.to_string(),
                    value,
                    date,
                    leaderboard_id: leaderboard_id.to_string(),
                },
            );
        }
        Ok(())
    }

    /// Top `n` best scores on a board, highest first.
    pub fn top(&self, leaderboard_id: &str, n: usize) -> Vec<&GKScore> {
        let mut scores: Vec<&GKScore> = self
            .best
            .values()
            .filter(|s| s.leaderboard_id == leaderboard_id)
            .collect();
        scores.sort_by(|a, b| b.value.cmp(&a.value).then(a.player_id.cmp(&b.player_id)));
        scores.truncate(n);
        scores
    }

    /// 1-based rank of a player on a board; ties share a rank.
    pub fn rank_of(&self, leaderboard_id: &str, player_id: &str) -> Option<usize> {
        let mine = self
            .best
            .get(&(leaderboard_id.to_string(), player_id.to_string()))?;
        let ahead = self
            .best
            .values()
            .filter(|s| s.leaderboard_id == leaderboard_id && s.value > mine.value)
            .count();
        Some(ahead + 1)
    }

    /// Share of players on the board at or below this player,
    /// 0.0 to 1.0.
    pub fn percentile_of(&self, leaderboard_id: &str, player_id: &str) -> Option<f64> {
        let mine = self
            .best
            .get(&(leaderboard_id.to_string(), player_id.to_string()))?;
        let total = self
            .best
            .values()
            .filter(|s| s.leaderboard_id == leaderboard_id)
            .count();
        let at_or_below = self
            .best
            .values()
            .filter(|s| s.leaderboard_id == leaderboard_id && s.value <= mine.value)
            .count();
        Some(at_or_below as f64 / total as f64)
    }
}

/// Achievement progress with a text persistence round-trip:
/// one `id percent` line per achievement, sorted by id.
#[derive(Debug, Clone, Default)]
pub struct AchievementStore4 {
    achievements: HashMap<String, GKAchievement>,
}

impl AchievementStore4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Report progress. Percent clamps to 0..=100 and never
    /// goes backwards; 100 completes the achievement.
    pub fn report(&mut self, id: &str, percent: f64) -> &GKAchievement {
        let entry = self
            .achievements
            .entry(id.to_string())
            .or_insert_with(|| GKAchievement {
                id: id.to_string(),
                percent_complete: 0.0,
                completed: false,
            });
        entry.percent_complete = entry
            .percent_complete
            .max(percent.clamp(0.0, 100.0));
        entry.completed = entry.percent_complete >= 100.0;
        entry
    }

    pub fn achievement(&self, id: &str) -> Option<&GKAchievement> {
        self.achievements.get(id)
    }

    pub fn completed_count(&self) -> usize {
        self.achievements.values().filter(|a| a.completed).count()
    }

    pub fn save(&self) -> String {
        let mut ids: Vec<&String> = self.achievements.keys().collect();
        ids.sort();
        let mut out = String::new();
        for id in ids {
            let a = &self.achievements[id];
            out.push_str(&format!("{} {}\n", a.id, a.percent_complete));
        }
        out
    }

    pub fn load(text: &str) -> Result<Self, FrameworkError> {
        let mut store = Self::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let (id, percent) = line.rsplit_once(' ').ok_or_else(|| {
                FrameworkError::Invalid(format!("bad achievement line: {line}"))
            })?;
            let percent: f64 = percent.parse().map_err(|_| {
                FrameworkError::Invalid(format!("bad achievement percent: {line}"))
            })?;
            store.report(id, percent);
        }
        Ok(store)
    }
}

/// A matchmaker queue: players wait with a skill rating;
/// `form_match` takes the closest-rated group that fits the
/// spread, oldest first within the group.
#[derive(Debug, Clone, Default)]
pub struct MatchmakerQueue4 {
    waiting: Vec<(String, i64, f64)>,
}

impl MatchmakerQueue4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, player_id: &str, rating: i64, now: f64) {
        if !self.waiting.iter().any(|(p, _, _)| p == player_id) {
            self.waiting.push((player_id.to_string(), rating, now));
        }
    }

    pub fn waiting_count(&self) -> usize {
        self.waiting.len()
    }

    /// Drop players waiting since before `now - timeout`.
    /// Returns how many were dropped.
    pub fn expire(&mut self, now: f64, timeout: f64) -> usize {
        let before = self.waiting.len();
        self.waiting.retain(|(_, _, since)| now - since <= timeout);
        before - self.waiting.len()
    }

    /// Form a match of `players` whose ratings span at most
    /// `max_spread`, choosing the tightest window. Matched
    /// players leave the queue.
    pub fn form_match(&mut self, players: usize, max_spread: i64) -> Option<Vec<String>> {
        if players == 0 || self.waiting.len() < players {
            return None;
        }
        let mut by_rating: Vec<usize> = (0..self.waiting.len()).collect();
        by_rating.sort_by_key(|&i| self.waiting[i].1);
        let mut best: Option<(i64, Vec<usize>)> = None;
        for start in 0..=by_rating.len() - players {
            let window = &by_rating[start..start + players];
            let low = self.waiting[window[0]].1;
            let high = self.waiting[window[players - 1]].1;
            let spread = high - low;
            if spread <= max_spread {
                let better = match &best {
                    Some((best_spread, _)) => spread < *best_spread,
                    None => true,
                };
                if better {
                    best = Some((spread, window.to_vec()));
                }
            }
        }
        let (_, chosen) = best?;
        let mut matched: Vec<String> = chosen
            .iter()
            .map(|&i| self.waiting[i].0.clone())
            .collect();
        matched.sort();
        let chosen_set: HashSet<usize> = chosen.into_iter().collect();
        let mut kept = Vec::new();
        for (i, entry) in self.waiting.drain(..).enumerate() {
            if !chosen_set.contains(&i) {
                kept.push(entry);
            }
        }
        self.waiting = kept;
        Some(matched)
    }
}

// ---------------------------------------------------------------- CloudKit

/// Record zones with change tags: every save or delete bumps
/// the zone tag and records which record changed, so a client
/// can ask what changed since a tag it saw.
#[derive(Debug, Clone, Default)]
pub struct ZoneStore4 {
    tags: HashMap<String, u64>,
    changes: HashMap<String, Vec<(u64, String)>>,
    records: HashMap<String, CKRecord>,
}

impl ZoneStore4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Save a record into a zone; returns the new zone tag.
    pub fn save(&mut self, zone_id: &str, record: CKRecord) -> u64 {
        let tag = self.tags.entry(zone_id.to_string()).or_insert(0);
        *tag += 1;
        let tag = *tag;
        self.changes
            .entry(zone_id.to_string())
            .or_default()
            .push((tag, record.id.clone()));
        self.records.insert(record.id.clone(), record);
        tag
    }

    /// Delete a record from a zone; returns the new zone tag.
    pub fn delete(&mut self, zone_id: &str, record_id: &str) -> u64 {
        let tag = self.tags.entry(zone_id.to_string()).or_insert(0);
        *tag += 1;
        let tag = *tag;
        self.changes
            .entry(zone_id.to_string())
            .or_default()
            .push((tag, record_id.to_string()));
        self.records.remove(record_id);
        tag
    }

    pub fn current_tag(&self, zone_id: &str) -> u64 {
        self.tags.get(zone_id).copied().unwrap_or(0)
    }

    /// Record ids changed in the zone after `tag`, in change
    /// order, each id once (its latest change).
    pub fn changes_since(&self, zone_id: &str, tag: u64) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        if let Some(changes) = self.changes.get(zone_id) {
            for (change_tag, record_id) in changes.iter().rev() {
                if *change_tag > tag && !seen.contains(record_id) {
                    seen.push(record_id.clone());
                }
            }
        }
        seen.reverse();
        seen
    }

    pub fn record(&self, record_id: &str) -> Option<&CKRecord> {
        self.records.get(record_id)
    }
}

/// A paged CloudKit query: page through records of one type,
/// optionally filtered by one field equality, with an opaque
/// cursor between pages.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryPager4 {
    pub record_type: String,
    pub field: Option<(String, CKValue)>,
    pub page_size: usize,
}

impl QueryPager4 {
    pub fn new(record_type: &str, page_size: usize) -> Self {
        Self {
            record_type: record_type.to_string(),
            field: None,
            page_size: page_size.max(1),
        }
    }

    pub fn with_field(mut self, field: &str, value: CKValue) -> Self {
        self.field = Some((field.to_string(), value));
        self
    }

    fn matching<'a>(&self, db: &'a CKDatabase) -> Result<Vec<&'a CKRecord>, FrameworkError> {
        let mut records = db.query(&self.record_type)?;
        if let Some((field, value)) = &self.field {
            records.retain(|r| r.get(field) == Some(value));
        }
        records.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(records)
    }

    /// One page plus the cursor for the next, or `None` at the
    /// end. Pass `None` as the cursor for the first page.
    pub fn page<'a>(
        &self,
        db: &'a CKDatabase,
        cursor: Option<&str>,
    ) -> Result<(Vec<&'a CKRecord>, Option<String>), FrameworkError> {
        let offset: usize = match cursor {
            None => 0,
            Some(text) => text.parse().map_err(|_| {
                FrameworkError::Invalid(format!("bad query cursor: {text}"))
            })?,
        };
        let records = self.matching(db)?;
        let page: Vec<&CKRecord> = records
            .iter()
            .skip(offset)
            .take(self.page_size)
            .copied()
            .collect();
        let next = offset + page.len();
        let next_cursor = if next < records.len() {
            Some(next.to_string())
        } else {
            None
        };
        Ok((page, next_cursor))
    }

    pub fn total(&self, db: &CKDatabase) -> Result<usize, FrameworkError> {
        Ok(self.matching(db)?.len())
    }
}

/// A participant's role on a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareRole4 {
    Owner,
    ReadWrite,
    ReadOnly,
}

/// A share with role-carrying participants. The owner cannot
/// be removed or demoted.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareManager4 {
    pub record_id: String,
    participants: HashMap<String, ShareRole4>,
}

impl ShareManager4 {
    pub fn new(record_id: &str, owner: &str) -> Self {
        let mut participants = HashMap::new();
        participants.insert(owner.to_string(), ShareRole4::Owner);
        Self {
            record_id: record_id.to_string(),
            participants,
        }
    }

    pub fn add_participant(&mut self, user: &str, role: ShareRole4) -> Result<(), FrameworkError> {
        if self.participants.get(user) == Some(&ShareRole4::Owner) && role != ShareRole4::Owner {
            return Err(FrameworkError::Invalid(
                "the owner cannot be demoted".to_string(),
            ));
        }
        self.participants.insert(user.to_string(), role);
        Ok(())
    }

    pub fn remove_participant(&mut self, user: &str) -> Result<(), FrameworkError> {
        match self.participants.get(user) {
            Some(ShareRole4::Owner) => Err(FrameworkError::Invalid(
                "the owner cannot be removed".to_string(),
            )),
            Some(_) => {
                self.participants.remove(user);
                Ok(())
            }
            None => Err(FrameworkError::NotFound(format!(
                "participant {user} not found"
            ))),
        }
    }

    pub fn role_of(&self, user: &str) -> Option<ShareRole4> {
        self.participants.get(user).copied()
    }

    pub fn can_write(&self, user: &str) -> bool {
        matches!(
            self.role_of(user),
            Some(ShareRole4::Owner) | Some(ShareRole4::ReadWrite)
        )
    }

    pub fn participant_count(&self) -> usize {
        self.participants.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eventkit::EKCalendar;
    use crate::round2::EKRecurrenceFrequency;
    use crate::scenekit::SCNGeometry;

    fn authorized_event_store() -> EKEventStore {
        let mut store = EKEventStore::new();
        store.request_access();
        store.add_calendar(EKCalendar::new("work", "Work"));
        store.add_calendar(EKCalendar::new("home", "Home"));
        store
    }

    fn event(title: &str, start: f64, end: f64, calendar: &str) -> EKEvent {
        EKEvent {
            id: String::new(),
            title: title.to_string(),
            start_date: start,
            end_date: end,
            calendar_id: calendar.to_string(),
            notes: None,
            location: None,
        }
    }

    #[test]
    fn region_contains_fitting_and_size() {
        let region = MKCoordinateRegion::new(
            CLLocationCoordinate2D::new(37.3349, -122.0090),
            MKCoordinateSpan::new(0.1, 0.1),
        );
        assert!(region_contains(
            &region,
            CLLocationCoordinate2D::new(37.3349, -122.0090)
        ));
        assert!(!region_contains(
            &region,
            CLLocationCoordinate2D::new(37.8199, -122.4783)
        ));
        // Longitude wrap across the antimeridian.
        let wrap = MKCoordinateRegion::new(
            CLLocationCoordinate2D::new(0.0, 179.0),
            MKCoordinateSpan::new(2.0, 4.0),
        );
        assert!(region_contains(
            &wrap,
            CLLocationCoordinate2D::new(0.0, -179.5)
        ));

        let fitted = region_fitting(
            &[
                CLLocationCoordinate2D::new(37.0, -122.0),
                CLLocationCoordinate2D::new(38.0, -121.0),
            ],
            0.0,
        )
        .unwrap();
        assert_eq!(fitted.center.latitude, 37.5);
        assert_eq!(fitted.center.longitude, -121.5);
        assert_eq!(fitted.span.latitude_delta, 1.0);
        assert!(region_fitting(&[], 0.1).is_none());

        let (width, height) = region_size_m(&region);
        // 0.1 degrees of latitude is about 11.1 km.
        assert!(height > 10_500.0 && height < 11_700.0, "height {height}");
        assert!(width > 8_000.0 && width < width + 1.0 && width < 11_700.0);
    }

    #[test]
    fn clustering_groups_by_grid_cell() {
        let mut annotations = Vec::new();
        for i in 0..21 {
            // 21 annotations in one 0.01-degree cell near Apple Park.
            annotations.push(
                MKPointAnnotation::new(CLLocationCoordinate2D::new(
                    37.334 + i as f64 * 0.0001,
                    -122.009 + i as f64 * 0.0001,
                ))
                .with_title(&format!("pin {i}")),
            );
        }
        annotations.push(MKPointAnnotation::new(CLLocationCoordinate2D::new(
            37.8199, -122.4783,
        )));
        let clusters = cluster_annotations(&annotations, 0.01);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].count, 21);
        assert_eq!(clusters[0].titles.len(), 21);
        assert_eq!(clusters[1].count, 1);
        assert!((clusters[0].center.latitude - 37.335).abs() < 0.001);
    }

    #[test]
    fn tile_template_substitution_and_tile_math() {
        let template =
            TileTemplate4::new("https://{s}.tiles.example/{z}/{x}/{y}.png")
                .unwrap()
                .with_subdomains(&["a", "b", "c"]);
        assert_eq!(
            template.url(10, 11, 5),
            "https://a.tiles.example/5/10/11.png"
        );
        assert_eq!(
            template.url(12, 11, 5),
            "https://c.tiles.example/5/12/11.png"
        );
        assert!(TileTemplate4::new("https://tiles.example/{z}/{x}.png").is_err());

        // Zoom 0 is a single tile; the test coordinate at zoom 1
        // is in the south-west tile.
        assert_eq!(
            template.tile_for_coordinate(CLLocationCoordinate2D::new(37.3349, -122.0090), 0),
            (0, 0)
        );
        let (x, y) = template.tile_for_coordinate(CLLocationCoordinate2D::new(0.0, 0.0), 1);
        assert_eq!((x, y), (1, 1));
    }

    #[test]
    fn local_search_over_canned_places() {
        let search = LocalSearch4::canned();
        assert_eq!(search.place_count(), 8);
        let cafes = search.search("cafe", None);
        assert_eq!(cafes.len(), 2);
        let region = MKCoordinateRegion::new(
            CLLocationCoordinate2D::new(37.3349, -122.0090),
            MKCoordinateSpan::new(0.1, 0.1),
        );
        let landmarks = search.search("landmark", Some(&region));
        assert_eq!(landmarks.len(), 2);
        assert_eq!(landmarks[0].name, "Apple Park");
        let nearest = search
            .nearest(CLLocationCoordinate2D::new(37.3349, -122.0090), "cafe")
            .unwrap();
        assert_eq!(nearest.name, "Philz Coffee");
    }

    #[test]
    fn event_predicate_filters_range_calendar_and_title() {
        let mut store = authorized_event_store();
        store
            .save_event(event("Standup", 100.0, 200.0, "work"))
            .unwrap();
        store
            .save_event(event("Lunch", 300.0, 400.0, "home"))
            .unwrap();
        store
            .save_event(event("Standup retro", 500.0, 600.0, "work"))
            .unwrap();

        let predicate = EventPredicate4::new()
            .in_range(0.0, 1000.0)
            .on_calendars(&["work"])
            .title_contains("standup");
        let found = predicate.run(&store);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "Standup");
        assert_eq!(found[1].title, "Standup retro");

        let all = EventPredicate4::new().run(&store);
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn reminder_stats_count_states() {
        let now = 1_000_000.0;
        let reminders = vec![
            EKReminder {
                id: "r1".to_string(),
                title: "done".to_string(),
                due_date: Some(now - 100.0),
                completed: true,
                calendar_id: "home".to_string(),
            },
            EKReminder {
                id: "r2".to_string(),
                title: "late".to_string(),
                due_date: Some(now - 50.0),
                completed: false,
                calendar_id: "home".to_string(),
            },
            EKReminder {
                id: "r3".to_string(),
                title: "soon".to_string(),
                due_date: Some(now + 86_400.0),
                completed: false,
                calendar_id: "home".to_string(),
            },
            EKReminder {
                id: "r4".to_string(),
                title: "someday".to_string(),
                due_date: None,
                completed: false,
                calendar_id: "home".to_string(),
            },
        ];
        let stats = ReminderStats4::of(&reminders, now);
        assert_eq!(stats.total, 4);
        assert_eq!(stats.completed, 1);
        assert_eq!(stats.overdue, 1);
        assert_eq!(stats.due_within_week, 1);
        assert_eq!(stats.completion_rate(), 0.25);
    }

    #[test]
    fn recurrence_exceptions_skip_and_move() {
        let rule = EKRecurrenceRule::new(EKRecurrenceFrequency::Weekly).with_count(4);
        let mut exceptions = RecurrenceExceptions4::new(rule);
        let week = 7.0 * 86_400.0;
        exceptions.skip(week);
        exceptions.move_occurrence(2.0 * week, 2.0 * week + 3_600.0);
        let occurrences = exceptions.occurrences(0.0, 10);
        assert_eq!(occurrences, vec![0.0, 2.0 * week + 3_600.0, 3.0 * week]);
    }

    #[test]
    fn contact_predicates_groups_and_vcard_round_trip() {
        let mut store = CNContactStore::new();
        store.request_access();
        let mut ada = CNContact::new("Ada", "Lovelace");
        ada.email_addresses.push("ada@example.com".to_string());
        ada.phone_numbers.push("+1 555-0100".to_string());
        let ada_id = store.save_contact(ada).unwrap();
        let mut alan = CNContact::new("Alan", "Turing");
        alan.email_addresses.push("alan@other.org".to_string());
        store.save_contact(alan).unwrap();

        let by_domain = ContactPredicate4::search(
            &store,
            &[ContactPredicate4::EmailDomain("example.com".to_string())],
        )
        .unwrap();
        assert_eq!(by_domain.len(), 1);
        assert_eq!(by_domain[0].given_name, "Ada");
        let by_suffix = ContactPredicate4::search(
            &store,
            &[ContactPredicate4::PhoneSuffix("0100".to_string())],
        )
        .unwrap();
        assert_eq!(by_suffix.len(), 1);
        let with_email =
            ContactPredicate4::search(&store, &[ContactPredicate4::HasEmail]).unwrap();
        assert_eq!(with_email.len(), 2);

        let mut groups = GroupDirectory4::new();
        groups.add_member(&store, "team", &ada_id).unwrap();
        assert!(groups.add_member(&store, "team", "nope").is_err());
        assert_eq!(groups.members(&store, "team").len(), 1);
        groups.remove_member("team", &ada_id);
        assert_eq!(groups.members(&store, "team").len(), 0);

        let saved = store.contact(&ada_id).unwrap().clone();
        let vcard = contact_to_vcard(&saved);
        assert!(vcard.contains("FN:Ada Lovelace"));
        let parsed = contact_from_vcard(&vcard).unwrap();
        assert_eq!(parsed.given_name, "Ada");
        assert_eq!(parsed.family_name, "Lovelace");
        assert_eq!(parsed.email_addresses, vec!["ada@example.com".to_string()]);
        assert_eq!(parsed.phone_numbers, vec!["+1 555-0100".to_string()]);
        assert!(contact_from_vcard("not a card").is_err());
    }

    #[test]
    fn action_duration_and_timeline_pause_and_speed() {
        let sequence = SKAction::Sequence(vec![
            SKAction::MoveBy {
                dx: 10.0,
                dy: 0.0,
                duration: 2.0,
            },
            SKAction::Wait { duration: 1.0 },
        ]);
        assert_eq!(action_duration(&sequence), 3.0);
        let group = SKAction::Group(vec![
            SKAction::Wait { duration: 1.0 },
            SKAction::Wait { duration: 4.0 },
        ]);
        assert_eq!(action_duration(&group), 4.0);

        let mut node = SKSpriteNode::new((255, 0, 0, 255), (10.0, 10.0));
        let mut timeline = ActionTimeline4::new(sequence, &node);
        timeline.pause();
        assert!(timeline.advance(&mut node, 1.0));
        assert_eq!(node.position.0, 0.0);
        timeline.resume();
        timeline.speed = 2.0;
        timeline.advance(&mut node, 0.5);
        assert_eq!(timeline.elapsed(), 1.0);
        assert!(node.position.0 > 0.0 && node.position.0 < 10.0);
    }

    #[test]
    fn physics_world_gravity_floor_and_impulse() {
        let mut world = PhysicsWorld4::new((0.0, -10.0));
        world.add_body("ball", SKPhysicsBody::new(2.0), (0.0, 10.0));
        world.step(1.0);
        // v = -10 after 1s; y = 10 - 10 = 0, on the floor.
        assert_eq!(world.position_of("ball"), Some((0.0, 0.0)));
        world.step(0.1);
        // Fell below, clamped, bounced at half restitution.
        assert_eq!(world.position_of("ball"), Some((0.0, 0.0)));
        let (_, vy) = world.velocity_of("ball").unwrap();
        assert!(vy > 0.0, "velocity {vy}");
        world.impulse("ball", 4.0, 0.0).unwrap();
        assert_eq!(world.velocity_of("ball").unwrap().0, 2.0);
        assert!(world.impulse("ghost", 1.0, 1.0).is_err());
    }

    #[test]
    fn scene_queries_find_nodes() {
        let mut scene = SKScene::new((400.0, 400.0));
        let mut a = SKSpriteNode::new((255, 0, 0, 255), (10.0, 10.0)).with_name("hero");
        a.position = (10.0, 10.0);
        a.z_position = 1.0;
        let mut b = SKSpriteNode::new((0, 255, 0, 255), (10.0, 10.0)).with_name("hero");
        b.position = (100.0, 100.0);
        b.z_position = 5.0;
        scene.add_child(a);
        scene.add_child(b);
        assert_eq!(SceneQuery4::nodes_named(&scene, "hero").len(), 2);
        assert_eq!(
            SceneQuery4::nodes_in_rect(&scene, (0.0, 0.0, 50.0, 50.0)).len(),
            1
        );
        let nearest = SceneQuery4::nearest_node(&scene, (90.0, 90.0)).unwrap();
        assert_eq!(nearest.position, (100.0, 100.0));
        let front = SceneQuery4::front_to_back(&scene);
        assert_eq!(front[0].z_position, 5.0);
    }

    #[test]
    fn scene_traversal_and_paths() {
        let mut scene = SCNScene::new();
        scene.root_node.name = Some("root".to_string());
        let mut arm = SCNNode::with_name("arm");
        arm.geometry = Some(SCNGeometry::Box {
            width: 1.0,
            height: 1.0,
            length: 1.0,
        });
        let hand = SCNNode::with_name("hand");
        arm.add_child(hand);
        scene.root_node.add_child(arm);
        scene.root_node.add_child(SCNNode::with_name("leg"));

        assert_eq!(SceneTraversal4::node_count(&scene), 4);
        assert_eq!(SceneTraversal4::max_depth(&scene), 2);
        assert_eq!(
            SceneTraversal4::path_to(&scene, "hand").unwrap(),
            vec!["root".to_string(), "arm".to_string(), "hand".to_string()]
        );
        assert!(SceneTraversal4::path_to(&scene, "tail").is_none());
        assert_eq!(
            SceneTraversal4::nodes_with_geometry(&scene),
            vec!["arm".to_string()]
        );
    }

    #[test]
    fn scenekit_action_timing_and_physics() {
        let sequence = ActionSequence4::new(vec![
            SCNAction::MoveBy {
                dx: 10.0,
                dy: 0.0,
                dz: 0.0,
                duration: 2.0,
            },
            SCNAction::FadeTo {
                opacity: 0.0,
                duration: 1.0,
            },
        ]);
        assert_eq!(sequence.total_duration(), 3.0);
        let start = SCNActionTarget::new();
        let halfway = sequence.sample(&start, 1.0);
        assert_eq!(halfway.position.0, 5.0);
        assert_eq!(halfway.opacity, 1.0);
        let fading = sequence.sample(&start, 2.5);
        assert_eq!(fading.position.0, 10.0);
        assert_eq!(fading.opacity, 0.5);

        let mut world = SCNPhysicsWorld4::new();
        world.add_body("crate", SCNVector3::new(0.0, 4.9, 0.0), 1.0);
        world.step(1.0);
        let pos = world.position_of("crate").unwrap();
        assert_eq!(pos.y, 0.0);
        world.set_velocity("crate", SCNVector3::new(2.0, 0.0, 0.0)).unwrap();
        world.step(0.5);
        assert_eq!(world.position_of("crate").unwrap().x, 1.0);
        assert!(world.set_velocity("ghost", SCNVector3::zero()).is_err());
    }

    #[test]
    fn leaderboard_set_ranges_ranks_and_percentiles() {
        let mut boards = LeaderboardSet4::new();
        boards.add_board("high", 0, 1000);
        boards.submit("high", "ada", 500, 1.0).unwrap();
        boards.submit("high", "alan", 700, 2.0).unwrap();
        boards.submit("high", "grace", 700, 3.0).unwrap();
        // A lower resubmission keeps the best.
        boards.submit("high", "ada", 100, 4.0).unwrap();
        assert!(boards.submit("high", "ada", 2000, 5.0).is_err());
        assert!(boards.submit("missing", "ada", 10, 5.0).is_err());
        let top = boards.top("high", 2);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].value, 700);
        assert_eq!(boards.rank_of("high", "ada"), Some(3));
        assert_eq!(boards.rank_of("high", "alan"), Some(1));
        assert_eq!(boards.percentile_of("high", "alan"), Some(1.0));
        assert!(boards.percentile_of("high", "ada").unwrap() < 0.5);
    }

    #[test]
    fn achievement_store_persistence_round_trip() {
        let mut store = AchievementStore4::new();
        store.report("first-steps", 40.0);
        store.report("first-steps", 25.0);
        assert_eq!(
            store.achievement("first-steps").unwrap().percent_complete,
            40.0
        );
        store.report("marathon", 150.0);
        assert!(store.achievement("marathon").unwrap().completed);
        assert_eq!(store.completed_count(), 1);
        let saved = store.save();
        let loaded = AchievementStore4::load(&saved).unwrap();
        assert_eq!(
            loaded.achievement("first-steps").unwrap().percent_complete,
            40.0
        );
        assert!(loaded.achievement("marathon").unwrap().completed);
        assert!(AchievementStore4::load("broken line here").is_err());
    }

    #[test]
    fn matchmaker_queue_forms_tight_matches_and_expires() {
        let mut queue = MatchmakerQueue4::new();
        queue.enqueue("ada", 1500, 0.0);
        queue.enqueue("alan", 1520, 1.0);
        queue.enqueue("grace", 1490, 2.0);
        queue.enqueue("edsger", 900, 3.0);
        let matched = queue.form_match(3, 50).unwrap();
        assert_eq!(matched, vec!["ada", "alan", "grace"]);
        assert_eq!(queue.waiting_count(), 1);
        assert!(queue.form_match(3, 50).is_none());
        assert_eq!(queue.expire(100.0, 60.0), 1);
        assert_eq!(queue.waiting_count(), 0);
    }

    #[test]
    fn zone_store_change_tags_track_saves_and_deletes() {
        let mut zones = ZoneStore4::new();
        let mut note = CKRecord::new("Note", "n1");
        note.set("title", CKValue::Str("hello".to_string()));
        let tag1 = zones.save("notes", note);
        let tag2 = zones.save("notes", CKRecord::new("Note", "n2"));
        assert_eq!((tag1, tag2), (1, 2));
        assert_eq!(zones.current_tag("notes"), 2);
        assert_eq!(zones.changes_since("notes", 0), vec!["n1", "n2"]);
        assert_eq!(zones.changes_since("notes", 1), vec!["n2"]);
        zones.delete("notes", "n1");
        assert_eq!(zones.changes_since("notes", 2), vec!["n1"]);
        assert!(zones.record("n1").is_none());
        assert!(zones.record("n2").is_some());
    }

    #[test]
    fn query_pager_walks_pages_with_cursor() {
        let mut db = CKDatabase::new();
        db.set_network_available(true);
        for i in 0..5 {
            let mut record = CKRecord::new("Note", &format!("n{i}"));
            record.set(
                "kind",
                CKValue::Str(if i % 2 == 0 { "a" } else { "b" }.to_string()),
            );
            db.save_record(record).unwrap();
        }
        let pager = QueryPager4::new("Note", 2);
        assert_eq!(pager.total(&db).unwrap(), 5);
        let (page1, cursor) = pager.page(&db, None).unwrap();
        assert_eq!(page1.len(), 2);
        let (page2, cursor) = pager.page(&db, cursor.as_deref()).unwrap();
        assert_eq!(page2.len(), 2);
        let (page3, cursor) = pager.page(&db, cursor.as_deref()).unwrap();
        assert_eq!(page3.len(), 1);
        assert!(cursor.is_none());
        assert!(pager.page(&db, Some("junk")).is_err());

        let filtered = QueryPager4::new("Note", 10).with_field("kind", CKValue::Str("a".to_string()));
        assert_eq!(filtered.total(&db).unwrap(), 3);
    }

    #[test]
    fn share_roles_protect_the_owner() {
        let mut share = ShareManager4::new("n1", "ada");
        share.add_participant("alan", ShareRole4::ReadWrite).unwrap();
        share.add_participant("grace", ShareRole4::ReadOnly).unwrap();
        assert!(share.can_write("ada"));
        assert!(share.can_write("alan"));
        assert!(!share.can_write("grace"));
        assert!(!share.can_write("edsger"));
        assert!(share.remove_participant("ada").is_err());
        assert!(share.add_participant("ada", ShareRole4::ReadOnly).is_err());
        share.remove_participant("grace").unwrap();
        assert_eq!(share.participant_count(), 2);
        assert!(share.remove_participant("grace").is_err());
    }
}
