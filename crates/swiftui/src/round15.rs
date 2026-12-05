//! SwiftUI round 15: matched geometry effects, scroll
//! position tracking, chart mark layout, and map
//! annotation clustering.
//!
//! `matchedGeometryEffect` pairs a source view with
//! destinations sharing an id and namespace. When
//! both exist, the destination takes the source's
//! geometry for the matched properties (frame,
//! position, or size); during a transition the frame
//! interpolates. `MatchedGeometry15` registers
//! sources and destinations, refuses duplicate
//! sources, and resolves each destination's frame at
//! any transition progress.
//!
//! `ScrollTracker15` models a scroll view: content
//! and viewport heights, item frames, scroll-to with
//! anchors, rubber-band overscroll, visible item
//! ranges, and phase detection (idle, tracking,
//! decelerating) from velocity samples.
//!
//! `layout_chart15` lays out bar, line, and point
//! marks: a linear value scale with nice-number axis
//! ticks, category bands for bars (grouped or
//! stacked), and polyline points for lines.
//!
//! `cluster_annotations15` projects lat/lon
//! annotations to screen points at a zoom level and
//! groups them into grid clusters with centroids.

use std::collections::HashMap;

/// A rectangle in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame15 {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame15 {
    pub fn center15(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Which geometry properties a matched effect syncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchedProperty15 {
    Frame,
    Position,
    Size,
}

/// One registered matched-geometry view.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchedView15 {
    pub id: String,
    pub namespace: String,
    pub frame: Frame15,
    pub is_source: bool,
    pub properties: MatchedProperty15,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchedError15 {
    DuplicateSource { id: String, namespace: String },
    DuplicateView { id: String, namespace: String },
}

/// The matched-geometry registry for one namespace
/// set.
#[derive(Debug, Default)]
pub struct MatchedGeometry15 {
    views: Vec<MatchedView15>,
}

impl MatchedGeometry15 {
    pub fn new15() -> Self {
        MatchedGeometry15 { views: Vec::new() }
    }

    /// Register a view. At most one source per
    /// (id, namespace); a view id registers once per
    /// namespace and source flag.
    pub fn register15(&mut self, view: MatchedView15) -> Result<(), MatchedError15> {
        if self.views.iter().any(|v| {
            v.id == view.id && v.namespace == view.namespace && v.is_source == view.is_source
        }) {
            return Err(if view.is_source {
                MatchedError15::DuplicateSource {
                    id: view.id.clone(),
                    namespace: view.namespace.clone(),
                }
            } else {
                MatchedError15::DuplicateView {
                    id: view.id.clone(),
                    namespace: view.namespace.clone(),
                }
            });
        }
        self.views.push(view);
        Ok(())
    }

    fn source15(&self, id: &str, namespace: &str) -> Option<&MatchedView15> {
        self.views
            .iter()
            .find(|v| v.id == id && v.namespace == namespace && v.is_source)
    }

    /// Resolve a destination's frame at transition
    /// progress `t` (0 = source geometry, 1 = the
    /// destination's own frame). Without a source the
    /// destination keeps its own frame. Position
    /// matching moves only the center; size matching
    /// keeps the destination's center and takes the
    /// source's size.
    pub fn resolve15(&self, destination: &MatchedView15, t: f64) -> Frame15 {
        let t = t.clamp(0.0, 1.0);
        let Some(source) = self.source15(&destination.id, &destination.namespace) else {
            return destination.frame;
        };
        let s = source.frame;
        let d = destination.frame;
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        match destination.properties {
            MatchedProperty15::Frame => Frame15 {
                x: lerp(s.x, d.x),
                y: lerp(s.y, d.y),
                width: lerp(s.width, d.width),
                height: lerp(s.height, d.height),
            },
            MatchedProperty15::Position => {
                let (sx, sy) = s.center15();
                let (dx, dy) = d.center15();
                let cx = lerp(sx, dx);
                let cy = lerp(sy, dy);
                Frame15 {
                    x: cx - d.width / 2.0,
                    y: cy - d.height / 2.0,
                    width: d.width,
                    height: d.height,
                }
            }
            MatchedProperty15::Size => {
                let (dx, dy) = d.center15();
                let w = lerp(s.width, d.width);
                let h = lerp(s.height, d.height);
                Frame15 {
                    x: dx - w / 2.0,
                    y: dy - h / 2.0,
                    width: w,
                    height: h,
                }
            }
        }
    }

    /// Count destinations that resolve against a
    /// source.
    pub fn matched_count15(&self) -> usize {
        self.views
            .iter()
            .filter(|v| !v.is_source && self.source15(&v.id, &v.namespace).is_some())
            .count()
    }
}

/// Scroll phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPhase15 {
    Idle,
    Tracking,
    Decelerating,
}

