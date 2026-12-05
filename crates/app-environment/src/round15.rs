//! App-environment round 15: Live Activities, Dynamic
//! Island layout, Focus filters, and App Shortcuts.
//!
//! A Live Activity shows glanceable state on the lock
//! screen and in the Dynamic Island. `LiveActivities15`
//! runs the lifecycle: start with attributes and an
//! initial content state, update the state (each update
//! carries a relevance score and an optional stale
//! date), and end with a dismissal policy. Updates to
//! an ended activity refuse, a stale activity revives
//! on its next update, and lock-screen ordering is by
//! relevance. Content states are capped at 4 KiB, as
//! ActivityKit requires.
//!
//! `island_layout15` computes Dynamic Island geometry
//! for the minimal, compact, and expanded
//! presentations, and `island_presentation15` picks the
//! presentation from how many activities are live.
//!
//! A Focus filter decides which apps may deliver
//! notifications while a Focus is on. `FocusFilter15`
//! holds the allowed set per Focus, always lets
//! time-sensitive notifications through, and
//! `active_focus15` resolves scheduled Focus windows
//! (including ones that wrap past midnight) by
//! priority.
//!
//! App Shortcuts are registered phrases with parameter
//! placeholders. `AppShortcuts15` validates phrases
//! (the application-name placeholder must be present,
//! parameters must be declared, phrases must be
//! unique), caps the registry, and renders an
//! invocation phrase by substituting parameter values.

/// ActivityKit's content-state size cap.
pub const MAX_CONTENT_STATE_BYTES15: usize = 4096;
/// Most Live Activities one app may run at once.
pub const MAX_ACTIVITIES15: usize = 5;

/// Lifecycle state of a Live Activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState15 {
    Active,
    Stale,
    Ended,
    Dismissed,
}

/// How an ended activity leaves the lock screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DismissalPolicy15 {
    Immediate,
    /// Dismiss at the given time (seconds).
    After(u64),
    Default,
}

/// One Live Activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActivity15 {
    pub id: String,
    pub attributes: String,
    pub content_state: Vec<u8>,
    pub relevance: u32,
    pub stale_date: Option<u64>,
    pub started_at: u64,
    pub state: ActivityState15,
    pub updates: u64,
    pub push_token: Option<String>,
    dismiss_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityError15 {
    DuplicateId { id: String },
    UnknownId { id: String },
    TooManyActivities,
    ContentTooLarge { bytes: usize },
    AlreadyEnded { id: String },
}

/// The Live Activities manager for one app.
#[derive(Debug, Default)]
pub struct LiveActivities15 {
    activities: Vec<LiveActivity15>,
}

impl LiveActivities15 {
    pub fn new15() -> Self {
        LiveActivities15 {
            activities: Vec::new(),
        }
    }

    fn find15(&mut self, id: &str) -> Option<&mut LiveActivity15> {
        self.activities.iter_mut().find(|a| a.id == id)
    }

    pub fn get15(&self, id: &str) -> Option<&LiveActivity15> {
        self.activities.iter().find(|a| a.id == id)
    }

    /// Start an activity. Ids are unique among live
    /// activities, at most `MAX_ACTIVITIES15` may be
    /// live at once, and the initial content state must
    /// fit the size cap.
    pub fn start15(
        &mut self,
        id: &str,
        attributes: &str,
        content_state: Vec<u8>,
        relevance: u32,
        stale_date: Option<u64>,
        now: u64,
    ) -> Result<(), ActivityError15> {
        if content_state.len() > MAX_CONTENT_STATE_BYTES15 {
            return Err(ActivityError15::ContentTooLarge {
                bytes: content_state.len(),
            });
        }
        let live = self
            .activities
            .iter()
            .filter(|a| matches!(a.state, ActivityState15::Active | ActivityState15::Stale))
            .count();
        if self.activities.iter().any(|a| {
            a.id == id && matches!(a.state, ActivityState15::Active | ActivityState15::Stale)
        }) {
            return Err(ActivityError15::DuplicateId { id: id.into() });
        }
        if live >= MAX_ACTIVITIES15 {
            return Err(ActivityError15::TooManyActivities);
        }
        self.activities.push(LiveActivity15 {
            id: id.into(),
            attributes: attributes.into(),
            content_state,
            relevance,
            stale_date,
            started_at: now,
            state: ActivityState15::Active,
            updates: 0,
            push_token: None,
            dismiss_at: None,
        });
        Ok(())
    }

