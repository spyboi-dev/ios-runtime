//! Swift runtime round 5 (Milestone 78): task-tree
//! deadlines, actor reentrancy, grapheme edge cases, and
//! typed result-builder branches.
//!
//! Deadlines ride on the real `TaskTree4`: each node gets an
//! effective deadline (its own, clamped by its parent's, the
//! way structured concurrency inherits cancellation), and
//! advancing the caller clock cancels every expired subtree
//! through the tree's own cancellation, so blocked bodies
//! unwind with `TaskCancelled` exactly as a manual cancel
//! would unwind them.
//!
//! The reentrant actor models Swift actor semantics at the
//! step level: a message body runs until it suspends, and
//! only then may the next queued message interleave. A body
//! that never suspends runs to completion with no
//! interleaving, which is the guarantee actor code relies on
//! between suspension points.
//!
//! Grapheme segmentation gains UAX #29 rule GB9c, the
//! Indic-conjunct rule round 4 left out: a consonant, linker
//! (virama), consonant sequence is one `Character`. The
//! classification covers the Devanagari block; other Indic
//! scripts keep round 4 behavior and are named as such.
//!
//! The builder round adds the typed `Either` form of
//! `buildEither` (Swift passes a sum of the two branch
//! results, not two optionals) plus `buildExpression` and
//! partial-result accumulation, composed in one test the way
//! a `@ViewBuilder` body with if/else, an optional, and a
//! for loop composes.

use super::round4::{grapheme_clusters, TaskTree4, TreeTaskHandle4};
use super::SwiftError;
use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------
// Deadlines over the task tree
// ---------------------------------------------------------------

/// A `TaskTree4` with per-node deadlines on a caller clock.
/// A child's effective deadline is the earlier of its own
/// and its parent's effective deadline.
pub struct DeadlineTree5 {
    tree: TaskTree4,
    deadlines: HashMap<usize, f64>,
}

impl DeadlineTree5 {
    pub fn new() -> Self {
        Self {
            tree: TaskTree4::new(),
            deadlines: HashMap::new(),
        }
    }

    pub fn spawn_root<F>(&mut self, body: F, deadline: Option<f64>) -> usize
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        let node = self.tree.spawn_root(body);
        if let Some(d) = deadline {
            self.deadlines.insert(node, d);
        }
        node
    }

    pub fn spawn_child<F>(
        &mut self,
        parent: usize,
        body: F,
        deadline: Option<f64>,
    ) -> Result<usize, SwiftError>
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        let node = self.tree.spawn_child(parent, body)?;
        let effective = match (deadline, self.deadlines.get(&parent).copied()) {
            (Some(own), Some(parent_d)) => Some(own.min(parent_d)),
            (Some(own), None) => Some(own),
            (None, parent_d) => parent_d,
        };
        if let Some(d) = effective {
            self.deadlines.insert(node, d);
        }
        Ok(node)
    }

    /// The node's effective deadline, if it has one.
    pub fn deadline(&self, node: usize) -> Option<f64> {
        self.deadlines.get(&node).copied()
    }

    /// Seconds left before the deadline at `now`.
    pub fn remaining(&self, node: usize, now: f64) -> Option<f64> {
        self.deadline(node).map(|d| d - now)
    }

    /// Advance the clock: cancel every node whose deadline
    /// has passed (through the tree, so descendants cancel
    /// with it). Returns the expired nodes, deepest first.
    pub fn advance_clock(&mut self, now: f64) -> Vec<usize> {
        let mut expired: Vec<usize> = self
            .deadlines
            .iter()
            .filter(|(node, d)| **d <= now && !self.tree.is_cancelled(**node))
            .map(|(node, _)| *node)
            .collect();
        expired.sort_by_key(|n| std::cmp::Reverse(self.tree.depth(*n)));
        for node in &expired {
            let _ = self.tree.cancel(*node);
        }
        expired
    }

    /// Cancellation check at `now`: an expired deadline is a
    /// cancellation even before `advance_clock` runs.
    pub fn check(&self, node: usize, now: f64) -> Result<(), SwiftError> {
        if let Some(d) = self.deadline(node) {
            if d <= now {
                return Err(SwiftError::TaskCancelled { id: node as u64 });
            }
        }
        if self.tree.is_cancelled(node) {
            return Err(SwiftError::TaskCancelled { id: node as u64 });
        }
        Ok(())
    }

    pub fn is_cancelled(&self, node: usize) -> bool {
        self.tree.is_cancelled(node)
    }

    pub fn wait(&mut self, node: usize) -> Result<u64, SwiftError> {
        self.tree.wait(node)
    }

    pub fn node_count(&self) -> usize {
        self.tree.node_count()
    }
}

