//! Health round 8: workout route point filtering.
//!
//! Round 2 measures a route's distance from raw
//! latitude/longitude points. A real GPS stream is
//! dirtier: points with poor horizontal accuracy,
//! duplicate or out-of-order timestamps, teleports
//! where the fix jumps away and back, pauses where the
//! athlete stopped, and altitude jitter that would
//! inflate elevation gain. `filter_route8` cleans the
//! stream the way HealthKit route consumers do:
//!
//! - Accuracy gate: negative accuracy, or accuracy over
//!   the threshold (65 m by default), is rejected.
//! - Timestamp gate: a point at or before the last
//!   accepted timestamp is rejected as duplicate or
//!   out of order.
//! - Teleport gate: implied speed over the limit
//!   (15 m/s by default, a running ceiling) marks a
//!   suspect point. Lookahead decides: if the next
//!   point returns near the last accepted position, the
//!   suspect jumped away and back and is rejected; if
//!   the next point continues from the suspect, the
//!   jump was sustained (GPS reacquired after a tunnel
//!   or pause) and the suspect starts a new segment
//!   instead. An unconfirmed final teleport is
//!   rejected.
//! - Pause detection: a gap over the pause threshold
//!   (30 s by default) splits segments; gap time counts
//!   as paused, never as moving, and distance across a
//!   segment boundary is not counted.
//! - Smoothing: a 3-point moving average over each
//!   segment's coordinates, endpoints preserved, so a
//!   single noisy fix is pulled toward its neighbours
//!   without shortening the route's ends.
//! - Elevation: gain and loss accumulate only changes
//!   beyond a hysteresis threshold (3 m by default)
//!   from the last counted elevation, per segment.
//!
//! `split_route8` cuts a filtered route into
//! distance-interval splits (per kilometre, say) with
//! split times interpolated inside the leg that crosses
//! each boundary, on the moving-time clock so pauses
//! do not inflate split pace.

/// One raw GPS route point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoutePoint8 {
    pub lat: f64,
    pub lon: f64,
    pub altitude_m: f64,
    /// Seconds since 1970.
    pub timestamp: i64,
    pub horizontal_accuracy_m: f64,
    /// Device-reported speed, when present. Filtering
    /// uses implied speed between points; the reported
    /// value is carried through untouched.
    pub speed_mps: Option<f64>,
}

impl RoutePoint8 {
    pub fn new8(
        lat: f64,
        lon: f64,
        altitude_m: f64,
        timestamp: i64,
        horizontal_accuracy_m: f64,
    ) -> Self {
        Self {
            lat,
            lon,
            altitude_m,
            timestamp,
            horizontal_accuracy_m,
            speed_mps: None,
        }
    }

    pub fn with_speed8(mut self, speed_mps: f64) -> Self {
        self.speed_mps = Some(speed_mps);
        self
    }
}

/// Filtering thresholds. Defaults are the running
/// values from the module docs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FilterConfig8 {
    pub max_accuracy_m: f64,
    pub max_speed_mps: f64,
    pub elevation_hysteresis_m: f64,
    pub pause_gap_s: i64,
    pub smoothing: bool,
}

impl Default for FilterConfig8 {
    fn default() -> Self {
        Self {
            max_accuracy_m: 65.0,
            max_speed_mps: 15.0,
            elevation_hysteresis_m: 3.0,
            pause_gap_s: 30,
            smoothing: true,
        }
    }
}

/// Why a point was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason8 {
    /// Accuracy over the configured threshold.
    PoorAccuracy,
    /// Negative accuracy is not a real fix.
    NegativeAccuracy,
    /// Same timestamp as the last accepted point.
    DuplicateTimestamp,
    /// Timestamp before the last accepted point.
    OutOfOrderTimestamp,
    /// Implied speed over the limit and the stream did
    /// not sustain the jump.
    TeleportOutlier,
    /// Non-finite or out-of-range coordinate/altitude.
    InvalidCoordinate,
}

