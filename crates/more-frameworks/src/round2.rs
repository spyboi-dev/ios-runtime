//! More frameworks round 2: MapKit overlays and annotation
//! views, EventKit recurrence and alarms, Contacts labels and
//! formatting, SpriteKit label/shape/camera/emitter nodes and a
//! physics world, SceneKit materials, actions, physics, and views,
//! GameCenter challenges and turn-based matches, and CloudKit
//! queries, subscriptions, zones, and shares.
//!
//! Milestone 55. Everything is computed from values the host
//! supplies: overlay containment is real geometry over the
//! haversine distance, recurrence expands to real dates, physics
//! steps apply real gravity, and CloudKit queries filter the
//! in-memory database. No map tiles load, no calendar syncs, and
//! no server is involved.

use crate::FrameworkError;
use crate::cloudkit::{CKDatabase, CKRecord, CKValue};
use crate::eventkit::EKEvent;
use crate::mapkit::CLLocationCoordinate2D;
use crate::spritekit::SKPhysicsBody;
use std::collections::HashMap;

/// Mean Earth radius in metres, for haversine distances.
const EARTH_RADIUS_M: f64 = 6_371_000.0;

/// Great-circle distance in metres between two coordinates.
pub fn haversine(a: CLLocationCoordinate2D, b: CLLocationCoordinate2D) -> f64 {
    let lat1 = a.latitude.to_radians();
    let lat2 = b.latitude.to_radians();
    let dlat = (b.latitude - a.latitude).to_radians();
    let dlon = (b.longitude - a.longitude).to_radians();
    let h = (dlat / 2.0).sin().powi(2)
        + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

/// A polyline: an ordered list of coordinates. Length is the
/// sum of the haversine legs.
#[derive(Debug, Clone, PartialEq)]
pub struct MKPolyline {
    pub coordinates: Vec<CLLocationCoordinate2D>,
}

impl MKPolyline {
    pub fn new(coordinates: Vec<CLLocationCoordinate2D>) -> Self {
        Self { coordinates }
    }

    pub fn length_m(&self) -> f64 {
        self.coordinates
            .windows(2)
            .map(|w| haversine(w[0], w[1]))
            .sum()
    }
}

/// A polygon: a closed ring of coordinates. Containment is the
/// even-odd ray casting rule over longitude.
#[derive(Debug, Clone, PartialEq)]
pub struct MKPolygon {
    pub coordinates: Vec<CLLocationCoordinate2D>,
}

impl MKPolygon {
    pub fn new(coordinates: Vec<CLLocationCoordinate2D>) -> Self {
        Self { coordinates }
    }

    pub fn contains(&self, point: CLLocationCoordinate2D) -> bool {
        let n = self.coordinates.len();
        if n < 3 {
            return false;
        }
        let mut inside = false;
        let mut j = n - 1;
        for i in 0..n {
            let xi = self.coordinates[i].longitude;
            let yi = self.coordinates[i].latitude;
            let xj = self.coordinates[j].longitude;
            let yj = self.coordinates[j].latitude;
            if (yi > point.latitude) != (yj > point.latitude) {
                let x = xi
                    + (point.latitude - yi) * (xj - xi) / (yj - yi);
                if point.longitude < x {
                    inside = !inside;
                }
            }
            j = i;
        }
        inside
    }
}

/// A circle: a center and a radius in metres. Containment is a
/// haversine check against the radius.
#[derive(Debug, Clone, PartialEq)]
pub struct MKCircle {
    pub center: CLLocationCoordinate2D,
    pub radius_m: f64,
}

impl MKCircle {
    pub fn new(center: CLLocationCoordinate2D, radius_m: f64) -> Self {
        Self { center, radius_m }
    }

    pub fn contains(&self, point: CLLocationCoordinate2D) -> bool {
        haversine(self.center, point) <= self.radius_m
    }
}

/// An annotation view: the annotation it shows, its reuse
/// identifier, and whether it is selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MKAnnotationView {
    pub annotation_title: Option<String>,
    pub reuse_identifier: String,
    pub selected: bool,
}

