//! HealthKit and CoreML.
//!
//! Milestone 16. HealthKit keeps quantity samples and workouts in
//! memory, behind the same authorization gate a real app meets:
//! saving or querying a type the user has not authorized is a
//! typed error, not a silent empty result. CoreML runs a tiny
//! linear model parsed from a text file: weights, a bias, and a
//! dot product. Anything the file describes that this crate does
//! not implement is `MLError::UnsupportedLayer`, never a guessed
//! prediction.

pub mod coreml;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod types;

pub use round4::{
    aggregation_style4, convert_sample4, cumulative_total4, heart_rate_zones4,
    statistics_buckets4, workout_energy4, AggregationStyle4, HeartRateZones4, StatisticsBucket4,
    WorkoutEnergy4,
};
pub mod workouts;

pub use round2::{
    daily_statistics, AuthorizationManager, DailyStatistics, HKCategorySample, HKCorrelation,
    SampleSummary, SeriesStatistics, StoreAudit, WorkoutRoute, WorkoutSummary,
};
pub use round3::{
    GoalTracker3, HealthExport3, ModelEnsemble3, PlanRunner3, PlanSegment3, PredictionLog3,
    SampleWindow3, WorkoutPlan3,
};
pub use types::{
    HKAuthorizationStatus, HKCategoryType, HKCorrelationType, HKDocumentType, HKObjectType,
    HKSampleType, HKSeriesType, HKUnit, HKUnitDimension, HKWorkoutType,
};

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

// ----------------------------------------------------------------
// HealthKit
// ----------------------------------------------------------------

#[derive(Debug)]
pub enum HealthError {
    NotAuthorized(String),
    InvalidSample(String),
    UnknownWorkout(u64),
}

impl fmt::Display for HealthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAuthorized(k) => write!(f, "not authorized for {k}"),
            Self::InvalidSample(m) => write!(f, "invalid sample: {m}"),
            Self::UnknownWorkout(id) => write!(f, "no workout session {id}"),
        }
    }
}

impl std::error::Error for HealthError {}

/// A HealthKit quantity type, named by its identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKQuantityType {
    StepCount,
    HeartRate,
    ActiveEnergyBurned,
    DistanceWalkingRunning,
    BloodPressureSystolic,
    BloodPressureDiastolic,
    DietaryEnergyConsumed,
    DietaryCarbohydrates,
}

impl HKQuantityType {
    pub fn identifier(&self) -> &'static str {
        match self {
            Self::StepCount => "HKQuantityTypeIdentifierStepCount",
            Self::HeartRate => "HKQuantityTypeIdentifierHeartRate",
            Self::ActiveEnergyBurned => "HKQuantityTypeIdentifierActiveEnergyBurned",
            Self::DistanceWalkingRunning => {
                "HKQuantityTypeIdentifierDistanceWalkingRunning"
            }
            Self::BloodPressureSystolic => {
                "HKQuantityTypeIdentifierBloodPressureSystolic"
            }
            Self::BloodPressureDiastolic => {
                "HKQuantityTypeIdentifierBloodPressureDiastolic"
            }
            Self::DietaryEnergyConsumed => {
                "HKQuantityTypeIdentifierDietaryEnergyConsumed"
            }
            Self::DietaryCarbohydrates => {
                "HKQuantityTypeIdentifierDietaryCarbohydrates"
            }
        }
    }
}

/// One quantity sample: a value in a unit over a time range.
#[derive(Debug, Clone, PartialEq)]
pub struct HKQuantitySample {
    pub kind: HKQuantityType,
    pub value: f64,
    pub unit: String,
    pub start_unix: i64,
    pub end_unix: i64,
}

impl HKQuantitySample {
    pub fn new(
        kind: HKQuantityType,
        value: f64,
        unit: &str,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<Self, HealthError> {
        if !value.is_finite() {
            return Err(HealthError::InvalidSample(
                "value must be finite".to_string(),
            ));
        }
        if end_unix < start_unix {
            return Err(HealthError::InvalidSample(
                "end must not precede start".to_string(),
            ));
        }
        Ok(Self {
            kind,
            value,
            unit: unit.to_string(),
            start_unix,
            end_unix,
        })
    }
}

/// A workout: an activity type, a duration, and energy burned.
#[derive(Debug, Clone, PartialEq)]
pub struct HKWorkout {
    pub activity_type: String,
    pub duration_secs: f64,
    pub total_energy_kcal: f64,
    pub start_unix: i64,
}

/// One event inside a workout session: a pause or a resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkoutEventKind {
    Pause,
    Resume,
}

/// A pause/resume event with the time it happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkoutEvent {
    pub kind: WorkoutEventKind,
    pub at_unix: i64,
}

/// A workout session in progress: state, events, a route, and
/// energy accumulated so far. `end` turns it into an `HKWorkout`.
#[derive(Debug, Clone, PartialEq)]
pub struct HKWorkoutSession {
    pub id: u64,
    pub activity_type: String,
    pub state: WorkoutSessionState,
    pub start_unix: i64,
    pub end_unix: Option<i64>,
    pub events: Vec<WorkoutEvent>,
    pub route: Vec<(f64, f64)>,
    pub total_energy_kcal: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkoutSessionState {
    Running,
    Paused,
    Ended,
}

impl HKWorkoutSession {
    pub fn new(id: u64, activity_type: &str, start_unix: i64) -> Self {
        Self {
            id,
            activity_type: activity_type.to_string(),
            state: WorkoutSessionState::Running,
            start_unix,
            end_unix: None,
            events: Vec::new(),
            route: Vec::new(),
            total_energy_kcal: 0.0,
        }
    }

