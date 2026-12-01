//! Round 3: HealthKit round 6, CoreML round 4, workouts round 3,
//! models round 3.
//!
//! Everything here runs over the crate's real types: sample
//! windows and goal tracking read through `HKHealthStore`, the
//! workout plan runner drives a real `HKWorkoutSession` (pause
//! and resume events included), and the model ensemble averages
//! real `MLModel` predictions. The data is still caller-supplied:
//! no sensor feeds this crate.

use crate::{
    HealthError, HKHealthStore, HKQuantitySample, HKQuantityType, HKWorkout, HKWorkoutSession,
    MLError, MLModel, WorkoutSessionState,
};

// ----------------------------------------------------------------
// HealthKit round 6: sample windows and goal tracking
// ----------------------------------------------------------------

/// A trailing time window over samples of one quantity type.
/// Samples older than the window (relative to the newest sample
/// seen) are dropped on insert, so the window always holds the
/// most recent `window_secs` of data.
#[derive(Debug, Clone)]
pub struct SampleWindow3 {
    kind: HKQuantityType,
    window_secs: i64,
    samples: Vec<HKQuantitySample>,
}

impl SampleWindow3 {
    pub fn new(kind: HKQuantityType, window_secs: i64) -> Self {
        Self {
            kind,
            window_secs: window_secs.max(0),
            samples: Vec::new(),
        }
    }

    /// Add a sample. A sample of another kind is a typed error.
    /// Samples that fall out of the trailing window are dropped.
    pub fn add(&mut self, sample: HKQuantitySample) -> Result<(), HealthError> {
        if sample.kind != self.kind {
            return Err(HealthError::InvalidSample(format!(
                "window holds {}, got {}",
                self.kind.identifier(),
                sample.kind.identifier()
            )));
        }
        let newest = sample.end_unix;
        self.samples.push(sample);
        let cutoff = newest - self.window_secs;
        self.samples.retain(|s| s.end_unix >= cutoff);
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.samples.len()
    }

    pub fn sum(&self) -> f64 {
        self.samples.iter().map(|s| s.value).sum()
    }

    pub fn average(&self) -> f64 {
        if self.samples.is_empty() {
            0.0
        } else {
            self.sum() / self.samples.len() as f64
        }
    }

    pub fn peak(&self) -> Option<f64> {
        self.samples
            .iter()
            .map(|s| s.value)
            .fold(None, |acc: Option<f64>, v| {
                Some(acc.map_or(v, |a| a.max(v)))
            })
    }

    /// Seconds between the oldest and newest sample in the window.
    pub fn span_secs(&self) -> i64 {
        match (self.samples.first(), self.samples.last()) {
            (Some(first), Some(last)) => last.end_unix - first.start_unix,
            _ => 0,
        }
    }
}

/// A daily goal for one quantity type (steps, energy, distance):
/// progress per day read from the store, days met, and the
/// current streak of met days ending at a given day.
#[derive(Debug, Clone, Copy)]
pub struct GoalTracker3 {
    pub kind: HKQuantityType,
    pub daily_target: f64,
}

impl GoalTracker3 {
    pub fn new(kind: HKQuantityType, daily_target: f64) -> Self {
        Self { kind, daily_target }
    }

    /// Total of the kind on the UTC day starting at `day_unix`
    /// (a multiple of 86400). Authorization errors pass through.
    pub fn day_total(
        &self,
        store: &HKHealthStore,
        day_unix: i64,
    ) -> Result<f64, HealthError> {
        let samples = store.query_samples(self.kind, day_unix, day_unix + 86_399)?;
        Ok(samples.iter().map(|s| s.value).sum())
    }

    /// Fraction of the daily target reached, clamped to 0..=1.
    pub fn day_progress(
        &self,
        store: &HKHealthStore,
        day_unix: i64,
    ) -> Result<f64, HealthError> {
        if self.daily_target <= 0.0 {
            return Ok(1.0);
        }
        Ok((self.day_total(store, day_unix)? / self.daily_target).clamp(0.0, 1.0))
    }

    pub fn day_met(&self, store: &HKHealthStore, day_unix: i64) -> Result<bool, HealthError> {
        Ok(self.day_total(store, day_unix)? >= self.daily_target)
    }

    /// Consecutive met days ending at `last_day_unix`, walking
    /// backwards one day at a time.
    pub fn streak_ending(
        &self,
        store: &HKHealthStore,
        last_day_unix: i64,
    ) -> Result<usize, HealthError> {
        let mut streak = 0;
        let mut day = last_day_unix;
        while self.day_met(store, day)? {
            streak += 1;
            day -= 86_400;
        }
        Ok(streak)
    }

