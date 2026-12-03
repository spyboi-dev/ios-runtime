//! Photos round 9: change-observation coalescing with
//! caller-driven flush windows.
//!
//! Round 4 coalesces a stream of `PHChange` events into
//! one net change, and round 7 turns snapshot diffs into
//! fetch-result change details. Real
//! `PHPhotoLibraryChangeObserver` consumers do not want
//! one callback per raw mutation during a burst (a bulk
//! import fires hundreds): they want one net delivery
//! after the burst settles, and they must not wait
//! forever while mutations keep arriving.
//!
//! `ObserverHub9` is that delivery layer. Raw insert,
//! remove, change, and move events broadcast into a
//! per-observer pending state built on
//! `ChangeAccumulator4`, so the round 4 net rules hold
//! per observer: insert-then-remove cancels,
//! remove-then-reinsert reads as a change, and change
//! marks on assets that end up inserted or removed are
//! absorbed. Moves ride alongside: a move on an asset
//! that ends up inserted or removed is absorbed by that
//! bucket, a move on a changed or untouched asset is
//! preserved (repeated moves keep the first origin and
//! the last destination, and a move that nets back to
//! its origin drops out).
//!
//! Delivery is caller-clock driven, in milliseconds. An
//! observer's pending burst delivers when the quiet
//! window elapses with no new event, when the max delay
//! since the burst's first event forces delivery even
//! though events keep arriving, or on an explicit flush.
//! Each observer owns its pending state: flushing one
//! observer never touches another's burst, and an
//! observer registered mid-burst sees only events from
//! its registration on. A burst whose net change is
//! empty (everything cancelled) delivers nothing and is
//! counted as suppressed. Every delivery lands in a
//! journal with its net entry count, so callers can
//! count delivered changes exactly: a net change's
//! entry count is inserted + removed + changed + moved.

use crate::observers::PHChange;
use crate::round4::{diff_snapshots4, AssetFingerprint4, ChangeAccumulator4, SnapshotDiff4};
use crate::round7::FetchResultChangeDetails7;
use crate::PhotoError;
use std::collections::HashSet;

/// One asset move: `from_index` addresses the ordering
/// before the burst, `to_index` the ordering after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move9 {
    pub id: u64,
    pub from_index: usize,
    pub to_index: usize,
}

/// One raw change event fed to the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawChangeEvent9 {
    Inserted(u64),
    Removed(u64),
    Changed(u64),
    Moved(Move9),
    /// A whole `PHChange` at once, folded with the
    /// accumulator's removals-then-insertions-then-
    /// changes order.
    Batch(PHChange),
}

/// The net change one burst coalesced into: the three
/// `PHChange` buckets plus preserved moves. The buckets
/// are disjoint, in first-occurrence order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetChange9 {
    pub inserted: Vec<u64>,
    pub removed: Vec<u64>,
    pub changed: Vec<u64>,
    pub moved: Vec<Move9>,
    /// Raw events folded into this net change.
    pub raw_events: usize,
}

/// Per-bucket entry counts of a net change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChangeCounts9 {
    pub inserted: usize,
    pub removed: usize,
    pub changed: usize,
    pub moved: usize,
    /// inserted + removed + changed + moved.
    pub total: usize,
}

impl NetChange9 {
    /// The number of net change entries: inserted +
    /// removed + changed + moved. This is the count a
    /// consumer applies, and the count the delivery
    /// journal records.
    pub fn entry_count9(&self) -> usize {
        self.inserted.len() + self.removed.len() + self.changed.len() + self.moved.len()
    }

    /// Alias of `entry_count9` for callers that read
    /// totals.
    pub fn total_entries9(&self) -> usize {
        self.entry_count9()
    }

    pub fn counts9(&self) -> ChangeCounts9 {
        ChangeCounts9 {
            inserted: self.inserted.len(),
            removed: self.removed.len(),
            changed: self.changed.len(),
            moved: self.moved.len(),
            total: self.entry_count9(),
        }
    }

    pub fn is_empty9(&self) -> bool {
        self.entry_count9() == 0
    }