    /// Update an activity's content state. A stale
    /// activity revives; an ended one refuses.
    pub fn update15(
        &mut self,
        id: &str,
        content_state: Vec<u8>,
        relevance: u32,
        stale_date: Option<u64>,
    ) -> Result<(), ActivityError15> {
        if content_state.len() > MAX_CONTENT_STATE_BYTES15 {
            return Err(ActivityError15::ContentTooLarge {
                bytes: content_state.len(),
            });
        }
        let a = self
            .find15(id)
            .ok_or_else(|| ActivityError15::UnknownId { id: id.into() })?;
        if matches!(a.state, ActivityState15::Ended | ActivityState15::Dismissed) {
            return Err(ActivityError15::AlreadyEnded { id: id.into() });
        }
        a.content_state = content_state;
        a.relevance = relevance;
        a.stale_date = stale_date;
        a.state = ActivityState15::Active;
        a.updates += 1;
        Ok(())
    }

    /// Rotate the push token (ActivityKit issues a new
    /// token when the old one is invalidated).
    pub fn set_push_token15(&mut self, id: &str, token: &str) -> Result<(), ActivityError15> {
        let a = self
            .find15(id)
            .ok_or_else(|| ActivityError15::UnknownId { id: id.into() })?;
        a.push_token = Some(token.into());
        Ok(())
    }

    /// End an activity with a dismissal policy. The
    /// final content state replaces the current one
    /// when supplied.
    pub fn end15(
        &mut self,
        id: &str,
        final_state: Option<Vec<u8>>,
        policy: DismissalPolicy15,
        now: u64,
    ) -> Result<(), ActivityError15> {
        if let Some(state) = &final_state {
            if state.len() > MAX_CONTENT_STATE_BYTES15 {
                return Err(ActivityError15::ContentTooLarge {
                    bytes: state.len(),
                });
            }
        }
        let a = self
            .find15(id)
            .ok_or_else(|| ActivityError15::UnknownId { id: id.into() })?;
        if matches!(a.state, ActivityState15::Ended | ActivityState15::Dismissed) {
            return Err(ActivityError15::AlreadyEnded { id: id.into() });
        }
        if let Some(state) = final_state {
            a.content_state = state;
        }
        a.state = ActivityState15::Ended;
        a.dismiss_at = Some(match policy {
            DismissalPolicy15::Immediate => now,
            DismissalPolicy15::After(at) => at.max(now),
            // The default policy keeps the activity for
            // up to four hours.
            DismissalPolicy15::Default => now + 4 * 3600,
        });
        Ok(())
    }

