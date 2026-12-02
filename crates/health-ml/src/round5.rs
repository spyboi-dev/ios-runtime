//! Health round 5: anchored object queries.
//!
//! `HKAnchoredObjectQuery` is how health apps sync: the
//! store hands back every sample added since an anchor
//! plus the objects deleted since then, and a new anchor
//! to resume from. This round builds that over the real
//! `HKHealthStore`: `AnchoredStore5` wraps the store and
//! stamps every save with a monotonically increasing
//! sequence id and its source, records deletions as
//! tombstones, and answers anchored queries per quantity
//! type. Anchors only move forward; querying from an
//! anchor ahead of the store is an error, and querying
//! from the current anchor returns empty with the same
//! anchor, the way a caught-up sync behaves.
//!
//! Sources matter to anchored queries because apps filter
//! out their own writes. `AnchoredQuery5` carries an
//! optional source filter: excluded sources neither appear
//! in results nor hold the anchor back — the anchor still
//! advances past them, matching HealthKit, where the
//! anchor tracks the store, not the filter.

use crate::{HKHealthStore, HKQuantitySample, HKQuantityType, HealthError};

/// One stored sample with its sync identity.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchoredSample5 {
    /// Sequence id, assigned in save order starting at 1.
    pub sequence: u64,
    /// The app or device that wrote the sample.
    pub source: String,
    pub sample: HKQuantitySample,
}

/// A deletion tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedObject5 {
    /// The deletion event's own sequence (what anchors
    /// compare against).
    pub sequence: u64,
    /// The deleted sample's sequence.
    pub deleted_sequence: u64,
    pub kind: HKQuantityType,
}

/// An anchored query: one quantity type, an anchor to
/// resume from, and sources to exclude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchoredQuery5 {
    pub kind: HKQuantityType,
    pub anchor: u64,
    pub excluded_sources: Vec<String>,
}

impl AnchoredQuery5 {
    pub fn new(kind: HKQuantityType) -> Self {
        Self {
            kind,
            anchor: 0,
            excluded_sources: Vec::new(),
        }
    }

    pub fn from_anchor(mut self, anchor: u64) -> Self {
        self.anchor = anchor;
        self
    }

    pub fn excluding(mut self, source: &str) -> Self {
        self.excluded_sources.push(source.to_string());
        self
    }
}

/// What one anchored query returned.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchoredResult5 {
    pub added: Vec<AnchoredSample5>,
    pub deleted: Vec<DeletedObject5>,
    /// Resume from here next time.
    pub new_anchor: u64,
}

/// The store plus sync bookkeeping.
#[derive(Debug, Default)]
pub struct AnchoredStore5 {
    store: HKHealthStore,
    samples: Vec<AnchoredSample5>,
    deletions: Vec<DeletedObject5>,
    next_sequence: u64,
}

impl AnchoredStore5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn store(&self) -> &HKHealthStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut HKHealthStore {
        &mut self.store
    }

    /// The current anchor: the last sequence handed out.
    pub fn current_anchor(&self) -> u64 {
        self.next_sequence
    }

    /// Save a sample from a source. The underlying store
    /// enforces write authorization; the sequence is only
    /// consumed on success.
    pub fn save(&mut self, source: &str, sample: HKQuantitySample) -> Result<u64, HealthError> {
        self.store.save_sample(sample.clone())?;
        self.next_sequence += 1;
        let sequence = self.next_sequence;
        self.samples.push(AnchoredSample5 {
            sequence,
            source: source.to_string(),
            sample,
        });
        Ok(sequence)
    }

    /// Delete a sample by sequence id, leaving a tombstone
    /// anchored queries will report. Deleting an unknown
    /// or already-deleted sequence is an error.
    pub fn delete(&mut self, sequence: u64) -> Result<(), HealthError> {
        let position = self
            .samples
            .iter()
            .position(|s| s.sequence == sequence)
            .ok_or_else(|| {
                HealthError::InvalidSample(format!("no sample with sequence {sequence}"))
            })?;
        let removed = self.samples.remove(position);
        self.next_sequence += 1;
        self.deletions.push(DeletedObject5 {
            sequence: self.next_sequence,
            deleted_sequence: removed.sequence,
            kind: removed.sample.kind,
        });
        Ok(())
    }

    /// Run an anchored query: samples of the query's kind
    /// saved after the anchor (minus excluded sources),
    /// deletions of that kind after the anchor, and the
    /// store's current anchor as the resume point.
    pub fn query(&self, query: &AnchoredQuery5) -> Result<AnchoredResult5, HealthError> {
        if query.anchor > self.next_sequence {
            return Err(HealthError::InvalidSample(format!(
                "anchor {} is ahead of the store ({})",
                query.anchor, self.next_sequence
            )));
        }
        let added: Vec<AnchoredSample5> = self
            .samples
            .iter()
            .filter(|s| {
                s.sequence > query.anchor
                    && s.sample.kind == query.kind
                    && !query.excluded_sources.contains(&s.source)
            })
            .cloned()
            .collect();
        let deleted: Vec<DeletedObject5> = self
            .deletions
            .iter()
            .filter(|d| d.sequence > query.anchor && d.kind == query.kind)
            .cloned()
            .collect();
        Ok(AnchoredResult5 {
            added,
            deleted,
            new_anchor: self.next_sequence,
        })
    }

    /// Live samples of one kind, oldest first.
    pub fn live_samples(&self, kind: HKQuantityType) -> Vec<&AnchoredSample5> {
        self.samples
            .iter()
            .filter(|s| s.sample.kind == kind)
            .collect()
    }
}