impl Default for DeadlineTree5 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// Actor reentrancy
// ---------------------------------------------------------------

/// One step of an actor message body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step5 {
    /// Add to the actor's counter and log the step.
    Work(u64),
    /// A suspension point: the next queued message may run.
    Suspend,
}

/// A message: a name and its body steps.
#[derive(Debug, Clone)]
pub struct Message5 {
    pub name: String,
    pub steps: Vec<Step5>,
}

/// An actor whose message bodies are step lists. The
/// scheduler runs one body at a time; at a suspension point
/// the body goes to the back of the queue and the next
/// message runs, which is Swift's actor reentrancy. Between
/// suspension points a body is never interleaved.
#[derive(Debug, Default)]
pub struct ReentrantActor5 {
    counter: u64,
    queue: VecDeque<(Message5, usize)>,
    log: Vec<String>,
    completed: Vec<(String, u64)>,
}

impl ReentrantActor5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn send(&mut self, message: Message5) {
        self.queue.push_back((message, 0));
    }

    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    pub fn counter(&self) -> u64 {
        self.counter
    }

    /// Step log: `name:work(n)` and `name:suspend` entries
    /// in execution order.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// (message name, counter at completion) in completion
    /// order.
    pub fn completed(&self) -> &[(String, u64)] {
        &self.completed
    }

    /// Run until the queue drains.
    pub fn run_until_idle(&mut self) {
        while let Some((message, mut next)) = self.queue.pop_front() {
            let mut suspended = false;
            while next < message.steps.len() {
                match message.steps[next] {
                    Step5::Work(n) => {
                        self.counter += n;
                        self.log.push(format!("{}:work({n})", message.name));
                        next += 1;
                    }
                    Step5::Suspend => {
                        self.log.push(format!("{}:suspend", message.name));
                        next += 1;
                        suspended = true;
                        break;
                    }
                }
            }
            if suspended && next < message.steps.len() {
                self.queue.push_back((message, next));
            } else {
                self.completed.push((message.name.clone(), self.counter));
            }
        }
    }
}

// ---------------------------------------------------------------
// Grapheme GB9c (Indic conjuncts)
// ---------------------------------------------------------------

/// Indic_Conjunct_Break classes for the Devanagari block,
/// the subset GB9c needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Incb5 {
    Consonant,
    Linker,
    Extend,
    Other,
}

fn incb5(c: char) -> Incb5 {
    let cp = c as u32;
    match cp {
        // Virama and ZWJ act as linkers in Devanagari conjuncts.
        0x094D | 0x200D => Incb5::Linker,
        // Consonants: ka..ha, the nukta forms, and the
        // additional consonants.
        0x0915..=0x0939 | 0x0958..=0x095F | 0x0972..=0x0977 | 0x0979..=0x097A
        | 0x097E..=0x097F => Incb5::Consonant,
        // Combining marks that may sit inside a conjunct.
        0x0900..=0x0902 | 0x093A | 0x093C | 0x0941..=0x0948 | 0x094E..=0x094F
        | 0x0951..=0x0957 | 0x0962..=0x0963 => Incb5::Extend,
        _ => Incb5::Other,
    }
}

/// GB9c: no break before a Linker that follows a Consonant
/// (with only Extend/Linker between), and no break before a
/// Consonant that follows a Linker.
fn gb9c_no_break(prev: &[Incb5], next: Incb5) -> bool {
    if next != Incb5::Linker && next != Incb5::Consonant {
        return false;
    }
    // Walk back over Extend/Linker to the last Consonant or
    // Linker that anchors the conjunct.
    let mut anchor = Incb5::Other;
    for class in prev.iter().rev() {
        match class {
            Incb5::Extend | Incb5::Linker => {
                if *class == Incb5::Linker && anchor == Incb5::Other {
                    anchor = Incb5::Linker;
                }
            }
            Incb5::Consonant => {
                anchor = Incb5::Consonant;
                break;
            }
            Incb5::Other => break,
        }
    }
    match (anchor, next) {
        (Incb5::Consonant, Incb5::Linker) => true,
        (Incb5::Linker, Incb5::Consonant) => true,
        (Incb5::Consonant, Incb5::Consonant) => {
            // Consonant x Consonant only when a Linker sits
            // between them.
            prev.iter().rev().any(|c| *c == Incb5::Linker)
                && prev
                    .iter()
                    .rev()
                    .take_while(|c| matches!(c, Incb5::Extend | Incb5::Linker))
                    .any(|c| *c == Incb5::Linker)
        }
        _ => false,
    }
}

