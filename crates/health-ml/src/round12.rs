//! Health round 12: multi-type anchored change feeds
//! with paging, compaction, and observer delivery.
//!
//! Round 5 answers one anchored query for one quantity
//! type and jumps the anchor straight to the store's
//! head. A syncing app tracks several types at once and
//! cannot swallow an unbounded change set in one
//! delivery: it pages. `AnchoredFeedSession12` merges
//! the per-type anchored results into one
//! sequence-ordered change stream, hands it out a page
//! at a time with a resumable intermediate anchor, and
//! keeps a per-type cursor so each type's progress is
//! visible. Within a page, a sample added and deleted
//! before delivery compacts away — the mirror never
//! saw it, so neither event is news — while a deletion
//! of a sample the mirror already holds is delivered
//! as a tombstone.
//!
//! `FeedObserver12` is the `HKObserverQuery` half: an
//! observer is woken when its types change, deliveries
//! respect a minimum interval, and the completion
//! handler contract is enforced — an observer that
//! never completes a delivery stops being woken (the
//! throttling HealthKit applies) until it does.
//! Anchors are validated per type against the store,
//! and a session refuses to start for a type the store
//! has not authorized, the same gate round 9 applies.

use crate::round5::{AnchoredQuery5, AnchoredSample5, AnchoredStore5, DeletedObject5};
use crate::{HKQuantityType, HealthError};
use std::collections::HashMap;

/// One change in a feed page.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedChange12 {
    Added(AnchoredSample5),
    Deleted(DeletedObject5),
}

impl FeedChange12 {
    /// The store sequence this change sits at.
    pub fn sequence12(&self) -> u64 {
        match self {
            FeedChange12::Added(sample) => sample.sequence,
            FeedChange12::Deleted(deleted) => deleted.sequence,
        }
    }

    pub fn kind12(&self) -> HKQuantityType {
        match self {
            FeedChange12::Added(sample) => sample.sample.kind,
            FeedChange12::Deleted(deleted) => deleted.kind,
        }
    }
}

/// A feed cursor: the global resume anchor plus the
/// last sequence delivered per type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeedCursor12 {
    pub anchor: u64,
    pub per_kind: Vec<(HKQuantityType, u64)>,
}

impl FeedCursor12 {
    pub fn kind_anchor12(&self, kind: HKQuantityType) -> u64 {
        self.per_kind
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, anchor)| *anchor)
            .unwrap_or(0)
    }
}

/// One page of a feed.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedPage12 {
    pub changes: Vec<FeedChange12>,
    /// Resume from here for the next page.
    pub cursor: FeedCursor12,
    /// True when more changes wait behind this page.
    pub has_more: bool,
    /// Tombstones compacted away in this page (samples
    /// added and deleted between deliveries, or never
    /// mirrored).
    pub compacted: usize,
    /// Changes delivered per type in this page.
    pub per_kind_counts: Vec<(HKQuantityType, usize)>,
}

impl FeedPage12 {
    pub fn added_count12(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c, FeedChange12::Added(_)))
            .count()
    }

    pub fn deleted_count12(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c, FeedChange12::Deleted(_)))
            .count()
    }
}

/// A multi-type anchored feed session over an
/// `AnchoredStore5`.
#[derive(Debug, Clone)]
pub struct AnchoredFeedSession12 {
    kinds: Vec<HKQuantityType>,
    excluded_sources: Vec<String>,
    cursor: FeedCursor12,
    /// Sequences the mirror is known to hold, for
    /// compaction decisions.
    delivered_live: Vec<u64>,
    pages_delivered: usize,
    changes_delivered: usize,
    compacted_total: usize,
}