impl MKAnnotationView {
    pub fn new(reuse_identifier: &str) -> Self {
        Self {
            annotation_title: None,
            reuse_identifier: reuse_identifier.to_string(),
            selected: false,
        }
    }

    pub fn set_selected(&mut self, selected: bool) {
        self.selected = selected;
    }
}

/// How often a recurring event repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EKRecurrenceFrequency {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// A recurrence rule: frequency, interval, and either a count
/// or an end date. A count of zero means no occurrences.
#[derive(Debug, Clone, PartialEq)]
pub struct EKRecurrenceRule {
    pub frequency: EKRecurrenceFrequency,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<f64>,
}

impl EKRecurrenceRule {
    pub fn new(frequency: EKRecurrenceFrequency) -> Self {
        Self {
            frequency,
            interval: 1,
            count: None,
            until: None,
        }
    }

    pub fn with_interval(mut self, interval: u32) -> Self {
        self.interval = interval.max(1);
        self
    }

    pub fn with_count(mut self, count: u32) -> Self {
        self.count = Some(count);
        self
    }

    pub fn with_until(mut self, until: f64) -> Self {
        self.until = Some(until);
        self
    }

    fn step_seconds(&self) -> f64 {
        let base = match self.frequency {
            EKRecurrenceFrequency::Daily => 86_400.0,
            EKRecurrenceFrequency::Weekly => 7.0 * 86_400.0,
            EKRecurrenceFrequency::Monthly => 30.0 * 86_400.0,
            EKRecurrenceFrequency::Yearly => 365.0 * 86_400.0,
        };
        base * self.interval as f64
    }

    /// Occurrence start dates from `start`, at most `max`
    /// entries, honoring count and until. Monthly and yearly
    /// steps use fixed 30 and 365 day spans, as the mock has no
    /// calendar.
    pub fn occurrences(&self, start: f64, max: usize) -> Vec<f64> {
        let mut out = Vec::new();
        let step = self.step_seconds();
        let mut current = start;
        let mut produced = 0u32;
        while out.len() < max {
            if let Some(count) = self.count {
                if produced >= count {
                    break;
                }
            }
            if let Some(until) = self.until {
                if current > until {
                    break;
                }
            }
            out.push(current);
            produced += 1;
            current += step;
        }
        out
    }
}

/// An alarm on an event: seconds before the event start. A
/// negative offset fires after the start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EKAlarm {
    pub relative_offset_secs: f64,
}

impl EKAlarm {
    pub fn new(relative_offset_secs: f64) -> Self {
        Self {
            relative_offset_secs,
        }
    }

    pub fn fire_date(&self, event_start: f64) -> f64 {
        event_start + self.relative_offset_secs
    }
}

/// An event plus its recurrence rule. `occurrences` expands the
/// event into dated copies; a rule with no count and no until
/// expands up to `max`.
#[derive(Debug, Clone)]
pub struct RecurringEvent {
    pub event: EKEvent,
    pub rule: EKRecurrenceRule,
}

impl RecurringEvent {
    pub fn new(event: EKEvent, rule: EKRecurrenceRule) -> Self {
        Self { event, rule }
    }

    pub fn occurrences(&self, max: usize) -> Vec<EKEvent> {
        let duration = self.event.end_date - self.event.start_date;
        self.rule
            .occurrences(self.event.start_date, max)
            .into_iter()
            .enumerate()
            .map(|(i, start)| {
                let mut event = self.event.clone();
                event.id = format!("{}-{}", self.event.id, i);
                event.start_date = start;
                event.end_date = start + duration;
                event
            })
            .collect()
    }
}

/// A labeled value on a contact: a label and the value it
/// labels, such as a phone number or an email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CNLabeledValue {
    pub label: String,
    pub value: String,
}

impl CNLabeledValue {
    pub fn new(label: &str, value: &str) -> Self {
        Self {
            label: label.to_string(),
            value: value.to_string(),
        }
    }
}

