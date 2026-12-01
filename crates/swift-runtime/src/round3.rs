//! Swift runtime round 3 (Milestone 66).
//!
//! Second pass over generics, concurrency, actors, collections,
//! strings, regex, and formatting: a per-concrete-type witness
//! table cache, a task pool over `TaskRuntime`, an actor mailbox,
//! Swift-style string indexing, regex capture-group helpers, and
//! grouped number formatting.

use crate::collections::{SwiftArray, SwiftString};
use crate::concurrency::TaskGroup;
use crate::regex::SwiftRegex;
use crate::{Actor, SwiftError, TaskRuntime};
use std::collections::HashMap;

/// One concrete specialization: the type it was built for and
/// the witness methods it provides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WitnessTable {
    pub type_name: String,
    pub methods: Vec<String>,
}

/// Per-concrete-type witness tables: a generic function gets one
/// table per type it is specialized for.
#[derive(Debug, Default)]
pub struct WitnessTableCache {
    tables: HashMap<String, WitnessTable>,
}

impl WitnessTableCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, type_name: &str, methods: &[&str]) {
        self.tables.insert(
            type_name.to_string(),
            WitnessTable {
                type_name: type_name.to_string(),
                methods: methods.iter().map(|m| m.to_string()).collect(),
            },
        );
    }

    /// True when the specialization for `type_name` provides
    /// `method`.
    pub fn provides(&self, type_name: &str, method: &str) -> bool {
        self.tables
            .get(type_name)
            .map(|t| t.methods.iter().any(|m| m == method))
            .unwrap_or(false)
    }

    pub fn lookup(&self, type_name: &str) -> Option<&WitnessTable> {
        self.tables.get(type_name)
    }

    pub fn specialization_count(&self) -> usize {
        self.tables.len()
    }

    pub fn type_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tables.keys().cloned().collect();
        names.sort();
        names
    }
}

/// A pool of tasks run through one `TaskRuntime`, with results
/// collected in spawn order.
pub struct TaskPool {
    runtime: TaskRuntime,
    ids: Vec<u64>,
}

impl TaskPool {
    pub fn new() -> Self {
        Self {
            runtime: TaskRuntime::new(),
            ids: Vec::new(),
        }
    }

    /// Spawn a task returning `value` when it runs.
    pub fn spawn_value(&mut self, value: u64) -> u64 {
        let id = self.runtime.spawn(move |_| Ok(value));
        self.ids.push(id);
        id
    }

    /// Spawn a task that fails with `NotSendable`.
    pub fn spawn_failing(&mut self) -> u64 {
        let id = self
            .runtime
            .spawn(|_| Err(SwiftError::NotSendable { type_name: "Box".to_string() }));
        self.ids.push(id);
        id
    }

    pub fn task_count(&self) -> usize {
        self.ids.len()
    }

    /// Wait for every task, in spawn order.
    pub fn wait_all(&mut self) -> Vec<Result<u64, SwiftError>> {
        let ids = self.ids.clone();
        ids.into_iter()
            .map(|id| self.runtime.wait(id))
            .collect()
    }

    /// Sum of the successful results, ignoring failures.
    pub fn sum_successful(&mut self) -> u64 {
        self.wait_all()
            .into_iter()
            .filter_map(|r| r.ok())
            .sum()
    }
}

/// Run a `TaskGroup` of child tasks and collect results in add
/// order. A child error fails the whole group after the join.
pub fn run_task_group(bodies: Vec<u64>) -> Result<Vec<u64>, SwiftError> {
    let mut group = TaskGroup::new();
    for value in bodies {
        group.add(move |_| Ok(value));
    }
    group.wait_all()
}

/// A mailbox over an actor: messages queue up and are processed
/// serially, in arrival order, through the actor.
#[derive(Debug, Default)]
pub struct ActorMailbox {
    actor: Actor,
    pending: Vec<(String, u64)>,
    processed: Vec<String>,
}

impl ActorMailbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn send(&mut self, message: &str, value: u64) {
        self.pending.push((message.to_string(), value));
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Process every queued message through the actor, in
    /// arrival order. Returns the values in processing order.
    pub fn drain(&mut self) -> Vec<u64> {
        let mut results = Vec::new();
        let queued = std::mem::take(&mut self.pending);
        for (message, value) in queued {
            let message_for_log = message.clone();
            let got = self.actor.call(|state| {
                state.counter += value;
                state.log.push(message_for_log);
                state.counter
            });
            self.processed.push(message);
            results.push(got);
        }
        results
    }