    /// Advance time: active activities past their stale
    /// date go stale, ended activities past their
    /// dismissal time are dismissed. Returns how many
    /// changed state.
    pub fn tick15(&mut self, now: u64) -> usize {
        let mut changed = 0;
        for a in &mut self.activities {
            match a.state {
                ActivityState15::Active => {
                    if let Some(stale) = a.stale_date {
                        if now >= stale {
                            a.state = ActivityState15::Stale;
                            changed += 1;
                        }
                    }
                }
                ActivityState15::Ended => {
                    if let Some(at) = a.dismiss_at {
                        if now >= at {
                            a.state = ActivityState15::Dismissed;
                            changed += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        changed
    }

    /// Live activities in lock-screen order: relevance
    /// descending, then earliest start first.
    pub fn lock_screen_order15(&self) -> Vec<&LiveActivity15> {
        let mut live: Vec<&LiveActivity15> = self
            .activities
            .iter()
            .filter(|a| matches!(a.state, ActivityState15::Active | ActivityState15::Stale))
            .collect();
        live.sort_by(|a, b| {
            b.relevance
                .cmp(&a.relevance)
                .then(a.started_at.cmp(&b.started_at))
        });
        live
    }

    /// How many activities are live.
    pub fn live_count15(&self) -> usize {
        self.activities
            .iter()
            .filter(|a| matches!(a.state, ActivityState15::Active | ActivityState15::Stale))
            .count()
    }
}

/// Dynamic Island presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandPresentation15 {
    Minimal,
    Compact,
    Expanded,
}

/// Pick the island presentation: no live activity
/// shows nothing (minimal with no content), one live
/// activity is compact (expanded while the user holds
/// it), and with several live activities the most
/// relevant is compact while the rest collapse to
/// minimal.
pub fn island_presentation15(live_count: usize, user_expanded: bool) -> IslandPresentation15 {
    if live_count == 0 {
        return IslandPresentation15::Minimal;
    }
    if user_expanded {
        IslandPresentation15::Expanded
    } else {
        IslandPresentation15::Compact
    }
}

/// Dynamic Island geometry in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IslandLayout15 {
    pub width: f64,
    pub height: f64,
    pub leading_width: f64,
    pub trailing_width: f64,
    pub center_height: f64,
    pub bottom_height: f64,
}

/// Compute island geometry. The hardware cutout is
/// 126x37; compact adds leading and trailing regions
/// around it, expanded grows to a card with leading,
/// trailing, center, and bottom regions sized from
/// the content heights, capped at the screen width
/// minus margins.
pub fn island_layout15(
    presentation: IslandPresentation15,
    leading_content: f64,
    trailing_content: f64,
    center_height: f64,
    bottom_height: f64,
    screen_width: f64,
) -> IslandLayout15 {
    const CUTOUT_W: f64 = 126.0;
    const CUTOUT_H: f64 = 37.0;
    const PAD: f64 = 12.0;
    match presentation {
        IslandPresentation15::Minimal => IslandLayout15 {
            width: CUTOUT_W + 2.0 * PAD,
            height: CUTOUT_H,
            leading_width: 0.0,
            trailing_width: 0.0,
            center_height: 0.0,
            bottom_height: 0.0,
        },
        IslandPresentation15::Compact => {
            let leading = leading_content.max(0.0);
            let trailing = trailing_content.max(0.0);
            IslandLayout15 {
                width: CUTOUT_W + leading + trailing + 2.0 * PAD,
                height: CUTOUT_H,
                leading_width: leading,
                trailing_width: trailing,
                center_height: 0.0,
                bottom_height: 0.0,
            }
        }
        IslandPresentation15::Expanded => {
            let width = (screen_width - 2.0 * PAD).max(CUTOUT_W + 2.0 * PAD);
            let center = center_height.max(0.0);
            let bottom = bottom_height.max(0.0);
            IslandLayout15 {
                width,
                height: CUTOUT_H + center + bottom + PAD,
                leading_width: leading_content.max(0.0),
                trailing_width: trailing_content.max(0.0),
                center_height: center,
                bottom_height: bottom,
            }
        }
    }
}

/// What a Focus filter does with a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusVerdict15 {
    Deliver,
    Silence,
}

/// One Focus mode's filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusFilter15 {
    pub focus_id: String,
    /// Apps allowed to deliver while this Focus is on.
    pub allowed_apps: Vec<String>,
    /// Time-sensitive notifications always deliver.
    pub allow_time_sensitive: bool,
}

impl FocusFilter15 {
    pub fn verdict15(&self, app_id: &str, time_sensitive: bool) -> FocusVerdict15 {
        if time_sensitive && self.allow_time_sensitive {
            return FocusVerdict15::Deliver;
        }
        if self.allowed_apps.iter().any(|a| a == app_id) {
            FocusVerdict15::Deliver
        } else {
            FocusVerdict15::Silence
        }
    }
}

/// A scheduled Focus window in minutes since midnight.
/// `end <= start` wraps past midnight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSchedule15 {
    pub focus_id: String,
    pub start_minute: u32,
    pub end_minute: u32,
    /// Higher wins when windows overlap.
    pub priority: u32,
}

impl FocusSchedule15 {
    pub fn covers15(&self, minute: u32) -> bool {
        let minute = minute % 1440;
        if self.start_minute <= self.end_minute {
            minute >= self.start_minute && minute < self.end_minute
        } else {
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

/// Resolve which scheduled Focus is active at a minute:
/// the covering window with the highest priority (ties
/// break by focus id for determinism).
pub fn active_focus15(schedules: &[FocusSchedule15], minute: u32) -> Option<&FocusSchedule15> {
    schedules
        .iter()
        .filter(|s| s.covers15(minute))
        .max_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then(b.focus_id.cmp(&a.focus_id))
        })
}

/// A declared shortcut parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutParameter15 {
    pub name: String,
    /// "String", "Number", "Boolean", or an entity type.
    pub kind: String,
}

