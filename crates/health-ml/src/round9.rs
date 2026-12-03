//! Health round 9: anchored statistics queries with
//! incremental bucket updates.
//!
//! Round 6 collects an anchored statistics collection
//! in one shot, and round 5 syncs samples through
//! sequence anchors. A dashboard that stays open needs
//! both at once: collect once, then, as new samples
//! arrive or old ones are deleted, recompute only the
//! buckets those samples fall in and report which
//! buckets actually changed.
//!
//! `AnchoredStatisticsSession9` holds a
//! `StatisticsQuery9` (kind, unit, bucket anchor,
//! interval, range, excluded sources), a mirror of the
//! included live samples from `AnchoredStore5`, the
//! current `StatisticsCollection6`, and the sync anchor
//! the collection reflects. `begin9` builds the initial
//! collection from the mirror with round 6's bucket
//! math (`bucket_index6`, checked conversion through
//! `convert_sample4`, empty buckets present, headline
//! by aggregation style). `update9` runs the round 5
//! anchored query from the session anchor, folds the
//! added and deleted samples into the mirror, and
//! recomputes only the buckets they touch: an added
//! sample touches its start bucket, a deleted sample
//! touches the bucket it used to sit in, and samples
//! outside the collection's coverage touch nothing.
//! The update reports the buckets whose values changed
//! and the new anchor.
//!
//! Source exclusion follows round 5: excluded sources'
//! samples never enter the mirror, and they do not
//! hold the anchor back — an update whose only news is
//! an excluded sample advances the anchor with no
//! changed buckets and no recomputation. An anchor
//! ahead of the store is refused, as is an anchor that
//! would skip events the session has not applied. A
//! failed update (for example a sample whose unit
//! cannot convert) leaves the session untouched: the
//! anchor does not advance past data the collection
//! does not reflect.

use crate::round4::{aggregation_style4, convert_sample4, AggregationStyle4};
use crate::round5::{AnchoredQuery5, AnchoredSample5, AnchoredStore5};
use crate::round6::{bucket_index6, StatisticsBucket6, StatisticsCollection6};
use crate::types::HKUnit;
use crate::{HKQuantityType, HealthError};

/// An anchored statistics query: the round 6
/// collection parameters plus source exclusion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatisticsQuery9 {
    pub kind: HKQuantityType,
    pub unit: HKUnit,
    /// Bucket alignment anchor, seconds since 1970.
    pub anchor_unix: i64,
    pub interval_secs: i64,
    pub start_unix: i64,
    pub end_unix: i64,
    pub excluded_sources: Vec<String>,
}

impl StatisticsQuery9 {
    pub fn new9(
        kind: HKQuantityType,
        unit: HKUnit,
        anchor_unix: i64,
        interval_secs: i64,
        start_unix: i64,
        end_unix: i64,
    ) -> Self {
        Self {
            kind,
            unit,
            anchor_unix,
            interval_secs,
            start_unix,
            end_unix,
            excluded_sources: Vec::new(),
        }
    }

    pub fn excluding9(mut self, source: &str) -> Self {
        self.excluded_sources.push(source.to_string());
        self
    }

    pub fn style9(&self) -> AggregationStyle4 {
        aggregation_style4(self.kind)
    }

    fn validate9(&self) -> Result<(), HealthError> {
        if self.interval_secs <= 0 {
            return Err(HealthError::InvalidSample(
                "statistics interval must be positive".to_string(),
            ));
        }
        if self.end_unix <= self.start_unix {
            return Err(HealthError::InvalidSample(
                "statistics range is empty".to_string(),
            ));
        }
        Ok(())
    }

    /// The bucket coverage `[cover_start, cover_end)`:
    /// every bucket intersecting the query range,
    /// widened to whole buckets, as round 6 covers.
    pub fn cover_range9(&self) -> (i64, i64) {
        let first = bucket_index6(self.anchor_unix, self.interval_secs, self.start_unix);
        let last = bucket_index6(self.anchor_unix, self.interval_secs, self.end_unix - 1);
        (
            self.anchor_unix + first * self.interval_secs,
            self.anchor_unix + (last + 1) * self.interval_secs,
        )
    }