    /// Whether the net change touches `id` in any
    /// bucket, moves included.
    pub fn contains9(&self, id: u64) -> bool {
        self.inserted.contains(&id)
            || self.removed.contains(&id)
            || self.changed.contains(&id)
            || self.moved.iter().any(|m| m.id == id)
    }

    /// The net change as a `PHChange` for round 4
    /// consumers. `PHChange` has no move bucket, so
    /// moves stay in `moved` and are not folded into
    /// `changed`.
    pub fn to_ph_change9(&self) -> PHChange {
        PHChange {
            inserted: self.inserted.clone(),
            removed: self.removed.clone(),
            changed: self.changed.clone(),
        }
    }
}

/// Why a burst delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushReason9 {
    /// No event arrived for the quiet window.
    QuietWindow,
    /// The max delay since the burst's first event
    /// elapsed while events kept arriving.
    MaxDelay,
    /// The caller flushed explicitly.
    Explicit,
}

/// One coalesced delivery to one observer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery9 {
    pub observer_id: u64,
    /// Hub-wide delivery sequence, starting at 1.
    pub sequence: u64,
    pub delivered_at_ms: i64,
    pub reason: FlushReason9,
    pub net: NetChange9,
}

impl Delivery9 {
    pub fn entry_count9(&self) -> usize {
        self.net.entry_count9()
    }
}

/// One journal line per delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRecord9 {
    pub observer_id: u64,
    pub sequence: u64,
    pub delivered_at_ms: i64,
    pub reason: FlushReason9,
    /// Net entries delivered (inserted + removed +
    /// changed + moved).
    pub entry_count: usize,
    pub raw_events: usize,
}

/// Flush timing for the hub, in caller-clock
/// milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoalesceConfig9 {
    /// Deliver once no event has arrived for this long.
    pub quiet_window_ms: i64,
    /// Deliver at most this long after a burst's first
    /// event, however busy the burst stays. Clamped to
    /// at least the quiet window.
    pub max_delay_ms: i64,
}

impl CoalesceConfig9 {
    pub fn new9(quiet_window_ms: i64, max_delay_ms: i64) -> Self {
        let quiet = quiet_window_ms.max(0);
        Self {
            quiet_window_ms: quiet,
            max_delay_ms: max_delay_ms.max(quiet),
        }
    }
}

impl Default for CoalesceConfig9 {
    fn default() -> Self {
        Self::new9(250, 2_000)
    }
}

/// One observer's pending burst.
#[derive(Debug, Default)]
struct Pending9 {
    accumulator: ChangeAccumulator4,
    moves: Vec<Move9>,
    raw_events: usize,
    first_at_ms: Option<i64>,
    last_at_ms: Option<i64>,
}

impl Pending9 {
    fn note_event(&mut self, now_ms: i64) {
        self.raw_events += 1;
        if self.first_at_ms.is_none() {
            self.first_at_ms = Some(now_ms);
        }
        self.last_at_ms = Some(now_ms);
    }

    /// Drop moves the net buckets absorbed: a move on
    /// an asset that ends up inserted or removed, and
    /// a move that nets back to its origin.
    fn reconcile_moves(&mut self) {
        let net = self.accumulator.net_change();
        self.moves.retain(|m| {
            m.from_index != m.to_index
                && !net.inserted.contains(&m.id)
                && !net.removed.contains(&m.id)
        });
    }