    /// Pause at `at_unix`. A no-op when already paused or ended.
    pub fn pause(&mut self, at_unix: i64) {
        if self.state != WorkoutSessionState::Running {
            return;
        }
        self.state = WorkoutSessionState::Paused;
        self.events.push(WorkoutEvent {
            kind: WorkoutEventKind::Pause,
            at_unix,
        });
    }

    /// Resume at `at_unix`. A no-op unless paused.
    pub fn resume(&mut self, at_unix: i64) {
        if self.state != WorkoutSessionState::Paused {
            return;
        }
        self.state = WorkoutSessionState::Running;
        self.events.push(WorkoutEvent {
            kind: WorkoutEventKind::Resume,
            at_unix,
        });
    }

    /// Record a route point (latitude, longitude). Ignored once
    /// the session has ended.
    pub fn add_route_point(&mut self, lat: f64, lon: f64) {
        if self.state == WorkoutSessionState::Ended {
            return;
        }
        self.route.push((lat, lon));
    }

    /// Add burned energy in kcal. Ignored once ended.
    pub fn add_energy(&mut self, kcal: f64) {
        if self.state == WorkoutSessionState::Ended {
            return;
        }
        self.total_energy_kcal += kcal;
    }

    /// End the session at `end_unix` and build the workout.
    /// Ending twice returns the same workout again.
    pub fn end(&mut self, end_unix: i64) -> HKWorkout {
        self.state = WorkoutSessionState::Ended;
        self.end_unix = Some(end_unix);
        HKWorkout {
            activity_type: self.activity_type.clone(),
            duration_secs: (end_unix - self.start_unix).max(0) as f64,
            total_energy_kcal: self.total_energy_kcal,
            start_unix: self.start_unix,
        }
    }
}

/// A series of quantity values over time, one value per timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct HKQuantitySeries {
    pub kind: HKQuantityType,
    pub samples: Vec<(i64, f64)>,
}

impl HKQuantitySeries {
    pub fn new(kind: HKQuantityType) -> Self {
        Self {
            kind,
            samples: Vec::new(),
        }
    }

    pub fn add_sample(&mut self, at_unix: i64, value: f64) -> Result<(), HealthError> {
        if !value.is_finite() {
            return Err(HealthError::InvalidSample(
                "value must be finite".to_string(),
            ));
        }
        self.samples.push((at_unix, value));
        self.samples.sort_by_key(|(t, _)| *t);
        Ok(())
    }

    /// Values in `[start_unix, end_unix]`, oldest first.
    pub fn values_in(&self, start_unix: i64, end_unix: i64) -> Vec<(i64, f64)> {
        self.samples
            .iter()
            .copied()
            .filter(|(t, _)| *t >= start_unix && *t <= end_unix)
            .collect()
    }

    pub fn count(&self) -> usize {
        self.samples.len()
    }
}

/// Aggregate statistics over a set of samples.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HKStatistics {
    pub min: f64,
    pub max: f64,
    pub average: f64,
    pub sum: f64,
    pub count: usize,
}

impl HKStatistics {
    pub fn from_values(values: &[f64]) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        let sum: f64 = values.iter().sum();
        Self {
            min: values.iter().copied().fold(f64::INFINITY, f64::min),
            max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            average: sum / values.len() as f64,
            sum,
            count: values.len(),
        }
    }
}

/// A background-delivery observer: registered for one quantity
/// type, it counts every sample saved for that type after
/// registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HKObserverQuery {
    pub id: u64,
    pub kind: HKQuantityType,
    pub deliveries: u32,
}

/// HKHealthStore: authorization, samples, series, workouts, and
/// background-delivery observers.
#[derive(Debug, Default)]
pub struct HKHealthStore {
    read_authorized: HashSet<HKQuantityType>,
    write_authorized: HashSet<HKQuantityType>,
    type_authorizations: std::collections::HashMap<String, types::HKAuthorizationStatus>,
    samples: Vec<HKQuantitySample>,
    series: Vec<HKQuantitySeries>,
    workouts: Vec<HKWorkout>,
    sessions: Vec<HKWorkoutSession>,
    next_session_id: u64,
    observers: Vec<HKObserverQuery>,
    next_observer_id: u64,
}

