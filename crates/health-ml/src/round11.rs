//! Health round 11: workout-route simplification,
//! distance resampling, and elevation profiles.
//!
//! Round 8 filters raw GPS points into a
//! `FilteredRoute8` and cuts distance splits. This
//! round works on the filtered route's shape.
//! `simplify_route11` runs Douglas-Peucker
//! simplification per pause-gap segment — the
//! algorithm map renderers use to draw a route with
//! fewer points — projecting coordinates to local
//! metres so the tolerance means the same thing at any
//! latitude, and reports the worst deviation any
//! dropped point has from the simplified line.
//! `resample_route11` re-emits the route at exact
//! distance intervals with interpolated positions,
//! altitudes, and timestamps, never interpolating
//! across a pause gap. `elevation_profile11` smooths
//! altitudes with a centered moving average and
//! reports gain and loss under a hysteresis threshold,
//! plus the steepest grade on the route.

use crate::round8::{haversine8, FilteredRoute8, RoutePoint8};

const EARTH_RADIUS_M11: f64 = 6_371_000.0;

/// Project a point to local metres relative to an
/// origin (equirectangular approximation, exact enough
/// at workout scale).
fn project11(origin: &RoutePoint8, point: &RoutePoint8) -> (f64, f64) {
    let lat0 = origin.lat.to_radians();
    let x = EARTH_RADIUS_M11 * (point.lon - origin.lon).to_radians() * lat0.cos();
    let y = EARTH_RADIUS_M11 * (point.lat - origin.lat).to_radians();
    (x, y)
}

/// Perpendicular distance from `p` to the segment
/// `a`–`b` in projected metres.
fn point_segment_distance11(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 {
        let (ex, ey) = (p.0 - a.0, p.1 - a.1);
        return (ex * ex + ey * ey).sqrt();
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len_sq).clamp(0.0, 1.0);
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    let (ex, ey) = (p.0 - cx, p.1 - cy);
    (ex * ex + ey * ey).sqrt()
}