    /// How many of the `days` days ending at `last_day_unix` met
    /// the goal.
    pub fn met_days(
        &self,
        store: &HKHealthStore,
        last_day_unix: i64,
        days: usize,
    ) -> Result<usize, HealthError> {
        let mut met = 0;
        for i in 0..days {
            if self.day_met(store, last_day_unix - i as i64 * 86_400)? {
                met += 1;
            }
        }
        Ok(met)
    }
}

// ----------------------------------------------------------------
// Workouts round 3: interval plans
// ----------------------------------------------------------------

/// One segment of an interval workout plan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanSegment3 {
    pub work: bool,
    pub duration_secs: f64,
    pub target_intensity: f64,
}

impl PlanSegment3 {
    pub fn work(duration_secs: f64, target_intensity: f64) -> Self {
        Self {
            work: true,
            duration_secs,
            target_intensity,
        }
    }

    pub fn rest(duration_secs: f64) -> Self {
        Self {
            work: false,
            duration_secs,
            target_intensity: 0.0,
        }
    }
}

/// An interval workout plan: ordered work/rest segments.
#[derive(Debug, Clone, Default)]
pub struct WorkoutPlan3 {
    pub segments: Vec<PlanSegment3>,
}

impl WorkoutPlan3 {
    pub fn new(segments: Vec<PlanSegment3>) -> Self {
        Self { segments }
    }

    pub fn total_duration(&self) -> f64 {
        self.segments.iter().map(|s| s.duration_secs).sum()
    }

    pub fn work_duration(&self) -> f64 {
        self.segments
            .iter()
            .filter(|s| s.work)
            .map(|s| s.duration_secs)
            .sum()
    }

    /// The segment active at `elapsed` seconds into the plan, as
    /// (index, seconds into the segment). `None` past the end.
    pub fn segment_at(&self, elapsed: f64) -> Option<(usize, f64)> {
        let mut cursor = 0.0;
        for (index, segment) in self.segments.iter().enumerate() {
            if elapsed < cursor + segment.duration_secs {
                return Some((index, elapsed - cursor));
            }
            cursor += segment.duration_secs;
        }
        None
    }

    pub fn is_complete(&self, elapsed: f64) -> bool {
        elapsed >= self.total_duration()
    }
}

/// Runs a `WorkoutPlan3` through a real `HKWorkoutSession`: the
/// runner owns the session, forwards pause/resume to it, and
/// tracks active time (paused time does not advance the plan).
#[derive(Debug)]
pub struct PlanRunner3 {
    pub plan: WorkoutPlan3,
    session: HKWorkoutSession,
    active_secs: f64,
    last_tick_unix: i64,
}

impl PlanRunner3 {
    pub fn new(plan: WorkoutPlan3, session_id: u64, activity_type: &str, start_unix: i64) -> Self {
        Self {
            plan,
            session: HKWorkoutSession::new(session_id, activity_type, start_unix),
            active_secs: 0.0,
            last_tick_unix: start_unix,
        }
    }

    /// Advance the clock to `now_unix`. Active time grows only
    /// while the session is running.
    pub fn tick(&mut self, now_unix: i64) {
        if self.session.state == WorkoutSessionState::Running && now_unix > self.last_tick_unix {
            self.active_secs += (now_unix - self.last_tick_unix) as f64;
        }
        self.last_tick_unix = now_unix;
    }

    pub fn pause(&mut self, at_unix: i64) {
        self.tick(at_unix);
        self.session.pause(at_unix);
    }

    pub fn resume(&mut self, at_unix: i64) {
        self.session.resume(at_unix);
        self.last_tick_unix = at_unix;
    }

    pub fn active_secs(&self) -> f64 {
        self.active_secs
    }

    pub fn current_segment(&self) -> Option<(usize, f64)> {
        self.plan.segment_at(self.active_secs)
    }

    pub fn progress(&self) -> f64 {
        let total = self.plan.total_duration();
        if total <= 0.0 {
            return 1.0;
        }
        (self.active_secs / total).clamp(0.0, 1.0)
    }

    pub fn is_complete(&self) -> bool {
        self.plan.is_complete(self.active_secs)
    }

    pub fn session(&self) -> &HKWorkoutSession {
        &self.session
    }

    /// End the session and return the finished workout. The
    /// workout duration is the session's own accounting.
    pub fn finish(mut self, end_unix: i64) -> HKWorkout {
        self.tick(end_unix);
        self.session.end(end_unix)
    }
}

