//! App-environment round 12: widget reload coordination
//! across kinds, and notification action planning.
//!
//! Round 8 budgets reloads for one widget kind against
//! one rolling window. A real app ships several kinds,
//! and WidgetCenter reloads them against one shared
//! system budget: one chatty kind can starve the others,
//! reload requests for the same kind arrive in bursts
//! and should coalesce into one charged reload, and the
//! next refresh time comes from the timeline itself
//! (the next entry boundary or the current entry's
//! stale date), pushed out to the budget reset when the
//! budget is spent. `WidgetReloadCoordinator12` holds a
//! per-kind round 8 budget under one global budget,
//! coalesces bursts inside a window (a much more
//! relevant request breaks through), charges a reload
//! only when both budgets grant it, and plans the next
//! refresh per kind. `reload_all12` is
//! `WidgetCenter.reloadAllTimelines`: every kind is
//! asked once, each answer is recorded.
//!
//! Round 5 routes a notification response by category.
//! What the user can tap before that response exists is
//! a planning problem: authentication-required and
//! foreground actions cannot complete from a locked
//! device without an unlock, destructive actions belong
//! last, text-input actions need their text validated,
//! and a category with more actions than the surface
//! shows overflows in declared order.
//! `plan_notification_actions12` orders and dispositions
//! a category's actions for a device context, and
//! `validate_action_response12` checks a response
//! against the plan before round 5 routes it.

use crate::round5::{NotificationAction5, NotificationCategory5, ACTION_DEFAULT5, ACTION_DISMISS5};
use crate::round8::{
    ReloadDecision8, ReloadOrigin8, TimelineEntry8, WidgetReloadBudget8,
    WidgetTimeline8, BORROW_RELEVANCE8, SCARCE_RELEVANCE_THRESHOLD8,
};
use crate::EnvError;
use std::collections::HashMap;

// ---------------------------------------------------------------------
// Widget reload coordination
// ---------------------------------------------------------------------

/// A widget family a kind can render in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetFamily12 {
    SystemSmall,
    SystemMedium,
    SystemLarge,
    SystemExtraLarge,
    AccessoryCircular,
    AccessoryRectangular,
    AccessoryInline,
}

/// Why a coordinated reload did not charge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadDefer12 {
    /// The kind's own budget is spent.
    KindBudgetExhausted,
    /// The shared budget is spent.
    GlobalBudgetExhausted,
    /// Relevance too low while a budget is scarce.
    LowRelevanceWhenScarce,
    /// No kind registered under that name.
    UnknownKind,
}

/// The coordinator's answer to one reload request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatedReload12 {
    /// Charged against both budgets.
    Granted,
    /// Charged by borrowing past a spent budget.
    GrantedBorrowed,
    /// Merged into the kind's recent granted reload;
    /// `merged` counts requests merged so far into it.
    Coalesced { merged: usize },
    /// System reloads never charge.
    SystemGranted,
    /// Refused for now; `retry_at` is when a budget
    /// frees a unit, when that is the blocker.
    Deferred {
        reason: ReloadDefer12,
        retry_at: Option<i64>,
    },
}

impl CoordinatedReload12 {
    /// True when the widget should reload now.
    pub fn reloads_now12(&self) -> bool {
        matches!(
            self,
            CoordinatedReload12::Granted
                | CoordinatedReload12::GrantedBorrowed
                | CoordinatedReload12::Coalesced { .. }
                | CoordinatedReload12::SystemGranted
        )
    }

    /// True when a budget unit was spent.
    pub fn charged12(&self) -> bool {
        matches!(
            self,
            CoordinatedReload12::Granted | CoordinatedReload12::GrantedBorrowed
        )
    }
}

/// One journal line of the coordinator.
#[derive(Debug, Clone, PartialEq)]
pub struct ReloadJournal12 {
    pub sequence: u64,
    pub at: i64,
    pub kind: String,
    pub family: Option<WidgetFamily12>,
    pub relevance: f64,
    pub origin: ReloadOrigin8,
    pub decision: CoordinatedReload12,
}

/// Why a kind's next refresh lands where it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshReason12 {
    /// The next timeline entry takes effect.
    EntryBoundary,
    /// The current entry goes stale.
    StaleExpiry,
    /// The timeline is empty; the default interval runs.
    DefaultInterval,
    /// A budget must free a unit first.
    BudgetReset,
}

