//! More frameworks round 3: map directions and tiles, geofences,
//! event and reminder queries, contact search and groups, SpriteKit
//! particles and scene management, SceneKit hit testing, GameCenter
//! matchmaking and leaderboards, and CloudKit sync helpers.
//!
//! Milestone 64. MapKit has no tiles or routing service behind
//! it: directions are straight-line steps over the haversine
//! distance, and tile URLs are template strings. GameCenter and
//! CloudKit stay in memory, and nothing here touches a network.

use crate::cloudkit::{CKDatabase, CKRecord};
use crate::contacts::{CNContact, CNContactStore};
use crate::eventkit::{EKEvent, EKEventStore, EKReminder};
use crate::gamecenter::{GKGameCenter, GKLeaderboard, GKScore};
use crate::mapkit::{CLLocationCoordinate2D, MKMapView, MKPointAnnotation};
use crate::round2::haversine;
use crate::scenekit::{SCNNode, SCNScene, SCNVector3};
use crate::spritekit::SKSpriteNode;
use crate::FrameworkError;
use std::collections::HashMap;

/// A straight-line route between two coordinates: the haversine
/// distance plus evenly spaced waypoints.
#[derive(Debug, Clone, PartialEq)]
pub struct MapRoute {
    pub from: CLLocationCoordinate2D,
    pub to: CLLocationCoordinate2D,
    pub distance_m: f64,
    pub waypoints: Vec<CLLocationCoordinate2D>,
}

impl MapRoute {
    /// Build a route with `steps` intermediate waypoints.
    pub fn new(from: CLLocationCoordinate2D, to: CLLocationCoordinate2D, steps: usize) -> Self {
        // `haversine` returns metres.
        let distance_m = haversine(from, to);
        let mut waypoints = Vec::with_capacity(steps + 2);
        waypoints.push(from);
        for i in 1..=steps {
            let t = i as f64 / (steps + 1) as f64;
            waypoints.push(CLLocationCoordinate2D::new(
                from.latitude + (to.latitude - from.latitude) * t,
                from.longitude + (to.longitude - from.longitude) * t,
            ));
        }
        waypoints.push(to);
        Self {
            from,
            to,
            distance_m,
            waypoints,
        }
    }

    pub fn distance_km(&self) -> f64 {
        self.distance_m / 1000.0
    }

    /// Estimated travel time in minutes at `speed_kmh`.
    pub fn estimated_minutes(&self, speed_kmh: f64) -> f64 {
        if speed_kmh <= 0.0 {
            return f64::INFINITY;
        }
        self.distance_km() / speed_kmh * 60.0
    }
}

/// A tile overlay: a URL template with `{x}`, `{y}`, `{z}`
/// placeholders, as `MKTileOverlay` takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct TileOverlay {
    pub url_template: String,
    pub min_zoom: u32,
    pub max_zoom: u32,
}

impl TileOverlay {
    pub fn new(url_template: &str, min_zoom: u32, max_zoom: u32) -> Self {
        Self {
            url_template: url_template.to_string(),
            min_zoom,
            max_zoom,
        }
    }

    /// The tile URL, or an error when the zoom is outside the
    /// overlay's range.
    pub fn url_for_tile(&self, x: u32, y: u32, z: u32) -> Result<String, FrameworkError> {
        if z < self.min_zoom || z > self.max_zoom {
            return Err(FrameworkError::Invalid(format!(
                "zoom {z} is outside {}-{}",
                self.min_zoom, self.max_zoom
            )));
        }
        Ok(self
            .url_template
            .replace("{x}", &x.to_string())
            .replace("{y}", &y.to_string())
            .replace("{z}", &z.to_string()))
    }

    /// Tiles in the whole world at zoom `z`: 4^z.
    pub fn tile_count_for_zoom(z: u32) -> u64 {
        4u64.pow(z)
    }
}

/// One circular geofence.
#[derive(Debug, Clone, PartialEq)]
pub struct Geofence {
    pub id: String,
    pub center: CLLocationCoordinate2D,
    pub radius_m: f64,
}

