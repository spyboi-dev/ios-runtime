//! Swift value types: String, Array, Dictionary, Set,
//! Optional, and Result.
//!
//! Milestone 51. These are host-side models of the Swift
//! standard library value types, with Swift semantics where
//! they can be expressed in Rust: `count` counts Unicode
//! scalar values (Swift counts extended grapheme clusters, so
//! a combined character counts as one in Swift and as two
//! here; the difference is documented, not hidden), subscript
//! returns `None` instead of trapping (Swift traps on an
//! out-of-range subscript), and `Optional` chaining and
//! `Result` folding follow the Swift operators. `Array` is a
//! copy-on-write value type in Swift; here it is an owned
//! `Vec`, so a copy is a real copy.

use super::SwiftError;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::ops::{Add, Range};

// ---------------------------------------------------------------
// String
// ---------------------------------------------------------------

/// A Swift `UnicodeScalar`: one Unicode scalar value, never a
/// surrogate half and never above U+10FFFF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnicodeScalar(pub u32);

impl UnicodeScalar {
    pub fn new(value: u32) -> Result<Self, SwiftError> {
        if value > 0x10FFFF || (0xD800..0xE000).contains(&value) {
            return Err(SwiftError::InvalidArgument {
                call: "UnicodeScalar",
                value: value as u64,
            });
        }
        Ok(Self(value))
    }

    pub fn value(&self) -> u32 {
        self.0
    }

    pub fn as_char(&self) -> Option<char> {
        char::from_u32(self.0)
    }

    pub fn is_ascii(&self) -> bool {
        self.0 < 0x80
    }
}

/// A Swift `Character`: one extended grapheme cluster. This
/// model holds one `char`; a cluster of a base character plus
/// combining marks is several `Character`s here, not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SwiftCharacter(pub char);

impl SwiftCharacter {
    pub fn new(c: char) -> Self {
        Self(c)
    }

    pub fn as_char(&self) -> char {
        self.0
    }

    pub fn is_letter(&self) -> bool {
        self.0.is_alphabetic()
    }

    pub fn is_number(&self) -> bool {
        self.0.is_numeric()
    }

    pub fn is_whitespace(&self) -> bool {
        self.0.is_whitespace()
    }

    pub fn uppercased(&self) -> SwiftString {
        SwiftString(self.0.to_uppercase().collect())
    }

    pub fn lowercased(&self) -> SwiftString {
        SwiftString(self.0.to_lowercase().collect())
    }
}

/// A Swift `String`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct SwiftString(pub String);