/// The next refresh planned for one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshPlan12 {
    pub at: i64,
    pub reason: RefreshReason12,
    /// True when a reload at `at` would be charged
    /// against remaining budget.
    pub budget_available: bool,
}

#[derive(Debug, Clone)]
struct KindState12 {
    budget: WidgetReloadBudget8,
    families: Vec<WidgetFamily12>,
    timelines: HashMap<WidgetFamily12, WidgetTimeline8>,
    last_granted_at: Option<i64>,
    last_relevance: f64,
    merged_into_last: usize,
}

/// Reload coordination over every widget kind an app
/// ships: per-kind budgets under one global budget,
/// burst coalescing, and timeline-driven refresh
/// planning.
#[derive(Debug, Clone)]
pub struct WidgetReloadCoordinator12 {
    global: WidgetReloadBudget8,
    kinds: HashMap<String, KindState12>,
    coalesce_secs: i64,
    breakthrough_delta: f64,
    default_interval_secs: i64,
    journal: Vec<ReloadJournal12>,
}

impl WidgetReloadCoordinator12 {
    /// `global_budget` is the shared daily reload
    /// budget; requests for one kind within
    /// `coalesce_secs` of its last granted reload merge
    /// into it unless their relevance beats the last
    /// granted relevance by `breakthrough_delta`.
    pub fn new12(global_budget: usize, coalesce_secs: i64) -> Self {
        Self {
            global: WidgetReloadBudget8::new(global_budget),
            kinds: HashMap::new(),
            coalesce_secs: coalesce_secs.max(0),
            breakthrough_delta: 0.25,
            default_interval_secs: 3_600,
            journal: Vec::new(),
        }
    }

    pub fn with_breakthrough_delta12(mut self, delta: f64) -> Self {
        if delta.is_finite() {
            self.breakthrough_delta = delta.clamp(0.0, 1.0);
        }
        self
    }

    pub fn with_default_interval12(mut self, secs: i64) -> Self {
        self.default_interval_secs = secs.max(1);
        self
    }

    /// Register one widget kind with its own daily
    /// budget and the families it renders in.
    pub fn register_kind12(&mut self, kind: &str, budget: usize, families: Vec<WidgetFamily12>) {
        self.kinds.insert(
            kind.to_string(),
            KindState12 {
                budget: WidgetReloadBudget8::new(budget),
                families,
                timelines: HashMap::new(),
                last_granted_at: None,
                last_relevance: 0.0,
                merged_into_last: 0,
            },
        );
    }

    pub fn kind_count12(&self) -> usize {
        self.kinds.len()
    }

    pub fn families12(&self, kind: &str) -> &[WidgetFamily12] {
        self.kinds
            .get(kind)
            .map(|state| state.families.as_slice())
            .unwrap_or(&[])
    }

    /// Install the timeline a kind serves for one
    /// family.
    pub fn set_timeline12(&mut self, kind: &str, family: WidgetFamily12, timeline: WidgetTimeline8) {
        if let Some(state) = self.kinds.get_mut(kind) {
            state.timelines.insert(family, timeline);
        }
    }

    pub fn journal12(&self) -> &[ReloadJournal12] {
        &self.journal
    }

    /// Reloads charged across every kind, lifetime.
    pub fn charged_total12(&self) -> usize {
        self.global.granted_total8()
    }

    /// Journal entries whose decision charged a budget.
    pub fn charged_journal_count12(&self) -> usize {
        self.journal.iter().filter(|e| e.decision.charged12()).count()
    }

    pub fn global_remaining12(&self, now: i64) -> usize {
        self.global.remaining_budget8(now)
    }

    pub fn kind_remaining12(&self, kind: &str, now: i64) -> Option<usize> {
        self.kinds.get(kind).map(|s| s.budget.remaining_budget8(now))
    }