/// How a contact name is formatted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CNContactNameStyle {
    FullName,
    FamilyNameFirst,
    GivenNameOnly,
}

/// Formats contact names. The mock formats from the name parts
/// it is given; it does not read the address book.
pub struct CNContactFormatter;

impl CNContactFormatter {
    pub fn string_from_name(
        given_name: &str,
        family_name: &str,
        style: CNContactNameStyle,
    ) -> String {
        match style {
            CNContactNameStyle::FullName => format!("{given_name} {family_name}"),
            CNContactNameStyle::FamilyNameFirst => format!("{family_name}, {given_name}"),
            CNContactNameStyle::GivenNameOnly => given_name.to_string(),
        }
    }
}

/// A text label node: text and font size. Width is measured at a
/// fixed 0.6 em per character, as the mock has no font metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct SKLabelNode {
    pub text: String,
    pub font_size: f64,
}

impl SKLabelNode {
    pub fn new(text: &str, font_size: f64) -> Self {
        Self {
            text: text.to_string(),
            font_size,
        }
    }

    pub fn width(&self) -> f64 {
        self.text.chars().count() as f64 * self.font_size * 0.6
    }
}

/// A shape node: a rectangle or a circle, with fill and stroke
/// colors as RGBA bytes.
#[derive(Debug, Clone, PartialEq)]
pub enum SKShapeNode {
    Rect {
        size: (f64, f64),
        fill: (u8, u8, u8, u8),
        stroke: (u8, u8, u8, u8),
    },
    Circle {
        radius: f64,
        fill: (u8, u8, u8, u8),
        stroke: (u8, u8, u8, u8),
    },
}

impl SKShapeNode {
    pub fn rect(size: (f64, f64), fill: (u8, u8, u8, u8)) -> Self {
        Self::Rect {
            size,
            fill,
            stroke: (0, 0, 0, 255),
        }
    }

    pub fn circle(radius: f64, fill: (u8, u8, u8, u8)) -> Self {
        Self::Circle {
            radius,
            fill,
            stroke: (0, 0, 0, 255),
        }
    }

    pub fn area(&self) -> f64 {
        match self {
            Self::Rect { size, .. } => size.0 * size.1,
            Self::Circle { radius, .. } => std::f64::consts::PI * radius * radius,
        }
    }
}

/// A camera node: position and zoom scale. The visible size is
/// the scene size divided by the scale.
#[derive(Debug, Clone, PartialEq)]
pub struct SKCameraNode {
    pub position: (f64, f64),
    pub scale: f64,
}

impl SKCameraNode {
    pub fn new(position: (f64, f64)) -> Self {
        Self {
            position,
            scale: 1.0,
        }
    }

    pub fn visible_size(&self, scene_size: (f64, f64)) -> (f64, f64) {
        (scene_size.0 / self.scale, scene_size.1 / self.scale)
    }
}

/// A particle emitter: birth rate per second and particle
/// lifetime. The number alive at time `t` after starting is the
/// birth rate times the lifetime, capped by the elapsed time.
#[derive(Debug, Clone, PartialEq)]
pub struct SKEmitterNode {
    pub birth_rate: f64,
    pub lifetime: f64,
}

impl SKEmitterNode {
    pub fn new(birth_rate: f64, lifetime: f64) -> Self {
        Self {
            birth_rate,
            lifetime,
        }
    }

    pub fn particles_alive_at(&self, elapsed: f64) -> f64 {
        self.birth_rate * elapsed.min(self.lifetime)
    }
}

/// A physics world: gravity applied to dynamic bodies each
/// step. Bodies are held by name so a test can read them back.
#[derive(Debug, Default)]
pub struct SKPhysicsWorld {
    pub gravity: (f64, f64),
    bodies: HashMap<String, SKPhysicsBody>,
}

impl SKPhysicsWorld {
    pub fn new(gravity: (f64, f64)) -> Self {
        Self {
            gravity,
            bodies: HashMap::new(),
        }
    }