impl AnchoredFeedSession12 {
    /// Begin a session at the store's head: the initial
    /// snapshot is the store's live samples of the
    /// session's types (minus excluded sources), and
    /// the cursor starts caught up, the way an anchored
    /// query's initial results work. Every type must be
    /// authorized.
    pub fn begin12(
        store: &AnchoredStore5,
        kinds: Vec<HKQuantityType>,
        excluded_sources: Vec<String>,
    ) -> Result<(Self, Vec<AnchoredSample5>), HealthError> {
        if kinds.is_empty() {
            return Err(HealthError::InvalidSample(
                "a feed session needs at least one type".to_string(),
            ));
        }
        for kind in &kinds {
            if !store.store().is_authorized(*kind) {
                return Err(HealthError::NotAuthorized(kind.identifier().to_string()));
            }
        }
        let mut snapshot: Vec<AnchoredSample5> = Vec::new();
        for kind in &kinds {
            for sample in store.live_samples(*kind) {
                if !excluded_sources.contains(&sample.source) {
                    snapshot.push(sample.clone());
                }
            }
        }
        snapshot.sort_by_key(|s| s.sequence);
        let delivered_live: Vec<u64> = snapshot.iter().map(|s| s.sequence).collect();
        let cursor = FeedCursor12 {
            anchor: store.current_anchor(),
            per_kind: kinds
                .iter()
                .map(|k| (*k, store.current_anchor()))
                .collect(),
        };
        Ok((
            Self {
                kinds,
                excluded_sources,
                cursor,
                delivered_live,
                pages_delivered: 0,
                changes_delivered: 0,
                compacted_total: 0,
            },
            snapshot,
        ))
    }

    /// Begin a session resuming from a saved cursor.
    /// The cursor's anchor must not be ahead of the
    /// store, and no per-type anchor may be either.
    pub fn resume12(
        store: &AnchoredStore5,
        kinds: Vec<HKQuantityType>,
        excluded_sources: Vec<String>,
        cursor: FeedCursor12,
        mirror: &[AnchoredSample5],
    ) -> Result<Self, HealthError> {
        if cursor.anchor > store.current_anchor() {
            return Err(HealthError::InvalidSample(format!(
                "anchor {} is ahead of the store ({})",
                cursor.anchor,
                store.current_anchor()
            )));
        }
        for (kind, anchor) in &cursor.per_kind {
            if *anchor > store.current_anchor() {
                return Err(HealthError::InvalidSample(format!(
                    "anchor {anchor} for {} is ahead of the store ({})",
                    kind.identifier(),
                    store.current_anchor()
                )));
            }
            if !store.store().is_authorized(*kind) {
                return Err(HealthError::NotAuthorized(kind.identifier().to_string()));
            }
        }
        Ok(Self {
            kinds,
            excluded_sources,
            cursor,
            delivered_live: mirror.iter().map(|s| s.sequence).collect(),
            pages_delivered: 0,
            changes_delivered: 0,
            compacted_total: 0,
        })
    }

    pub fn cursor12(&self) -> &FeedCursor12 {
        &self.cursor
    }

    pub fn kinds12(&self) -> &[HKQuantityType] {
        &self.kinds
    }

    pub fn pages_delivered12(&self) -> usize {
        self.pages_delivered
    }

    pub fn changes_delivered12(&self) -> usize {
        self.changes_delivered
    }

    pub fn compacted_total12(&self) -> usize {
        self.compacted_total
    }

    /// Every change waiting behind the cursor, merged
    /// across types in sequence order, before paging
    /// and compaction.
    fn pending_changes12(
        &self,
        store: &AnchoredStore5,
    ) -> Result<Vec<FeedChange12>, HealthError> {
        let mut changes: Vec<FeedChange12> = Vec::new();
        for kind in &self.kinds {
            let mut query =
                AnchoredQuery5::new(*kind).from_anchor(self.cursor.anchor);
            for source in &self.excluded_sources {
                query = query.excluding(source);
            }
            let result = store.query(&query)?;
            changes.extend(result.added.into_iter().map(FeedChange12::Added));
            changes.extend(result.deleted.into_iter().map(FeedChange12::Deleted));
        }
        changes.sort_by_key(|c| c.sequence12());
        Ok(changes)
    }

    /// How many changes wait behind the cursor.
    pub fn pending_count12(&self, store: &AnchoredStore5) -> Result<usize, HealthError> {
        Ok(self.pending_changes12(store)?.len())
    }

