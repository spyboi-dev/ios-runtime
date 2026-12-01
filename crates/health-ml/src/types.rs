//! HealthKit object types, sample types, and units.
//!
//! Milestone 53. `HKObjectType` names every kind of object a
//! store can hold; `HKSampleType` names the kinds a query can
//! return. `HKUnit` converts between units of one dimension
//! and refuses to convert across dimensions. The store gains
//! per-type authorization status, so a type the app never asked
//! for reads as NotDetermined instead of silently answering.

use crate::{HKHealthStore, HKQuantityType};

/// Authorization status for one HealthKit type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HKAuthorizationStatus {
    NotDetermined,
    SharingDenied,
    SharingAuthorized,
}

/// A HealthKit category type, named by its identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKCategoryType {
    SleepAnalysis,
    MindfulSession,
    AppleStandHour,
    MenstrualFlow,
    IntermenstrualBleeding,
    SexualActivity,
    OvulationTestResult,
    ToothbrushingEvent,
    HandwashingEvent,
    LowHeartRateEvent,
    HighHeartRateEvent,
    IrregularHeartRhythmEvent,
    AudioExposureEvent,
    EnvironmentalAudioExposureEvent,
}

impl HKCategoryType {
    pub fn identifier(&self) -> &'static str {
        match self {
            Self::SleepAnalysis => "HKCategoryTypeIdentifierSleepAnalysis",
            Self::MindfulSession => "HKCategoryTypeIdentifierMindfulSession",
            Self::AppleStandHour => "HKCategoryTypeIdentifierAppleStandHour",
            Self::MenstrualFlow => "HKCategoryTypeIdentifierMenstrualFlow",
            Self::IntermenstrualBleeding => {
                "HKCategoryTypeIdentifierIntermenstrualBleeding"
            }
            Self::SexualActivity => "HKCategoryTypeIdentifierSexualActivity",
            Self::OvulationTestResult => "HKCategoryTypeIdentifierOvulationTestResult",
            Self::ToothbrushingEvent => "HKCategoryTypeIdentifierToothbrushingEvent",
            Self::HandwashingEvent => "HKCategoryTypeIdentifierHandwashingEvent",
            Self::LowHeartRateEvent => "HKCategoryTypeIdentifierLowHeartRateEvent",
            Self::HighHeartRateEvent => "HKCategoryTypeIdentifierHighHeartRateEvent",
            Self::IrregularHeartRhythmEvent => {
                "HKCategoryTypeIdentifierIrregularHeartRhythmEvent"
            }
            Self::AudioExposureEvent => "HKCategoryTypeIdentifierAudioExposureEvent",
            Self::EnvironmentalAudioExposureEvent => {
                "HKCategoryTypeIdentifierEnvironmentalAudioExposureEvent"
            }
        }
    }

    /// The values a sample of this type can carry.
    pub fn value_names(&self) -> &'static [&'static str] {
        match self {
            Self::SleepAnalysis => &["inBed", "asleep", "awake", "asleepUnspecified"],
            Self::MenstrualFlow => &["unspecified", "light", "medium", "heavy", "none"],
            Self::OvulationTestResult => &["negative", "positive", "indeterminate"],
            Self::AppleStandHour => &["stood", "idle"],
            _ => &["notApplicable"],
        }
    }
}

/// A HealthKit workout activity type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKWorkoutType {
    Running,
    Cycling,
    Swimming,
    Walking,
    Hiking,
    Elliptical,
    Rowing,
    StairClimbing,
    Yoga,
    TraditionalStrengthTraining,
    FunctionalStrengthTraining,
    CrossTraining,
    MixedCardio,
    MindAndBody,
}

