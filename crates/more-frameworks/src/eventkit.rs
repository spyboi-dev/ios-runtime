//! EventKit: EKEventStore, events, calendars, reminders.
//!
//! All state is in memory. Access starts as NotDetermined and
//! `request_access` grants it; saving before access is a typed
//! error. Dates are seconds since 1970.

use crate::FrameworkError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EKAuthorizationStatus {
    NotDetermined,
    Denied,
    Authorized,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EKCalendar {
    pub id: String,
    pub title: String,
    pub allows_content_modifications: bool,
}

impl EKCalendar {
    pub fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            allows_content_modifications: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EKEvent {
    /// Empty on save: the store assigns `event-N`.
    pub id: String,
    pub title: String,
    pub start_date: f64,
    pub end_date: f64,
    pub calendar_id: String,
    pub notes: Option<String>,
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EKReminder {
    /// Empty on save: the store assigns `reminder-N`.
    pub id: String,
    pub title: String,
    pub due_date: Option<f64>,
    pub completed: bool,
    pub calendar_id: String,
}

/// `EKEventStore`.
#[derive(Debug)]
pub struct EKEventStore {
    authorization: EKAuthorizationStatus,
    calendars: Vec<EKCalendar>,
    events: Vec<EKEvent>,
    reminders: Vec<EKReminder>,
    next_id: u64,
}

impl EKEventStore {
    pub fn new() -> Self {
        Self {
            authorization: EKAuthorizationStatus::NotDetermined,
            calendars: vec![EKCalendar::new("cal-1", "Calendar")],
            events: Vec::new(),
            reminders: Vec::new(),
            next_id: 1,
        }
    }

    pub fn request_access(&mut self) -> EKAuthorizationStatus {
        self.authorization = EKAuthorizationStatus::Authorized;
        self.authorization
    }

    pub fn authorization_status(&self) -> EKAuthorizationStatus {
        self.authorization
    }

    fn require_access(&self) -> Result<(), FrameworkError> {
        if self.authorization != EKAuthorizationStatus::Authorized {
            return Err(FrameworkError::NotAuthorized(
                "event store access not granted".to_string(),
            ));
        }
        Ok(())
    }

    pub fn calendars(&self) -> &[EKCalendar] {
        &self.calendars
    }

    pub fn add_calendar(&mut self, calendar: EKCalendar) {
        self.calendars.push(calendar);
    }

    /// Save an event, assigning an id when the event has none.
    /// Rejects an event whose end precedes its start.
    pub fn save_event(&mut self, mut event: EKEvent) -> Result<String, FrameworkError> {
        self.require_access()?;
        if event.end_date < event.start_date {
            return Err(FrameworkError::Invalid(
                "event end precedes its start".to_string(),
            ));
        }
        if event.id.is_empty() {
            event.id = format!("event-{}", self.next_id);
            self.next_id += 1;
        }
        let id = event.id.clone();
        if let Some(existing) = self.events.iter_mut().find(|e| e.id == id) {
            *existing = event;
        } else {
            self.events.push(event);
        }
        Ok(id)
    }

    pub fn event(&self, id: &str) -> Option<&EKEvent> {
        self.events.iter().find(|e| e.id == id)
    }

    /// Events overlapping `[start, end)`.
    pub fn events_in_range(&self, start: f64, end: f64) -> Vec<&EKEvent> {
        self.events
            .iter()
            .filter(|e| e.start_date < end && e.end_date > start)
            .collect()
    }

    pub fn remove_event(&mut self, id: &str) -> Result<(), FrameworkError> {
        self.require_access()?;
        let before = self.events.len();
        self.events.retain(|e| e.id != id);
        if self.events.len() == before {
            return Err(FrameworkError::NotFound(format!("event {id} not found")));
        }
        Ok(())
    }

    pub fn save_reminder(&mut self, mut reminder: EKReminder) -> Result<String, FrameworkError> {
        self.require_access()?;
        if reminder.id.is_empty() {
            reminder.id = format!("reminder-{}", self.next_id);
            self.next_id += 1;
        }
        let id = reminder.id.clone();
        if let Some(existing) = self.reminders.iter_mut().find(|r| r.id == id) {
            *existing = reminder;
        } else {
            self.reminders.push(reminder);
        }
        Ok(id)
    }

    pub fn reminders(&self) -> &[EKReminder] {
        &self.reminders
    }

    pub fn complete_reminder(&mut self, id: &str) -> Result<(), FrameworkError> {
        self.require_access()?;
        match self.reminders.iter_mut().find(|r| r.id == id) {
            Some(reminder) => {
                reminder.completed = true;
                Ok(())
            }
            None => Err(FrameworkError::NotFound(format!(
                "reminder {id} not found"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(title: &str, start: f64, end: f64) -> EKEvent {
        EKEvent {
            id: String::new(),
            title: title.to_string(),
            start_date: start,
            end_date: end,
            calendar_id: "cal-1".to_string(),
            notes: None,
            location: None,
        }
    }

    #[test]
    fn save_before_access_is_not_authorized() {
        let mut store = EKEventStore::new();
        assert!(store.save_event(event("x", 0.0, 10.0)).is_err());
        assert_eq!(
            store.authorization_status(),
            EKAuthorizationStatus::NotDetermined
        );
        assert_eq!(
            store.request_access(),
            EKAuthorizationStatus::Authorized
        );
    }

    #[test]
    fn save_fetch_and_remove_event() {
        let mut store = EKEventStore::new();
        store.request_access();
        let id = store.save_event(event("Launch", 1000.0, 2000.0)).unwrap();
        assert_eq!(id, "event-1");
        assert_eq!(store.event(&id).unwrap().title, "Launch");
        assert_eq!(store.events_in_range(0.0, 3000.0).len(), 1);
        assert_eq!(store.events_in_range(2000.0, 3000.0).len(), 0);
        assert_eq!(store.events_in_range(1500.0, 1600.0).len(), 1);
        store.remove_event(&id).unwrap();
        assert!(store.event(&id).is_none());
        assert!(store.remove_event(&id).is_err());
    }

    #[test]
    fn event_with_end_before_start_is_invalid() {
        let mut store = EKEventStore::new();
        store.request_access();
        assert!(store.save_event(event("bad", 2000.0, 1000.0)).is_err());
    }

    #[test]
    fn reminders_complete() {
        let mut store = EKEventStore::new();
        store.request_access();
        let id = store
            .save_reminder(EKReminder {
                id: String::new(),
                title: "Buy milk".to_string(),
                due_date: Some(5000.0),
                completed: false,
                calendar_id: "cal-1".to_string(),
            })
            .unwrap();
        assert!(!store.reminders()[0].completed);
        store.complete_reminder(&id).unwrap();
        assert!(store.reminders()[0].completed);
        assert!(store.complete_reminder("reminder-99").is_err());
    }

    #[test]
    fn default_calendar_exists() {
        let store = EKEventStore::new();
        assert_eq!(store.calendars().len(), 1);
        assert_eq!(store.calendars()[0].title, "Calendar");
    }
}
