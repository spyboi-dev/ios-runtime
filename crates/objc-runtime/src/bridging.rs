//! Toll-free bridging between CoreFoundation and Foundation.
//!
//! Milestone 35. On real iOS a `CFStringRef` and an `NSString *`
//! are the same pointer: the CF type and the NS type are
//! interchangeable. The bridge models that directly: a CF handle
//! and an NS handle for the same object carry the same numeric
//! value, and converting either way is a no-op on the value. The
//! bridge keeps one registry of bridged values so a `CFArray` of
//! `CFNumber`s reads back as an `NSArray` of `NSNumber`s with the
//! same contents.

use std::collections::HashMap;

/// A CoreFoundation object handle. Numerically identical to the
/// Foundation object handle for the same object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CfHandle(pub u64);

/// A Foundation object handle, as used by `FoundationRuntime`.
/// `CfHandle` and `NsHandle` for one object are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NsHandle(pub u64);

/// The value behind a bridged object.
#[derive(Debug, Clone, PartialEq)]
pub enum BridgedValue {
    Text(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    Array(Vec<CfHandle>),
    Dictionary(Vec<(String, CfHandle)>),
    Date(f64),
    Null,
}

/// Registry of bridged objects. `cf_*` constructors create
/// objects; `ns_*` accessors read them back through the NS side,
/// and `bridge_to_ns` / `bridge_to_cf` convert handles with no
/// copy: the numeric handle is the identity of the object.
pub struct TollFreeBridge {
    objects: HashMap<CfHandle, BridgedValue>,
    next: u64,
}

impl TollFreeBridge {
    pub fn new() -> Self {
        Self {
            objects: HashMap::new(),
            next: 1,
        }
    }

    fn alloc(&mut self, value: BridgedValue) -> CfHandle {
        let handle = CfHandle(self.next);
        self.next += 1;
        self.objects.insert(handle, value);
        handle
    }

    /// The CF handle and the NS handle for one object are the
    /// same number; converting is a no-op on the value.
    pub fn bridge_to_ns(handle: CfHandle) -> NsHandle {
        NsHandle(handle.0)
    }

    pub fn bridge_to_cf(handle: NsHandle) -> CfHandle {
        CfHandle(handle.0)
    }

    pub fn value(&self, handle: CfHandle) -> Option<&BridgedValue> {
        self.objects.get(&handle)
    }

    pub fn cf_string(&mut self, s: &str) -> CfHandle {
        self.alloc(BridgedValue::Text(s.to_string()))
    }

    pub fn cf_number_int(&mut self, v: i64) -> CfHandle {
        self.alloc(BridgedValue::Int(v))
    }

    pub fn cf_number_double(&mut self, v: f64) -> CfHandle {
        self.alloc(BridgedValue::Double(v))
    }

    pub fn cf_bool(&mut self, v: bool) -> CfHandle {
        self.alloc(BridgedValue::Bool(v))
    }

    pub fn cf_date(&mut self, seconds_since_1970: f64) -> CfHandle {
        self.alloc(BridgedValue::Date(seconds_since_1970))
    }

    pub fn cf_array(&mut self, items: &[CfHandle]) -> CfHandle {
        self.alloc(BridgedValue::Array(items.to_vec()))
    }

    pub fn cf_dictionary(&mut self, pairs: &[(String, CfHandle)]) -> CfHandle {
        self.alloc(BridgedValue::Dictionary(pairs.to_vec()))
    }

