//! HealthKit workout builders and queries.
//!
//! Milestone 44. `HKWorkoutBuilder` collects quantity samples
//! and pause/resume events between `begin_collection` and
//! `end_collection`, then `finish_workout` builds the workout:
//! duration is the collection span minus paused time, energy is
//! the sum of the ActiveEnergyBurned samples. `HKLiveWorkoutBuilder`
//! is the same collection with a live event log and statistics
//! over the samples so far. The three query types read from an
//! `HKHealthStore`: `HKSampleQuery` filters by kind, time, and
//! value; `HKAnchoredObjectQuery` returns only the samples added
//! since its anchor; `HKObserverQuery` is the same anchored read
//! with a delivery count. The store never deletes samples, so an
//! anchored query's deleted list is always empty.

use crate::{HKQuantitySample, HKQuantityType, HKStatistics, HKWorkout, HealthError, HKHealthStore, WorkoutEvent, WorkoutEventKind};

#[derive(Debug)]
pub enum BuilderError {
    NotBegun,
    AlreadyFinished,
    EndBeforeStart,
}

impl std::fmt::Display for BuilderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotBegun => write!(f, "collection has not begun"),
            Self::AlreadyFinished => write!(f, "collection is already finished"),
            Self::EndBeforeStart => write!(f, "end precedes the collection start"),
        }
    }
}

impl std::error::Error for BuilderError {}

impl From<BuilderError> for HealthError {
    fn from(e: BuilderError) -> Self {
        HealthError::InvalidSample(e.to_string())
    }
}

/// One event in a live workout builder's log.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveWorkoutEvent {
    SampleAdded(HKQuantitySample),
    Paused(i64),
    Resumed(i64),
    Ended(i64),
}

fn paused_seconds(events: &[WorkoutEvent], start_unix: i64, end_unix: i64) -> i64 {
    let mut paused = 0i64;
    let mut pause_start: Option<i64> = None;
    for event in events {
        match event.kind {
            WorkoutEventKind::Pause => {
                if pause_start.is_none() {
                    pause_start = Some(event.at_unix);
                }
            }
            WorkoutEventKind::Resume => {
                if let Some(begin) = pause_start.take() {
                    paused += (event.at_unix - begin).max(0);
                }
            }
        }
    }
    if let Some(begin) = pause_start {
        paused += (end_unix - begin).max(0);
    }
    let _ = start_unix;
    paused
}

/// A workout builder: collect samples and events, then finish.
#[derive(Debug, Default)]
pub struct HKWorkoutBuilder {
    start_unix: Option<i64>,
    end_unix: Option<i64>,
    samples: Vec<HKQuantitySample>,
    events: Vec<WorkoutEvent>,
    finished: bool,
}

impl HKWorkoutBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_collection(&mut self, start_unix: i64) -> Result<(), BuilderError> {
        if self.start_unix.is_some() {
            return Err(BuilderError::AlreadyFinished);
        }
        self.start_unix = Some(start_unix);
        Ok(())
    }

    pub fn add_sample(&mut self, sample: HKQuantitySample) -> Result<(), BuilderError> {
        if self.start_unix.is_none() {
            return Err(BuilderError::NotBegun);
        }
        if self.finished || self.end_unix.is_some() {
            return Err(BuilderError::AlreadyFinished);
        }
        self.samples.push(sample);
        Ok(())
    }

    pub fn add_workout_event(
        &mut self,
        kind: WorkoutEventKind,
        at_unix: i64,
    ) -> Result<(), BuilderError> {
        if self.start_unix.is_none() {
            return Err(BuilderError::NotBegun);
        }
        if self.finished || self.end_unix.is_some() {
            return Err(BuilderError::AlreadyFinished);
        }
        self.events.push(WorkoutEvent { kind, at_unix });
        Ok(())
    }

    pub fn end_collection(&mut self, end_unix: i64) -> Result<(), BuilderError> {
        let start = self.start_unix.ok_or(BuilderError::NotBegun)?;
        if self.finished {
            return Err(BuilderError::AlreadyFinished);
        }
        if end_unix < start {
            return Err(BuilderError::EndBeforeStart);
        }
        self.end_unix = Some(end_unix);
        Ok(())
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn events(&self) -> &[WorkoutEvent] {
        &self.events
    }

    /// Build the workout. Duration is the collection span minus
    /// paused time; energy is the sum of the
    /// ActiveEnergyBurned samples.
    pub fn finish_workout(&mut self, activity_type: &str) -> Result<HKWorkout, BuilderError> {
        let start = self.start_unix.ok_or(BuilderError::NotBegun)?;
        let end = self.end_unix.ok_or(BuilderError::NotBegun)?;
        if self.finished {
            return Err(BuilderError::AlreadyFinished);
        }
        self.finished = true;
        let paused = paused_seconds(&self.events, start, end);
        let duration = (end - start - paused).max(0) as f64;
        let energy: f64 = self
            .samples
            .iter()
            .filter(|s| s.kind == HKQuantityType::ActiveEnergyBurned)
            .map(|s| s.value)
            .sum();
        Ok(HKWorkout {
            activity_type: activity_type.to_string(),
            duration_secs: duration,
            total_energy_kcal: energy,
            start_unix: start,
        })
    }
}