impl HKHealthStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Authorize the requested quantity types for reading and
    /// writing. Always grants in this runtime; a real device
    /// would ask the user.
    pub fn request_authorization(&mut self, types: &[HKQuantityType]) -> bool {
        self.request_read_authorization(types);
        self.request_write_authorization(types);
        true
    }

    /// Authorize reading only: queries work, saves do not.
    pub fn request_read_authorization(&mut self, types: &[HKQuantityType]) -> bool {
        for t in types {
            self.read_authorized.insert(*t);
        }
        true
    }

    /// Authorize writing only: saves work, queries do not.
    pub fn request_write_authorization(&mut self, types: &[HKQuantityType]) -> bool {
        for t in types {
            self.write_authorized.insert(*t);
        }
        true
    }

    pub fn is_authorized(&self, kind: HKQuantityType) -> bool {
        self.read_authorized.contains(&kind)
    }

    pub fn is_authorized_for_write(&self, kind: HKQuantityType) -> bool {
        self.write_authorized.contains(&kind)
    }

    pub fn save_sample(&mut self, sample: HKQuantitySample) -> Result<(), HealthError> {
        if !self.write_authorized.contains(&sample.kind) {
            return Err(HealthError::NotAuthorized(
                sample.kind.identifier().to_string(),
            ));
        }
        self.samples.push(sample.clone());
        self.deliver_to_observers(sample.kind);
        Ok(())
    }

    /// Samples of one kind overlapping `[start_unix, end_unix]`,
    /// oldest first.
    pub fn query_samples(
        &self,
        kind: HKQuantityType,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<Vec<&HKQuantitySample>, HealthError> {
        if !self.read_authorized.contains(&kind) {
            return Err(HealthError::NotAuthorized(
                kind.identifier().to_string(),
            ));
        }
        Ok(self
            .samples
            .iter()
            .filter(|s| s.kind == kind && s.start_unix <= end_unix && s.end_unix >= start_unix)
            .collect())
    }

    /// Aggregate statistics over one kind in a time range.
    pub fn statistics(
        &self,
        kind: HKQuantityType,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<HKStatistics, HealthError> {
        let samples = self.query_samples(kind, start_unix, end_unix)?;
        let values: Vec<f64> = samples.iter().map(|s| s.value).collect();
        Ok(HKStatistics::from_values(&values))
    }

    /// Save one series value. Creates the series on first use.
    pub fn save_series_sample(
        &mut self,
        kind: HKQuantityType,
        at_unix: i64,
        value: f64,
    ) -> Result<(), HealthError> {
        if !self.write_authorized.contains(&kind) {
            return Err(HealthError::NotAuthorized(
                kind.identifier().to_string(),
            ));
        }
        let series = match self.series.iter_mut().find(|s| s.kind == kind) {
            Some(s) => s,
            None => {
                self.series.push(HKQuantitySeries::new(kind));
                self.series.last_mut().unwrap()
            }
        };
        series.add_sample(at_unix, value)?;
        self.deliver_to_observers(kind);
        Ok(())
    }

    /// Series values of one kind in `[start_unix, end_unix]`.
    pub fn query_series(
        &self,
        kind: HKQuantityType,
        start_unix: i64,
        end_unix: i64,
    ) -> Result<Vec<(i64, f64)>, HealthError> {
        if !self.read_authorized.contains(&kind) {
            return Err(HealthError::NotAuthorized(
                kind.identifier().to_string(),
            ));
        }
        Ok(self
            .series
            .iter()
            .find(|s| s.kind == kind)
            .map(|s| s.values_in(start_unix, end_unix))
            .unwrap_or_default())
    }

    /// Register a background-delivery observer for one quantity
    /// type. Needs read authorization for that type.
    pub fn register_observer(
        &mut self,
        kind: HKQuantityType,
    ) -> Result<u64, HealthError> {
        if !self.read_authorized.contains(&kind) {
            return Err(HealthError::NotAuthorized(
                kind.identifier().to_string(),
            ));
        }
        self.next_observer_id += 1;
        let id = self.next_observer_id;
        self.observers.push(HKObserverQuery {
            id,
            kind,
            deliveries: 0,
        });
        Ok(id)
    }

    /// How many deliveries an observer has received.
    pub fn observer_deliveries(&self, id: u64) -> Option<u32> {
        self.observers
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.deliveries)
    }

    fn deliver_to_observers(&mut self, kind: HKQuantityType) {
        for observer in self.observers.iter_mut() {
            if observer.kind == kind {
                observer.deliveries += 1;
            }
        }
    }

    pub fn save_workout(&mut self, workout: HKWorkout) {
        self.workouts.push(workout);
    }

    pub fn workouts(&self) -> &[HKWorkout] {
        &self.workouts
    }

    /// Start a workout session. Returns the session id.
    pub fn begin_workout_session(
        &mut self,
        activity_type: &str,
        start_unix: i64,
    ) -> u64 {
        self.next_session_id += 1;
        let id = self.next_session_id;
        self.sessions
            .push(HKWorkoutSession::new(id, activity_type, start_unix));
        id
    }

    pub fn workout_session(&self, id: u64) -> Option<&HKWorkoutSession> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn workout_session_mut(&mut self, id: u64) -> Option<&mut HKWorkoutSession> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    /// End a session and store the resulting workout.
    pub fn end_workout_session(
        &mut self,
        id: u64,
        end_unix: i64,
    ) -> Result<HKWorkout, HealthError> {
        let session = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(HealthError::UnknownWorkout(id))?;
        let workout = session.end(end_unix);
        self.workouts.push(workout.clone());
        Ok(workout)
    }
}

// ----------------------------------------------------------------
// CoreML
// ----------------------------------------------------------------

#[derive(Debug)]
pub enum MLError {
    InvalidModel(String),
    UnsupportedLayer(String),
    DimensionMismatch { expected: usize, got: usize },
    Io(std::io::Error),
}

impl fmt::Display for MLError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidModel(m) => write!(f, "invalid model: {m}"),
            Self::UnsupportedLayer(l) => write!(f, "unsupported layer: {l}"),
            Self::DimensionMismatch { expected, got } => {
                write!(f, "input has {got} values, model expects {expected}")
            }
            Self::Io(e) => write!(f, "model read failed: {e}"),
        }
    }
}

impl std::error::Error for MLError {}