/// Enter/exit events from pushing locations through a set of
/// geofences.
#[derive(Debug, Default)]
pub struct GeofenceSet {
    fences: Vec<Geofence>,
    inside: HashMap<String, bool>,
    events: Vec<String>,
}

impl GeofenceSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, fence: Geofence) {
        self.inside.insert(fence.id.clone(), false);
        self.fences.push(fence);
    }

    /// Push a location. Returns the fence ids entered or exited
    /// at this location, as `"enter:<id>"` / `"exit:<id>"`.
    pub fn push_location(&mut self, location: CLLocationCoordinate2D) -> Vec<String> {
        let mut fired = Vec::new();
        for fence in &self.fences {
            let now_inside = haversine(location, fence.center) <= fence.radius_m;
            let was_inside = *self.inside.get(&fence.id).unwrap_or(&false);
            if now_inside && !was_inside {
                fired.push(format!("enter:{}", fence.id));
            } else if !now_inside && was_inside {
                fired.push(format!("exit:{}", fence.id));
            }
            self.inside.insert(fence.id.clone(), now_inside);
        }
        self.events.extend(fired.iter().cloned());
        fired
    }

    pub fn is_inside(&self, fence_id: &str) -> bool {
        *self.inside.get(fence_id).unwrap_or(&false)
    }

    pub fn events(&self) -> &[String] {
        &self.events
    }
}

/// Title search and per-day / per-calendar counts over an
/// `EKEventStore`.
pub struct EventSearch;

impl EventSearch {
    /// Events whose title contains `query`, case-insensitive.
    pub fn search_by_title<'a>(store: &'a EKEventStore, query: &str) -> Vec<&'a EKEvent> {
        let query = query.to_lowercase();
        store
            .events_in_range(f64::MIN, f64::MAX)
            .into_iter()
            .filter(|e| e.title.to_lowercase().contains(&query))
            .collect()
    }

    /// Events starting on the UTC day that starts at
    /// `day_start_unix`.
    pub fn events_on_day<'a>(store: &'a EKEventStore, day_start_unix: f64) -> Vec<&'a EKEvent> {
        store.events_in_range(day_start_unix, day_start_unix + 86_400.0)
    }

    /// Event counts per calendar id.
    pub fn count_by_calendar(store: &EKEventStore) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for event in store.events_in_range(f64::MIN, f64::MAX) {
            *counts.entry(event.calendar_id.clone()).or_insert(0) += 1;
        }
        counts
    }
}

/// Pending, completed, and overdue reminders from a store.
pub struct ReminderList;

impl ReminderList {
    pub fn pending(store: &EKEventStore) -> Vec<&EKReminder> {
        store.reminders().iter().filter(|r| !r.completed).collect()
    }

    pub fn completed(store: &EKEventStore) -> Vec<&EKReminder> {
        store.reminders().iter().filter(|r| r.completed).collect()
    }

    /// Pending reminders whose due date has passed at `now`.
    pub fn overdue(store: &EKEventStore, now: f64) -> Vec<&EKReminder> {
        store
            .reminders()
            .iter()
            .filter(|r| !r.completed && r.due_date.map_or(false, |d| d < now))
            .collect()
    }
}

/// Search across name, email, and phone, over the contacts a
/// store already holds.
pub struct ContactSearch;

impl ContactSearch {
    /// Contacts whose full name, any email, or any phone number
    /// contains `query`, case-insensitive.
    pub fn search<'a>(
        store: &'a CNContactStore,
        query: &str,
    ) -> Result<Vec<&'a CNContact>, FrameworkError> {
        let query = query.to_lowercase();
        let all = store.fetch_contacts(None)?;
        Ok(all
            .into_iter()
            .filter(|c| {
                c.full_name().to_lowercase().contains(&query)
                    || c.email_addresses
                        .iter()
                        .any(|e| e.to_lowercase().contains(&query))
                    || c.phone_numbers.iter().any(|p| p.contains(&query))
            })
            .collect())
    }
}

