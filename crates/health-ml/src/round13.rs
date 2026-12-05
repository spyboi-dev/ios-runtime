//! Health round 13: workout route stitching.
//!
//! A workout's route arrives as location samples that
//! pause and resume: tunnels, indoor stretches, and GPS
//! dropouts split one run into segments. `HKWorkoutRoute`
//! consumers need the stitched picture: total distance
//! summed over segments (never across a gap, where the
//! straight line would invent distance), moving time
//! excluding paused spans, elevation gain from smoothed
//! altitude, and pace per split. Samples with poor
//! horizontal accuracy are dropped before stitching, and
//! a sample whose timestamp goes backwards ends its
//! segment rather than corrupting the order. This round
//! builds the stitching layer over raw samples.

/// One raw location sample from a workout route.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteSample13 {
    pub at_secs: f64,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub altitude_m: f64,
    pub horizontal_accuracy_m: f64,
}

/// A stitched workout route summary.
#[derive(Debug, Clone, PartialEq)]
pub struct StitchedRoute13 {
    pub segments: usize,
    pub distance_m: f64,
    pub moving_secs: f64,
    pub elevation_gain_m: f64,
    pub elevation_loss_m: f64,
    pub dropped_samples: usize,
    pub used_samples: usize,
}

const EARTH_RADIUS_M: f64 = 6_371_000.0;

