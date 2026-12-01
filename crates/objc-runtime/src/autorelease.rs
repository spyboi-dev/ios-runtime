//! Autorelease pools: `@autoreleasepool`.
//!
//! Milestone 25. Objects are tracked by host handle with a retain
//! count. `autorelease` schedules one release in the top pool;
//! draining a pool releases its objects in reverse autorelease
//! order, and a count that reaches 0 deallocates the object
//! (recorded in `released`). Pools nest and drain last-in
//! first-out: draining a pool that is not on top is an error.
//! Autoreleasing with no pool open is an error, matching the
//! runtime's complaint about an autorelease with no pool in place.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoreleaseError {
    NoPool,
    NotTopPool { pool: usize, top: usize },
}

impl fmt::Display for AutoreleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPool => write!(f, "autorelease with no pool in place"),
            Self::NotTopPool { pool, top } => {
                write!(f, "pool {pool} is not on top (top is {top})")
            }
        }
    }
}

impl std::error::Error for AutoreleaseError {}

/// Retain counts plus a stack of autorelease pools.
#[derive(Debug, Default)]
pub struct AutoreleasePools {
    counts: HashMap<u64, u32>,
    pools: Vec<Vec<u64>>,
    /// Handles whose count reached 0, in release order.
    pub released: Vec<u64>,
}

impl AutoreleasePools {
    pub fn new() -> Self {
        Self::default()
    }

    /// Retain an object. Returns the new count.
    pub fn retain(&mut self, handle: u64) -> u32 {
        let count = self.counts.entry(handle).or_insert(0);
        *count += 1;
        *count
    }

    /// Release an object. Returns true when the count reached 0
    /// and the object deallocated.
    pub fn release(&mut self, handle: u64) -> bool {
        let Some(count) = self.counts.get_mut(&handle) else {
            return false;
        };
        if *count == 0 {
            return false;
        }
        *count -= 1;
        if *count == 0 {
            self.counts.remove(&handle);
            self.released.push(handle);
            true
        } else {
            false
        }
    }

    pub fn retain_count(&self, handle: u64) -> u32 {
        self.counts.get(&handle).copied().unwrap_or(0)
    }

    /// Open a pool. Returns its id (its position on the stack).
    pub fn push_pool(&mut self) -> usize {
        self.pools.push(Vec::new());
        self.pools.len() - 1
    }

    /// Schedule one release in the top pool. The object must have
    /// a positive retain count; autoreleasing a zero-count object
    /// is a no-op that still records the intent.
    pub fn autorelease(&mut self, handle: u64) -> Result<(), AutoreleaseError> {
        let Some(pool) = self.pools.last_mut() else {
            return Err(AutoreleaseError::NoPool);
        };
        pool.push(handle);
        Ok(())
    }

    /// Drain a pool, releasing its objects in reverse autorelease
    /// order. Only the top pool may drain. Returns the handles
    /// that deallocated during the drain, in drain order.
    pub fn drain(&mut self, pool: usize) -> Result<Vec<u64>, AutoreleaseError> {
        let top = self.pools.len().checked_sub(1).ok_or(AutoreleaseError::NoPool)?;
        if pool != top {
            return Err(AutoreleaseError::NotTopPool { pool, top });
        }
        let objects = self.pools.pop().unwrap();
        let mut deallocated = Vec::new();
        for handle in objects.iter().rev() {
            if self.release(*handle) {
                deallocated.push(*handle);
            }
        }
        Ok(deallocated)
    }

    /// How many pools are open.
    pub fn open_pools(&self) -> usize {
        self.pools.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_pools_drain_inner_first() {
        let mut pools = AutoreleasePools::new();
        pools.retain(1);
        pools.retain(2);
        pools.retain(3);
        let outer = pools.push_pool();
        pools.autorelease(1).unwrap();
        let inner = pools.push_pool();
        pools.autorelease(2).unwrap();
        pools.autorelease(3).unwrap();
        // Draining the outer pool while the inner one is on top
        // is an error.
        assert_eq!(
            pools.drain(outer),
            Err(AutoreleaseError::NotTopPool { pool: outer, top: inner })
        );
        assert_eq!(pools.drain(inner).unwrap(), vec![3, 2]);
        assert_eq!(pools.retain_count(2), 0);
        assert_eq!(pools.retain_count(3), 0);
        assert_eq!(pools.retain_count(1), 1);
        assert_eq!(pools.drain(outer).unwrap(), vec![1]);
        assert_eq!(pools.open_pools(), 0);
        assert_eq!(pools.released, vec![3, 2, 1]);
    }

    #[test]
    fn double_autorelease_releases_twice() {
        let mut pools = AutoreleasePools::new();
        pools.retain(7);
        pools.retain(7);
        let pool = pools.push_pool();
        pools.autorelease(7).unwrap();
        pools.autorelease(7).unwrap();
        assert_eq!(pools.drain(pool).unwrap(), vec![7]);
        assert_eq!(pools.retain_count(7), 0);
    }

    #[test]
    fn autorelease_without_a_pool_is_an_error() {
        let mut pools = AutoreleasePools::new();
        assert_eq!(
            pools.autorelease(1),
            Err(AutoreleaseError::NoPool)
        );
        assert_eq!(pools.drain(0), Err(AutoreleaseError::NoPool));
        assert!(!pools.release(99));
    }
}
