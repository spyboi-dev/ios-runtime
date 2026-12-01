//! Swift runtime round 2.
//!
//! Milestone 57. Second pass over the Swift standard library
//! surface: more `String`/`Array`/`Dictionary`/`Optional`/
//! `Result` operations, a throwing async stream and a bounded
//! async channel, a `FetchDescriptor` for SwiftData, an
//! observation registrar, tagged test suites, and attached
//! macro expansion. Everything here is in-memory and
//! deterministic; the async pieces run synchronously over
//! buffered values because there is no executor on this host.

use crate::collections::{
    SwiftArray, SwiftDictionary, SwiftOptional, SwiftResult, SwiftString,
};
use crate::swiftdata::{FetchPredicate, ModelContainer, ModelEntity, SwiftDataValue};
use crate::SwiftError;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

// ------------------------------------------------------------ SwiftString

impl SwiftString {
    /// First `n` characters, or the whole string when shorter.
    pub fn prefix(&self, n: usize) -> Self {
        Self(self.0.chars().take(n).collect())
    }

    /// Last `n` characters, or the whole string when shorter.
    pub fn suffix(&self, n: usize) -> Self {
        let count = self.count();
        let skip = count.saturating_sub(n);
        Self(self.0.chars().skip(skip).collect())
    }

    /// The string without its first `n` characters.
    pub fn drop_first(&self, n: usize) -> Self {
        Self(self.0.chars().skip(n).collect())
    }

    /// The string without its last `n` characters.
    pub fn drop_last(&self, n: usize) -> Self {
        let count = self.count();
        let keep = count.saturating_sub(n);
        Self(self.0.chars().take(keep).collect())
    }

    /// First letter uppercased, the rest lowercased.
    pub fn capitalized(&self) -> Self {
        let mut chars = self.0.chars();
        match chars.next() {
            None => Self::new(""),
            Some(first) => {
                let mut out: String = first.to_uppercase().collect();
                out.push_str(&chars.as_str().to_lowercase());
                Self(out)
            }
        }
    }

    /// Split on a multi-character separator.
    pub fn components(&self, separated_by: &str) -> Vec<SwiftString> {
        if separated_by.is_empty() {
            return vec![self.clone()];
        }
        self.0
            .split(separated_by)
            .map(SwiftString::new)
            .collect()
    }

    /// Lines split on `\n`, without the terminators.
    pub fn lines(&self) -> Vec<SwiftString> {
        self.0.lines().map(SwiftString::new).collect()
    }

    /// Scalar index `by` positions after `start`, or `None`
    /// when the offset walks off either end.
    pub fn index_offset(&self, start: usize, by: i64) -> Option<usize> {
        let target = start as i64 + by;
        if target < 0 || target as usize > self.count() {
            return None;
        }
        Some(target as usize)
    }

    /// Case-insensitive replacement; the original casing of the
    /// untouched parts is preserved.
    pub fn replacing_case_insensitive(&self, old: &str, new: &str) -> Self {
        if old.is_empty() {
            return self.clone();
        }
        let lower = self.0.to_lowercase();
        let needle = old.to_lowercase();
        let mut out = String::new();
        let mut rest = self.0.as_str();
        let mut search = lower.as_str();
        while let Some(pos) = search.find(&needle) {
            out.push_str(&rest[..pos]);
            out.push_str(new);
            rest = &rest[pos + old.len()..];
            search = &search[pos + needle.len()..];
        }
        out.push_str(rest);
        Self(out)
    }
}

/// Join a slice of strings with a separator.
pub fn join_strings(items: &[SwiftString], separator: &str) -> SwiftString {
    let parts: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    SwiftString::new(&parts.join(separator))
}

// ------------------------------------------------------------ SwiftArray

impl<T: Clone + PartialEq> SwiftArray<T> {
    /// Map, dropping `None` results.
    pub fn compact_map<U: Clone + PartialEq, F: FnMut(&T) -> Option<U>>(
        &self,
        mut f: F,
    ) -> SwiftArray<U> {
        SwiftArray::from_vec(self.as_slice().iter().filter_map(|v| f(v)).collect())
    }

