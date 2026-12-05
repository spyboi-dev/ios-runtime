//! Health round 14: statistics aggregation over quantity
//! samples, category durations, and blood-pressure pairs.
//!
//! `HKStatisticsQuery` reduces the samples in a range to
//! one statistics object: cumulative types sum, discrete
//! types average, and both report minimum, maximum, most
//! recent, and count. Samples arrive in whatever unit
//! their source recorded, so aggregation converts every
//! sample into the query unit first and refuses samples
//! whose unit cannot convert. Range membership follows
//! the sample start time, matching the statistics
//! collections of earlier rounds.
//!
//! Category samples (sleep stages, mindful sessions)
//! aggregate by duration instead: each sample's overlap
//! with the query range counts, and overlapping samples
//! of the same category merge before summing so double
//! recording never double counts. Blood pressure is a
//! correlation: systolic and diastolic samples pair by
//! timestamp, unpaired samples are reported, and the
//! statistics average the pairs.

/// A quantity sample for aggregation.
#[derive(Debug, Clone, PartialEq)]
pub struct QuantitySample14 {
    /// Start time in seconds.
    pub start: i64,
    pub end: i64,
    pub value: f64,
    pub unit: String,
}

/// Aggregation options, mirroring `HKStatisticsOptions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatisticsOptions14 {
    pub cumulative_sum: bool,
    pub discrete_average: bool,
    pub discrete_min: bool,
    pub discrete_max: bool,
    pub most_recent: bool,
    pub duration: bool,
}

/// Aggregated statistics over a range. Fields are `None`
/// when not requested or when no sample matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Statistics14 {
    pub count: usize,
    pub sum: Option<f64>,
    pub average: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// (value, start) of the latest-starting sample.
    pub most_recent: Option<(f64, i64)>,
    /// Total seconds covered by matching samples.
    pub duration_secs: Option<f64>,
    /// Samples refused for unconvertible units.
    pub refused_units: usize,
}

/// Convert between units of one dimension. Returns
/// `None` across dimensions. Temperature is affine.
pub fn convert_unit14(value: f64, from: &str, to: &str) -> Option<f64> {
    if from == to {
        return Some(value);
    }
    // (from, to) -> (scale, offset): converted = value*scale + offset
    let table: &[(&str, &str, f64, f64)] = &[
        ("mg/dL", "mmol/L", 1.0 / 18.016, 0.0),
        ("mmol/L", "mg/dL", 18.016, 0.0),
        ("kcal", "kJ", 4.184, 0.0),
        ("kJ", "kcal", 1.0 / 4.184, 0.0),
        ("kg", "lb", 2.204_622_6, 0.0),
        ("lb", "kg", 1.0 / 2.204_622_6, 0.0),
        ("m", "cm", 100.0, 0.0),
        ("cm", "m", 0.01, 0.0),
        ("m", "km", 0.001, 0.0),
        ("km", "m", 1000.0, 0.0),
        ("degC", "degF", 1.8, 32.0),
        ("degF", "degC", 1.0 / 1.8, -32.0 / 1.8),
        ("count/min", "count/s", 1.0 / 60.0, 0.0),
        ("count/s", "count/min", 60.0, 0.0),
        ("mmHg", "kPa", 0.133_322, 0.0),
        ("kPa", "mmHg", 1.0 / 0.133_322, 0.0),
        ("s", "min", 1.0 / 60.0, 0.0),
        ("min", "s", 60.0, 0.0),
    ];
    table
        .iter()
        .find(|(f, t, _, _)| *f == from && *t == to)
        .map(|(_, _, scale, offset)| value * scale + offset)
}

/// Aggregate quantity samples whose start falls in
/// `[start, end)`, converting into `unit` first.
pub fn aggregate14(
    samples: &[QuantitySample14],
    range: (i64, i64),
    unit: &str,
    options: StatisticsOptions14,
) -> Statistics14 {
    let mut values: Vec<(f64, i64)> = Vec::new();
    let mut refused_units = 0usize;
    let mut duration_secs = 0.0f64;
    for s in samples {
        if s.start < range.0 || s.start >= range.1 {
            continue;
        }
        match convert_unit14(s.value, &s.unit, unit) {
            Some(v) => {
                values.push((v, s.start));
                duration_secs += (s.end - s.start).max(0) as f64;
            }
            None => refused_units += 1,
        }
    }
    let count = values.len();
    let sum = if options.cumulative_sum && count > 0 {
        Some(values.iter().map(|(v, _)| v).sum())
    } else {
        None
    };
    let average = if options.discrete_average && count > 0 {
        Some(values.iter().map(|(v, _)| v).sum::<f64>() / count as f64)
    } else {
        None
    };
    let min = if options.discrete_min && count > 0 {
        values.iter().map(|(v, _)| *v).reduce(f64::min)
    } else {
        None
    };
    let max = if options.discrete_max && count > 0 {
        values.iter().map(|(v, _)| *v).reduce(f64::max)
    } else {
        None
    };
    let most_recent = if options.most_recent && count > 0 {
        values.iter().max_by_key(|(_, start)| *start).copied()
    } else {
        None
    };
    Statistics14 {
        count,
        sum,
        average,
        min,
        max,
        most_recent,
        duration_secs: if options.duration && count > 0 {
            Some(duration_secs)
        } else {
            None
        },
        refused_units,
    }
}

