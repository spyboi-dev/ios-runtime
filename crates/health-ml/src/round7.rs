//! Health round 7: a real unit algebra for `HKUnit`
//! strings and quantities, with dimensional checking.
//!
//! HealthKit units are strings: `count/min`, `mg/dL`,
//! `kcal`, `mmHg`, `degC`, `m/s^2`. This round parses
//! them into units over five dimensions (length, mass,
//! time, count, temperature) with a scale to the
//! canonical unit (metre, kilogram, second, count,
//! kelvin) and, for absolute temperatures only, an
//! affine offset. The algebra then behaves like
//! HealthKit's `HKQuantity` arithmetic: conversion
//! requires matching dimensions, addition and subtraction
//! require matching dimensions (two absolute temperatures
//! subtract into a temperature difference), multiplication
//! and division combine dimensions, and comparing across
//! dimensions is an error rather than a silent number.
//!
//! Affine units (degC, degF) convert with an offset and
//! refuse to multiply, divide, or raise to a power other
//! than 1, because 20 degC times 2 is not a temperature.
//! `validate_sample_unit7` maps quantity types to the
//! dimension HealthKit expects and converts a sample
//! into a preferred unit, which is how a heart-rate
//! sample in count/min reads back in count/s.

use crate::types::HKUnit;
use crate::{HKQuantitySample, HKQuantityType};
use std::fmt;

/// Exponents over the five dimensions. Negative exponents
/// are denominator dimensions (count/min is count 1,
/// time -1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Dimension7 {
    pub length: i8,
    pub mass: i8,
    pub time: i8,
    pub count: i8,
    pub temperature: i8,
}

impl Dimension7 {
    pub const DIMENSIONLESS: Self = Self {
        length: 0,
        mass: 0,
        time: 0,
        count: 0,
        temperature: 0,
    };
    pub const LENGTH: Self = Self {
        length: 1,
        ..Self::DIMENSIONLESS
    };
    pub const MASS: Self = Self {
        mass: 1,
        ..Self::DIMENSIONLESS
    };
    pub const TIME: Self = Self {
        time: 1,
        ..Self::DIMENSIONLESS
    };
    pub const COUNT: Self = Self {
        count: 1,
        ..Self::DIMENSIONLESS
    };
    pub const TEMPERATURE: Self = Self {
        temperature: 1,
        ..Self::DIMENSIONLESS
    };
    /// kg/(m s^2).
    pub const PRESSURE: Self = Self {
        length: -1,
        mass: 1,
        time: -2,
        count: 0,
        temperature: 0,
    };
    /// kg m^2/s^2.
    pub const ENERGY: Self = Self {
        length: 2,
        mass: 1,
        time: -2,
        count: 0,
        temperature: 0,
    };

    fn add(self, other: Self) -> Self {
        Self {
            length: self.length + other.length,
            mass: self.mass + other.mass,
            time: self.time + other.time,
            count: self.count + other.count,
            temperature: self.temperature + other.temperature,
        }
    }

    fn scale(self, factor: i8) -> Self {
        Self {
            length: self.length * factor,
            mass: self.mass * factor,
            time: self.time * factor,
            count: self.count * factor,
            temperature: self.temperature * factor,
        }
    }
}

impl fmt::Display for Dimension7 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts = [
            ("m", self.length),
            ("kg", self.mass),
            ("s", self.time),
            ("count", self.count),
            ("K", self.temperature),
        ];
        let mut numerator: Vec<String> = Vec::new();
        let mut denominator: Vec<String> = Vec::new();
        for (symbol, exponent) in parts {
            match exponent.cmp(&0) {
                std::cmp::Ordering::Greater => numerator.push(if exponent == 1 {
                    symbol.to_string()
                } else {
                    format!("{symbol}^{exponent}")
                }),
                std::cmp::Ordering::Less => denominator.push(if exponent == -1 {
                    symbol.to_string()
                } else {
                    format!("{symbol}^{}", -exponent)
                }),
                std::cmp::Ordering::Equal => {}
            }
        }
        if numerator.is_empty() && denominator.is_empty() {
            return write!(f, "dimensionless");
        }
        let num = if numerator.is_empty() {
            "1".to_string()
        } else {
            numerator.join("*")
        };
        if denominator.is_empty() {
            write!(f, "{num}")
        } else {
            write!(f, "{num}/{}", denominator.join("*"))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnitError7 {
    UnknownUnit(String),
    Malformed(String),
    DimensionMismatch {
        expected: Dimension7,
        found: Dimension7,
    },
    /// An affine unit (degC, degF) was multiplied,
    /// divided, or powered.
    AffineArithmetic(String),
    /// Two absolute temperatures were added.
    AbsoluteTemperatureSum,
}

impl fmt::Display for UnitError7 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnitError7::UnknownUnit(u) => write!(f, "unknown unit: {u}"),
            UnitError7::Malformed(u) => write!(f, "malformed unit string: {u}"),
            UnitError7::DimensionMismatch { expected, found } => {
                write!(f, "dimension mismatch: expected {expected}, found {found}")
            }
            UnitError7::AffineArithmetic(u) => {
                write!(f, "affine unit {u} cannot be multiplied, divided, or powered")
            }
            UnitError7::AbsoluteTemperatureSum => {
                write!(f, "two absolute temperatures cannot be added")
            }
        }
    }
}