/// A live workout builder: the same collection, with a live
/// event log and statistics over the samples collected so far.
#[derive(Debug, Default)]
pub struct HKLiveWorkoutBuilder {
    inner: HKWorkoutBuilder,
    log: Vec<LiveWorkoutEvent>,
}

impl HKLiveWorkoutBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_collection(&mut self, start_unix: i64) -> Result<(), BuilderError> {
        self.inner.begin_collection(start_unix)
    }

    pub fn add_sample(&mut self, sample: HKQuantitySample) -> Result<(), BuilderError> {
        self.inner.add_sample(sample.clone())?;
        self.log.push(LiveWorkoutEvent::SampleAdded(sample));
        Ok(())
    }

    pub fn add_workout_event(
        &mut self,
        kind: WorkoutEventKind,
        at_unix: i64,
    ) -> Result<(), BuilderError> {
        self.inner.add_workout_event(kind, at_unix)?;
        self.log.push(match kind {
            WorkoutEventKind::Pause => LiveWorkoutEvent::Paused(at_unix),
            WorkoutEventKind::Resume => LiveWorkoutEvent::Resumed(at_unix),
        });
        Ok(())
    }

    pub fn end_collection(&mut self, end_unix: i64) -> Result<(), BuilderError> {
        self.inner.end_collection(end_unix)?;
        self.log.push(LiveWorkoutEvent::Ended(end_unix));
        Ok(())
    }

    pub fn events(&self) -> &[LiveWorkoutEvent] {
        &self.log
    }

    pub fn sample_count(&self) -> usize {
        self.inner.sample_count()
    }

    /// Elapsed time at `at_unix`: the span from the collection
    /// start, minus paused time so far.
    pub fn elapsed_time(&self, at_unix: i64) -> Option<f64> {
        let start = self.inner.start_unix?;
        let end = self.inner.end_unix.unwrap_or(at_unix);
        let paused = paused_seconds(&self.inner.events, start, end.min(at_unix));
        Some((at_unix.min(end) - start - paused).max(0) as f64)
    }

    pub fn statistics(&self, kind: HKQuantityType) -> HKStatistics {
        let values: Vec<f64> = self
            .inner
            .samples
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| s.value)
            .collect();
        HKStatistics::from_values(&values)
    }

    /// The workout as it stands at `at_unix`, without finishing
    /// the builder.
    pub fn workout_so_far(&self, activity_type: &str, at_unix: i64) -> Option<HKWorkout> {
        let start = self.inner.start_unix?;
        let paused = paused_seconds(&self.inner.events, start, at_unix);
        let energy: f64 = self
            .inner
            .samples
            .iter()
            .filter(|s| s.kind == HKQuantityType::ActiveEnergyBurned)
            .map(|s| s.value)
            .sum();
        Some(HKWorkout {
            activity_type: activity_type.to_string(),
            duration_secs: (at_unix - start - paused).max(0) as f64,
            total_energy_kcal: energy,
            start_unix: start,
        })
    }

    pub fn finish_workout(&mut self, activity_type: &str) -> Result<HKWorkout, BuilderError> {
        self.inner.finish_workout(activity_type)
    }
}

/// A sample query: one kind, a time range, and optional value
/// bounds. Needs read authorization for the kind, like any
/// other query on the store.
#[derive(Debug, Clone)]
pub struct HKSampleQuery {
    pub kind: HKQuantityType,
    pub start_unix: i64,
    pub end_unix: i64,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
}

impl HKSampleQuery {
    pub fn new(kind: HKQuantityType, start_unix: i64, end_unix: i64) -> Self {
        Self {
            kind,
            start_unix,
            end_unix,
            min_value: None,
            max_value: None,
        }
    }

