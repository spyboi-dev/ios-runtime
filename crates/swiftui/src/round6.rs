//! Round 6: ForEach identity diffing, priority-group
//! layout allocation, and physical spring sampling.
//!
//! Three pieces of SwiftUI behavior the earlier rounds do
//! not cover:
//!
//! - `ForEach` diffs by identity, not position. When the
//!   item list changes, SwiftUI keeps the views whose ids
//!   survive, inserts views for new ids, removes views for
//!   gone ids, and moves kept views whose relative order
//!   changed. `diff_for_each6` computes exactly that: the
//!   kept set comes from a longest-common-subsequence pass,
//!   so a kept id outside the subsequence is a move, not a
//!   delete-plus-insert. Duplicate ids are refused:
//!   SwiftUI leaves that undefined, and a diff over
//!   ambiguous identities would be a guess.
//!
//! - Stack layout allocates by priority group. Round 4
//!   grows and shrinks from ideal sizes; SwiftUI's stack
//!   instead serves the highest `layoutPriority` group
//!   first: each group takes its ideal sizes from the
//!   remaining space, sharing proportionally when the
//!   group itself does not fit, and lower groups divide
//!   what is left. `allocate_priority_groups6` runs that
//!   allocation on one axis.
//!
//! - `.spring(response:dampingFraction:)` is a physical
//!   damped oscillator, not an easing curve: stiffness
//!   comes from the response, the damping ratio from
//!   `dampingFraction`, and the animation carries
//!   velocity, so interrupting it mid-flight starts the
//!   next spring from the current velocity. `Spring6`
//!   samples the closed-form solution for the under-,
//!   critically-, and over-damped regimes and reports
//!   when the motion settles.

use std::collections::HashSet;

/// Why a ForEach diff could not be computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForEachError6 {
    /// The same id appears twice in one list.
    DuplicateId(String),
}

impl std::fmt::Display for ForEachError6 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateId(id) => write!(f, "duplicate ForEach id {id}"),
        }
    }
}

impl std::error::Error for ForEachError6 {}

/// One kept identity's move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForEachMove6 {
    pub id: String,
    pub from_index: usize,
    pub to_index: usize,
}

/// The diff between two ForEach item lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForEachDiff6 {
    /// Ids kept in place (in the longest common
    /// subsequence), in new-list order.
    pub kept: Vec<String>,
    /// Kept ids whose relative order changed.
    pub moved: Vec<ForEachMove6>,
    /// New ids with their index in the new list.
    pub inserted: Vec<(String, usize)>,
    /// Removed ids with their index in the old list.
    pub deleted: Vec<(String, usize)>,
}

impl ForEachDiff6 {
    /// Identities that survive the update: kept plus moved.
    pub fn surviving_count6(&self) -> usize {
        self.kept.len() + self.moved.len()
    }
}

fn check_unique6(ids: &[String]) -> Result<(), ForEachError6> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            return Err(ForEachError6::DuplicateId(id.clone()));
        }
    }
    Ok(())
}