// ----------------------------------------------------------------
// Models round 3: ensembles and prediction logs
// ----------------------------------------------------------------

/// A weighted ensemble of linear models. Prediction is the
/// weighted average of the member predictions; weights are
/// normalized at construction so they need not sum to 1.
#[derive(Debug, Clone)]
pub struct ModelEnsemble3 {
    members: Vec<(MLModel, f64)>,
    weight_sum: f64,
}

impl ModelEnsemble3 {
    pub fn new(members: Vec<(MLModel, f64)>) -> Result<Self, MLError> {
        if members.is_empty() {
            return Err(MLError::InvalidModel(
                "ensemble needs at least one model".to_string(),
            ));
        }
        let weight_sum: f64 = members.iter().map(|(_, w)| *w).sum();
        if !(weight_sum > 0.0) {
            return Err(MLError::InvalidModel(
                "ensemble weights must sum to a positive value".to_string(),
            ));
        }
        Ok(Self {
            members,
            weight_sum,
        })
    }

    pub fn member_count(&self) -> usize {
        self.members.len()
    }

    /// Each member's prediction, in member order.
    pub fn member_predictions(&self, input: &[f64]) -> Result<Vec<f64>, MLError> {
        self.members
            .iter()
            .map(|(model, _)| model.predict(input))
            .collect()
    }

    pub fn predict(&self, input: &[f64]) -> Result<f64, MLError> {
        let mut total = 0.0;
        for (model, weight) in &self.members {
            total += weight * model.predict(input)?;
        }
        Ok(total / self.weight_sum)
    }

    /// Spread of member predictions: max minus min. A wide spread
    /// means the members disagree.
    pub fn spread(&self, input: &[f64]) -> Result<f64, MLError> {
        let predictions = self.member_predictions(input)?;
        let min = predictions.iter().copied().fold(f64::INFINITY, f64::min);
        let max = predictions
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        Ok(max - min)
    }
}

/// A log of predictions against actual outcomes: mean absolute
/// error, bias (mean signed error), and the worst miss.
#[derive(Debug, Clone, Default)]
pub struct PredictionLog3 {
    entries: Vec<(f64, f64)>, // (predicted, actual)
}

impl PredictionLog3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, predicted: f64, actual: f64) {
        self.entries.push((predicted, actual));
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    pub fn mean_absolute_error(&self) -> f64 {
        if self.entries.is_empty() {
            return 0.0;
        }
        self.entries
            .iter()
            .map(|(p, a)| (p - a).abs())
            .sum::<f64>()
            / self.entries.len() as f64
    }

    pub fn bias(&self) -> f64 {
        if self.entries.is_empty() {
            return 0.0;
        }
        self.entries.iter().map(|(p, a)| p - a).sum::<f64>() / self.entries.len() as f64
    }

    pub fn worst_miss(&self) -> Option<f64> {
        self.entries
            .iter()
            .map(|(p, a)| (p - a).abs())
            .fold(None, |acc: Option<f64>, e| Some(acc.map_or(e, |a| a.max(e))))
    }

    /// Fraction of predictions within `tolerance` of the actual.
    pub fn within(&self, tolerance: f64) -> f64 {
        if self.entries.is_empty() {
            return 0.0;
        }
        let hits = self
            .entries
            .iter()
            .filter(|(p, a)| (p - a).abs() <= tolerance)
            .count();
        hits as f64 / self.entries.len() as f64
    }
}

// ----------------------------------------------------------------
// HealthKit round 6 (continued): CSV export
// ----------------------------------------------------------------

/// CSV export of quantity samples: one header line, then
/// `identifier,value,unit,start,end` per sample. `parse3` reads
/// the format back, so an export round-trips.
pub struct HealthExport3;

impl HealthExport3 {
    pub fn export_csv(samples: &[HKQuantitySample]) -> String {
        let mut out = String::from("type,value,unit,start,end\n");
        for s in samples {
            out.push_str(&format!(
                "{},{},{},{},{}\n",
                s.kind.identifier(),
                s.value,
                s.unit,
                s.start_unix,
                s.end_unix
            ));
        }
        out
    }