impl From<std::io::Error> for MLError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A linear model: `y = weights . input + bias`.
#[derive(Debug, Clone, PartialEq)]
pub struct MLModel {
    pub weights: Vec<f64>,
    pub bias: f64,
}

impl MLModel {
    /// Parse a model file. Format, one entry per line:
    ///
    /// ```text
    /// model: linear
    /// weights: 2.0 1.0
    /// bias: 0.0
    /// ```
    ///
    /// Any other `model:` value is `UnsupportedLayer`.
    pub fn from_text(text: &str) -> Result<Self, MLError> {
        let mut weights: Option<Vec<f64>> = None;
        let mut bias: Option<f64> = None;
        let mut seen_model = false;
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once(':').ok_or_else(|| {
                MLError::InvalidModel(format!("line {} has no ':'", index + 1))
            })?;
            let value = value.trim();
            match key.trim() {
                "model" => {
                    if value != "linear" {
                        return Err(MLError::UnsupportedLayer(value.to_string()));
                    }
                    seen_model = true;
                }
                "weights" => {
                    let mut parsed = Vec::new();
                    for part in value.split_whitespace() {
                        parsed.push(part.parse::<f64>().map_err(|_| {
                            MLError::InvalidModel(format!(
                                "line {}: bad weight '{part}'",
                                index + 1
                            ))
                        })?);
                    }
                    if parsed.is_empty() {
                        return Err(MLError::InvalidModel(
                            "weights must list at least one value".to_string(),
                        ));
                    }
                    weights = Some(parsed);
                }
                "bias" => {
                    bias = Some(value.parse::<f64>().map_err(|_| {
                        MLError::InvalidModel(format!(
                            "line {}: bad bias '{value}'",
                            index + 1
                        ))
                    })?);
                }
                other => {
                    return Err(MLError::InvalidModel(format!(
                        "line {}: unknown key '{other}'",
                        index + 1
                    )));
                }
            }
        }
        if !seen_model {
            return Err(MLError::InvalidModel("missing model".to_string()));
        }
        let weights = weights
            .ok_or_else(|| MLError::InvalidModel("missing weights".to_string()))?;
        Ok(Self {
            weights,
            bias: bias.unwrap_or(0.0),
        })
    }

    pub fn load(path: &Path) -> Result<Self, MLError> {
        let text = std::fs::read_to_string(path)?;
        Self::from_text(&text)
    }

    pub fn predict(&self, input: &[f64]) -> Result<f64, MLError> {
        if input.len() != self.weights.len() {
            return Err(MLError::DimensionMismatch {
                expected: self.weights.len(),
                got: input.len(),
            });
        }
        Ok(self
            .weights
            .iter()
            .zip(input.iter())
            .map(|(w, x)| w * x)
            .sum::<f64>()
            + self.bias)
    }

    /// One on-device training step: stochastic gradient descent
    /// over the examples, in order, at `learning_rate`. The
    /// update is exact arithmetic, so a test can predict the new
    /// weights to the last bit.
    pub fn update(
        &mut self,
        examples: &[(&[f64], f64)],
        learning_rate: f64,
    ) -> Result<(), MLError> {
        for (input, target) in examples {
            if input.len() != self.weights.len() {
                return Err(MLError::DimensionMismatch {
                    expected: self.weights.len(),
                    got: input.len(),
                });
            }
            let prediction = self.predict(input)?;
            let error = target - prediction;
            for (w, x) in self.weights.iter_mut().zip(input.iter()) {
                *w += learning_rate * error * x;
            }
            self.bias += learning_rate * error;
        }
        Ok(())
    }

    /// A mock compiled model: the same weights, marked compiled,
    /// predicting through the same code path.
    pub fn compiled(&self) -> CompiledModel {
        CompiledModel {
            kind: CompiledKind::Linear(self.clone()),
            input_size: self.weights.len(),
            compiled: true,
        }
    }
}

/// A multi-dimensional array: the input and output type of
/// CoreML models that take more than one number.
#[derive(Debug, Clone, PartialEq)]
pub struct MLMultiArray {
    pub shape: Vec<usize>,
    pub data: Vec<f64>,
}