impl std::error::Error for UnitError7 {}

/// A parsed unit: dimension, scale to canonical, and an
/// affine offset (nonzero only for absolute temperature
/// scales). Canonical value = (value + offset) * scale
/// for affine units; value * scale otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit7 {
    pub dimension: Dimension7,
    pub scale: f64,
    pub offset: f64,
    pub symbol: String,
}

impl Unit7 {
    pub fn is_affine(&self) -> bool {
        self.offset != 0.0
    }

    fn plain(dimension: Dimension7, scale: f64, symbol: &str) -> Self {
        Self {
            dimension,
            scale,
            offset: 0.0,
            symbol: symbol.to_string(),
        }
    }

    /// Parse a HealthKit unit string: factors joined by
    /// `*` and `/`, each a base symbol with an optional
    /// `^n` exponent and an optional SI prefix.
    pub fn parse7(text: &str) -> Result<Self, UnitError7> {
        let text = text.trim();
        if text.is_empty() {
            return Err(UnitError7::Malformed(text.to_string()));
        }
        // Split into factors with their sign, on * and /.
        let mut factors: Vec<(&str, bool)> = Vec::new();
        let mut current = String::new();
        let mut denominator = false;
        let mut chars = text.chars().peekable();
        let mut pending: Vec<(String, bool)> = Vec::new();
        while let Some(c) = chars.next() {
            match c {
                '*' | '·' => {
                    pending.push((current.trim().to_string(), denominator));
                    current = String::new();
                    denominator = false;
                }
                '/' => {
                    pending.push((current.trim().to_string(), denominator));
                    current = String::new();
                    denominator = true;
                }
                _ => current.push(c),
            }
        }
        pending.push((current.trim().to_string(), denominator));
        for (factor, denom) in &pending {
            if factor.is_empty() {
                return Err(UnitError7::Malformed(text.to_string()));
            }
            factors.push((factor.as_str(), *denom));
        }
        let mut result = Unit7::plain(Dimension7::DIMENSIONLESS, 1.0, "");
        for (factor, denom) in factors {
            let (base, exponent) = match factor.split_once('^') {
                Some((base, exp)) => {
                    let exponent: i8 = exp
                        .parse()
                        .map_err(|_| UnitError7::Malformed(text.to_string()))?;
                    (base, exponent)
                }
                None => (factor, 1),
            };
            let unit = base_unit7(base)?;
            if unit.is_affine() && (pending.len() > 1 || exponent != 1 || denom) {
                return Err(UnitError7::AffineArithmetic(base.to_string()));
            }
            let signed = if denom { -exponent } else { exponent };
            result = result.combine(&unit, signed)?;
        }
        result.symbol = text.to_string();
        Ok(result)
    }

    fn combine(&self, other: &Unit7, exponent: i8) -> Result<Self, UnitError7> {
        if other.is_affine() {
            if exponent != 1 || self.dimension != Dimension7::DIMENSIONLESS || self.scale != 1.0 {
                return Err(UnitError7::AffineArithmetic(other.symbol.clone()));
            }
            return Ok(other.clone());
        }
        if self.is_affine() {
            return Err(UnitError7::AffineArithmetic(self.symbol.clone()));
        }
        Ok(Self {
            dimension: self.dimension.add(other.dimension.scale(exponent)),
            scale: self.scale * other.scale.powi(exponent as i32),
            offset: 0.0,
            symbol: format!("{}*{}", self.symbol, other.symbol),
        })
    }