    fn apply(&mut self, event: &RawChangeEvent9, now_ms: i64) {
        self.note_event(now_ms);
        match event {
            RawChangeEvent9::Inserted(id) => {
                self.accumulator.apply(&PHChange {
                    inserted: vec![*id],
                    ..PHChange::default()
                });
                self.reconcile_moves();
            }
            RawChangeEvent9::Removed(id) => {
                self.accumulator.apply(&PHChange {
                    removed: vec![*id],
                    ..PHChange::default()
                });
                self.reconcile_moves();
            }
            RawChangeEvent9::Changed(id) => {
                self.accumulator.apply(&PHChange {
                    changed: vec![*id],
                    ..PHChange::default()
                });
                self.reconcile_moves();
            }
            RawChangeEvent9::Moved(movement) => {
                let net = self.accumulator.net_change();
                let absorbed = net.inserted.contains(&movement.id)
                    || net.removed.contains(&movement.id);
                if !absorbed && movement.from_index != movement.to_index {
                    match self.moves.iter_mut().find(|m| m.id == movement.id) {
                        // Repeated moves keep the first
                        // origin, take the last
                        // destination.
                        Some(existing) => existing.to_index = movement.to_index,
                        None => self.moves.push(*movement),
                    }
                }
                self.reconcile_moves();
            }
            RawChangeEvent9::Batch(change) => {
                self.accumulator.apply(change);
                self.reconcile_moves();
            }
        }
    }

    fn net_change(&self) -> NetChange9 {
        let net = self.accumulator.net_change();
        NetChange9 {
            inserted: net.inserted,
            removed: net.removed,
            changed: net.changed,
            moved: self.moves.clone(),
            raw_events: self.raw_events,
        }
    }

    fn clear(&mut self) {
        self.accumulator.reset();
        self.moves.clear();
        self.raw_events = 0;
        self.first_at_ms = None;
        self.last_at_ms = None;
    }

    fn due_reason(&self, config: CoalesceConfig9, now_ms: i64) -> Option<FlushReason9> {
        let first = self.first_at_ms?;
        let last = self.last_at_ms?;
        if now_ms - first >= config.max_delay_ms {
            Some(FlushReason9::MaxDelay)
        } else if now_ms - last >= config.quiet_window_ms {
            Some(FlushReason9::QuietWindow)
        } else {
            None
        }
    }
}

/// Coalesce raw events into one net change, without
/// timing. The same folding the hub applies per
/// observer.
pub fn coalesce_events9(events: &[RawChangeEvent9]) -> NetChange9 {
    let mut pending = Pending9::default();
    for event in events {
        pending.apply(event, 0);
    }
    pending.net_change()
}

/// The net change of a snapshot diff, with move indexes
/// resolved against the before/after id orderings.
pub fn net_change_from_snapshot_diff9(
    diff: &SnapshotDiff4,
    before_ids: &[u64],
    after_ids: &[u64],
) -> NetChange9 {
    let position = |ids: &[u64], id: u64| ids.iter().position(|x| *x == id).unwrap_or(0);
    NetChange9 {
        inserted: diff.inserted.clone(),
        removed: diff.removed.clone(),
        changed: diff.changed.iter().map(|c| c.id).collect(),
        moved: diff
            .moved
            .iter()
            .map(|id| Move9 {
                id: *id,
                from_index: position(before_ids, *id),
                to_index: position(after_ids, *id),
            })
            .collect(),
        raw_events: diff.touched() + diff.moved.len(),
    }
}

/// The observer hub: registered observers, their
/// pending bursts, and the delivery journal.
#[derive(Debug)]
pub struct ObserverHub9 {
    config: CoalesceConfig9,
    observers: Vec<(u64, Pending9)>,
    next_observer_id: u64,
    next_sequence: u64,
    journal: Vec<DeliveryRecord9>,
    suppressed_empty: usize,
}

impl ObserverHub9 {
    pub fn new9(config: CoalesceConfig9) -> Self {
        Self {
            config,
            observers: Vec::new(),
            next_observer_id: 1,
            next_sequence: 1,
            journal: Vec::new(),
            suppressed_empty: 0,
        }
    }

    pub fn config9(&self) -> CoalesceConfig9 {
        self.config
    }

    /// Register an observer; it sees events from now
    /// on, never the bursts already pending for others.
    pub fn register9(&mut self) -> u64 {
        let id = self.next_observer_id;
        self.next_observer_id += 1;
        self.observers.push((id, Pending9::default()));
        id
    }