    pub fn processed_order(&self) -> &[String] {
        &self.processed
    }

    pub fn actor_counter(&self) -> u64 {
        self.actor.counter()
    }
}

/// Swift-style string indexing over a `SwiftString`: indices are
/// character offsets, not byte offsets.
pub struct StringIndex;

impl StringIndex {
    /// Character index after the character at `index`, or None
    /// when `index` is the last character or out of range.
    pub fn index_after(s: &SwiftString, index: usize) -> Option<usize> {
        let count = s.count();
        if index + 1 < count {
            Some(index + 1)
        } else {
            None
        }
    }

    /// Character index before the character at `index`, or None
    /// at the start.
    pub fn index_before(s: &SwiftString, index: usize) -> Option<usize> {
        if index > 0 && index < s.count() {
            Some(index - 1)
        } else {
            None
        }
    }

    /// Number of characters between `start` and `end`.
    pub fn distance(s: &SwiftString, start: usize, end: usize) -> Option<usize> {
        let count = s.count();
        if start <= end && end <= count {
            Some(end - start)
        } else {
            None
        }
    }

    /// The first `n` characters as a new string.
    pub fn prefix_up_to(s: &SwiftString, n: usize) -> SwiftString {
        SwiftString::new(&s.as_str().chars().take(n).collect::<String>())
    }

    /// The characters from `n` onward as a new string.
    pub fn suffix_from(s: &SwiftString, n: usize) -> SwiftString {
        SwiftString::new(&s.as_str().chars().skip(n).collect::<String>())
    }
}

/// Capture-group text for the first match of `regex` in `text`:
/// group 0 is the whole match, then one entry per group.
pub fn first_match_groups(regex: &SwiftRegex, text: &str) -> Option<Vec<Option<String>>> {
    let m = regex.first_match(text)?;
    let mut out = vec![Some(m.text(text).to_string())];
    for i in 1..=m.groups.len() {
        out.push(m.group_text(text, i).map(|t| t.to_string()));
    }
    Some(out)
}

/// All matches of `regex` in `text`, each as its group texts.
pub fn all_match_groups(regex: &SwiftRegex, text: &str) -> Vec<Vec<Option<String>>> {
    regex
        .matches(text)
        .iter()
        .map(|m| {
            let mut out = vec![Some(m.text(text).to_string())];
            for i in 1..=m.groups.len() {
                out.push(m.group_text(text, i).map(|t| t.to_string()));
            }
            out
        })
        .collect()
}

/// Format an integer with thousands separators: 1000000 ->
/// "1,000,000", -42 -> "-42".
pub fn format_grouped(value: i64) -> String {
    let negative = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if negative {
        format!("-{out}")
    } else {
        out
    }
}

/// Format a float with grouped thousands and exactly `places`
/// decimals: 1234567.891 with 2 places -> "1,234,567.89".
pub fn format_decimal(value: f64, places: usize) -> String {
    let rounded = format!("{value:.places$}");
    let (int_part, frac_part) = match rounded.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rounded.as_str(), None),
    };
    let int_value: i64 = int_part.parse().unwrap_or(0);
    match frac_part {
        Some(frac) => format!("{}.{}", format_grouped(int_value), frac),
        None => format_grouped(int_value),
    }
}