    /// The canonical unit for this dimension (scale 1,
    /// no offset), e.g. count/min canonicalizes to
    /// count/s.
    pub fn canonical7(&self) -> Self {
        Self {
            dimension: self.dimension,
            scale: 1.0,
            offset: 0.0,
            symbol: self.dimension.to_string(),
        }
    }

    /// Convert a value in this unit to `target`.
    pub fn convert7(&self, value: f64, target: &Unit7) -> Result<f64, UnitError7> {
        if self.dimension != target.dimension {
            return Err(UnitError7::DimensionMismatch {
                expected: target.dimension,
                found: self.dimension,
            });
        }
        let canonical = (value + self.offset) * self.scale;
        Ok(canonical / target.scale - target.offset)
    }
}

/// Base symbols, with SI prefixes for the metric bases.
/// Scales are to metre, kilogram, second, count, kelvin.
fn base_unit7(symbol: &str) -> Result<Unit7, UnitError7> {
    let plain = Unit7::plain;
    let unit = match symbol {
        "count" => plain(Dimension7::COUNT, 1.0, symbol),
        "%" | "percent" => plain(Dimension7::DIMENSIONLESS, 0.01, symbol),
        "bpm" => plain(
            Dimension7 {
                count: 1,
                time: -1,
                ..Dimension7::DIMENSIONLESS
            },
            1.0 / 60.0,
            symbol,
        ),
        "min" => plain(Dimension7::TIME, 60.0, symbol),
        "h" | "hr" => plain(Dimension7::TIME, 3600.0, symbol),
        "d" => plain(Dimension7::TIME, 86400.0, symbol),
        "mmHg" => plain(Dimension7::PRESSURE, 133.322387415, symbol),
        "cmHg" => plain(Dimension7::PRESSURE, 1333.22387415, symbol),
        "degC" => Unit7 {
            dimension: Dimension7::TEMPERATURE,
            scale: 1.0,
            offset: 273.15,
            symbol: symbol.to_string(),
        },
        "degF" => Unit7 {
            dimension: Dimension7::TEMPERATURE,
            scale: 5.0 / 9.0,
            offset: 459.67,
            symbol: symbol.to_string(),
        },
        "K" => plain(Dimension7::TEMPERATURE, 1.0, symbol),
        "cal" => plain(Dimension7::ENERGY, 4.184, symbol),
        "L" => plain(
            Dimension7 {
                length: 3,
                ..Dimension7::DIMENSIONLESS
            },
            0.001,
            symbol,
        ),
        "dL" => plain(
            Dimension7 {
                length: 3,
                ..Dimension7::DIMENSIONLESS
            },
            0.0001,
            symbol,
        ),
        "mL" => plain(
            Dimension7 {
                length: 3,
                ..Dimension7::DIMENSIONLESS
            },
            0.000001,
            symbol,
        ),
        "mi" => plain(Dimension7::LENGTH, 1609.344, symbol),
        "ft" => plain(Dimension7::LENGTH, 0.3048, symbol),
        "in" => plain(Dimension7::LENGTH, 0.0254, symbol),
        "lb" => plain(Dimension7::MASS, 0.45359237, symbol),
        "oz" => plain(Dimension7::MASS, 0.028349523125, symbol),
        "fl_oz" => plain(
            Dimension7 {
                length: 3,
                ..Dimension7::DIMENSIONLESS
            },
            0.0000295735295625,
            symbol,
        ),
        _ => return prefixed_unit7(symbol),
    };
    Ok(unit)
}