    /// Unregister: pending events drop undelivered and
    /// no further delivery reaches the observer.
    /// Unknown ids are a typed error.
    pub fn unregister9(&mut self, observer_id: u64) -> Result<(), PhotoError> {
        let before = self.observers.len();
        self.observers.retain(|(id, _)| *id != observer_id);
        if self.observers.len() == before {
            return Err(PhotoError::InvalidImageData(format!(
                "unknown change observer {observer_id}"
            )));
        }
        Ok(())
    }

    pub fn observer_count9(&self) -> usize {
        self.observers.len()
    }

    pub fn observer_ids9(&self) -> Vec<u64> {
        self.observers.iter().map(|(id, _)| *id).collect()
    }

    fn pending(&self, observer_id: u64) -> Option<&Pending9> {
        self.observers
            .iter()
            .find(|(id, _)| *id == observer_id)
            .map(|(_, pending)| pending)
    }

    /// Net entries currently pending for one observer.
    pub fn pending_entry_count9(&self, observer_id: u64) -> Option<usize> {
        self.pending(observer_id).map(|p| p.net_change().entry_count9())
    }

    /// Raw events folded into one observer's pending
    /// burst.
    pub fn pending_raw_events9(&self, observer_id: u64) -> Option<usize> {
        self.pending(observer_id).map(|p| p.raw_events)
    }

    /// Broadcast one raw event into every observer's
    /// pending burst.
    pub fn ingest_event9(&mut self, event: &RawChangeEvent9, now_ms: i64) {
        for (_, pending) in self.observers.iter_mut() {
            pending.apply(event, now_ms);
        }
    }

    /// Broadcast a whole `PHChange` as one raw event.
    pub fn ingest_change9(&mut self, change: &PHChange, now_ms: i64) {
        self.ingest_event9(&RawChangeEvent9::Batch(change.clone()), now_ms);
    }

    /// Broadcast the diff between two snapshots: the
    /// round 4 diff becomes raw remove/insert/change/
    /// move events, with move indexes resolved against
    /// the snapshot orderings.
    pub fn ingest_snapshot_pair9(
        &mut self,
        before: &[AssetFingerprint4],
        after: &[AssetFingerprint4],
        now_ms: i64,
    ) {
        let diff = diff_snapshots4(before, after);
        let before_ids: Vec<u64> = before.iter().map(|f| f.id).collect();
        let after_ids: Vec<u64> = after.iter().map(|f| f.id).collect();
        let net = net_change_from_snapshot_diff9(&diff, &before_ids, &after_ids);
        self.ingest_net9(&net, now_ms);
    }

    /// Broadcast round 7 fetch-result change details.
    /// Non-incremental details (a reload) ingest as the
    /// set difference between the two id lists.
    pub fn ingest_fetch_details9(
        &mut self,
        details: &FetchResultChangeDetails7,
        before_ids: &[u64],
        after_ids: &[u64],
        now_ms: i64,
    ) {
        if !details.has_incremental_changes {
            let after_set: HashSet<u64> = after_ids.iter().copied().collect();
            let before_set: HashSet<u64> = before_ids.iter().copied().collect();
            let net = NetChange9 {
                inserted: after_ids
                    .iter()
                    .filter(|id| !before_set.contains(id))
                    .copied()
                    .collect(),
                removed: before_ids
                    .iter()
                    .filter(|id| !after_set.contains(id))
                    .copied()
                    .collect(),
                changed: Vec::new(),
                moved: Vec::new(),
                raw_events: 0,
            };
            self.ingest_net9(&net, now_ms);
            return;
        }
        let mut events: Vec<RawChangeEvent9> = Vec::new();
        for index in &details.removed_indexes {
            if let Some(id) = before_ids.get(*index) {
                events.push(RawChangeEvent9::Removed(*id));
            }
        }
        for index in &details.inserted_indexes {
            if let Some(id) = after_ids.get(*index) {
                events.push(RawChangeEvent9::Inserted(*id));
            }
        }
        for index in &details.changed_indexes {
            if let Some(id) = after_ids.get(*index) {
                events.push(RawChangeEvent9::Changed(*id));
            }
        }
        for movement in &details.moves {
            events.push(RawChangeEvent9::Moved(Move9 {
                id: movement.id,
                from_index: movement.from,
                to_index: movement.to,
            }));
        }
        for event in &events {
            self.ingest_event9(event, now_ms);
        }
    }