    /// Map each element to an array, then flatten one level.
    pub fn flat_map<U: Clone + PartialEq, F: FnMut(&T) -> SwiftArray<U>>(
        &self,
        mut f: F,
    ) -> SwiftArray<U> {
        let mut out = Vec::new();
        for v in self.as_slice() {
            out.extend_from_slice(f(v).as_slice());
        }
        SwiftArray::from_vec(out)
    }

    /// The array without its first `n` elements.
    pub fn drop_first(&self, n: usize) -> SwiftArray<T> {
        SwiftArray::from_vec(self.as_slice().iter().skip(n).cloned().collect())
    }

    /// The array without its last `n` elements.
    pub fn drop_last(&self, n: usize) -> SwiftArray<T> {
        let len = self.count();
        let keep = len.saturating_sub(n);
        SwiftArray::from_vec(self.as_slice().iter().take(keep).cloned().collect())
    }

    /// First `n` elements.
    pub fn prefix(&self, n: usize) -> SwiftArray<T> {
        SwiftArray::from_vec(self.as_slice().iter().take(n).cloned().collect())
    }

    /// Remove every element matching the predicate, in place.
    pub fn remove_all_where<F: FnMut(&T) -> bool>(&mut self, mut f: F) {
        let kept: Vec<T> = self
            .as_slice()
            .iter()
            .filter(|v| !f(v))
            .cloned()
            .collect();
        *self = SwiftArray::from_vec(kept);
    }

    /// Swap the elements at two indices. Out-of-range indices
    /// are a typed error.
    pub fn swap_at(&mut self, a: usize, b: usize) -> Result<(), SwiftError> {
        if a >= self.count() || b >= self.count() {
            return Err(SwiftError::InvalidArgument {
                call: "swap_at index out of range",
                value: a.max(b) as u64,
            });
        }
        let mut v = self.as_slice().to_vec();
        v.swap(a, b);
        *self = SwiftArray::from_vec(v);
        Ok(())
    }

    /// True when every element satisfies the predicate. The
    /// empty array satisfies any predicate.
    pub fn all_satisfy<F: FnMut(&T) -> bool>(&self, mut f: F) -> bool {
        self.as_slice().iter().all(|v| f(v))
    }

    /// The minimum element under the comparator, or `None`.
    pub fn min_by<F: FnMut(&T, &T) -> std::cmp::Ordering>(&self, mut f: F) -> Option<&T> {
        self.as_slice().iter().min_by(|a, b| f(a, b))
    }

    /// The maximum element under the comparator, or `None`.
    pub fn max_by<F: FnMut(&T, &T) -> std::cmp::Ordering>(&self, mut f: F) -> Option<&T> {
        self.as_slice().iter().max_by(|a, b| f(a, b))
    }

    /// Index/value pairs, in order.
    pub fn enumerated(&self) -> Vec<(usize, T)> {
        self.as_slice()
            .iter()
            .enumerate()
            .map(|(i, v)| (i, v.clone()))
            .collect()
    }

