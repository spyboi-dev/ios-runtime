//! Memory leak detection: track allocations by id and report
//! the ones never freed. The detector only records what the
//! caller reports; it does not intercept the allocator.

/// One tracked allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allocation {
    pub id: u64,
    pub size: usize,
    /// Caller-supplied tag, e.g. the allocating subsystem.
    pub tag: String,
}

impl Allocation {
    pub fn new(id: u64, size: usize, tag: &str) -> Self {
        Self {
            id,
            size,
            tag: tag.to_string(),
        }
    }
}

/// Tracks live allocations and reports leaks.
#[derive(Debug, Default)]
pub struct LeakDetector {
    live: Vec<Allocation>,
    freed_ids: Vec<u64>,
}

impl LeakDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an allocation. Recording the same id twice keeps
    /// the first record; a double allocation is a caller bug, not
    /// a second allocation.
    pub fn alloc(&mut self, allocation: Allocation) {
        if !self.live.iter().any(|a| a.id == allocation.id) {
            self.live.push(allocation);
        }
    }

    /// Record a free. Freeing an unknown id returns false and
    /// records nothing.
    pub fn free(&mut self, id: u64) -> bool {
        let before = self.live.len();
        self.live.retain(|a| a.id != id);
        if self.live.len() != before {
            self.freed_ids.push(id);
            true
        } else {
            false
        }
    }

    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    pub fn live_bytes(&self) -> usize {
        self.live.iter().map(|a| a.size).sum()
    }

    /// Allocations that were never freed.
    pub fn leaked(&self) -> &[Allocation] {
        &self.live
    }

    pub fn leaked_bytes(&self) -> usize {
        self.live_bytes()
    }

    pub fn leaked_with_tag(&self, tag: &str) -> Vec<&Allocation> {
        self.live.iter().filter(|a| a.tag == tag).collect()
    }

    /// Leaked allocations, largest first.
    pub fn leaked_sorted_by_size(&self) -> Vec<&Allocation> {
        let mut out: Vec<&Allocation> = self.live.iter().collect();
        out.sort_by(|a, b| b.size.cmp(&a.size));
        out
    }

    /// The single largest leak, or None with nothing live.
    pub fn largest_leak(&self) -> Option<&Allocation> {
        self.leaked_sorted_by_size().into_iter().next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_free_and_leak_report() {
        let mut d = LeakDetector::new();
        d.alloc(Allocation::new(1, 64, "image"));
        d.alloc(Allocation::new(2, 128, "image"));
        d.alloc(Allocation::new(3, 32, "cache"));
        d.alloc(Allocation::new(1, 64, "image"));
        assert_eq!(d.live_count(), 3);
        assert_eq!(d.live_bytes(), 224);
        assert!(d.free(2));
        assert!(!d.free(2));
        assert!(!d.free(99));
        assert_eq!(d.live_count(), 2);
        assert_eq!(d.leaked_bytes(), 96);
        assert_eq!(d.leaked().len(), 2);
        assert_eq!(d.leaked_with_tag("image").len(), 1);
        assert_eq!(d.leaked_with_tag("cache").len(), 1);
        assert!(d.leaked_with_tag("other").is_empty());
        let sorted = d.leaked_sorted_by_size();
        assert_eq!(sorted[0].id, 1);
        assert_eq!(sorted[1].id, 3);
        assert_eq!(d.largest_leak().unwrap().id, 1);
    }
}