    /// The start of the bucket containing `unix` when
    /// that bucket is inside the coverage, else `None`.
    pub fn bucket_start_for9(&self, unix: i64) -> Option<i64> {
        let (cover_start, cover_end) = self.cover_range9();
        if unix < cover_start || unix >= cover_end {
            return None;
        }
        let index = bucket_index6(self.anchor_unix, self.interval_secs, unix);
        Some(self.anchor_unix + index * self.interval_secs)
    }
}

/// What one incremental update did.
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticsUpdate9 {
    pub previous_anchor: u64,
    /// Resume from here next time; advances past
    /// excluded sources' samples too.
    pub new_anchor: u64,
    /// The buckets whose values changed, in their new
    /// state, ordered by start.
    pub changed_buckets: Vec<StatisticsBucket6>,
    /// Buckets recomputed to answer this update. Only
    /// buckets an added or deleted sample touched are
    /// recomputed; the rest of the collection is not
    /// rescanned.
    pub buckets_recomputed: usize,
    /// Samples the anchored query delivered (excluded
    /// sources already filtered out).
    pub samples_added: usize,
    /// Deletions the anchored query delivered that
    /// removed a mirrored sample.
    pub samples_deleted: usize,
}

impl StatisticsUpdate9 {
    pub fn changed_count9(&self) -> usize {
        self.changed_buckets.len()
    }

    pub fn changed_starts9(&self) -> Vec<i64> {
        self.changed_buckets.iter().map(|b| b.start_unix).collect()
    }

    /// No bucket's values moved. The anchor may still
    /// have advanced (excluded or out-of-coverage
    /// news).
    pub fn is_no_change9(&self) -> bool {
        self.changed_buckets.is_empty()
    }

    pub fn anchor_advanced9(&self) -> bool {
        self.new_anchor > self.previous_anchor
    }
}

/// Refuse an anchor the store has not reached.
pub fn validate_anchor9(store: &AnchoredStore5, anchor: u64) -> Result<(), HealthError> {
    if anchor > store.current_anchor() {
        return Err(HealthError::InvalidSample(format!(
            "anchor {} is ahead of the store ({})",
            anchor,
            store.current_anchor()
        )));
    }
    Ok(())
}

fn empty_bucket9(query: &StatisticsQuery9, start_unix: i64) -> StatisticsBucket6 {
    StatisticsBucket6 {
        start_unix,
        end_unix: start_unix + query.interval_secs,
        count: 0,
        sum: 0.0,
        average: None,
        min: None,
        max: None,
        most_recent: None,
    }
}

/// Recompute one bucket from the mirror, with round
/// 6's rules: samples bucket by start time after
/// checked conversion; most-recent breaks ties toward
/// the later sample.
fn recompute_bucket9(
    query: &StatisticsQuery9,
    mirror: &[AnchoredSample5],
    start_unix: i64,
) -> Result<StatisticsBucket6, HealthError> {
    let mut bucket = empty_bucket9(query, start_unix);
    for anchored in mirror {
        let sample = &anchored.sample;
        if sample.kind != query.kind {
            continue;
        }
        if sample.start_unix < bucket.start_unix || sample.start_unix >= bucket.end_unix {
            continue;
        }
        let value = convert_sample4(sample, query.unit)?;
        bucket.count += 1;
        bucket.sum += value;
        bucket.min = Some(bucket.min.map_or(value, |m| m.min(value)));
        bucket.max = Some(bucket.max.map_or(value, |m| m.max(value)));
        let replace = match bucket.most_recent {
            Some((_, t)) => sample.start_unix >= t,
            None => true,
        };
        if replace {
            bucket.most_recent = Some((value, sample.start_unix));
        }
    }
    if bucket.count > 0 {
        bucket.average = Some(bucket.sum / bucket.count as f64);
    }
    Ok(bucket)
}

fn build_collection9(
    query: &StatisticsQuery9,
    mirror: &[AnchoredSample5],
) -> Result<StatisticsCollection6, HealthError> {
    let (cover_start, cover_end) = query.cover_range9();
    let mut buckets = Vec::new();
    let mut start = cover_start;
    while start < cover_end {
        buckets.push(recompute_bucket9(query, mirror, start)?);
        start += query.interval_secs;
    }
    Ok(StatisticsCollection6 {
        kind: query.kind,
        unit: query.unit,
        anchor_unix: query.anchor_unix,
        interval_secs: query.interval_secs,
        buckets,
    })
}