/// Where a scroll-to lands the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAnchor15 {
    Top,
    Center,
    Bottom,
}

/// A scroll view model.
#[derive(Debug)]
pub struct ScrollTracker15 {
    pub content_height: f64,
    pub viewport_height: f64,
    pub offset: f64,
    /// (id, y, height) per item.
    pub items: Vec<(String, f64, f64)>,
}

impl ScrollTracker15 {
    pub fn new15(content_height: f64, viewport_height: f64) -> Self {
        ScrollTracker15 {
            content_height,
            viewport_height,
            offset: 0.0,
            items: Vec::new(),
        }
    }

    /// The largest valid offset (0 when content fits).
    pub fn max_offset15(&self) -> f64 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    /// Clamp an offset into the valid range.
    pub fn clamp_offset15(&self, offset: f64) -> f64 {
        offset.clamp(0.0, self.max_offset15())
    }

    /// Rubber-band an overscroll drag: beyond the
    /// bounds, the offset moves at a damped rate.
    pub fn rubber_band15(&self, raw_offset: f64) -> f64 {
        let max = self.max_offset15();
        if raw_offset < 0.0 {
            raw_offset * 0.35
        } else if raw_offset > max {
            max + (raw_offset - max) * 0.35
        } else {
            raw_offset
        }
    }

    /// The target offset to bring an item to an anchor.
    pub fn scroll_target15(&self, id: &str, anchor: ScrollAnchor15) -> Option<f64> {
        let (_, y, height) = self.items.iter().find(|(i, _, _)| i == id)?;
        let target = match anchor {
            ScrollAnchor15::Top => *y,
            ScrollAnchor15::Center => y + height / 2.0 - self.viewport_height / 2.0,
            ScrollAnchor15::Bottom => y + height - self.viewport_height,
        };
        Some(self.clamp_offset15(target))
    }

    pub fn scroll_to15(&mut self, id: &str, anchor: ScrollAnchor15) -> bool {
        match self.scroll_target15(id, anchor) {
            Some(target) => {
                self.offset = target;
                true
            }
            None => false,
        }
    }

    /// Ids of items intersecting the viewport.
    pub fn visible_ids15(&self) -> Vec<&str> {
        let top = self.offset;
        let bottom = self.offset + self.viewport_height;
        self.items
            .iter()
            .filter(|(_, y, h)| y + h > top && *y < bottom)
            .map(|(id, _, _)| id.as_str())
            .collect()
    }

    /// Scroll progress 0..1 (1 when content fits).
    pub fn progress15(&self) -> f64 {
        let max = self.max_offset15();
        if max <= 0.0 {
            1.0
        } else {
            (self.offset / max).clamp(0.0, 1.0)
        }
    }

    /// Classify the phase from a velocity sample and
    /// whether the finger is down.
    pub fn phase15(velocity: f64, finger_down: bool) -> ScrollPhase15 {
        if finger_down {
            ScrollPhase15::Tracking
        } else if velocity.abs() > 1.0 {
            ScrollPhase15::Decelerating
        } else {
            ScrollPhase15::Idle
        }
    }
}

/// One chart data point.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartPoint15 {
    pub category: String,
    pub value: f64,
    pub series: String,
}

/// A laid-out bar.
#[derive(Debug, Clone, PartialEq)]
pub struct BarMark15 {
    pub category: String,
    pub series: String,
    pub rect: Frame15,
}

/// A laid-out line point.
#[derive(Debug, Clone, PartialEq)]
pub struct LinePoint15 {
    pub x: f64,
    pub y: f64,
    pub value: f64,
}