    pub fn add_body(&mut self, name: &str, body: SKPhysicsBody) {
        self.bodies.insert(name.to_string(), body);
    }

    /// Advance `dt` seconds: dynamic bodies affected by gravity
    /// gain velocity from the gravity vector.
    pub fn step(&mut self, dt: f64) {
        for body in self.bodies.values_mut() {
            if body.is_dynamic && body.affected_by_gravity {
                body.velocity.0 += self.gravity.0 * dt;
                body.velocity.1 += self.gravity.1 * dt;
            }
        }
    }

    pub fn body(&self, name: &str) -> Option<&SKPhysicsBody> {
        self.bodies.get(name)
    }
}

/// A material: diffuse color as RGBA bytes, roughness, and
/// metalness, each clamped to 0..=1.
#[derive(Debug, Clone, PartialEq)]
pub struct SCNMaterial {
    pub diffuse: (u8, u8, u8, u8),
    pub roughness: f32,
    pub metalness: f32,
}

impl SCNMaterial {
    pub fn new(diffuse: (u8, u8, u8, u8)) -> Self {
        Self {
            diffuse,
            roughness: 0.5,
            metalness: 0.0,
        }
    }

    pub fn with_roughness(mut self, roughness: f32) -> Self {
        self.roughness = roughness.clamp(0.0, 1.0);
        self
    }

    pub fn with_metalness(mut self, metalness: f32) -> Self {
        self.metalness = metalness.clamp(0.0, 1.0);
        self
    }
}

/// An action a scene node can run, with a duration in seconds.
#[derive(Debug, Clone, PartialEq)]
pub enum SCNAction {
    MoveBy {
        dx: f32,
        dy: f32,
        dz: f32,
        duration: f32,
    },
    RotateBy {
        angle: f32,
        duration: f32,
    },
    FadeTo {
        opacity: f32,
        duration: f32,
    },
    Wait {
        duration: f32,
    },
}

/// The state an action runs against: position, rotation, and
/// opacity.
#[derive(Debug, Clone, PartialEq)]
pub struct SCNActionTarget {
    pub position: (f32, f32, f32),
    pub rotation: f32,
    pub opacity: f32,
}

impl SCNActionTarget {
    pub fn new() -> Self {
        Self {
            position: (0.0, 0.0, 0.0),
            rotation: 0.0,
            opacity: 1.0,
        }
    }

    /// Apply the action in full. Durations are recorded by the
    /// caller; the mock applies the end state at once.
    pub fn run(&mut self, action: &SCNAction) {
        match action {
            SCNAction::MoveBy { dx, dy, dz, .. } => {
                self.position.0 += dx;
                self.position.1 += dy;
                self.position.2 += dz;
            }
            SCNAction::RotateBy { angle, .. } => {
                self.rotation += angle;
            }
            SCNAction::FadeTo { opacity, .. } => {
                self.opacity = opacity.clamp(0.0, 1.0);
            }
            SCNAction::Wait { .. } => {}
        }
    }
}

/// A physics body on a scene node: mass, velocity, and whether
/// it moves. `apply_force` adds acceleration over `dt` seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct SCNPhysicsBody {
    pub mass: f32,
    pub velocity: (f32, f32, f32),
    pub is_dynamic: bool,
}

impl SCNPhysicsBody {
    pub fn new(mass: f32) -> Self {
        Self {
            mass,
            velocity: (0.0, 0.0, 0.0),
            is_dynamic: true,
        }
    }

    pub fn apply_force(&mut self, force: (f32, f32, f32), dt: f32) {
        if !self.is_dynamic || self.mass <= 0.0 {
            return;
        }
        self.velocity.0 += force.0 / self.mass * dt;
        self.velocity.1 += force.1 / self.mass * dt;
        self.velocity.2 += force.2 / self.mass * dt;
    }
}

/// A scene view: the scene it shows and how many frames it
/// rendered. Rendering draws nothing here; the frame count is
/// the record.
#[derive(Debug)]
pub struct SCNView {
    pub scene_name: String,
    frames_rendered: u32,
}