    /// Round 8's grant rule as a peek, so the
    /// coordinator can ask both budgets before charging
    /// either.
    fn would_grant12(budget: &WidgetReloadBudget8, now: i64, relevance: f64) -> Option<ReloadDefer12> {
        let total = budget.budget8();
        let used = budget.used_in_window8(now);
        if used < total {
            let remaining = total - used;
            if remaining * 4 < total && relevance < SCARCE_RELEVANCE_THRESHOLD8 {
                return Some(ReloadDefer12::LowRelevanceWhenScarce);
            }
            return None;
        }
        if relevance >= BORROW_RELEVANCE8 && used < total + total / 10 {
            return None;
        }
        Some(ReloadDefer12::KindBudgetExhausted)
    }

    fn record12(
        &mut self,
        now: i64,
        kind: &str,
        family: Option<WidgetFamily12>,
        relevance: f64,
        origin: ReloadOrigin8,
        decision: CoordinatedReload12,
    ) -> CoordinatedReload12 {
        self.journal.push(ReloadJournal12 {
            sequence: self.journal.len() as u64 + 1,
            at: now,
            kind: kind.to_string(),
            family,
            relevance,
            origin,
            decision: decision.clone(),
        });
        decision
    }

    /// Ask to reload one kind at `now`.
    pub fn request_reload12(
        &mut self,
        kind: &str,
        family: Option<WidgetFamily12>,
        now: i64,
        relevance: f64,
        origin: ReloadOrigin8,
    ) -> Result<CoordinatedReload12, EnvError> {
        if !(0.0..=1.0).contains(&relevance) {
            return Err(EnvError::InvalidState(format!(
                "relevance {relevance} is outside 0..1"
            )));
        }
        if origin == ReloadOrigin8::System {
            return Ok(self.record12(
                now,
                kind,
                family,
                relevance,
                origin,
                CoordinatedReload12::SystemGranted,
            ));
        }
        let Some(state) = self.kinds.get(kind) else {
            return Ok(self.record12(
                now,
                kind,
                family,
                relevance,
                origin,
                CoordinatedReload12::Deferred {
                    reason: ReloadDefer12::UnknownKind,
                    retry_at: None,
                },
            ));
        };
        // Burst coalescing: merge into the kind's recent
        // granted reload unless this request is much more
        // relevant than the one that charged.
        if let Some(last) = state.last_granted_at {
            let within = now - last <= self.coalesce_secs && now >= last;
            let breakthrough = relevance > state.last_relevance + self.breakthrough_delta;
            if within && !breakthrough {
                let state = self.kinds.get_mut(kind).unwrap();
                state.merged_into_last += 1;
                if relevance > state.last_relevance {
                    state.last_relevance = relevance;
                }
                let merged = state.merged_into_last;
                return Ok(self.record12(
                    now,
                    kind,
                    family,
                    relevance,
                    origin,
                    CoordinatedReload12::Coalesced { merged },
                ));
            }
        }
        // Both budgets must grant before either charges.
        let kind_block = Self::would_grant12(&state.budget, now, relevance);
        let global_block = Self::would_grant12(&self.global, now, relevance);
        if let Some(block) = kind_block.or(global_block) {
            let (reason, retry_at) = match block {
                ReloadDefer12::KindBudgetExhausted if kind_block.is_some() => (
                    ReloadDefer12::KindBudgetExhausted,
                    state.budget.next_reset8(now),
                ),
                ReloadDefer12::KindBudgetExhausted => (
                    ReloadDefer12::GlobalBudgetExhausted,
                    self.global.next_reset8(now),
                ),
                other => (other, None),
            };
            return Ok(self.record12(
                now,
                kind,
                family,
                relevance,
                origin,
                CoordinatedReload12::Deferred { reason, retry_at },
            ));
        }
        let kind_decision = self
            .kinds
            .get_mut(kind)
            .unwrap()
            .budget
            .request_reload8(now, relevance, ReloadOrigin8::App)?;
        let global_decision = self.global.request_reload8(now, relevance, ReloadOrigin8::App)?;
        let decision = if kind_decision == ReloadDecision8::GrantedBorrowed
            || global_decision == ReloadDecision8::GrantedBorrowed
        {
            CoordinatedReload12::GrantedBorrowed
        } else {
            CoordinatedReload12::Granted
        };
        let state = self.kinds.get_mut(kind).unwrap();
        state.last_granted_at = Some(now);
        state.last_relevance = relevance;
        state.merged_into_last = 0;
        Ok(self.record12(now, kind, family, relevance, origin, decision))
    }