/// A live anchored statistics session over an
/// `AnchoredStore5`.
#[derive(Debug)]
pub struct AnchoredStatisticsSession9 {
    query: StatisticsQuery9,
    anchor: u64,
    collection: StatisticsCollection6,
    mirror: Vec<AnchoredSample5>,
    buckets_recomputed_total: usize,
    updates: usize,
}

impl AnchoredStatisticsSession9 {
    /// Begin a session: mirror the store's included
    /// live samples, collect the initial buckets, and
    /// anchor at the store's current anchor. Read
    /// authorization is enforced through the store,
    /// as round 6 enforces it.
    pub fn begin9(
        store: &AnchoredStore5,
        query: StatisticsQuery9,
    ) -> Result<Self, HealthError> {
        query.validate9()?;
        let (cover_start, cover_end) = query.cover_range9();
        // Authorization gate: an unauthorized kind fails
        // here, not as an empty collection.
        store.store().query_samples(query.kind, cover_start, cover_end - 1)?;
        let mirror: Vec<AnchoredSample5> = store
            .live_samples(query.kind)
            .into_iter()
            .filter(|s| !query.excluded_sources.contains(&s.source))
            .cloned()
            .collect();
        let collection = build_collection9(&query, &mirror)?;
        let buckets_recomputed_total = collection.buckets.len();
        Ok(Self {
            query,
            anchor: store.current_anchor(),
            collection,
            mirror,
            buckets_recomputed_total,
            updates: 0,
        })
    }

    pub fn query9(&self) -> &StatisticsQuery9 {
        &self.query
    }

    /// The sync anchor the collection currently
    /// reflects.
    pub fn anchor9(&self) -> u64 {
        self.anchor
    }

    pub fn collection9(&self) -> &StatisticsCollection6 {
        &self.collection
    }

    pub fn style9(&self) -> AggregationStyle4 {
        self.query.style9()
    }

    pub fn bucket_at9(&self, unix: i64) -> Option<&StatisticsBucket6> {
        self.collection.bucket_at6(unix)
    }

    /// The headline value at a time: sum for cumulative
    /// types (0 for an empty bucket), average for
    /// discrete types (`None` for an empty bucket or a
    /// time outside the coverage).
    pub fn headline_at9(&self, unix: i64) -> Option<f64> {
        self.collection
            .bucket_at6(unix)
            .and_then(|bucket| bucket.headline(self.style9()))
    }

    /// Buckets recomputed across the session's life,
    /// initial collection included.
    pub fn buckets_recomputed_total9(&self) -> usize {
        self.buckets_recomputed_total
    }

    pub fn update_count9(&self) -> usize {
        self.updates
    }

    /// Included live samples currently mirrored.
    pub fn mirror_len9(&self) -> usize {
        self.mirror.len()
    }

    /// Incremental update from the session's anchor.
    pub fn update9(
        &mut self,
        store: &AnchoredStore5,
    ) -> Result<StatisticsUpdate9, HealthError> {
        let anchor = self.anchor;
        self.update_from_anchor9(store, anchor)
    }