    /// Deterministic shuffle from a seed (splitmix64). The same
    /// seed always gives the same order; there is no OS entropy
    /// source in the guest.
    pub fn shuffle_deterministic(&self, seed: u64) -> SwiftArray<T> {
        let mut v = self.as_slice().to_vec();
        let mut state = seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut next = move || {
            state = state.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^ (z >> 31)
        };
        for i in (1..v.len()).rev() {
            let j = (next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
        SwiftArray::from_vec(v)
    }
}

// ------------------------------------------------------------ SwiftDictionary

impl<K: Eq + Hash + Clone, V: Clone + PartialEq> SwiftDictionary<K, V> {
    /// Map the keys, keeping the values.
    pub fn map_keys<K2: Eq + Hash + Clone, F: FnMut(&K) -> K2>(
        &self,
        mut f: F,
    ) -> SwiftDictionary<K2, V> {
        let mut out = SwiftDictionary::new();
        for k in self.keys() {
            if let Some(v) = self.get(&k) {
                out.insert(f(&k), v.clone());
            }
        }
        out
    }

    /// Map the values, dropping `None` results.
    pub fn compact_map_values<U: Clone + PartialEq, F: FnMut(&V) -> Option<U>>(
        &self,
        mut f: F,
    ) -> SwiftDictionary<K, U> {
        let mut out = SwiftDictionary::new();
        for k in self.keys() {
            if let Some(v) = self.get(&k) {
                if let Some(u) = f(v) {
                    out.insert(k.clone(), u);
                }
            }
        }
        out
    }

    /// Remove every entry whose key/value pair matches.
    pub fn remove_all_where<F: FnMut(&K, &V) -> bool>(&mut self, mut f: F) {
        let doomed: Vec<K> = self
            .keys()
            .into_iter()
            .filter(|k| self.get(k).map(|v| f(k, v)).unwrap_or(false))
            .collect();
        for k in doomed {
            self.remove(&k);
        }
    }
}

impl<K: Eq + Hash + Clone + Ord, V: Clone + PartialEq> SwiftDictionary<K, V> {
    /// Keys in ascending order.
    pub fn sorted_keys(&self) -> Vec<K> {
        let mut keys = self.keys();
        keys.sort();
        keys
    }
}

// ------------------------------------------------------------ SwiftOptional

impl<T: Clone> SwiftOptional<T> {
    /// Pair two optionals; `None` when either is `None`.
    pub fn zip_with<U: Clone>(self, other: SwiftOptional<U>) -> SwiftOptional<(T, U)> {
        match (self, other) {
            (SwiftOptional::Some(a), SwiftOptional::Some(b)) => SwiftOptional::Some((a, b)),
            _ => SwiftOptional::None,
        }
    }
}

impl<T: Clone> SwiftOptional<SwiftOptional<T>> {
    /// Collapse one level of nesting: `Some(Some(x))` becomes
    /// `Some(x)`, anything else becomes `None`.
    pub fn flatten(self) -> SwiftOptional<T> {
        match self {
            SwiftOptional::Some(inner) => inner,
            SwiftOptional::None => SwiftOptional::None,
        }
    }
}

// ------------------------------------------------------------ SwiftResult

impl<T: Clone, E: Clone> SwiftResult<T, E> {
    /// Map the success value, propagating a typed error from the
    /// closure instead of panicking.
    pub fn try_map<U: Clone, F: FnOnce(T) -> Result<U, E>>(self, f: F) -> SwiftResult<U, E> {
        match self {
            SwiftResult::Ok(v) => match f(v) {
                Ok(u) => SwiftResult::Ok(u),
                Err(e) => SwiftResult::Err(e),
            },
            SwiftResult::Err(e) => SwiftResult::Err(e),
        }
    }

    /// The value, or the default produced from the error.
    pub fn unwrap_or_else<F: FnOnce(E) -> T>(self, f: F) -> T {
        match self {
            SwiftResult::Ok(v) => v,
            SwiftResult::Err(e) => f(e),
        }
    }

    /// True when `Ok` and the value satisfies the predicate.
    pub fn is_ok_and<F: FnOnce(&T) -> bool>(&self, f: F) -> bool {
        match self {
            SwiftResult::Ok(v) => f(v),
            SwiftResult::Err(_) => false,
        }
    }

    /// True when `Err` and the error satisfies the predicate.
    pub fn is_err_and<F: FnOnce(&E) -> bool>(&self, f: F) -> bool {
        match self {
            SwiftResult::Ok(_) => false,
            SwiftResult::Err(e) => f(e),
        }
    }
}

// ------------------------------------------------------------ Async streams

/// A throwing async stream: values are yielded in order, then
/// the stream finishes cleanly or with one error. Buffered in
/// memory; there is no executor, so `collect` drains the buffer.
pub struct AsyncThrowingStream<T, E: Clone> {
    values: VecDeque<T>,
    error: Option<E>,
    finished: bool,
}

impl<T, E: Clone> AsyncThrowingStream<T, E> {
    pub fn new() -> Self {
        Self {
            values: VecDeque::new(),
            error: None,
            finished: false,
        }
    }

    /// Yield one value. Returns false when the stream already
    /// finished.
    pub fn yield_value(&mut self, value: T) -> bool {
        if self.finished {
            return false;
        }
        self.values.push_back(value);
        true
    }

    /// Finish cleanly.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    /// Finish with an error.
    pub fn finish_with_error(&mut self, error: E) {
        self.error = Some(error);
        self.finished = true;
    }

    /// Drain every value, or the terminal error when one was set.
    pub fn collect(mut self) -> Result<Vec<T>, E> {
        if let Some(e) = self.error {
            return Err(e);
        }
        Ok(self.values.drain(..).collect())
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn pending_count(&self) -> usize {
        self.values.len()
    }
}

impl<T, E: Clone> Default for AsyncThrowingStream<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

/// Errors from a bounded async channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelError {
    /// The receiver (or sender) closed the channel.
    Closed,
    /// The bounded buffer is full.
    Full,
}

/// A bounded async channel. `send` fails with `Full` when the
/// buffer is at capacity and `Closed` after `close`; `recv`
/// returns `None` once the channel is closed and drained.
pub struct AsyncChannel<T> {
    values: VecDeque<T>,
    capacity: usize,
    closed: bool,
    sent: u64,
    received: u64,
}

impl<T> AsyncChannel<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            values: VecDeque::new(),
            capacity,
            closed: false,
            sent: 0,
            received: 0,
        }
    }

    pub fn send(&mut self, value: T) -> Result<(), ChannelError> {
        if self.closed {
            return Err(ChannelError::Closed);
        }
        if self.values.len() >= self.capacity {
            return Err(ChannelError::Full);
        }
        self.values.push_back(value);
        self.sent += 1;
        Ok(())
    }

    pub fn recv(&mut self) -> Option<T> {
        let v = self.values.pop_front();
        if v.is_some() {
            self.received += 1;
        }
        v
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn sent_count(&self) -> u64 {
        self.sent
    }

    pub fn received_count(&self) -> u64 {
        self.received
    }
}

