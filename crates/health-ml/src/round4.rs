//! Health round 4: statistics over time buckets, with
//! unit conversion.
//!
//! `HKStatisticsCollectionQuery` answers "steps per hour"
//! and "average heart rate per day": the range is cut into
//! equal buckets anchored at the range start, every sample
//! is converted into the requested unit first, and each
//! bucket reports count, sum, average, min, max, and the
//! latest value. Empty buckets are reported too, with a
//! zero count, so a chart has no holes.
//!
//! Two rules carry the semantics. Conversion is checked: a
//! sample whose unit string is unknown, or whose dimension
//! does not match the target unit, fails the whole query
//! with a typed error rather than being silently dropped
//! or summed raw. And each quantity type has an aggregation
//! style: cumulative types (steps, energy, distance) read
//! by sum, discrete types (heart rate, blood pressure)
//! read by average; the bucket carries both, and
//! `headline` picks the one the style calls for. Samples
//! bucket by their start time; a cumulative sample that
//! spans a bucket boundary is counted whole in its start
//! bucket, not split.
//!
//! Workout energy cross-checks a workout's recorded total
//! against the active-energy samples inside its window.

use crate::types::HKUnit;
use crate::{HKHealthStore, HKQuantitySample, HKQuantityType, HKWorkout, HealthError};

/// How a quantity type aggregates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregationStyle4 {
    /// The bucket's headline is the sum (steps, energy,
    /// distance, dietary totals).
    Cumulative,
    /// The bucket's headline is the average (heart rate,
    /// blood pressure).
    Discrete,
}

/// The aggregation style HealthKit assigns each type.
pub fn aggregation_style4(kind: HKQuantityType) -> AggregationStyle4 {
    match kind {
        HKQuantityType::StepCount
        | HKQuantityType::ActiveEnergyBurned
        | HKQuantityType::DistanceWalkingRunning
        | HKQuantityType::DietaryEnergyConsumed
        | HKQuantityType::DietaryCarbohydrates => AggregationStyle4::Cumulative,
        HKQuantityType::HeartRate
        | HKQuantityType::BloodPressureSystolic
        | HKQuantityType::BloodPressureDiastolic => AggregationStyle4::Discrete,
    }
}

/// Convert one sample's value into `target`. Heart-rate
/// samples carry the unit string `count/min`; converting
/// one to `Count` yields its beats-per-minute figure.
pub fn convert_sample4(sample: &HKQuantitySample, target: HKUnit) -> Result<f64, HealthError> {
    if sample.unit == "count/min" {
        if target == HKUnit::Count {
            return Ok(sample.value);
        }
        return Err(HealthError::InvalidSample(format!(
            "cannot convert count/min to {}",
            target.unit_string()
        )));
    }
    let unit = HKUnit::from_string(&sample.unit).ok_or_else(|| {
        HealthError::InvalidSample(format!("unknown unit {}", sample.unit))
    })?;
    unit.convert_to(sample.value, target).ok_or_else(|| {
        HealthError::InvalidSample(format!(
            "cannot convert {} to {}",
            sample.unit,
            target.unit_string()
        ))
    })
}