    /// Reload every registered kind once
    /// (`reloadAllTimelines`), in kind-name order.
    /// Returns each kind's decision.
    pub fn reload_all12(
        &mut self,
        now: i64,
        relevance: f64,
    ) -> Result<Vec<(String, CoordinatedReload12)>, EnvError> {
        let mut kinds: Vec<String> = self.kinds.keys().cloned().collect();
        kinds.sort();
        let mut out = Vec::new();
        for kind in kinds {
            let decision = self.request_reload12(&kind, None, now, relevance, ReloadOrigin8::App)?;
            out.push((kind, decision));
        }
        Ok(out)
    }

    /// Plan the next refresh for one kind: the earliest
    /// timeline event across its families (next entry
    /// boundary or current entry going stale), pushed
    /// out to the budget reset when no budget remains.
    pub fn next_refresh12(&self, kind: &str, now: i64) -> Option<RefreshPlan12> {
        let state = self.kinds.get(kind)?;
        let mut best: Option<(i64, RefreshReason12)> = None;
        let mut consider = |at: i64, reason: RefreshReason12| {
            if at > now && best.map_or(true, |(b, _)| at < b) {
                best = Some((at, reason));
            }
        };
        for timeline in state.timelines.values() {
            if let Some(next) = timeline.next_entry8(now) {
                consider(next.date, RefreshReason12::EntryBoundary);
            }
            if let Some(current) = timeline.current_entry8(now) {
                if let Some(stale) = current.stale_date {
                    consider(stale, RefreshReason12::StaleExpiry);
                }
            }
        }
        let (mut at, mut reason) = match best {
            Some(found) => found,
            None => (now + self.default_interval_secs, RefreshReason12::DefaultInterval),
        };
        let kind_left = state.budget.remaining_budget8(now);
        let global_left = self.global.remaining_budget8(now);
        let budget_available = kind_left > 0 && global_left > 0;
        if !budget_available {
            let reset = [state.budget.next_reset8(now), self.global.next_reset8(now)]
                .into_iter()
                .flatten()
                .max();
            if let Some(reset) = reset {
                if reset > at {
                    at = reset;
                    reason = RefreshReason12::BudgetReset;
                }
            }
        }
        Some(RefreshPlan12 {
            at,
            reason,
            budget_available,
        })
    }
}

/// A timeline with one entry per date, for callers
/// building timelines inline.
pub fn timeline_of12(entries: Vec<(i64, Option<i64>, &str)>) -> WidgetTimeline8 {
    let mut timeline = WidgetTimeline8::new();
    for (date, stale, payload) in entries {
        let mut entry = TimelineEntry8::new(date, payload);
        entry.stale_date = stale;
        timeline.add_entry8(entry);
    }
    timeline
}

// ---------------------------------------------------------------------
// Notification action planning
// ---------------------------------------------------------------------

/// The device context actions are planned for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationContext12 {
    /// The device is locked.
    pub locked: bool,
    /// The app is in the foreground.
    pub app_foreground: bool,
    /// Most actions the surface shows before overflow.
    pub max_visible_actions: usize,
    /// Longest text a text-input action accepts.
    pub max_text_len: usize,
}

impl NotificationContext12 {
    pub fn standard12() -> Self {
        Self {
            locked: false,
            app_foreground: false,
            max_visible_actions: 4,
            max_text_len: 500,
        }
    }
}

/// How one planned action can be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionDisposition12 {
    /// Tappable now.
    Available,
    /// Needs the device unlocked first (authentication
    /// required, or the action opens the app).
    RequiresUnlock,
    /// Needs typed text before it can complete.
    RequiresText,
}

/// One action in a plan, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAction12 {
    pub identifier: String,
    pub title: String,
    pub disposition: ActionDisposition12,
    pub destructive: bool,
    pub opens_app: bool,
}

/// The action plan for one category in one context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationActionPlan12 {
    pub category: String,
    /// Visible actions in display order: non-destructive
    /// first (declared order), destructive last.
    pub visible: Vec<PlannedAction12>,
    /// Actions past the visible cap, in display order.
    pub overflow: Vec<PlannedAction12>,
    /// True when dismissing counts as a response.
    pub custom_dismiss: bool,
}