/// Chart layout result.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartLayout15 {
    pub bars: Vec<BarMark15>,
    pub line_points: Vec<LinePoint15>,
    pub ticks: Vec<f64>,
    pub domain_min: f64,
    pub domain_max: f64,
}

/// Nice-number tick step for a range: 1/2/5 × 10^n.
pub fn nice_step15(range: f64, target_ticks: usize) -> f64 {
    if range <= 0.0 || target_ticks == 0 {
        return 1.0;
    }
    let raw = range / target_ticks as f64;
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = if normalized < 1.5 {
        1.0
    } else if normalized < 3.5 {
        2.0
    } else if normalized < 7.5 {
        5.0
    } else {
        10.0
    };
    step * magnitude
}

/// Axis ticks covering [min, max] on nice steps.
pub fn axis_ticks15(min: f64, max: f64, target_ticks: usize) -> Vec<f64> {
    if max <= min {
        return vec![min];
    }
    let step = nice_step15(max - min, target_ticks);
    let start = (min / step).floor() * step;
    let mut ticks = Vec::new();
    let mut v = start;
    while v <= max + step * 0.5 {
        ticks.push((v * 1e9).round() / 1e9);
        v += step;
    }
    ticks
}

/// Lay out a chart in `plot` (y grows downward, so
/// larger values sit higher). Bars group by category
/// with series side by side, or stack when `stacked`.
/// Line points follow input order per the first
/// series present.
pub fn layout_chart15(points: &[ChartPoint15], plot: Frame15, stacked: bool) -> ChartLayout15 {
    if points.is_empty() {
        return ChartLayout15 {
            bars: Vec::new(),
            line_points: Vec::new(),
            ticks: vec![0.0],
            domain_min: 0.0,
            domain_max: 0.0,
        };
    }
    let mut categories: Vec<String> = Vec::new();
    let mut series_names: Vec<String> = Vec::new();
    for p in points {
        if !categories.contains(&p.category) {
            categories.push(p.category.clone());
        }
        if !series_names.contains(&p.series) {
            series_names.push(p.series.clone());
        }
    }
    // Domain: stacked sums count toward the max.
    let mut domain_max = 0.0f64;
    let mut domain_min = 0.0f64;
    if stacked {
        for cat in &categories {
            let sum: f64 = points
                .iter()
                .filter(|p| &p.category == cat)
                .map(|p| p.value)
                .sum();
            domain_max = domain_max.max(sum);
            domain_min = domain_min.min(sum);
        }
    } else {
        for p in points {
            domain_max = domain_max.max(p.value);
            domain_min = domain_min.min(p.value);
        }
    }
    if domain_max <= domain_min {
        domain_max = domain_min + 1.0;
    }
    let ticks = axis_ticks15(domain_min, domain_max, 5);
    let scale_y = |value: f64| {
        plot.y + plot.height - (value - domain_min) / (domain_max - domain_min) * plot.height
    };
    let band = plot.width / categories.len() as f64;
    let mut bars = Vec::new();
    for (ci, cat) in categories.iter().enumerate() {
        let band_x = plot.x + ci as f64 * band;
        if stacked {
            let mut base = 0.0f64;
            for series in &series_names {
                if let Some(p) = points
                    .iter()
                    .find(|p| &p.category == cat && &p.series == series)
                {
                    let top = scale_y(base + p.value);
                    let bottom = scale_y(base);
                    bars.push(BarMark15 {
                        category: cat.clone(),
                        series: series.clone(),
                        rect: Frame15 {
                            x: band_x + band * 0.15,
                            y: top,
                            width: band * 0.7,
                            height: (bottom - top).abs(),
                        },
                    });
                    base += p.value;
                }
            }
        } else {
            let slot = band * 0.7 / series_names.len() as f64;
            for (si, series) in series_names.iter().enumerate() {
                if let Some(p) = points
                    .iter()
                    .find(|p| &p.category == cat && &p.series == series)
                {
                    let top = scale_y(p.value);
                    let zero = scale_y(0.0_f64.max(domain_min));
                    bars.push(BarMark15 {
                        category: cat.clone(),
                        series: series.clone(),
                        rect: Frame15 {
                            x: band_x + band * 0.15 + si as f64 * slot,
                            y: top.min(zero),
                            width: slot * 0.9,
                            height: (zero - top).abs(),
                        },
                    });
                }
            }
        }
    }
    let first_series = &series_names[0];
    let line_points = categories
        .iter()
        .enumerate()
        .filter_map(|(ci, cat)| {
            points
                .iter()
                .find(|p| &p.category == cat && &p.series == first_series)
                .map(|p| LinePoint15 {
                    x: plot.x + ci as f64 * band + band / 2.0,
                    y: scale_y(p.value),
                    value: p.value,
                })
        })
        .collect();
    ChartLayout15 {
        bars,
        line_points,
        ticks,
        domain_min,
        domain_max,
    }
}

