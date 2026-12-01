//! HealthKit round 5: store audit and export, workout routes
//! and summaries, series statistics and gaps, daily statistics,
//! category samples and correlations, and an authorization
//! manager.
//!
//! Everything here reads the store that already exists:
//! audits count what `query_samples` returns, routes measure
//! the points a session recorded, and daily statistics bucket
//! the same values `HKStatistics` already aggregates. A
//! category sample is only valid when its value name is one
//! `HKCategoryType::value_names` lists for that type.

use crate::types::{HKAuthorizationStatus, HKCategoryType, HKCorrelationType};
use crate::{
    HKHealthStore, HKQuantitySample, HKQuantitySeries, HKQuantityType, HKStatistics, HKWorkout,
    HealthError,
};
use std::collections::HashMap;

// ------------------------------------------------------------ store

/// One kind's samples in a store: how many, and their total.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SampleSummary {
    pub kind: Option<HKQuantityType>,
    pub count: usize,
    pub total: f64,
}

/// Audit a store over a time range: per-kind summaries, and an
/// export of one kind's samples as `start,end,value,unit` lines.
pub struct StoreAudit;

impl StoreAudit {
    pub fn summarize(
        store: &HKHealthStore,
        kind: HKQuantityType,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<SampleSummary, HealthError> {
        let samples = store.query_samples(kind, start_unix, end_unix)?;
        Ok(SampleSummary {
            kind: Some(kind),
            count: samples.len(),
            total: samples.iter().map(|s| s.value).sum(),
        })
    }

    pub fn summarize_all(
        store: &HKHealthStore,
        start_unix: i64,
        end_unix: i64,
    ) -> Vec<SampleSummary> {
        const KINDS: [HKQuantityType; 8] = [
            HKQuantityType::StepCount,
            HKQuantityType::HeartRate,
            HKQuantityType::ActiveEnergyBurned,
            HKQuantityType::DistanceWalkingRunning,
            HKQuantityType::BloodPressureSystolic,
            HKQuantityType::BloodPressureDiastolic,
            HKQuantityType::DietaryEnergyConsumed,
            HKQuantityType::DietaryCarbohydrates,
        ];
        KINDS
            .iter()
            .filter_map(|k| Self::summarize(store, *k, start_unix, end_unix).ok())
            .collect()
    }

    pub fn export_samples(
        store: &HKHealthStore,
        kind: HKQuantityType,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<String, HealthError> {
        let samples = store.query_samples(kind, start_unix, end_unix)?;
        let mut out = String::new();
        for s in samples {
            out.push_str(&format!(
                "{},{},{},{}\n",
                s.start_unix, s.end_unix, s.value, s.unit
            ));
        }
        Ok(out)
    }
}

// ------------------------------------------------------------ workouts

/// A workout route: latitude/longitude points with the total
/// distance between them, in metres, by haversine.
#[derive(Debug, Clone, Default)]
pub struct WorkoutRoute {
    pub points: Vec<(f64, f64)>,
}

impl WorkoutRoute {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_point(&mut self, latitude: f64, longitude: f64) {
        self.points.push((latitude, longitude));
    }

    pub fn point_count(&self) -> usize {
        self.points.len()
    }

    pub fn total_distance_metres(&self) -> f64 {
        self.points
            .windows(2)
            .map(|w| haversine_metres(w[0], w[1]))
            .sum()
    }
}

fn haversine_metres(a: (f64, f64), b: (f64, f64)) -> f64 {
    const EARTH_RADIUS_METRES: f64 = 6_371_000.0;
    let (lat1, lon1) = (a.0.to_radians(), a.1.to_radians());
    let (lat2, lon2) = (b.0.to_radians(), b.1.to_radians());
    let dlat = lat2 - lat1;
    let dlon = lon2 - lon1;
    let h = (dlat / 2.0).sin().powi(2)
        + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_METRES * h.sqrt().asin()
}

/// Totals across the workouts a store holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkoutSummary {
    pub workout_count: usize,
    pub total_duration_secs: f64,
    pub total_energy_kcal: f64,
    pub by_activity: HashMap<String, usize>,
}

impl WorkoutSummary {
    pub fn from_workouts(workouts: &[HKWorkout]) -> Self {
        let mut summary = Self {
            workout_count: workouts.len(),
            total_duration_secs: workouts.iter().map(|w| w.duration_secs).sum(),
            total_energy_kcal: workouts.iter().map(|w| w.total_energy_kcal).sum(),
            by_activity: HashMap::new(),
        };
        for w in workouts {
            *summary.by_activity.entry(w.activity_type.clone()).or_insert(0) += 1;
        }
        summary
    }