/// A named group of contact ids, resolved against a store.
#[derive(Debug, Default)]
pub struct ContactGroup {
    pub name: String,
    member_ids: Vec<String>,
}

impl ContactGroup {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            member_ids: Vec::new(),
        }
    }

    /// Add a contact id. Duplicates are ignored.
    pub fn add(&mut self, contact_id: &str) {
        if !self.member_ids.iter().any(|id| id == contact_id) {
            self.member_ids.push(contact_id.to_string());
        }
    }

    pub fn remove(&mut self, contact_id: &str) -> bool {
        let before = self.member_ids.len();
        self.member_ids.retain(|id| id != contact_id);
        self.member_ids.len() < before
    }

    pub fn member_count(&self) -> usize {
        self.member_ids.len()
    }

    /// The member contacts that still exist in the store.
    pub fn members<'a>(&self, store: &'a CNContactStore) -> Vec<&'a CNContact> {
        self.member_ids
            .iter()
            .filter_map(|id| store.contact(id))
            .collect()
    }
}

/// One particle: position, velocity, and remaining life.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Particle {
    pub position: (f64, f64),
    pub velocity: (f64, f64),
    pub life_s: f64,
}

/// A burst of particles under gravity, stepped on the
/// caller-driven clock. Dead particles drop out of the list.
#[derive(Debug, Default)]
pub struct ParticleBurst {
    particles: Vec<Particle>,
    gravity: f64,
}

impl ParticleBurst {
    pub fn new(gravity: f64) -> Self {
        Self {
            particles: Vec::new(),
            gravity,
        }
    }

    pub fn spawn(&mut self, particle: Particle) {
        self.particles.push(particle);
    }

    /// Spawn `n` particles from one point with evenly spread
    /// directions and the same speed and life.
    pub fn spawn_radial(&mut self, at: (f64, f64), n: usize, speed: f64, life_s: f64) {
        for i in 0..n {
            let angle = 2.0 * std::f64::consts::PI * i as f64 / n.max(1) as f64;
            self.particles.push(Particle {
                position: at,
                velocity: (angle.cos() * speed, angle.sin() * speed),
                life_s,
            });
        }
    }

    /// Step the burst by `dt` seconds. Returns how many
    /// particles died in this step.
    pub fn update(&mut self, dt: f64) -> usize {
        for particle in self.particles.iter_mut() {
            particle.velocity.1 -= self.gravity * dt;
            particle.position.0 += particle.velocity.0 * dt;
            particle.position.1 += particle.velocity.1 * dt;
            particle.life_s -= dt;
        }
        let before = self.particles.len();
        self.particles.retain(|p| p.life_s > 0.0);
        before - self.particles.len()
    }

    pub fn alive_count(&self) -> usize {
        self.particles.len()
    }

    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }
}

/// Scene transitions and a present log over `SKSpriteNode`
/// scenes identified by name.
#[derive(Debug, Default)]
pub struct SceneManager {
    current: Option<String>,
    log: Vec<String>,
    present_count: usize,
}

impl SceneManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Present a scene, recording the transition.
    pub fn present(&mut self, scene_name: &str, transition: &str) {
        self.log.push(format!(
            "{} -> {scene_name} via {transition}",
            self.current.clone().unwrap_or_else(|| "(none)".to_string())
        ));
        self.current = Some(scene_name.to_string());
        self.present_count += 1;
    }

    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub fn present_count(&self) -> usize {
        self.present_count
    }

    pub fn transition_log(&self) -> &[String] {
        &self.log
    }
}

/// Ray/sphere hit testing over named spheres in a scene.
#[derive(Debug, Default)]
pub struct HitTester {
    spheres: Vec<(String, SCNVector3, f32)>,
}