impl HKWorkoutType {
    pub fn identifier(&self) -> &'static str {
        match self {
            Self::Running => "HKWorkoutActivityTypeRunning",
            Self::Cycling => "HKWorkoutActivityTypeCycling",
            Self::Swimming => "HKWorkoutActivityTypeSwimming",
            Self::Walking => "HKWorkoutActivityTypeWalking",
            Self::Hiking => "HKWorkoutActivityTypeHiking",
            Self::Elliptical => "HKWorkoutActivityTypeElliptical",
            Self::Rowing => "HKWorkoutActivityTypeRowing",
            Self::StairClimbing => "HKWorkoutActivityTypeStairClimbing",
            Self::Yoga => "HKWorkoutActivityTypeYoga",
            Self::TraditionalStrengthTraining => {
                "HKWorkoutActivityTypeTraditionalStrengthTraining"
            }
            Self::FunctionalStrengthTraining => {
                "HKWorkoutActivityTypeFunctionalStrengthTraining"
            }
            Self::CrossTraining => "HKWorkoutActivityTypeCrossTraining",
            Self::MixedCardio => "HKWorkoutActivityTypeMixedCardio",
            Self::MindAndBody => "HKWorkoutActivityTypeMindAndBody",
        }
    }
}

/// A HealthKit correlation type: several samples grouped as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKCorrelationType {
    BloodPressure,
    Food,
}

impl HKCorrelationType {
    pub fn identifier(&self) -> &'static str {
        match self {
            Self::BloodPressure => "HKCorrelationTypeIdentifierBloodPressure",
            Self::Food => "HKCorrelationTypeIdentifierFood",
        }
    }

    /// The quantity types that make up a correlation of this kind.
    pub fn component_types(&self) -> &'static [HKQuantityType] {
        match self {
            Self::BloodPressure => &[
                HKQuantityType::BloodPressureSystolic,
                HKQuantityType::BloodPressureDiastolic,
            ],
            Self::Food => &[
                HKQuantityType::DietaryEnergyConsumed,
                HKQuantityType::DietaryCarbohydrates,
            ],
        }
    }
}

/// A HealthKit document type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKDocumentType {
    Cda,
}

impl HKDocumentType {
    pub fn identifier(&self) -> &'static str {
        match self {
            Self::Cda => "HKDocumentTypeIdentifierCDA",
        }
    }
}

/// A HealthKit series type: a time-ordered stream of samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKSeriesType {
    WorkoutRoute,
    HeartbeatSeries,
}

impl HKSeriesType {
    pub fn identifier(&self) -> &'static str {
        match self {
            Self::WorkoutRoute => "HKSeriesTypeIdentifierWorkoutRoute",
            Self::HeartbeatSeries => "HKSeriesTypeIdentifierHeartbeatSeries",
        }
    }
}

/// Any object a HealthKit store can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKObjectType {
    Quantity(HKQuantityType),
    Category(HKCategoryType),
    Workout(HKWorkoutType),
    Correlation(HKCorrelationType),
    Document(HKDocumentType),
    Series(HKSeriesType),
    Characteristic(&'static str),
}

impl HKObjectType {
    pub fn identifier(&self) -> String {
        match self {
            Self::Quantity(t) => t.identifier().to_string(),
            Self::Category(t) => t.identifier().to_string(),
            Self::Workout(t) => t.identifier().to_string(),
            Self::Correlation(t) => t.identifier().to_string(),
            Self::Document(t) => t.identifier().to_string(),
            Self::Series(t) => t.identifier().to_string(),
            Self::Characteristic(name) => format!("HKCharacteristicTypeIdentifier{name}"),
        }
    }
}

/// A type a HealthKit query can return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKSampleType {
    Quantity(HKQuantityType),
    Category(HKCategoryType),
    Workout(HKWorkoutType),
    Correlation(HKCorrelationType),
    Document(HKDocumentType),
    Series(HKSeriesType),
}

impl HKSampleType {
    pub fn identifier(&self) -> String {
        HKObjectType::from(*self).identifier()
    }

    pub fn object_type(&self) -> HKObjectType {
        HKObjectType::from(*self)
    }
}

impl From<HKSampleType> for HKObjectType {
    fn from(sample: HKSampleType) -> Self {
        match sample {
            HKSampleType::Quantity(t) => Self::Quantity(t),
            HKSampleType::Category(t) => Self::Category(t),
            HKSampleType::Workout(t) => Self::Workout(t),
            HKSampleType::Correlation(t) => Self::Correlation(t),
            HKSampleType::Document(t) => Self::Document(t),
            HKSampleType::Series(t) => Self::Series(t),
        }
    }
}