    pub fn count_for_activity(&self, activity_type: &str) -> usize {
        self.by_activity.get(activity_type).copied().unwrap_or(0)
    }
}

// ------------------------------------------------------------ series

/// Statistics over a series in a range, plus the latest value.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesStatistics {
    pub statistics: HKStatistics,
    pub latest: Option<(i64, f64)>,
}

impl SeriesStatistics {
    pub fn over(
        series: &HKQuantitySeries,
        start_unix: i64,
        end_unix: i64,
    ) -> SeriesStatistics {
        let values = series.values_in(start_unix, end_unix);
        let numbers: Vec<f64> = values.iter().map(|(_, v)| *v).collect();
        SeriesStatistics {
            statistics: HKStatistics::from_values(&numbers),
            latest: values.last().copied(),
        }
    }
}

/// Gaps in a series: consecutive samples further apart than the
/// threshold, as (previous time, next time, gap seconds).
pub fn series_gaps(
    series: &HKQuantitySeries,
    threshold_secs: i64,
) -> Vec<(i64, i64, i64)> {
    series
        .samples
        .windows(2)
        .filter_map(|w| {
            let gap = w[1].0 - w[0].0;
            if gap > threshold_secs {
                Some((w[0].0, w[1].0, gap))
            } else {
                None
            }
        })
        .collect()
}

// ------------------------------------------------------------ statistics

/// One day's statistics: the day as days since 1970, and the
/// aggregate over that day's samples.
#[derive(Debug, Clone, PartialEq)]
pub struct DailyStatistics {
    pub day: i64,
    pub statistics: HKStatistics,
}

/// Bucket samples into days and aggregate each day. Days with
/// no samples are skipped.
pub fn daily_statistics(samples: &[HKQuantitySample]) -> Vec<DailyStatistics> {
    let mut by_day: HashMap<i64, Vec<f64>> = HashMap::new();
    for s in samples {
        by_day.entry(s.start_unix / 86_400).or_default().push(s.value);
    }
    let mut days: Vec<DailyStatistics> = by_day
        .into_iter()
        .map(|(day, values)| DailyStatistics {
            day,
            statistics: HKStatistics::from_values(&values),
        })
        .collect();
    days.sort_by_key(|d| d.day);
    days
}

// ------------------------------------------------------------ types

/// One category sample: a category type, one of its named
/// values, and a time range. The value must be in the type's
/// `value_names` list, or the sample is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HKCategorySample {
    pub kind: HKCategoryType,
    pub value: String,
    pub start_unix: i64,
    pub end_unix: i64,
}

impl HKCategorySample {
    pub fn new(
        kind: HKCategoryType,
        value: &str,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<Self, HealthError> {
        if !kind.value_names().contains(&value) {
            return Err(HealthError::InvalidSample(format!(
                "{value} is not a {} value",
                kind.identifier()
            )));
        }
        if end_unix < start_unix {
            return Err(HealthError::InvalidSample(
                "end must not precede start".to_string(),
            ));
        }
        Ok(Self {
            kind,
            value: value.to_string(),
            start_unix,
            end_unix,
        })
    }
}

/// A correlation: one correlation type plus the quantity
/// samples that make it up.
#[derive(Debug, Clone, PartialEq)]
pub struct HKCorrelation {
    pub kind: HKCorrelationType,
    pub components: Vec<HKQuantitySample>,
}

impl HKCorrelation {
    pub fn new(kind: HKCorrelationType) -> Self {
        Self {
            kind,
            components: Vec::new(),
        }
    }

    pub fn add_component(&mut self, sample: HKQuantitySample) {
        self.components.push(sample);
    }

    /// The component kinds this correlation expects.
    pub fn expected_kinds(&self) -> &'static [HKQuantityType] {
        self.kind.component_types()
    }

    /// Whether every expected kind has at least one component.
    pub fn is_complete(&self) -> bool {
        self.expected_kinds()
            .iter()
            .all(|k| self.components.iter().any(|c| c.kind == *k))
    }

    pub fn total_for(&self, kind: HKQuantityType) -> f64 {
        self.components
            .iter()
            .filter(|c| c.kind == kind)
            .map(|c| c.value)
            .sum()
    }
}