impl SwiftString {
    pub fn new(s: &str) -> Self {
        Self(s.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Character count, in Unicode scalar values. Swift counts
    /// extended grapheme clusters; a combined character counts
    /// as one in Swift and as two here.
    pub fn count(&self) -> usize {
        self.0.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn uppercased(&self) -> Self {
        Self(self.0.to_uppercase())
    }

    pub fn lowercased(&self) -> Self {
        Self(self.0.to_lowercase())
    }

    pub fn has_prefix(&self, prefix: &str) -> bool {
        self.0.starts_with(prefix)
    }

    pub fn has_suffix(&self, suffix: &str) -> bool {
        self.0.ends_with(suffix)
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.0.contains(needle)
    }

    pub fn split(&self, separator: char) -> Vec<SwiftString> {
        self.0
            .split(separator)
            .map(SwiftString::new)
            .collect()
    }

    pub fn replacing(&self, old: &str, new: &str) -> Self {
        Self(self.0.replace(old, new))
    }

    pub fn append(&mut self, other: &str) {
        self.0.push_str(other);
    }

    pub fn trimmed(&self) -> Self {
        Self(self.0.trim().to_string())
    }

    /// The character at a scalar index, or None.
    pub fn character(&self, at: usize) -> Option<SwiftCharacter> {
        self.0.chars().nth(at).map(SwiftCharacter)
    }

    /// A substring over scalar indices, or None when the range
    /// is out of bounds.
    pub fn substring(&self, range: Range<usize>) -> Option<SwiftSubstring> {
        if range.start > range.end || range.end > self.count() {
            return None;
        }
        Some(SwiftSubstring {
            base: self.clone(),
            range,
        })
    }

    pub fn unicode_scalars(&self) -> Vec<UnicodeScalar> {
        self.0
            .chars()
            .map(|c| UnicodeScalar(c as u32))
            .collect()
    }

    pub fn utf8(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }

    pub fn utf16(&self) -> Vec<u16> {
        self.0.encode_utf16().collect()
    }
}

impl Add<&str> for SwiftString {
    type Output = SwiftString;

    fn add(self, other: &str) -> SwiftString {
        SwiftString(format!("{}{}", self.0, other))
    }
}

impl Add<&SwiftString> for SwiftString {
    type Output = SwiftString;

    fn add(self, other: &SwiftString) -> SwiftString {
        SwiftString(format!("{}{}", self.0, other.0))
    }
}

impl std::fmt::Display for SwiftString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A Swift `Substring`: a view into a `String` over scalar
/// indices. The base string is kept so the slice stays valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftSubstring {
    base: SwiftString,
    range: Range<usize>,
}

impl SwiftSubstring {
    pub fn as_str(&self) -> &str {
        let start = self
            .base
            .0
            .char_indices()
            .nth(self.range.start)
            .map(|(i, _)| i)
            .unwrap_or(self.base.0.len());
        let end = self
            .base
            .0
            .char_indices()
            .nth(self.range.end)
            .map(|(i, _)| i)
            .unwrap_or(self.base.0.len());
        &self.base.0[start..end]
    }

    /// The string this substring was taken from.
    pub fn base(&self) -> &SwiftString {
        &self.base
    }

    pub fn count(&self) -> usize {
        self.range.len()
    }

    pub fn to_string(&self) -> SwiftString {
        SwiftString::new(self.as_str())
    }
}

// ---------------------------------------------------------------
// Array
// ---------------------------------------------------------------

/// A Swift `Array`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwiftArray<T: Clone + PartialEq> {
    items: Vec<T>,
}

impl<T: Clone + PartialEq> SwiftArray<T> {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn from_vec(items: Vec<T>) -> Self {
        Self { items }
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, value: T) {
        self.items.push(value);
    }

    pub fn append_contents(&mut self, values: &[T]) {
        self.items.extend_from_slice(values);
    }

    /// Insert at an index, or an error when the index is past
    /// the end.
    pub fn insert(&mut self, index: usize, value: T) -> Result<(), SwiftError> {
        if index > self.items.len() {
            return Err(SwiftError::InvalidArgument {
                call: "Array.insert",
                value: index as u64,
            });
        }
        self.items.insert(index, value);
        Ok(())
    }

    /// Remove and return the element, or None when out of range.
    pub fn remove(&mut self, at: usize) -> Option<T> {
        if at >= self.items.len() {
            return None;
        }
        Some(self.items.remove(at))
    }

    pub fn remove_first(&mut self) -> Option<T> {
        if self.items.is_empty() {
            None
        } else {
            Some(self.items.remove(0))
        }
    }

    pub fn remove_last(&mut self) -> Option<T> {
        self.items.pop()
    }

    pub fn pop_last(&mut self) -> Option<T> {
        self.items.pop()
    }

    /// Subscript: None instead of Swift's trap on out-of-range.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }

    pub fn set(&mut self, index: usize, value: T) -> Result<(), SwiftError> {
        if index >= self.items.len() {
            return Err(SwiftError::InvalidArgument {
                call: "Array subscript",
                value: index as u64,
            });
        }
        self.items[index] = value;
        Ok(())
    }

    pub fn first(&self) -> Option<&T> {
        self.items.first()
    }

    pub fn last(&self) -> Option<&T> {
        self.items.last()
    }

    pub fn contains(&self, value: &T) -> bool {
        self.items.contains(value)
    }

    pub fn first_index(&self, value: &T) -> Option<usize> {
        self.items.iter().position(|v| v == value)
    }