/// Extended grapheme clusters with GB9c applied: round 4's
/// segmentation, with Indic-conjunct breaks removed.
pub fn grapheme_clusters5(s: &str) -> Vec<&str> {
    let base = grapheme_clusters(s);
    if base.len() < 2 {
        return base;
    }
    let mut out: Vec<&str> = Vec::new();
    let mut current: &str = base[0];
    let mut prev_classes: Vec<Incb5> = base[0].chars().map(incb5).collect();
    for cluster in &base[1..] {
        let first = cluster.chars().next().map(incb5).unwrap_or(Incb5::Other);
        if gb9c_no_break(&prev_classes, first) {
            // Merge: extend the current cluster over this one.
            let start = current.as_ptr() as usize - s.as_ptr() as usize;
            let end = start + current.len() + cluster.len();
            current = &s[start..end];
        } else {
            out.push(current);
            current = cluster;
            prev_classes.clear();
        }
        prev_classes.extend(cluster.chars().map(incb5));
    }
    out.push(current);
    out
}

/// Swift's `String.count` with GB9c applied.
pub fn grapheme_count5(s: &str) -> usize {
    grapheme_clusters5(s).len()
}

// ---------------------------------------------------------------
// Typed result-builder branches
// ---------------------------------------------------------------

/// The sum a conditional branch produces: Swift's
/// `buildEither(first:)` / `buildEither(second:)` argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Either5<L, R> {
    First(L),
    Second(R),
}

/// Result-builder combinators in the typed form: branches
/// arrive as an `Either5`, partial results accumulate by
/// flattening, and `build_final_result` is the identity the
/// compiler inserts at the end of a builder body.
pub struct Builder5;

impl Builder5 {
    /// `buildExpression`: one expression becomes a partial
    /// result of one element.
    pub fn build_expression<T>(value: T) -> Vec<T> {
        vec![value]
    }

    /// `buildBlock`: concatenate the partial results.
    pub fn build_block<T>(partials: Vec<Vec<T>>) -> Vec<T> {
        partials.into_iter().flatten().collect()
    }

    /// `buildEither`: the taken branch's partial result.
    pub fn build_either<T>(either: Either5<Vec<T>, Vec<T>>) -> Vec<T> {
        match either {
            Either5::First(v) | Either5::Second(v) => v,
        }
    }

    /// `buildOptional`: an absent branch contributes nothing.
    pub fn build_optional<T>(partial: Option<Vec<T>>) -> Vec<T> {
        partial.unwrap_or_default()
    }

    /// `buildArray`: a for loop's per-iteration results.
    pub fn build_array<T>(groups: Vec<Vec<T>>) -> Vec<T> {
        groups.into_iter().flatten().collect()
    }