    /// Incremental update from an explicit anchor. The
    /// anchor must not be ahead of the store, and must
    /// not skip events this session has not applied
    /// (an anchor behind the session's replays
    /// idempotently: already-mirrored samples dedupe
    /// and already-removed deletions find nothing).
    pub fn update_from_anchor9(
        &mut self,
        store: &AnchoredStore5,
        anchor: u64,
    ) -> Result<StatisticsUpdate9, HealthError> {
        validate_anchor9(store, anchor)?;
        if anchor > self.anchor {
            return Err(HealthError::InvalidSample(format!(
                "anchor {} skips unapplied events (session is at {})",
                anchor, self.anchor
            )));
        }
        if !store.store().is_authorized(self.query.kind) {
            return Err(HealthError::NotAuthorized(
                self.query.kind.identifier().to_string(),
            ));
        }
        let mut anchored_query = AnchoredQuery5::new(self.query.kind).from_anchor(anchor);
        for source in &self.query.excluded_sources {
            anchored_query = anchored_query.excluding(source);
        }
        let result = store.query(&anchored_query)?;

        // Fold into a candidate mirror first; the
        // session commits only after every affected
        // bucket recomputes cleanly.
        let mut candidate = self.mirror.clone();
        let mut affected: Vec<i64> = Vec::new();
        let mut samples_deleted = 0usize;
        for deleted in &result.deleted {
            if let Some(position) = candidate
                .iter()
                .position(|s| s.sequence == deleted.deleted_sequence)
            {
                let removed = candidate.remove(position);
                samples_deleted += 1;
                if let Some(start) = self.query.bucket_start_for9(removed.sample.start_unix) {
                    affected.push(start);
                }
            }
            // A deletion of an excluded or never-mirrored
            // sample touches no bucket; the anchor still
            // advances past it.
        }
        for added in &result.added {
            if !candidate.iter().any(|s| s.sequence == added.sequence) {
                candidate.push(added.clone());
            }
            if let Some(start) = self.query.bucket_start_for9(added.sample.start_unix) {
                affected.push(start);
            }
        }
        candidate.sort_by_key(|s| s.sequence);
        affected.sort_unstable();
        affected.dedup();

        let mut recomputed: Vec<StatisticsBucket6> = Vec::new();
        for start in &affected {
            recomputed.push(recompute_bucket9(&self.query, &candidate, *start)?);
        }
        let changed_buckets: Vec<StatisticsBucket6> = recomputed
            .iter()
            .filter(|new_bucket| {
                self.collection
                    .buckets
                    .iter()
                    .find(|old| old.start_unix == new_bucket.start_unix)
                    .map_or(true, |old| old != *new_bucket)
            })
            .cloned()
            .collect();

        // Commit.
        self.mirror = candidate;
        for new_bucket in recomputed {
            if let Some(slot) = self
                .collection
                .buckets
                .iter_mut()
                .find(|old| old.start_unix == new_bucket.start_unix)
            {
                *slot = new_bucket;
            }
        }
        let previous_anchor = self.anchor;
        self.anchor = result.new_anchor;
        self.buckets_recomputed_total += affected.len();
        self.updates += 1;
        Ok(StatisticsUpdate9 {
            previous_anchor,
            new_anchor: result.new_anchor,
            changed_buckets,
            buckets_recomputed: affected.len(),
            samples_added: result.added.len(),
            samples_deleted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round6::collect_statistics6;
    use crate::HKQuantitySample;

    const HOUR: i64 = 3600;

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

    fn steps_query() -> StatisticsQuery9 {
        StatisticsQuery9::new9(HKQuantityType::StepCount, HKUnit::Count, 0, HOUR, 0, 3 * HOUR)
    }

    #[test]
    fn initial_collection_matches_round6() {
        let mut store = store_with_auth();
        store.save("watch", steps(100.0, 100)).unwrap();
        store.save("watch", steps(50.0, 200)).unwrap();
        store.save("phone", steps(25.0, 3700)).unwrap();
        let session = AnchoredStatisticsSession9::begin9(&store, steps_query()).unwrap();
        let expected = collect_statistics6(
            store.store(),
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            HOUR,
            0,
            3 * HOUR,
        )
        .unwrap();
        assert_eq!(session.collection9(), &expected);
        assert_eq!(session.anchor9(), store.current_anchor());
        assert_eq!(session.headline_at9(100), Some(150.0));
        // Empty cumulative bucket headlines 0.
        assert_eq!(session.headline_at9(2 * HOUR + 10), Some(0.0));
        assert_eq!(session.buckets_recomputed_total9(), 3);
    }

    #[test]
    fn added_sample_recomputes_only_its_bucket() {
        let mut store = store_with_auth();
        store.save("watch", steps(100.0, 100)).unwrap();
        store.save("watch", steps(200.0, 3700)).unwrap();
        let mut session = AnchoredStatisticsSession9::begin9(&store, steps_query()).unwrap();
        store.save("watch", steps(30.0, 3800)).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_starts9(), vec![HOUR]);
        assert_eq!(update.changed_buckets[0].sum, 230.0);
        assert_eq!(update.changed_buckets[0].count, 2);
        assert_eq!(update.buckets_recomputed, 1);
        assert_eq!(update.samples_added, 1);
        assert!(update.anchor_advanced9());
        assert_eq!(session.bucket_at9(100).unwrap().sum, 100.0);
        assert_eq!(session.buckets_recomputed_total9(), 4);
        assert_eq!(session.update_count9(), 1);
    }

    #[test]
    fn deleted_sample_changes_its_bucket() {
        let mut store = store_with_auth();
        let first = store.save("watch", steps(100.0, 100)).unwrap();
        store.save("watch", steps(50.0, 200)).unwrap();
        let mut session = AnchoredStatisticsSession9::begin9(&store, steps_query()).unwrap();
        store.delete(first).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_starts9(), vec![0]);
        assert_eq!(update.changed_buckets[0].sum, 50.0);
        assert_eq!(update.changed_buckets[0].count, 1);
        assert_eq!(update.samples_deleted, 1);
        assert_eq!(update.buckets_recomputed, 1);
        // Deleting the last sample empties the bucket.
        let second = session.mirror_len9();
        assert_eq!(second, 1);
        let remaining = store.live_samples(HKQuantityType::StepCount)[0].sequence;
        store.delete(remaining).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_buckets[0].count, 0);
        assert_eq!(update.changed_buckets[0].headline(session.style9()), Some(0.0));
    }