    /// Parse an export back into samples. Unknown type
    /// identifiers and malformed rows are typed errors naming
    /// the line.
    pub fn parse_csv(text: &str) -> Result<Vec<HKQuantitySample>, HealthError> {
        let mut samples = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if index == 0 || line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split(',').collect();
            if fields.len() != 5 {
                return Err(HealthError::InvalidSample(format!(
                    "line {}: expected 5 fields, got {}",
                    index + 1,
                    fields.len()
                )));
            }
            let kind = kind_from_identifier(fields[0]).ok_or_else(|| {
                HealthError::InvalidSample(format!(
                    "line {}: unknown type {}",
                    index + 1,
                    fields[0]
                ))
            })?;
            let value: f64 = fields[1].parse().map_err(|_| {
                HealthError::InvalidSample(format!("line {}: bad value", index + 1))
            })?;
            let start: i64 = fields[3].parse().map_err(|_| {
                HealthError::InvalidSample(format!("line {}: bad start", index + 1))
            })?;
            let end: i64 = fields[4].parse().map_err(|_| {
                HealthError::InvalidSample(format!("line {}: bad end", index + 1))
            })?;
            samples.push(HKQuantitySample::new(kind, value, fields[2], start, end)?);
        }
        Ok(samples)
    }
}

fn kind_from_identifier(identifier: &str) -> Option<HKQuantityType> {
    [
        HKQuantityType::StepCount,
        HKQuantityType::HeartRate,
        HKQuantityType::ActiveEnergyBurned,
        HKQuantityType::DistanceWalkingRunning,
        HKQuantityType::BloodPressureSystolic,
        HKQuantityType::BloodPressureDiastolic,
        HKQuantityType::DietaryEnergyConsumed,
        HKQuantityType::DietaryCarbohydrates,
    ]
    .into_iter()
    .find(|k| k.identifier() == identifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: HKQuantityType, value: f64, start: i64) -> HKQuantitySample {
        HKQuantitySample::new(kind, value, "count", start, start + 60).unwrap()
    }

    #[test]
    fn sample_window_drops_old_samples() {
        let mut window = SampleWindow3::new(HKQuantityType::StepCount, 3600);
        window.add(sample(HKQuantityType::StepCount, 100.0, 0)).unwrap();
        window
            .add(sample(HKQuantityType::StepCount, 200.0, 1800))
            .unwrap();
        // Newest end is 3660; cutoff is 60, and the first sample
        // ends exactly at 60, so it is kept.
        window
            .add(sample(HKQuantityType::StepCount, 300.0, 3600))
            .unwrap();
        assert_eq!(window.count(), 3);
        assert_eq!(window.sum(), 600.0);
        assert_eq!(window.average(), 200.0);
        assert_eq!(window.peak(), Some(300.0));
        assert_eq!(window.span_secs(), 3660);
        // One more push moves the cutoff to 120 and drops it.
        window
            .add(sample(HKQuantityType::StepCount, 50.0, 3660))
            .unwrap();
        assert_eq!(window.count(), 3);
        assert_eq!(window.sum(), 550.0);
        assert_eq!(window.span_secs(), 1920);
    }

    #[test]
    fn sample_window_rejects_other_kinds() {
        let mut window = SampleWindow3::new(HKQuantityType::StepCount, 3600);
        let err = window.add(sample(HKQuantityType::HeartRate, 70.0, 0));
        assert!(matches!(err, Err(HealthError::InvalidSample(_))));
        assert_eq!(window.count(), 0);
        assert_eq!(window.peak(), None);
    }

    #[test]
    fn goal_tracker_progress_streak_and_met_days() {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        let day = 86_400;
        // Day 0: 5000 (miss), day 1: 10000 (met), day 2: 12000 (met).
        store
            .save_sample(sample(HKQuantityType::StepCount, 5000.0, 0))
            .unwrap();
        store
            .save_sample(sample(HKQuantityType::StepCount, 10_000.0, day))
            .unwrap();
        store
            .save_sample(sample(HKQuantityType::StepCount, 12_000.0, 2 * day))
            .unwrap();
        let goal = GoalTracker3::new(HKQuantityType::StepCount, 10_000.0);
        assert_eq!(goal.day_total(&store, 0).unwrap(), 5000.0);
        assert_eq!(goal.day_progress(&store, 0).unwrap(), 0.5);
        assert_eq!(goal.day_progress(&store, 2 * day).unwrap(), 1.0);
        assert!(goal.day_met(&store, day).unwrap());
        assert!(!goal.day_met(&store, 0).unwrap());
        assert_eq!(goal.streak_ending(&store, 2 * day).unwrap(), 2);
        assert_eq!(goal.met_days(&store, 2 * day, 3).unwrap(), 2);
    }

    #[test]
    fn goal_tracker_passes_authorization_errors() {
        let store = HKHealthStore::new();
        let goal = GoalTracker3::new(HKQuantityType::StepCount, 10_000.0);
        assert!(matches!(
            goal.day_total(&store, 0),
            Err(HealthError::NotAuthorized(_))
        ));
    }

    #[test]
    fn workout_plan_segments_and_completion() {
        let plan = WorkoutPlan3::new(vec![
            PlanSegment3::work(60.0, 0.8),
            PlanSegment3::rest(30.0),
            PlanSegment3::work(60.0, 0.9),
        ]);
        assert_eq!(plan.total_duration(), 150.0);
        assert_eq!(plan.work_duration(), 120.0);
        assert_eq!(plan.segment_at(0.0), Some((0, 0.0)));
        assert_eq!(plan.segment_at(75.0), Some((1, 15.0)));
        assert_eq!(plan.segment_at(90.0), Some((2, 0.0)));
        assert_eq!(plan.segment_at(150.0), None);
        assert!(!plan.is_complete(149.0));
        assert!(plan.is_complete(150.0));
    }

    #[test]
    fn plan_runner_pauses_do_not_advance_the_plan() {
        let plan = WorkoutPlan3::new(vec![
            PlanSegment3::work(60.0, 0.8),
            PlanSegment3::rest(30.0),
            PlanSegment3::work(60.0, 0.9),
        ]);
        let mut runner = PlanRunner3::new(plan, 7, "Running", 1000);
        runner.tick(1030);
        assert_eq!(runner.active_secs(), 30.0);
        assert_eq!(runner.current_segment(), Some((0, 30.0)));
        runner.pause(1040);
        runner.tick(1100); // paused: no active time accrues
        assert_eq!(runner.active_secs(), 40.0);
        assert_eq!(runner.session().events.len(), 1);
        runner.resume(1100);
        runner.tick(1160);
        assert_eq!(runner.active_secs(), 100.0);
        assert_eq!(runner.current_segment(), Some((2, 10.0)));
        assert!((runner.progress() - 100.0 / 150.0).abs() < 1e-12);
        assert!(!runner.is_complete());
        runner.tick(1210);
        assert!(runner.is_complete());
        let workout = runner.finish(1210);
        assert_eq!(workout.activity_type, "Running");
        assert_eq!(workout.duration_secs, 210.0);
    }

    #[test]
    fn model_ensemble_weighted_average_and_spread() {
        let a = MLModel {
            weights: vec![2.0],
            bias: 0.0,
        };
        let b = MLModel {
            weights: vec![1.0],
            bias: 1.0,
        };
        let ensemble = ModelEnsemble3::new(vec![(a, 3.0), (b, 1.0)]).unwrap();
        assert_eq!(ensemble.member_count(), 2);
        // a: 8, b: 5 -> (3*8 + 1*5) / 4 = 7.25
        assert_eq!(ensemble.member_predictions(&[4.0]).unwrap(), vec![8.0, 5.0]);
        assert_eq!(ensemble.predict(&[4.0]).unwrap(), 7.25);
        assert_eq!(ensemble.spread(&[4.0]).unwrap(), 3.0);
        assert!(matches!(
            ensemble.predict(&[1.0, 2.0]),
            Err(MLError::DimensionMismatch { .. })
        ));
        assert!(ModelEnsemble3::new(vec![]).is_err());
    }

    #[test]
    fn prediction_log_error_metrics() {
        let mut log = PredictionLog3::new();
        log.record(10.0, 10.0);
        log.record(12.0, 10.0);
        log.record(9.0, 10.0);
        log.record(20.0, 10.0);
        assert_eq!(log.count(), 4);
        assert_eq!(log.mean_absolute_error(), 3.25);
        assert_eq!(log.bias(), 2.75);
        assert_eq!(log.worst_miss(), Some(10.0));
        assert_eq!(log.within(2.0), 0.75);
    }

    #[test]
    fn health_export_csv_round_trips() {
        let samples = vec![
            sample(HKQuantityType::StepCount, 1234.0, 100),
            sample(HKQuantityType::HeartRate, 72.5, 200),
        ];
        let csv = HealthExport3::export_csv(&samples);
        assert!(csv.starts_with("type,value,unit,start,end\n"));
        let parsed = HealthExport3::parse_csv(&csv).unwrap();
        assert_eq!(parsed, samples);
        let bad = "type,value,unit,start,end\nHKNope,1,count,0,1\n";
        assert!(matches!(
            HealthExport3::parse_csv(bad),
            Err(HealthError::InvalidSample(_))
        ));
        let short = "type,value,unit,start,end\nHKQuantityTypeIdentifierStepCount,1\n";
        assert!(HealthExport3::parse_csv(short).is_err());
    }
}