impl MLMultiArray {
    /// Build from a shape and flat row-major data. The data
    /// length must equal the product of the shape.
    pub fn new(shape: &[usize], data: Vec<f64>) -> Result<Self, MLError> {
        let expected: usize = shape.iter().product();
        if data.len() != expected {
            return Err(MLError::DimensionMismatch {
                expected,
                got: data.len(),
            });
        }
        Ok(Self {
            shape: shape.to_vec(),
            data,
        })
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn flat_index(&self, indices: &[usize]) -> Option<usize> {
        if indices.len() != self.shape.len() {
            return None;
        }
        let mut index = 0usize;
        for (i, dim) in indices.iter().zip(self.shape.iter()) {
            if *i >= *dim {
                return None;
            }
            index = index * dim + i;
        }
        Some(index)
    }

    pub fn get(&self, indices: &[usize]) -> Option<f64> {
        self.flat_index(indices).map(|i| self.data[i])
    }

    pub fn set(&mut self, indices: &[usize], value: f64) -> Result<(), MLError> {
        let Some(i) = self.flat_index(indices) else {
            return Err(MLError::DimensionMismatch {
                expected: self.shape.len(),
                got: indices.len(),
            });
        };
        self.data[i] = value;
        Ok(())
    }
}

/// A two-layer neural network: a hidden layer with ReLU, then a
/// linear output layer. Weights are plain `f64` matrices, so
/// predictions are exact.
#[derive(Debug, Clone, PartialEq)]
pub struct MLNeuralNetwork {
    pub input_size: usize,
    pub hidden_size: usize,
    pub output_size: usize,
    pub hidden_weights: Vec<Vec<f64>>,
    pub hidden_bias: Vec<f64>,
    pub output_weights: Vec<Vec<f64>>,
    pub output_bias: Vec<f64>,
}

impl MLNeuralNetwork {
    /// Parse a model file. Format, one entry per line:
    ///
    /// ```text
    /// model: neural
    /// hidden_weights: 2.0 0.0; 0.0 1.0
    /// hidden_bias: 0.0 0.0
    /// output_weights: 1.0 1.0
    /// output_bias: 0.0
    /// ```
    ///
    /// Weight rows are separated by `;`. Every hidden row must
    /// have the same length (the input size); every output row
    /// must have one entry per hidden unit.
    pub fn from_text(text: &str) -> Result<Self, MLError> {
        let mut hidden_weights: Option<Vec<Vec<f64>>> = None;
        let mut hidden_bias: Option<Vec<f64>> = None;
        let mut output_weights: Option<Vec<Vec<f64>>> = None;
        let mut output_bias: Option<Vec<f64>> = None;
        let mut seen_model = false;
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once(':').ok_or_else(|| {
                MLError::InvalidModel(format!("line {} has no ':'", index + 1))
            })?;
            let value = value.trim();
            match key.trim() {
                "model" => {
                    if value != "neural" {
                        return Err(MLError::UnsupportedLayer(value.to_string()));
                    }
                    seen_model = true;
                }
                "hidden_weights" => {
                    hidden_weights = Some(parse_matrix(value, index + 1)?);
                }
                "hidden_bias" => {
                    hidden_bias = Some(parse_vector(value, index + 1)?);
                }
                "output_weights" => {
                    output_weights = Some(parse_matrix(value, index + 1)?);
                }
                "output_bias" => {
                    output_bias = Some(parse_vector(value, index + 1)?);
                }
                other => {
                    return Err(MLError::InvalidModel(format!(
                        "line {}: unknown key '{other}'",
                        index + 1
                    )));
                }
            }
        }
        if !seen_model {
            return Err(MLError::InvalidModel("missing model".to_string()));
        }
        let hidden_weights = hidden_weights
            .ok_or_else(|| MLError::InvalidModel("missing hidden_weights".to_string()))?;
        let hidden_bias = hidden_bias
            .ok_or_else(|| MLError::InvalidModel("missing hidden_bias".to_string()))?;
        let output_weights = output_weights
            .ok_or_else(|| MLError::InvalidModel("missing output_weights".to_string()))?;
        let output_bias = output_bias
            .ok_or_else(|| MLError::InvalidModel("missing output_bias".to_string()))?;
        if hidden_weights.is_empty() {
            return Err(MLError::InvalidModel(
                "hidden_weights must have at least one row".to_string(),
            ));
        }
        let input_size = hidden_weights[0].len();
        if input_size == 0
            || hidden_weights.iter().any(|row| row.len() != input_size)
        {
            return Err(MLError::InvalidModel(
                "hidden_weights rows must all have the same length".to_string(),
            ));
        }
        let hidden_size = hidden_weights.len();
        if hidden_bias.len() != hidden_size {
            return Err(MLError::InvalidModel(format!(
                "hidden_bias has {} values, hidden layer has {hidden_size}",
                hidden_bias.len()
            )));
        }
        if output_weights.is_empty()
            || output_weights
                .iter()
                .any(|row| row.len() != hidden_size)
        {
            return Err(MLError::InvalidModel(
                "output_weights rows must have one entry per hidden unit".to_string(),
            ));
        }
        let output_size = output_weights.len();
        if output_bias.len() != output_size {
            return Err(MLError::InvalidModel(format!(
                "output_bias has {} values, output layer has {output_size}",
                output_bias.len()
            )));
        }
        Ok(Self {
            input_size,
            hidden_size,
            output_size,
            hidden_weights,
            hidden_bias,
            output_weights,
            output_bias,
        })
    }

    pub fn load(path: &Path) -> Result<Self, MLError> {
        let text = std::fs::read_to_string(path)?;
        Self::from_text(&text)
    }

    pub fn predict(&self, input: &[f64]) -> Result<Vec<f64>, MLError> {
        if input.len() != self.input_size {
            return Err(MLError::DimensionMismatch {
                expected: self.input_size,
                got: input.len(),
            });
        }
        let hidden: Vec<f64> = self
            .hidden_weights
            .iter()
            .zip(self.hidden_bias.iter())
            .map(|(row, bias)| {
                let sum: f64 = row.iter().zip(input.iter()).map(|(w, x)| w * x).sum();
                (sum + bias).max(0.0)
            })
            .collect();
        Ok(self
            .output_weights
            .iter()
            .zip(self.output_bias.iter())
            .map(|(row, bias)| {
                row.iter().zip(hidden.iter()).map(|(w, h)| w * h).sum::<f64>() + bias
            })
            .collect())
    }