/// A `SwiftArray` sorted by a key the caller computes, keeping
/// equal keys in their original order.
pub fn sorted_by_key<T: Clone + PartialEq, K: Ord, F: FnMut(&T) -> K>(
    array: &SwiftArray<T>,
    mut key: F,
) -> SwiftArray<T> {
    let mut items: Vec<T> = array.as_slice().to_vec();
    items.sort_by_key(|item| key(item));
    SwiftArray::from_vec(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn witness_tables_are_per_concrete_type() {
        let mut cache = WitnessTableCache::new();
        cache.register("Int", &["add", "compare"]);
        cache.register("String", &["concat", "compare"]);
        cache.register("Double", &["add"]);
        assert!(cache.provides("Int", "add"));
        assert!(!cache.provides("Int", "concat"));
        assert!(cache.provides("String", "compare"));
        assert!(!cache.provides("Bool", "add"));
        assert_eq!(cache.specialization_count(), 3);
        assert_eq!(cache.type_names(), vec!["Double", "Int", "String"]);
        assert_eq!(cache.lookup("Double").unwrap().methods, vec!["add"]);
    }

    #[test]
    fn task_pool_collects_results_in_spawn_order() {
        let mut pool = TaskPool::new();
        for v in 0..21 {
            pool.spawn_value(v);
        }
        pool.spawn_failing();
        assert_eq!(pool.task_count(), 22);
        let results = pool.wait_all();
        assert_eq!(results.len(), 22);
        for (i, r) in results.iter().enumerate().take(21) {
            assert_eq!(*r, Ok(i as u64));
        }
        assert!(results[21].is_err());
    }

    #[test]
    fn task_pool_sums_successful_results() {
        let mut pool = TaskPool::new();
        for _ in 0..21 {
            pool.spawn_value(2);
        }
        pool.spawn_failing();
        assert_eq!(pool.sum_successful(), 42);
    }

    #[test]
    fn task_group_runs_children_in_add_order() {
        let results = run_task_group((0..21).collect()).unwrap();
        assert_eq!(results.len(), 21);
        assert_eq!(results.iter().sum::<u64>(), 210);
        assert_eq!(results[20], 20);
    }

    #[test]
    fn actor_mailbox_processes_in_arrival_order() {
        let mut mailbox = ActorMailbox::new();
        for i in 0..21 {
            mailbox.send(&format!("msg{i}"), 1);
        }
        assert_eq!(mailbox.pending_count(), 21);
        let results = mailbox.drain();
        assert_eq!(results.len(), 21);
        assert_eq!(results[20], 21);
        assert_eq!(mailbox.actor_counter(), 21);
        assert_eq!(mailbox.processed_order()[0], "msg0");
        assert_eq!(mailbox.processed_order()[20], "msg20");
        assert_eq!(mailbox.pending_count(), 0);
    }

    #[test]
    fn string_index_moves_by_character() {
        let s = SwiftString::new("hello swift");
        assert_eq!(StringIndex::index_after(&s, 0), Some(1));
        assert_eq!(StringIndex::index_after(&s, 10), None);
        assert_eq!(StringIndex::index_before(&s, 5), Some(4));
        assert_eq!(StringIndex::index_before(&s, 0), None);
        assert_eq!(StringIndex::distance(&s, 0, 5), Some(5));
        assert_eq!(StringIndex::distance(&s, 6, 5), None);
        assert_eq!(StringIndex::prefix_up_to(&s, 5).as_str(), "hello");
        assert_eq!(StringIndex::suffix_from(&s, 6).as_str(), "swift");
        let unicode = SwiftString::new("héllo");
        assert_eq!(unicode.count(), 5);
        assert_eq!(StringIndex::prefix_up_to(&unicode, 2).as_str(), "hé");
    }

    #[test]
    fn regex_groups_return_capture_text() {
        let re = SwiftRegex::new(r"(\d+)-(\d+)").unwrap();
        let groups = first_match_groups(&re, "range 21-42 done").unwrap();
        assert_eq!(groups[0].as_deref(), Some("21-42"));
        assert_eq!(groups[1].as_deref(), Some("21"));
        assert_eq!(groups[2].as_deref(), Some("42"));
        assert!(first_match_groups(&re, "no digits").is_none());
        let all = all_match_groups(&re, "1-2 and 3-4");
        assert_eq!(all.len(), 2);
        assert_eq!(all[1][1].as_deref(), Some("3"));
    }

    #[test]
    fn grouped_numbers_format_with_commas() {
        assert_eq!(format_grouped(1_000_000), "1,000,000");
        assert_eq!(format_grouped(42), "42");
        assert_eq!(format_grouped(-1_234), "-1,234");
        assert_eq!(format_grouped(0), "0");
        assert_eq!(format_decimal(1_234_567.891, 2), "1,234,567.89");
        assert_eq!(format_decimal(42.0, 2), "42.00");
    }

    #[test]
    fn sorted_by_key_is_stable() {
        let array = SwiftArray::from_vec(vec![3u64, 1, 2, 1]);
        let sorted = sorted_by_key(&array, |v| *v);
        assert_eq!(sorted.as_slice(), &[1, 1, 2, 3]);
    }
}