/// Douglas-Peucker over one point run. Returns the
/// kept indexes into `points`, ascending, always
/// including both endpoints. An epsilon of zero (or
/// less) keeps every point.
pub fn simplify_points11(points: &[RoutePoint8], epsilon_m: f64) -> Vec<usize> {
    if points.len() <= 2 || epsilon_m <= 0.0 {
        return (0..points.len()).collect();
    }
    let origin = points[0];
    let projected: Vec<(f64, f64)> = points.iter().map(|p| project11(&origin, p)).collect();
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    // Iterative stack of (start, end) spans.
    let mut stack: Vec<(usize, usize)> = vec![(0, points.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let mut worst_index = start;
        let mut worst_distance = 0.0f64;
        for i in (start + 1)..end {
            let d = point_segment_distance11(projected[i], projected[start], projected[end]);
            if d > worst_distance {
                worst_distance = d;
                worst_index = i;
            }
        }
        if worst_distance > epsilon_m {
            keep[worst_index] = true;
            stack.push((start, worst_index));
            stack.push((worst_index, end));
        }
    }
    (0..points.len()).filter(|&i| keep[i]).collect()
}

/// The result of simplifying a filtered route.
#[derive(Debug, Clone, PartialEq)]
pub struct SimplifiedRoute11 {
    /// Kept indexes into `FilteredRoute8::accepted`,
    /// ascending.
    pub kept_indexes: Vec<usize>,
    pub dropped: usize,
    /// Worst distance from a dropped point to the
    /// simplified polyline, metres.
    pub max_deviation_m: f64,
    pub distance_before_m: f64,
    pub distance_after_m: f64,
    /// Kept count per route segment.
    pub per_segment_kept: Vec<usize>,
}

fn polyline_distance11(points: &[RoutePoint8], indexes: &[usize]) -> f64 {
    indexes
        .windows(2)
        .map(|w| haversine8(&points[w[0]], &points[w[1]]))
        .sum()
}

/// Simplify a filtered route segment by segment, so
/// pause-gap boundaries survive simplification.
pub fn simplify_route11(route: &FilteredRoute8, epsilon_m: f64) -> SimplifiedRoute11 {
    let points = &route.accepted;
    let mut kept_indexes: Vec<usize> = Vec::new();
    let mut per_segment_kept = Vec::new();
    if route.segments.is_empty() {
        kept_indexes = simplify_points11(points, epsilon_m);
        per_segment_kept.push(kept_indexes.len());
    } else {
        for segment in &route.segments {
            let slice = &points[segment.start_index..=segment.end_index];
            let kept = simplify_points11(slice, epsilon_m);
            per_segment_kept.push(kept.len());
            kept_indexes.extend(kept.iter().map(|i| segment.start_index + i));
        }
    }
    // Worst deviation of dropped points against the
    // simplified polyline, per segment.
    let mut max_deviation = 0.0f64;
    if !points.is_empty() && kept_indexes.len() >= 2 {
        let origin = points[0];
        let projected: Vec<(f64, f64)> =
            points.iter().map(|p| project11(&origin, p)).collect();
        let kept_set: Vec<bool> = {
            let mut set = vec![false; points.len()];
            for &i in &kept_indexes {
                set[i] = true;
            }
            set
        };
        for (i, p) in projected.iter().enumerate() {
            if kept_set[i] {
                continue;
            }
            let mut best = f64::INFINITY;
            for w in kept_indexes.windows(2) {
                // Only measure against spans in the same
                // segment: a dropped point's span is the
                // kept pair bracketing it.
                if i > w[0] && i < w[1] {
                    best = point_segment_distance11(*p, projected[w[0]], projected[w[1]]);
                    break;
                }
            }
            if best.is_finite() {
                max_deviation = max_deviation.max(best);
            }
        }
    }
    let all_indexes: Vec<usize> = (0..points.len()).collect();
    SimplifiedRoute11 {
        dropped: points.len() - kept_indexes.len(),
        max_deviation_m: max_deviation,
        distance_before_m: polyline_distance11(points, &all_indexes),
        distance_after_m: polyline_distance11(points, &kept_indexes),
        per_segment_kept,
        kept_indexes,
    }
}

/// A route re-emitted at fixed distance intervals.
#[derive(Debug, Clone, PartialEq)]
pub struct ResampledRoute11 {
    pub points: Vec<RoutePoint8>,
    /// Cumulative distance of each emitted point.
    pub distances_m: Vec<f64>,
    /// Emitted count per route segment.
    pub per_segment_counts: Vec<usize>,
    pub total_distance_m: f64,
}

fn interpolate11(a: &RoutePoint8, b: &RoutePoint8, t: f64) -> RoutePoint8 {
    RoutePoint8 {
        lat: a.lat + (b.lat - a.lat) * t,
        lon: a.lon + (b.lon - a.lon) * t,
        altitude_m: a.altitude_m + (b.altitude_m - a.altitude_m) * t,
        timestamp: (a.timestamp as f64 + (b.timestamp - a.timestamp) as f64 * t).round() as i64,
        horizontal_accuracy_m: a.horizontal_accuracy_m
            + (b.horizontal_accuracy_m - a.horizontal_accuracy_m) * t,
        speed_mps: match (a.speed_mps, b.speed_mps) {
            (Some(x), Some(y)) => Some(x + (y - x) * t),
            (Some(x), None) => Some(x),
            (None, Some(y)) => Some(y),
            (None, None) => None,
        },
    }
}

fn resample_run11(
    points: &[RoutePoint8],
    interval_m: f64,
    out: &mut Vec<RoutePoint8>,
    distances: &mut Vec<f64>,
    base_distance: f64,
) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    out.push(points[0]);
    distances.push(base_distance);
    if points.len() == 1 || interval_m <= 0.0 {
        if points.len() > 1 {
            out.push(*points.last().unwrap());
            let total: f64 = points.windows(2).map(|w| haversine8(&w[0], &w[1])).sum();
            distances.push(base_distance + total);
            return total;
        }
        return 0.0;
    }
    let mut covered = 0.0f64; // distance along this run
    let mut next_mark = interval_m;
    let mut total = 0.0f64;
    for w in points.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let leg = haversine8(a, b);
        if leg <= 0.0 {
            continue;
        }
        while covered + leg >= next_mark {
            let t = (next_mark - covered) / leg;
            out.push(interpolate11(a, b, t));
            distances.push(base_distance + next_mark);
            next_mark += interval_m;
        }
        covered += leg;
        total += leg;
    }
    // Always end on the run's last point, unless the
    // last mark already landed on it.
    let last_distance = base_distance + total;
    if distances.last().map_or(true, |d| (d - last_distance).abs() > 1e-9) {
        out.push(*points.last().unwrap());
        distances.push(last_distance);
    }
    total
}

