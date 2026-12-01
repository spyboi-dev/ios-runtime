//! notifyd, the Darwin notification daemon, in-process only.
//!
//! Real notifyd delivers named notifications between processes
//! over Mach; there is no second process here, so a notification
//! is posted to the observers registered for its name in the same
//! process. The shape is the same as the real one: a named
//! notification with an opaque payload, observers by name, a
//! monotonically increasing sequence number, and a delivery log.
//! Posting to a name with no observers is a no-op that is still
//! recorded, the way the real daemon still logs the post.

use std::collections::HashMap;

/// One posted notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyMessage {
    pub name: String,
    pub payload: Vec<u8>,
    pub sequence: u64,
}

/// An observer callback: called once per post of its name.
pub type NotifyHandler = Box<dyn Fn(&NotifyMessage) + Send>;

/// The notification center: observers plus the posted log.
pub struct Notifyd {
    observers: HashMap<String, Vec<(u64, NotifyHandler)>>,
    posted: Vec<NotifyMessage>,
    next_sequence: u64,
    next_observer: u64,
}

impl Default for Notifyd {
    fn default() -> Self {
        Self::new()
    }
}

impl Notifyd {
    pub fn new() -> Self {
        Self {
            observers: HashMap::new(),
            posted: Vec::new(),
            next_sequence: 1,
            next_observer: 1,
        }
    }

    /// Register an observer for one name. Returns an observer id
    /// for `remove_observer`.
    pub fn observe(&mut self, name: &str, handler: NotifyHandler) -> u64 {
        let id = self.next_observer;
        self.next_observer += 1;
        self.observers
            .entry(name.to_string())
            .or_default()
            .push((id, handler));
        id
    }

    /// Remove an observer by id. Returns false when unknown.
    pub fn remove_observer(&mut self, id: u64) -> bool {
        let mut removed = false;
        for handlers in self.observers.values_mut() {
            let before = handlers.len();
            handlers.retain(|(oid, _)| *oid != id);
            removed |= handlers.len() != before;
        }
        removed
    }

    /// Post a notification: record it, then deliver it to every
    /// observer of the name, in registration order. Returns the
    /// number of deliveries.
    pub fn post(&mut self, name: &str, payload: Vec<u8>) -> usize {
        let message = NotifyMessage {
            name: name.to_string(),
            payload,
            sequence: self.next_sequence,
        };
        self.next_sequence += 1;
        self.posted.push(message.clone());
        let Some(handlers) = self.observers.get(name) else {
            return 0;
        };
        for (_, handler) in handlers {
            handler(&message);
        }
        handlers.len()
    }

    /// How many notifications were posted under this name.
    pub fn posted_count(&self, name: &str) -> usize {
        self.posted.iter().filter(|m| m.name == name).count()
    }

    /// Total posts across all names.
    pub fn total_posted(&self) -> usize {
        self.posted.len()
    }

    /// The posted log, in post order.
    pub fn posted_log(&self) -> &[NotifyMessage] {
        &self.posted
    }

    /// How many observers are registered for a name.
    pub fn observer_count(&self, name: &str) -> usize {
        self.observers.get(name).map(|h| h.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn post_delivers_in_registration_order() {
        let mut center = Notifyd::new();
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_a = Arc::clone(&seen);
        center.observe(
            "com.spyboy.ping",
            Box::new(move |m| seen_a.lock().unwrap().push(format!("a:{}", m.sequence))),
        );
        let seen_b = Arc::clone(&seen);
        center.observe(
            "com.spyboy.ping",
            Box::new(move |m| seen_b.lock().unwrap().push(format!("b:{}", m.sequence))),
        );
        assert_eq!(center.post("com.spyboy.ping", vec![21]), 2);
        assert_eq!(center.post("com.spyboy.ping", vec![22]), 2);
        assert_eq!(center.post("com.spyboy.other", vec![]), 0);
        assert_eq!(center.posted_count("com.spyboy.ping"), 2);
        assert_eq!(center.total_posted(), 3);
        assert_eq!(
            *seen.lock().unwrap(),
            vec!["a:1", "b:1", "a:2", "b:2"]
        );
    }

    #[test]
    fn remove_observer_stops_delivery() {
        let mut center = Notifyd::new();
        let seen: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
        let seen_clone = Arc::clone(&seen);
        let id = center.observe(
            "com.spyboy.ping",
            Box::new(move |_| *seen_clone.lock().unwrap() += 1),
        );
        assert_eq!(center.observer_count("com.spyboy.ping"), 1);
        assert_eq!(center.post("com.spyboy.ping", vec![]), 1);
        assert!(center.remove_observer(id));
        assert!(!center.remove_observer(id));
        assert_eq!(center.post("com.spyboy.ping", vec![]), 0);
        assert_eq!(*seen.lock().unwrap(), 1);
    }

    #[test]
    fn twenty_one_posts_count() {
        let mut center = Notifyd::new();
        for _ in 0..21 {
            center.post("com.spyboy.tick", vec![1]);
        }
        assert_eq!(center.posted_count("com.spyboy.tick"), 21);
        assert_eq!(center.posted_log().last().unwrap().sequence, 21);
    }
}