    pub fn map<U: Clone + PartialEq, F: FnMut(&T) -> U>(
        &self,
        mut f: F,
    ) -> SwiftArray<U> {
        SwiftArray {
            items: self.items.iter().map(|v| f(v)).collect(),
        }
    }

    pub fn filter<F: FnMut(&T) -> bool>(&self, mut f: F) -> SwiftArray<T> {
        SwiftArray {
            items: self
                .items
                .iter()
                .filter(|v| f(v))
                .cloned()
                .collect(),
        }
    }

    pub fn reduce<U, F: FnMut(U, &T) -> U>(&self, initial: U, mut f: F) -> U {
        self.items.iter().fold(initial, |acc, v| f(acc, v))
    }

    pub fn sorted_by<F: FnMut(&T, &T) -> std::cmp::Ordering>(
        &self,
        mut f: F,
    ) -> SwiftArray<T> {
        let mut items = self.items.clone();
        items.sort_by(|a, b| f(a, b));
        SwiftArray { items }
    }

    pub fn reversed(&self) -> SwiftArray<T> {
        let mut items = self.items.clone();
        items.reverse();
        SwiftArray { items }
    }

    /// A slice view over scalar indices, or None when the range
    /// is out of bounds.
    pub fn slice(&self, range: Range<usize>) -> Option<SwiftArraySlice<T>> {
        if range.start > range.end || range.end > self.items.len() {
            return None;
        }
        Some(SwiftArraySlice {
            items: self.items[range.clone()].to_vec(),
            range,
        })
    }

    pub fn as_slice(&self) -> &[T] {
        &self.items
    }
}

impl<T: Clone + PartialEq> Add for SwiftArray<T> {
    type Output = SwiftArray<T>;

    fn add(self, other: SwiftArray<T>) -> SwiftArray<T> {
        let mut items = self.items;
        items.extend(other.items);
        SwiftArray { items }
    }
}

/// A Swift `ArraySlice`: a view into an `Array` that remembers
/// the base indices it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftArraySlice<T: Clone + PartialEq> {
    items: Vec<T>,
    range: Range<usize>,
}

impl<T: Clone + PartialEq> SwiftArraySlice<T> {
    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// The base indices this slice covers.
    pub fn indices(&self) -> Range<usize> {
        self.range.clone()
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }

    pub fn first(&self) -> Option<&T> {
        self.items.first()
    }

    pub fn last(&self) -> Option<&T> {
        self.items.last()
    }

    pub fn to_array(&self) -> SwiftArray<T> {
        SwiftArray {
            items: self.items.clone(),
        }
    }
}

/// A Swift `ContiguousArray`: an `Array` with a contiguous
/// storage guarantee. Same behaviour here; the guarantee is the
/// point, and it is documented, not enforced by a second store.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwiftContiguousArray<T: Clone + PartialEq> {
    inner: SwiftArray<T>,
}

impl<T: Clone + PartialEq> SwiftContiguousArray<T> {
    pub fn new() -> Self {
        Self {
            inner: SwiftArray::new(),
        }
    }

    pub fn from_vec(items: Vec<T>) -> Self {
        Self {
            inner: SwiftArray::from_vec(items),
        }
    }

    pub fn count(&self) -> usize {
        self.inner.count()
    }

    pub fn push(&mut self, value: T) {
        self.inner.push(value);
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.inner.get(index)
    }

    pub fn as_slice(&self) -> &[T] {
        self.inner.as_slice()
    }

    pub fn to_array(&self) -> SwiftArray<T> {
        self.inner.clone()
    }
}

// ---------------------------------------------------------------
// Dictionary and Set
// ---------------------------------------------------------------

/// A Swift `Dictionary`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwiftDictionary<K: Eq + Hash + Clone, V: Clone + PartialEq> {
    map: HashMap<K, V>,
}

impl<K: Eq + Hash + Clone, V: Clone + PartialEq> SwiftDictionary<K, V> {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    pub fn count(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Insert, returning the old value when the key existed.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.map.insert(key, value)
    }

    /// `updateValue`: insert, returning the old value.
    pub fn update_value(&mut self, key: K, value: V) -> Option<V> {
        self.map.insert(key, value)
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.map.remove(key)
    }

