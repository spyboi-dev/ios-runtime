//! More Apple frameworks: MapKit, EventKit, Contacts, SpriteKit,
//! SceneKit, GameCenter, and CloudKit.
//!
//! Each framework is a state machine over values the host
//! supplies. Nothing here calls a real Apple service: MapKit and
//! GameCenter use a fixed test coordinate and a mock leaderboard,
//! CloudKit stores records in memory, and a typed error reports
//! the cases that need a network or an authorization the caller
//! has not granted.

use std::fmt;

pub mod cloudkit;
pub mod contacts;
pub mod eventkit;
pub mod gamecenter;
pub mod mapkit;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod scenekit;
pub mod spritekit;

pub use cloudkit::{CKContainer, CKDatabase, CKRecord, CKValue};
pub use contacts::{CNContact, CNContactStore};
pub use eventkit::{EKCalendar, EKEvent, EKEventStore, EKReminder};
pub use gamecenter::{GKAchievement, GKGameCenter, GKGameCenterViewController, GKLeaderboard, GKScore};
pub use mapkit::{CLLocationCoordinate2D, MKCoordinateRegion, MKCoordinateSpan, MKMapType, MKMapView, MKPointAnnotation};
pub use scenekit::{SCNCamera, SCNGeometry, SCNLight, SCNLightType, SCNNode, SCNScene, SCNVector3};
pub use spritekit::{ActionRunner, SKAction, SKPhysicsBody, SKScene, SKSpriteNode};
pub use round2::{
    CKQuery, CKRecordZone, CKShare, CKSubscription, CNContactFormatter, CNContactNameStyle,
    CNLabeledValue, EKAlarm, EKRecurrenceFrequency, EKRecurrenceRule,
    GKChallenge, GKChallengeState, GKMatch, GKTurnBasedMatch, MKAnnotationView, MKCircle,
    MKPolygon, MKPolyline, RecurringEvent, SCNAction, SCNActionTarget, SCNMaterial,
    SCNPhysicsBody, SCNView, SKCameraNode, SKEmitterNode, SKLabelNode, SKPhysicsWorld,
    SKShapeNode, SubscriptionCenter,
};
pub use round3::{
    AchievementProgress, ContactGroup, ContactSearch, EventSearch, Geofence, GeofenceSet,
    HitTester, LeaderboardSet, MapRoute, Matchmaker, Particle, ParticleBurst, QueryCursor,
    RecordSync, ReminderList, SceneManager, TileOverlay, find_scene_node, map_with_annotations,
    sprite_at,
};
pub use round4::{
    AchievementStore4, ActionSequence4, ActionTimeline4, AnnotationCluster4, ContactPredicate4,
    EventPredicate4, GroupDirectory4, LeaderboardSet4, LocalSearch4, MatchmakerQueue4, PhysicsWorld4,
    Place4, QueryPager4, RecurrenceExceptions4, ReminderStats4, SCNPhysicsWorld4, SceneQuery4,
    SceneTraversal4, ShareManager4, ShareRole4, TileTemplate4, TimedAction4, ZoneStore4,
    action_duration, cluster_annotations, contact_from_vcard, contact_to_vcard, region_contains,
    region_fitting, region_size_m,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameworkError {
    NotAuthorized(String),
    NotFound(String),
    Invalid(String),
    NetworkUnavailable(String),
    Unsupported(String),
}

impl fmt::Display for FrameworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAuthorized(m) => write!(f, "not authorized: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Invalid(m) => write!(f, "invalid: {m}"),
            Self::NetworkUnavailable(m) => write!(f, "network unavailable: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
        }
    }
}

impl std::error::Error for FrameworkError {}

#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use guest_memory::RealMapping;
    use native_executor::{enter_guest, GuestState};

    /// Run `mov x0, #21; ret` through the trampoline.
    fn run_guest_21() -> u64 {
        let code: [u8; 8] = [0xa0, 0x02, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let exec = RealMapping::new_exec(&code).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(0, 0);
        let ret = enter_guest(&mut state).expect("guest code runs");
        drop(stack);
        drop(exec);
        ret
    }

    #[test]
    fn map_event_sprite_gamecenter_returns_42() {
        // MapKit: a map with one annotation at Apple Park.
        let mut map = MKMapView::new();
        let mut annotation = MKPointAnnotation::new(CLLocationCoordinate2D::new(37.3349, -122.0090));
        annotation.title = Some("Apple Park".to_string());
        map.add_annotation(annotation);
        assert_eq!(map.annotation_count(), 1);
        assert_eq!(
            map.annotations()[0].coordinate,
            CLLocationCoordinate2D::new(37.3349, -122.0090)
        );

        // EventKit: one saved event in range.
        let mut store = EKEventStore::new();
        store.request_access();
        let event = EKEvent {
            id: String::new(),
            title: "Launch".to_string(),
            start_date: 1000.0,
            end_date: 2000.0,
            calendar_id: "cal-1".to_string(),
            notes: None,
            location: None,
        };
        let id = store.save_event(event).unwrap();
        assert!(store.event(&id).is_some());
        assert_eq!(store.events_in_range(0.0, 3000.0).len(), 1);

        // SpriteKit: a node moved to (21, 21) by an action.
        let mut node = SKSpriteNode::new((255, 0, 0, 255), (10.0, 10.0));
        node.position = (0.0, 0.0);
        let mut runner = ActionRunner::new(
            SKAction::MoveTo {
                x: 21.0,
                y: 21.0,
                duration: 1.0,
            },
            &node,
        );
        while !runner.is_done() {
            runner.update(&mut node, 0.25);
        }
        assert_eq!(node.position, (21.0, 21.0));

        // GameCenter: a posted score of 21.
        let mut gc = GKGameCenter::new();
        gc.authenticate_local_player();
        gc.submit_score("leaderboard-1", 21).unwrap();
        let top = gc.top_scores("leaderboard-1", 1).unwrap();
        assert_eq!(top[0].value, 21);

        // Guest returns 21; 21 + 21 = 42.
        assert_eq!(run_guest_21() + 21, 42);
    }
}