/// Statistics for one time bucket, in the target unit.
#[derive(Debug, Clone, PartialEq)]
pub struct StatisticsBucket4 {
    pub start_unix: i64,
    pub end_unix: i64,
    pub count: usize,
    pub sum: f64,
    pub average: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The value of the sample with the latest start (ties
    /// broken by latest end).
    pub latest: Option<f64>,
}

impl StatisticsBucket4 {
    /// The figure the type's aggregation style reads: sum
    /// for cumulative, average for discrete. `None` for an
    /// empty discrete bucket.
    pub fn headline(&self, style: AggregationStyle4) -> Option<f64> {
        match style {
            AggregationStyle4::Cumulative => Some(self.sum),
            AggregationStyle4::Discrete => self.average,
        }
    }
}

/// Cut `[start_unix, end_unix]` into buckets of
/// `bucket_secs` anchored at `start_unix` and aggregate
/// the samples of `kind` into each, converted to `target`.
/// The last bucket ends at `end_unix` even when shorter.
/// Samples bucket by start time; a sample that starts
/// before the range but overlaps it lands in the first
/// bucket.
pub fn statistics_buckets4(
    store: &HKHealthStore,
    kind: HKQuantityType,
    start_unix: i64,
    end_unix: i64,
    bucket_secs: i64,
    target: HKUnit,
) -> Result<Vec<StatisticsBucket4>, HealthError> {
    if bucket_secs <= 0 {
        return Err(HealthError::InvalidSample(
            "bucket length must be positive".to_string(),
        ));
    }
    if end_unix < start_unix {
        return Err(HealthError::InvalidSample(
            "range end precedes range start".to_string(),
        ));
    }
    let samples = store.query_samples(kind, start_unix, end_unix)?;
    let bucket_count = ((end_unix - start_unix) / bucket_secs + 1).max(1) as usize;
    let mut buckets: Vec<StatisticsBucket4> = (0..bucket_count)
        .map(|i| {
            let bucket_start = start_unix + i as i64 * bucket_secs;
            StatisticsBucket4 {
                start_unix: bucket_start,
                end_unix: (bucket_start + bucket_secs).min(end_unix + 1) - 1,
                count: 0,
                sum: 0.0,
                average: None,
                min: None,
                max: None,
                latest: None,
            }
        })
        .collect();
    // Latest tracking needs the winning sample's times.
    let mut latest_keys: Vec<Option<(i64, i64)>> = vec![None; bucket_count];
    for sample in samples {
        let value = convert_sample4(sample, target)?;
        let offset = (sample.start_unix - start_unix).max(0);
        let index = ((offset / bucket_secs) as usize).min(bucket_count - 1);
        let bucket = &mut buckets[index];
        bucket.count += 1;
        bucket.sum += value;
        bucket.min = Some(bucket.min.map_or(value, |m: f64| m.min(value)));
        bucket.max = Some(bucket.max.map_or(value, |m: f64| m.max(value)));
        let key = (sample.start_unix, sample.end_unix);
        if latest_keys[index].map_or(true, |current| key >= current) {
            latest_keys[index] = Some(key);
            bucket.latest = Some(value);
        }
    }
    for bucket in &mut buckets {
        if bucket.count > 0 {
            bucket.average = Some(bucket.sum / bucket.count as f64);
        }
    }
    Ok(buckets)
}

/// The cumulative total of `kind` over a range, in
/// `target`: the sum of every bucket's sum.
pub fn cumulative_total4(
    store: &HKHealthStore,
    kind: HKQuantityType,
    start_unix: i64,
    end_unix: i64,
    target: HKUnit,
) -> Result<f64, HealthError> {
    let buckets = statistics_buckets4(store, kind, start_unix, end_unix, 86_400, target)?;
    Ok(buckets.iter().map(|b| b.sum).sum())
}

/// A workout's recorded energy against the samples.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkoutEnergy4 {
    /// Active-energy samples inside the workout window,
    /// summed in kilocalories.
    pub sampled_kcal: f64,
    /// The workout's own recorded total.
    pub recorded_kcal: f64,
    /// sampled − recorded.
    pub discrepancy_kcal: f64,
    pub samples_used: usize,
}

/// Sum the active-energy samples overlapping the workout's
/// window and compare with its recorded total.
pub fn workout_energy4(
    store: &HKHealthStore,
    workout: &HKWorkout,
) -> Result<WorkoutEnergy4, HealthError> {
    let start = workout.start_unix;
    let end = start + workout.duration_secs.round() as i64;
    let samples = store.query_samples(HKQuantityType::ActiveEnergyBurned, start, end)?;
    let mut sampled_kcal = 0.0;
    for sample in &samples {
        sampled_kcal += convert_sample4(sample, HKUnit::Kilocalorie)?;
    }
    Ok(WorkoutEnergy4 {
        sampled_kcal,
        recorded_kcal: workout.total_energy_kcal,
        discrepancy_kcal: sampled_kcal - workout.total_energy_kcal,
        samples_used: samples.len(),
    })
}