/// SI-prefixed metric bases: m, g, s, Pa, J, W with
/// prefixes k, M, G, m, c, d, µ/u, n.
fn prefixed_unit7(symbol: &str) -> Result<Unit7, UnitError7> {
    let (dimension, base_scale, base_symbol): (Dimension7, f64, &str) = match symbol {
        "m" => (Dimension7::LENGTH, 1.0, "m"),
        "g" => (Dimension7::MASS, 0.001, "g"),
        "s" => (Dimension7::TIME, 1.0, "s"),
        "Pa" => (Dimension7::PRESSURE, 1.0, "Pa"),
        "J" => (Dimension7::ENERGY, 1.0, "J"),
        "W" => (
            Dimension7 {
                length: 2,
                mass: 1,
                time: -3,
                count: 0,
                temperature: 0,
            },
            1.0,
            "W",
        ),
        _ => {
            // Try prefix + base.
            for (prefix, factor) in [
                ("k", 1e3),
                ("M", 1e6),
                ("G", 1e9),
                ("m", 1e-3),
                ("c", 1e-2),
                ("d", 1e-1),
                ("µ", 1e-6),
                ("u", 1e-6),
                ("n", 1e-9),
            ] {
                if let Some(rest) = symbol.strip_prefix(prefix) {
                    if let Ok(base) = base_unit7(rest) {
                        return Ok(Unit7 {
                            dimension: base.dimension,
                            scale: base.scale * factor,
                            offset: 0.0,
                            symbol: symbol.to_string(),
                        });
                    }
                }
            }
            return Err(UnitError7::UnknownUnit(symbol.to_string()));
        }
    };
    let _ = base_symbol;
    Ok(Unit7::plain(dimension, base_scale, symbol))
}

/// A quantity: a value in a unit. Arithmetic checks
/// dimensions the way `HKQuantity` does.
#[derive(Debug, Clone, PartialEq)]
pub struct Quantity7 {
    pub value: f64,
    pub unit: Unit7,
}

impl Quantity7 {
    pub fn new(value: f64, unit: Unit7) -> Self {
        Self { value, unit }
    }

    pub fn parse7(value: f64, unit: &str) -> Result<Self, UnitError7> {
        Ok(Self::new(value, Unit7::parse7(unit)?))
    }

    /// The value in canonical units.
    pub fn canonical_value7(&self) -> f64 {
        (self.value + self.unit.offset) * self.unit.scale
    }

    pub fn convert_to7(&self, target: &Unit7) -> Result<Self, UnitError7> {
        Ok(Self {
            value: self.unit.convert7(self.value, target)?,
            unit: target.clone(),
        })
    }

    fn require_same_dimension(&self, other: &Quantity7) -> Result<(), UnitError7> {
        if self.unit.dimension != other.unit.dimension {
            return Err(UnitError7::DimensionMismatch {
                expected: self.unit.dimension,
                found: other.unit.dimension,
            });
        }
        Ok(())
    }

    /// Add: same dimension required; the result is in
    /// this unit. Two absolute temperatures refuse.
    /// The sum is computed in canonical units so an
    /// affine offset is applied exactly once.
    pub fn add7(&self, other: &Quantity7) -> Result<Self, UnitError7> {
        self.require_same_dimension(other)?;
        if self.unit.is_affine() && other.unit.is_affine() {
            return Err(UnitError7::AbsoluteTemperatureSum);
        }
        let canonical = self.canonical_value7() + other.canonical_value7();
        Ok(Self {
            value: canonical / self.unit.scale - self.unit.offset,
            unit: self.unit.clone(),
        })
    }

    /// Subtract: same dimension required. Subtracting two
    /// absolute temperatures yields a temperature
    /// difference (kelvin, no offset); subtracting a
    /// difference from an absolute temperature stays
    /// absolute.
    pub fn sub7(&self, other: &Quantity7) -> Result<Self, UnitError7> {
        self.require_same_dimension(other)?;
        if self.unit.is_affine() && other.unit.is_affine() {
            return Ok(Self {
                value: self.canonical_value7() - other.canonical_value7(),
                unit: Unit7::plain(Dimension7::TEMPERATURE, 1.0, "K"),
            });
        }
        let canonical = self.canonical_value7() - other.canonical_value7();
        Ok(Self {
            value: canonical / self.unit.scale - self.unit.offset,
            unit: self.unit.clone(),
        })
    }

    /// Multiply: dimensions add. Affine units refuse.
    pub fn mul7(&self, other: &Quantity7) -> Result<Self, UnitError7> {
        if self.unit.is_affine() || other.unit.is_affine() {
            let symbol = if self.unit.is_affine() {
                &self.unit.symbol
            } else {
                &other.unit.symbol
            };
            return Err(UnitError7::AffineArithmetic(symbol.clone()));
        }
        let unit = self.unit.combine(&other.unit, 1)?;
        Ok(Self {
            value: self.value * other.value,
            unit,
        })
    }