/// Diff two ForEach id lists by identity. The kept set is
/// the longest common subsequence of the two lists
/// restricted to surviving ids; surviving ids outside it
/// moved.
pub fn diff_for_each6(old: &[String], new: &[String]) -> Result<ForEachDiff6, ForEachError6> {
    check_unique6(old)?;
    check_unique6(new)?;
    let old_set: HashSet<&str> = old.iter().map(|s| s.as_str()).collect();
    let new_set: HashSet<&str> = new.iter().map(|s| s.as_str()).collect();
    let old_survivors: Vec<&str> = old
        .iter()
        .map(|s| s.as_str())
        .filter(|id| new_set.contains(id))
        .collect();
    let new_survivors: Vec<&str> = new
        .iter()
        .map(|s| s.as_str())
        .filter(|id| old_set.contains(id))
        .collect();
    // LCS over the survivor sequences.
    let (n, m) = (old_survivors.len(), new_survivors.len());
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if old_survivors[i] == new_survivors[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut in_lcs: HashSet<&str> = HashSet::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old_survivors[i] == new_survivors[j] {
            in_lcs.insert(old_survivors[i]);
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let old_index = |id: &str| old.iter().position(|s| s == id).unwrap();
    let new_index = |id: &str| new.iter().position(|s| s == id).unwrap();
    let mut diff = ForEachDiff6::default();
    for id in new {
        if !old_set.contains(id.as_str()) {
            diff.inserted.push((id.clone(), new_index(id)));
        } else if in_lcs.contains(id.as_str()) {
            diff.kept.push(id.clone());
        } else {
            diff.moved.push(ForEachMove6 {
                id: id.clone(),
                from_index: old_index(id),
                to_index: new_index(id),
            });
        }
    }
    for id in old {
        if !new_set.contains(id.as_str()) {
            diff.deleted.push((id.clone(), old_index(id)));
        }
    }
    Ok(diff)
}

/// One child in a priority-group allocation, on one axis.
#[derive(Debug, Clone, PartialEq)]
pub struct PriorityChild6 {
    pub name: String,
    pub min: f32,
    pub ideal: f32,
    pub max: f32,
    /// Higher priority groups are served first.
    pub priority: f32,
    /// Flexible children (spacers) absorb leftover space
    /// after every group is served.
    pub flexible: bool,
}

impl PriorityChild6 {
    pub fn fixed(name: &str, size: f32, priority: f32) -> Self {
        Self {
            name: name.to_string(),
            min: size,
            ideal: size,
            max: size,
            priority,
            flexible: false,
        }
    }

    pub fn flexible(name: &str, min: f32, ideal: f32, max: f32, priority: f32) -> Self {
        Self {
            name: name.to_string(),
            min,
            ideal,
            max,
            priority,
            flexible: true,
        }
    }

    pub fn spacer(name: &str, min: f32) -> Self {
        Self {
            name: name.to_string(),
            min,
            ideal: min,
            max: f32::INFINITY,
            priority: -1.0,
            flexible: true,
        }
    }
}

/// The result of a priority-group allocation.
#[derive(Debug, Clone, PartialEq)]
pub struct PriorityAllocation6 {
    /// Allocated size per child, in input order.
    pub sizes: Vec<f32>,
    /// Space no child could take (every flexible child at
    /// max), or the overflow when even minimums do not fit
    /// (negative).
    pub leftover: f32,
}

/// Allocate `available` points to children by priority
/// group, highest first. Within a group, children take
/// their ideal sizes when the group fits in what remains;
/// when it does not, the group shares the remainder in
/// proportion to ideal size, floored at each child's min
/// (minimums may overflow the proposal, as they do in
/// SwiftUI: a view never goes below its min). After all
/// groups, flexible children absorb leftover space evenly
/// up to their max, spacers first by virtue of their
/// group having been served last at min size.
pub fn allocate_priority_groups6(
    children: &[PriorityChild6],
    available: f32,
) -> PriorityAllocation6 {
    let mut sizes = vec![0.0f32; children.len()];
    let mut remaining = available.max(0.0);
    let mut groups: Vec<f32> = children.iter().map(|c| c.priority).collect();
    groups.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    groups.dedup();
    for group in &groups {
        let members: Vec<usize> = children
            .iter()
            .enumerate()
            .filter(|(_, c)| c.priority == *group)
            .map(|(i, _)| i)
            .collect();
        let ideal_total: f32 = members.iter().map(|i| children[*i].ideal).sum();
        if ideal_total <= remaining {
            for i in &members {
                sizes[*i] = children[*i].ideal.clamp(children[*i].min, children[*i].max);
            }
        } else {
            // Share what remains in proportion to ideal,
            // floored at min.
            for i in &members {
                let share = if ideal_total > 0.0 {
                    remaining * children[*i].ideal / ideal_total
                } else {
                    0.0
                };
                sizes[*i] = share.max(children[*i].min).min(children[*i].max);
            }
        }
        let used: f32 = members.iter().map(|i| sizes[*i]).sum();
        remaining = (remaining - used).max(0.0);
    }
    // Flexible children absorb what is left, evenly, up to
    // max, redistributing what capped children refuse.
    let mut extra = remaining;
    loop {
        let takers: Vec<usize> = children
            .iter()
            .enumerate()
            .filter(|(i, c)| c.flexible && sizes[*i] < c.max)
            .map(|(i, _)| i)
            .collect();
        if takers.is_empty() || extra <= f32::EPSILON {
            break;
        }
        let share = extra / takers.len() as f32;
        let mut consumed = 0.0;
        for i in &takers {
            let take = share.min(children[*i].max - sizes[*i]);
            sizes[*i] += take;
            consumed += take;
        }
        extra -= consumed;
        if consumed <= f32::EPSILON {
            break;
        }
    }
    let total: f32 = sizes.iter().sum();
    PriorityAllocation6 {
        sizes,
        leftover: available - total,
    }
}

/// A physical spring: `.spring(response:dampingFraction:)`
/// with unit mass. Stiffness k = (2π/response)², damping
/// c = 2ζ√k.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring6 {
    pub response: f64,
    pub damping_fraction: f64,
}

/// One spring sample: position and velocity at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSample6 {
    pub value: f64,
    pub velocity: f64,
}