impl HitTester {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a sphere by name, center, and radius.
    pub fn add_sphere(&mut self, name: &str, center: SCNVector3, radius: f32) {
        self.spheres.push((name.to_string(), center, radius));
    }

    /// The nearest sphere the ray hits, if any. The ray
    /// direction does not need to be normalized.
    pub fn hit(&self, origin: SCNVector3, direction: SCNVector3) -> Option<String> {
        let dir = normalize(direction)?;
        let mut best: Option<(f32, String)> = None;
        for (name, center, radius) in &self.spheres {
            let oc = (
                center.x - origin.x,
                center.y - origin.y,
                center.z - origin.z,
            );
            let tca = oc.0 * dir.0 + oc.1 * dir.1 + oc.2 * dir.2;
            if tca < 0.0 {
                continue;
            }
            let d2 = oc.0 * oc.0 + oc.1 * oc.1 + oc.2 * oc.2 - tca * tca;
            let r2 = radius * radius;
            if d2 > r2 {
                continue;
            }
            let t = tca - (r2 - d2).sqrt();
            if best.as_ref().map_or(true, |(bt, _)| t < *bt) {
                best = Some((t, name.clone()));
            }
        }
        best.map(|(_, name)| name)
    }
}

fn normalize(v: SCNVector3) -> Option<(f32, f32, f32)> {
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if len == 0.0 {
        None
    } else {
        Some((v.x / len, v.y / len, v.z / len))
    }
}

/// Find matches and rank players across several leaderboards.
#[derive(Debug, Default)]
pub struct LeaderboardSet {
    boards: HashMap<String, GKLeaderboard>,
}

impl LeaderboardSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_board(&mut self, board: GKLeaderboard) {
        self.boards.insert(board.id.clone(), board);
    }

    /// Submit a score to one board, creating it when missing.
    pub fn submit(&mut self, board_id: &str, score: GKScore) {
        self.boards
            .entry(board_id.to_string())
            .or_insert_with(|| GKLeaderboard::new(board_id, board_id))
            .scores
            .push(score);
    }

    /// The rank of `player_id` on one board, 1-based. Ties share
    /// the rank of the first score with that value.
    pub fn rank(&self, board_id: &str, player_id: &str) -> Option<usize> {
        let board = self.boards.get(board_id)?;
        let ranked = board.top_scores(usize::MAX);
        let value = ranked
            .iter()
            .find(|s| s.player_id == player_id)?
            .value;
        ranked.iter().position(|s| s.value == value).map(|i| i + 1)
    }

    pub fn top(&self, board_id: &str, n: usize) -> Vec<&GKScore> {
        self.boards
            .get(board_id)
            .map(|b| b.top_scores(n))
            .unwrap_or_default()
    }
}

/// Matchmaking: fill a match with generated player ids.
pub struct Matchmaker;

impl Matchmaker {
    /// Player ids `player-1` through `player-n`.
    pub fn find_match(player_count: usize) -> Vec<String> {
        (1..=player_count)
            .map(|i| format!("player-{i}"))
            .collect()
    }
}

/// Achievement progress over a `GKGameCenter`.
pub struct AchievementProgress;

impl AchievementProgress {
    /// Report progress; 100 percent completes the achievement.
    /// Progress never moves backwards, matching
    /// `GKGameCenter::report_achievement`.
    pub fn report(
        gc: &mut GKGameCenter,
        id: &str,
        percent: f64,
    ) -> Result<(), FrameworkError> {
        gc.report_achievement(id, percent)
    }

    pub fn is_unlocked(gc: &GKGameCenter, id: &str) -> bool {
        gc.achievement(id).map_or(false, |a| a.completed)
    }

    pub fn percent(gc: &GKGameCenter, id: &str) -> f64 {
        gc.achievement(id).map_or(0.0, |a| a.percent_complete)
    }
}

/// Copy records between two in-memory databases, counting
/// copies and skips. A record already present in the target
/// keeps the target's copy.
pub struct RecordSync;