/// One continuous stretch of accepted points.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteSegment8 {
    /// Indices into `FilteredRoute8::accepted`.
    pub start_index: usize,
    pub end_index: usize,
    pub point_count: usize,
    pub distance_m: f64,
    pub duration_s: f64,
    pub avg_speed_mps: f64,
    pub start_timestamp: i64,
    pub end_timestamp: i64,
}

/// A filtered route: smoothed accepted points, the
/// rejections with their input indices, and the totals
/// computed from the smoothed points.
#[derive(Debug, Clone, PartialEq)]
pub struct FilteredRoute8 {
    pub accepted: Vec<RoutePoint8>,
    pub rejected: Vec<(usize, RejectReason8)>,
    pub total_distance_m: f64,
    pub elevation_gain_m: f64,
    pub elevation_loss_m: f64,
    pub moving_time_s: f64,
    pub paused_time_s: f64,
    pub segments: Vec<RouteSegment8>,
}

const EARTH_RADIUS_M: f64 = 6_371_000.0;

/// Great-circle distance between two points, metres.
pub fn haversine8(a: &RoutePoint8, b: &RoutePoint8) -> f64 {
    let (lat1, lon1) = (a.lat.to_radians(), a.lon.to_radians());
    let (lat2, lon2) = (b.lat.to_radians(), b.lon.to_radians());
    let dlat = lat2 - lat1;
    let dlon = lon2 - lon1;
    let h = (dlat / 2.0).sin().powi(2)
        + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

fn valid_coordinate8(point: &RoutePoint8) -> bool {
    point.lat.is_finite()
        && point.lon.is_finite()
        && point.altitude_m.is_finite()
        && (-90.0..=90.0).contains(&point.lat)
        && (-180.0..=180.0).contains(&point.lon)
}

fn implied_speed8(from: &RoutePoint8, to: &RoutePoint8) -> f64 {
    let dt = (to.timestamp - from.timestamp) as f64;
    if dt <= 0.0 {
        return f64::INFINITY;
    }
    haversine8(from, to) / dt
}

/// The next point after `index` that could confirm or
/// refute a teleport: valid coordinates, acceptable
/// accuracy, and a later timestamp than `after_ts`.
fn next_confirming8<'a>(
    points: &'a [RoutePoint8],
    index: usize,
    after_ts: i64,
    config: &FilterConfig8,
) -> Option<&'a RoutePoint8> {
    points[index + 1..].iter().find(|p| {
        valid_coordinate8(p)
            && p.horizontal_accuracy_m >= 0.0
            && p.horizontal_accuracy_m <= config.max_accuracy_m
            && p.timestamp > after_ts
    })
}