    /// Predict from a one-dimensional multi-array, returning a
    /// one-dimensional multi-array of the output size.
    pub fn predict_multi(&self, input: &MLMultiArray) -> Result<MLMultiArray, MLError> {
        if input.shape.len() != 1 || input.len() != self.input_size {
            return Err(MLError::DimensionMismatch {
                expected: self.input_size,
                got: input.len(),
            });
        }
        let output = self.predict(&input.data)?;
        MLMultiArray::new(&[self.output_size], output)
    }

    pub fn compiled(&self) -> CompiledModel {
        CompiledModel {
            kind: CompiledKind::Neural(self.clone()),
            input_size: self.input_size,
            compiled: true,
        }
    }
}

fn parse_vector(text: &str, line: usize) -> Result<Vec<f64>, MLError> {
    let mut values = Vec::new();
    for part in text.split_whitespace() {
        values.push(part.parse::<f64>().map_err(|_| {
            MLError::InvalidModel(format!("line {line}: bad number '{part}'"))
        })?);
    }
    if values.is_empty() {
        return Err(MLError::InvalidModel(format!(
            "line {line}: expected at least one number"
        )));
    }
    Ok(values)
}

fn parse_matrix(text: &str, line: usize) -> Result<Vec<Vec<f64>>, MLError> {
    let mut rows = Vec::new();
    for row in text.split(';') {
        rows.push(parse_vector(row, line)?);
    }
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq)]
enum CompiledKind {
    Linear(MLModel),
    Neural(MLNeuralNetwork),
}

/// A compiled model: a linear model or a neural network, wrapped
/// after `compiled()`. Prediction runs the same code as the
/// uncompiled model; compilation here only records that the
/// model went through the compile step.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledModel {
    kind: CompiledKind,
    pub input_size: usize,
    pub compiled: bool,
}

impl CompiledModel {
    pub fn predict(&self, input: &[f64]) -> Result<Vec<f64>, MLError> {
        match &self.kind {
            CompiledKind::Linear(model) => Ok(vec![model.predict(input)?]),
            CompiledKind::Neural(net) => net.predict(input),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_need_authorization() {
        let mut store = HKHealthStore::new();
        let sample = HKQuantitySample::new(HKQuantityType::StepCount, 21.0, "count", 0, 60)
            .unwrap();
        assert!(store.save_sample(sample.clone()).is_err());
        assert!(store.query_samples(HKQuantityType::StepCount, 0, 60).is_err());
        assert!(store.request_authorization(&[HKQuantityType::StepCount]));
        assert!(store.save_sample(sample).is_ok());
        let found = store
            .query_samples(HKQuantityType::StepCount, 0, 60)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].value, 21.0);
        assert!(store
            .query_samples(HKQuantityType::HeartRate, 0, 60)
            .is_err());
    }