/// Run a query and fold the result into the caller's
/// mirror: added samples join, deleted sequences leave.
/// Returns the new anchor. This is the sync loop an app
/// runs on launch.
pub fn apply_anchored_result5(
    mirror: &mut Vec<AnchoredSample5>,
    result: &AnchoredResult5,
) -> u64 {
    for deleted in &result.deleted {
        mirror.retain(|s| s.sequence != deleted.deleted_sequence);
    }
    for added in &result.added {
        if !mirror.iter().any(|s| s.sequence == added.sequence) {
            mirror.push(added.clone());
        }
    }
    mirror.sort_by_key(|s| s.sequence);
    result.new_anchor
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_auth() -> AnchoredStore5 {
        let mut store = AnchoredStore5::new();
        store
            .store_mut()
            .request_authorization(&[HKQuantityType::StepCount, HKQuantityType::HeartRate]);
        store
    }

    fn steps(value: f64, at: i64) -> HKQuantitySample {
        HKQuantitySample::new(HKQuantityType::StepCount, value, "count", at, at + 60).unwrap()
    }

    #[test]
    fn anchored_query_returns_additions_and_advances() {
        let mut store = store_with_auth();
        store.save("watch", steps(100.0, 1000)).unwrap();
        store.save("phone", steps(50.0, 2000)).unwrap();
        let first = store.query(&AnchoredQuery5::new(HKQuantityType::StepCount)).unwrap();
        assert_eq!(first.added.len(), 2);
        assert_eq!(first.new_anchor, 2);

        store.save("watch", steps(25.0, 3000)).unwrap();
        let second = store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(first.new_anchor))
            .unwrap();
        assert_eq!(second.added.len(), 1);
        assert_eq!(second.added[0].sample.value, 25.0);
        assert_eq!(second.new_anchor, 3);

        // Caught up: empty, anchor stable.
        let third = store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(second.new_anchor))
            .unwrap();
        assert!(third.added.is_empty());
        assert_eq!(third.new_anchor, 3);
    }

    #[test]
    fn deletions_surface_as_tombstones() {
        let mut store = store_with_auth();
        let seq = store.save("watch", steps(100.0, 1000)).unwrap();
        let first = store.query(&AnchoredQuery5::new(HKQuantityType::StepCount)).unwrap();
        store.delete(seq).unwrap();
        let second = store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(first.new_anchor))
            .unwrap();
        assert_eq!(second.deleted.len(), 1);
        assert!(second.added.is_empty());
        assert!(store.live_samples(HKQuantityType::StepCount).is_empty());
        // Double delete is an error.
        assert!(store.delete(seq).is_err());
    }

    #[test]
    fn excluded_sources_do_not_hold_the_anchor() {
        let mut store = store_with_auth();
        store.save("myapp", steps(10.0, 1000)).unwrap();
        store.save("watch", steps(20.0, 2000)).unwrap();
        let result = store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).excluding("myapp"))
            .unwrap();
        assert_eq!(result.added.len(), 1);
        assert_eq!(result.added[0].source, "watch");
        assert_eq!(result.new_anchor, 2);
    }

    #[test]
    fn mirror_sync_converges() {
        let mut store = store_with_auth();
        let mut mirror: Vec<AnchoredSample5> = Vec::new();
        let mut anchor = 0;
        let seq1 = store.save("watch", steps(100.0, 1000)).unwrap();
        store.save("watch", steps(50.0, 2000)).unwrap();
        let result = store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(anchor))
            .unwrap();
        anchor = apply_anchored_result5(&mut mirror, &result);
        assert_eq!(mirror.len(), 2);

        store.delete(seq1).unwrap();
        store.save("phone", steps(75.0, 3000)).unwrap();
        let result = store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(anchor))
            .unwrap();
        anchor = apply_anchored_result5(&mut mirror, &result);
        assert_eq!(mirror.len(), 2);
        assert_eq!(mirror[0].sample.value, 50.0);
        assert_eq!(mirror[1].sample.value, 75.0);
        assert_eq!(anchor, store.current_anchor());
    }

    #[test]
    fn anchor_ahead_of_store_is_an_error() {
        let store = store_with_auth();
        assert!(store
            .query(&AnchoredQuery5::new(HKQuantityType::StepCount).from_anchor(99))
            .is_err());
    }
}
