//! Round 6: anchored statistics collections.
//!
//! Round 4 cut a range into buckets starting at the range
//! start. `HKStatisticsCollectionQuery` does something
//! subtly different: buckets align to an anchor date, so
//! "steps per day" buckets begin at midnight even when the
//! query range starts at noon, and two queries over
//! different ranges produce buckets that line up. This
//! round implements the anchored form:
//!
//! - bucket boundaries are `anchor + k * interval` for
//!   every integer k, positive or negative;
//! - the collection covers every bucket intersecting the
//!   query range, empty buckets included;
//! - samples bucket by start time (the round 4 rule) after
//!   checked unit conversion;
//! - each bucket reports count, sum, average, min, max,
//!   and the most recent sample, and `headline` follows
//!   the type's aggregation style.
//!
//! On top of the collection: enumeration over a subrange
//! (the `enumerateStatisticsFromDate` walk) and a delta
//! between two collections over the same buckets, which
//! is how a dashboard answers "today versus yesterday"
//! bucket by bucket.

use crate::round4::{aggregation_style4, convert_sample4, AggregationStyle4};
use crate::types::HKUnit;
use crate::{HKHealthStore, HKQuantityType, HealthError};

/// One anchored bucket of a statistics collection.
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticsBucket6 {
    /// Bucket start, seconds since 1970 (anchor-aligned).
    pub start_unix: i64,
    pub end_unix: i64,
    pub count: usize,
    pub sum: f64,
    pub average: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The most recent sample's value and start time.
    pub most_recent: Option<(f64, i64)>,
}

impl StatisticsBucket6 {
    /// The value a chart plots: sum for cumulative types,
    /// average for discrete types. Empty buckets read 0
    /// for cumulative and None for discrete.
    pub fn headline(&self, style: AggregationStyle4) -> Option<f64> {
        match style {
            AggregationStyle4::Cumulative => Some(self.sum),
            AggregationStyle4::Discrete => self.average,
        }
    }
}

/// An anchored statistics collection over one quantity
/// type, in one unit.
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticsCollection6 {
    pub kind: HKQuantityType,
    pub unit: HKUnit,
    pub anchor_unix: i64,
    pub interval_secs: i64,
    pub buckets: Vec<StatisticsBucket6>,
}

impl StatisticsCollection6 {
    pub fn style(&self) -> AggregationStyle4 {
        aggregation_style4(self.kind)
    }

    /// Buckets intersecting `[from_unix, to_unix)`, the
    /// `enumerateStatisticsFromDate:toDate:` walk.
    pub fn enumerate6(&self, from_unix: i64, to_unix: i64) -> Vec<&StatisticsBucket6> {
        self.buckets
            .iter()
            .filter(|b| b.start_unix < to_unix && b.end_unix > from_unix)
            .collect()
    }

    /// The bucket containing a time, when the collection
    /// covers it.
    pub fn bucket_at6(&self, unix: i64) -> Option<&StatisticsBucket6> {
        self.buckets
            .iter()
            .find(|b| unix >= b.start_unix && unix < b.end_unix)
    }

    pub fn total_count6(&self) -> usize {
        self.buckets.iter().map(|b| b.count).sum()
    }

    pub fn total_sum6(&self) -> f64 {
        self.buckets.iter().map(|b| b.sum).sum()
    }
}

/// The bucket index of a time under an anchor and
/// interval: floor division, so times before the anchor
/// get negative indices and still align.
pub fn bucket_index6(anchor_unix: i64, interval_secs: i64, unix: i64) -> i64 {
    (unix - anchor_unix).div_euclid(interval_secs)
}