    #[test]
    fn query_filters_by_time_range() {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        for (start, value) in [(0, 10.0), (100, 20.0), (200, 30.0)] {
            store
                .save_sample(
                    HKQuantitySample::new(HKQuantityType::StepCount, value, "count", start, start + 10)
                        .unwrap(),
                )
                .unwrap();
        }
        let found = store
            .query_samples(HKQuantityType::StepCount, 90, 110)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].value, 20.0);
        assert!(store
            .query_samples(HKQuantityType::StepCount, 500, 600)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn invalid_samples_are_rejected() {
        assert!(HKQuantitySample::new(HKQuantityType::HeartRate, f64::NAN, "bpm", 0, 1).is_err());
        assert!(HKQuantitySample::new(HKQuantityType::HeartRate, 60.0, "bpm", 10, 5).is_err());
    }

    #[test]
    fn workouts_round_trip() {
        let mut store = HKHealthStore::new();
        store.save_workout(HKWorkout {
            activity_type: "running".to_string(),
            duration_secs: 1800.0,
            total_energy_kcal: 250.0,
            start_unix: 1_000_000,
        });
        assert_eq!(store.workouts().len(), 1);
        assert_eq!(store.workouts()[0].activity_type, "running");
    }

    #[test]
    fn linear_model_predicts() {
        let model = MLModel::from_text("model: linear\nweights: 2.0 1.0\nbias: 0.0\n").unwrap();
        assert_eq!(model.predict(&[10.0, 1.0]).unwrap(), 21.0);
        assert_eq!(model.predict(&[0.0, 0.0]).unwrap(), 0.0);
    }

    #[test]
    fn model_without_bias_defaults_to_zero() {
        let model = MLModel::from_text("model: linear\nweights: 3.0\n").unwrap();
        assert_eq!(model.predict(&[7.0]).unwrap(), 21.0);
    }

    #[test]
    fn unsupported_layer_is_a_typed_error() {
        let err = MLModel::from_text("model: convolution\nweights: 1.0\n").unwrap_err();
        assert!(matches!(err, MLError::UnsupportedLayer(_)));
    }

    #[test]
    fn bad_model_text_is_a_typed_error() {
        assert!(MLModel::from_text("weights: 1.0\n").is_err());
        assert!(MLModel::from_text("model: linear\nweights:\n").is_err());
        assert!(MLModel::from_text("model: linear\nweights: x\n").is_err());
        assert!(MLModel::from_text("garbage line\n").is_err());
    }

    #[test]
    fn prediction_dimension_mismatch() {
        let model = MLModel::from_text("model: linear\nweights: 2.0 1.0\n").unwrap();
        let err = model.predict(&[1.0]).unwrap_err();
        assert!(matches!(
            err,
            MLError::DimensionMismatch {
                expected: 2,
                got: 1
            }
        ));
    }

    #[test]
    fn model_loads_from_a_file() {
        let path = std::env::temp_dir().join("ios-runtime-m16-model.txt");
        std::fs::write(&path, "model: linear\nweights: 2.0 1.0\nbias: 1.0\n").unwrap();
        let model = MLModel::load(&path).unwrap();
        assert_eq!(model.predict(&[10.0, 0.0]).unwrap(), 21.0);
        let _ = std::fs::remove_file(&path);
        assert!(MLModel::load(&path).is_err());
    }

    #[test]
    fn read_and_write_authorization_are_separate() {
        let mut store = HKHealthStore::new();
        store.request_read_authorization(&[HKQuantityType::StepCount]);
        assert!(store.is_authorized(HKQuantityType::StepCount));
        assert!(!store.is_authorized_for_write(HKQuantityType::StepCount));
        // Read-only: queries work, saves do not.
        assert!(store
            .query_samples(HKQuantityType::StepCount, 0, 60)
            .is_ok());
        let sample = HKQuantitySample::new(HKQuantityType::StepCount, 1.0, "count", 0, 60)
            .unwrap();
        assert!(store.save_sample(sample).is_err());
        store.request_write_authorization(&[HKQuantityType::StepCount]);
        assert!(store.is_authorized_for_write(HKQuantityType::StepCount));
        let sample = HKQuantitySample::new(HKQuantityType::StepCount, 1.0, "count", 0, 60)
            .unwrap();
        assert!(store.save_sample(sample).is_ok());

        // Write-only: saves work, queries do not.
        let mut store = HKHealthStore::new();
        store.request_write_authorization(&[HKQuantityType::HeartRate]);
        assert!(store
            .query_samples(HKQuantityType::HeartRate, 0, 60)
            .is_err());
        let sample =
            HKQuantitySample::new(HKQuantityType::HeartRate, 60.0, "bpm", 0, 60).unwrap();
        assert!(store.save_sample(sample).is_ok());
    }

    #[test]
    fn workout_session_pause_resume_route_and_energy() {
        let mut store = HKHealthStore::new();
        let id = store.begin_workout_session("running", 1_000_000);
        let session = store.workout_session_mut(id).unwrap();
        session.add_route_point(37.3349, -122.0090);
        session.add_route_point(37.3350, -122.0091);
        session.add_energy(10.0);
        session.pause(1_000_600);
        assert_eq!(session.state, WorkoutSessionState::Paused);
        assert_eq!(session.events.len(), 1);
        assert_eq!(session.events[0].kind, WorkoutEventKind::Pause);
        session.resume(1_000_900);
        assert_eq!(session.state, WorkoutSessionState::Running);
        session.add_energy(11.0);
        let workout = store.end_workout_session(id, 1_001_800).unwrap();
        assert_eq!(workout.activity_type, "running");
        assert_eq!(workout.duration_secs, 1800.0);
        assert_eq!(workout.total_energy_kcal, 21.0);
        assert_eq!(store.workouts().len(), 1);
        let session = store.workout_session(id).unwrap();
        assert_eq!(session.state, WorkoutSessionState::Ended);
        assert_eq!(session.route.len(), 2);
        assert_eq!(session.events.len(), 2);
        // Energy and route points after the end are ignored.
        let session = store.workout_session_mut(id).unwrap();
        session.add_energy(100.0);
        session.add_route_point(0.0, 0.0);
        assert_eq!(session.total_energy_kcal, 21.0);
        assert_eq!(session.route.len(), 2);
        assert!(matches!(
            store.end_workout_session(999, 0).unwrap_err(),
            HealthError::UnknownWorkout(999)
        ));
    }

    #[test]
    fn quantity_series_saves_and_queries_by_time() {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::HeartRate]);
        store.save_series_sample(HKQuantityType::HeartRate, 100, 60.0).unwrap();
        store.save_series_sample(HKQuantityType::HeartRate, 50, 55.0).unwrap();
        store.save_series_sample(HKQuantityType::HeartRate, 200, 70.0).unwrap();
        let values = store
            .query_series(HKQuantityType::HeartRate, 0, 150)
            .unwrap();
        assert_eq!(values, vec![(50, 55.0), (100, 60.0)]);
        assert!(store
            .save_series_sample(HKQuantityType::HeartRate, 300, f64::NAN)
            .is_err());
        // Series writes need write authorization too.
        let mut store = HKHealthStore::new();
        assert!(store
            .save_series_sample(HKQuantityType::HeartRate, 0, 60.0)
            .is_err());
    }

    #[test]
    fn statistics_aggregate_samples() {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        for (start, value) in [(0, 10.0), (100, 20.0), (200, 30.0)] {
            store
                .save_sample(
                    HKQuantitySample::new(HKQuantityType::StepCount, value, "count", start, start + 10)
                        .unwrap(),
                )
                .unwrap();
        }
        let stats = store.statistics(HKQuantityType::StepCount, 0, 300).unwrap();
        assert_eq!(stats.count, 3);
        assert_eq!(stats.min, 10.0);
        assert_eq!(stats.max, 30.0);
        assert_eq!(stats.sum, 60.0);
        assert_eq!(stats.average, 20.0);
        let empty = store.statistics(HKQuantityType::StepCount, 500, 600).unwrap();
        assert_eq!(empty.count, 0);
        assert_eq!(empty.sum, 0.0);
        assert!(store
            .statistics(HKQuantityType::HeartRate, 0, 300)
            .is_err());
    }

    #[test]
    fn observers_receive_background_deliveries() {
        let mut store = HKHealthStore::new();
        store.request_authorization(&[HKQuantityType::StepCount]);
        let steps = store.register_observer(HKQuantityType::StepCount).unwrap();
        let heart = store.register_observer(HKQuantityType::HeartRate);
        assert!(heart.is_err());
        store
            .save_sample(
                HKQuantitySample::new(HKQuantityType::StepCount, 5.0, "count", 0, 10).unwrap(),
            )
            .unwrap();
        store
            .save_series_sample(HKQuantityType::StepCount, 20, 6.0)
            .unwrap();
        assert_eq!(store.observer_deliveries(steps), Some(2));
        assert_eq!(store.observer_deliveries(999), None);
    }

    #[test]
    fn neural_network_predicts_exactly_with_relu() {
        let net = MLNeuralNetwork::from_text(
            "model: neural\n\
             hidden_weights: 2.0 0.0; 0.0 1.0\n\
             hidden_bias: 0.0 0.0\n\
             output_weights: 1.0 1.0\n\
             output_bias: 0.0\n",
        )
        .unwrap();
        assert_eq!(net.input_size, 2);
        assert_eq!(net.hidden_size, 2);
        assert_eq!(net.output_size, 1);
        assert_eq!(net.predict(&[10.0, 1.0]).unwrap(), vec![21.0]);
        // A negative hidden pre-activation clamps to zero.
        assert_eq!(net.predict(&[-10.0, 1.0]).unwrap(), vec![1.0]);
        assert!(net.predict(&[1.0]).is_err());
    }

    #[test]
    fn neural_network_text_errors_are_typed() {
        assert!(MLNeuralNetwork::from_text("model: linear\nweights: 1.0\n").is_err());
        assert!(MLNeuralNetwork::from_text("model: neural\n").is_err());
        // Hidden rows of different lengths.
        assert!(MLNeuralNetwork::from_text(
            "model: neural\nhidden_weights: 1.0 2.0; 3.0\nhidden_bias: 0.0 0.0\noutput_weights: 1.0 1.0\noutput_bias: 0.0\n"
        )
        .is_err());
        // Output rows must have one entry per hidden unit.
        assert!(MLNeuralNetwork::from_text(
            "model: neural\nhidden_weights: 1.0 2.0; 3.0 4.0\nhidden_bias: 0.0 0.0\noutput_weights: 1.0\noutput_bias: 0.0\n"
        )
        .is_err());
    }

    #[test]
    fn multi_array_predict_and_indexing() {
        let net = MLNeuralNetwork::from_text(
            "model: neural\n\
             hidden_weights: 1.0 0.0; 0.0 1.0; 1.0 1.0\n\
             hidden_bias: 0.0 0.0 0.0\n\
             output_weights: 1.0 1.0 0.0; 0.0 0.0 2.0\n\
             output_bias: 0.0 0.0\n",
        )
        .unwrap();
        let input = MLMultiArray::new(&[2], vec![10.0, 1.0]).unwrap();
        assert_eq!(input.get(&[1]), Some(1.0));
        assert_eq!(input.get(&[2]), None);
        let output = net.predict_multi(&input).unwrap();
        assert_eq!(output.shape, vec![2]);
        assert_eq!(output.data, vec![11.0, 22.0]);
        assert!(MLMultiArray::new(&[2, 2], vec![1.0, 2.0, 3.0]).is_err());
        let mut arr = MLMultiArray::new(&[2, 2], vec![0.0; 4]).unwrap();
        arr.set(&[1, 0], 42.0).unwrap();
        assert_eq!(arr.get(&[1, 0]), Some(42.0));
        assert!(arr.set(&[2, 0], 1.0).is_err());
    }

    #[test]
    fn model_update_moves_weights_toward_target() {
        let mut model = MLModel::from_text("model: linear\nweights: 0.0\nbias: 0.0\n").unwrap();
        // One example: input 1, target 21, learning rate 0.5.
        // Prediction 0, error 21, weight += 0.5 * 21 * 1 = 10.5,
        // bias += 0.5 * 21 = 10.5.
        model.update(&[(&[1.0], 21.0)], 0.5).unwrap();
        assert_eq!(model.weights, vec![10.5]);
        assert_eq!(model.bias, 10.5);
        assert_eq!(model.predict(&[1.0]).unwrap(), 21.0);
        assert!(model.update(&[(&[1.0, 2.0], 1.0)], 0.5).is_err());
    }

    #[test]
    fn compiled_models_predict_like_the_original() {
        let linear = MLModel::from_text("model: linear\nweights: 2.0 1.0\nbias: 0.0\n").unwrap();
        let compiled = linear.compiled();
        assert!(compiled.compiled);
        assert_eq!(compiled.input_size, 2);
        assert_eq!(compiled.predict(&[10.0, 1.0]).unwrap(), vec![21.0]);
        let net = MLNeuralNetwork::from_text(
            "model: neural\nhidden_weights: 2.0 0.0; 0.0 1.0\nhidden_bias: 0.0 0.0\noutput_weights: 1.0 1.0\noutput_bias: 0.0\n",
        )
        .unwrap();
        let compiled = net.compiled();
        assert_eq!(compiled.predict(&[10.0, 1.0]).unwrap(), vec![21.0]);
        assert!(compiled.predict(&[1.0]).is_err());
    }
}