/// Filter a raw point stream into a clean route. See
/// the module docs for each gate.
pub fn filter_route8(points: &[RoutePoint8], config: &FilterConfig8) -> FilteredRoute8 {
    let mut rejected: Vec<(usize, RejectReason8)> = Vec::new();
    // Accepted points grouped into segments (raw
    // coordinates; smoothing happens after gating).
    let mut raw_segments: Vec<Vec<RoutePoint8>> = Vec::new();
    let mut paused_time_s = 0.0f64;

    let last_accepted = |segments: &Vec<Vec<RoutePoint8>>| {
        segments.last().and_then(|s| s.last()).copied()
    };

    for (index, point) in points.iter().enumerate() {
        if !valid_coordinate8(point) {
            rejected.push((index, RejectReason8::InvalidCoordinate));
            continue;
        }
        if !point.horizontal_accuracy_m.is_finite() || point.horizontal_accuracy_m < 0.0 {
            rejected.push((index, RejectReason8::NegativeAccuracy));
            continue;
        }
        if point.horizontal_accuracy_m > config.max_accuracy_m {
            rejected.push((index, RejectReason8::PoorAccuracy));
            continue;
        }
        let Some(last) = last_accepted(&raw_segments) else {
            raw_segments.push(vec![*point]);
            continue;
        };
        if point.timestamp == last.timestamp {
            rejected.push((index, RejectReason8::DuplicateTimestamp));
            continue;
        }
        if point.timestamp < last.timestamp {
            rejected.push((index, RejectReason8::OutOfOrderTimestamp));
            continue;
        }
        let dt = point.timestamp - last.timestamp;
        if implied_speed8(&last, point) > config.max_speed_mps {
            // Teleport suspect: sustained only when the
            // next confirming point continues from the
            // suspect at a plausible speed while staying
            // implausible from the last accepted point.
            let sustained = next_confirming8(points, index, point.timestamp, config)
                .map_or(false, |next| {
                    implied_speed8(point, next) <= config.max_speed_mps
                        && implied_speed8(&last, next) > config.max_speed_mps
                });
            if sustained {
                paused_time_s += dt as f64;
                raw_segments.push(vec![*point]);
            } else {
                rejected.push((index, RejectReason8::TeleportOutlier));
            }
            continue;
        }
        if dt > config.pause_gap_s {
            paused_time_s += dt as f64;
            raw_segments.push(vec![*point]);
        } else if let Some(segment) = raw_segments.last_mut() {
            segment.push(*point);
        }
    }

    // Smooth each segment (3-point moving average,
    // endpoints preserved), then flatten and measure.
    let mut accepted: Vec<RoutePoint8> = Vec::new();
    let mut segments: Vec<RouteSegment8> = Vec::new();
    let mut total_distance_m = 0.0;
    let mut elevation_gain_m = 0.0;
    let mut elevation_loss_m = 0.0;
    let mut moving_time_s = 0.0;

    for raw in &raw_segments {
        let smoothed: Vec<RoutePoint8> = if config.smoothing && raw.len() >= 3 {
            raw.iter()
                .enumerate()
                .map(|(i, p)| {
                    if i == 0 || i == raw.len() - 1 {
                        *p
                    } else {
                        let mut out = *p;
                        out.lat = (raw[i - 1].lat + raw[i].lat + raw[i + 1].lat) / 3.0;
                        out.lon = (raw[i - 1].lon + raw[i].lon + raw[i + 1].lon) / 3.0;
                        out
                    }
                })
                .collect()
        } else {
            raw.clone()
        };
        let start_index = accepted.len();
        let distance: f64 = smoothed.windows(2).map(|w| haversine8(&w[0], &w[1])).sum();
        let duration = match (smoothed.first(), smoothed.last()) {
            (Some(first), Some(last)) => (last.timestamp - first.timestamp) as f64,
            _ => 0.0,
        };
        // Elevation with hysteresis, anchored per segment.
        if let Some(first) = smoothed.first() {
            let mut counted = first.altitude_m;
            for p in &smoothed[1..] {
                let diff = p.altitude_m - counted;
                if diff >= config.elevation_hysteresis_m {
                    elevation_gain_m += diff;
                    counted = p.altitude_m;
                } else if diff <= -config.elevation_hysteresis_m {
                    elevation_loss_m += -diff;
                    counted = p.altitude_m;
                }
            }
        }
        total_distance_m += distance;
        moving_time_s += duration;
        segments.push(RouteSegment8 {
            start_index,
            end_index: start_index + smoothed.len() - 1,
            point_count: smoothed.len(),
            distance_m: distance,
            duration_s: duration,
            avg_speed_mps: if duration > 0.0 {
                distance / duration
            } else {
                0.0
            },
            start_timestamp: smoothed.first().map_or(0, |p| p.timestamp),
            end_timestamp: smoothed.last().map_or(0, |p| p.timestamp),
        });
        accepted.extend(smoothed);
    }

    FilteredRoute8 {
        accepted,
        rejected,
        total_distance_m,
        elevation_gain_m,
        elevation_loss_m,
        moving_time_s,
        paused_time_s,
        segments,
    }
}

/// One distance-interval split of a route.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteSplit8 {
    /// 1-based split number.
    pub index: usize,
    /// Cumulative distance at the split's end.
    pub end_distance_m: f64,
    pub split_distance_m: f64,
    /// Moving seconds for this split (pauses excluded).
    pub duration_s: f64,
    pub avg_speed_mps: f64,
    /// Moving-time clock at the split's end, seconds
    /// from the route's first point.
    pub end_moving_time_s: f64,
}