/// One registered App Shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppShortcut15 {
    pub id: String,
    /// Phrase template; must contain
    /// `${applicationName}` or the app name, and may
    /// contain `${param}` placeholders.
    pub phrase: String,
    pub parameters: Vec<ShortcutParameter15>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutError15 {
    DuplicateId { id: String },
    DuplicatePhrase { phrase: String },
    MissingAppName { id: String },
    UndeclaredParameter { id: String, parameter: String },
    RegistryFull,
    UnknownId { id: String },
    MissingValue { parameter: String },
}

/// Most shortcuts one app may register.
pub const MAX_SHORTCUTS15: usize = 10;

fn placeholders15(phrase: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = phrase;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                out.push(after[..end].to_string());
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    out
}

/// The App Shortcuts registry for one app.
#[derive(Debug)]
pub struct AppShortcuts15 {
    app_name: String,
    shortcuts: Vec<AppShortcut15>,
}

impl AppShortcuts15 {
    pub fn new15(app_name: &str) -> Self {
        AppShortcuts15 {
            app_name: app_name.into(),
            shortcuts: Vec::new(),
        }
    }

    /// Register a shortcut. The phrase must name the
    /// app (placeholder or literal name), every
    /// placeholder must be a declared parameter (or
    /// the application name), ids and phrases are
    /// unique, and the registry holds at most
    /// `MAX_SHORTCUTS15`.
    pub fn register15(&mut self, shortcut: AppShortcut15) -> Result<(), ShortcutError15> {
        if self.shortcuts.len() >= MAX_SHORTCUTS15 {
            return Err(ShortcutError15::RegistryFull);
        }
        if self.shortcuts.iter().any(|s| s.id == shortcut.id) {
            return Err(ShortcutError15::DuplicateId {
                id: shortcut.id.clone(),
            });
        }
        if self
            .shortcuts
            .iter()
            .any(|s| s.phrase == shortcut.phrase)
        {
            return Err(ShortcutError15::DuplicatePhrase {
                phrase: shortcut.phrase.clone(),
            });
        }
        let placeholders = placeholders15(&shortcut.phrase);
        let names_app = placeholders.iter().any(|p| p == "applicationName")
            || shortcut.phrase.contains(&self.app_name);
        if !names_app {
            return Err(ShortcutError15::MissingAppName {
                id: shortcut.id.clone(),
            });
        }
        for p in &placeholders {
            if p != "applicationName"
                && !shortcut.parameters.iter().any(|param| &param.name == p)
            {
                return Err(ShortcutError15::UndeclaredParameter {
                    id: shortcut.id.clone(),
                    parameter: p.clone(),
                });
            }
        }
        self.shortcuts.push(shortcut);
        Ok(())
    }