    fn ingest_net9(&mut self, net: &NetChange9, now_ms: i64) {
        let mut events: Vec<RawChangeEvent9> = Vec::new();
        for id in &net.removed {
            events.push(RawChangeEvent9::Removed(*id));
        }
        for id in &net.inserted {
            events.push(RawChangeEvent9::Inserted(*id));
        }
        for id in &net.changed {
            events.push(RawChangeEvent9::Changed(*id));
        }
        for movement in &net.moved {
            events.push(RawChangeEvent9::Moved(*movement));
        }
        for event in &events {
            self.ingest_event9(event, now_ms);
        }
    }

    fn deliver(
        &mut self,
        observer_id: u64,
        now_ms: i64,
        reason: FlushReason9,
    ) -> Option<Delivery9> {
        let position = self.observers.iter().position(|(id, _)| *id == observer_id)?;
        let net = self.observers[position].1.net_change();
        self.observers[position].1.clear();
        if net.is_empty9() {
            // Everything cancelled: no delivery, the
            // burst is counted as suppressed.
            self.suppressed_empty += 1;
            return None;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.journal.push(DeliveryRecord9 {
            observer_id,
            sequence,
            delivered_at_ms: now_ms,
            reason,
            entry_count: net.entry_count9(),
            raw_events: net.raw_events,
        });
        Some(Delivery9 {
            observer_id,
            sequence,
            delivered_at_ms: now_ms,
            reason,
            net,
        })
    }

    /// Advance the caller clock: deliver every burst
    /// whose quiet window elapsed or whose max delay
    /// forced delivery. Bursts still inside their
    /// windows stay pending.
    pub fn tick9(&mut self, now_ms: i64) -> Vec<Delivery9> {
        let due: Vec<(u64, FlushReason9)> = self
            .observers
            .iter()
            .filter_map(|(id, pending)| {
                pending.due_reason(self.config, now_ms).map(|reason| (*id, reason))
            })
            .collect();
        let mut deliveries = Vec::new();
        for (observer_id, reason) in due {
            if let Some(delivery) = self.deliver(observer_id, now_ms, reason) {
                deliveries.push(delivery);
            }
        }
        deliveries
    }

    /// Flush one observer now, whatever its windows
    /// say. Other observers' bursts are untouched.
    /// `Ok(None)` when the observer has nothing net to
    /// deliver.
    pub fn flush9(
        &mut self,
        observer_id: u64,
        now_ms: i64,
    ) -> Result<Option<Delivery9>, PhotoError> {
        if self.pending(observer_id).is_none() {
            return Err(PhotoError::InvalidImageData(format!(
                "unknown change observer {observer_id}"
            )));
        }
        if self.pending(observer_id).map_or(true, |p| p.raw_events == 0) {
            return Ok(None);
        }
        Ok(self.deliver(observer_id, now_ms, FlushReason9::Explicit))
    }

    /// Flush every observer now.
    pub fn flush_all9(&mut self, now_ms: i64) -> Vec<Delivery9> {
        let ids = self.observer_ids9();
        let mut deliveries = Vec::new();
        for id in ids {
            if let Ok(Some(delivery)) = self.flush9(id, now_ms) {
                deliveries.push(delivery);
            }
        }
        deliveries
    }

    pub fn journal9(&self) -> &[DeliveryRecord9] {
        &self.journal
    }

    pub fn delivery_count9(&self) -> usize {
        self.journal.len()
    }

    /// Total net entries delivered across all
    /// deliveries: the journal's entry counts summed.
    pub fn total_delivered_entries9(&self) -> usize {
        self.journal.iter().map(|record| record.entry_count).sum()
    }

    /// Journal entries for one observer, in delivery
    /// order.
    pub fn deliveries_for9(&self, observer_id: u64) -> Vec<&DeliveryRecord9> {
        self.journal
            .iter()
            .filter(|record| record.observer_id == observer_id)
            .collect()
    }

    /// Bursts that coalesced to an empty net change and
    /// delivered nothing.
    pub fn suppressed_empty_count9(&self) -> usize {
        self.suppressed_empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaSubtype, MediaType};

    fn hub() -> ObserverHub9 {
        ObserverHub9::new9(CoalesceConfig9::new9(100, 1_000))
    }

    fn fingerprint(id: u64, favorite: bool) -> AssetFingerprint4 {
        AssetFingerprint4 {
            id,
            media_type: MediaType::Image,
            media_subtype: MediaSubtype::None,
            width: 10,
            height: 10,
            creation_date_bits: 0,
            is_favorite: favorite,
            is_hidden: false,
            image_checksum: id,
        }
    }

    #[test]
    fn burst_coalesces_into_one_delivery() {
        let mut hub = hub();
        let observer = hub.register9();
        for id in 1..=10u64 {
            hub.ingest_event9(&RawChangeEvent9::Inserted(id), id as i64 * 10);
        }
        hub.ingest_event9(&RawChangeEvent9::Changed(3), 105);
        // Still inside the quiet window: nothing yet.
        assert!(hub.tick9(150).is_empty());
        assert_eq!(hub.pending_entry_count9(observer), Some(10));
        assert_eq!(hub.pending_raw_events9(observer), Some(11));
        let deliveries = hub.tick9(205);
        assert_eq!(deliveries.len(), 1);
        let delivery = &deliveries[0];
        assert_eq!(delivery.reason, FlushReason9::QuietWindow);
        assert_eq!(delivery.net.inserted.len(), 10);
        // The change on inserted asset 3 was absorbed.
        assert!(delivery.net.changed.is_empty());
        assert_eq!(delivery.entry_count9(), 10);
        assert_eq!(delivery.net.raw_events, 11);
        assert_eq!(hub.delivery_count9(), 1);
        assert_eq!(hub.total_delivered_entries9(), 10);
        assert_eq!(hub.journal9()[0].entry_count, 10);
        assert_eq!(hub.pending_entry_count9(observer), Some(0));
    }

    #[test]
    fn insert_then_remove_cancels_and_suppresses() {
        let mut hub = hub();
        let observer = hub.register9();
        hub.ingest_event9(&RawChangeEvent9::Inserted(7), 0);
        hub.ingest_event9(&RawChangeEvent9::Removed(7), 10);
        assert_eq!(hub.pending_entry_count9(observer), Some(0));
        let deliveries = hub.tick9(200);
        assert!(deliveries.is_empty());
        assert_eq!(hub.delivery_count9(), 0);
        assert_eq!(hub.suppressed_empty_count9(), 1);
        // A later real change still delivers.
        hub.ingest_event9(&RawChangeEvent9::Inserted(8), 300);
        let deliveries = hub.flush9(observer, 310).unwrap();
        assert_eq!(deliveries.unwrap().net.inserted, vec![8]);
    }

    #[test]
    fn remove_then_reinsert_reads_as_change() {
        let net = coalesce_events9(&[
            RawChangeEvent9::Removed(5),
            RawChangeEvent9::Changed(5),
            RawChangeEvent9::Inserted(5),
            RawChangeEvent9::Changed(6),
            RawChangeEvent9::Removed(6),
        ]);
        // 5: removed then reinserted -> changed.
        // 6: changed then removed -> removed only.
        assert_eq!(net.changed, vec![5]);
        assert_eq!(net.removed, vec![6]);
        assert!(net.inserted.is_empty());
        assert_eq!(net.entry_count9(), 2);
        assert_eq!(
            net.counts9(),
            ChangeCounts9 {
                inserted: 0,
                removed: 1,
                changed: 1,
                moved: 0,
                total: 2,
            }
        );
        assert_eq!(net.to_ph_change9().changed, vec![5]);
    }

    #[test]
    fn moves_preserved_absorbed_and_netted() {
        let net = coalesce_events9(&[
            RawChangeEvent9::Moved(Move9 {
                id: 1,
                from_index: 0,
                to_index: 3,
            }),
            // Second move of 1: keeps origin 0, takes
            // destination 2.
            RawChangeEvent9::Moved(Move9 {
                id: 1,
                from_index: 3,
                to_index: 2,
            }),
            // Move of an inserted asset is absorbed.
            RawChangeEvent9::Inserted(2),
            RawChangeEvent9::Moved(Move9 {
                id: 2,
                from_index: 0,
                to_index: 1,
            }),
            // Move then remove: the move drops.
            RawChangeEvent9::Moved(Move9 {
                id: 3,
                from_index: 1,
                to_index: 4,
            }),
            RawChangeEvent9::Removed(3),
            // Move out and back: nets away.
            RawChangeEvent9::Moved(Move9 {
                id: 4,
                from_index: 2,
                to_index: 5,
            }),
            RawChangeEvent9::Moved(Move9 {
                id: 4,
                from_index: 5,
                to_index: 2,
            }),
            // Move plus change: both survive.
            RawChangeEvent9::Changed(5),
            RawChangeEvent9::Moved(Move9 {
                id: 5,
                from_index: 4,
                to_index: 0,
            }),
        ]);
        assert_eq!(
            net.moved,
            vec![
                Move9 {
                    id: 1,
                    from_index: 0,
                    to_index: 2
                },
                Move9 {
                    id: 5,
                    from_index: 4,
                    to_index: 0
                },
            ]
        );
        assert_eq!(net.inserted, vec![2]);
        assert_eq!(net.removed, vec![3]);
        assert_eq!(net.changed, vec![5]);
        assert_eq!(net.entry_count9(), 5);
        assert!(net.contains9(1));
        assert!(net.contains9(5));
    }

    #[test]
    fn quiet_window_resets_but_max_delay_forces() {
        let mut hub = ObserverHub9::new9(CoalesceConfig9::new9(100, 300));
        hub.register9();
        // Events every 90 ms keep the quiet window open.
        for step in 0..3i64 {
            hub.ingest_event9(&RawChangeEvent9::Inserted(step as u64 + 1), step * 90);
            assert!(hub.tick9(step * 90 + 50).is_empty());
        }
        hub.ingest_event9(&RawChangeEvent9::Inserted(4), 270);
        // At t=300 the burst is 300 ms old: max delay
        // forces delivery despite the recent event.
        let deliveries = hub.tick9(300);
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].reason, FlushReason9::MaxDelay);
        assert_eq!(deliveries[0].net.inserted.len(), 4);
    }

    #[test]
    fn explicit_flush_delivers_immediately() {
        let mut hub = hub();
        let observer = hub.register9();
        hub.ingest_change9(
            &PHChange {
                inserted: vec![1, 2],
                removed: vec![9],
                changed: vec![3],
            },
            0,
        );
        let delivery = hub.flush9(observer, 1).unwrap().unwrap();
        assert_eq!(delivery.reason, FlushReason9::Explicit);
        assert_eq!(delivery.entry_count9(), 4);
        assert_eq!(delivery.net.raw_events, 1);
        // Nothing pending: a second flush is empty, not
        // an error, and an unknown observer errors.
        assert!(hub.flush9(observer, 2).unwrap().is_none());
        assert!(hub.flush9(999, 2).is_err());
    }

    #[test]
    fn unregister_stops_delivery_and_drops_pending() {
        let mut hub = hub();
        let first = hub.register9();
        let second = hub.register9();
        hub.ingest_event9(&RawChangeEvent9::Inserted(1), 0);
        hub.unregister9(first).unwrap();
        assert!(hub.unregister9(first).is_err());
        hub.ingest_event9(&RawChangeEvent9::Inserted(2), 10);
        let deliveries = hub.tick9(200);
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].observer_id, second);
        assert_eq!(deliveries[0].net.inserted, vec![1, 2]);
        assert!(hub.deliveries_for9(first).is_empty());
        assert_eq!(hub.deliveries_for9(second).len(), 1);
    }

    #[test]
    fn observers_have_independent_pending_state() {
        let mut hub = hub();
        let early = hub.register9();
        hub.ingest_event9(&RawChangeEvent9::Inserted(1), 0);
        // Registered mid-burst: sees only later events.
        let late = hub.register9();
        hub.ingest_event9(&RawChangeEvent9::Inserted(2), 10);
        assert_eq!(hub.pending_entry_count9(early), Some(2));
        assert_eq!(hub.pending_entry_count9(late), Some(1));
        // Flushing early does not steal late's burst.
        let early_delivery = hub.flush9(early, 20).unwrap().unwrap();
        assert_eq!(early_delivery.net.inserted, vec![1, 2]);
        assert_eq!(hub.pending_entry_count9(late), Some(1));
        let late_delivery = hub.flush9(late, 30).unwrap().unwrap();
        assert_eq!(late_delivery.net.inserted, vec![2]);
        assert_eq!(hub.delivery_count9(), 2);
        assert_eq!(hub.total_delivered_entries9(), 3);
        assert_eq!(hub.journal9()[0].sequence, 1);
        assert_eq!(hub.journal9()[1].sequence, 2);
    }

    #[test]
    fn snapshot_pair_ingests_diff_with_moves() {
        let mut hub = hub();
        let observer = hub.register9();
        let before: Vec<AssetFingerprint4> =
            [1, 2, 3, 4].iter().map(|id| fingerprint(*id, false)).collect();
        let mut after: Vec<AssetFingerprint4> =
            [2, 3, 4, 1, 5].iter().map(|id| fingerprint(*id, false)).collect();
        after[0].is_favorite = true; // id 2 changed
        hub.ingest_snapshot_pair9(&before, &after, 0);
        let delivery = hub.flush9(observer, 10).unwrap().unwrap();
        assert_eq!(delivery.net.inserted, vec![5]);
        assert_eq!(delivery.net.changed, vec![2]);
        assert_eq!(
            delivery.net.moved,
            vec![Move9 {
                id: 1,
                from_index: 0,
                to_index: 3
            }]
        );
        assert_eq!(delivery.entry_count9(), 3);
        // The pure diff helper agrees.
        let diff = diff_snapshots4(&before, &after);
        let net = net_change_from_snapshot_diff9(&diff, &[1, 2, 3, 4], &[2, 3, 4, 1, 5]);
        assert_eq!(net.entry_count9(), 3);
    }

    #[test]
    fn twenty_one_net_entries_count_exactly() {
        // The bridge-proof shape: a burst whose net is
        // 21 entries, counted three ways.
        let mut hub = hub();
        let observer = hub.register9();
        let mut events: Vec<RawChangeEvent9> = Vec::new();
        for id in 1..=12u64 {
            events.push(RawChangeEvent9::Inserted(id));
        }
        for id in 20..=24u64 {
            events.push(RawChangeEvent9::Removed(id));
        }
        for id in 30..=32u64 {
            events.push(RawChangeEvent9::Changed(id));
        }
        events.push(RawChangeEvent9::Moved(Move9 {
            id: 40,
            from_index: 0,
            to_index: 9,
        }));
        // Noise that must not change the net count: an
        // insert/remove pair and a change on an insert.
        events.push(RawChangeEvent9::Inserted(99));
        events.push(RawChangeEvent9::Removed(99));
        events.push(RawChangeEvent9::Changed(1));
        for (step, event) in events.iter().enumerate() {
            hub.ingest_event9(event, step as i64);
        }
        let delivery = hub.flush9(observer, 1_000).unwrap().unwrap();
        assert_eq!(delivery.entry_count9(), 21);
        assert_eq!(delivery.net.total_entries9(), 21);
        assert_eq!(delivery.net.counts9().total, 21);
        assert_eq!(hub.total_delivered_entries9(), 21);
        assert_eq!(hub.journal9()[0].entry_count, 21);
        assert_eq!(coalesce_events9(&events).entry_count9(), 21);
    }
}