    /// Divide: dimensions subtract. Affine units refuse.
    pub fn div7(&self, other: &Quantity7) -> Result<Self, UnitError7> {
        if self.unit.is_affine() || other.unit.is_affine() {
            let symbol = if self.unit.is_affine() {
                &self.unit.symbol
            } else {
                &other.unit.symbol
            };
            return Err(UnitError7::AffineArithmetic(symbol.clone()));
        }
        let unit = self.unit.combine(&other.unit, -1)?;
        Ok(Self {
            value: self.value / other.value,
            unit,
        })
    }

    pub fn scaled7(&self, factor: f64) -> Self {
        Self {
            value: self.value * factor,
            unit: self.unit.clone(),
        }
    }

    /// Compare in canonical units; cross-dimension
    /// comparison is an error.
    pub fn compare7(&self, other: &Quantity7) -> Result<std::cmp::Ordering, UnitError7> {
        self.require_same_dimension(other)?;
        Ok(self
            .canonical_value7()
            .partial_cmp(&other.canonical_value7())
            .unwrap_or(std::cmp::Ordering::Equal))
    }
}

/// The dimension HealthKit expects for a quantity type,
/// for the types this runtime models.
pub fn expected_dimension7(quantity_type: HKQuantityType) -> Dimension7 {
    match quantity_type {
        HKQuantityType::StepCount => Dimension7::COUNT,
        HKQuantityType::HeartRate => Dimension7 {
            count: 1,
            time: -1,
            ..Dimension7::DIMENSIONLESS
        },
        HKQuantityType::ActiveEnergyBurned | HKQuantityType::DietaryEnergyConsumed => {
            Dimension7::ENERGY
        }
        HKQuantityType::DistanceWalkingRunning => Dimension7::LENGTH,
        HKQuantityType::BloodPressureSystolic | HKQuantityType::BloodPressureDiastolic => {
            Dimension7::PRESSURE
        }
        HKQuantityType::DietaryCarbohydrates => Dimension7::MASS,
    }
}

/// Validate a sample's unit against its type's expected
/// dimension and convert the value into `preferred`.
/// Returns the converted quantity; a dimension mismatch
/// (a heart rate in kg) is an error, as HealthKit
/// refuses such samples.
pub fn validate_sample_unit7(
    sample: &HKQuantitySample,
    preferred: &Unit7,
) -> Result<Quantity7, UnitError7> {
    let unit = Unit7::parse7(&sample.unit)?;
    let expected = expected_dimension7(sample.kind);
    if unit.dimension != expected {
        return Err(UnitError7::DimensionMismatch {
            expected,
            found: unit.dimension,
        });
    }
    Quantity7::new(sample.value, unit).convert_to7(preferred)
}

/// Build a quantity from a sample for algebra use.
pub fn quantity_from_sample7(sample: &HKQuantitySample) -> Result<Quantity7, UnitError7> {
    Quantity7::parse7(sample.value, &sample.unit)
}

/// The preferred unit HealthKit reports for a type, used
/// when a caller reads samples without naming a unit.
pub fn preferred_unit7(quantity_type: HKQuantityType) -> Result<Unit7, UnitError7> {
    let symbol = match quantity_type {
        HKQuantityType::StepCount => "count",
        HKQuantityType::HeartRate => "count/min",
        HKQuantityType::ActiveEnergyBurned | HKQuantityType::DietaryEnergyConsumed => "kcal",
        HKQuantityType::DistanceWalkingRunning => "m",
        HKQuantityType::BloodPressureSystolic | HKQuantityType::BloodPressureDiastolic => "mmHg",
        HKQuantityType::DietaryCarbohydrates => "g",
    };
    Unit7::parse7(symbol)
}