    /// Render the invocation phrase with parameter
    /// values substituted. Every declared parameter
    /// used in the phrase needs a value.
    pub fn render_phrase15(
        &self,
        id: &str,
        values: &[(&str, &str)],
    ) -> Result<String, ShortcutError15> {
        let shortcut = self
            .shortcuts
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| ShortcutError15::UnknownId { id: id.into() })?;
        let mut out = shortcut.phrase.replace("${applicationName}", &self.app_name);
        for p in placeholders15(&shortcut.phrase) {
            if p == "applicationName" {
                continue;
            }
            let value = values
                .iter()
                .find(|(name, _)| *name == p)
                .map(|(_, v)| *v)
                .ok_or_else(|| ShortcutError15::MissingValue {
                    parameter: p.clone(),
                })?;
            out = out.replace(&format!("${{{p}}}"), value);
        }
        Ok(out)
    }

    pub fn count15(&self) -> usize {
        self.shortcuts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_lifecycle_start_update_end() {
        let mut m = LiveActivities15::new15();
        m.start15("game", "match", vec![1, 2], 50, Some(1000), 100)
            .unwrap();
        assert_eq!(m.live_count15(), 1);
        m.update15("game", vec![3, 4, 5], 80, Some(2000)).unwrap();
        let a = m.get15("game").unwrap();
        assert_eq!(a.content_state, vec![3, 4, 5]);
        assert_eq!(a.relevance, 80);
        assert_eq!(a.updates, 1);
        m.end15("game", Some(vec![9]), DismissalPolicy15::Immediate, 500)
            .unwrap();
        assert_eq!(m.get15("game").unwrap().state, ActivityState15::Ended);
        assert_eq!(m.live_count15(), 0);
        m.tick15(500);
        assert_eq!(m.get15("game").unwrap().state, ActivityState15::Dismissed);
        // Updating an ended activity refuses.
        assert_eq!(
            m.update15("game", vec![], 0, None),
            Err(ActivityError15::AlreadyEnded { id: "game".into() })
        );
    }

    #[test]
    fn stale_activity_revives_on_update() {
        let mut m = LiveActivities15::new15();
        m.start15("a", "x", vec![], 10, Some(200), 100).unwrap();
        assert_eq!(m.tick15(150), 0);
        assert_eq!(m.tick15(200), 1);
        assert_eq!(m.get15("a").unwrap().state, ActivityState15::Stale);
        m.update15("a", vec![1], 10, Some(900)).unwrap();
        assert_eq!(m.get15("a").unwrap().state, ActivityState15::Active);
    }

    #[test]
    fn activity_limits_are_enforced() {
        let mut m = LiveActivities15::new15();
        assert_eq!(
            m.start15("big", "x", vec![0; MAX_CONTENT_STATE_BYTES15 + 1], 0, None, 0),
            Err(ActivityError15::ContentTooLarge {
                bytes: MAX_CONTENT_STATE_BYTES15 + 1
            })
        );
        for i in 0..MAX_ACTIVITIES15 {
            m.start15(&format!("a{i}"), "x", vec![], 0, None, 0).unwrap();
        }
        assert_eq!(
            m.start15("a0", "x", vec![], 0, None, 0),
            Err(ActivityError15::DuplicateId { id: "a0".into() })
        );
        assert_eq!(
            m.start15("extra", "x", vec![], 0, None, 0),
            Err(ActivityError15::TooManyActivities)
        );
        assert_eq!(
            m.update15("nope", vec![], 0, None),
            Err(ActivityError15::UnknownId { id: "nope".into() })
        );
    }

    #[test]
    fn lock_screen_orders_by_relevance() {
        let mut m = LiveActivities15::new15();
        m.start15("low", "x", vec![], 10, None, 100).unwrap();
        m.start15("high", "x", vec![], 90, None, 200).unwrap();
        m.start15("mid", "x", vec![], 50, None, 150).unwrap();
        let order: Vec<&str> = m
            .lock_screen_order15()
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(order, vec!["high", "mid", "low"]);
    }

    #[test]
    fn dismissal_policies_schedule_dismissal() {
        let mut m = LiveActivities15::new15();
        m.start15("a", "x", vec![], 0, None, 0).unwrap();
        m.end15("a", None, DismissalPolicy15::After(1000), 100).unwrap();
        m.tick15(999);
        assert_eq!(m.get15("a").unwrap().state, ActivityState15::Ended);
        m.tick15(1000);
        assert_eq!(m.get15("a").unwrap().state, ActivityState15::Dismissed);
        // Default keeps it four hours.
        let mut m = LiveActivities15::new15();
        m.start15("b", "x", vec![], 0, None, 0).unwrap();
        m.end15("b", None, DismissalPolicy15::Default, 0).unwrap();
        m.tick15(4 * 3600 - 1);
        assert_eq!(m.get15("b").unwrap().state, ActivityState15::Ended);
        m.tick15(4 * 3600);
        assert_eq!(m.get15("b").unwrap().state, ActivityState15::Dismissed);
    }

    #[test]
    fn island_presentations_follow_live_count() {
        assert_eq!(island_presentation15(0, false), IslandPresentation15::Minimal);
        assert_eq!(island_presentation15(1, false), IslandPresentation15::Compact);
        assert_eq!(island_presentation15(3, false), IslandPresentation15::Compact);
        assert_eq!(island_presentation15(1, true), IslandPresentation15::Expanded);
        assert_eq!(island_presentation15(0, true), IslandPresentation15::Minimal);
    }

    #[test]
    fn island_layout_geometry() {
        let minimal = island_layout15(IslandPresentation15::Minimal, 0.0, 0.0, 0.0, 0.0, 393.0);
        assert_eq!(minimal.width, 150.0);
        assert_eq!(minimal.height, 37.0);
        let compact = island_layout15(IslandPresentation15::Compact, 24.0, 30.0, 0.0, 0.0, 393.0);
        assert_eq!(compact.width, 126.0 + 24.0 + 30.0 + 24.0);
        assert_eq!(compact.leading_width, 24.0);
        let expanded =
            island_layout15(IslandPresentation15::Expanded, 40.0, 40.0, 60.0, 44.0, 393.0);
        assert_eq!(expanded.width, 369.0);
        assert_eq!(expanded.height, 37.0 + 60.0 + 44.0 + 12.0);
        assert_eq!(expanded.center_height, 60.0);
    }

    #[test]
    fn focus_filter_verdicts() {
        let f = FocusFilter15 {
            focus_id: "work".into(),
            allowed_apps: vec!["com.mail".into()],
            allow_time_sensitive: true,
        };
        assert_eq!(f.verdict15("com.mail", false), FocusVerdict15::Deliver);
        assert_eq!(f.verdict15("com.social", false), FocusVerdict15::Silence);
        assert_eq!(f.verdict15("com.social", true), FocusVerdict15::Deliver);
        let strict = FocusFilter15 {
            allow_time_sensitive: false,
            ..f.clone()
        };
        assert_eq!(strict.verdict15("com.social", true), FocusVerdict15::Silence);
    }

    #[test]
    fn focus_schedules_wrap_and_prioritize() {
        let night = FocusSchedule15 {
            focus_id: "sleep".into(),
            start_minute: 22 * 60,
            end_minute: 7 * 60,
            priority: 5,
        };
        assert!(night.covers15(23 * 60));
        assert!(night.covers15(3 * 60));
        assert!(!night.covers15(12 * 60));
        let work = FocusSchedule15 {
            focus_id: "work".into(),
            start_minute: 9 * 60,
            end_minute: 17 * 60,
            priority: 1,
        };
        let schedules = vec![night, work];
        assert_eq!(
            active_focus15(&schedules, 10 * 60).unwrap().focus_id,
            "work"
        );
        assert_eq!(
            active_focus15(&schedules, 23 * 60 + 30).unwrap().focus_id,
            "sleep"
        );
        assert!(active_focus15(&schedules, 18 * 60).is_none());
    }

    fn shortcut15(id: &str, phrase: &str) -> AppShortcut15 {
        AppShortcut15 {
            id: id.into(),
            phrase: phrase.into(),
            parameters: vec![ShortcutParameter15 {
                name: "drink".into(),
                kind: "String".into(),
            }],
        }
    }

    #[test]
    fn shortcuts_register_and_render() {
        let mut reg = AppShortcuts15::new15("Brew");
        reg.register15(shortcut15(
            "order",
            "Order a ${drink} in ${applicationName}",
        ))
        .unwrap();
        assert_eq!(reg.count15(), 1);
        assert_eq!(
            reg.render_phrase15("order", &[("drink", "latte")]),
            Ok("Order a latte in Brew".to_string())
        );
        assert_eq!(
            reg.render_phrase15("order", &[]),
            Err(ShortcutError15::MissingValue {
                parameter: "drink".into()
            })
        );
        assert_eq!(
            reg.render_phrase15("nope", &[]),
            Err(ShortcutError15::UnknownId { id: "nope".into() })
        );
    }

    #[test]
    fn shortcut_validation_refuses_bad_phrases() {
        let mut reg = AppShortcuts15::new15("Brew");
        assert_eq!(
            reg.register15(shortcut15("x", "Order a ${drink}")),
            Err(ShortcutError15::MissingAppName { id: "x".into() })
        );
        assert_eq!(
            reg.register15(shortcut15("y", "Order a ${size} in ${applicationName}")),
            Err(ShortcutError15::UndeclaredParameter {
                id: "y".into(),
                parameter: "size".into()
            })
        );
        // The literal app name also satisfies the rule.
        reg.register15(shortcut15("z", "Order a ${drink} in Brew"))
            .unwrap();
        assert_eq!(
            reg.register15(shortcut15("z", "Other ${applicationName}")),
            Err(ShortcutError15::DuplicateId { id: "z".into() })
        );
        assert_eq!(
            reg.register15(shortcut15("w", "Order a ${drink} in Brew")),
            Err(ShortcutError15::DuplicatePhrase {
                phrase: "Order a ${drink} in Brew".into()
            })
        );
    }

    #[test]
    fn shortcut_registry_caps_at_ten() {
        let mut reg = AppShortcuts15::new15("Brew");
        for i in 0..MAX_SHORTCUTS15 {
            reg.register15(shortcut15(
                &format!("s{i}"),
                &format!("Phrase {i} in ${{applicationName}}"),
            ))
            .unwrap();
        }
        assert_eq!(
            reg.register15(shortcut15("extra", "Extra ${applicationName}")),
            Err(ShortcutError15::RegistryFull)
        );
    }
}