impl SCNView {
    pub fn new(scene_name: &str) -> Self {
        Self {
            scene_name: scene_name.to_string(),
            frames_rendered: 0,
        }
    }

    pub fn render_frame(&mut self) {
        self.frames_rendered += 1;
    }

    pub fn frames_rendered(&self) -> u32 {
        self.frames_rendered
    }
}

/// A GameCenter challenge: who issued it, the message, and its
/// state. Accepting or declining a finished challenge is an
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GKChallengeState {
    Issued,
    Accepted,
    Declined,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GKChallenge {
    pub challenger: String,
    pub message: String,
    pub state: GKChallengeState,
}

impl GKChallenge {
    pub fn new(challenger: &str, message: &str) -> Self {
        Self {
            challenger: challenger.to_string(),
            message: message.to_string(),
            state: GKChallengeState::Issued,
        }
    }

    pub fn accept(&mut self) -> Result<(), FrameworkError> {
        if self.state != GKChallengeState::Issued {
            return Err(FrameworkError::Invalid(format!(
                "challenge not issued: {:?}",
                self.state
            )));
        }
        self.state = GKChallengeState::Accepted;
        Ok(())
    }

    pub fn decline(&mut self) -> Result<(), FrameworkError> {
        if self.state != GKChallengeState::Issued {
            return Err(FrameworkError::Invalid(format!(
                "challenge not issued: {:?}",
                self.state
            )));
        }
        self.state = GKChallengeState::Declined;
        Ok(())
    }

    pub fn complete(&mut self) -> Result<(), FrameworkError> {
        if self.state != GKChallengeState::Accepted {
            return Err(FrameworkError::Invalid(
                "only an accepted challenge completes".to_string(),
            ));
        }
        self.state = GKChallengeState::Completed;
        Ok(())
    }
}

/// A turn-based match: participants in turn order, the current
/// player, and the data each turn carried. Taking a turn out of
/// order is an error; ending the match freezes it.
#[derive(Debug, Clone)]
pub struct GKTurnBasedMatch {
    pub match_id: String,
    pub participants: Vec<String>,
    current: usize,
    turn_data: Vec<Vec<u8>>,
    ended: bool,
}

impl GKTurnBasedMatch {
    pub fn new(match_id: &str, participants: Vec<String>) -> Self {
        Self {
            match_id: match_id.to_string(),
            participants,
            current: 0,
            turn_data: Vec::new(),
            ended: false,
        }
    }

    pub fn current_participant(&self) -> Option<&str> {
        self.participants.get(self.current).map(|s| s.as_str())
    }

    pub fn take_turn(&mut self, player: &str, data: Vec<u8>) -> Result<(), FrameworkError> {
        if self.ended {
            return Err(FrameworkError::Invalid("match ended".to_string()));
        }
        match self.current_participant() {
            Some(current) if current == player => {
                self.turn_data.push(data);
                self.current = (self.current + 1) % self.participants.len();
                Ok(())
            }
            _ => Err(FrameworkError::Invalid(format!(
                "not {player}'s turn"
            ))),
        }
    }

    pub fn end_match(&mut self) {
        self.ended = true;
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    pub fn turn_count(&self) -> usize {
        self.turn_data.len()
    }
}

/// A live match: players and the data sent between them. Sending
/// from a player who is not in the match is an error.
#[derive(Debug, Default)]
pub struct GKMatch {
    pub players: Vec<String>,
    sent: Vec<(String, Vec<u8>)>,
}

impl GKMatch {
    pub fn new(players: Vec<String>) -> Self {
        Self {
            players,
            sent: Vec::new(),
        }
    }

    pub fn send_data(&mut self, player: &str, data: Vec<u8>) -> Result<(), FrameworkError> {
        if !self.players.iter().any(|p| p == player) {
            return Err(FrameworkError::Invalid(format!(
                "player not in match: {player}"
            )));
        }
        self.sent.push((player.to_string(), data));
        Ok(())
    }

    pub fn sent(&self) -> &[(String, Vec<u8>)] {
        &self.sent
    }
}

/// A CloudKit query: a record type plus one field equality.
/// `execute` filters the database's records of that type.
#[derive(Debug, Clone, PartialEq)]
pub struct CKQuery {
    pub record_type: String,
    pub field: String,
    pub value: CKValue,
}

impl CKQuery {
    pub fn new(record_type: &str, field: &str, value: CKValue) -> Self {
        Self {
            record_type: record_type.to_string(),
            field: field.to_string(),
            value,
        }
    }

    pub fn execute<'a>(&self, db: &'a CKDatabase) -> Result<Vec<&'a CKRecord>, FrameworkError> {
        let records = db.query(&self.record_type)?;
        Ok(records
            .into_iter()
            .filter(|r| r.get(&self.field) == Some(&self.value))
            .collect())
    }
}