/// Cut a filtered route into splits of `interval_m`
/// metres. A boundary inside a leg interpolates the
/// split time linearly by distance along that leg. A
/// trailing partial split is included when any
/// distance remains. A non-positive or non-finite
/// interval yields no splits.
pub fn split_route8(route: &FilteredRoute8, interval_m: f64) -> Vec<RouteSplit8> {
    if !interval_m.is_finite() || interval_m <= 0.0 || route.accepted.len() < 2 {
        return Vec::new();
    }
    let mut splits = Vec::new();
    let mut cumulative = 0.0;
    let mut clock = 0.0;
    let mut boundary = interval_m;
    let mut split_start_clock = 0.0;
    let mut split_start_distance = 0.0;

    for segment in &route.segments {
        for i in segment.start_index..segment.end_index {
            let from = &route.accepted[i];
            let to = &route.accepted[i + 1];
            let leg = haversine8(from, to);
            let dt = (to.timestamp - from.timestamp) as f64;
            if leg > 0.0 {
                while boundary <= cumulative + leg {
                    let fraction = (boundary - cumulative) / leg;
                    let end_clock = clock + fraction * dt;
                    let duration = end_clock - split_start_clock;
                    let distance = boundary - split_start_distance;
                    splits.push(RouteSplit8 {
                        index: splits.len() + 1,
                        end_distance_m: boundary,
                        split_distance_m: distance,
                        duration_s: duration,
                        avg_speed_mps: if duration > 0.0 {
                            distance / duration
                        } else {
                            0.0
                        },
                        end_moving_time_s: end_clock,
                    });
                    split_start_clock = end_clock;
                    split_start_distance = boundary;
                    boundary += interval_m;
                }
            }
            cumulative += leg;
            clock += dt;
        }
    }
    if cumulative - split_start_distance > 1e-9 {
        let duration = clock - split_start_clock;
        let distance = cumulative - split_start_distance;
        splits.push(RouteSplit8 {
            index: splits.len() + 1,
            end_distance_m: cumulative,
            split_distance_m: distance,
            duration_s: duration,
            avg_speed_mps: if duration > 0.0 {
                distance / duration
            } else {
                0.0
            },
            end_moving_time_s: clock,
        });
    }
    splits
}

#[cfg(test)]
mod tests {
    use super::*;

    // Equator fixtures: 0.001 degrees of longitude at
    // R = 6,371,000 m is 111.19 m. Ten-second legs run
    // at 11.1 m/s, inside the 15 m/s running ceiling.
    const LEG_M: f64 = 111.1949;

    fn point(lon: f64, altitude_m: f64, timestamp: i64) -> RoutePoint8 {
        RoutePoint8::new8(0.0, lon, altitude_m, timestamp, 5.0)
    }

    fn straight(count: usize) -> Vec<RoutePoint8> {
        (0..count)
            .map(|i| point(i as f64 * 0.001, 10.0, i as i64 * 10))
            .collect()
    }

    #[test]
    fn clean_route_measures_distance_and_moving_time() {
        let route = filter_route8(&straight(5), &FilterConfig8::default());
        assert_eq!(route.accepted.len(), 5);
        assert!(route.rejected.is_empty());
        assert!((route.total_distance_m - 4.0 * LEG_M).abs() < 0.05);
        assert_eq!(route.moving_time_s, 40.0);
        assert_eq!(route.paused_time_s, 0.0);
        assert_eq!(route.segments.len(), 1);
        assert!((route.segments[0].avg_speed_mps - LEG_M / 10.0).abs() < 0.01);
        assert_eq!(route.elevation_gain_m, 0.0);
    }