/// A synchronous stand-in for an async sequence: the elements
/// are already materialised, and the sequence operators run
/// over them in order.
pub struct VecAsyncSequence<T: Clone> {
    values: Vec<T>,
}

impl<T: Clone> VecAsyncSequence<T> {
    pub fn new(values: Vec<T>) -> Self {
        Self { values }
    }

    pub fn map_seq<U: Clone, F: FnMut(&T) -> U>(&self, mut f: F) -> VecAsyncSequence<U> {
        VecAsyncSequence::new(self.values.iter().map(|v| f(v)).collect())
    }

    pub fn filter_seq<F: FnMut(&T) -> bool>(&self, mut f: F) -> VecAsyncSequence<T> {
        VecAsyncSequence::new(self.values.iter().filter(|v| f(v)).cloned().collect())
    }

    pub fn collect_seq(&self) -> Vec<T> {
        self.values.clone()
    }

    pub fn first_where<F: FnMut(&T) -> bool>(&self, mut f: F) -> Option<T> {
        self.values.iter().find(|v| f(v)).cloned()
    }

    pub fn count_seq(&self) -> usize {
        self.values.len()
    }
}

// ------------------------------------------------------------ SwiftData

/// A fetch descriptor: entity, optional predicate, one sort
/// key, and a limit/offset window.
#[derive(Debug, Clone)]
pub struct FetchDescriptor {
    pub entity: String,
    pub predicate: Option<FetchPredicate>,
    pub sort_field: Option<String>,
    pub sort_ascending: bool,
    pub fetch_limit: Option<usize>,
    pub fetch_offset: usize,
}

impl FetchDescriptor {
    pub fn new(entity: &str) -> Self {
        Self {
            entity: entity.to_string(),
            predicate: None,
            sort_field: None,
            sort_ascending: true,
            fetch_limit: None,
            fetch_offset: 0,
        }
    }

    pub fn with_predicate(mut self, predicate: FetchPredicate) -> Self {
        self.predicate = Some(predicate);
        self
    }

    pub fn sorted_by(mut self, field: &str, ascending: bool) -> Self {
        self.sort_field = Some(field.to_string());
        self.sort_ascending = ascending;
        self
    }

    pub fn limited(mut self, limit: usize, offset: usize) -> Self {
        self.fetch_limit = Some(limit);
        self.fetch_offset = offset;
        self
    }
}