impl NotificationActionPlan12 {
    pub fn planned12(&self, identifier: &str) -> Option<&PlannedAction12> {
        self.visible
            .iter()
            .chain(self.overflow.iter())
            .find(|a| a.identifier == identifier)
    }

    pub fn visible_ids12(&self) -> Vec<&str> {
        self.visible.iter().map(|a| a.identifier.as_str()).collect()
    }
}

fn disposition12(action: &NotificationAction5, context: &NotificationContext12) -> ActionDisposition12 {
    if context.locked && (action.requires_auth || action.opens_app) {
        return ActionDisposition12::RequiresUnlock;
    }
    if action.text_input.is_some() {
        return ActionDisposition12::RequiresText;
    }
    ActionDisposition12::Available
}

/// Plan a category's actions for a context: destructive
/// actions sort last, the visible cap splits the rest
/// into overflow, and locked devices gate
/// authentication-required and app-opening actions
/// behind an unlock.
pub fn plan_notification_actions12(
    category: &NotificationCategory5,
    context: &NotificationContext12,
) -> NotificationActionPlan12 {
    let mut planned: Vec<PlannedAction12> = category
        .actions
        .iter()
        .map(|action| PlannedAction12 {
            identifier: action.identifier.clone(),
            title: action.title.clone(),
            disposition: disposition12(action, context),
            destructive: action.destructive,
            opens_app: action.opens_app,
        })
        .collect();
    // Stable sort: destructive last, declared order kept
    // within each group.
    planned.sort_by_key(|a| a.destructive);
    let cap = context.max_visible_actions.max(1);
    let overflow = if planned.len() > cap {
        planned.split_off(cap)
    } else {
        Vec::new()
    };
    NotificationActionPlan12 {
        category: category.identifier.clone(),
        visible: planned,
        overflow,
        custom_dismiss: category.custom_dismiss,
    }
}

/// Why a response cannot be routed yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseRefusal12 {
    UnknownAction { identifier: String },
    /// The action sits in overflow; the surface never
    /// offered it.
    ActionNotVisible { identifier: String },
    RequiresUnlock { identifier: String },
    MissingText { identifier: String },
    EmptyText { identifier: String },
    TextTooLong { identifier: String, len: usize, max: usize },
    /// Dismiss is not a response for this category.
    DismissNotAResponse,
}

/// A response that passed validation, ready for round
/// 5's router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedResponse12 {
    pub category: String,
    pub action: String,
    pub user_text: Option<String>,
    pub opens_app: bool,
}