/// A category sample (sleep stage, mindful session...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorySample14 {
    pub category: String,
    pub start: i64,
    pub end: i64,
}

/// Total duration per category inside `[start, end)`:
/// samples clip to the range, and overlapping samples of
/// one category merge so shared time counts once.
pub fn category_durations14(
    samples: &[CategorySample14],
    range: (i64, i64),
) -> Vec<(String, i64)> {
    let mut by_category: Vec<(String, Vec<(i64, i64)>)> = Vec::new();
    for s in samples {
        let lo = s.start.max(range.0);
        let hi = s.end.min(range.1);
        if hi <= lo {
            continue;
        }
        match by_category.iter_mut().find(|(c, _)| *c == s.category) {
            Some((_, spans)) => spans.push((lo, hi)),
            None => by_category.push((s.category.clone(), vec![(lo, hi)])),
        }
    }
    let mut totals: Vec<(String, i64)> = by_category
        .into_iter()
        .map(|(category, mut spans)| {
            spans.sort();
            let mut total = 0i64;
            let mut merged: Option<(i64, i64)> = None;
            for span in spans {
                match merged {
                    None => merged = Some(span),
                    Some((mlo, mhi)) => {
                        if span.0 <= mhi {
                            merged = Some((mlo, mhi.max(span.1)));
                        } else {
                            total += mhi - mlo;
                            merged = Some(span);
                        }
                    }
                }
            }
            if let Some((mlo, mhi)) = merged {
                total += mhi - mlo;
            }
            (category, total)
        })
        .collect();
    totals.sort();
    totals
}

/// Blood-pressure statistics over paired samples.
#[derive(Debug, Clone, PartialEq)]
pub struct BloodPressureStats14 {
    pub pairs: usize,
    pub average_systolic: Option<f64>,
    pub average_diastolic: Option<f64>,
    pub min_systolic: Option<f64>,
    pub max_systolic: Option<f64>,
    /// Samples with no counterpart at their timestamp.
    pub unpaired: usize,
}