    #[test]
    fn excluded_source_does_not_hold_anchor_back() {
        let mut store = store_with_auth();
        store.save("watch", steps(100.0, 100)).unwrap();
        let query = steps_query().excluding9("myapp");
        let mut session = AnchoredStatisticsSession9::begin9(&store, query).unwrap();
        let anchor_before = session.anchor9();
        store.save("myapp", steps(999.0, 200)).unwrap();
        let update = session.update9(&store).unwrap();
        assert!(update.is_no_change9());
        assert_eq!(update.buckets_recomputed, 0);
        assert_eq!(update.samples_added, 0);
        assert_eq!(update.previous_anchor, anchor_before);
        assert_eq!(update.new_anchor, store.current_anchor());
        assert!(update.anchor_advanced9());
        assert_eq!(session.bucket_at9(100).unwrap().sum, 100.0);
        // An included sample in the same bucket still
        // lands, and the excluded one never appears.
        store.save("watch", steps(1.0, 300)).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_buckets[0].sum, 101.0);
    }

    #[test]
    fn no_change_update_keeps_anchor_and_changes_nothing() {
        let mut store = store_with_auth();
        store.save("watch", steps(100.0, 100)).unwrap();
        let mut session = AnchoredStatisticsSession9::begin9(&store, steps_query()).unwrap();
        let update = session.update9(&store).unwrap();
        assert!(update.is_no_change9());
        assert_eq!(update.changed_count9(), 0);
        assert_eq!(update.new_anchor, update.previous_anchor);
        assert_eq!(update.buckets_recomputed, 0);
        // Out-of-coverage news advances the anchor
        // without touching buckets.
        store.save("watch", steps(500.0, 10 * HOUR)).unwrap();
        let update = session.update9(&store).unwrap();
        assert!(update.is_no_change9());
        assert!(update.anchor_advanced9());
        assert_eq!(update.buckets_recomputed, 0);
        assert_eq!(update.samples_added, 1);
    }

    #[test]
    fn anchor_ahead_and_skipping_anchors_are_refused() {
        let mut store = store_with_auth();
        store.save("watch", steps(100.0, 100)).unwrap();
        let mut session = AnchoredStatisticsSession9::begin9(&store, steps_query()).unwrap();
        assert!(validate_anchor9(&store, 999).is_err());
        assert!(session.update_from_anchor9(&store, 999).is_err());
        // An anchor past the session's would skip the
        // next sample: refused even though the store
        // has reached it.
        store.save("watch", steps(50.0, 200)).unwrap();
        let store_anchor = store.current_anchor();
        assert!(store_anchor > session.anchor9());
        assert!(session.update_from_anchor9(&store, store_anchor).is_err());
        // The session is untouched by the refusals.
        assert_eq!(session.bucket_at9(100).unwrap().sum, 100.0);
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_buckets[0].sum, 150.0);
        // Replaying from an older anchor is idempotent.
        let replay = session.update_from_anchor9(&store, 0).unwrap();
        assert!(replay.is_no_change9());
        assert_eq!(replay.new_anchor, store.current_anchor());
    }

    #[test]
    fn discrete_empty_bucket_has_no_headline() {
        let mut store = store_with_auth();
        store
            .save(
                "watch",
                HKQuantitySample::new(HKQuantityType::HeartRate, 60.0, "count/min", 100, 130)
                    .unwrap(),
            )
            .unwrap();
        store
            .save(
                "watch",
                HKQuantitySample::new(HKQuantityType::HeartRate, 90.0, "count/min", 200, 230)
                    .unwrap(),
            )
            .unwrap();
        let query = StatisticsQuery9::new9(
            HKQuantityType::HeartRate,
            HKUnit::Count,
            0,
            HOUR,
            0,
            3 * HOUR,
        );
        let mut session = AnchoredStatisticsSession9::begin9(&store, query).unwrap();
        assert_eq!(session.style9(), AggregationStyle4::Discrete);
        assert_eq!(session.headline_at9(100), Some(75.0));
        // Empty discrete bucket: no headline.
        assert_eq!(session.headline_at9(HOUR + 10), None);
        assert_eq!(session.bucket_at9(HOUR + 10).unwrap().count, 0);
        // Filling it gives it a headline; emptying it
        // again takes the headline away.
        let seq = store
            .save(
                "watch",
                HKQuantitySample::new(
                    HKQuantityType::HeartRate,
                    120.0,
                    "count/min",
                    HOUR + 50,
                    HOUR + 80,
                )
                .unwrap(),
            )
            .unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_starts9(), vec![HOUR]);
        assert_eq!(session.headline_at9(HOUR + 10), Some(120.0));
        store.delete(seq).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_starts9(), vec![HOUR]);
        assert_eq!(session.headline_at9(HOUR + 10), None);
    }

    #[test]
    fn multi_bucket_update_recomputes_each_touched_bucket() {
        let mut store = store_with_auth();
        let mut session = AnchoredStatisticsSession9::begin9(&store, steps_query()).unwrap();
        store.save("watch", steps(10.0, 100)).unwrap();
        store.save("watch", steps(20.0, 2 * HOUR + 100)).unwrap();
        store.save("watch", steps(30.0, 2 * HOUR + 200)).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.changed_starts9(), vec![0, 2 * HOUR]);
        assert_eq!(update.buckets_recomputed, 2);
        assert_eq!(update.samples_added, 3);
        assert_eq!(session.collection9().total_sum6(), 60.0);
        // A sample added and deleted before the update
        // runs never enters the mirror (the anchored
        // query delivers only its tombstone, whose
        // bucket the session cannot know), so nothing
        // recomputes and nothing changes; the anchor
        // still advances.
        let seq = store.save("watch", steps(40.0, 300)).unwrap();
        store.delete(seq).unwrap();
        let update = session.update9(&store).unwrap();
        assert_eq!(update.buckets_recomputed, 0);
        assert_eq!(update.samples_deleted, 0);
        assert!(update.anchor_advanced9());
        assert!(update.is_no_change9());
        assert_eq!(session.bucket_at9(100).unwrap().sum, 10.0);
    }

    #[test]
    fn invalid_query_and_unauthorized_kind_are_refused() {
        let store = store_with_auth();
        let bad_interval = StatisticsQuery9::new9(
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            0,
            0,
            HOUR,
        );
        assert!(AnchoredStatisticsSession9::begin9(&store, bad_interval).is_err());
        let bad_range = StatisticsQuery9::new9(
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            HOUR,
            HOUR,
            HOUR,
        );
        assert!(AnchoredStatisticsSession9::begin9(&store, bad_range).is_err());
        let bare = AnchoredStore5::new();
        assert!(AnchoredStatisticsSession9::begin9(&bare, steps_query()).is_err());
    }
}
