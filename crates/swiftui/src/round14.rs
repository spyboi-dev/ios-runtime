//! SwiftUI round 14: layout priority resolution,
//! animation curve composition, navigation stack state,
//! and sheet presentation detents.
//!
//! SwiftUI sizes a stack's children in layout-priority
//! order: higher-priority children receive their ideal
//! size first, and lower-priority children share what
//! remains, shrinking toward their minimums when space is
//! short and growing toward their maximums when space is
//! left over. `distribute_space14` implements that
//! allocation and reports which children received their
//! ideal size and whether the minimums overflowed.
//!
//! Animation curves compose: a sequence plays curves one
//! after another by time weight, a blend averages curves
//! by weight, a delay shifts a curve in time, and a
//! repeat replays it with optional autoreverse.
//! `AnimCurve14` evaluates composed curves at any time,
//! with the standard cubic-bezier easings solved by
//! Newton iteration.
//!
//! A `NavigationStack` path is a list of destination
//! identifiers: push appends, pop removes, pop-to
//! truncates at a named destination, and setting the
//! path replaces it wholesale. `NavStack14` models the
//! path with destination registration checks.
//!
//! Sheets rest at detents (medium, large, custom
//! fractions, custom heights). `SheetDetents14` computes
//! detent heights from the container, picks the nearest
//! detent for a drag end, and lets a fast flick carry the
//! sheet to the next detent in the flick direction.

/// One child in a priority layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutChild14 {
    pub min: f64,
    pub ideal: f64,
    /// May be `f64::INFINITY` for a spacer.
    pub max: f64,
    pub priority: f64,
}

/// Result of a space distribution.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutResult14 {
    /// Size assigned to each child, in input order.
    pub sizes: Vec<f64>,
    /// Whether the sum of minimums exceeded the space.
    pub overflowed: bool,
    /// Children that received exactly their ideal size.
    pub ideal_count: usize,
}

/// Distribute `available` points among children by
/// layout priority: priority groups from highest to
/// lowest; a group whose ideals fit the remaining space
/// receives them, otherwise the group shrinks between
/// its minimums and ideals in proportion to flexibility.
/// Leftover space after every group grows the
/// lowest-priority group toward its maximums (an infinite
/// maximum absorbs everything).
pub fn distribute_space14(children: &[LayoutChild14], available: f64) -> LayoutResult14 {
    let n = children.len();
    let mut sizes = vec![0.0; n];
    if n == 0 {
        return LayoutResult14 {
            sizes,
            overflowed: false,
            ideal_count: 0,
        };
    }
    // Group indices by priority, highest first.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        children[b]
            .priority
            .partial_cmp(&children[a].priority)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for idx in order {
        match groups.last_mut() {
            Some(group) if children[group[0]].priority == children[idx].priority => {
                group.push(idx)
            }
            _ => groups.push(vec![idx]),
        }
    }

    let total_min: f64 = children.iter().map(|c| c.min).sum();
    let overflowed = total_min > available;
    let mut remaining = available;
    let mut last_group: Vec<usize> = Vec::new();
    for group in &groups {
        last_group = group.clone();
        let group_min: f64 = group.iter().map(|&i| children[i].min).sum();
        let group_ideal: f64 = group.iter().map(|&i| children[i].ideal).sum();
        if group_ideal <= remaining {
            for &i in group {
                sizes[i] = children[i].ideal;
            }
            remaining -= group_ideal;
        } else if remaining <= group_min {
            // Not even the minimums fit: assign minimums
            // scaled down proportionally.
            let scale = if group_min > 0.0 {
                (remaining / group_min).max(0.0)
            } else {
                0.0
            };
            for &i in group {
                sizes[i] = children[i].min * scale;
            }
            remaining = 0.0;
        } else {
            // Shrink between min and ideal by flexibility.
            let flex_total: f64 = group
                .iter()
                .map(|&i| (children[i].ideal - children[i].min).max(0.0))
                .sum();
            let extra = remaining - group_min;
            for &i in group {
                let flex = (children[i].ideal - children[i].min).max(0.0);
                let share = if flex_total > 0.0 {
                    extra * flex / flex_total
                } else {
                    0.0
                };
                sizes[i] = children[i].min + share;
            }
            remaining = 0.0;
        }
    }
    // Leftover space grows the lowest-priority group.
    if remaining > 0.0 && !last_group.is_empty() {
        let grow_total: f64 = last_group
            .iter()
            .map(|&i| (children[i].max - children[i].ideal).max(0.0))
            .sum();
        for &i in &last_group {
            let grow = (children[i].max - children[i].ideal).max(0.0);
            let share = if grow_total.is_infinite() {
                if grow.is_infinite() {
                    remaining
                } else {
                    0.0
                }
            } else if grow_total > 0.0 {
                remaining * grow / grow_total
            } else {
                0.0
            };
            sizes[i] = (sizes[i] + share).min(children[i].max);
        }
    }
    let ideal_count = children
        .iter()
        .zip(&sizes)
        .filter(|(c, s)| (**s - c.ideal).abs() < 1e-9)
        .count();
    LayoutResult14 {
        sizes,
        overflowed,
        ideal_count,
    }
}