    #[test]
    fn accuracy_gate_rejects_poor_and_negative() {
        let mut points = straight(4);
        points[1].horizontal_accuracy_m = 100.0;
        points[2].horizontal_accuracy_m = -1.0;
        let route = filter_route8(&points, &FilterConfig8::default());
        assert_eq!(route.accepted.len(), 2);
        assert_eq!(
            route.rejected,
            vec![
                (1, RejectReason8::PoorAccuracy),
                (2, RejectReason8::NegativeAccuracy),
            ]
        );
        // The surviving leg spans two fixture steps.
        assert!((route.total_distance_m - 3.0 * LEG_M).abs() < 0.05);
    }

    #[test]
    fn timestamp_gate_rejects_duplicate_and_out_of_order() {
        let points = vec![
            point(0.000, 10.0, 0),
            point(0.001, 10.0, 10),
            point(0.002, 10.0, 10),
            point(0.003, 10.0, 5),
            point(0.002, 10.0, 20),
        ];
        let route = filter_route8(&points, &FilterConfig8::default());
        assert_eq!(route.accepted.len(), 3);
        assert_eq!(
            route.rejected,
            vec![
                (2, RejectReason8::DuplicateTimestamp),
                (3, RejectReason8::OutOfOrderTimestamp),
            ]
        );
        assert!((route.total_distance_m - 2.0 * LEG_M).abs() < 0.05);
    }

    #[test]
    fn teleport_away_and_back_is_rejected() {
        let mut points = straight(5);
        // One fix teleports 0.05 degrees away, then the
        // stream returns to the real track.
        points[2] = point(0.052, 10.0, 20);
        let route = filter_route8(&points, &FilterConfig8::default());
        assert_eq!(route.rejected, vec![(2, RejectReason8::TeleportOutlier)]);
        assert_eq!(route.accepted.len(), 4);
        assert_eq!(route.segments.len(), 1);
        // Accepted track: 0, 0.001, 0.003, 0.004 — the
        // full 0.004-degree span, four fixture legs.
        assert!((route.total_distance_m - 4.0 * LEG_M).abs() < 0.05);
    }

    #[test]
    fn sustained_jump_starts_a_new_segment() {
        let points = vec![
            point(0.000, 10.0, 0),
            point(0.001, 10.0, 10),
            point(0.002, 10.0, 20),
            // Reacquired 0.05 degrees east, then continues.
            point(0.052, 10.0, 30),
            point(0.053, 10.0, 40),
            point(0.054, 10.0, 50),
        ];
        let route = filter_route8(&points, &FilterConfig8::default());
        assert!(route.rejected.is_empty());
        assert_eq!(route.segments.len(), 2);
        // Distance counts within segments only: 2 + 2 legs.
        assert!((route.total_distance_m - 4.0 * LEG_M).abs() < 0.05);
        assert_eq!(route.moving_time_s, 40.0);
        assert_eq!(route.paused_time_s, 10.0);
        assert_eq!(route.segments[1].point_count, 3);
    }

    #[test]
    fn unconfirmed_final_teleport_is_rejected() {
        let mut points = straight(3);
        points.push(point(0.050, 10.0, 30));
        let route = filter_route8(&points, &FilterConfig8::default());
        assert_eq!(route.rejected, vec![(3, RejectReason8::TeleportOutlier)]);
        assert_eq!(route.accepted.len(), 3);
    }

    #[test]
    fn smoothing_pulls_a_spike_and_preserves_endpoints() {
        let mut points = straight(5);
        points[2].lat = 0.0005; // one fix ~56 m north
        let route = filter_route8(&points, &FilterConfig8::default());
        assert_eq!(route.accepted.len(), 5);
        assert_eq!(route.accepted[0].lat, 0.0);
        assert_eq!(route.accepted[4].lat, 0.0);
        // Interior points average with neighbours: the
        // spike drops to a third of its offset, and its
        // neighbours rise by a third of it.
        assert!((route.accepted[2].lat - 0.0005 / 3.0).abs() < 1e-9);
        assert!((route.accepted[1].lat - 0.0005 / 3.0).abs() < 1e-9);
        assert!((route.accepted[3].lat - 0.0005 / 3.0).abs() < 1e-9);

        let unsmoothed = filter_route8(
            &points,
            &FilterConfig8 {
                smoothing: false,
                ..FilterConfig8::default()
            },
        );
        assert_eq!(unsmoothed.accepted[2].lat, 0.0005);
        assert!(unsmoothed.total_distance_m > route.total_distance_m);
    }