    /// Deliver the next page of at most `max_changes`
    /// changes. Add/delete pairs for a sample the
    /// mirror never held compact away inside the page;
    /// the page's cursor resumes exactly after the last
    /// change considered, and only a page that drains
    /// the feed advances the anchor to the store's head
    /// (past excluded and untracked events).
    pub fn next_page12(
        &mut self,
        store: &AnchoredStore5,
        max_changes: usize,
    ) -> Result<FeedPage12, HealthError> {
        if max_changes == 0 {
            return Err(HealthError::InvalidSample(
                "a feed page must hold at least one change".to_string(),
            ));
        }
        for kind in &self.kinds {
            if !store.store().is_authorized(*kind) {
                return Err(HealthError::NotAuthorized(kind.identifier().to_string()));
            }
        }
        let pending = self.pending_changes12(store)?;
        let has_more = pending.len() > max_changes;
        let window: Vec<FeedChange12> = pending.into_iter().take(max_changes).collect();
        let last_considered = window.last().map(|c| c.sequence12());

        // Compaction: a tombstone for a sample the
        // mirror never held is not news. Round 5's
        // query only returns live samples, so a sample
        // added and deleted between deliveries surfaces
        // as exactly that lone tombstone; a deletion of
        // an excluded-source sample looks the same. A
        // delete of a sample the mirror holds (from the
        // snapshot or an earlier page) is delivered.
        let mut compacted_sequences: Vec<u64> = Vec::new();
        for change in &window {
            if let FeedChange12::Deleted(deleted) = change {
                if !self.delivered_live.contains(&deleted.deleted_sequence) {
                    compacted_sequences.push(deleted.deleted_sequence);
                }
            }
        }
        let compacted = compacted_sequences.len();
        let changes: Vec<FeedChange12> = window
            .into_iter()
            .filter(|change| match change {
                FeedChange12::Added(sample) => {
                    !compacted_sequences.contains(&sample.sequence)
                }
                FeedChange12::Deleted(deleted) => {
                    !compacted_sequences.contains(&deleted.deleted_sequence)
                }
            })
            .collect();

        // Advance the mirror bookkeeping and cursors.
        let mut per_kind_counts: Vec<(HKQuantityType, usize)> = Vec::new();
        for change in &changes {
            match change {
                FeedChange12::Added(sample) => {
                    if !self.delivered_live.contains(&sample.sequence) {
                        self.delivered_live.push(sample.sequence);
                    }
                }
                FeedChange12::Deleted(deleted) => {
                    self.delivered_live.retain(|s| *s != deleted.deleted_sequence);
                }
            }
            match per_kind_counts.iter_mut().find(|(k, _)| *k == change.kind12()) {
                Some((_, count)) => *count += 1,
                None => per_kind_counts.push((change.kind12(), 1)),
            }
        }
        let new_anchor = if has_more {
            last_considered.unwrap_or(self.cursor.anchor)
        } else {
            store.current_anchor()
        };
        let mut per_kind: Vec<(HKQuantityType, u64)> = Vec::new();
        for kind in &self.kinds {
            let delivered = changes
                .iter()
                .filter(|c| c.kind12() == *kind)
                .map(|c| c.sequence12())
                .max();
            let anchor = if has_more {
                delivered.unwrap_or_else(|| self.cursor.kind_anchor12(*kind))
            } else {
                store.current_anchor()
            };
            per_kind.push((*kind, anchor));
        }
        self.cursor = FeedCursor12 {
            anchor: new_anchor,
            per_kind,
        };
        self.pages_delivered += 1;
        self.changes_delivered += changes.len();
        self.compacted_total += compacted;
        Ok(FeedPage12 {
            changes,
            cursor: self.cursor.clone(),
            has_more,
            compacted,
            per_kind_counts,
        })
    }
}

/// Fold one feed page into a caller's mirror: additions
/// join, deletions leave, order stays by sequence.
pub fn apply_feed_page12(mirror: &mut Vec<AnchoredSample5>, page: &FeedPage12) {
    for change in &page.changes {
        match change {
            FeedChange12::Added(sample) => {
                if !mirror.iter().any(|s| s.sequence == sample.sequence) {
                    mirror.push(sample.clone());
                }
            }
            FeedChange12::Deleted(deleted) => {
                mirror.retain(|s| s.sequence != deleted.deleted_sequence);
            }
        }
    }
    mirror.sort_by_key(|s| s.sequence);
}