/// A composable animation curve over normalized time
/// `[0, 1]` (repeats extend past 1).
#[derive(Debug, Clone, PartialEq)]
pub enum AnimCurve14 {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// Curves played in sequence by time weight.
    Sequence(Vec<(f64, AnimCurve14)>),
    /// Weighted average of curves.
    Blend(Vec<(f64, AnimCurve14)>),
    /// A curve shifted later by `delay` (normalized time).
    Delayed { delay: f64, curve: Box<AnimCurve14> },
    /// A curve repeated `count` times; autoreverse plays
    /// odd repeats backwards.
    Repeated {
        count: u32,
        autoreverse: bool,
        curve: Box<AnimCurve14>,
    },
}

fn cubic_bezier14(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    // Solve the bezier parameter for x by Newton
    // iteration, then evaluate y.
    let mut t = x.clamp(0.0, 1.0);
    for _ in 0..8 {
        let mt = 1.0 - t;
        let bx = 3.0 * mt * mt * t * x1 + 3.0 * mt * t * t * x2 + t * t * t;
        let dx = 3.0 * mt * mt * x1 + 6.0 * mt * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2);
        if dx.abs() < 1e-9 {
            break;
        }
        t = (t - (bx - x) / dx).clamp(0.0, 1.0);
    }
    let mt = 1.0 - t;
    3.0 * mt * mt * t * y1 + 3.0 * mt * t * t * y2 + t * t * t
}

impl AnimCurve14 {
    /// Curve value at normalized time `t` (clamped to
    /// the curve's domain; repeats accept `t > 1`).
    pub fn value14(&self, t: f64) -> f64 {
        match self {
            AnimCurve14::Linear => t.clamp(0.0, 1.0),
            AnimCurve14::EaseIn => cubic_bezier14(0.42, 0.0, 1.0, 1.0, t),
            AnimCurve14::EaseOut => cubic_bezier14(0.0, 0.0, 0.58, 1.0, t),
            AnimCurve14::EaseInOut => cubic_bezier14(0.42, 0.0, 0.58, 1.0, t),
            AnimCurve14::Sequence(parts) => {
                let total: f64 = parts.iter().map(|(w, _)| w.max(0.0)).sum();
                if total <= 0.0 {
                    return 0.0;
                }
                let mut at = t.clamp(0.0, 1.0) * total;
                for (weight, curve) in parts {
                    let w = weight.max(0.0);
                    if at <= w {
                        let local = if w > 0.0 { at / w } else { 1.0 };
                        return curve.value14(local);
                    }
                    at -= w;
                }
                parts.last().map_or(0.0, |(_, c)| c.value14(1.0))
            }
            AnimCurve14::Blend(parts) => {
                let total: f64 = parts.iter().map(|(w, _)| w.max(0.0)).sum();
                if total <= 0.0 {
                    return 0.0;
                }
                parts
                    .iter()
                    .map(|(w, c)| w.max(0.0) * c.value14(t))
                    .sum::<f64>()
                    / total
            }
            AnimCurve14::Delayed { delay, curve } => {
                if t <= *delay {
                    curve.value14(0.0)
                } else {
                    curve.value14(t - delay)
                }
            }
            AnimCurve14::Repeated {
                count,
                autoreverse,
                curve,
            } => {
                if *count == 0 {
                    return curve.value14(0.0);
                }
                let cycle = t.floor().max(0.0) as u32;
                if cycle >= *count {
                    // Rest at the end of the last cycle.
                    let last = count - 1;
                    return if *autoreverse && last % 2 == 1 {
                        curve.value14(0.0)
                    } else {
                        curve.value14(1.0)
                    };
                }
                let local = t - cycle as f64;
                if *autoreverse && cycle % 2 == 1 {
                    curve.value14(1.0 - local)
                } else {
                    curve.value14(local)
                }
            }
        }
    }
}

