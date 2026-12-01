//! pthread keys with destructors, TLS round 2.
//!
//! Milestone 51. `GuestTls` is the slot table; this is the key
//! side of it: `pthread_key_create` hands out a key with an
//! optional destructor, `pthread_setspecific` stores a value
//! for one thread, and replacing or deleting a value runs the
//! old value's destructor. Destroying the table runs every
//! remaining destructor in key order. Destructors are host
//! closures, so tests can observe exactly which values were
//! destroyed and in what order.

use super::ExecutorError;
use std::collections::HashMap;
use std::sync::Arc;

type Destructor = Arc<dyn Fn(u64) + Send + Sync>;

/// pthread keys and one thread's values for them.
#[derive(Default)]
pub struct KeyedTls {
    keys: HashMap<u32, Option<Destructor>>,
    values: HashMap<u32, u64>,
    next_key: u32,
}

impl KeyedTls {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a key, optionally with a destructor run when a
    /// value stored under it is replaced, deleted, or destroyed.
    pub fn create_key<F>(&mut self, destructor: Option<F>) -> u32
    where
        F: Fn(u64) + Send + Sync + 'static,
    {
        let key = self.next_key;
        self.next_key += 1;
        self.keys.insert(
            key,
            destructor.map(|d| Arc::new(d) as Destructor),
        );
        key
    }

    /// How many keys exist.
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }

    /// Store a value. Replacing a value runs the old value's
    /// destructor first, as `pthread_setspecific` does.
    pub fn set(&mut self, key: u32, value: u64) -> Result<(), ExecutorError> {
        let destructor = self
            .keys
            .get(&key)
            .ok_or_else(|| {
                ExecutorError::InvalidState(format!("unknown TLS key {key}"))
            })?
            .clone();
        if let Some(old) = self.values.insert(key, value) {
            if let Some(d) = destructor {
                d(old);
            }
        }
        Ok(())
    }

    /// Read a value: None when nothing is stored under the key.
    pub fn get(&self, key: u32) -> Result<Option<u64>, ExecutorError> {
        if !self.keys.contains_key(&key) {
            return Err(ExecutorError::InvalidState(format!(
                "unknown TLS key {key}"
            )));
        }
        Ok(self.values.get(&key).copied())
    }

    /// Delete a key: run the stored value's destructor, then
    /// drop the key and the value.
    pub fn delete_key(&mut self, key: u32) -> Result<(), ExecutorError> {
        let destructor = self
            .keys
            .remove(&key)
            .ok_or_else(|| {
                ExecutorError::InvalidState(format!("unknown TLS key {key}"))
            })?;
        if let Some(value) = self.values.remove(&key) {
            if let Some(d) = destructor {
                d(value);
            }
        }
        Ok(())
    }

    /// Destroy every value, running destructors in key order,
    /// then drop all keys.
    pub fn destroy(&mut self) {
        let mut keys: Vec<u32> = self.values.keys().copied().collect();
        keys.sort_unstable();
        for key in keys {
            if let Some(value) = self.values.remove(&key) {
                if let Some(Some(d)) = self.keys.get(&key) {
                    d(value);
                }
            }
        }
        self.keys.clear();
        self.values.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn replace_and_delete_run_destructors() {
        let destroyed = Arc::new(Mutex::new(Vec::new()));
        let d1 = Arc::clone(&destroyed);
        let mut tls = KeyedTls::new();
        let key = tls.create_key(Some(move |v| d1.lock().unwrap().push(v)));
        tls.set(key, 10).unwrap();
        assert_eq!(tls.get(key).unwrap(), Some(10));
        // Replacing runs the destructor on the old value.
        tls.set(key, 20).unwrap();
        assert_eq!(*destroyed.lock().unwrap(), vec![10]);
        assert_eq!(tls.get(key).unwrap(), Some(20));
        // Deleting runs it on the current value.
        tls.delete_key(key).unwrap();
        assert_eq!(*destroyed.lock().unwrap(), vec![10, 20]);
        assert!(tls.get(key).is_err());
        assert!(tls.set(key, 1).is_err());
        assert!(tls.delete_key(key).is_err());
    }

    #[test]
    fn destroy_runs_remaining_destructors_in_key_order() {
        let destroyed = Arc::new(Mutex::new(Vec::new()));
        let mut tls = KeyedTls::new();
        let mut keys = Vec::new();
        for _ in 0..3 {
            let d = Arc::clone(&destroyed);
            keys.push(tls.create_key(Some(move |v| d.lock().unwrap().push(v))));
        }
        // Keys without a destructor hold values that are simply
        // dropped.
        let plain = tls.create_key(None::<fn(u64)>);
        tls.set(keys[2], 30).unwrap();
        tls.set(keys[0], 10).unwrap();
        tls.set(keys[1], 20).unwrap();
        tls.set(plain, 99).unwrap();
        assert_eq!(tls.key_count(), 4);
        tls.destroy();
        assert_eq!(*destroyed.lock().unwrap(), vec![10, 20, 30]);
        assert_eq!(tls.key_count(), 0);
    }
}