/// The outcome of one observer poll.
#[derive(Debug, Clone, PartialEq)]
pub enum ObserverDelivery12 {
    /// A page is ready; the observer must call
    /// `complete_delivery12` when it has applied it.
    Delivered(FeedPage12),
    /// Changes wait, but the minimum interval has not
    /// elapsed.
    TooSoon { waiting: usize, next_at: f64 },
    /// Nothing changed.
    NoChanges,
    /// A previous delivery was never completed; the
    /// observer is throttled until it completes it.
    BlockedByIncompleteDelivery { waiting: usize },
}

/// An `HKObserverQuery`-style observer over a feed
/// session: woken on change, rate-limited by a minimum
/// interval, and throttled while a delivery is
/// incomplete.
#[derive(Debug, Clone)]
pub struct FeedObserver12 {
    session: AnchoredFeedSession12,
    min_interval_secs: f64,
    last_delivery_at: Option<f64>,
    awaiting_completion: bool,
    deliveries: usize,
    throttled_polls: usize,
}

impl FeedObserver12 {
    pub fn new12(session: AnchoredFeedSession12, min_interval_secs: f64) -> Self {
        Self {
            session,
            min_interval_secs: min_interval_secs.max(0.0),
            last_delivery_at: None,
            awaiting_completion: false,
            deliveries: 0,
            throttled_polls: 0,
        }
    }

    pub fn session12(&self) -> &AnchoredFeedSession12 {
        &self.session
    }

    pub fn deliveries12(&self) -> usize {
        self.deliveries
    }

    pub fn throttled_polls12(&self) -> usize {
        self.throttled_polls
    }

    pub fn awaiting_completion12(&self) -> bool {
        self.awaiting_completion
    }

    /// Poll at caller time `now`. A delivered page
    /// leaves the observer awaiting completion; polls
    /// before completion are throttled, and polls
    /// inside the minimum interval wait.
    pub fn poll12(
        &mut self,
        store: &AnchoredStore5,
        now: f64,
        max_changes: usize,
    ) -> Result<ObserverDelivery12, HealthError> {
        let waiting = self.session.pending_count12(store)?;
        if self.awaiting_completion {
            self.throttled_polls += 1;
            return Ok(ObserverDelivery12::BlockedByIncompleteDelivery { waiting });
        }
        if waiting == 0 {
            return Ok(ObserverDelivery12::NoChanges);
        }
        if let Some(last) = self.last_delivery_at {
            if now - last < self.min_interval_secs {
                return Ok(ObserverDelivery12::TooSoon {
                    waiting,
                    next_at: last + self.min_interval_secs,
                });
            }
        }
        let page = self.session.next_page12(store, max_changes)?;
        self.last_delivery_at = Some(now);
        self.awaiting_completion = true;
        self.deliveries += 1;
        Ok(ObserverDelivery12::Delivered(page))
    }

    /// The completion handler: the observer applied the
    /// delivery and may be woken again.
    pub fn complete_delivery12(&mut self) {
        self.awaiting_completion = false;
    }
}