/// A CloudKit subscription: a record type and the message
/// delivered when a matching record changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CKSubscription {
    pub id: String,
    pub record_type: String,
    pub notification_message: String,
}

impl CKSubscription {
    pub fn new(id: &str, record_type: &str, notification_message: &str) -> Self {
        Self {
            id: id.to_string(),
            record_type: record_type.to_string(),
            notification_message: notification_message.to_string(),
        }
    }
}

/// Registered subscriptions, looked up by record type.
#[derive(Debug, Default)]
pub struct SubscriptionCenter {
    subscriptions: Vec<CKSubscription>,
}

impl SubscriptionCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, subscription: CKSubscription) {
        self.subscriptions.push(subscription);
    }

    pub fn subscriptions_for(&self, record_type: &str) -> Vec<&CKSubscription> {
        self.subscriptions
            .iter()
            .filter(|s| s.record_type == record_type)
            .collect()
    }

    pub fn count(&self) -> usize {
        self.subscriptions.len()
    }
}

/// A record zone: a zone id and the record ids in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CKRecordZone {
    pub zone_id: String,
    pub record_ids: Vec<String>,
}

impl CKRecordZone {
    pub fn new(zone_id: &str) -> Self {
        Self {
            zone_id: zone_id.to_string(),
            record_ids: Vec::new(),
        }
    }

    pub fn add_record(&mut self, record_id: &str) {
        if !self.record_ids.iter().any(|id| id == record_id) {
            self.record_ids.push(record_id.to_string());
        }
    }

    pub fn contains(&self, record_id: &str) -> bool {
        self.record_ids.iter().any(|id| id == record_id)
    }
}

/// A CloudKit share: a record shared with participants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CKShare {
    pub record_id: String,
    pub participants: Vec<String>,
}

impl CKShare {
    pub fn new(record_id: &str) -> Self {
        Self {
            record_id: record_id.to_string(),
            participants: Vec::new(),
        }
    }