    #[test]
    fn elevation_hysteresis_ignores_jitter_and_counts_climbs() {
        let altitudes = [10.0, 11.0, 10.0, 12.0, 20.0, 21.0, 15.0, 14.0];
        let points: Vec<RoutePoint8> = altitudes
            .iter()
            .enumerate()
            .map(|(i, alt)| point(i as f64 * 0.001, *alt, i as i64 * 10))
            .collect();
        let route = filter_route8(&points, &FilterConfig8::default());
        // Counted elevation anchors at 10: wiggles within
        // 3 m never count, 20 counts +10, then 15 counts
        // -5 from the 20 anchor.
        assert_eq!(route.elevation_gain_m, 10.0);
        assert_eq!(route.elevation_loss_m, 5.0);
    }

    #[test]
    fn pause_gap_splits_segments_and_counts_paused_time() {
        let points = vec![
            point(0.000, 10.0, 0),
            point(0.001, 10.0, 10),
            point(0.002, 10.0, 20),
            // 120 s stopped, resuming where the run left off.
            point(0.003, 10.0, 140),
            point(0.004, 10.0, 150),
        ];
        let route = filter_route8(&points, &FilterConfig8::default());
        assert_eq!(route.segments.len(), 2);
        assert_eq!(route.paused_time_s, 120.0);
        assert_eq!(route.moving_time_s, 30.0);
        // The leg across the pause is not counted.
        assert!((route.total_distance_m - 3.0 * LEG_M).abs() < 0.05);
        assert_eq!(route.segments[0].duration_s, 20.0);
        assert_eq!(route.segments[1].duration_s, 10.0);
    }

    #[test]
    fn splits_interpolate_boundary_times() {
        // Ten fixture legs: 1111.9 m over 100 moving
        // seconds. A 1000 m split lands inside leg 9
        // (888.8 m at 80 s, 1000.8 m at 90 s).
        let route = filter_route8(&straight(11), &FilterConfig8::default());
        let splits = split_route8(&route, 1000.0);
        assert_eq!(splits.len(), 2);
        let first = &splits[0];
        assert_eq!(first.index, 1);
        assert_eq!(first.end_distance_m, 1000.0);
        let expected_time = 80.0 + (1000.0 - 8.0 * LEG_M) / LEG_M * 10.0;
        assert!((first.end_moving_time_s - expected_time).abs() < 0.05);
        assert!((first.avg_speed_mps - LEG_M / 10.0).abs() < 0.01);
        let partial = &splits[1];
        assert!((partial.split_distance_m - (10.0 * LEG_M - 1000.0)).abs() < 0.05);
        assert!((partial.end_moving_time_s - 100.0).abs() < 1e-9);
        assert!(split_route8(&route, 0.0).is_empty());
        assert!(split_route8(&route, f64::NAN).is_empty());
    }

    #[test]
    fn empty_and_single_point_routes_are_safe() {
        let empty = filter_route8(&[], &FilterConfig8::default());
        assert!(empty.accepted.is_empty());
        assert_eq!(empty.total_distance_m, 0.0);
        assert!(split_route8(&empty, 1000.0).is_empty());

        let single = filter_route8(&[point(0.0, 10.0, 0)], &FilterConfig8::default());
        assert_eq!(single.accepted.len(), 1);
        assert_eq!(single.segments.len(), 1);
        assert_eq!(single.segments[0].avg_speed_mps, 0.0);
        assert!(split_route8(&single, 1000.0).is_empty());

        let invalid = filter_route8(
            &[RoutePoint8::new8(91.0, 0.0, 10.0, 0, 5.0)],
            &FilterConfig8::default(),
        );
        assert_eq!(invalid.rejected, vec![(0, RejectReason8::InvalidCoordinate)]);
    }
}