/// Heart-rate samples per zone. `thresholds` are ascending
/// bpm boundaries; zone 0 is below the first, the last
/// zone is at or above the last threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct HeartRateZones4 {
    pub thresholds: Vec<f64>,
    /// Sample counts per zone, `thresholds.len() + 1` long.
    pub counts: Vec<usize>,
    pub total_samples: usize,
    pub average_bpm: Option<f64>,
}

pub fn heart_rate_zones4(
    store: &HKHealthStore,
    start_unix: i64,
    end_unix: i64,
    thresholds: &[f64],
) -> Result<HeartRateZones4, HealthError> {
    let samples = store.query_samples(HKQuantityType::HeartRate, start_unix, end_unix)?;
    let mut counts = vec![0usize; thresholds.len() + 1];
    let mut sum = 0.0;
    for sample in &samples {
        let bpm = convert_sample4(sample, HKUnit::Count)?;
        sum += bpm;
        let zone = thresholds.iter().filter(|t| bpm >= **t).count();
        counts[zone] += 1;
    }
    Ok(HeartRateZones4 {
        thresholds: thresholds.to_vec(),
        counts,
        total_samples: samples.len(),
        average_bpm: if samples.is_empty() {
            None
        } else {
            Some(sum / samples.len() as f64)
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with(types: &[HKQuantityType]) -> HKHealthStore {
        let mut store = HKHealthStore::new();
        store.request_authorization(types);
        store
    }

    fn save(
        store: &mut HKHealthStore,
        kind: HKQuantityType,
        value: f64,
        unit: &str,
        start: i64,
        end: i64,
    ) {
        store
            .save_sample(HKQuantitySample::new(kind, value, unit, start, end).unwrap())
            .unwrap();
    }

    #[test]
    fn hourly_step_buckets_sum_and_leave_gaps() {
        let mut store = store_with(&[HKQuantityType::StepCount]);
        // Hour 0: 100 + 50 steps. Hour 1: empty. Hour 2: 25.
        save(&mut store, HKQuantityType::StepCount, 100.0, "count", 100, 200);
        save(&mut store, HKQuantityType::StepCount, 50.0, "count", 300, 400);
        save(&mut store, HKQuantityType::StepCount, 25.0, "count", 7_300, 7_400);
        let buckets =
            statistics_buckets4(&store, HKQuantityType::StepCount, 0, 10_799, 3_600, HKUnit::Count)
                .unwrap();
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0].count, 2);
        assert_eq!(buckets[0].sum, 150.0);
        assert_eq!(buckets[0].average, Some(75.0));
        assert_eq!(buckets[0].min, Some(50.0));
        assert_eq!(buckets[0].max, Some(100.0));
        assert_eq!(buckets[0].latest, Some(50.0));
        assert_eq!(buckets[0].headline(AggregationStyle4::Cumulative), Some(150.0));
        assert_eq!(buckets[1].count, 0);
        assert_eq!(buckets[1].sum, 0.0);
        assert_eq!(buckets[1].average, None);
        assert_eq!(buckets[1].headline(AggregationStyle4::Cumulative), Some(0.0));
        assert_eq!(buckets[2].sum, 25.0);
        assert_eq!(buckets[2].start_unix, 7_200);
        assert_eq!(
            cumulative_total4(&store, HKQuantityType::StepCount, 0, 10_799, HKUnit::Count)
                .unwrap(),
            175.0
        );
    }

    #[test]
    fn distance_converts_to_kilometers() {
        let mut store = store_with(&[HKQuantityType::DistanceWalkingRunning]);
        save(
            &mut store,
            HKQuantityType::DistanceWalkingRunning,
            1_500.0,
            "m",
            0,
            600,
        );
        save(
            &mut store,
            HKQuantityType::DistanceWalkingRunning,
            1.0,
            "mi",
            700,
            1_200,
        );
        let buckets = statistics_buckets4(
            &store,
            HKQuantityType::DistanceWalkingRunning,
            0,
            3_599,
            3_600,
            HKUnit::Kilometer,
        )
        .unwrap();
        assert_eq!(buckets.len(), 1);
        let expected = 1.5 + 1.609344;
        assert!((buckets[0].sum - expected).abs() < 1e-9);
        assert_eq!(
            aggregation_style4(HKQuantityType::DistanceWalkingRunning),
            AggregationStyle4::Cumulative
        );
    }

    #[test]
    fn heart_rate_buckets_average_and_zones() {
        let mut store = store_with(&[HKQuantityType::HeartRate]);
        for (bpm, at) in [(60.0, 100), (80.0, 200), (140.0, 300), (160.0, 400)] {
            save(&mut store, HKQuantityType::HeartRate, bpm, "count/min", at, at + 10);
        }
        let buckets = statistics_buckets4(
            &store,
            HKQuantityType::HeartRate,
            0,
            3_599,
            3_600,
            HKUnit::Count,
        )
        .unwrap();
        assert_eq!(buckets[0].average, Some(110.0));
        assert_eq!(buckets[0].min, Some(60.0));
        assert_eq!(buckets[0].max, Some(160.0));
        assert_eq!(buckets[0].latest, Some(160.0));
        assert_eq!(
            buckets[0].headline(AggregationStyle4::Discrete),
            Some(110.0)
        );
        let zones = heart_rate_zones4(&store, 0, 3_599, &[100.0, 150.0]).unwrap();
        assert_eq!(zones.counts, vec![2, 1, 1]);
        assert_eq!(zones.total_samples, 4);
        assert_eq!(zones.average_bpm, Some(110.0));
    }

    #[test]
    fn conversion_failures_are_typed_errors() {
        let mut store = store_with(&[HKQuantityType::StepCount]);
        save(&mut store, HKQuantityType::StepCount, 10.0, "count", 0, 10);
        // Count cannot become meters.
        assert!(statistics_buckets4(
            &store,
            HKQuantityType::StepCount,
            0,
            100,
            50,
            HKUnit::Meter
        )
        .is_err());
        // A non-positive bucket length is refused.
        assert!(statistics_buckets4(
            &store,
            HKQuantityType::StepCount,
            0,
            100,
            0,
            HKUnit::Count
        )
        .is_err());
        let sample =
            HKQuantitySample::new(HKQuantityType::StepCount, 1.0, "furlongs", 0, 1).unwrap();
        assert!(convert_sample4(&sample, HKUnit::Count).is_err());
    }

    #[test]
    fn workout_energy_cross_checks_samples() {
        let mut store = store_with(&[HKQuantityType::ActiveEnergyBurned]);
        // Two samples inside the window, one outside.
        save(&mut store, HKQuantityType::ActiveEnergyBurned, 120.0, "kcal", 1_100, 1_200);
        save(&mut store, HKQuantityType::ActiveEnergyBurned, 418_400.0, "J", 1_300, 1_400);
        save(&mut store, HKQuantityType::ActiveEnergyBurned, 50.0, "kcal", 9_000, 9_100);
        let workout = HKWorkout {
            activity_type: "running".to_string(),
            duration_secs: 600.0,
            total_energy_kcal: 215.0,
            start_unix: 1_000,
        };
        let energy = workout_energy4(&store, &workout).unwrap();
        assert_eq!(energy.samples_used, 2);
        assert!((energy.sampled_kcal - 220.0).abs() < 1e-9);
        assert!((energy.discrepancy_kcal - 5.0).abs() < 1e-9);
    }
}