    /// Subscript: None instead of Swift's trap on a missing key.
    pub fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    /// Subscript with a default value.
    pub fn get_or(&self, key: &K, default: V) -> V {
        self.map.get(key).cloned().unwrap_or(default)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    pub fn keys(&self) -> Vec<K> {
        self.map.keys().cloned().collect()
    }

    pub fn values(&self) -> Vec<V> {
        self.map.values().cloned().collect()
    }

    /// Merge another dictionary in, combining values for keys
    /// present in both.
    pub fn merge<F: FnMut(V, V) -> V>(
        &mut self,
        other: &SwiftDictionary<K, V>,
        mut combine: F,
    ) {
        for (k, v) in &other.map {
            match self.map.remove(k) {
                Some(old) => {
                    self.map.insert(k.clone(), combine(old, v.clone()));
                }
                None => {
                    self.map.insert(k.clone(), v.clone());
                }
            }
        }
    }

    pub fn map_values<U: Clone + PartialEq, F: FnMut(&V) -> U>(
        &self,
        mut f: F,
    ) -> SwiftDictionary<K, U> {
        SwiftDictionary {
            map: self
                .map
                .iter()
                .map(|(k, v)| (k.clone(), f(v)))
                .collect(),
        }
    }

    pub fn filter<F: FnMut(&K, &V) -> bool>(
        &self,
        mut f: F,
    ) -> SwiftDictionary<K, V> {
        SwiftDictionary {
            map: self
                .map
                .iter()
                .filter(|(k, v)| f(k, v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }
}

/// A Swift `Set`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwiftSet<T: Eq + Hash + Clone> {
    set: HashSet<T>,
}

impl<T: Eq + Hash + Clone> SwiftSet<T> {
    pub fn new() -> Self {
        Self {
            set: HashSet::new(),
        }
    }

    pub fn from_vec(items: Vec<T>) -> Self {
        Self {
            set: items.into_iter().collect(),
        }
    }

    pub fn count(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// Insert, returning true when the value was not present.
    pub fn insert(&mut self, value: T) -> bool {
        self.set.insert(value)
    }

    pub fn remove(&mut self, value: &T) -> Option<T> {
        self.set.take(value)
    }

    pub fn contains(&self, value: &T) -> bool {
        self.set.contains(value)
    }

    pub fn union(&self, other: &SwiftSet<T>) -> SwiftSet<T> {
        SwiftSet {
            set: self.set.union(&other.set).cloned().collect(),
        }
    }

    pub fn intersection(&self, other: &SwiftSet<T>) -> SwiftSet<T> {
        SwiftSet {
            set: self.set.intersection(&other.set).cloned().collect(),
        }
    }

    pub fn subtracting(&self, other: &SwiftSet<T>) -> SwiftSet<T> {
        SwiftSet {
            set: self.set.difference(&other.set).cloned().collect(),
        }
    }

    pub fn symmetric_difference(&self, other: &SwiftSet<T>) -> SwiftSet<T> {
        SwiftSet {
            set: self
                .set
                .symmetric_difference(&other.set)
                .cloned()
                .collect(),
        }
    }

    pub fn is_subset(&self, other: &SwiftSet<T>) -> bool {
        self.set.is_subset(&other.set)
    }

    pub fn is_superset(&self, other: &SwiftSet<T>) -> bool {
        self.set.is_superset(&other.set)
    }

    pub fn is_disjoint(&self, other: &SwiftSet<T>) -> bool {
        self.set.is_disjoint(&other.set)
    }

    pub fn to_vec(&self) -> Vec<T> {
        self.set.iter().cloned().collect()
    }
}

// ---------------------------------------------------------------
// Optional and Result
// ---------------------------------------------------------------

/// A Swift `Optional`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwiftOptional<T: Clone> {
    Some(T),
    None,
}

impl<T: Clone> SwiftOptional<T> {
    pub fn some(value: T) -> Self {
        Self::Some(value)
    }

    pub fn none() -> Self {
        Self::None
    }

    pub fn is_some(&self) -> bool {
        matches!(self, Self::Some(_))
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn map<U: Clone, F: FnOnce(T) -> U>(self, f: F) -> SwiftOptional<U> {
        match self {
            Self::Some(v) => SwiftOptional::Some(f(v)),
            Self::None => SwiftOptional::None,
        }
    }

    /// Optional chaining: `?.` — apply `f` only when there is a
    /// value, and flatten the result.
    pub fn chain<U: Clone, F: FnOnce(&T) -> SwiftOptional<U>>(
        &self,
        f: F,
    ) -> SwiftOptional<U> {
        match self {
            Self::Some(v) => f(v),
            Self::None => SwiftOptional::None,
        }
    }

    pub fn and_then<U: Clone, F: FnOnce(T) -> SwiftOptional<U>>(
        self,
        f: F,
    ) -> SwiftOptional<U> {
        match self {
            Self::Some(v) => f(v),
            Self::None => SwiftOptional::None,
        }
    }

    pub fn filter<F: FnOnce(&T) -> bool>(self, f: F) -> SwiftOptional<T> {
        match self {
            Self::Some(v) if f(&v) => SwiftOptional::Some(v),
            _ => SwiftOptional::None,
        }
    }

    /// `??`: the value, or the default when there is none.
    pub fn unwrap_or(self, default: T) -> T {
        match self {
            Self::Some(v) => v,
            Self::None => default,
        }
    }

    pub fn unwrap_or_else<F: FnOnce() -> T>(self, f: F) -> T {
        match self {
            Self::Some(v) => v,
            Self::None => f(),
        }
    }

    /// `??` with another optional: the first value, or the second.
    pub fn or(self, other: SwiftOptional<T>) -> SwiftOptional<T> {
        match self {
            Self::Some(_) => self,
            Self::None => other,
        }
    }

    pub fn map_or<U, F: FnOnce(T) -> U>(self, default: U, f: F) -> U {
        match self {
            Self::Some(v) => f(v),
            Self::None => default,
        }
    }

    /// Force-unwrap: panics on `None`, the way Swift traps on
    /// `!` of a nil optional.
    pub fn expect(self, message: &str) -> T {
        match self {
            Self::Some(v) => v,
            Self::None => panic!("{message}"),
        }
    }

    pub fn as_ref(&self) -> SwiftOptional<&T> {
        match self {
            Self::Some(v) => SwiftOptional::Some(v),
            Self::None => SwiftOptional::None,
        }
    }
}

/// A Swift `Result`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwiftResult<T: Clone, E: Clone> {
    Ok(T),
    Err(E),
}

impl<T: Clone, E: Clone> SwiftResult<T, E> {
    pub fn ok(value: T) -> Self {
        Self::Ok(value)
    }

    pub fn err(error: E) -> Self {
        Self::Err(error)
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    pub fn is_err(&self) -> bool {
        matches!(self, Self::Err(_))
    }

    pub fn map<U: Clone, F: FnOnce(T) -> U>(self, f: F) -> SwiftResult<U, E> {
        match self {
            Self::Ok(v) => SwiftResult::Ok(f(v)),
            Self::Err(e) => SwiftResult::Err(e),
        }
    }

    pub fn map_error<F: Clone, G: FnOnce(E) -> F>(self, f: G) -> SwiftResult<T, F> {
        match self {
            Self::Ok(v) => SwiftResult::Ok(v),
            Self::Err(e) => SwiftResult::Err(f(e)),
        }
    }

    pub fn flat_map<U: Clone, F: FnOnce(T) -> SwiftResult<U, E>>(
        self,
        f: F,
    ) -> SwiftResult<U, E> {
        match self {
            Self::Ok(v) => f(v),
            Self::Err(e) => SwiftResult::Err(e),
        }
    }

    pub fn flat_map_error<F: Clone, G: FnOnce(E) -> SwiftResult<T, F>>(
        self,
        f: G,
    ) -> SwiftResult<T, F> {
        match self {
            Self::Ok(v) => SwiftResult::Ok(v),
            Self::Err(e) => f(e),
        }
    }

    /// `get()`: the Rust `Result` behind the Swift one.
    pub fn get(self) -> Result<T, E> {
        match self {
            Self::Ok(v) => Ok(v),
            Self::Err(e) => Err(e),
        }
    }

    pub fn unwrap_or(self, default: T) -> T {
        match self {
            Self::Ok(v) => v,
            Self::Err(_) => default,
        }
    }

    pub fn fold<U, F: FnOnce(T) -> U, G: FnOnce(E) -> U>(
        self,
        ok: F,
        err: G,
    ) -> U {
        match self {
            Self::Ok(v) => ok(v),
            Self::Err(e) => err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_counts_cases_splits_and_substrings() {
        let s = SwiftString::new("Hello, World!");
        assert_eq!(s.count(), 13);
        assert!(!s.is_empty());
        assert_eq!(s.uppercased().as_str(), "HELLO, WORLD!");
        assert_eq!(s.lowercased().as_str(), "hello, world!");
        assert!(s.has_prefix("Hello"));
        assert!(s.has_suffix("World!"));
        assert!(s.contains("lo, W"));
        assert_eq!(s.replacing("World", "Swift").as_str(), "Hello, Swift!");
        assert_eq!(
            s.split(',')
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>(),
            vec!["Hello", " World!"]
        );
        assert_eq!(s.character(0), Some(SwiftCharacter('H')));
        assert_eq!(s.character(12), Some(SwiftCharacter('!')));
        assert_eq!(s.character(13), None);
        let sub = s.substring(7..12).unwrap();
        assert_eq!(sub.as_str(), "World");
        assert_eq!(sub.base().as_str(), "Hello, World!");
        assert_eq!(sub.count(), 5);
        assert_eq!(sub.to_string().as_str(), "World");
        assert!(s.substring(12..13).is_some());
        assert!(s.substring(0..14).is_none());
        assert!(s.substring(5..3).is_none());
        let mut joined = SwiftString::new("foo");
        joined.append("bar");
        assert_eq!(joined.as_str(), "foobar");
        assert_eq!((SwiftString::new("a") + "b").as_str(), "ab");
        assert_eq!(
            (SwiftString::new("a") + &SwiftString::new("b")).as_str(),
            "ab"
        );
        assert_eq!(SwiftString::new("  pad  ").trimmed().as_str(), "pad");
    }

    #[test]
    fn string_scalars_utf8_and_utf16() {
        let s = SwiftString::new("Aé");
        assert_eq!(s.count(), 2);
        let scalars = s.unicode_scalars();
        assert_eq!(scalars.len(), 2);
        assert_eq!(scalars[0].value(), 0x41);
        assert_eq!(scalars[1].value(), 0xe9);
        assert_eq!(scalars[1].as_char(), Some('é'));
        assert!(scalars[0].is_ascii());
        assert!(!scalars[1].is_ascii());
        assert_eq!(s.utf8(), vec![0x41, 0xc3, 0xa9]);
        assert_eq!(s.utf16(), vec![0x41, 0xe9]);
        assert_eq!(UnicodeScalar::new(0x10FFFF).unwrap().value(), 0x10FFFF);
        assert!(UnicodeScalar::new(0x110000).is_err());
        assert!(UnicodeScalar::new(0xD800).is_err());
        assert!(UnicodeScalar::new(0xDFFF).is_err());
        assert!(UnicodeScalar::new(0xE000).is_ok());
        let ch = SwiftCharacter::new('a');
        assert!(ch.is_letter());
        assert!(!ch.is_number());
        assert!(!SwiftCharacter::new(' ').is_letter());
        assert!(SwiftCharacter::new(' ').is_whitespace());
        assert_eq!(ch.uppercased().as_str(), "A");
    }

    #[test]
    fn array_push_insert_remove_map_filter_reduce() {
        let mut a = SwiftArray::from_vec(vec![1, 2, 3]);
        assert_eq!(a.count(), 3);
        assert_eq!(a.get(0), Some(&1));
        assert_eq!(a.get(3), None);
        a.push(4);
        a.insert(0, 0).unwrap();
        assert_eq!(a.as_slice(), &[0, 1, 2, 3, 4]);
        assert!(a.insert(99, 5).is_err());
        assert_eq!(a.remove(2), Some(2));
        assert_eq!(a.remove(99), None);
        assert_eq!(a.remove_first(), Some(0));
        assert_eq!(a.remove_last(), Some(4));
        assert_eq!(a.as_slice(), &[1, 3]);
        assert!(a.contains(&3));
        assert_eq!(a.first_index(&3), Some(1));
        assert_eq!(a.first_index(&9), None);
        a.set(0, 10).unwrap();
        assert!(a.set(5, 0).is_err());
        let doubled = a.map(|v| v * 2);
        assert_eq!(doubled.as_slice(), &[20, 6]);
        let evens = SwiftArray::from_vec(vec![1, 2, 3, 4]).filter(|v| *v % 2 == 0);
        assert_eq!(evens.as_slice(), &[2, 4]);
        let sum = SwiftArray::from_vec(vec![1, 2, 3]).reduce(0, |acc, v| acc + v);
        assert_eq!(sum, 6);
        let sorted =
            SwiftArray::from_vec(vec![3, 1, 2]).sorted_by(|a, b| a.cmp(b));
        assert_eq!(sorted.as_slice(), &[1, 2, 3]);
        let reversed = SwiftArray::from_vec(vec![1, 2, 3]).reversed();
        assert_eq!(reversed.as_slice(), &[3, 2, 1]);
        let joined = SwiftArray::from_vec(vec![1]) + SwiftArray::from_vec(vec![2, 3]);
        assert_eq!(joined.as_slice(), &[1, 2, 3]);
        // Slice view over base indices 1..3.
        let base = SwiftArray::from_vec(vec![10, 20, 30, 40]);
        let slice = base.slice(1..3).unwrap();
        assert_eq!(slice.count(), 2);
        assert_eq!(slice.indices(), 1..3);
        assert_eq!(slice.get(0), Some(&20));
        assert_eq!(slice.to_array().as_slice(), &[20, 30]);
        assert!(base.slice(3..5).is_none());
        // Contiguous array behaves the same.
        let mut c = SwiftContiguousArray::from_vec(vec![5, 6]);
        c.push(7);
        assert_eq!(c.count(), 3);
        assert_eq!(c.as_slice(), &[5, 6, 7]);
        assert_eq!(c.get(2), Some(&7));
    }

    #[test]
    fn dictionary_and_set_operations() {
        let mut d: SwiftDictionary<String, i32> = SwiftDictionary::new();
        assert!(d.is_empty());
        assert_eq!(d.insert("a".to_string(), 1), None);
        assert_eq!(d.insert("a".to_string(), 2), Some(1));
        assert_eq!(d.get(&"a".to_string()), Some(&2));
        assert_eq!(d.get(&"b".to_string()), None);
        assert_eq!(d.get_or(&"b".to_string(), 42), 42);
        assert_eq!(d.update_value("b".to_string(), 3), None);
        assert_eq!(d.remove(&"a".to_string()), Some(2));
        assert_eq!(d.count(), 1);
        let mut keys = d.keys();
        keys.sort();
        assert_eq!(keys, vec!["b".to_string()]);
        let mut other: SwiftDictionary<String, i32> = SwiftDictionary::new();
        other.insert("b".to_string(), 10);
        other.insert("c".to_string(), 20);
        d.merge(&other, |a, b| a + b);
        assert_eq!(d.get(&"b".to_string()), Some(&13));
        assert_eq!(d.get(&"c".to_string()), Some(&20));
        let doubled = d.map_values(|v| v * 2);
        assert_eq!(doubled.get(&"c".to_string()), Some(&40));
        let big = d.filter(|_, v| *v >= 20);
        assert_eq!(big.count(), 1);

        let a = SwiftSet::from_vec(vec![1, 2, 3]);
        let b = SwiftSet::from_vec(vec![2, 3, 4]);
        assert_eq!(a.count(), 3);
        assert!(a.contains(&2));
        let mut union = a.union(&b).to_vec();
        union.sort();
        assert_eq!(union, vec![1, 2, 3, 4]);
        let mut inter = a.intersection(&b).to_vec();
        inter.sort();
        assert_eq!(inter, vec![2, 3]);
        let mut diff = a.subtracting(&b).to_vec();
        diff.sort();
        assert_eq!(diff, vec![1]);
        let mut sym = a.symmetric_difference(&b).to_vec();
        sym.sort();
        assert_eq!(sym, vec![1, 4]);
        assert!(SwiftSet::from_vec(vec![1, 2]).is_subset(&a));
        assert!(a.is_superset(&SwiftSet::from_vec(vec![1, 2])));
        assert!(a.is_disjoint(&SwiftSet::from_vec(vec![9])));
        assert!(!a.is_disjoint(&b));
        let mut m = SwiftSet::new();
        assert!(m.insert(5));
        assert!(!m.insert(5));
        assert_eq!(m.remove(&5), Some(5));
        assert_eq!(m.remove(&5), None);
    }

    #[test]
    fn optional_chaining_and_result_folding() {
        let some: SwiftOptional<i32> = SwiftOptional::some(21);
        let none: SwiftOptional<i32> = SwiftOptional::none();
        assert!(some.is_some());
        assert!(none.is_none());
        assert_eq!(some.map(|v| v * 2), SwiftOptional::some(42));
        assert_eq!(none.map(|v| v * 2), SwiftOptional::none());
        // Chaining: Some(21) -> Some("21") -> Some(2 chars).
        let len = some.chain(|v| SwiftOptional::some(v.to_string()));
        assert_eq!(len, SwiftOptional::some("21".to_string()));
        assert_eq!(
            none.chain(|v| SwiftOptional::some(v.to_string())),
            SwiftOptional::none()
        );
        assert_eq!(
            some.and_then(|v| SwiftOptional::some(v + 1)),
            SwiftOptional::some(22)
        );
        assert_eq!(some.filter(|v| *v > 20), SwiftOptional::some(21));
        assert_eq!(some.filter(|v| *v > 30), SwiftOptional::none());
        assert_eq!(none.unwrap_or(7), 7);
        assert_eq!(some.unwrap_or(7), 21);
        assert_eq!(none.unwrap_or_else(|| 8), 8);
        assert_eq!(none.or(SwiftOptional::some(9)), SwiftOptional::some(9));
        assert_eq!(some.or(SwiftOptional::some(9)), SwiftOptional::some(21));
        assert_eq!(some.map_or(0, |v| v + 1), 22);
        assert_eq!(none.map_or(0, |v| v + 1), 0);
        assert_eq!(some.expect("must have a value"), 21);
        assert_eq!(some.as_ref(), SwiftOptional::some(&21));

        let ok: SwiftResult<i32, String> = SwiftResult::ok(21);
        let err: SwiftResult<i32, String> =
            SwiftResult::err("boom".to_string());
        assert!(ok.is_ok());
        assert!(err.is_err());
        assert_eq!(ok.clone().map(|v| v * 2), SwiftResult::ok(42));
        assert_eq!(
            err.clone().map(|v| v * 2),
            SwiftResult::err("boom".to_string())
        );
        assert_eq!(
            err.clone().map_error(|e| e.len()),
            SwiftResult::err(4usize)
        );
        assert_eq!(
            ok.clone().flat_map(|v| SwiftResult::ok(v + 1)),
            SwiftResult::ok(22)
        );
        assert_eq!(
            err.clone()
                .flat_map_error(|_| SwiftResult::<i32, ()>::ok(0)),
            SwiftResult::ok(0)
        );
        assert_eq!(ok.clone().get(), Ok(21));
        assert_eq!(err.clone().get(), Err("boom".to_string()));
        assert_eq!(err.clone().unwrap_or(7), 7);
        assert_eq!(ok.fold(|v| v * 2, |_| 0), 42);
        assert_eq!(err.fold(|v| v * 2, |_| 0), 0);
    }
}