impl Spring6 {
    pub fn new(response: f64, damping_fraction: f64) -> Self {
        Self {
            response: response.max(0.01),
            damping_fraction: damping_fraction.max(0.0),
        }
    }

    pub fn stiffness(&self) -> f64 {
        let omega = 2.0 * std::f64::consts::PI / self.response;
        omega * omega
    }

    pub fn damping(&self) -> f64 {
        2.0 * self.damping_fraction * self.stiffness().sqrt()
    }

    /// Sample the motion from `from` toward `to` with
    /// initial velocity `v0` at time `t` seconds. Closed
    /// form for the under-, critically-, and over-damped
    /// regimes.
    pub fn sample6(&self, from: f64, to: f64, v0: f64, t: f64) -> SpringSample6 {
        if t <= 0.0 {
            return SpringSample6 {
                value: from,
                velocity: v0,
            };
        }
        let omega = self.stiffness().sqrt();
        let zeta = self.damping_fraction;
        let x0 = from - to;
        let (x, v) = if zeta < 1.0 {
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let a = x0;
            let b = (v0 + zeta * omega * x0) / wd;
            let e = (-zeta * omega * t).exp();
            let (s, c) = (wd * t).sin_cos();
            let x = e * (a * c + b * s);
            let v = e * ((b * wd - zeta * omega * a) * c - (a * wd + zeta * omega * b) * s);
            (x, v)
        } else if (zeta - 1.0).abs() < 1e-9 {
            let e = (-omega * t).exp();
            let a = x0;
            let b = v0 + omega * x0;
            let x = e * (a + b * t);
            let v = e * (b - omega * (a + b * t));
            (x, v)
        } else {
            let disc = omega * (zeta * zeta - 1.0).sqrt();
            let r1 = -zeta * omega + disc;
            let r2 = -zeta * omega - disc;
            let a = (v0 - r2 * x0) / (r1 - r2);
            let b = x0 - a;
            let x = a * (r1 * t).exp() + b * (r2 * t).exp();
            let v = a * r1 * (r1 * t).exp() + b * r2 * (r2 * t).exp();
            (x, v)
        };
        SpringSample6 {
            value: to + x,
            velocity: v,
        }
    }

    /// Whether the motion has settled at time `t`: both
    /// displacement and velocity inside `epsilon`.
    pub fn is_settled6(&self, from: f64, to: f64, v0: f64, t: f64, epsilon: f64) -> bool {
        let s = self.sample6(from, to, v0, t);
        (s.value - to).abs() <= epsilon && s.velocity.abs() <= epsilon
    }