/// The physical dimension a unit measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HKUnitDimension {
    Length,
    Mass,
    Energy,
    Time,
    Volume,
    Count,
    Pressure,
}

/// A HealthKit unit, with conversion inside one dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HKUnit {
    Meter,
    Kilometer,
    Mile,
    Foot,
    Inch,
    Centimeter,
    Gram,
    Kilogram,
    Pound,
    Ounce,
    Joule,
    Calorie,
    Kilocalorie,
    Second,
    Minute,
    Hour,
    Liter,
    Milliliter,
    FluidOunceUs,
    Count,
    Percent,
    MillimeterOfMercury,
    Pascal,
}

impl HKUnit {
    pub fn dimension(&self) -> HKUnitDimension {
        match self {
            Self::Meter | Self::Kilometer | Self::Mile | Self::Foot | Self::Inch
            | Self::Centimeter => HKUnitDimension::Length,
            Self::Gram | Self::Kilogram | Self::Pound | Self::Ounce => HKUnitDimension::Mass,
            Self::Joule | Self::Calorie | Self::Kilocalorie => HKUnitDimension::Energy,
            Self::Second | Self::Minute | Self::Hour => HKUnitDimension::Time,
            Self::Liter | Self::Milliliter | Self::FluidOunceUs => HKUnitDimension::Volume,
            Self::Count | Self::Percent => HKUnitDimension::Count,
            Self::MillimeterOfMercury | Self::Pascal => HKUnitDimension::Pressure,
        }
    }

    pub fn unit_string(&self) -> &'static str {
        match self {
            Self::Meter => "m",
            Self::Kilometer => "km",
            Self::Mile => "mi",
            Self::Foot => "ft",
            Self::Inch => "in",
            Self::Centimeter => "cm",
            Self::Gram => "g",
            Self::Kilogram => "kg",
            Self::Pound => "lb",
            Self::Ounce => "oz",
            Self::Joule => "J",
            Self::Calorie => "cal",
            Self::Kilocalorie => "kcal",
            Self::Second => "s",
            Self::Minute => "min",
            Self::Hour => "h",
            Self::Liter => "L",
            Self::Milliliter => "mL",
            Self::FluidOunceUs => "fl_oz",
            Self::Count => "count",
            Self::Percent => "%",
            Self::MillimeterOfMercury => "mmHg",
            Self::Pascal => "Pa",
        }
    }

    /// Value of one of this unit in the dimension's base unit
    /// (meter, gram, joule, second, liter, count, pascal).
    fn in_base_units(&self) -> f64 {
        match self {
            Self::Meter => 1.0,
            Self::Kilometer => 1_000.0,
            Self::Mile => 1_609.344,
            Self::Foot => 0.3048,
            Self::Inch => 0.0254,
            Self::Centimeter => 0.01,
            Self::Gram => 1.0,
            Self::Kilogram => 1_000.0,
            Self::Pound => 453.59237,
            Self::Ounce => 28.349523125,
            Self::Joule => 1.0,
            Self::Calorie => 4.184,
            Self::Kilocalorie => 4_184.0,
            Self::Second => 1.0,
            Self::Minute => 60.0,
            Self::Hour => 3_600.0,
            Self::Liter => 1.0,
            Self::Milliliter => 0.001,
            Self::FluidOunceUs => 0.0295735295625,
            Self::Count => 1.0,
            Self::Percent => 0.01,
            Self::MillimeterOfMercury => 133.322387415,
            Self::Pascal => 1.0,
        }
    }

    /// Convert `value` from this unit to `target`. Returns
    /// `None` when the units measure different dimensions.
    pub fn convert_to(&self, value: f64, target: HKUnit) -> Option<f64> {
        if self.dimension() != target.dimension() {
            return None;
        }
        Some(value * self.in_base_units() / target.in_base_units())
    }

    pub fn from_string(s: &str) -> Option<Self> {
        Some(match s {
            "m" => Self::Meter,
            "km" => Self::Kilometer,
            "mi" => Self::Mile,
            "ft" => Self::Foot,
            "in" => Self::Inch,
            "cm" => Self::Centimeter,
            "g" => Self::Gram,
            "kg" => Self::Kilogram,
            "lb" => Self::Pound,
            "oz" => Self::Ounce,
            "J" => Self::Joule,
            "cal" => Self::Calorie,
            "kcal" => Self::Kilocalorie,
            "s" => Self::Second,
            "min" => Self::Minute,
            "h" => Self::Hour,
            "L" => Self::Liter,
            "mL" => Self::Milliliter,
            "fl_oz" => Self::FluidOunceUs,
            "count" => Self::Count,
            "%" => Self::Percent,
            "mmHg" => Self::MillimeterOfMercury,
            "Pa" => Self::Pascal,
            _ => return None,
        })
    }
}