impl RecordSync {
    /// Copy every record of `record_type` from `source` that the
    /// target does not already hold. Returns (copied, skipped).
    pub fn push(
        source: &CKDatabase,
        target: &mut CKDatabase,
        record_type: &str,
    ) -> Result<(usize, usize), FrameworkError> {
        let records = source.query(record_type)?;
        let mut copied = 0;
        let mut skipped = 0;
        for record in records {
            if target.fetch_record(&record.id).is_ok() {
                skipped += 1;
            } else {
                target.save_record(record.clone())?;
                copied += 1;
            }
        }
        Ok((copied, skipped))
    }
}

/// Paginate a list of records, one page at a time.
#[derive(Debug)]
pub struct QueryCursor {
    records: Vec<CKRecord>,
    page_size: usize,
    position: usize,
}

impl QueryCursor {
    pub fn new(records: Vec<CKRecord>, page_size: usize) -> Self {
        Self {
            records,
            page_size: page_size.max(1),
            position: 0,
        }
    }

    /// The next page, or `None` when the records run out.
    pub fn next_page(&mut self) -> Option<Vec<CKRecord>> {
        if self.position >= self.records.len() {
            return None;
        }
        let end = (self.position + self.page_size).min(self.records.len());
        let page = self.records[self.position..end].to_vec();
        self.position = end;
        Some(page)
    }

    pub fn remaining(&self) -> usize {
        self.records.len() - self.position
    }
}

/// A map view preloaded with annotations, for tests that need a
/// map with content without building it annotation by
/// annotation.
pub fn map_with_annotations(n: usize) -> MKMapView {
    let mut map = MKMapView::new();
    for i in 0..n {
        map.add_annotation(
            MKPointAnnotation::new(CLLocationCoordinate2D::new(
                37.3349 + i as f64 * 0.001,
                -122.0090 + i as f64 * 0.001,
            ))
            .with_title(&format!("Place {i}")),
        );
    }
    map
}

/// Find a node by name in a scene, or report it missing.
pub fn find_scene_node<'a>(scene: &'a SCNScene, name: &str) -> Result<&'a SCNNode, FrameworkError> {
    scene
        .find_node(name)
        .ok_or_else(|| FrameworkError::NotFound(format!("node {name} not found")))
}