    /// The first time (scanning at 1 ms steps up to
    /// `max_t`) at which the motion is settled and stays
    /// settled for the rest of the scan.
    pub fn settle_time6(&self, from: f64, to: f64, v0: f64, epsilon: f64, max_t: f64) -> Option<f64> {
        let steps = (max_t * 1000.0) as usize;
        let mut settled_since: Option<usize> = None;
        for step in 0..=steps {
            let t = step as f64 / 1000.0;
            if self.is_settled6(from, to, v0, t, epsilon) {
                if settled_since.is_none() {
                    settled_since = Some(step);
                }
            } else {
                settled_since = None;
            }
        }
        settled_since.map(|s| s as f64 / 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn for_each_diff_insert_delete_keep() {
        let diff = diff_for_each6(&ids(&["a", "b", "c"]), &ids(&["a", "x", "c"])).unwrap();
        assert_eq!(diff.kept, ids(&["a", "c"]));
        assert_eq!(diff.inserted, vec![("x".to_string(), 1)]);
        assert_eq!(diff.deleted, vec![("b".to_string(), 1)]);
        assert!(diff.moved.is_empty());
        assert_eq!(diff.surviving_count6(), 2);
    }

    #[test]
    fn for_each_diff_detects_moves_by_lcs() {
        // c jumps to the front: a and b keep their relative
        // order (LCS), c is the move.
        let diff = diff_for_each6(&ids(&["a", "b", "c"]), &ids(&["c", "a", "b"])).unwrap();
        assert_eq!(diff.kept, ids(&["a", "b"]));
        assert_eq!(
            diff.moved,
            vec![ForEachMove6 {
                id: "c".to_string(),
                from_index: 2,
                to_index: 0,
            }]
        );
        // Full reversal: one survivor stays, two move.
        let diff = diff_for_each6(&ids(&["a", "b", "c"]), &ids(&["c", "b", "a"])).unwrap();
        assert_eq!(diff.kept.len(), 1);
        assert_eq!(diff.moved.len(), 2);
    }

    #[test]
    fn for_each_diff_refuses_duplicates() {
        assert!(matches!(
            diff_for_each6(&ids(&["a", "a"]), &ids(&["a"])),
            Err(ForEachError6::DuplicateId(_))
        ));
        assert!(matches!(
            diff_for_each6(&ids(&["a"]), &ids(&["a", "a"])),
            Err(ForEachError6::DuplicateId(_))
        ));
        let empty = diff_for_each6(&[], &[]).unwrap();
        assert_eq!(empty.surviving_count6(), 0);
    }

    #[test]
    fn priority_groups_serve_highest_first() {
        // 100 points: the priority-1 child takes its 80
        // first; the priority-0 group shares the remaining
        // 20 in proportion to ideal (30:10 -> 15:5).
        let children = vec![
            PriorityChild6::flexible("low-a", 0.0, 30.0, 100.0, 0.0),
            PriorityChild6::fixed("high", 80.0, 1.0),
            PriorityChild6::flexible("low-b", 0.0, 10.0, 100.0, 0.0),
        ];
        let alloc = allocate_priority_groups6(&children, 100.0);
        assert_eq!(alloc.sizes[1], 80.0);
        assert!((alloc.sizes[0] - 15.0).abs() < 0.01);
        assert!((alloc.sizes[2] - 5.0).abs() < 0.01);
        assert!(alloc.leftover.abs() < 0.01);
    }

    #[test]
    fn priority_allocation_floors_at_min_and_overflows() {
        // Minimums alone exceed the proposal: sizes floor
        // at min and leftover goes negative.
        let children = vec![
            PriorityChild6::flexible("a", 60.0, 80.0, 100.0, 1.0),
            PriorityChild6::flexible("b", 60.0, 80.0, 100.0, 0.0),
        ];
        let alloc = allocate_priority_groups6(&children, 100.0);
        assert_eq!(alloc.sizes, vec![80.0, 60.0]);
        assert_eq!(alloc.leftover, -40.0);
    }

    #[test]
    fn spacer_absorbs_leftover() {
        let children = vec![
            PriorityChild6::fixed("label", 50.0, 0.0),
            PriorityChild6::spacer("gap", 8.0),
            PriorityChild6::fixed("button", 30.0, 0.0),
        ];
        let alloc = allocate_priority_groups6(&children, 200.0);
        assert_eq!(alloc.sizes[0], 50.0);
        assert_eq!(alloc.sizes[2], 30.0);
        assert_eq!(alloc.sizes[1], 120.0);
        assert_eq!(alloc.leftover, 0.0);
    }

    #[test]
    fn spring_underdamped_overshoots_and_settles() {
        let spring = Spring6::new(0.5, 0.5);
        let start = spring.sample6(0.0, 100.0, 0.0, 0.0);
        assert_eq!(start.value, 0.0);
        // Overshoot: some sample passes the target.
        let mut overshot = false;
        for step in 0..200 {
            let s = spring.sample6(0.0, 100.0, 0.0, step as f64 * 0.01);
            if s.value > 100.0 {
                overshot = true;
            }
        }
        assert!(overshot);
        let settle = spring.settle_time6(0.0, 100.0, 0.0, 0.5, 5.0).unwrap();
        assert!(settle > 0.5 && settle < 5.0);
        assert!(spring.is_settled6(0.0, 100.0, 0.0, settle, 0.5));
    }

    #[test]
    fn spring_critical_and_overdamped_do_not_overshoot() {
        for zeta in [1.0, 1.5] {
            let spring = Spring6::new(0.5, zeta);
            for step in 0..300 {
                let s = spring.sample6(0.0, 100.0, 0.0, step as f64 * 0.01);
                assert!(s.value <= 100.0 + 1e-9, "zeta {zeta} overshot at {step}");
            }
        }
    }

    #[test]
    fn spring_carries_velocity_through_interruption() {
        let spring = Spring6::new(0.4, 0.7);
        let mid = spring.sample6(0.0, 100.0, 0.0, 0.15);
        assert!(mid.velocity > 0.0);
        // Retarget to 0 from the mid-flight state: the new
        // spring starts at the sampled position/velocity.
        let retargeted = spring.sample6(mid.value, 0.0, mid.velocity, 0.0);
        assert_eq!(retargeted.value, mid.value);
        assert_eq!(retargeted.velocity, mid.velocity);
        let later = spring.sample6(mid.value, 0.0, mid.velocity, 3.0);
        assert!(later.value.abs() < 0.5);
    }
}