/// Validate a user response against the plan: the
/// action must be visible, unlocked actions need an
/// unlocked context, and text-input actions need
/// non-empty text within the cap. The default (tap)
/// action always opens the app; dismiss routes only
/// when the category counts it.
pub fn validate_action_response12(
    plan: &NotificationActionPlan12,
    category: &NotificationCategory5,
    action: &str,
    user_text: Option<&str>,
    context: &NotificationContext12,
) -> Result<ValidatedResponse12, ResponseRefusal12> {
    if action == ACTION_DEFAULT5 {
        return Ok(ValidatedResponse12 {
            category: plan.category.clone(),
            action: action.to_string(),
            user_text: None,
            opens_app: true,
        });
    }
    if action == ACTION_DISMISS5 {
        if !plan.custom_dismiss {
            return Err(ResponseRefusal12::DismissNotAResponse);
        }
        return Ok(ValidatedResponse12 {
            category: plan.category.clone(),
            action: action.to_string(),
            user_text: None,
            opens_app: false,
        });
    }
    let Some(planned) = plan.planned12(action) else {
        return Err(ResponseRefusal12::UnknownAction {
            identifier: action.to_string(),
        });
    };
    if plan.overflow.iter().any(|a| a.identifier == action) {
        return Err(ResponseRefusal12::ActionNotVisible {
            identifier: action.to_string(),
        });
    }
    if planned.disposition == ActionDisposition12::RequiresUnlock {
        return Err(ResponseRefusal12::RequiresUnlock {
            identifier: action.to_string(),
        });
    }
    let declared = category
        .actions
        .iter()
        .find(|a| a.identifier == action)
        .expect("planned actions come from the category");
    let text = if declared.text_input.is_some() {
        let Some(text) = user_text else {
            return Err(ResponseRefusal12::MissingText {
                identifier: action.to_string(),
            });
        };
        if text.trim().is_empty() {
            return Err(ResponseRefusal12::EmptyText {
                identifier: action.to_string(),
            });
        }
        if text.chars().count() > context.max_text_len {
            return Err(ResponseRefusal12::TextTooLong {
                identifier: action.to_string(),
                len: text.chars().count(),
                max: context.max_text_len,
            });
        }
        Some(text.to_string())
    } else {
        None
    };
    Ok(ValidatedResponse12 {
        category: plan.category.clone(),
        action: action.to_string(),
        user_text: text,
        opens_app: declared.opens_app,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round5::NotificationCenter5;

    fn coordinator12() -> WidgetReloadCoordinator12 {
        let mut coordinator = WidgetReloadCoordinator12::new12(10, 60);
        coordinator.register_kind12("weather", 3, vec![WidgetFamily12::SystemSmall]);
        coordinator.register_kind12("news", 3, vec![WidgetFamily12::SystemMedium]);
        coordinator
    }

    #[test]
    fn per_kind_budget_defers_before_the_global_one() {
        let mut coordinator = coordinator12();
        for i in 0..3 {
            let decision = coordinator
                .request_reload12("weather", None, i * 100, 0.9, ReloadOrigin8::App)
                .unwrap();
            assert_eq!(decision, CoordinatedReload12::Granted);
        }
        let decision = coordinator
            .request_reload12("weather", None, 400, 0.5, ReloadOrigin8::App)
            .unwrap();
        assert!(matches!(
            decision,
            CoordinatedReload12::Deferred {
                reason: ReloadDefer12::KindBudgetExhausted,
                retry_at: Some(_),
            }
        ));
        // The other kind still has budget: per-kind caps
        // keep one kind from starving the rest.
        let decision = coordinator
            .request_reload12("news", None, 400, 0.5, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(decision, CoordinatedReload12::Granted);
        assert_eq!(coordinator.charged_total12(), 4);
    }

    #[test]
    fn global_budget_defers_across_kinds() {
        let mut coordinator = WidgetReloadCoordinator12::new12(2, 0);
        coordinator.register_kind12("a", 50, vec![]);
        coordinator.register_kind12("b", 50, vec![]);
        coordinator
            .request_reload12("a", None, 0, 0.9, ReloadOrigin8::App)
            .unwrap();
        coordinator
            .request_reload12("b", None, 10, 0.9, ReloadOrigin8::App)
            .unwrap();
        let decision = coordinator
            .request_reload12("a", None, 20, 0.5, ReloadOrigin8::App)
            .unwrap();
        assert!(matches!(
            decision,
            CoordinatedReload12::Deferred {
                reason: ReloadDefer12::GlobalBudgetExhausted,
                ..
            }
        ));
        // Neither budget charged for the deferred request.
        assert_eq!(coordinator.charged_journal_count12(), 2);
        assert_eq!(coordinator.kind_remaining12("a", 20), Some(49));
    }

    #[test]
    fn bursts_coalesce_and_relevance_breaks_through() {
        let mut coordinator = coordinator12();
        let first = coordinator
            .request_reload12("weather", None, 0, 0.5, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(first, CoordinatedReload12::Granted);
        let merged = coordinator
            .request_reload12("weather", None, 30, 0.6, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(merged, CoordinatedReload12::Coalesced { merged: 1 });
        assert!(merged.reloads_now12());
        assert!(!merged.charged12());
        let merged = coordinator
            .request_reload12("weather", None, 45, 0.55, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(merged, CoordinatedReload12::Coalesced { merged: 2 });
        // 0.95 beats the last granted relevance (0.6 after
        // merging) by more than the breakthrough delta.
        let breakthrough = coordinator
            .request_reload12("weather", None, 50, 0.95, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(breakthrough, CoordinatedReload12::Granted);
        assert_eq!(coordinator.charged_total12(), 2);
        // After the coalesce window a plain request charges.
        let later = coordinator
            .request_reload12("weather", None, 200, 0.5, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(later, CoordinatedReload12::Granted);
    }

    #[test]
    fn system_reloads_and_unknown_kinds_are_named() {
        let mut coordinator = coordinator12();
        let decision = coordinator
            .request_reload12("weather", None, 0, 0.1, ReloadOrigin8::System)
            .unwrap();
        assert_eq!(decision, CoordinatedReload12::SystemGranted);
        assert_eq!(coordinator.charged_total12(), 0);
        let decision = coordinator
            .request_reload12("stocks", None, 0, 0.9, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(
            decision,
            CoordinatedReload12::Deferred {
                reason: ReloadDefer12::UnknownKind,
                retry_at: None,
            }
        );
        assert!(coordinator
            .request_reload12("weather", None, 0, 1.5, ReloadOrigin8::App)
            .is_err());
    }

    #[test]
    fn reload_all_asks_every_kind_once() {
        let mut coordinator = coordinator12();
        let decisions = coordinator.reload_all12(0, 0.9).unwrap();
        assert_eq!(decisions.len(), 2);
        assert!(decisions.iter().all(|(_, d)| *d == CoordinatedReload12::Granted));
        assert_eq!(coordinator.journal12().len(), 2);
        assert_eq!(coordinator.kind_count12(), 2);
    }

    #[test]
    fn next_refresh_follows_the_timeline_then_the_budget() {
        let mut coordinator = coordinator12();
        coordinator.set_timeline12(
            "weather",
            WidgetFamily12::SystemSmall,
            timeline_of12(vec![
                (0, Some(900), "morning"),
                (600, None, "midday"),
                (1800, None, "evening"),
            ]),
        );
        // At 100 the next boundary (600) beats the stale
        // expiry (900).
        let plan = coordinator.next_refresh12("weather", 100).unwrap();
        assert_eq!(plan.at, 600);
        assert_eq!(plan.reason, RefreshReason12::EntryBoundary);
        assert!(plan.budget_available);
        // A kind with no timeline uses the default interval.
        let plan = coordinator.next_refresh12("news", 100).unwrap();
        assert_eq!(plan.reason, RefreshReason12::DefaultInterval);
        assert_eq!(plan.at, 100 + 3600);
        // Spend the weather budget; the refresh moves to
        // the budget reset.
        for i in 0..3 {
            coordinator
                .request_reload12("weather", None, 100 + i * 100, 0.9, ReloadOrigin8::App)
                .unwrap();
        }
        let plan = coordinator.next_refresh12("weather", 400).unwrap();
        assert_eq!(plan.reason, RefreshReason12::BudgetReset);
        assert!(!plan.budget_available);
        assert!(plan.at > 400);
        assert!(coordinator.next_refresh12("stocks", 0).is_none());
    }

    #[test]
    fn low_relevance_defers_when_a_budget_is_scarce() {
        let mut coordinator = WidgetReloadCoordinator12::new12(50, 0);
        coordinator.register_kind12("weather", 5, vec![]);
        for i in 0..4 {
            coordinator
                .request_reload12("weather", None, i * 10, 0.9, ReloadOrigin8::App)
                .unwrap();
        }
        // One unit left of five: scarce (remaining * 4 <
        // budget), and 0.3 is under the relevance threshold.
        let decision = coordinator
            .request_reload12("weather", None, 100, 0.3, ReloadOrigin8::App)
            .unwrap();
        assert!(matches!(
            decision,
            CoordinatedReload12::Deferred {
                reason: ReloadDefer12::LowRelevanceWhenScarce,
                ..
            }
        ));
        let decision = coordinator
            .request_reload12("weather", None, 100, 0.6, ReloadOrigin8::App)
            .unwrap();
        assert_eq!(decision, CoordinatedReload12::Granted);
    }

    fn category12() -> NotificationCategory5 {
        let mut open = NotificationAction5::new("open", "Open");
        open.opens_app = true;
        let mut delete = NotificationAction5::new("delete", "Delete");
        delete.destructive = true;
        delete.requires_auth = true;
        NotificationCategory5 {
            identifier: "message".to_string(),
            actions: vec![
                NotificationAction5::text_input("reply", "Reply", "Send", "Type a reply"),
                delete,
                open,
                NotificationAction5::new("archive", "Archive"),
                NotificationAction5::new("mute", "Mute"),
            ],
            custom_dismiss: true,
        }
    }

    #[test]
    fn action_plan_orders_destructive_last_and_overflows() {
        let plan = plan_notification_actions12(&category12(), &NotificationContext12::standard12());
        assert_eq!(plan.visible_ids12(), vec!["reply", "open", "archive", "mute"]);
        assert_eq!(plan.overflow.len(), 1);
        assert_eq!(plan.overflow[0].identifier, "delete");
        assert_eq!(
            plan.planned12("reply").unwrap().disposition,
            ActionDisposition12::RequiresText
        );
        assert_eq!(
            plan.planned12("open").unwrap().disposition,
            ActionDisposition12::Available
        );
    }

    #[test]
    fn locked_devices_gate_auth_and_foreground_actions() {
        let mut context = NotificationContext12::standard12();
        context.locked = true;
        context.max_visible_actions = 10;
        let plan = plan_notification_actions12(&category12(), &context);
        assert_eq!(
            plan.planned12("delete").unwrap().disposition,
            ActionDisposition12::RequiresUnlock
        );
        assert_eq!(
            plan.planned12("open").unwrap().disposition,
            ActionDisposition12::RequiresUnlock
        );
        assert_eq!(
            plan.planned12("archive").unwrap().disposition,
            ActionDisposition12::Available
        );
        let refusal =
            validate_action_response12(&plan, &category12(), "open", None, &context).unwrap_err();
        assert_eq!(
            refusal,
            ResponseRefusal12::RequiresUnlock {
                identifier: "open".to_string()
            }
        );
    }

    #[test]
    fn response_validation_covers_text_and_visibility() {
        let context = NotificationContext12::standard12();
        let category = category12();
        let plan = plan_notification_actions12(&category, &context);
        // Overflow actions were never offered.
        assert_eq!(
            validate_action_response12(&plan, &category, "delete", None, &context).unwrap_err(),
            ResponseRefusal12::ActionNotVisible {
                identifier: "delete".to_string()
            }
        );
        // Text rules.
        assert!(matches!(
            validate_action_response12(&plan, &category, "reply", None, &context).unwrap_err(),
            ResponseRefusal12::MissingText { .. }
        ));
        assert!(matches!(
            validate_action_response12(&plan, &category, "reply", Some("  "), &context)
                .unwrap_err(),
            ResponseRefusal12::EmptyText { .. }
        ));
        let long = "x".repeat(context.max_text_len + 1);
        assert!(matches!(
            validate_action_response12(&plan, &category, "reply", Some(&long), &context)
                .unwrap_err(),
            ResponseRefusal12::TextTooLong { .. }
        ));
        let ok = validate_action_response12(&plan, &category, "reply", Some("on my way"), &context)
            .unwrap();
        assert_eq!(ok.user_text.as_deref(), Some("on my way"));
        assert!(!ok.opens_app);
        // Unknown actions and the built-ins.
        assert!(matches!(
            validate_action_response12(&plan, &category, "nope", None, &context).unwrap_err(),
            ResponseRefusal12::UnknownAction { .. }
        ));
        let tap = validate_action_response12(&plan, &category, ACTION_DEFAULT5, None, &context)
            .unwrap();
        assert!(tap.opens_app);
        let dismiss =
            validate_action_response12(&plan, &category, ACTION_DISMISS5, None, &context).unwrap();
        assert!(!dismiss.opens_app);
    }

    #[test]
    fn validated_responses_route_through_round5() {
        let context = NotificationContext12::standard12();
        let category = category12();
        let plan = plan_notification_actions12(&category, &context);
        let validated =
            validate_action_response12(&plan, &category, "reply", Some("see you at 7"), &context)
                .unwrap();
        let mut center = NotificationCenter5::new();
        center.set_categories(vec![category]);
        let routed = center
            .respond(
                &validated.category,
                &validated.action,
                validated.user_text.as_deref(),
            )
            .unwrap();
        assert_eq!(routed.user_text.as_deref(), Some("see you at 7"));
        assert_eq!(center.responses().len(), 1);
    }

    #[test]
    fn dismiss_refuses_when_the_category_does_not_count_it() {
        let mut category = category12();
        category.custom_dismiss = false;
        let context = NotificationContext12::standard12();
        let plan = plan_notification_actions12(&category, &context);
        assert_eq!(
            validate_action_response12(&plan, &category, ACTION_DISMISS5, None, &context)
                .unwrap_err(),
            ResponseRefusal12::DismissNotAResponse
        );
    }
}