/// Pair systolic and diastolic samples by identical start
/// time and average the pairs. Unpaired samples count
/// separately and never enter the averages.
pub fn blood_pressure_stats14(
    systolic: &[QuantitySample14],
    diastolic: &[QuantitySample14],
) -> BloodPressureStats14 {
    let mut pairs: Vec<(f64, f64)> = Vec::new();
    let mut used_diastolic = vec![false; diastolic.len()];
    let mut unpaired = 0usize;
    for s in systolic {
        let sys = convert_unit14(s.value, &s.unit, "mmHg");
        let partner = diastolic
            .iter()
            .enumerate()
            .find(|(i, d)| !used_diastolic[*i] && d.start == s.start);
        match (sys, partner) {
            (Some(sys_v), Some((i, d))) => {
                if let Some(dia_v) = convert_unit14(d.value, &d.unit, "mmHg") {
                    used_diastolic[i] = true;
                    pairs.push((sys_v, dia_v));
                } else {
                    unpaired += 1;
                }
            }
            _ => unpaired += 1,
        }
    }
    unpaired += used_diastolic.iter().filter(|u| !**u).count();
    let n = pairs.len();
    BloodPressureStats14 {
        pairs: n,
        average_systolic: (n > 0).then(|| pairs.iter().map(|p| p.0).sum::<f64>() / n as f64),
        average_diastolic: (n > 0).then(|| pairs.iter().map(|p| p.1).sum::<f64>() / n as f64),
        min_systolic: pairs.iter().map(|p| p.0).reduce(f64::min),
        max_systolic: pairs.iter().map(|p| p.0).reduce(f64::max),
        unpaired,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample14(start: i64, value: f64, unit: &str) -> QuantitySample14 {
        QuantitySample14 {
            start,
            end: start + 60,
            value,
            unit: unit.to_string(),
        }
    }

    fn all_options14() -> StatisticsOptions14 {
        StatisticsOptions14 {
            cumulative_sum: true,
            discrete_average: true,
            discrete_min: true,
            discrete_max: true,
            most_recent: true,
            duration: true,
        }
    }

    #[test]
    fn converts_units_within_a_dimension() {
        let glucose = convert_unit14(180.16, "mg/dL", "mmol/L").unwrap();
        assert!((glucose - 10.0).abs() < 1e-9);
        let temp = convert_unit14(100.0, "degC", "degF").unwrap();
        assert!((temp - 212.0).abs() < 1e-9);
        assert_eq!(convert_unit14(5.0, "kg", "m"), None);
        assert_eq!(convert_unit14(5.0, "kg", "kg"), Some(5.0));
    }

    #[test]
    fn aggregates_sum_average_min_max() {
        let samples = vec![
            sample14(0, 10.0, "count"),
            sample14(60, 20.0, "count"),
            sample14(120, 30.0, "count"),
        ];
        let stats = aggregate14(&samples, (0, 180), "count", all_options14());
        assert_eq!(stats.count, 3);
        assert_eq!(stats.sum, Some(60.0));
        assert_eq!(stats.average, Some(20.0));
        assert_eq!(stats.min, Some(10.0));
        assert_eq!(stats.max, Some(30.0));
        assert_eq!(stats.most_recent, Some((30.0, 120)));
        assert_eq!(stats.duration_secs, Some(180.0));
    }

    #[test]
    fn range_membership_follows_start_time() {
        let samples = vec![sample14(0, 10.0, "count"), sample14(180, 99.0, "count")];
        let stats = aggregate14(&samples, (0, 180), "count", all_options14());
        assert_eq!(stats.count, 1);
        assert_eq!(stats.sum, Some(10.0));
    }

    #[test]
    fn aggregation_converts_before_summing() {
        let samples = vec![
            sample14(0, 180.16, "mg/dL"),
            sample14(60, 5.0, "mmol/L"),
        ];
        let stats = aggregate14(&samples, (0, 120), "mmol/L", all_options14());
        assert_eq!(stats.count, 2);
        assert!((stats.sum.unwrap() - 15.0).abs() < 1e-9);
    }

    #[test]
    fn unconvertible_units_are_refused_and_counted() {
        let samples = vec![sample14(0, 70.0, "kg"), sample14(60, 10.0, "count")];
        let stats = aggregate14(&samples, (0, 120), "count", all_options14());
        assert_eq!(stats.count, 1);
        assert_eq!(stats.refused_units, 1);
    }

    #[test]
    fn unrequested_options_stay_none() {
        let samples = vec![sample14(0, 10.0, "count")];
        let options = StatisticsOptions14 {
            cumulative_sum: true,
            ..Default::default()
        };
        let stats = aggregate14(&samples, (0, 60), "count", options);
        assert_eq!(stats.sum, Some(10.0));
        assert_eq!(stats.average, None);
        assert_eq!(stats.min, None);
    }

    #[test]
    fn empty_range_yields_no_statistics() {
        let stats = aggregate14(&[], (0, 60), "count", all_options14());
        assert_eq!(stats.count, 0);
        assert_eq!(stats.sum, None);
        assert_eq!(stats.most_recent, None);
    }

    #[test]
    fn category_durations_clip_and_merge_overlaps() {
        let samples = vec![
            CategorySample14 { category: "asleep".into(), start: 0, end: 100 },
            CategorySample14 { category: "asleep".into(), start: 50, end: 150 },
            CategorySample14 { category: "awake".into(), start: 150, end: 200 },
            CategorySample14 { category: "asleep".into(), start: 300, end: 400 },
        ];
        let totals = category_durations14(&samples, (0, 200));
        assert_eq!(
            totals,
            vec![("asleep".to_string(), 150), ("awake".to_string(), 50)]
        );
    }

    #[test]
    fn category_durations_respect_range_edges() {
        let samples = vec![CategorySample14 {
            category: "rem".into(),
            start: -100,
            end: 100,
        }];
        let totals = category_durations14(&samples, (0, 50));
        assert_eq!(totals, vec![("rem".to_string(), 50)]);
    }

    #[test]
    fn blood_pressure_pairs_by_timestamp() {
        let systolic = vec![
            sample14(0, 120.0, "mmHg"),
            sample14(3600, 130.0, "mmHg"),
            sample14(7200, 999.0, "mmHg"),
        ];
        let diastolic = vec![sample14(0, 80.0, "mmHg"), sample14(3600, 85.0, "mmHg")];
        let stats = blood_pressure_stats14(&systolic, &diastolic);
        assert_eq!(stats.pairs, 2);
        assert_eq!(stats.average_systolic, Some(125.0));
        assert_eq!(stats.average_diastolic, Some(82.5));
        assert_eq!(stats.min_systolic, Some(120.0));
        assert_eq!(stats.max_systolic, Some(130.0));
        assert_eq!(stats.unpaired, 1);
    }

    #[test]
    fn blood_pressure_converts_kpa() {
        let systolic = vec![sample14(0, 16.0, "kPa")];
        let diastolic = vec![sample14(0, 10.0, "kPa")];
        let stats = blood_pressure_stats14(&systolic, &diastolic);
        assert_eq!(stats.pairs, 1);
        let avg = stats.average_systolic.unwrap();
        assert!((avg - 120.01).abs() < 0.1, "avg {avg}");
    }
}