/// Round-trip helper: the runtime's `HKUnit` for a
/// parsed unit, when the enum has one with the same
/// dimension, scale, and offset.
pub fn hk_unit_for7(unit: &Unit7) -> Option<HKUnit> {
    let candidates = [
        HKUnit::Meter,
        HKUnit::Kilometer,
        HKUnit::Mile,
        HKUnit::Foot,
        HKUnit::Inch,
        HKUnit::Centimeter,
        HKUnit::Gram,
        HKUnit::Kilogram,
        HKUnit::Pound,
        HKUnit::Ounce,
        HKUnit::Joule,
        HKUnit::Calorie,
        HKUnit::Kilocalorie,
        HKUnit::Second,
        HKUnit::Minute,
        HKUnit::Hour,
        HKUnit::Liter,
        HKUnit::Milliliter,
        HKUnit::FluidOunceUs,
        HKUnit::Count,
        HKUnit::Percent,
        HKUnit::MillimeterOfMercury,
        HKUnit::Pascal,
    ];
    candidates.into_iter().find(|candidate| {
        Unit7::parse7(candidate.unit_string())
            .map(|parsed| {
                parsed.dimension == unit.dimension
                    && (parsed.scale - unit.scale).abs() < 1e-12
                    && parsed.offset == unit.offset
            })
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HKQuantitySample;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn parses_compound_units_with_dimensions() {
        let hr = Unit7::parse7("count/min").unwrap();
        assert_eq!(
            hr.dimension,
            Dimension7 {
                count: 1,
                time: -1,
                ..Dimension7::DIMENSIONLESS
            }
        );
        assert!(close(hr.scale, 1.0 / 60.0));
        let glucose = Unit7::parse7("mg/dL").unwrap();
        assert_eq!(glucose.dimension.mass, 1);
        assert_eq!(glucose.dimension.length, -3);
        let accel = Unit7::parse7("m/s^2").unwrap();
        assert_eq!(accel.dimension.time, -2);
        let area = Unit7::parse7("m^2").unwrap();
        assert_eq!(area.dimension.length, 2);
        assert!(Unit7::parse7("furlong").is_err());
        assert!(Unit7::parse7("m//s").is_err());
        assert!(Unit7::parse7("").is_err());
    }

    #[test]
    fn converts_between_units() {
        let bpm = Quantity7::parse7(120.0, "count/min").unwrap();
        let per_second = bpm.convert_to7(&Unit7::parse7("count/s").unwrap()).unwrap();
        assert!(close(per_second.value, 2.0));
        let kcal = Quantity7::parse7(100.0, "kcal").unwrap();
        let kj = kcal.convert_to7(&Unit7::parse7("kJ").unwrap()).unwrap();
        assert!(close(kj.value, 418.4));
        let mmhg = Quantity7::parse7(120.0, "mmHg").unwrap();
        let kpa = mmhg.convert_to7(&Unit7::parse7("kPa").unwrap()).unwrap();
        assert!((kpa.value - 15.9987).abs() < 1e-3);
        let km = Quantity7::parse7(5.0, "km").unwrap();
        assert!(close(km.convert_to7(&Unit7::parse7("m").unwrap()).unwrap().value, 5000.0));
        let wrong = Quantity7::parse7(1.0, "kg").unwrap();
        assert!(matches!(
            wrong.convert_to7(&Unit7::parse7("m").unwrap()),
            Err(UnitError7::DimensionMismatch { .. })
        ));
    }

    #[test]
    fn temperature_offsets_convert_and_subtract() {
        let c = Quantity7::parse7(37.0, "degC").unwrap();
        let f = c.convert_to7(&Unit7::parse7("degF").unwrap()).unwrap();
        assert!((f.value - 98.6).abs() < 1e-6);
        let k = c.convert_to7(&Unit7::parse7("K").unwrap()).unwrap();
        assert!(close(k.value, 310.15));
        // Two absolutes subtract into a difference.
        let other = Quantity7::parse7(20.0, "degC").unwrap();
        let diff = c.sub7(&other).unwrap();
        assert!(close(diff.value, 17.0));
        assert_eq!(diff.unit.symbol, "K");
        // Adding two absolutes is refused.
        assert_eq!(c.add7(&other), Err(UnitError7::AbsoluteTemperatureSum));
        // Affine multiplication is refused, in parse and
        // in arithmetic.
        assert!(Unit7::parse7("degC*s").is_err());
        let seconds = Quantity7::parse7(2.0, "s").unwrap();
        assert!(matches!(
            c.mul7(&seconds),
            Err(UnitError7::AffineArithmetic(_))
        ));
        // Absolute minus difference stays absolute.
        let cooled = c.sub7(&Quantity7::parse7(2.0, "K").unwrap()).unwrap();
        assert!(close(cooled.value, 35.0));
        assert_eq!(cooled.unit.symbol, "degC");
    }

    #[test]
    fn arithmetic_combines_dimensions() {
        let distance = Quantity7::parse7(100.0, "m").unwrap();
        let time = Quantity7::parse7(20.0, "s").unwrap();
        let speed = distance.div7(&time).unwrap();
        assert!(close(speed.value, 5.0));
        assert_eq!(
            speed.unit.dimension,
            Dimension7 {
                length: 1,
                time: -1,
                ..Dimension7::DIMENSIONLESS
            }
        );
        let total = distance.add7(&Quantity7::parse7(1.0, "km").unwrap()).unwrap();
        assert!(close(total.value, 1100.0));
        assert!(matches!(
            distance.add7(&time),
            Err(UnitError7::DimensionMismatch { .. })
        ));
        let product = speed.mul7(&time).unwrap();
        assert_eq!(product.unit.dimension, Dimension7::LENGTH);
        assert!(close(product.canonical_value7(), 100.0));
        let scaled = distance.scaled7(2.5);
        assert!(close(scaled.value, 250.0));
    }

    #[test]
    fn comparisons_are_dimension_checked() {
        let a = Quantity7::parse7(1.0, "km").unwrap();
        let b = Quantity7::parse7(500.0, "m").unwrap();
        assert_eq!(a.compare7(&b).unwrap(), std::cmp::Ordering::Greater);
        assert_eq!(b.compare7(&a).unwrap(), std::cmp::Ordering::Less);
        let same = Quantity7::parse7(1000.0, "m").unwrap();
        assert_eq!(a.compare7(&same).unwrap(), std::cmp::Ordering::Equal);
        let mass = Quantity7::parse7(1.0, "kg").unwrap();
        assert!(a.compare7(&mass).is_err());
    }

    #[test]
    fn sample_units_validate_against_type() {
        let sample = HKQuantitySample::new(HKQuantityType::HeartRate, 120.0, "count/min", 0, 60)
            .unwrap();
        let preferred = preferred_unit7(HKQuantityType::HeartRate).unwrap();
        let converted = validate_sample_unit7(&sample, &preferred).unwrap();
        assert!(close(converted.value, 120.0));
        let per_second = Unit7::parse7("count/s").unwrap();
        assert!(close(validate_sample_unit7(&sample, &per_second).unwrap().value, 2.0));

        let bad = HKQuantitySample::new(HKQuantityType::HeartRate, 70.0, "kg", 0, 60).unwrap();
        assert!(matches!(
            validate_sample_unit7(&bad, &preferred),
            Err(UnitError7::DimensionMismatch { .. })
        ));

        let distance =
            HKQuantitySample::new(HKQuantityType::DistanceWalkingRunning, 1.0, "mi", 0, 60)
                .unwrap();
        let metres = validate_sample_unit7(
            &distance,
            &preferred_unit7(HKQuantityType::DistanceWalkingRunning).unwrap(),
        )
        .unwrap();
        assert!(close(metres.value, 1609.344));

        let pressure =
            HKQuantitySample::new(HKQuantityType::BloodPressureSystolic, 16.0, "kPa", 0, 60)
                .unwrap();
        let mmhg = validate_sample_unit7(
            &pressure,
            &preferred_unit7(HKQuantityType::BloodPressureSystolic).unwrap(),
        )
        .unwrap();
        assert!((mmhg.value - 120.0).abs() < 0.1);
    }

    #[test]
    fn hk_units_round_trip_through_the_algebra() {
        for unit in [
            HKUnit::Kilocalorie,
            HKUnit::MillimeterOfMercury,
            HKUnit::Kilometer,
            HKUnit::Liter,
            HKUnit::Count,
        ] {
            let parsed = Unit7::parse7(unit.unit_string()).unwrap();
            assert_eq!(hk_unit_for7(&parsed), Some(unit));
            let sample = HKQuantitySample::new(HKQuantityType::StepCount, 3.0, unit.unit_string(), 0, 1)
                .unwrap();
            assert!(close(quantity_from_sample7(&sample).unwrap().value, 3.0));
        }
        // Percent is dimensionless in the algebra.
        let percent = Unit7::parse7("%").unwrap();
        assert_eq!(percent.dimension, Dimension7::DIMENSIONLESS);
        assert!(close(percent.scale, 0.01));
        assert_eq!(hk_unit_for7(&percent), Some(HKUnit::Percent));
    }
}