/// Re-emit a filtered route at `interval_m` spacing.
/// Each pause-gap segment resamples independently;
/// cumulative distances keep counting across segments
/// but no point is interpolated across a gap.
pub fn resample_route11(route: &FilteredRoute8, interval_m: f64) -> ResampledRoute11 {
    let mut points = Vec::new();
    let mut distances = Vec::new();
    let mut per_segment_counts = Vec::new();
    let mut base = 0.0f64;
    if route.segments.is_empty() {
        let before = points.len();
        base += resample_run11(&route.accepted, interval_m, &mut points, &mut distances, base);
        per_segment_counts.push(points.len() - before);
    } else {
        for segment in &route.segments {
            let slice = &route.accepted[segment.start_index..=segment.end_index];
            let before = points.len();
            base += resample_run11(slice, interval_m, &mut points, &mut distances, base);
            per_segment_counts.push(points.len() - before);
        }
    }
    ResampledRoute11 {
        points,
        distances_m: distances,
        per_segment_counts,
        total_distance_m: base,
    }
}

/// One smoothed elevation sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElevationSample11 {
    pub distance_m: f64,
    pub altitude_m: f64,
    pub smoothed_m: f64,
}

/// A route's elevation profile.
#[derive(Debug, Clone, PartialEq)]
pub struct ElevationProfile11 {
    pub samples: Vec<ElevationSample11>,
    pub gain_m: f64,
    pub loss_m: f64,
    pub min_m: f64,
    pub max_m: f64,
    /// Steepest grade between consecutive smoothed
    /// samples, as a signed ratio (rise over run) of
    /// the largest absolute value.
    pub steepest_grade: f64,
    /// Index into `samples` where the steepest grade
    /// segment starts.
    pub steepest_at: Option<usize>,
}