    pub fn add_participant(&mut self, participant: &str) {
        if !self.participants.iter().any(|p| p == participant) {
            self.participants.push(participant.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyline_length_polygon_contains_circle_contains() {
        let line = MKPolyline::new(vec![
            CLLocationCoordinate2D::new(37.3349, -122.0090),
            CLLocationCoordinate2D::new(37.3349, -121.9990),
        ]);
        let length = line.length_m();
        assert!(length > 800.0 && length < 1000.0);

        let square = MKPolygon::new(vec![
            CLLocationCoordinate2D::new(0.0, 0.0),
            CLLocationCoordinate2D::new(0.0, 10.0),
            CLLocationCoordinate2D::new(10.0, 10.0),
            CLLocationCoordinate2D::new(10.0, 0.0),
        ]);
        assert!(square.contains(CLLocationCoordinate2D::new(5.0, 5.0)));
        assert!(!square.contains(CLLocationCoordinate2D::new(20.0, 5.0)));

        let circle = MKCircle::new(CLLocationCoordinate2D::new(37.3349, -122.0090), 100.0);
        assert!(circle.contains(CLLocationCoordinate2D::new(37.3349, -122.0090)));
        assert!(!circle.contains(CLLocationCoordinate2D::new(37.3349, -121.9990)));

        let mut view = MKAnnotationView::new("pin");
        view.annotation_title = Some("Apple Park".to_string());
        view.set_selected(true);
        assert!(view.selected);
    }

    #[test]
    fn recurrence_expands_and_alarm_fires_before_start() {
        let rule = EKRecurrenceRule::new(EKRecurrenceFrequency::Weekly)
            .with_interval(2)
            .with_count(3);
        let dates = rule.occurrences(1000.0, 10);
        assert_eq!(dates.len(), 3);
        assert_eq!(dates[1] - dates[0], 14.0 * 86_400.0);
        let until_rule = EKRecurrenceRule::new(EKRecurrenceFrequency::Daily)
            .with_until(1000.0 + 86_400.0);
        assert_eq!(until_rule.occurrences(1000.0, 10).len(), 2);

        let alarm = EKAlarm::new(-900.0);
        assert_eq!(alarm.fire_date(10_000.0), 9_100.0);

        let event = EKEvent {
            id: "ev-1".to_string(),
            title: "Standup".to_string(),
            start_date: 1000.0,
            end_date: 2000.0,
            calendar_id: "cal-1".to_string(),
            notes: None,
            location: None,
        };
        let recurring = RecurringEvent::new(
            event,
            EKRecurrenceRule::new(EKRecurrenceFrequency::Daily).with_count(2),
        );
        let expanded = recurring.occurrences(5);
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[1].start_date, 1000.0 + 86_400.0);
        assert_eq!(expanded[1].end_date, 2000.0 + 86_400.0);
    }

    #[test]
    fn labeled_values_and_name_styles() {
        let phone = CNLabeledValue::new("mobile", "+91 99999 99999");
        assert_eq!(phone.label, "mobile");
        assert_eq!(
            CNContactFormatter::string_from_name("Ana", "Sharma", CNContactNameStyle::FullName),
            "Ana Sharma"
        );
        assert_eq!(
            CNContactFormatter::string_from_name(
                "Ana",
                "Sharma",
                CNContactNameStyle::FamilyNameFirst
            ),
            "Sharma, Ana"
        );
        assert_eq!(
            CNContactFormatter::string_from_name("Ana", "Sharma", CNContactNameStyle::GivenNameOnly),
            "Ana"
        );
    }

    #[test]
    fn spritekit_nodes_measure_and_physics_world_applies_gravity() {
        let label = SKLabelNode::new("Score 42", 20.0);
        assert_eq!(label.width(), 8.0 * 20.0 * 0.6);
        let shape = SKShapeNode::circle(10.0, (255, 0, 0, 255));
        assert!((shape.area() - std::f64::consts::PI * 100.0).abs() < 1e-9);
        let rect = SKShapeNode::rect((3.0, 4.0), (0, 255, 0, 255));
        assert_eq!(rect.area(), 12.0);

        let mut camera = SKCameraNode::new((0.0, 0.0));
        camera.scale = 2.0;
        assert_eq!(camera.visible_size((390.0, 844.0)), (195.0, 422.0));

        let emitter = SKEmitterNode::new(100.0, 0.5);
        assert_eq!(emitter.particles_alive_at(0.25), 25.0);
        assert_eq!(emitter.particles_alive_at(10.0), 50.0);

        let mut world = SKPhysicsWorld::new((0.0, -9.8));
        let mut body = SKPhysicsBody::new(2.0);
        body.is_dynamic = true;
        world.add_body("ball", body);
        world.step(1.0);
        assert_eq!(world.body("ball").unwrap().velocity, (0.0, -9.8));
        let mut still = SKPhysicsBody::new(1.0);
        still.is_dynamic = false;
        world.add_body("wall", still);
        world.step(1.0);
        assert_eq!(world.body("wall").unwrap().velocity, (0.0, 0.0));
    }

    #[test]
    fn scenekit_material_action_physics_and_view_frames() {
        let material = SCNMaterial::new((255, 0, 0, 255))
            .with_roughness(2.0)
            .with_metalness(-1.0);
        assert_eq!(material.roughness, 1.0);
        assert_eq!(material.metalness, 0.0);

        let mut target = SCNActionTarget::new();
        target.run(&SCNAction::MoveBy {
            dx: 1.0,
            dy: 2.0,
            dz: 3.0,
            duration: 1.0,
        });
        target.run(&SCNAction::RotateBy {
            angle: 1.5,
            duration: 0.5,
        });
        target.run(&SCNAction::FadeTo {
            opacity: 0.5,
            duration: 0.5,
        });
        assert_eq!(target.position, (1.0, 2.0, 3.0));
        assert_eq!(target.rotation, 1.5);
        assert_eq!(target.opacity, 0.5);

        let mut body = SCNPhysicsBody::new(2.0);
        body.apply_force((4.0, 0.0, 0.0), 1.0);
        assert_eq!(body.velocity, (2.0, 0.0, 0.0));

        let mut view = SCNView::new("Main");
        view.render_frame();
        view.render_frame();
        assert_eq!(view.frames_rendered(), 2);
    }

    #[test]
    fn challenges_and_matches_move_through_their_states() {
        let mut challenge = GKChallenge::new("Ana", "Beat 100");
        challenge.accept().unwrap();
        assert!(challenge.accept().is_err());
        challenge.complete().unwrap();
        assert_eq!(challenge.state, GKChallengeState::Completed);

        let mut declined = GKChallenge::new("Ben", "Race");
        declined.decline().unwrap();
        assert!(declined.complete().is_err());

        let mut match_ = GKTurnBasedMatch::new("m-1", vec!["Ana".into(), "Ben".into()]);
        assert_eq!(match_.current_participant(), Some("Ana"));
        assert!(match_.take_turn("Ben", vec![1]).is_err());
        match_.take_turn("Ana", vec![1, 2]).unwrap();
        assert_eq!(match_.current_participant(), Some("Ben"));
        match_.take_turn("Ben", vec![3]).unwrap();
        assert_eq!(match_.turn_count(), 2);
        match_.end_match();
        assert!(match_.take_turn("Ana", vec![]).is_err());

        let mut live = GKMatch::new(vec!["Ana".into(), "Ben".into()]);
        live.send_data("Ana", vec![9]).unwrap();
        assert!(live.send_data("Cara", vec![9]).is_err());
        assert_eq!(live.sent().len(), 1);
    }

    #[test]
    fn cloudkit_query_filters_and_subscriptions_zones_shares() {
        let mut db = CKDatabase::new();
        db.set_network_available(true);
        let mut a = CKRecord::new("Note", "n-1");
        a.set("title", CKValue::Str("Shopping".to_string()));
        db.save_record(a).unwrap();
        let mut b = CKRecord::new("Note", "n-2");
        b.set("title", CKValue::Str("Work".to_string()));
        db.save_record(b).unwrap();
        let mut c = CKRecord::new("Task", "t-1");
        c.set("title", CKValue::Str("Shopping".to_string()));
        db.save_record(c).unwrap();

        let query = CKQuery::new("Note", "title", CKValue::Str("Shopping".to_string()));
        let found = query.execute(&db).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].get("title"), Some(&CKValue::Str("Shopping".to_string())));

        let mut center = SubscriptionCenter::new();
        center.register(CKSubscription::new("s-1", "Note", "A note changed"));
        center.register(CKSubscription::new("s-2", "Task", "A task changed"));
        assert_eq!(center.subscriptions_for("Note").len(), 1);
        assert_eq!(center.count(), 2);

        let mut zone = CKRecordZone::new("zone-1");
        zone.add_record("n-1");
        zone.add_record("n-1");
        assert_eq!(zone.record_ids.len(), 1);
        assert!(zone.contains("n-1"));

        let mut share = CKShare::new("n-1");
        share.add_participant("Ana");
        share.add_participant("Ana");
        assert_eq!(share.participants, vec!["Ana"]);
    }
}
