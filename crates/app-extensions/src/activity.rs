//! Live Activities: ActivityKit start/update/end.
//!
//! Milestone 31. A live activity carries attributes (fixed at
//! start, like the match being followed) and a content state
//! (what changes, like the score). `ActivityCenter` starts,
//! updates, and ends activities; an update or end on an activity
//! that is not active is a typed error. Dismissal follows a
//! policy: immediately, after a caller-driven date, or the
//! default. Nothing here talks to the Dynamic Island or the
//! lock screen: the center owns the state, the host presents it.

use super::AppExtensionError;
use std::collections::HashMap;

/// Activity state. `Stale` is set by the caller when the
/// content is too old to show; the real system sets it on a
/// timeout, and this crate has no clock of its own for that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState {
    Active,
    Ended,
    Dismissed,
    Stale,
}

/// What happens when an activity ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DismissalPolicy {
    /// Remove it right away.
    Immediate,
    /// Remove it at this caller-driven date (seconds).
    After(u64),
    /// The system default: keep it briefly, then remove it.
    Default,
}

/// One live activity: attributes fixed at start, content state
/// that updates, and how many updates it has had.
#[derive(Debug, Clone)]
pub struct LiveActivity {
    pub id: u32,
    pub attributes: HashMap<String, String>,
    pub state: ActivityState,
    pub content_state: HashMap<String, String>,
    pub updates: u32,
    pub dismissal_policy: Option<DismissalPolicy>,
}

/// The activity center: start, update, end, and look up live
/// activities.
#[derive(Debug, Default)]
pub struct ActivityCenter {
    activities: HashMap<u32, LiveActivity>,
    next_id: u32,
}

impl ActivityCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start an activity. Returns its id. Ids start at 1.
    pub fn start(
        &mut self,
        attributes: HashMap<String, String>,
        content_state: HashMap<String, String>,
    ) -> u32 {
        self.next_id += 1;
        let id = self.next_id;
        self.activities.insert(
            id,
            LiveActivity {
                id,
                attributes,
                state: ActivityState::Active,
                content_state,
                updates: 0,
                dismissal_policy: None,
            },
        );
        id
    }

    /// Update an active activity's content state. An activity
    /// that is not active is an error.
    pub fn update(
        &mut self,
        id: u32,
        content_state: HashMap<String, String>,
    ) -> Result<(), AppExtensionError> {
        let activity = self
            .activities
            .get_mut(&id)
            .ok_or(AppExtensionError::UnknownActivity(id))?;
        if activity.state != ActivityState::Active {
            return Err(AppExtensionError::InvalidState {
                what: format!("live activity {id} is not active"),
            });
        }
        activity.content_state = content_state;
        activity.updates += 1;
        Ok(())
    }

    /// End an activity with a dismissal policy. Ending twice is
    /// an error.
    pub fn end(&mut self, id: u32, policy: DismissalPolicy) -> Result<(), AppExtensionError> {
        let activity = self
            .activities
            .get_mut(&id)
            .ok_or(AppExtensionError::UnknownActivity(id))?;
        if activity.state != ActivityState::Active {
            return Err(AppExtensionError::InvalidState {
                what: format!("live activity {id} is not active"),
            });
        }
        activity.state = match policy {
            DismissalPolicy::Immediate => ActivityState::Dismissed,
            _ => ActivityState::Ended,
        };
        activity.dismissal_policy = Some(policy);
        Ok(())
    }

    /// Mark an active activity stale.
    pub fn mark_stale(&mut self, id: u32) -> Result<(), AppExtensionError> {
        let activity = self
            .activities
            .get_mut(&id)
            .ok_or(AppExtensionError::UnknownActivity(id))?;
        if activity.state != ActivityState::Active {
            return Err(AppExtensionError::InvalidState {
                what: format!("live activity {id} is not active"),
            });
        }
        activity.state = ActivityState::Stale;
        Ok(())
    }

    pub fn activity(&self, id: u32) -> Option<&LiveActivity> {
        self.activities.get(&id)
    }

    /// Activities still active, by id.
    pub fn active_activities(&self) -> Vec<&LiveActivity> {
        let mut out: Vec<&LiveActivity> = self
            .activities
            .values()
            .filter(|a| a.state == ActivityState::Active)
            .collect();
        out.sort_by_key(|a| a.id);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn start_update_end_lifecycle() {
        let mut center = ActivityCenter::new();
        let id = center.start(
            state(&[("match", "home-vs-away")]),
            state(&[("score", "0")]),
        );
        assert_eq!(id, 1);
        assert_eq!(center.active_activities().len(), 1);
        center.update(id, state(&[("score", "21")])).unwrap();
        let activity = center.activity(id).unwrap();
        assert_eq!(activity.content_state["score"], "21");
        assert_eq!(activity.updates, 1);
        assert_eq!(activity.state, ActivityState::Active);
        center.end(id, DismissalPolicy::After(3600)).unwrap();
        let activity = center.activity(id).unwrap();
        assert_eq!(activity.state, ActivityState::Ended);
        assert_eq!(
            activity.dismissal_policy,
            Some(DismissalPolicy::After(3600))
        );
        assert!(center.active_activities().is_empty());
        // Ending again is an error, and so is updating.
        assert!(center.end(id, DismissalPolicy::Immediate).is_err());
        assert!(center.update(id, state(&[("score", "22")])).is_err());
    }

    #[test]
    fn immediate_dismissal_and_stale() {
        let mut center = ActivityCenter::new();
        let first = center.start(state(&[]), state(&[("score", "0")]));
        center.end(first, DismissalPolicy::Immediate).unwrap();
        assert_eq!(
            center.activity(first).unwrap().state,
            ActivityState::Dismissed
        );
        let second = center.start(state(&[]), state(&[("score", "0")]));
        center.mark_stale(second).unwrap();
        assert_eq!(
            center.activity(second).unwrap().state,
            ActivityState::Stale
        );
        assert!(center.update(second, state(&[("score", "1")])).is_err());
        assert_eq!(
            center.update(99, state(&[])),
            Err(AppExtensionError::UnknownActivity(99))
        );
    }
}