fn haversine_m13(a: &RouteSample13, b: &RouteSample13) -> f64 {
    let lat1 = a.lat_deg.to_radians();
    let lat2 = b.lat_deg.to_radians();
    let dlat = lat2 - lat1;
    let dlon = (b.lon_deg - a.lon_deg).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

/// Stitch raw samples into segments. A new segment starts
/// when the time gap exceeds `gap_secs` or a timestamp
/// goes backwards. Samples with negative accuracy or
/// accuracy worse than `max_accuracy_m` are dropped.
/// Elevation uses a 3-sample moving average so GPS jitter
/// does not inflate gain.
pub fn stitch_route13(
    samples: &[RouteSample13],
    gap_secs: f64,
    max_accuracy_m: f64,
) -> StitchedRoute13 {
    let mut usable: Vec<&RouteSample13> = Vec::new();
    let mut dropped = 0usize;
    for s in samples {
        if s.horizontal_accuracy_m < 0.0 || s.horizontal_accuracy_m > max_accuracy_m {
            dropped += 1;
        } else {
            usable.push(s);
        }
    }
    let mut segments = 0usize;
    let mut distance = 0.0f64;
    let mut moving = 0.0f64;
    let mut gain = 0.0f64;
    let mut loss = 0.0f64;
    let mut smoothed_prev: Option<f64> = None;
    for i in 0..usable.len() {
        let cur = usable[i];
        let starts_segment = if i == 0 {
            true
        } else {
            let prev = usable[i - 1];
            cur.at_secs < prev.at_secs || cur.at_secs - prev.at_secs > gap_secs
        };
        if starts_segment {
            segments += 1;
            smoothed_prev = None;
        } else {
            let prev = usable[i - 1];
            distance += haversine_m13(prev, cur);
            moving += cur.at_secs - prev.at_secs;
        }
        // Smoothed altitude: average of the window ending
        // at this sample within its segment.
        let window: Vec<f64> = {
            let mut w = vec![cur.altitude_m];
            if !starts_segment {
                w.push(usable[i - 1].altitude_m);
                if i >= 2 && usable[i - 1].at_secs - usable[i - 2].at_secs <= gap_secs {
                    w.push(usable[i - 2].altitude_m);
                }
            }
            w
        };
        let smoothed = window.iter().sum::<f64>() / window.len() as f64;
        if let Some(prev_alt) = smoothed_prev {
            let delta = smoothed - prev_alt;
            if delta > 0.0 {
                gain += delta;
            } else {
                loss += -delta;
            }
        }
        smoothed_prev = Some(smoothed);
    }
    StitchedRoute13 {
        segments,
        distance_m: distance,
        moving_secs: moving,
        elevation_gain_m: gain,
        elevation_loss_m: loss,
        dropped_samples: dropped,
        used_samples: usable.len(),
    }
}

/// Split paces: seconds per `split_m` metres, computed
/// over the stitched segments (gaps excluded). The final
/// partial split reports its pace over its own distance.
pub fn split_paces13(
    samples: &[RouteSample13],
    gap_secs: f64,
    max_accuracy_m: f64,
    split_m: f64,
) -> Vec<f64> {
    let mut paces = Vec::new();
    if split_m <= 0.0 {
        return paces;
    }
    let usable: Vec<&RouteSample13> = samples
        .iter()
        .filter(|s| s.horizontal_accuracy_m >= 0.0 && s.horizontal_accuracy_m <= max_accuracy_m)
        .collect();
    let mut acc_dist = 0.0f64;
    let mut acc_time = 0.0f64;
    for i in 1..usable.len() {
        let prev = usable[i - 1];
        let cur = usable[i];
        let dt = cur.at_secs - prev.at_secs;
        if dt < 0.0 || dt > gap_secs {
            continue;
        }
        acc_dist += haversine_m13(prev, cur);
        acc_time += dt;
        while acc_dist >= split_m {
            paces.push(acc_time * split_m / acc_dist);
            acc_time -= acc_time * split_m / acc_dist;
            acc_dist -= split_m;
        }
    }
    if acc_dist > 0.0 {
        paces.push(acc_time * split_m / acc_dist);
    }
    paces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: f64, lat: f64, lon: f64, alt: f64, acc: f64) -> RouteSample13 {
        RouteSample13 { at_secs: at, lat_deg: lat, lon_deg: lon, altitude_m: alt, horizontal_accuracy_m: acc }
    }

    fn straight_line() -> Vec<RouteSample13> {
        // 11 samples, 0.001 degrees of latitude apart,
        // 10 seconds apart: ~111.19 m per step.
        (0..11).map(|i| sample(i as f64 * 10.0, 37.0 + i as f64 * 0.001, -122.0, 10.0, 5.0)).collect()
    }

    #[test]
    fn straight_route_measures_distance_and_time() {
        let r = stitch_route13(&straight_line(), 60.0, 20.0);
        assert_eq!(r.segments, 1);
        assert!((r.distance_m - 1111.9).abs() < 2.0, "distance {}", r.distance_m);
        assert_eq!(r.moving_secs, 100.0);
        assert_eq!(r.used_samples, 11);
        assert_eq!(r.dropped_samples, 0);
    }

    #[test]
    fn gap_starts_a_new_segment_without_inventing_distance() {
        let mut samples = straight_line();
        for s in samples.iter_mut().skip(6) {
            s.at_secs += 600.0;
        }
        let r = stitch_route13(&samples, 60.0, 20.0);
        assert_eq!(r.segments, 2);
        assert!((r.distance_m - 1000.7).abs() < 2.0, "9 steps of 111.19, got {}", r.distance_m);
        assert_eq!(r.moving_secs, 90.0);
    }

    #[test]
    fn poor_accuracy_samples_are_dropped() {
        let mut samples = straight_line();
        samples[5].horizontal_accuracy_m = 100.0;
        samples[6].horizontal_accuracy_m = -1.0;
        let r = stitch_route13(&samples, 60.0, 20.0);
        assert_eq!(r.dropped_samples, 2);
        assert_eq!(r.used_samples, 9);
        assert_eq!(r.segments, 1, "the 30 s hole stays under the 60 s gap");
    }

    #[test]
    fn backwards_timestamp_starts_a_new_segment() {
        let mut samples = straight_line();
        samples[8].at_secs = 5.0;
        let r = stitch_route13(&samples, 60.0, 20.0);
        assert!(r.segments >= 2);
    }

    #[test]
    fn elevation_gain_uses_smoothed_altitude() {
        let samples: Vec<RouteSample13> = (0..7)
            .map(|i| sample(i as f64 * 10.0, 37.0 + i as f64 * 0.001, -122.0, 10.0 + i as f64 * 3.0, 5.0))
            .collect();
        let r = stitch_route13(&samples, 60.0, 20.0);
        assert!(r.elevation_gain_m > 10.0 && r.elevation_gain_m < 18.0, "gain {}", r.elevation_gain_m);
        assert_eq!(r.elevation_loss_m, 0.0);
    }

    #[test]
    fn flat_route_has_no_gain_or_loss() {
        let r = stitch_route13(&straight_line(), 60.0, 20.0);
        assert_eq!(r.elevation_gain_m, 0.0);
        assert_eq!(r.elevation_loss_m, 0.0);
    }

    #[test]
    fn split_paces_cover_full_and_partial_splits() {
        let paces = split_paces13(&straight_line(), 60.0, 20.0, 500.0);
        assert_eq!(paces.len(), 3, "two full 500 m splits plus a partial");
        for p in &paces {
            assert!((p - 44.97).abs() < 1.0, "pace {p} s per 500 m at 11.1 m/s");
        }
    }

    #[test]
    fn empty_and_single_sample_routes_are_zero() {
        let r = stitch_route13(&[], 60.0, 20.0);
        assert_eq!(r.segments, 0);
        assert_eq!(r.distance_m, 0.0);
        let r = stitch_route13(&straight_line()[..1], 60.0, 20.0);
        assert_eq!(r.segments, 1);
        assert_eq!(r.distance_m, 0.0);
        assert_eq!(r.moving_secs, 0.0);
    }

    #[test]
    fn gap_time_is_excluded_from_split_paces() {
        let mut samples = straight_line();
        for s in samples.iter_mut().skip(6) {
            s.at_secs += 600.0;
        }
        let paces = split_paces13(&samples, 60.0, 20.0, 500.0);
        for p in &paces {
            assert!(*p < 60.0, "pace {p} must not include the 600 s pause");
        }
    }
}