    pub fn with_value_bounds(mut self, min_value: f64, max_value: f64) -> Self {
        self.min_value = Some(min_value);
        self.max_value = Some(max_value);
        self
    }

    pub fn execute(&self, store: &HKHealthStore) -> Result<Vec<HKQuantitySample>, HealthError> {
        let found = store.query_samples(self.kind, self.start_unix, self.end_unix)?;
        Ok(found
            .into_iter()
            .filter(|s| {
                self.min_value.map_or(true, |min| s.value >= min)
                    && self.max_value.map_or(true, |max| s.value <= max)
            })
            .cloned()
            .collect())
    }
}

/// An anchored query: returns only the samples added since the
/// last execution, and advances the anchor to the store's
/// sample count. Deleted ids are always empty: this runtime
/// never deletes samples.
#[derive(Debug, Clone)]
pub struct HKAnchoredObjectQuery {
    pub kind: HKQuantityType,
    pub anchor: usize,
}

impl HKAnchoredObjectQuery {
    pub fn new(kind: HKQuantityType) -> Self {
        Self { kind, anchor: 0 }
    }

    pub fn execute(
        &mut self,
        store: &HKHealthStore,
    ) -> Result<(Vec<HKQuantitySample>, Vec<u64>), HealthError> {
        let all = store.query_samples(self.kind, i64::MIN, i64::MAX)?;
        let added: Vec<HKQuantitySample> =
            all.iter().skip(self.anchor).map(|s| (*s).clone()).collect();
        self.anchor = all.len();
        Ok((added, Vec::new()))
    }
}

/// An observer query: an anchored read that also counts how
/// many executions found new samples. Distinct from the
/// store's background-delivery record `crate::HKObserverQuery`,
/// which counts deliveries per registration.
#[derive(Debug, Clone)]
pub struct HKObserverQuery {
    pub kind: HKQuantityType,
    pub anchor: usize,
    pub deliveries: u32,
}

impl HKObserverQuery {
    pub fn new(kind: HKQuantityType) -> Self {
        Self {
            kind,
            anchor: 0,
            deliveries: 0,
        }
    }

    /// Samples added since the last execution. Counts as a
    /// delivery only when at least one sample is new.
    pub fn execute(&mut self, store: &HKHealthStore) -> Result<Vec<HKQuantitySample>, HealthError> {
        let all = store.query_samples(self.kind, i64::MIN, i64::MAX)?;
        let added: Vec<HKQuantitySample> =
            all.iter().skip(self.anchor).map(|s| (*s).clone()).collect();
        self.anchor = all.len();
        if !added.is_empty() {
            self.deliveries += 1;
        }
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: HKQuantityType, value: f64, start: i64) -> HKQuantitySample {
        HKQuantitySample::new(kind, value, "count", start, start + 60).unwrap()
    }