impl ModelContainer {
    /// Fetch through a descriptor: predicate, then sort, then
    /// the limit/offset window.
    pub fn fetch_with_descriptor(
        &self,
        descriptor: &FetchDescriptor,
    ) -> Result<Vec<ModelEntity>, SwiftError> {
        let mut rows = self.fetch(&descriptor.entity, descriptor.predicate.as_ref())?;
        if let Some(field) = &descriptor.sort_field {
            let ascending = descriptor.sort_ascending;
            rows.sort_by(|a, b| {
                let av = a.fields.get(field);
                let bv = b.fields.get(field);
                let ord = match (av, bv) {
                    (Some(SwiftDataValue::Int(x)), Some(SwiftDataValue::Int(y))) => {
                        x.cmp(y)
                    }
                    (Some(SwiftDataValue::Text(x)), Some(SwiftDataValue::Text(y))) => {
                        x.cmp(y)
                    }
                    (Some(SwiftDataValue::Double(x)), Some(SwiftDataValue::Double(y))) => {
                        x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => std::cmp::Ordering::Equal,
                };
                if ascending {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }
        let rows: Vec<ModelEntity> = rows
            .into_iter()
            .skip(descriptor.fetch_offset)
            .take(descriptor.fetch_limit.unwrap_or(usize::MAX))
            .collect();
        Ok(rows)
    }
}

// ------------------------------------------------------------ Observation

/// An observation registrar: observers subscribe to a key,
/// `access` records a read, and `with_mutation` runs a change
/// and notifies that key's observers in registration order.
pub struct ObservationRegistrar {
    observers: HashMap<String, Vec<Box<dyn Fn(&str)>>>,
    access_log: Vec<String>,
    mutation_log: Vec<String>,
}

impl ObservationRegistrar {
    pub fn new() -> Self {
        Self {
            observers: HashMap::new(),
            access_log: Vec::new(),
            mutation_log: Vec::new(),
        }
    }

    pub fn add_observer<F: Fn(&str) + 'static>(&mut self, key: &str, f: F) {
        self.observers.entry(key.to_string()).or_default().push(Box::new(f));
    }

    pub fn observer_count(&self, key: &str) -> usize {
        self.observers.get(key).map(|v| v.len()).unwrap_or(0)
    }

    pub fn access(&mut self, key: &str) {
        self.access_log.push(key.to_string());
    }

    pub fn with_mutation<F: FnOnce(&mut Vec<String>)>(&mut self, key: &str, f: F) {
        let mut log = Vec::new();
        f(&mut log);
        for entry in log {
            self.mutation_log.push(entry);
        }
        if let Some(observers) = self.observers.get(key) {
            for observer in observers {
                observer(key);
            }
        }
    }

    pub fn access_log(&self) -> &[String] {
        &self.access_log
    }

    pub fn mutation_log(&self) -> &[String] {
        &self.mutation_log
    }
}

// ------------------------------------------------------------ Testing round 2

/// One tagged test case: a name, a set of tags, and a body
/// that returns `Err` with a message on failure.
pub struct TaggedTest {
    pub name: String,
    pub tags: Vec<String>,
    test: Box<dyn Fn() -> Result<(), String>>,
}

impl TaggedTest {
    pub fn new<F: Fn() -> Result<(), String> + 'static>(
        name: &str,
        tags: &[&str],
        test: F,
    ) -> Self {
        Self {
            name: name.to_string(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            test: Box::new(test),
        }
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}

/// A suite runner: named suites of tagged tests, run in
/// registration order, with an optional tag filter.
pub struct SuiteRunner {
    suites: Vec<(String, Vec<TaggedTest>)>,
}

impl SuiteRunner {
    pub fn new() -> Self {
        Self { suites: Vec::new() }
    }

    pub fn add_suite(&mut self, name: &str, tests: Vec<TaggedTest>) {
        self.suites.push((name.to_string(), tests));
    }

    pub fn suite_count(&self) -> usize {
        self.suites.len()
    }

    pub fn test_count(&self) -> usize {
        self.suites.iter().map(|(_, t)| t.len()).sum()
    }

    /// Run every test, or only tests carrying `tag` when set.
    /// Returns (passed, failed, failing names).
    pub fn run_all(&self, tag: Option<&str>) -> (usize, usize, Vec<String>) {
        let mut passed = 0;
        let mut failed = 0;
        let mut failing = Vec::new();
        for (_, tests) in &self.suites {
            for test in tests {
                if let Some(tag) = tag {
                    if !test.has_tag(tag) {
                        continue;
                    }
                }
                match (test.test)() {
                    Ok(()) => passed += 1,
                    Err(_) => {
                        failed += 1;
                        failing.push(test.name.clone());
                    }
                }
            }
        }
        (passed, failed, failing)
    }
}

/// Expect two values to be equal, reporting the call site.
pub fn expect_eq_at<T: PartialEq + std::fmt::Debug>(
    actual: &T,
    expected: &T,
    file: &str,
    line: u32,
) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{file}:{line}: expected {expected:?}, got {actual:?}"
        ))
    }
}

