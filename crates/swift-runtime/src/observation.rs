//! Swift Observation: @Observable with change tracking.
//!
//! Real Swift Observation tracks which properties a view reads
//! and re-renders it when one changes. This keeps the same shape
//! without a compiler: an `Observable` holds one value with a
//! version counter and notifies watchers (old value, new value)
//! on every real change, and an `ObservableModel` holds named
//! fields with per-field watchers. A set to the same value is
//! not a change and notifies nobody.

use std::collections::HashMap;

/// A watcher for a single value: called with (old, new).
pub type ValueWatcher<T> = Box<dyn Fn(&T, &T) + Send>;

/// One observable value with a version counter.
pub struct Observable<T: Clone + PartialEq> {
    value: T,
    version: u64,
    watchers: Vec<(u64, ValueWatcher<T>)>,
    next_watcher: u64,
    change_count: u64,
}

impl<T: Clone + PartialEq> Observable<T> {
    pub fn new(value: T) -> Self {
        Self {
            value,
            version: 0,
            watchers: Vec::new(),
            next_watcher: 1,
            change_count: 0,
        }
    }

    pub fn get(&self) -> &T {
        &self.value
    }

    /// Set a new value. When it differs from the current value,
    /// the version and the change count advance and every watcher
    /// is called with (old, new). Setting the same value is a
    /// no-op.
    pub fn set(&mut self, value: T) {
        if value == self.value {
            return;
        }
        let old = std::mem::replace(&mut self.value, value);
        self.version += 1;
        self.change_count += 1;
        for (_, watcher) in &self.watchers {
            watcher(&old, &self.value);
        }
    }

    /// Register a watcher. Returns a watcher id for `remove_watcher`.
    pub fn observe(&mut self, watcher: ValueWatcher<T>) -> u64 {
        let id = self.next_watcher;
        self.next_watcher += 1;
        self.watchers.push((id, watcher));
        id
    }

    /// Remove a watcher by id. Returns false when unknown.
    pub fn remove_watcher(&mut self, id: u64) -> bool {
        let before = self.watchers.len();
        self.watchers.retain(|(wid, _)| *wid != id);
        self.watchers.len() != before
    }

    /// The version: how many real changes happened.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn change_count(&self) -> u64 {
        self.change_count
    }

    pub fn watcher_count(&self) -> usize {
        self.watchers.len()
    }
}

/// One field value in an observable model.
#[derive(Debug, Clone, PartialEq)]
pub enum ObservableValue {
    Int(i64),
    Text(String),
    Bool(bool),
}

/// A watcher for one named field: called with (field, old, new).
pub type FieldWatcher = Box<dyn Fn(&str, &ObservableValue, &ObservableValue) + Send>;

/// An @Observable-style model: named fields with per-field
/// watchers and a per-field change log.
#[derive(Default)]
pub struct ObservableModel {
    fields: HashMap<String, ObservableValue>,
    watchers: HashMap<String, Vec<(u64, FieldWatcher)>>,
    next_watcher: u64,
    changes: Vec<(String, ObservableValue, ObservableValue)>,
}

impl ObservableModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn field(&self, name: &str) -> Option<&ObservableValue> {
        self.fields.get(name)
    }

    /// Set a field. A real change notifies the field's watchers
    /// and is recorded in the change log; setting the same value
    /// is a no-op.
    pub fn set_field(&mut self, name: &str, value: ObservableValue) {
        let old = self.fields.get(name).cloned();
        if old.as_ref() == Some(&value) {
            return;
        }
        let old = old.unwrap_or(ObservableValue::Text(String::new()));
        self.fields.insert(name.to_string(), value.clone());
        self.changes
            .push((name.to_string(), old.clone(), value.clone()));
        if let Some(watchers) = self.watchers.get(name) {
            for (_, watcher) in watchers {
                watcher(name, &old, &value);
            }
        }
    }

    /// Watch one field. Returns a watcher id for `remove_watcher`.
    pub fn observe_field(&mut self, name: &str, watcher: FieldWatcher) -> u64 {
        let id = self.next_watcher;
        self.next_watcher += 1;
        self.watchers
            .entry(name.to_string())
            .or_default()
            .push((id, watcher));
        id
    }

    pub fn remove_watcher(&mut self, name: &str, id: u64) -> bool {
        let Some(watchers) = self.watchers.get_mut(name) else {
            return false;
        };
        let before = watchers.len();
        watchers.retain(|(wid, _)| *wid != id);
        watchers.len() != before
    }

    /// The change log: (field, old, new), in order.
    pub fn changes(&self) -> &[(String, ObservableValue, ObservableValue)] {
        &self.changes
    }

    pub fn change_count(&self) -> usize {
        self.changes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn observable_notifies_only_on_real_change() {
        let mut value = Observable::new(21i64);
        let seen: Arc<Mutex<Vec<(i64, i64)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let id = value.observe(Box::new(move |old, new| {
            seen_clone.lock().unwrap().push((*old, *new));
        }));
        assert_eq!(value.version(), 0);
        value.set(21);
        assert_eq!(value.version(), 0);
        assert!(seen.lock().unwrap().is_empty());
        value.set(42);
        assert_eq!(value.version(), 1);
        assert_eq!(value.change_count(), 1);
        assert_eq!(*seen.lock().unwrap(), vec![(21, 42)]);
        assert!(value.remove_watcher(id));
        value.set(43);
        assert_eq!(value.version(), 2);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn model_tracks_fields_independently() {
        let mut model = ObservableModel::new();
        model.set_field("count", ObservableValue::Int(0));
        model.set_field("name", ObservableValue::Text("test".to_string()));
        let seen: Arc<Mutex<Vec<(String, i64, i64)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        model.observe_field(
            "count",
            Box::new(move |field, old, new| {
                if let (ObservableValue::Int(o), ObservableValue::Int(n)) = (old, new) {
                    seen_clone
                        .lock()
                        .unwrap()
                        .push((field.to_string(), *o, *n));
                }
            }),
        );
        model.set_field("name", ObservableValue::Text("other".to_string()));
        assert!(seen.lock().unwrap().is_empty());
        model.set_field("count", ObservableValue::Int(21));
        model.set_field("count", ObservableValue::Int(21));
        assert_eq!(*seen.lock().unwrap(), vec![("count".to_string(), 0, 21)]);
        // Four real changes: count=0, name=test, name=other,
        // count=21. The second count=21 is a no-op.
        assert_eq!(model.change_count(), 4);
        assert_eq!(
            model.field("count"),
            Some(&ObservableValue::Int(21))
        );
    }
}