    fn authorized_store() -> HKHealthStore {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[
            HKQuantityType::StepCount,
            HKQuantityType::HeartRate,
            HKQuantityType::ActiveEnergyBurned,
        ]);
        store
    }

    #[test]
    fn workout_builder_builds_duration_and_energy() {
        let mut builder = HKWorkoutBuilder::new();
        assert!(builder.add_sample(sample(HKQuantityType::StepCount, 1.0, 0)).is_err());
        builder.begin_collection(1_000_000).unwrap();
        builder.add_sample(sample(HKQuantityType::StepCount, 100.0, 1_000_000)).unwrap();
        builder
            .add_sample(sample(HKQuantityType::ActiveEnergyBurned, 10.0, 1_000_100))
            .unwrap();
        builder
            .add_sample(sample(HKQuantityType::ActiveEnergyBurned, 11.0, 1_000_200))
            .unwrap();
        builder.add_workout_event(WorkoutEventKind::Pause, 1_000_300).unwrap();
        builder.add_workout_event(WorkoutEventKind::Resume, 1_000_600).unwrap();
        builder.end_collection(1_001_800).unwrap();
        let workout = builder.finish_workout("running").unwrap();
        assert_eq!(workout.activity_type, "running");
        // 1800 seconds minus the 300-second pause.
        assert_eq!(workout.duration_secs, 1500.0);
        assert_eq!(workout.total_energy_kcal, 21.0);
        assert_eq!(workout.start_unix, 1_000_000);
        assert!(builder.finish_workout("running").is_err());
        assert_eq!(builder.sample_count(), 3);
    }

    #[test]
    fn workout_builder_rejects_bad_state() {
        let mut builder = HKWorkoutBuilder::new();
        assert!(builder.finish_workout("running").is_err());
        assert!(builder.end_collection(10).is_err());
        builder.begin_collection(100).unwrap();
        assert!(builder.begin_collection(200).is_err());
        assert!(builder.end_collection(50).is_err());
        builder.end_collection(200).unwrap();
        assert!(builder.add_sample(sample(HKQuantityType::StepCount, 1.0, 150)).is_err());
    }

    #[test]
    fn live_builder_logs_events_and_statistics() {
        let mut builder = HKLiveWorkoutBuilder::new();
        builder.begin_collection(1_000_000).unwrap();
        builder.add_sample(sample(HKQuantityType::HeartRate, 60.0, 1_000_000)).unwrap();
        builder.add_sample(sample(HKQuantityType::HeartRate, 70.0, 1_000_060)).unwrap();
        builder.add_sample(sample(HKQuantityType::HeartRate, 80.0, 1_000_120)).unwrap();
        builder.add_workout_event(WorkoutEventKind::Pause, 1_000_180).unwrap();
        assert_eq!(builder.events().len(), 4);
        assert_eq!(builder.sample_count(), 3);
        let stats = builder.statistics(HKQuantityType::HeartRate);
        assert_eq!(stats.count, 3);
        assert_eq!(stats.average, 70.0);
        assert_eq!(stats.max, 80.0);
        // 180 seconds elapsed, no resume yet so the pause
        // started at 180 does not subtract anything before it.
        assert_eq!(builder.elapsed_time(1_000_180), Some(180.0));
        let workout = builder.workout_so_far("cycling", 1_000_180).unwrap();
        assert_eq!(workout.duration_secs, 180.0);
        assert_eq!(workout.total_energy_kcal, 0.0);
        builder.end_collection(1_001_800).unwrap();
        assert_eq!(builder.events().len(), 5);
        let workout = builder.finish_workout("cycling").unwrap();
        // 1800 seconds, paused from 180 to the end: 1620 paused.
        assert_eq!(workout.duration_secs, 180.0);
    }

    #[test]
    fn sample_query_filters_by_value() {
        let mut store = authorized_store();
        for (start, value) in [(0, 5.0), (100, 15.0), (200, 25.0), (300, 35.0)] {
            store.save_sample(sample(HKQuantityType::StepCount, value, start)).unwrap();
        }
        let query = HKSampleQuery::new(HKQuantityType::StepCount, 0, 400)
            .with_value_bounds(10.0, 30.0);
        let found = query.execute(&store).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].value, 15.0);
        assert_eq!(found[1].value, 25.0);
        // No read authorization for this kind.
        let query = HKSampleQuery::new(HKQuantityType::DistanceWalkingRunning, 0, 400);
        assert!(query.execute(&store).is_err());
    }

    #[test]
    fn anchored_query_returns_only_new_samples() {
        let mut store = authorized_store();
        store.save_sample(sample(HKQuantityType::StepCount, 1.0, 0)).unwrap();
        store.save_sample(sample(HKQuantityType::StepCount, 2.0, 100)).unwrap();
        let mut query = HKAnchoredObjectQuery::new(HKQuantityType::StepCount);
        let (added, deleted) = query.execute(&store).unwrap();
        assert_eq!(added.len(), 2);
        assert!(deleted.is_empty());
        assert_eq!(query.anchor, 2);
        let (added, _) = query.execute(&store).unwrap();
        assert!(added.is_empty());
        store.save_sample(sample(HKQuantityType::StepCount, 3.0, 200)).unwrap();
        let (added, _) = query.execute(&store).unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].value, 3.0);
        assert_eq!(query.anchor, 3);
    }

    #[test]
    fn observer_query_counts_deliveries_with_new_samples() {
        let mut store = authorized_store();
        let mut query = HKObserverQuery::new(HKQuantityType::HeartRate);
        assert!(query.execute(&store).unwrap().is_empty());
        assert_eq!(query.deliveries, 0);
        store.save_sample(sample(HKQuantityType::HeartRate, 72.0, 0)).unwrap();
        store.save_sample(sample(HKQuantityType::HeartRate, 73.0, 60)).unwrap();
        let added = query.execute(&store).unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(query.deliveries, 1);
        let added = query.execute(&store).unwrap();
        assert!(added.is_empty());
        assert_eq!(query.deliveries, 1);
    }
}