/// Expect a closure to return an error.
pub fn expect_throws<E: std::fmt::Debug, F: FnOnce() -> Result<(), E>>(
    f: F,
) -> Result<(), String> {
    match f() {
        Ok(()) => Err("expected an error, got Ok".to_string()),
        Err(_) => Ok(()),
    }
}

// ------------------------------------------------------------ Macros round 2

/// Roles for attached macros, per Swift's macro system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroRole {
    /// Adds members to the declaration it attaches to.
    Member,
    /// Adds a peer declaration next to it.
    Peer,
    /// Adds an accessor to a property.
    Accessor,
    /// Adds an attribute to a member.
    MemberAttribute,
    /// Adds an extension to the declaration's type.
    Extension,
}

/// An attached macro: a name, a role, and the expansion it
/// produces for a declaration.
#[derive(Debug, Clone)]
pub struct AttachedMacro {
    pub name: String,
    pub role: MacroRole,
}

impl AttachedMacro {
    pub fn new(name: &str, role: MacroRole) -> Self {
        Self {
            name: name.to_string(),
            role,
        }
    }

    /// Expand the macro for `decl` (a type or property name).
    /// Returns the generated declarations, in order.
    pub fn expand_attached(&self, decl: &str) -> Vec<String> {
        match self.role {
            MacroRole::Member => vec![
                format!("var {decl}Storage: [String: Any] = [:]"),
                format!("func {decl}Reset() {{ {decl}Storage.removeAll() }}"),
            ],
            MacroRole::Peer => vec![format!("struct {decl}Peer {{ let owner: {decl} }}")],
            MacroRole::Accessor => vec![
                format!("get {{ {decl}Storage[\"value\"] as? String ?? \"\" }}"),
                format!("set {{ {decl}Storage[\"value\"] = newValue }}"),
            ],
            MacroRole::MemberAttribute => vec![format!("@{0} var {decl}: String", self.name)],
            MacroRole::Extension => vec![format!(
                "extension {decl} {{ var macroAdded: Bool {{ true }} }}"
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collections::{SwiftArray, SwiftDictionary, SwiftOptional, SwiftResult, SwiftString};
    use crate::swiftdata::{FetchPredicate, ModelContainer, SwiftDataValue};
    use std::collections::HashMap;

    #[test]
    fn string_prefix_suffix_drop_and_capitalized() {
        let s = SwiftString::new("hello world");
        assert_eq!(s.prefix(5).as_str(), "hello");
        assert_eq!(s.suffix(5).as_str(), "world");
        assert_eq!(s.drop_first(6).as_str(), "world");
        assert_eq!(s.drop_last(6).as_str(), "hello");
        assert_eq!(SwiftString::new("hELLO").capitalized().as_str(), "Hello");
        assert_eq!(
            s.components(" ").iter().map(|x| x.as_str()).collect::<Vec<_>>(),
            vec!["hello", "world"]
        );
        assert_eq!(s.lines().len(), 1);
        assert_eq!(s.index_offset(0, 5), Some(5));
        assert_eq!(s.index_offset(0, 99), None);
        assert_eq!(
            SwiftString::new("Hello HELLO")
                .replacing_case_insensitive("hello", "bye")
                .as_str(),
            "bye bye"
        );
        let joined = join_strings(
            &[SwiftString::new("a"), SwiftString::new("b"), SwiftString::new("c")],
            "-",
        );
        assert_eq!(joined.as_str(), "a-b-c");
    }

    #[test]
    fn array_compact_flat_drop_shuffle() {
        let a = SwiftArray::from_vec(vec![1, 2, 3, 4, 5]);
        let evens = a.compact_map(|v| if v % 2 == 0 { Some(v * 10) } else { None });
        assert_eq!(evens.as_slice(), &[20, 40]);
        let doubled = a.flat_map(|v| SwiftArray::from_vec(vec![*v, *v]));
        assert_eq!(doubled.count(), 10);
        assert_eq!(a.drop_first(2).as_slice(), &[3, 4, 5]);
        assert_eq!(a.drop_last(2).as_slice(), &[1, 2, 3]);
        assert_eq!(a.prefix(2).as_slice(), &[1, 2]);
        assert!(a.all_satisfy(|v| *v > 0));
        assert_eq!(a.min_by(|x, y| x.cmp(y)), Some(&1));
        assert_eq!(a.max_by(|x, y| x.cmp(y)), Some(&5));
        assert_eq!(a.enumerated()[2], (2, 3));
        let shuffled = a.shuffle_deterministic(42);
        assert_eq!(shuffled.count(), 5);
        assert_eq!(shuffled, a.shuffle_deterministic(42));
        let mut b = SwiftArray::from_vec(vec![1, 2, 3]);
        b.remove_all_where(|v| *v == 2);
        assert_eq!(b.as_slice(), &[1, 3]);
        b.swap_at(0, 1).unwrap();
        assert_eq!(b.as_slice(), &[3, 1]);
        assert!(b.swap_at(0, 9).is_err());
    }

    #[test]
    fn dictionary_map_keys_and_remove_where() {
        let mut d = SwiftDictionary::new();
        d.insert("a".to_string(), 1);
        d.insert("b".to_string(), 2);
        let upper = d.map_keys(|k| k.to_uppercase());
        assert_eq!(upper.get(&"A".to_string()), Some(&1));
        let doubled = d.compact_map_values(|v| if *v > 1 { Some(v * 2) } else { None });
        assert_eq!(doubled.count(), 1);
        let mut sorted = SwiftDictionary::new();
        sorted.insert("b".to_string(), 2);
        sorted.insert("a".to_string(), 1);
        assert_eq!(sorted.sorted_keys(), vec!["a".to_string(), "b".to_string()]);
        d.remove_all_where(|_, v| *v == 1);
        assert_eq!(d.count(), 1);
    }

    #[test]
    fn optional_zip_flatten_and_result_try_map() {
        let a = SwiftOptional::some(21);
        let b = SwiftOptional::some(21);
        assert_eq!(a.zip_with(b), SwiftOptional::Some((21, 21)));
        let nested = SwiftOptional::some(SwiftOptional::some(42));
        assert_eq!(nested.flatten(), SwiftOptional::Some(42));
        let none: SwiftOptional<SwiftOptional<i64>> = SwiftOptional::none();
        assert_eq!(none.flatten(), SwiftOptional::None);
        let r: SwiftResult<i64, String> = SwiftResult::ok(21);
        assert_eq!(r.try_map(|v| Ok::<i64, String>(v * 2)), SwiftResult::Ok(42));
        let err: SwiftResult<i64, String> = SwiftResult::err("boom".to_string());
        assert!(err.is_err_and(|e| e == "boom"));
        assert_eq!(err.unwrap_or_else(|_| 7), 7);
        assert!(SwiftResult::<i64, String>::ok(42).is_ok_and(|v| *v == 42));
    }

    #[test]
    fn throwing_stream_collects_or_errors() {
        let mut s: AsyncThrowingStream<i64, String> = AsyncThrowingStream::new();
        assert!(s.yield_value(21));
        assert!(s.yield_value(21));
        assert_eq!(s.pending_count(), 2);
        s.finish();
        assert!(!s.yield_value(1));
        assert_eq!(s.collect(), Ok(vec![21, 21]));
        let mut e: AsyncThrowingStream<i64, String> = AsyncThrowingStream::new();
        e.yield_value(1);
        e.finish_with_error("fail".to_string());
        assert_eq!(e.collect(), Err("fail".to_string()));
    }

    #[test]
    fn bounded_channel_full_and_close() {
        let mut ch = AsyncChannel::new(2);
        assert!(ch.send(1).is_ok());
        assert!(ch.send(2).is_ok());
        assert_eq!(ch.send(3), Err(ChannelError::Full));
        assert_eq!(ch.recv(), Some(1));
        assert!(ch.send(3).is_ok());
        ch.close();
        assert_eq!(ch.send(4), Err(ChannelError::Closed));
        assert_eq!(ch.recv(), Some(2));
        assert_eq!(ch.recv(), Some(3));
        assert_eq!(ch.recv(), None);
        assert_eq!((ch.sent_count(), ch.received_count()), (3, 3));
    }

    #[test]
    fn vec_async_sequence_ops() {
        let seq = VecAsyncSequence::new(vec![1, 2, 3, 4]);
        let doubled = seq.map_seq(|v| v * 2);
        assert_eq!(doubled.collect_seq(), vec![2, 4, 6, 8]);
        let evens = seq.filter_seq(|v| v % 2 == 0);
        assert_eq!(evens.count_seq(), 2);
        assert_eq!(seq.first_where(|v| *v > 2), Some(3));
    }

    #[test]
    fn fetch_descriptor_sorts_and_pages() {
        let mut c = ModelContainer::new();
        c.register_schema("Song", &["title", "plays"]);
        for (title, plays) in [("b", 5), ("a", 21), ("c", 9)] {
            let mut fields = HashMap::new();
            fields.insert("title".to_string(), SwiftDataValue::Text(title.to_string()));
            fields.insert("plays".to_string(), SwiftDataValue::Int(plays));
            c.insert("Song", fields).unwrap();
        }
        let desc = FetchDescriptor::new("Song")
            .with_predicate(FetchPredicate::FieldGreaterThan("plays".to_string(), 4))
            .sorted_by("plays", false)
            .limited(2, 0);
        let rows = c.fetch_with_descriptor(&desc).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].fields["title"], SwiftDataValue::Text("a".to_string()));
        let desc2 = FetchDescriptor::new("Song").sorted_by("title", true).limited(1, 1);
        let rows2 = c.fetch_with_descriptor(&desc2).unwrap();
        assert_eq!(rows2[0].fields["title"], SwiftDataValue::Text("b".to_string()));
    }

    #[test]
    fn observation_registrar_notifies_in_order() {
        use std::sync::{Arc, Mutex};
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reg = ObservationRegistrar::new();
        let seen2 = seen.clone();
        reg.add_observer("count", move |k| seen2.lock().unwrap().push(k.to_string()));
        reg.add_observer("count", |_| {});
        assert_eq!(reg.observer_count("count"), 2);
        reg.access("count");
        reg.with_mutation("count", |log| log.push("count=21".to_string()));
        assert_eq!(reg.access_log(), &["count".to_string()]);
        assert_eq!(reg.mutation_log(), &["count=21".to_string()]);
        assert_eq!(seen.lock().unwrap().as_slice(), &["count".to_string()]);
    }

    #[test]
    fn suite_runner_filters_by_tag() {
        let mut runner = SuiteRunner::new();
        runner.add_suite(
            "math",
            vec![
                TaggedTest::new("adds", &["fast"], || Ok(())),
                TaggedTest::new("fails", &["slow"], || Err("nope".to_string())),
            ],
        );
        assert_eq!(runner.test_count(), 2);
        let (p, f, failing) = runner.run_all(None);
        assert_eq!((p, f), (1, 1));
        assert_eq!(failing, vec!["fails".to_string()]);
        let (p2, f2, _) = runner.run_all(Some("fast"));
        assert_eq!((p2, f2), (1, 0));
        assert!(expect_eq_at(&42, &42, file!(), line!()).is_ok());
        assert!(expect_eq_at(&1, &2, file!(), line!()).is_err());
        assert!(expect_throws(|| Err::<(), &str>("x")).is_ok());
        assert!(expect_throws(|| Ok::<(), &str>(())).is_err());
    }

    #[test]
    fn attached_macros_expand_per_role() {
        let member = AttachedMacro::new("Observable", MacroRole::Member);
        assert_eq!(member.expand_attached("Model").len(), 2);
        let peer = AttachedMacro::new("Peer", MacroRole::Peer);
        assert_eq!(
            peer.expand_attached("Model")[0],
            "struct ModelPeer { let owner: Model }"
        );
        let accessor = AttachedMacro::new("Access", MacroRole::Accessor);
        assert_eq!(accessor.expand_attached("name").len(), 2);
        let attr = AttachedMacro::new("MainActor", MacroRole::MemberAttribute);
        assert!(attr.expand_attached("run")[0].starts_with("@MainActor"));
        let ext = AttachedMacro::new("Ext", MacroRole::Extension);
        assert!(ext.expand_attached("Model")[0].starts_with("extension Model"));
    }
}