/// Navigation stack path state.
#[derive(Debug, Clone, Default)]
pub struct NavStack14 {
    path: Vec<String>,
    registered: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavError14 {
    /// Pushing a destination with no registered view.
    UnregisteredDestination { destination: String },
    /// Popping an empty path.
    PopEmpty,
    /// Popping to a destination not on the path.
    NotOnPath { destination: String },
}

impl NavStack14 {
    pub fn new14(registered: Vec<String>) -> Self {
        NavStack14 {
            path: Vec::new(),
            registered,
        }
    }

    pub fn path14(&self) -> &[String] {
        &self.path
    }

    pub fn depth14(&self) -> usize {
        self.path.len()
    }

    /// The destination currently on top, if any.
    pub fn top14(&self) -> Option<&str> {
        self.path.last().map(|s| s.as_str())
    }

    pub fn push14(&mut self, destination: &str) -> Result<(), NavError14> {
        if !self.registered.iter().any(|r| r == destination) {
            return Err(NavError14::UnregisteredDestination {
                destination: destination.to_string(),
            });
        }
        self.path.push(destination.to_string());
        Ok(())
    }

    pub fn pop14(&mut self) -> Result<String, NavError14> {
        self.path.pop().ok_or(NavError14::PopEmpty)
    }

    /// Pop until `destination` is on top.
    pub fn pop_to14(&mut self, destination: &str) -> Result<(), NavError14> {
        match self.path.iter().rposition(|d| d == destination) {
            Some(pos) => {
                self.path.truncate(pos + 1);
                Ok(())
            }
            None => Err(NavError14::NotOnPath {
                destination: destination.to_string(),
            }),
        }
    }

    pub fn pop_to_root14(&mut self) {
        self.path.clear();
    }

    /// Replace the path wholesale (a bound path set from
    /// code). Every destination must be registered.
    pub fn set_path14(&mut self, path: Vec<String>) -> Result<(), NavError14> {
        for destination in &path {
            if !self.registered.iter().any(|r| r == destination) {
                return Err(NavError14::UnregisteredDestination {
                    destination: destination.clone(),
                });
            }
        }
        self.path = path;
        Ok(())
    }
}

/// One sheet detent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detent14 {
    Medium,
    Large,
    Fraction(f64),
    Height(f64),
}

/// Sheet detent resolution over a container height.
#[derive(Debug, Clone)]
pub struct SheetDetents14 {
    detents: Vec<Detent14>,
    container_height: f64,
    /// Top inset the large detent stops below.
    top_inset: f64,
    selected: usize,
}

impl SheetDetents14 {
    pub fn new14(detents: Vec<Detent14>, container_height: f64, top_inset: f64) -> Self {
        SheetDetents14 {
            detents,
            container_height,
            top_inset,
            selected: 0,
        }
    }

    /// Height of one detent in points.
    pub fn height14(&self, detent: Detent14) -> f64 {
        let full = (self.container_height - self.top_inset).max(0.0);
        match detent {
            Detent14::Medium => full * 0.5,
            Detent14::Large => full,
            Detent14::Fraction(f) => (full * f.clamp(0.0, 1.0)).max(0.0),
            Detent14::Height(h) => h.clamp(0.0, full),
        }
    }

    /// Detent heights sorted ascending, deduplicated.
    pub fn heights14(&self) -> Vec<f64> {
        let mut heights: Vec<f64> = self.detents.iter().map(|d| self.height14(*d)).collect();
        heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        heights.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        heights
    }

    pub fn selected_height14(&self) -> f64 {
        self.detents
            .get(self.selected)
            .map(|d| self.height14(*d))
            .unwrap_or(0.0)
    }