/// Build the elevation profile: altitudes smoothed by
/// a centered moving average of `window` samples (odd
/// windows center exactly; edges use the samples
/// available), gain/loss accumulated from the smoothed
/// profile with a hysteresis threshold so small
/// wiggles do not count.
pub fn elevation_profile11(
    route: &FilteredRoute8,
    window: usize,
    hysteresis_m: f64,
) -> ElevationProfile11 {
    let points = &route.accepted;
    if points.is_empty() {
        return ElevationProfile11 {
            samples: Vec::new(),
            gain_m: 0.0,
            loss_m: 0.0,
            min_m: 0.0,
            max_m: 0.0,
            steepest_grade: 0.0,
            steepest_at: None,
        };
    }
    let window = window.max(1);
    let half = window / 2;
    let mut samples = Vec::with_capacity(points.len());
    let mut distance = 0.0f64;
    for (i, point) in points.iter().enumerate() {
        if i > 0 {
            distance += haversine8(&points[i - 1], point);
        }
        let lo = i.saturating_sub(half);
        let hi = (i + half).min(points.len() - 1);
        let sum: f64 = points[lo..=hi].iter().map(|p| p.altitude_m).sum();
        let smoothed = sum / (hi - lo + 1) as f64;
        samples.push(ElevationSample11 {
            distance_m: distance,
            altitude_m: point.altitude_m,
            smoothed_m: smoothed,
        });
    }
    let mut gain = 0.0f64;
    let mut loss = 0.0f64;
    let mut reference = samples[0].smoothed_m;
    for sample in &samples[1..] {
        let delta = sample.smoothed_m - reference;
        if delta >= hysteresis_m {
            gain += delta;
            reference = sample.smoothed_m;
        } else if delta <= -hysteresis_m {
            loss += -delta;
            reference = sample.smoothed_m;
        }
    }
    let min_m = samples
        .iter()
        .map(|s| s.smoothed_m)
        .fold(f64::INFINITY, f64::min);
    let max_m = samples
        .iter()
        .map(|s| s.smoothed_m)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut steepest_grade = 0.0f64;
    let mut steepest_at = None;
    for (i, w) in samples.windows(2).enumerate() {
        let run = w[1].distance_m - w[0].distance_m;
        if run <= 0.0 {
            continue;
        }
        let grade = (w[1].smoothed_m - w[0].smoothed_m) / run;
        if grade.abs() > steepest_grade.abs() {
            steepest_grade = grade;
            steepest_at = Some(i);
        }
    }
    ElevationProfile11 {
        samples,
        gain_m: gain,
        loss_m: loss,
        min_m,
        max_m,
        steepest_grade,
        steepest_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round8::RouteSegment8;

    /// Degrees of latitude per metre, roughly.
    const DEG_PER_M: f64 = 1.0 / 111_320.0;

    fn point11(lat_m: f64, lon_m: f64, alt: f64, ts: i64) -> RoutePoint8 {
        // Longitude degrees shrink by cos(latitude);
        // scale so east metres are true metres at 37°.
        let lon_deg_per_m = DEG_PER_M / 37.0f64.to_radians().cos();
        RoutePoint8::new8(37.0 + lat_m * DEG_PER_M, -122.0 + lon_m * lon_deg_per_m, alt, ts, 5.0)
    }

    fn route11(points: Vec<RoutePoint8>, segments: Vec<RouteSegment8>) -> FilteredRoute8 {
        let total: f64 = points.windows(2).map(|w| haversine8(&w[0], &w[1])).sum();
        FilteredRoute8 {
            accepted: points,
            rejected: Vec::new(),
            total_distance_m: total,
            elevation_gain_m: 0.0,
            elevation_loss_m: 0.0,
            moving_time_s: 0.0,
            paused_time_s: 0.0,
            segments,
        }
    }

    fn segment11(start: usize, end: usize) -> RouteSegment8 {
        RouteSegment8 {
            start_index: start,
            end_index: end,
            point_count: end - start + 1,
            distance_m: 0.0,
            duration_s: 0.0,
            avg_speed_mps: 0.0,
            start_timestamp: 0,
            end_timestamp: 0,
        }
    }

    #[test]
    fn simplify_drops_collinear_points() {
        // A straight east line: every interior point is
        // on the chord.
        let points: Vec<RoutePoint8> = (0..11)
            .map(|i| point11(0.0, i as f64 * 100.0, 10.0, i * 10))
            .collect();
        let kept = simplify_points11(&points, 1.0);
        assert_eq!(kept, [0, 10]);
        // Zero epsilon keeps everything.
        assert_eq!(simplify_points11(&points, 0.0).len(), 11);
        assert_eq!(simplify_points11(&points, -5.0).len(), 11);
    }

    #[test]
    fn simplify_keeps_deviating_points() {
        // A spike 50 m north at the middle survives a
        // 10 m tolerance but not a 100 m one.
        let mut points: Vec<RoutePoint8> = (0..11)
            .map(|i| point11(0.0, i as f64 * 100.0, 10.0, i * 10))
            .collect();
        points[5] = point11(50.0, 500.0, 10.0, 50);
        let kept = simplify_points11(&points, 10.0);
        assert!(kept.contains(&5), "{kept:?}");
        assert_eq!(kept.first(), Some(&0));
        assert_eq!(kept.last(), Some(&10));
        let coarse = simplify_points11(&points, 100.0);
        assert_eq!(coarse, [0, 10]);
    }

    #[test]
    fn simplify_route_reports_deviation_and_segments() {
        // Two segments separated by a pause gap; each
        // segment's endpoints must survive.
        let mut points: Vec<RoutePoint8> = (0..6)
            .map(|i| point11(0.0, i as f64 * 100.0, 10.0, i * 10))
            .collect();
        points.extend((0..6).map(|i| point11(0.0, 600.0 + i as f64 * 100.0, 10.0, 200 + i * 10)));
        let route = route11(points, vec![segment11(0, 5), segment11(6, 11)]);
        let simplified = simplify_route11(&route, 1.0);
        assert_eq!(simplified.kept_indexes, [0, 5, 6, 11]);
        assert_eq!(simplified.per_segment_kept, [2, 2]);
        assert_eq!(simplified.dropped, 8);
        assert!(simplified.max_deviation_m < 1.0);
        assert!(
            (simplified.distance_after_m - simplified.distance_before_m).abs() < 5.0,
            "straight segments keep their distance"
        );
    }

    #[test]
    fn simplify_deviation_bounded_by_epsilon() {
        // A gentle sine wave: simplification at 5 m
        // keeps the line within 5 m of every dropped
        // point.
        let points: Vec<RoutePoint8> = (0..41)
            .map(|i| {
                let x = i as f64 * 25.0;
                let y = (x / 100.0).sin() * 20.0;
                point11(y, x, 10.0, i * 5)
            })
            .collect();
        let route = route11(points, vec![segment11(0, 40)]);
        let simplified = simplify_route11(&route, 5.0);
        assert!(simplified.dropped > 0);
        assert!(
            simplified.max_deviation_m <= 5.0 + 1e-6,
            "deviation {}",
            simplified.max_deviation_m
        );
        assert!(simplified.distance_after_m <= simplified.distance_before_m + 1e-6);
    }

    #[test]
    fn resample_emits_exact_interval_marks() {
        // 1000 m east in 100 m steps.
        let points: Vec<RoutePoint8> = (0..11)
            .map(|i| point11(0.0, i as f64 * 100.0, i as f64, i * 10))
            .collect();
        let route = route11(points, vec![segment11(0, 10)]);
        let resampled = resample_route11(&route, 250.0);
        assert_eq!(resampled.points.len(), 5);
        let marks: Vec<f64> = resampled
            .distances_m
            .iter()
            .map(|d| (d / 250.0).round() * 250.0)
            .collect();
        assert_eq!(marks, [0.0, 250.0, 500.0, 750.0, 1000.0]);
        // Altitude interpolates: at 250 m, altitude 2.5.
        assert!((resampled.points[1].altitude_m - 2.5).abs() < 0.05);
        // Timestamp interpolates: at 250 m, t=25.
        assert_eq!(resampled.points[1].timestamp, 25);
        assert!((resampled.total_distance_m - 1000.0).abs() < 2.0);
    }

    #[test]
    fn resample_never_crosses_a_pause_gap() {
        let mut points: Vec<RoutePoint8> = (0..4)
            .map(|i| point11(0.0, i as f64 * 100.0, 0.0, i * 10))
            .collect();
        // Second segment starts 500 m east after a pause.
        points.extend((0..4).map(|i| point11(0.0, 800.0 + i as f64 * 100.0, 0.0, 300 + i * 10)));
        let route = route11(points, vec![segment11(0, 3), segment11(4, 7)]);
        let resampled = resample_route11(&route, 100.0);
        assert_eq!(resampled.per_segment_counts.len(), 2);
        // No emitted point sits inside the gap (300..800
        // metres east of the origin).
        for p in &resampled.points {
            let east_m = (p.lon + 122.0) / (DEG_PER_M / 37.0f64.to_radians().cos());
            assert!(
                !(east_m > 301.0 && east_m < 799.0),
                "point at {east_m} m inside the gap"
            );
        }
        // Distances keep counting across the gap.
        let last = *resampled.distances_m.last().unwrap();
        assert!((last - 600.0).abs() < 3.0, "last distance {last}");
    }

    #[test]
    fn elevation_profile_smooths_and_accumulates() {
        // Climb 0→100 over 10 points, then descend.
        let mut points: Vec<RoutePoint8> = (0..11)
            .map(|i| point11(0.0, i as f64 * 100.0, i as f64 * 10.0, i * 10))
            .collect();
        points.extend((1..11).map(|i| {
            point11(0.0, 1000.0 + i as f64 * 100.0, 100.0 - i as f64 * 10.0, 100 + i * 10)
        }));
        let route = route11(points, vec![segment11(0, 20)]);
        let profile = elevation_profile11(&route, 1, 3.0);
        assert_eq!(profile.samples.len(), 21);
        assert!((profile.gain_m - 100.0).abs() < 1e-9);
        assert!((profile.loss_m - 100.0).abs() < 1e-9);
        assert_eq!(profile.min_m, 0.0);
        assert_eq!(profile.max_m, 100.0);
        // Grade: 10 m rise per 100 m run.
        assert!((profile.steepest_grade.abs() - 0.1).abs() < 0.01);
    }

    #[test]
    fn elevation_hysteresis_ignores_wiggles() {
        // Alternating ±1 m wiggles under a 3 m
        // hysteresis accumulate nothing.
        let points: Vec<RoutePoint8> = (0..21)
            .map(|i| {
                point11(
                    0.0,
                    i as f64 * 50.0,
                    50.0 + if i % 2 == 0 { 1.0 } else { -1.0 },
                    i * 5,
                )
            })
            .collect();
        let route = route11(points, vec![segment11(0, 20)]);
        let profile = elevation_profile11(&route, 1, 3.0);
        assert_eq!(profile.gain_m, 0.0);
        assert_eq!(profile.loss_m, 0.0);
        // Smoothing with a wide window flattens further.
        let smoothed = elevation_profile11(&route, 5, 3.0);
        assert!(smoothed.max_m - smoothed.min_m < 1.0);
    }

    #[test]
    fn empty_route_profiles_cleanly() {
        let route = route11(Vec::new(), Vec::new());
        let simplified = simplify_route11(&route, 5.0);
        assert!(simplified.kept_indexes.is_empty());
        let resampled = resample_route11(&route, 100.0);
        assert!(resampled.points.is_empty());
        let profile = elevation_profile11(&route, 3, 3.0);
        assert!(profile.samples.is_empty());
        assert_eq!(profile.steepest_at, None);
    }
}