impl HKHealthStore {
    /// Authorization status for one object type. Quantity types
    /// read from the read/write sets; every other type reads
    /// from the per-type map, defaulting to NotDetermined.
    pub fn authorization_status_for(&self, object_type: &HKObjectType) -> HKAuthorizationStatus {
        match object_type {
            HKObjectType::Quantity(t) => {
                if self.read_authorized.contains(t) || self.write_authorized.contains(t) {
                    HKAuthorizationStatus::SharingAuthorized
                } else {
                    HKAuthorizationStatus::NotDetermined
                }
            }
            _ => self
                .type_authorizations
                .get(&object_type.identifier())
                .copied()
                .unwrap_or(HKAuthorizationStatus::NotDetermined),
        }
    }

    /// Authorize a list of object types for reading. Quantity
    /// types join the read set; the rest are recorded as
    /// authorized in the per-type map.
    pub fn request_authorization_for_types(&mut self, types: &[HKObjectType]) -> bool {
        for object_type in types {
            match object_type {
                HKObjectType::Quantity(t) => {
                    self.read_authorized.insert(*t);
                }
                _ => {
                    self.type_authorizations.insert(
                        object_type.identifier(),
                        HKAuthorizationStatus::SharingAuthorized,
                    );
                }
            }
        }
        true
    }