/// A sprite node placed at a position, for scene tests.
pub fn sprite_at(name: &str, x: f64, y: f64) -> SKSpriteNode {
    let mut node = SKSpriteNode::new((255, 0, 0, 255), (10.0, 10.0)).with_name(name);
    node.position = (x, y);
    node
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eventkit::{EKCalendar, EKReminder};
    use crate::gamecenter::GKScore;

    fn event(id: &str, title: &str, start: f64, end: f64, calendar: &str) -> EKEvent {
        EKEvent {
            id: id.to_string(),
            title: title.to_string(),
            start_date: start,
            end_date: end,
            calendar_id: calendar.to_string(),
            notes: None,
            location: None,
        }
    }

    fn store_with_events() -> EKEventStore {
        let mut store = EKEventStore::new();
        store.request_access();
        store.add_calendar(EKCalendar::new("work", "Work"));
        store.add_calendar(EKCalendar::new("home", "Home"));
        store.save_event(event("", "Team meeting", 1000.0, 1100.0, "work")).unwrap();
        store.save_event(event("", "Dentist", 2000.0, 2100.0, "home")).unwrap();
        // The third event starts the next day, so a day query
        // starting at 0 covers only the first two.
        store.save_event(event("", "Meeting notes", 90000.0, 90100.0, "work")).unwrap();
        store
    }

    #[test]
    fn map_route_distance_waypoints_and_eta() {
        let from = CLLocationCoordinate2D::new(37.3349, -122.0090);
        let to = CLLocationCoordinate2D::new(37.7749, -122.4194);
        let route = MapRoute::new(from, to, 3);
        // Apple Park to San Francisco is about 62 km.
        assert!(route.distance_km() > 60.0 && route.distance_km() < 65.0);
        assert_eq!(route.waypoints.len(), 5);
        assert_eq!(route.waypoints[0], from);
        assert_eq!(route.waypoints[4], to);
        assert!((route.waypoints[2].latitude - 37.5549).abs() < 1e-9);
        // Walking at 5 km/h takes over 12 hours for this route.
        assert!(route.estimated_minutes(5.0) > 720.0);
        assert_eq!(route.estimated_minutes(0.0), f64::INFINITY);
    }

    #[test]
    fn tile_overlay_urls_and_zoom_range() {
        let overlay = TileOverlay::new("https://tiles.example.com/{z}/{x}/{y}.png", 0, 18);
        assert_eq!(
            overlay.url_for_tile(3, 5, 2).unwrap(),
            "https://tiles.example.com/2/3/5.png"
        );
        assert!(overlay.url_for_tile(0, 0, 19).is_err());
        assert_eq!(TileOverlay::tile_count_for_zoom(0), 1);
        assert_eq!(TileOverlay::tile_count_for_zoom(2), 16);
    }

    #[test]
    fn geofence_fires_enter_and_exit_once() {
        let mut set = GeofenceSet::new();
        set.add(Geofence {
            id: "home".to_string(),
            center: CLLocationCoordinate2D::new(37.3349, -122.0090),
            radius_m: 100.0,
        });
        // Far away: nothing fires.
        let far = CLLocationCoordinate2D::new(37.7749, -122.4194);
        assert!(set.push_location(far).is_empty());
        assert!(!set.is_inside("home"));
        // Inside the fence: one enter event.
        let near = CLLocationCoordinate2D::new(37.3350, -122.0090);
        assert_eq!(set.push_location(near), vec!["enter:home"]);
        assert!(set.is_inside("home"));
        // Still inside: no repeat event.
        assert!(set.push_location(near).is_empty());
        // Back out: one exit event.
        assert_eq!(set.push_location(far), vec!["exit:home"]);
        assert_eq!(set.events(), &["enter:home", "exit:home"]);
    }

    #[test]
    fn event_search_by_title_day_and_calendar() {
        let store = store_with_events();
        let meetings = EventSearch::search_by_title(&store, "meeting");
        assert_eq!(meetings.len(), 2);
        let dentist = EventSearch::search_by_title(&store, "DENTIST");
        assert_eq!(dentist.len(), 1);
        // Day starting at 0 covers the first two events only.
        assert_eq!(EventSearch::events_on_day(&store, 0.0).len(), 2);
        let counts = EventSearch::count_by_calendar(&store);
        assert_eq!(counts["work"], 2);
        assert_eq!(counts["home"], 1);
    }

    #[test]
    fn reminder_list_pending_completed_and_overdue() {
        let mut store = EKEventStore::new();
        store.request_access();
        let done = EKReminder {
            id: String::new(),
            title: "Done".to_string(),
            due_date: Some(100.0),
            completed: false,
            calendar_id: "home".to_string(),
        };
        let late = EKReminder {
            id: String::new(),
            title: "Late".to_string(),
            due_date: Some(100.0),
            completed: false,
            calendar_id: "home".to_string(),
        };
        let future = EKReminder {
            id: String::new(),
            title: "Future".to_string(),
            due_date: Some(9000.0),
            completed: false,
            calendar_id: "home".to_string(),
        };
        store.save_reminder(done).unwrap();
        store.save_reminder(late).unwrap();
        store.save_reminder(future).unwrap();
        // Complete the first reminder after saving; the store
        // assigned it "reminder-1".
        store.complete_reminder("reminder-1").unwrap();
        assert_eq!(ReminderList::pending(&store).len(), 2);
        assert_eq!(ReminderList::completed(&store).len(), 1);
        assert_eq!(ReminderList::overdue(&store, 1000.0).len(), 1);
        assert_eq!(ReminderList::overdue(&store, 1000.0)[0].title, "Late");
    }

    #[test]
    fn contact_search_matches_name_email_and_phone() {
        let mut store = CNContactStore::new();
        store.request_access();
        let mut ada = CNContact::new("Ada", "Lovelace");
        ada.email_addresses.push("ada@example.com".to_string());
        ada.phone_numbers.push("555-0100".to_string());
        store.save_contact(ada).unwrap();
        store.save_contact(CNContact::new("Bo", "Babbage")).unwrap();
        assert_eq!(ContactSearch::search(&store, "ada").unwrap().len(), 1);
        assert_eq!(
            ContactSearch::search(&store, "example.com").unwrap().len(),
            1
        );
        assert_eq!(ContactSearch::search(&store, "555-0100").unwrap().len(), 1);
        assert_eq!(ContactSearch::search(&store, "zzz").unwrap().len(), 0);
    }

    #[test]
    fn contact_group_dedupes_and_resolves_members() {
        let mut store = CNContactStore::new();
        store.request_access();
        let id = store.save_contact(CNContact::new("Ada", "Lovelace")).unwrap();
        let mut group = ContactGroup::new("Friends");
        group.add(&id);
        group.add(&id);
        group.add("contact-999");
        assert_eq!(group.member_count(), 2);
        assert_eq!(group.members(&store).len(), 1);
        assert_eq!(group.members(&store)[0].full_name(), "Ada Lovelace");
        assert!(group.remove(&id));
        assert_eq!(group.member_count(), 1);
        assert!(!group.remove(&id));
    }

    #[test]
    fn particle_burst_falls_and_dies() {
        let mut burst = ParticleBurst::new(9.8);
        burst.spawn_radial((0.0, 0.0), 4, 10.0, 1.0);
        assert_eq!(burst.alive_count(), 4);
        // After 0.5 s all four are still alive.
        assert_eq!(burst.update(0.5), 0);
        assert_eq!(burst.alive_count(), 4);
        // The particle fired straight up is still rising but
        // gravity has slowed it: vy = 10 - 9.8 * 0.5 = 5.1.
        let up = burst
            .particles()
            .iter()
            .find(|p| p.velocity.0.abs() < 1e-9 && p.velocity.1 > 0.0)
            .unwrap();
        assert!((up.velocity.1 - 5.1).abs() < 1e-9);
        // After another 0.6 s every particle's life is spent.
        assert_eq!(burst.update(0.6), 4);
        assert_eq!(burst.alive_count(), 0);
    }

    #[test]
    fn scene_manager_tracks_presents_and_transitions() {
        let mut manager = SceneManager::new();
        manager.present("menu", "fade");
        manager.present("game", "slide");
        assert_eq!(manager.current(), Some("game"));
        assert_eq!(manager.present_count(), 2);
        assert_eq!(
            manager.transition_log(),
            &["(none) -> menu via fade", "menu -> game via slide"]
        );
    }

    #[test]
    fn hit_tester_finds_nearest_sphere() {
        let mut tester = HitTester::new();
        tester.add_sphere("near", SCNVector3::new(0.0, 0.0, -5.0), 1.0);
        tester.add_sphere("far", SCNVector3::new(0.0, 0.0, -10.0), 1.0);
        tester.add_sphere("side", SCNVector3::new(5.0, 0.0, -5.0), 1.0);
        let origin = SCNVector3::zero();
        let forward = SCNVector3::new(0.0, 0.0, -1.0);
        assert_eq!(tester.hit(origin, forward).as_deref(), Some("near"));
        let up = SCNVector3::new(0.0, 1.0, 0.0);
        assert_eq!(tester.hit(origin, up), None);
        assert_eq!(tester.hit(origin, SCNVector3::zero()), None);
    }

    #[test]
    fn leaderboard_set_ranks_and_tops() {
        let mut set = LeaderboardSet::new();
        set.submit(
            "board",
            GKScore {
                player_id: "ada".to_string(),
                value: 100,
                date: 1.0,
                leaderboard_id: "board".to_string(),
            },
        );
        set.submit(
            "board",
            GKScore {
                player_id: "bo".to_string(),
                value: 200,
                date: 2.0,
                leaderboard_id: "board".to_string(),
            },
        );
        set.submit(
            "board",
            GKScore {
                player_id: "cy".to_string(),
                value: 200,
                date: 3.0,
                leaderboard_id: "board".to_string(),
            },
        );
        assert_eq!(set.rank("board", "bo"), Some(1));
        // Tied at 200, so cy shares rank 1.
        assert_eq!(set.rank("board", "cy"), Some(1));
        assert_eq!(set.rank("board", "ada"), Some(3));
        assert_eq!(set.rank("board", "nobody"), None);
        assert_eq!(set.rank("missing", "ada"), None);
        assert_eq!(set.top("board", 2).len(), 2);
        assert_eq!(set.top("missing", 2).len(), 0);
    }

    #[test]
    fn matchmaker_and_achievements() {
        let players = Matchmaker::find_match(4);
        assert_eq!(players, vec!["player-1", "player-2", "player-3", "player-4"]);
        let mut gc = GKGameCenter::new();
        gc.authenticate_local_player();
        AchievementProgress::report(&mut gc, "first-win", 50.0).unwrap();
        assert!(!AchievementProgress::is_unlocked(&gc, "first-win"));
        assert!((AchievementProgress::percent(&gc, "first-win") - 50.0).abs() < 1e-9);
        AchievementProgress::report(&mut gc, "first-win", 100.0).unwrap();
        assert!(AchievementProgress::is_unlocked(&gc, "first-win"));
        // Progress never moves backwards.
        AchievementProgress::report(&mut gc, "first-win", 10.0).unwrap();
        assert!((AchievementProgress::percent(&gc, "first-win") - 100.0).abs() < 1e-9);
    }

    #[test]
    fn record_sync_copies_missing_and_skips_present() {
        let mut source = CKDatabase::new();
        let mut target = CKDatabase::new();
        let mut a = CKRecord::new("Note", "n1");
        a.set("text", crate::cloudkit::CKValue::Str("hello".to_string()));
        let b = CKRecord::new("Note", "n2");
        source.save_record(a).unwrap();
        source.save_record(b).unwrap();
        target.save_record(CKRecord::new("Note", "n2")).unwrap();
        let (copied, skipped) = RecordSync::push(&source, &mut target, "Note").unwrap();
        assert_eq!((copied, skipped), (1, 1));
        assert_eq!(target.count(), 2);
        // A second push copies nothing.
        let (copied, skipped) = RecordSync::push(&source, &mut target, "Note").unwrap();
        assert_eq!((copied, skipped), (0, 2));
        let mut cursor = QueryCursor::new(
            target.query("Note").unwrap().into_iter().cloned().collect(),
            1,
        );
        assert_eq!(cursor.next_page().unwrap().len(), 1);
        assert_eq!(cursor.next_page().unwrap().len(), 1);
        assert_eq!(cursor.remaining(), 0);
        assert!(cursor.next_page().is_none());
    }

    #[test]
    fn map_with_annotations_and_scene_helpers() {
        let map = map_with_annotations(21);
        assert_eq!(map.annotation_count(), 21);
        assert_eq!(map.annotations()[0].title.as_deref(), Some("Place 0"));
        let mut scene = SCNScene::new();
        let mut node = SCNNode::with_name("hero");
        node.position = SCNVector3::new(1.0, 2.0, 3.0);
        scene.root_node.add_child(node);
        assert_eq!(find_scene_node(&scene, "hero").unwrap().position.x, 1.0);
        assert!(find_scene_node(&scene, "ghost").is_err());
        assert_eq!(scene.world_position("hero"), Some(SCNVector3::new(1.0, 2.0, 3.0)));
        let sprite = sprite_at("coin", 5.0, 6.0);
        assert_eq!(sprite.name.as_deref(), Some("coin"));
        assert_eq!(sprite.position, (5.0, 6.0));
    }
}