// ------------------------------------------------------------ authorization

/// Authorization requests tracked per type: what was asked,
/// what was granted, and what was denied.
#[derive(Debug, Default)]
pub struct AuthorizationManager {
    statuses: HashMap<String, HKAuthorizationStatus>,
}

impl AuthorizationManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request(&mut self, object_type: &str, granted: bool) -> HKAuthorizationStatus {
        let status = if granted {
            HKAuthorizationStatus::SharingAuthorized
        } else {
            HKAuthorizationStatus::SharingDenied
        };
        self.statuses.insert(object_type.to_string(), status);
        status
    }

    pub fn status_for(&self, object_type: &str) -> HKAuthorizationStatus {
        self.statuses
            .get(object_type)
            .copied()
            .unwrap_or(HKAuthorizationStatus::NotDetermined)
    }

    pub fn authorized_types(&self) -> Vec<&str> {
        self.statuses
            .iter()
            .filter(|(_, s)| **s == HKAuthorizationStatus::SharingAuthorized)
            .map(|(k, _)| k.as_str())
            .collect()
    }

    pub fn denied_types(&self) -> Vec<&str> {
        self.statuses
            .iter()
            .filter(|(_, s)| **s == HKAuthorizationStatus::SharingDenied)
            .map(|(k, _)| k.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::HKCategoryType;

    fn authorized_store() -> HKHealthStore {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[
            HKQuantityType::StepCount,
            HKQuantityType::HeartRate,
            HKQuantityType::ActiveEnergyBurned,
        ]);
        store
    }

    fn sample(kind: HKQuantityType, value: f64, start: i64) -> HKQuantitySample {
        HKQuantitySample::new(kind, value, "count", start, start + 60).unwrap()
    }

    #[test]
    fn store_audit_summarizes_and_exports() {
        let mut store = authorized_store();
        store.save_sample(sample(HKQuantityType::StepCount, 100.0, 1_700_000_000)).unwrap();
        store.save_sample(sample(HKQuantityType::StepCount, 200.0, 1_700_000_100)).unwrap();
        store.save_sample(sample(HKQuantityType::HeartRate, 72.0, 1_700_000_000)).unwrap();
        let summary = StoreAudit::summarize(
            &store,
            HKQuantityType::StepCount,
            1_700_000_000,
            1_700_001_000,
        )
        .unwrap();
        assert_eq!(summary.count, 2);
        assert_eq!(summary.total, 300.0);
        let all = StoreAudit::summarize_all(&store, 1_700_000_000, 1_700_001_000);
        // Every authorized kind gets a summary, even with no
        // samples in range.
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().map(|s| s.count).sum::<usize>(), 3);
        assert!(all
            .iter()
            .any(|s| s.kind == Some(HKQuantityType::ActiveEnergyBurned) && s.count == 0));
        let exported = StoreAudit::export_samples(
            &store,
            HKQuantityType::StepCount,
            1_700_000_000,
            1_700_001_000,
        )
        .unwrap();
        assert_eq!(exported.lines().count(), 2);
        assert!(exported.contains("1700000000,1700000060,100,count"));
    }

    #[test]
    fn workout_route_measures_distance_and_summary_totals() {
        let mut route = WorkoutRoute::new();
        route.add_point(37.3349, -122.0090);
        route.add_point(37.3349, -122.0080);
        route.add_point(37.3359, -122.0080);
        assert_eq!(route.point_count(), 3);
        // One ~88 m longitude leg plus one ~111 m latitude leg
        // along the Apple Park block.
        let distance = route.total_distance_metres();
        assert!(distance > 195.0 && distance < 205.0, "distance {distance}");
        let empty = WorkoutRoute::new();
        assert_eq!(empty.total_distance_metres(), 0.0);

        let workouts = vec![
            HKWorkout {
                activity_type: "Running".to_string(),
                duration_secs: 1800.0,
                total_energy_kcal: 300.0,
                start_unix: 1_700_000_000,
            },
            HKWorkout {
                activity_type: "Running".to_string(),
                duration_secs: 900.0,
                total_energy_kcal: 150.0,
                start_unix: 1_700_100_000,
            },
            HKWorkout {
                activity_type: "Cycling".to_string(),
                duration_secs: 3600.0,
                total_energy_kcal: 500.0,
                start_unix: 1_700_200_000,
            },
        ];
        let summary = WorkoutSummary::from_workouts(&workouts);
        assert_eq!(summary.workout_count, 3);
        assert_eq!(summary.total_duration_secs, 6300.0);
        assert_eq!(summary.total_energy_kcal, 950.0);
        assert_eq!(summary.count_for_activity("Running"), 2);
        assert_eq!(summary.count_for_activity("Swimming"), 0);
    }

    #[test]
    fn series_statistics_latest_and_gaps() {
        let mut series = HKQuantitySeries::new(HKQuantityType::HeartRate);
        series.add_sample(1_700_000_000, 70.0).unwrap();
        series.add_sample(1_700_000_060, 72.0).unwrap();
        series.add_sample(1_700_001_000, 80.0).unwrap();
        let stats = SeriesStatistics::over(&series, 1_700_000_000, 1_700_002_000);
        assert_eq!(stats.statistics.count, 3);
        assert_eq!(stats.statistics.min, 70.0);
        assert_eq!(stats.statistics.max, 80.0);
        assert_eq!(stats.latest, Some((1_700_001_000, 80.0)));
        let gaps = series_gaps(&series, 500);
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0], (1_700_000_060, 1_700_001_000, 940));
        assert!(series_gaps(&series, 1000).is_empty());
    }

    #[test]
    fn daily_statistics_buckets_by_day() {
        let samples = vec![
            sample(HKQuantityType::StepCount, 100.0, 1_700_000_000),
            sample(HKQuantityType::StepCount, 200.0, 1_700_000_100),
            sample(HKQuantityType::StepCount, 500.0, 1_700_100_000),
        ];
        let days = daily_statistics(&samples);
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].statistics.count, 2);
        assert_eq!(days[0].statistics.sum, 300.0);
        assert_eq!(days[1].statistics.sum, 500.0);
        assert!(days[0].day < days[1].day);
        assert!(daily_statistics(&[]).is_empty());
    }

    #[test]
    fn category_sample_validates_value_names() {
        let asleep = HKCategorySample::new(
            HKCategoryType::SleepAnalysis,
            "asleep",
            1_700_000_000,
            1_700_001_000,
        )
        .unwrap();
        assert_eq!(asleep.value, "asleep");
        assert!(HKCategorySample::new(
            HKCategoryType::SleepAnalysis,
            "running",
            1_700_000_000,
            1_700_001_000,
        )
        .is_err());
        assert!(HKCategorySample::new(
            HKCategoryType::SleepAnalysis,
            "asleep",
            1_700_001_000,
            1_700_000_000,
        )
        .is_err());
    }

    #[test]
    fn correlation_completeness_and_totals() {
        let mut correlation = HKCorrelation::new(HKCorrelationType::BloodPressure);
        assert!(!correlation.is_complete());
        correlation.add_component(sample(
            HKQuantityType::BloodPressureSystolic,
            120.0,
            1_700_000_000,
        ));
        assert!(!correlation.is_complete());
        correlation.add_component(sample(
            HKQuantityType::BloodPressureDiastolic,
            80.0,
            1_700_000_000,
        ));
        assert!(correlation.is_complete());
        assert_eq!(
            correlation.total_for(HKQuantityType::BloodPressureSystolic),
            120.0
        );
        assert_eq!(
            correlation.total_for(HKQuantityType::BloodPressureDiastolic),
            80.0
        );
    }

    #[test]
    fn authorization_manager_tracks_grants_and_denials() {
        let mut manager = AuthorizationManager::new();
        assert_eq!(
            manager.status_for("HKQuantityTypeIdentifierStepCount"),
            HKAuthorizationStatus::NotDetermined
        );
        manager.request("HKQuantityTypeIdentifierStepCount", true);
        manager.request("HKQuantityTypeIdentifierHeartRate", false);
        assert_eq!(
            manager.status_for("HKQuantityTypeIdentifierStepCount"),
            HKAuthorizationStatus::SharingAuthorized
        );
        assert_eq!(
            manager.status_for("HKQuantityTypeIdentifierHeartRate"),
            HKAuthorizationStatus::SharingDenied
        );
        assert_eq!(
            manager.authorized_types(),
            vec!["HKQuantityTypeIdentifierStepCount"]
        );
        assert_eq!(
            manager.denied_types(),
            vec!["HKQuantityTypeIdentifierHeartRate"]
        );
    }
}