/// A map annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation15 {
    pub id: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// A cluster of annotations.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationCluster15 {
    pub center_latitude: f64,
    pub center_longitude: f64,
    pub member_ids: Vec<String>,
}

/// Project lat/lon to screen points (equirectangular)
/// at a zoom level: the world is 256 * 2^zoom points
/// wide.
pub fn project15(latitude: f64, longitude: f64, zoom: u32) -> (f64, f64) {
    let world = 256.0 * (1u64 << zoom.min(20)) as f64;
    let x = (longitude + 180.0) / 360.0 * world;
    let lat = latitude.clamp(-85.0, 85.0);
    let y = (90.0 - lat) / 180.0 * (world / 2.0);
    (x, y)
}

/// Great-circle distance in kilometers.
pub fn haversine_km15(a: &Annotation15, b: &Annotation15) -> f64 {
    const R: f64 = 6371.0;
    let lat1 = a.latitude.to_radians();
    let lat2 = b.latitude.to_radians();
    let dlat = (b.latitude - a.latitude).to_radians();
    let dlon = (b.longitude - a.longitude).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * R * h.sqrt().asin()
}

/// Cluster annotations into grid cells of
/// `cell_points` screen points at `zoom`. Clusters
/// sort by member count descending, then first member
/// id. Singletons stay clusters of one.
pub fn cluster_annotations15(
    annotations: &[Annotation15],
    zoom: u32,
    cell_points: f64,
) -> Vec<AnnotationCluster15> {
    let cell = if cell_points <= 0.0 { 64.0 } else { cell_points };
    let mut cells: HashMap<(i64, i64), Vec<&Annotation15>> = HashMap::new();
    for a in annotations {
        let (x, y) = project15(a.latitude, a.longitude, zoom);
        let key = ((x / cell).floor() as i64, (y / cell).floor() as i64);
        cells.entry(key).or_default().push(a);
    }
    let mut clusters: Vec<AnnotationCluster15> = cells
        .into_values()
        .map(|members| {
            let n = members.len() as f64;
            AnnotationCluster15 {
                center_latitude: members.iter().map(|m| m.latitude).sum::<f64>() / n,
                center_longitude: members.iter().map(|m| m.longitude).sum::<f64>() / n,
                member_ids: members.iter().map(|m| m.id.clone()).collect(),
            }
        })
        .collect();
    clusters.sort_by(|a, b| {
        b.member_ids
            .len()
            .cmp(&a.member_ids.len())
            .then(a.member_ids[0].cmp(&b.member_ids[0]))
    });
    clusters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view15(id: &str, source: bool, frame: Frame15) -> MatchedView15 {
        MatchedView15 {
            id: id.into(),
            namespace: "hero".into(),
            frame,
            is_source: source,
            properties: MatchedProperty15::Frame,
        }
    }

    #[test]
    fn matched_frame_interpolates() {
        let mut m = MatchedGeometry15::new15();
        let src = Frame15 {
            x: 0.0,
            y: 0.0,
            width: 50.0,
            height: 50.0,
        };
        let dst_frame = Frame15 {
            x: 100.0,
            y: 200.0,
            width: 150.0,
            height: 250.0,
        };
        m.register15(view15("img", true, src)).unwrap();
        let dst = view15("img", false, dst_frame);
        m.register15(dst.clone()).unwrap();
        assert_eq!(m.resolve15(&dst, 0.0), src);
        assert_eq!(m.resolve15(&dst, 1.0), dst_frame);
        let mid = m.resolve15(&dst, 0.5);
        assert_eq!(mid.x, 50.0);
        assert_eq!(mid.width, 100.0);
        assert_eq!(m.matched_count15(), 1);
    }

    #[test]
    fn matched_position_and_size_keep_destination_extents() {
        let mut m = MatchedGeometry15::new15();
        m.register15(view15(
            "img",
            true,
            Frame15 {
                x: 0.0,
                y: 0.0,
                width: 40.0,
                height: 40.0,
            },
        ))
        .unwrap();
        let mut dst = view15(
            "img",
            false,
            Frame15 {
                x: 90.0,
                y: 90.0,
                width: 20.0,
                height: 20.0,
            },
        );
        dst.properties = MatchedProperty15::Position;
        // At t=0 the destination center sits on the
        // source center (20,20) with its own size.
        let r = m.resolve15(&dst, 0.0);
        assert_eq!(r.center15(), (20.0, 20.0));
        assert_eq!(r.width, 20.0);
        dst.properties = MatchedProperty15::Size;
        // At t=0 the destination keeps its center
        // (100,100) with the source size.
        let r = m.resolve15(&dst, 0.0);
        assert_eq!(r.center15(), (100.0, 100.0));
        assert_eq!(r.width, 40.0);
    }

    #[test]
    fn matched_registration_refuses_duplicates() {
        let mut m = MatchedGeometry15::new15();
        let f = Frame15 {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        m.register15(view15("a", true, f)).unwrap();
        assert_eq!(
            m.register15(view15("a", true, f)),
            Err(MatchedError15::DuplicateSource {
                id: "a".into(),
                namespace: "hero".into()
            })
        );
        // A destination without a source resolves to
        // its own frame.
        let orphan = view15("b", false, f);
        assert_eq!(m.resolve15(&orphan, 0.0), f);
        assert_eq!(m.matched_count15(), 0);
    }

    fn tracker15() -> ScrollTracker15 {
        let mut t = ScrollTracker15::new15(1000.0, 200.0);
        for i in 0..10 {
            t.items.push((format!("item{i}"), i as f64 * 100.0, 100.0));
        }
        t
    }

    #[test]
    fn scroll_targets_clamp_and_anchor() {
        let t = tracker15();
        assert_eq!(t.max_offset15(), 800.0);
        assert_eq!(t.scroll_target15("item0", ScrollAnchor15::Top), Some(0.0));
        assert_eq!(
            t.scroll_target15("item5", ScrollAnchor15::Center),
            Some(450.0)
        );
        assert_eq!(
            t.scroll_target15("item9", ScrollAnchor15::Bottom),
            Some(800.0)
        );
        assert_eq!(t.scroll_target15("nope", ScrollAnchor15::Top), None);
    }

    #[test]
    fn scroll_visibility_and_progress() {
        let mut t = tracker15();
        assert_eq!(t.visible_ids15(), vec!["item0", "item1"]);
        t.scroll_to15("item5", ScrollAnchor15::Top);
        assert_eq!(t.visible_ids15(), vec!["item5", "item6"]);
        assert!((t.progress15() - 0.625).abs() < 1e-9);
        t.offset = 800.0;
        assert_eq!(t.progress15(), 1.0);
    }

    #[test]
    fn rubber_band_damps_overscroll() {
        let t = tracker15();
        assert_eq!(t.rubber_band15(-100.0), -35.0);
        assert_eq!(t.rubber_band15(400.0), 400.0);
        assert_eq!(t.rubber_band15(900.0), 835.0);
    }

    #[test]
    fn scroll_phases() {
        assert_eq!(ScrollTracker15::phase15(0.0, true), ScrollPhase15::Tracking);
        assert_eq!(
            ScrollTracker15::phase15(120.0, false),
            ScrollPhase15::Decelerating
        );
        assert_eq!(ScrollTracker15::phase15(0.0, false), ScrollPhase15::Idle);
    }

    #[test]
    fn nice_ticks_cover_the_domain() {
        assert_eq!(nice_step15(97.0, 5), 20.0);
        assert_eq!(nice_step15(10.0, 5), 2.0);
        assert_eq!(nice_step15(3.0, 5), 0.5);
        let ticks = axis_ticks15(0.0, 97.0, 5);
        assert_eq!(ticks, vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
    }

    fn chart_points15() -> Vec<ChartPoint15> {
        vec![
            ChartPoint15 {
                category: "Jan".into(),
                value: 10.0,
                series: "A".into(),
            },
            ChartPoint15 {
                category: "Jan".into(),
                value: 5.0,
                series: "B".into(),
            },
            ChartPoint15 {
                category: "Feb".into(),
                value: 20.0,
                series: "A".into(),
            },
            ChartPoint15 {
                category: "Feb".into(),
                value: 8.0,
                series: "B".into(),
            },
        ]
    }

    #[test]
    fn grouped_bars_sit_side_by_side() {
        let plot = Frame15 {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        };
        let layout = layout_chart15(&chart_points15(), plot, false);
        assert_eq!(layout.bars.len(), 4);
        assert_eq!(layout.domain_max, 20.0);
        // Feb/A is the tallest bar: full height.
        let feb_a = layout
            .bars
            .iter()
            .find(|b| b.category == "Feb" && b.series == "A")
            .unwrap();
        assert_eq!(feb_a.rect.height, 100.0);
        assert_eq!(feb_a.rect.y, 0.0);
        // Jan bars share a band without overlapping.
        let jan: Vec<&BarMark15> = layout
            .bars
            .iter()
            .filter(|b| b.category == "Jan")
            .collect();
        assert!(jan[0].rect.x + jan[0].rect.width <= jan[1].rect.x + 1e-9);
        // Line points follow series A.
        assert_eq!(layout.line_points.len(), 2);
        assert_eq!(layout.line_points[1].value, 20.0);
        assert_eq!(layout.line_points[1].y, 0.0);
    }

    #[test]
    fn stacked_bars_cumulate() {
        let plot = Frame15 {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        };
        let layout = layout_chart15(&chart_points15(), plot, true);
        assert_eq!(layout.domain_max, 28.0);
        let jan_b = layout
            .bars
            .iter()
            .find(|b| b.category == "Jan" && b.series == "B")
            .unwrap();
        // Jan B stacks on Jan A (10): its bottom is at
        // value 10, top at 15.
        let scale = 100.0 / 28.0;
        assert!((jan_b.rect.height - 5.0 * scale).abs() < 1e-9);
        assert!((jan_b.rect.y - (100.0 - 15.0 * scale)).abs() < 1e-9);
    }

    #[test]
    fn annotations_cluster_by_grid() {
        let annotations = vec![
            Annotation15 {
                id: "a".into(),
                latitude: 37.7749,
                longitude: -122.4194,
            },
            Annotation15 {
                id: "b".into(),
                latitude: 37.7750,
                longitude: -122.4195,
            },
            Annotation15 {
                id: "c".into(),
                latitude: 40.7128,
                longitude: -74.0060,
            },
        ];
        let clusters = cluster_annotations15(&annotations, 10, 64.0);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].member_ids.len(), 2);
        assert!(clusters[0].member_ids.contains(&"a".to_string()));
        assert_eq!(clusters[1].member_ids, vec!["c".to_string()]);
        // At street zoom the SF pair separates.
        let clusters = cluster_annotations15(&annotations, 20, 64.0);
        assert_eq!(clusters.len(), 3);
    }

    #[test]
    fn haversine_measures_city_distance() {
        let sf = Annotation15 {
            id: "sf".into(),
            latitude: 37.7749,
            longitude: -122.4194,
        };
        let nyc = Annotation15 {
            id: "nyc".into(),
            latitude: 40.7128,
            longitude: -74.0060,
        };
        let d = haversine_km15(&sf, &nyc);
        assert!((d - 4129.0).abs() < 30.0, "distance {d}");
        assert_eq!(haversine_km15(&sf, &sf), 0.0);
    }
}