/// Per-type change counts across a set of pages, for
/// sync reporting.
pub fn summarize_pages12(pages: &[FeedPage12]) -> Vec<(HKQuantityType, usize, usize)> {
    let mut totals: HashMap<HKQuantityType, (usize, usize)> = HashMap::new();
    for page in pages {
        for change in &page.changes {
            let entry = totals.entry(change.kind12()).or_default();
            match change {
                FeedChange12::Added(_) => entry.0 += 1,
                FeedChange12::Deleted(_) => entry.1 += 1,
            }
        }
    }
    let mut out: Vec<(HKQuantityType, usize, usize)> = totals
        .into_iter()
        .map(|(kind, (added, deleted))| (kind, added, deleted))
        .collect();
    out.sort_by_key(|(kind, _, _)| kind.identifier());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HKQuantitySample;

    fn store12() -> AnchoredStore5 {
        let mut store = AnchoredStore5::new();
        store.store_mut().request_authorization(&[
            HKQuantityType::StepCount,
            HKQuantityType::HeartRate,
            HKQuantityType::ActiveEnergyBurned,
        ]);
        store
    }

    fn sample12(kind: HKQuantityType, value: f64, at: i64) -> HKQuantitySample {
        let unit = match kind {
            HKQuantityType::StepCount => "count",
            HKQuantityType::HeartRate => "count/min",
            _ => "kcal",
        };
        HKQuantitySample::new(kind, value, unit, at, at + 60).unwrap()
    }

    fn kinds12() -> Vec<HKQuantityType> {
        vec![HKQuantityType::StepCount, HKQuantityType::HeartRate]
    }

    #[test]
    fn begin_snapshots_live_samples_and_catches_up() {
        let mut store = store12();
        store.save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000)).unwrap();
        store.save("watch", sample12(HKQuantityType::HeartRate, 70.0, 1000)).unwrap();
        store.save("phone", sample12(HKQuantityType::StepCount, 50.0, 2000)).unwrap();
        let (mut session, snapshot) =
            AnchoredFeedSession12::begin12(&store, kinds12(), vec!["phone".to_string()]).unwrap();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(session.cursor12().anchor, 3);
        let page = session.next_page12(&store, 10).unwrap();
        assert!(page.changes.is_empty());
        assert!(!page.has_more);
        assert_eq!(page.cursor.anchor, 3);
    }

    #[test]
    fn unauthorized_types_refuse_to_begin() {
        let store = store12();
        let result = AnchoredFeedSession12::begin12(
            &store,
            vec![HKQuantityType::DistanceWalkingRunning],
            Vec::new(),
        );
        assert!(matches!(result, Err(HealthError::NotAuthorized(_))));
        assert!(AnchoredFeedSession12::begin12(&store, vec![], Vec::new()).is_err());
    }

    #[test]
    fn pages_merge_types_in_sequence_order() {
        let mut store = store12();
        let (mut session, _) = AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        store.save("watch", sample12(HKQuantityType::HeartRate, 70.0, 1000)).unwrap();
        store.save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000)).unwrap();
        store.save("watch", sample12(HKQuantityType::HeartRate, 72.0, 2000)).unwrap();
        store.save("watch", sample12(HKQuantityType::StepCount, 200.0, 2000)).unwrap();
        let page = session.next_page12(&store, 3).unwrap();
        assert!(page.has_more);
        let sequences: Vec<u64> = page.changes.iter().map(|c| c.sequence12()).collect();
        assert_eq!(sequences, vec![1, 2, 3]);
        assert_eq!(page.cursor.anchor, 3);
        assert_eq!(page.cursor.kind_anchor12(HKQuantityType::HeartRate), 3);
        assert_eq!(page.cursor.kind_anchor12(HKQuantityType::StepCount), 2);
        let page = session.next_page12(&store, 3).unwrap();
        assert!(!page.has_more);
        assert_eq!(page.changes.len(), 1);
        assert_eq!(page.cursor.anchor, 4);
        assert_eq!(session.changes_delivered12(), 4);
    }

    #[test]
    fn add_then_delete_compacts_inside_a_page() {
        let mut store = store12();
        let (mut session, _) = AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        let fleeting = store
            .save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000))
            .unwrap();
        store.save("watch", sample12(HKQuantityType::StepCount, 200.0, 2000)).unwrap();
        store.delete(fleeting).unwrap();
        let page = session.next_page12(&store, 10).unwrap();
        assert_eq!(page.compacted, 1);
        assert_eq!(page.changes.len(), 1);
        assert_eq!(page.added_count12(), 1);
        assert_eq!(page.deleted_count12(), 0);
        assert_eq!(session.compacted_total12(), 1);
    }

    #[test]
    fn deletion_of_a_mirrored_sample_is_delivered() {
        let mut store = store12();
        let seq = store
            .save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000))
            .unwrap();
        let (mut session, snapshot) =
            AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        let mut mirror = snapshot;
        store.delete(seq).unwrap();
        let page = session.next_page12(&store, 10).unwrap();
        assert_eq!(page.compacted, 0);
        assert_eq!(page.deleted_count12(), 1);
        apply_feed_page12(&mut mirror, &page);
        assert!(mirror.is_empty());
    }

    #[test]
    fn paging_across_a_delete_delivers_both_events() {
        let mut store = store12();
        let (mut session, _) = AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        let seq = store
            .save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000))
            .unwrap();
        // Page 1 delivers the add; the mirror now holds
        // the sample.
        let first = session.next_page12(&store, 1).unwrap();
        assert_eq!(first.added_count12(), 1);
        assert_eq!(first.compacted, 0);
        // The delete lands after delivery, so page 2
        // carries the tombstone uncompacted.
        store.save("watch", sample12(HKQuantityType::StepCount, 200.0, 2000)).unwrap();
        store.delete(seq).unwrap();
        let second = session.next_page12(&store, 10).unwrap();
        assert_eq!(second.added_count12(), 1);
        assert_eq!(second.deleted_count12(), 1);
        assert_eq!(second.compacted, 0);
    }

    #[test]
    fn excluded_sources_neither_appear_nor_hold_the_anchor() {
        let mut store = store12();
        let (mut session, _) =
            AnchoredFeedSession12::begin12(&store, kinds12(), vec!["phone".to_string()]).unwrap();
        store.save("phone", sample12(HKQuantityType::StepCount, 100.0, 1000)).unwrap();
        store.save("watch", sample12(HKQuantityType::StepCount, 200.0, 2000)).unwrap();
        let page = session.next_page12(&store, 10).unwrap();
        assert_eq!(page.changes.len(), 1);
        assert_eq!(page.cursor.anchor, 2);
    }

    #[test]
    fn resume_validates_the_cursor() {
        let mut store = store12();
        store.save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000)).unwrap();
        let ahead = FeedCursor12 {
            anchor: 99,
            per_kind: vec![],
        };
        assert!(AnchoredFeedSession12::resume12(&store, kinds12(), Vec::new(), ahead, &[]).is_err());
        let cursor = FeedCursor12 {
            anchor: 0,
            per_kind: vec![(HKQuantityType::StepCount, 0)],
        };
        let mut session =
            AnchoredFeedSession12::resume12(&store, kinds12(), Vec::new(), cursor, &[]).unwrap();
        let page = session.next_page12(&store, 10).unwrap();
        assert_eq!(page.changes.len(), 1);
    }

    #[test]
    fn mirror_application_tracks_the_store() {
        let mut store = store12();
        let (mut session, snapshot) =
            AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        let mut mirror = snapshot;
        let a = store.save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000)).unwrap();
        store.save("watch", sample12(HKQuantityType::HeartRate, 70.0, 1000)).unwrap();
        let page = session.next_page12(&store, 1).unwrap();
        apply_feed_page12(&mut mirror, &page);
        store.delete(a).unwrap();
        let page = session.next_page12(&store, 10).unwrap();
        apply_feed_page12(&mut mirror, &page);
        assert_eq!(mirror.len(), 1);
        assert_eq!(mirror[0].sample.kind, HKQuantityType::HeartRate);
        let summary = summarize_pages12(&[page]);
        assert_eq!(summary.len(), 2);
    }

    #[test]
    fn observer_respects_interval_and_completion() {
        let mut store = store12();
        let (session, _) = AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        let mut observer = FeedObserver12::new12(session, 60.0);
        assert_eq!(observer.poll12(&store, 0.0, 10).unwrap(), ObserverDelivery12::NoChanges);
        store.save("watch", sample12(HKQuantityType::StepCount, 100.0, 1000)).unwrap();
        let delivery = observer.poll12(&store, 10.0, 10).unwrap();
        assert!(matches!(delivery, ObserverDelivery12::Delivered(_)));
        assert!(observer.awaiting_completion12());
        // Incomplete delivery throttles further wakes.
        store.save("watch", sample12(HKQuantityType::StepCount, 200.0, 2000)).unwrap();
        assert!(matches!(
            observer.poll12(&store, 20.0, 10).unwrap(),
            ObserverDelivery12::BlockedByIncompleteDelivery { waiting: 1 }
        ));
        assert_eq!(observer.throttled_polls12(), 1);
        observer.complete_delivery12();
        // Inside the minimum interval: too soon.
        assert!(matches!(
            observer.poll12(&store, 30.0, 10).unwrap(),
            ObserverDelivery12::TooSoon { waiting: 1, next_at } if next_at == 70.0
        ));
        let delivery = observer.poll12(&store, 70.0, 10).unwrap();
        assert!(matches!(delivery, ObserverDelivery12::Delivered(_)));
        assert_eq!(observer.deliveries12(), 2);
    }

    #[test]
    fn zero_page_size_is_refused() {
        let store = store12();
        let (mut session, _) = AnchoredFeedSession12::begin12(&store, kinds12(), Vec::new()).unwrap();
        assert!(session.next_page12(&store, 0).is_err());
        assert_eq!(session.pages_delivered12(), 0);
    }
}