    /// Settle a drag ending at `height` with vertical
    /// `velocity` (points per second, positive upward):
    /// a flick faster than 500 pt/s moves to the next
    /// detent in the flick direction; otherwise the
    /// nearest detent wins. Returns the settled height.
    pub fn settle14(&mut self, height: f64, velocity: f64) -> f64 {
        let heights = self.heights14();
        if heights.is_empty() {
            return 0.0;
        }
        let settled = if velocity > 500.0 {
            heights
                .iter()
                .copied()
                .find(|h| *h > height + 0.5)
                .unwrap_or(*heights.last().unwrap())
        } else if velocity < -500.0 {
            heights
                .iter()
                .rev()
                .copied()
                .find(|h| *h < height - 0.5)
                .unwrap_or(heights[0])
        } else {
            heights
                .iter()
                .copied()
                .min_by(|a, b| {
                    (a - height)
                        .abs()
                        .partial_cmp(&(b - height).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap()
        };
        if let Some(pos) = self
            .detents
            .iter()
            .position(|d| (self.height14(*d) - settled).abs() < 0.5)
        {
            self.selected = pos;
        }
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child14(min: f64, ideal: f64, max: f64, priority: f64) -> LayoutChild14 {
        LayoutChild14 {
            min,
            ideal,
            max,
            priority,
        }
    }

    fn close14(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn higher_priority_gets_ideal_first() {
        let children = vec![
            child14(10.0, 50.0, 50.0, 1.0),
            child14(10.0, 50.0, 50.0, 0.0),
        ];
        let result = distribute_space14(&children, 70.0);
        assert!(close14(result.sizes[0], 50.0));
        // Remaining 20 for the low-priority child: min 10
        // plus all 10 of flexible space.
        assert!(close14(result.sizes[1], 20.0));
        assert_eq!(result.ideal_count, 1);
        assert!(!result.overflowed);
    }

    #[test]
    fn equal_priority_shares_shrink_by_flexibility() {
        let children = vec![
            child14(0.0, 100.0, 100.0, 0.0),
            child14(50.0, 50.0, 50.0, 0.0),
        ];
        let result = distribute_space14(&children, 100.0);
        // Flexible child shrinks to 50, fixed child keeps 50.
        assert!(close14(result.sizes[0], 50.0));
        assert!(close14(result.sizes[1], 50.0));
    }

    #[test]
    fn leftover_space_grows_lowest_priority() {
        let children = vec![
            child14(10.0, 20.0, 20.0, 1.0),
            child14(10.0, 20.0, 80.0, 0.0),
        ];
        let result = distribute_space14(&children, 100.0);
        assert!(close14(result.sizes[0], 20.0));
        assert!(close14(result.sizes[1], 80.0));
    }

    #[test]
    fn spacer_absorbs_leftover() {
        let children = vec![
            child14(50.0, 50.0, 50.0, 1.0),
            child14(0.0, 0.0, f64::INFINITY, 0.0),
        ];
        let result = distribute_space14(&children, 200.0);
        assert!(close14(result.sizes[1], 150.0));
    }

    #[test]
    fn minimum_overflow_is_reported() {
        let children = vec![
            child14(60.0, 60.0, 60.0, 1.0),
            child14(60.0, 60.0, 60.0, 0.0),
        ];
        let result = distribute_space14(&children, 100.0);
        assert!(result.overflowed);
        assert!(close14(result.sizes[0], 60.0));
        assert!(close14(result.sizes[1], 40.0));
    }

    #[test]
    fn easings_hit_endpoints_and_midpoint() {
        for curve in [AnimCurve14::EaseIn, AnimCurve14::EaseOut, AnimCurve14::EaseInOut] {
            assert!(close14(curve.value14(0.0), 0.0));
            assert!(close14(curve.value14(1.0), 1.0));
        }
        assert!(close14(AnimCurve14::EaseInOut.value14(0.5), 0.5));
        assert!(AnimCurve14::EaseIn.value14(0.5) < 0.5);
        assert!(AnimCurve14::EaseOut.value14(0.5) > 0.5);
    }

    #[test]
    fn sequence_plays_curves_by_weight() {
        let curve = AnimCurve14::Sequence(vec![
            (1.0, AnimCurve14::Linear),
            (1.0, AnimCurve14::EaseInOut),
        ]);
        assert!(close14(curve.value14(0.25), 0.5));
        assert!(close14(curve.value14(0.75), 0.5));
        assert!(close14(curve.value14(1.0), 1.0));
    }

    #[test]
    fn blend_averages_by_weight() {
        let curve = AnimCurve14::Blend(vec![
            (3.0, AnimCurve14::Linear),
            (1.0, AnimCurve14::EaseIn),
        ]);
        let expected = (3.0 * 0.5 + AnimCurve14::EaseIn.value14(0.5)) / 4.0;
        assert!(close14(curve.value14(0.5), expected));
    }

    #[test]
    fn delayed_curve_holds_then_runs() {
        let curve = AnimCurve14::Delayed {
            delay: 0.25,
            curve: Box::new(AnimCurve14::Linear),
        };
        assert!(close14(curve.value14(0.1), 0.0));
        assert!(close14(curve.value14(0.75), 0.5));
    }

    #[test]
    fn repeated_autoreverse_plays_backwards() {
        let curve = AnimCurve14::Repeated {
            count: 2,
            autoreverse: true,
            curve: Box::new(AnimCurve14::Linear),
        };
        assert!(close14(curve.value14(0.5), 0.5));
        assert!(close14(curve.value14(1.5), 0.5));
        assert!(close14(curve.value14(2.0), 0.0));
        assert!(close14(curve.value14(9.0), 0.0));
    }

    #[test]
    fn repeated_without_autoreverse_restarts() {
        let curve = AnimCurve14::Repeated {
            count: 3,
            autoreverse: false,
            curve: Box::new(AnimCurve14::Linear),
        };
        assert!(close14(curve.value14(1.25), 0.25));
        assert!(close14(curve.value14(3.0), 1.0));
    }

    #[test]
    fn nav_stack_push_pop_and_pop_to() {
        let mut nav = NavStack14::new14(vec!["list".into(), "detail".into(), "edit".into()]);
        nav.push14("list").unwrap();
        nav.push14("detail").unwrap();
        nav.push14("edit").unwrap();
        assert_eq!(nav.top14(), Some("edit"));
        nav.pop_to14("list").unwrap();
        assert_eq!(nav.depth14(), 1);
        assert_eq!(nav.pop14().unwrap(), "list");
        assert_eq!(nav.pop14(), Err(NavError14::PopEmpty));
    }

    #[test]
    fn nav_stack_refuses_unregistered_and_missing() {
        let mut nav = NavStack14::new14(vec!["list".into()]);
        assert!(matches!(
            nav.push14("ghost"),
            Err(NavError14::UnregisteredDestination { .. })
        ));
        nav.push14("list").unwrap();
        assert!(matches!(
            nav.pop_to14("detail"),
            Err(NavError14::NotOnPath { .. })
        ));
        nav.pop_to_root14();
        assert_eq!(nav.depth14(), 0);
    }

    #[test]
    fn nav_set_path_validates_every_destination() {
        let mut nav = NavStack14::new14(vec!["a".into(), "b".into()]);
        nav.set_path14(vec!["a".into(), "b".into()]).unwrap();
        assert_eq!(nav.depth14(), 2);
        assert!(nav.set_path14(vec!["a".into(), "ghost".into()]).is_err());
        assert_eq!(nav.depth14(), 2);
    }

    #[test]
    fn detent_heights_derive_from_container() {
        let sheet = SheetDetents14::new14(
            vec![Detent14::Medium, Detent14::Large, Detent14::Fraction(0.25)],
            800.0,
            50.0,
        );
        assert!(close14(sheet.height14(Detent14::Large), 750.0));
        assert!(close14(sheet.height14(Detent14::Medium), 375.0));
        assert!(close14(sheet.height14(Detent14::Fraction(0.25)), 187.5));
        assert_eq!(sheet.heights14(), vec![187.5, 375.0, 750.0]);
    }

    #[test]
    fn drag_settles_to_nearest_detent() {
        let mut sheet = SheetDetents14::new14(
            vec![Detent14::Medium, Detent14::Large],
            800.0,
            50.0,
        );
        assert!(close14(sheet.settle14(400.0, 0.0), 375.0));
        assert!(close14(sheet.settle14(600.0, 0.0), 750.0));
    }

    #[test]
    fn flick_carries_to_next_detent() {
        let mut sheet = SheetDetents14::new14(
            vec![Detent14::Fraction(0.25), Detent14::Medium, Detent14::Large],
            800.0,
            50.0,
        );
        // Just above medium, slow drag would stay at
        // medium; a fast upward flick goes to large.
        assert!(close14(sheet.settle14(380.0, 900.0), 750.0));
        // Fast downward flick from medium goes to quarter.
        assert!(close14(sheet.settle14(370.0, -900.0), 187.5));
    }

    #[test]
    fn height_detent_clamps_to_container() {
        let sheet = SheetDetents14::new14(vec![Detent14::Height(5000.0)], 800.0, 50.0);
        assert!(close14(sheet.height14(Detent14::Height(5000.0)), 750.0));
    }
}