    /// `buildFinalResult`: the accumulated partials become
    /// the builder's value.
    pub fn build_final_result<T>(partials: Vec<Vec<T>>) -> Vec<T> {
        Self::build_block(partials)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn deadline_cancels_expired_subtree_only() {
        let (started_tx, started_rx) = channel::<()>();
        let (_release_tx, release_rx) = channel::<u64>();
        let mut tree = DeadlineTree5::new();
        let root = tree.spawn_root(
            move |handle| {
                let _child = handle.spawn_child(move |child_handle| {
                    started_tx.send(()).unwrap();
                    child_handle.await_value(release_rx)
                })?;
                handle.wait_subtree()?;
                Ok(7)
            },
            Some(10.0),
        );
        started_rx.recv().unwrap();
        // Before the deadline nothing expires.
        assert!(tree.advance_clock(5.0).is_empty());
        assert!(tree.check(root, 5.0).is_ok());
        assert_eq!(tree.remaining(root, 5.0), Some(5.0));
        // At the deadline the root (and its child with it)
        // cancels; the blocked child unwinds cancelled.
        assert_eq!(tree.advance_clock(10.0), vec![root]);
        assert!(tree.is_cancelled(root));
        assert!(matches!(
            tree.check(root, 10.0),
            Err(SwiftError::TaskCancelled { .. })
        ));
        assert!(matches!(
            tree.wait(root),
            Err(SwiftError::TaskCancelled { .. })
        ));
    }

    #[test]
    fn child_deadline_clamps_to_parent() {
        let mut tree = DeadlineTree5::new();
        let root = tree.spawn_root(|_| Ok(1), Some(10.0));
        let child = tree.spawn_child(root, |_| Ok(2), Some(50.0)).unwrap();
        let grandchild = tree.spawn_child(child, |_| Ok(3), None).unwrap();
        assert_eq!(tree.deadline(child), Some(10.0));
        assert_eq!(tree.deadline(grandchild), Some(10.0));
        assert_eq!(tree.wait(root).unwrap(), 1);
        assert_eq!(tree.wait(child).unwrap(), 2);
        assert_eq!(tree.wait(grandchild).unwrap(), 3);
    }

    #[test]
    fn actor_reentrancy_interleaves_only_at_suspension() {
        let mut actor = ReentrantActor5::new();
        actor.send(Message5 {
            name: "a".into(),
            steps: vec![Step5::Work(1), Step5::Suspend, Step5::Work(10)],
        });
        actor.send(Message5 {
            name: "b".into(),
            steps: vec![Step5::Work(100)],
        });
        actor.run_until_idle();
        assert_eq!(
            actor.log(),
            ["a:work(1)", "a:suspend", "b:work(100)", "a:work(10)"]
        );
        // b completed while a was suspended, and saw a's
        // first step: counter 101 at b's completion.
        assert_eq!(actor.completed(), [("b".to_string(), 101), ("a".to_string(), 111)]);
        assert_eq!(actor.counter(), 111);
    }

    #[test]
    fn actor_without_suspension_never_interleaves() {
        let mut actor = ReentrantActor5::new();
        actor.send(Message5 {
            name: "a".into(),
            steps: vec![Step5::Work(1), Step5::Work(2)],
        });
        actor.send(Message5 {
            name: "b".into(),
            steps: vec![Step5::Work(3)],
        });
        actor.run_until_idle();
        assert_eq!(actor.log(), ["a:work(1)", "a:work(2)", "b:work(3)"]);
        assert_eq!(actor.completed(), [("a".to_string(), 3), ("b".to_string(), 6)]);
    }

    #[test]
    fn grapheme_edge_cases_hold() {
        // ZWJ family, flag pair, keycap, skin tone, CRLF,
        // combining mark: one Character each.
        assert_eq!(grapheme_count5("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"), 1);
        assert_eq!(grapheme_count5("\u{1F1EE}\u{1F1F3}"), 1);
        assert_eq!(grapheme_count5("1\u{FE0F}\u{20E3}"), 1);
        assert_eq!(grapheme_count5("\u{1F44D}\u{1F3FD}"), 1);
        assert_eq!(grapheme_count5("\r\n"), 1);
        assert_eq!(grapheme_count5("e\u{301}"), 1);
        // Three regional indicators: a pair plus a single.
        assert_eq!(grapheme_count5("\u{1F1EE}\u{1F1F3}\u{1F1FA}"), 2);
    }

    #[test]
    fn grapheme_gb9c_joins_indic_conjuncts() {
        // ksha: ka + virama + ssa is one Character.
        let ksha = "\u{0915}\u{094D}\u{0937}";
        assert_eq!(grapheme_count5(ksha), 1);
        // ktra: ka + virama + ta + virama + ra.
        assert_eq!(grapheme_count5("\u{0915}\u{094D}\u{0924}\u{094D}\u{0930}"), 1);
        // Two conjuncts side by side stay two Characters.
        assert_eq!(grapheme_count5(&format!("{ksha}{ksha}")), 2);
        // A plain consonant pair with no virama breaks.
        assert_eq!(grapheme_count5("\u{0915}\u{0915}"), 2);
    }

    #[test]
    fn builder_composes_branches_optionals_and_loops() {
        let flag = true;
        let maybe: Option<i32> = None;
        let built = Builder5::build_final_result(vec![
            Builder5::build_expression(1),
            Builder5::build_either(if flag {
                Either5::First(vec![2, 3])
            } else {
                Either5::Second(vec![9])
            }),
            Builder5::build_optional(maybe.map(|v| vec![v])),
            Builder5::build_array((4..=5).map(|n| vec![n]).collect()),
        ]);
        assert_eq!(built, vec![1, 2, 3, 4, 5]);
        // The other branch and a present optional.
        let built = Builder5::build_final_result(vec![
            Builder5::build_either(Either5::Second(vec![9])),
            Builder5::build_optional(Some(vec![10])),
        ]);
        assert_eq!(built, vec![9, 10]);
    }
}