    /// Read the string behind an NSString handle.
    pub fn ns_string_value(&self, handle: NsHandle) -> Option<String> {
        match self.objects.get(&CfHandle(handle.0))? {
            BridgedValue::Text(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// Read the integer behind an NSNumber handle.
    pub fn ns_number_int_value(&self, handle: NsHandle) -> Option<i64> {
        match self.objects.get(&CfHandle(handle.0))? {
            BridgedValue::Int(v) => Some(*v),
            BridgedValue::Double(v) => Some(*v as i64),
            BridgedValue::Bool(v) => Some(i64::from(*v)),
            _ => None,
        }
    }

    /// Read the double behind an NSNumber handle.
    pub fn ns_number_double_value(&self, handle: NsHandle) -> Option<f64> {
        match self.objects.get(&CfHandle(handle.0))? {
            BridgedValue::Double(v) => Some(*v),
            BridgedValue::Int(v) => Some(*v as f64),
            BridgedValue::Bool(v) => Some(f64::from(*v as u8)),
            _ => None,
        }
    }

    /// The items of an NSArray handle, as NS handles.
    pub fn ns_array_items(&self, handle: NsHandle) -> Option<Vec<NsHandle>> {
        match self.objects.get(&CfHandle(handle.0))? {
            BridgedValue::Array(items) => Some(
                items
                    .iter()
                    .map(|h| NsHandle(h.0))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// The value for a key in an NSDictionary handle.
    pub fn ns_dictionary_value(&self, handle: NsHandle, key: &str) -> Option<NsHandle> {
        match self.objects.get(&CfHandle(handle.0))? {
            BridgedValue::Dictionary(pairs) => pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| NsHandle(v.0)),
            _ => None,
        }
    }

    /// The seconds-since-1970 behind an NSDate handle.
    pub fn ns_date_value(&self, handle: NsHandle) -> Option<f64> {
        match self.objects.get(&CfHandle(handle.0))? {
            BridgedValue::Date(v) => Some(*v),
            _ => None,
        }
    }
}

impl Default for TollFreeBridge {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_string_bridges_to_nsstring() {
        let mut bridge = TollFreeBridge::new();
        let cf = bridge.cf_string("hello");
        let ns = TollFreeBridge::bridge_to_ns(cf);
        assert_eq!(ns.0, cf.0);
        assert_eq!(bridge.ns_string_value(ns).as_deref(), Some("hello"));
        // Bridging back gives the same handle.
        assert_eq!(TollFreeBridge::bridge_to_cf(ns), cf);
        // A string handle does not read as a number.
        assert_eq!(bridge.ns_number_int_value(ns), None);
    }

    #[test]
    fn cf_number_int_and_double_round_trip() {
        let mut bridge = TollFreeBridge::new();
        let int = bridge.cf_number_int(42);
        let ns = TollFreeBridge::bridge_to_ns(int);
        assert_eq!(bridge.ns_number_int_value(ns), Some(42));
        assert_eq!(bridge.ns_number_double_value(ns), Some(42.0));
        let dbl = bridge.cf_number_double(2.5);
        let ns = TollFreeBridge::bridge_to_ns(dbl);
        assert_eq!(bridge.ns_number_double_value(ns), Some(2.5));
        assert_eq!(bridge.ns_number_int_value(ns), Some(2));
        let yes = bridge.cf_bool(true);
        assert_eq!(
            bridge.ns_number_int_value(TollFreeBridge::bridge_to_ns(yes)),
            Some(1)
        );
    }

    #[test]
    fn cf_array_of_numbers_bridges_to_nsarray() {
        let mut bridge = TollFreeBridge::new();
        let a = bridge.cf_number_int(10);
        let b = bridge.cf_number_int(20);
        let c = bridge.cf_number_int(12);
        let array = bridge.cf_array(&[a, b, c]);
        let ns = TollFreeBridge::bridge_to_ns(array);
        let items = bridge.ns_array_items(ns).unwrap();
        assert_eq!(items.len(), 3);
        let sum: i64 = items
            .iter()
            .map(|h| bridge.ns_number_int_value(*h).unwrap())
            .sum();
        assert_eq!(sum, 42);
    }

    #[test]
    fn cf_dictionary_bridges_to_nsdictionary() {
        let mut bridge = TollFreeBridge::new();
        let answer = bridge.cf_number_int(42);
        let name = bridge.cf_string("calculator");
        let dict = bridge.cf_dictionary(&[
            ("answer".to_string(), answer),
            ("name".to_string(), name),
        ]);
        let ns = TollFreeBridge::bridge_to_ns(dict);
        let got = bridge.ns_dictionary_value(ns, "answer").unwrap();
        assert_eq!(bridge.ns_number_int_value(got), Some(42));
        let got = bridge.ns_dictionary_value(ns, "name").unwrap();
        assert_eq!(bridge.ns_string_value(got).as_deref(), Some("calculator"));
        assert_eq!(bridge.ns_dictionary_value(ns, "missing"), None);
    }

    #[test]
    fn cf_date_bridges_to_nsdate() {
        let mut bridge = TollFreeBridge::new();
        let date = bridge.cf_date(1_700_000_000.0);
        let ns = TollFreeBridge::bridge_to_ns(date);
        assert_eq!(bridge.ns_date_value(ns), Some(1_700_000_000.0));
    }
}