/// Collect anchored statistics for `kind` over
/// `[start_unix, end_unix)`. Buckets align to
/// `anchor_unix` every `interval_secs`; every bucket
/// intersecting the range is present, empty or not.
/// Samples bucket by start time; a sample starting before
/// the range but ending inside it belongs to its start
/// bucket and is included only when that bucket intersects
/// the range, matching the collection's coverage rule.
pub fn collect_statistics6(
    store: &HKHealthStore,
    kind: HKQuantityType,
    unit: HKUnit,
    anchor_unix: i64,
    interval_secs: i64,
    start_unix: i64,
    end_unix: i64,
) -> Result<StatisticsCollection6, HealthError> {
    if interval_secs <= 0 {
        return Err(HealthError::InvalidSample(
            "statistics interval must be positive".to_string(),
        ));
    }
    if end_unix <= start_unix {
        return Err(HealthError::InvalidSample(
            "statistics range is empty".to_string(),
        ));
    }
    let first = bucket_index6(anchor_unix, interval_secs, start_unix);
    let last = bucket_index6(anchor_unix, interval_secs, end_unix - 1);
    let mut buckets: Vec<StatisticsBucket6> = (first..=last)
        .map(|k| StatisticsBucket6 {
            start_unix: anchor_unix + k * interval_secs,
            end_unix: anchor_unix + (k + 1) * interval_secs,
            count: 0,
            sum: 0.0,
            average: None,
            min: None,
            max: None,
            most_recent: None,
        })
        .collect();
    // Query a window widened to the bucket coverage so
    // samples starting in the first partial bucket count.
    let cover_start = anchor_unix + first * interval_secs;
    let cover_end = anchor_unix + (last + 1) * interval_secs;
    let samples = store.query_samples(kind, cover_start, cover_end - 1)?;
    for sample in samples {
        if sample.start_unix < cover_start || sample.start_unix >= cover_end {
            continue;
        }
        let value = convert_sample4(sample, unit)?;
        let idx = (bucket_index6(anchor_unix, interval_secs, sample.start_unix) - first) as usize;
        let bucket = &mut buckets[idx];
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
    for bucket in buckets.iter_mut() {
        if bucket.count > 0 {
            bucket.average = Some(bucket.sum / bucket.count as f64);
        }
    }
    Ok(StatisticsCollection6 {
        kind,
        unit,
        anchor_unix,
        interval_secs,
        buckets,
    })
}

/// One bucket's change between two collections.
#[derive(Debug, Clone, PartialEq)]
pub struct BucketDelta6 {
    pub start_unix: i64,
    pub count_delta: i64,
    pub sum_delta: f64,
    /// Headline change; None when either side has no
    /// headline (an empty discrete bucket).
    pub headline_delta: Option<f64>,
}

/// Bucket-by-bucket delta of `later` against `earlier`.
/// Both collections must share kind, unit, anchor, and
/// interval, so their buckets align by start time; a
/// bucket present on only one side deltas against empty.
pub fn statistics_delta6(
    earlier: &StatisticsCollection6,
    later: &StatisticsCollection6,
) -> Result<Vec<BucketDelta6>, HealthError> {
    if earlier.kind != later.kind
        || earlier.unit != later.unit
        || earlier.anchor_unix != later.anchor_unix
        || earlier.interval_secs != later.interval_secs
    {
        return Err(HealthError::InvalidSample(
            "statistics collections do not share kind, unit, anchor, and interval".to_string(),
        ));
    }
    let style = earlier.style();
    let mut starts: Vec<i64> = earlier
        .buckets
        .iter()
        .chain(later.buckets.iter())
        .map(|b| b.start_unix)
        .collect();
    starts.sort_unstable();
    starts.dedup();
    fn find<'a>(c: &'a StatisticsCollection6, start: i64) -> Option<&'a StatisticsBucket6> {
        c.buckets.iter().find(|b| b.start_unix == start)
    }
    Ok(starts
        .iter()
        .map(|start| {
            let e = find(earlier, *start);
            let l = find(later, *start);
            let headline_delta = match (
                e.and_then(|b| b.headline(style)),
                l.and_then(|b| b.headline(style)),
            ) {
                (Some(ev), Some(lv)) => Some(lv - ev),
                _ => None,
            };
            BucketDelta6 {
                start_unix: *start,
                count_delta: l.map_or(0, |b| b.count as i64)
                    - e.map_or(0, |b| b.count as i64),
                sum_delta: l.map_or(0.0, |b| b.sum) - e.map_or(0.0, |b| b.sum),
                headline_delta,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HKQuantitySample;

    const HOUR: i64 = 3600;
    const DAY: i64 = 86_400;

    fn store_with_steps(samples: &[(i64, f64)]) -> HKHealthStore {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount, HKQuantityType::HeartRate]);
        for (start, value) in samples {
            store
                .save_sample(
                    HKQuantitySample::new(
                        HKQuantityType::StepCount,
                        *value,
                        "count",
                        *start,
                        *start + 60,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        store
    }

    #[test]
    fn buckets_align_to_anchor_not_range_start() {
        // Anchor at midnight (t=0), hourly buckets, query
        // from 00:30 to 03:30. Buckets start on the hour.
        let store = store_with_steps(&[(600, 100.0), (3700, 200.0), (7300, 300.0)]);
        let c = collect_statistics6(
            &store,
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            HOUR,
            1800,
            3 * HOUR + 1800,
        )
        .unwrap();
        let starts: Vec<i64> = c.buckets.iter().map(|b| b.start_unix).collect();
        assert_eq!(starts, vec![0, HOUR, 2 * HOUR, 3 * HOUR]);
        // The 00:10 sample lands in the first bucket even
        // though the range starts at 00:30: the bucket
        // intersects the range, so its samples count.
        assert_eq!(c.buckets[0].sum, 100.0);
        assert_eq!(c.buckets[1].sum, 200.0);
        assert_eq!(c.buckets[2].sum, 300.0);
        assert_eq!(c.buckets[3].count, 0);
        assert_eq!(c.total_sum6(), 600.0);
    }

    #[test]
    fn negative_times_align_with_floor_division() {
        assert_eq!(bucket_index6(0, HOUR, -1), -1);
        assert_eq!(bucket_index6(0, HOUR, -HOUR), -1);
        assert_eq!(bucket_index6(0, HOUR, -HOUR - 1), -2);
        assert_eq!(bucket_index6(100, HOUR, 100), 0);
        let store = store_with_steps(&[(-600, 50.0)]);
        let c = collect_statistics6(
            &store,
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            HOUR,
            -HOUR,
            HOUR,
        )
        .unwrap();
        assert_eq!(c.buckets[0].start_unix, -HOUR);
        assert_eq!(c.buckets[0].sum, 50.0);
        assert_eq!(c.bucket_at6(-1).unwrap().sum, 50.0);
    }

    #[test]
    fn discrete_buckets_headline_by_average() {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::HeartRate]);
        for (start, bpm) in [(100, 60.0), (200, 90.0), (3700, 120.0)] {
            store
                .save_sample(
                    HKQuantitySample::new(
                        HKQuantityType::HeartRate,
                        bpm,
                        "count/min",
                        start,
                        start + 30,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        let c = collect_statistics6(
            &store,
            HKQuantityType::HeartRate,
            HKUnit::Count,
            0,
            HOUR,
            0,
            3 * HOUR,
        )
        .unwrap();
        assert_eq!(c.buckets[0].average, Some(75.0));
        assert_eq!(c.buckets[0].headline(c.style()), Some(75.0));
        assert_eq!(c.buckets[0].most_recent, Some((90.0, 200)));
        assert_eq!(c.buckets[1].min, Some(120.0));
        // Empty discrete bucket: no headline.
        assert_eq!(c.buckets[2].headline(c.style()), None);
        assert_eq!(c.buckets[2].count, 0);
    }

    #[test]
    fn enumerate_walks_a_subrange() {
        let store = store_with_steps(&[(100, 10.0), (DAY + 100, 20.0), (2 * DAY + 100, 30.0)]);
        let c = collect_statistics6(
            &store,
            HKQuantityType::StepCount,
            HKUnit::Count,
            0,
            DAY,
            0,
            3 * DAY,
        )
        .unwrap();
        let mid = c.enumerate6(DAY, 2 * DAY);
        assert_eq!(mid.len(), 1);
        assert_eq!(mid[0].sum, 20.0);
        assert_eq!(c.enumerate6(0, 3 * DAY).len(), 3);
    }

    #[test]
    fn delta_compares_aligned_buckets() {
        let day1 = store_with_steps(&[(100, 100.0), (3700, 200.0)]);
        let day2 = store_with_steps(&[(100, 150.0), (7300, 50.0)]);
        let collect = |store: &HKHealthStore| {
            collect_statistics6(store, HKQuantityType::StepCount, HKUnit::Count, 0, HOUR, 0, 3 * HOUR)
                .unwrap()
        };
        let deltas = statistics_delta6(&collect(&day1), &collect(&day2)).unwrap();
        assert_eq!(deltas.len(), 3);
        assert_eq!(deltas[0].sum_delta, 50.0);
        assert_eq!(deltas[1].sum_delta, -200.0);
        assert_eq!(deltas[2].sum_delta, 50.0);
        assert_eq!(deltas[2].count_delta, 1);
        assert_eq!(deltas[0].headline_delta, Some(50.0));
    }

    #[test]
    fn delta_refuses_misaligned_collections() {
        let store = store_with_steps(&[(100, 10.0)]);
        let a = collect_statistics6(&store, HKQuantityType::StepCount, HKUnit::Count, 0, HOUR, 0, HOUR).unwrap();
        let b = collect_statistics6(&store, HKQuantityType::StepCount, HKUnit::Count, 60, HOUR, 0, HOUR).unwrap();
        assert!(statistics_delta6(&a, &b).is_err());
    }

    #[test]
    fn collection_validates_interval_and_range() {
        let store = store_with_steps(&[]);
        assert!(collect_statistics6(&store, HKQuantityType::StepCount, HKUnit::Count, 0, 0, 0, HOUR).is_err());
        assert!(collect_statistics6(&store, HKQuantityType::StepCount, HKUnit::Count, 0, HOUR, HOUR, HOUR).is_err());
        // Unauthorized kind fails through the store query.
        let bare = HKHealthStore::new();
        assert!(collect_statistics6(&bare, HKQuantityType::StepCount, HKUnit::Count, 0, HOUR, 0, HOUR).is_err());
    }
}