    /// Deny sharing for one object type.
    pub fn deny_authorization_for(&mut self, object_type: &HKObjectType) {
        match object_type {
            HKObjectType::Quantity(t) => {
                self.read_authorized.remove(t);
                self.write_authorized.remove(t);
            }
            _ => {
                self.type_authorizations.insert(
                    object_type.identifier(),
                    HKAuthorizationStatus::SharingDenied,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_type_identifiers() {
        assert_eq!(
            HKObjectType::Quantity(HKQuantityType::StepCount).identifier(),
            "HKQuantityTypeIdentifierStepCount"
        );
        assert_eq!(
            HKObjectType::Category(HKCategoryType::SleepAnalysis).identifier(),
            "HKCategoryTypeIdentifierSleepAnalysis"
        );
        assert_eq!(
            HKObjectType::Workout(HKWorkoutType::Running).identifier(),
            "HKWorkoutActivityTypeRunning"
        );
        assert_eq!(
            HKObjectType::Correlation(HKCorrelationType::BloodPressure).identifier(),
            "HKCorrelationTypeIdentifierBloodPressure"
        );
        assert_eq!(
            HKObjectType::Document(HKDocumentType::Cda).identifier(),
            "HKDocumentTypeIdentifierCDA"
        );
        assert_eq!(
            HKObjectType::Series(HKSeriesType::WorkoutRoute).identifier(),
            "HKSeriesTypeIdentifierWorkoutRoute"
        );
        assert_eq!(
            HKObjectType::Characteristic("DateOfBirth").identifier(),
            "HKCharacteristicTypeIdentifierDateOfBirth"
        );
    }

    #[test]
    fn sample_type_converts_to_object_type() {
        let sample = HKSampleType::Category(HKCategoryType::MindfulSession);
        assert_eq!(sample.object_type(), HKObjectType::Category(HKCategoryType::MindfulSession));
        assert_eq!(
            sample.identifier(),
            "HKCategoryTypeIdentifierMindfulSession"
        );
    }

    #[test]
    fn category_value_names() {
        assert_eq!(
            HKCategoryType::SleepAnalysis.value_names(),
            ["inBed", "asleep", "awake", "asleepUnspecified"]
        );
        assert_eq!(
            HKCategoryType::MenstrualFlow.value_names(),
            ["unspecified", "light", "medium", "heavy", "none"]
        );
    }

    #[test]
    fn correlation_components() {
        let components = HKCorrelationType::BloodPressure.component_types();
        assert_eq!(components.len(), 2);
        assert!(components.contains(&HKQuantityType::BloodPressureSystolic));
        assert!(components.contains(&HKQuantityType::BloodPressureDiastolic));
    }

    #[test]
    fn unit_conversions_are_exact() {
        assert_eq!(HKUnit::Kilometer.convert_to(1.0, HKUnit::Meter), Some(1_000.0));
        assert_eq!(HKUnit::Mile.convert_to(1.0, HKUnit::Meter), Some(1_609.344));
        assert_eq!(HKUnit::Pound.convert_to(1.0, HKUnit::Gram), Some(453.59237));
        assert_eq!(HKUnit::Kilocalorie.convert_to(1.0, HKUnit::Joule), Some(4_184.0));
        assert_eq!(HKUnit::Hour.convert_to(2.0, HKUnit::Minute), Some(120.0));
        assert_eq!(HKUnit::Liter.convert_to(1.0, HKUnit::Milliliter), Some(1_000.0));
        assert_eq!(
            HKUnit::MillimeterOfMercury.convert_to(120.0, HKUnit::Pascal),
            Some(120.0 * 133.322387415)
        );
        // Across dimensions: no conversion.
        assert_eq!(HKUnit::Meter.convert_to(1.0, HKUnit::Gram), None);
        assert_eq!(HKUnit::Second.convert_to(1.0, HKUnit::Meter), None);
    }

    #[test]
    fn unit_from_string_round_trip() {
        for unit in [
            HKUnit::Meter,
            HKUnit::Kilometer,
            HKUnit::Mile,
            HKUnit::Gram,
            HKUnit::Kilogram,
            HKUnit::Joule,
            HKUnit::Kilocalorie,
            HKUnit::Second,
            HKUnit::Hour,
            HKUnit::Liter,
            HKUnit::MillimeterOfMercury,
        ] {
            assert_eq!(HKUnit::from_string(unit.unit_string()), Some(unit));
        }
        assert_eq!(HKUnit::from_string("furlong"), None);
    }

    #[test]
    fn store_authorization_status_per_type() {
        let mut store = HKHealthStore::new();
        let sleep = HKObjectType::Category(HKCategoryType::SleepAnalysis);
        assert_eq!(
            store.authorization_status_for(&sleep),
            HKAuthorizationStatus::NotDetermined
        );
        store.request_authorization_for_types(&[
            sleep,
            HKObjectType::Quantity(HKQuantityType::StepCount),
        ]);
        assert_eq!(
            store.authorization_status_for(&sleep),
            HKAuthorizationStatus::SharingAuthorized
        );
        assert_eq!(
            store.authorization_status_for(&HKObjectType::Quantity(HKQuantityType::StepCount)),
            HKAuthorizationStatus::SharingAuthorized
        );
        store.deny_authorization_for(&sleep);
        assert_eq!(
            store.authorization_status_for(&sleep),
            HKAuthorizationStatus::SharingDenied
        );
        // Denying a quantity type also clears its read/write sets.
        store.deny_authorization_for(&HKObjectType::Quantity(HKQuantityType::StepCount));
        assert_eq!(
            store.authorization_status_for(&HKObjectType::Quantity(HKQuantityType::StepCount)),
            HKAuthorizationStatus::NotDetermined
        );
        assert!(!store.is_authorized(HKQuantityType::StepCount));
    }

    #[test]
    fn store_save_still_requires_write_authorization() {
        let mut store = HKHealthStore::new();
        store.request_authorization_for_types(&[
            HKObjectType::Quantity(HKQuantityType::StepCount),
        ]);
        // Read-only authorization does not allow saves.
        let sample =
            crate::HKQuantitySample::new(HKQuantityType::StepCount, 100.0, "count", 0, 60)
                .unwrap();
        assert!(matches!(
            store.save_sample(sample),
            Err(crate::HealthError::NotAuthorized(_))
        ));
    }
}
