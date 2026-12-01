//! Foundation round 2.
//!
//! Milestone 57. Second pass over the Foundation surface:
//! a notification center, a defaults store, bundle metadata,
//! recorded method invocations, a byte-level value box, and
//! more `NSDecimalNumber` arithmetic. All in-memory; the
//! notification center delivers synchronously to registered
//! observers, and defaults never touch disk.

use crate::values::{NSDecimal, NSDecimalNumber, NSDecimalNumberHandler, ValueError};
use std::collections::HashMap;

// ------------------------------------------------------------ Notification center

/// One posted notification, as recorded in the delivery log.
#[derive(Debug, Clone)]
pub struct PostedNotification {
    pub name: String,
    pub object: Option<u64>,
    pub user_info: HashMap<String, String>,
}

/// A notification center: observers subscribe to a name, an
/// object, or both; `post` delivers synchronously to every
/// matching observer in registration order.
pub struct FoundationNotificationCenter {
    observers: Vec<(u32, Option<String>, Option<u64>)>,
    next_id: u32,
    deliveries: Vec<(u32, PostedNotification)>,
}

impl FoundationNotificationCenter {
    pub fn new() -> Self {
        Self {
            observers: Vec::new(),
            next_id: 1,
            deliveries: Vec::new(),
        }
    }

    /// Register an observer. Returns its id. A `None` name
    /// matches every notification; a `None` object matches
    /// every object.
    pub fn add_observer(&mut self, name: Option<&str>, object: Option<u64>) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.observers
            .push((id, name.map(|s| s.to_string()), object));
        id
    }

    /// Remove an observer. Returns false when the id is unknown.
    pub fn remove_observer(&mut self, id: u32) -> bool {
        let before = self.observers.len();
        self.observers.retain(|(oid, _, _)| *oid != id);
        self.observers.len() != before
    }

    /// Post a notification and record every delivery.
    pub fn post(
        &mut self,
        name: &str,
        object: Option<u64>,
        user_info: HashMap<String, String>,
    ) -> usize {
        let notification = PostedNotification {
            name: name.to_string(),
            object,
            user_info,
        };
        let mut count = 0;
        for (id, obs_name, obs_object) in &self.observers {
            let name_matches = obs_name.as_deref().map(|n| n == name).unwrap_or(true);
            let object_matches = obs_object.map(|o| Some(o) == object).unwrap_or(true);
            if name_matches && object_matches {
                self.deliveries.push((*id, notification.clone()));
                count += 1;
            }
        }
        count
    }

    /// How many notifications were delivered to one observer.
    pub fn delivery_count(&self, observer: u32) -> usize {
        self.deliveries.iter().filter(|(id, _)| *id == observer).count()
    }

    /// How many notifications with this name were delivered.
    pub fn delivery_count_for_name(&self, name: &str) -> usize {
        self.deliveries
            .iter()
            .filter(|(_, n)| n.name == name)
            .count()
    }

    pub fn deliveries(&self) -> &[(u32, PostedNotification)] {
        &self.deliveries
    }

    pub fn observer_count(&self) -> usize {
        self.observers.len()
    }
}

impl Default for FoundationNotificationCenter {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ Defaults store

/// A typed value in the defaults store.
#[derive(Debug, Clone, PartialEq)]
pub enum DefaultsValue {
    String(String),
    Int(i64),
    Bool(bool),
    Double(f64),
    Strings(Vec<String>),
}

/// A user-defaults store with registered defaults: reads fall
/// back to the registered value when nothing was set, and
/// `synchronize` reports how many values were written since
/// the last sync.
pub struct FoundationDefaults {
    registered: HashMap<String, DefaultsValue>,
    values: HashMap<String, DefaultsValue>,
    writes_since_sync: u64,
}

impl FoundationDefaults {
    pub fn new() -> Self {
        Self {
            registered: HashMap::new(),
            values: HashMap::new(),
            writes_since_sync: 0,
        }
    }

    pub fn register_defaults(&mut self, defaults: HashMap<String, DefaultsValue>) {
        for (k, v) in defaults {
            self.registered.entry(k).or_insert(v);
        }
    }

    pub fn set(&mut self, key: &str, value: DefaultsValue) {
        self.values.insert(key.to_string(), value);
        self.writes_since_sync += 1;
    }

    pub fn get(&self, key: &str) -> Option<&DefaultsValue> {
        self.values.get(key).or_else(|| self.registered.get(key))
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(DefaultsValue::String(s)) => Some(s),
            _ => None,
        }
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        match self.get(key) {
            Some(DefaultsValue::Int(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(DefaultsValue::Bool(b)) => Some(*b),
            _ => None,
        }
    }

    pub fn double(&self, key: &str) -> Option<f64> {
        match self.get(key) {
            Some(DefaultsValue::Double(d)) => Some(*d),
            _ => None,
        }
    }

    pub fn remove(&mut self, key: &str) -> bool {
        self.values.remove(key).is_some()
    }

    /// Record a sync; returns how many values were written
    /// since the previous sync.
    pub fn synchronize(&mut self) -> u64 {
        let n = self.writes_since_sync;
        self.writes_since_sync = 0;
        n
    }

    pub fn count(&self) -> usize {
        self.values.len()
    }
}

impl Default for FoundationDefaults {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ Bundle metadata

/// Metadata for one bundle: identifier, version, an info
/// dictionary, and the resources it ships.
#[derive(Debug, Clone)]
pub struct BundleMetadata {
    pub identifier: String,
    pub version: String,
    info: HashMap<String, String>,
    resources: HashMap<(String, String), String>,
}

impl BundleMetadata {
    pub fn new(identifier: &str, version: &str) -> Self {
        Self {
            identifier: identifier.to_string(),
            version: version.to_string(),
            info: HashMap::new(),
            resources: HashMap::new(),
        }
    }

    pub fn set_info(&mut self, key: &str, value: &str) {
        self.info.insert(key.to_string(), value.to_string());
    }

    pub fn info_value(&self, key: &str) -> Option<&str> {
        self.info.get(key).map(|s| s.as_str())
    }

    pub fn add_resource(&mut self, name: &str, ext: &str, path: &str) {
        self.resources
            .insert((name.to_string(), ext.to_string()), path.to_string());
    }

    /// The path of a resource, or `None` when the bundle does
    /// not ship it.
    pub fn path_for_resource(&self, name: &str, ext: &str) -> Option<&str> {
        self.resources
            .get(&(name.to_string(), ext.to_string()))
            .map(|s| s.as_str())
    }

    /// A localized string: the info dictionary wins, otherwise
    /// the key itself is the fallback, as `NSLocalizedString`
    /// does for a missing table entry.
    pub fn localized_string(&self, key: &str) -> String {
        self.info_value(key).unwrap_or(key).to_string()
    }

    pub fn executable_path(&self) -> String {
        format!("/{}.app/{}", self.identifier, self.identifier)
    }
}

/// A registry of loaded bundles, keyed by identifier.
pub struct BundleRegistry {
    bundles: HashMap<String, BundleMetadata>,
}

impl BundleRegistry {
    pub fn new() -> Self {
        Self {
            bundles: HashMap::new(),
        }
    }

    /// Load a bundle. Returns false when the identifier is
    /// already loaded.
    pub fn load_bundle(&mut self, bundle: BundleMetadata) -> bool {
        if self.bundles.contains_key(&bundle.identifier) {
            return false;
        }
        self.bundles.insert(bundle.identifier.clone(), bundle);
        true
    }

    pub fn bundle(&self, identifier: &str) -> Option<&BundleMetadata> {
        self.bundles.get(identifier)
    }

    pub fn bundle_count(&self) -> usize {
        self.bundles.len()
    }

    pub fn identifiers(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.bundles.keys().map(|s| s.as_str()).collect();
        ids.sort_unstable();
        ids
    }
}

impl Default for BundleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ Method invocation

/// A recorded method invocation: target object, selector,
/// string arguments, and the return value once invoked.
#[derive(Debug, Clone)]
pub struct MethodInvocation {
    pub target: u64,
    pub selector: String,
    pub args: Vec<String>,
    pub return_value: Option<String>,
}

impl MethodInvocation {
    pub fn new(target: u64, selector: &str, args: &[&str]) -> Self {
        Self {
            target,
            selector: selector.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            return_value: None,
        }
    }
}

/// An invocation dispatcher: handlers are registered per
/// selector, and every invocation is recorded with its return
/// value. Unknown selectors are a typed error.
pub struct InvocationDispatcher {
    handlers: HashMap<String, Box<dyn Fn(&[String]) -> String>>,
    log: Vec<MethodInvocation>,
}

impl InvocationDispatcher {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            log: Vec::new(),
        }
    }

    pub fn register_handler<F: Fn(&[String]) -> String + 'static>(
        &mut self,
        selector: &str,
        handler: F,
    ) {
        self.handlers.insert(selector.to_string(), Box::new(handler));
    }

    /// Invoke a recorded invocation. Returns the return value,
    /// or `Err` naming the unknown selector.
    pub fn invoke(&mut self, mut invocation: MethodInvocation) -> Result<String, String> {
        let handler = self.handlers.get(&invocation.selector).ok_or_else(|| {
            format!("no handler for selector {}", invocation.selector)
        })?;
        let ret = handler(&invocation.args);
        invocation.return_value = Some(ret.clone());
        self.log.push(invocation);
        Ok(ret)
    }

    pub fn invocation_count(&self) -> usize {
        self.log.len()
    }

    pub fn invocation_count_for(&self, selector: &str) -> usize {
        self.log.iter().filter(|i| i.selector == selector).count()
    }

    pub fn log(&self) -> &[MethodInvocation] {
        &self.log
    }
}

impl Default for InvocationDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ Value box

/// A byte-level value box: raw bytes plus an ObjC type
/// encoding. FNV-1a hashing, equality over bytes and encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueBox {
    bytes: Vec<u8>,
    encoding: String,
}

impl ValueBox {
    pub fn new(bytes: Vec<u8>, encoding: &str) -> Self {
        Self {
            bytes,
            encoding: encoding.to_string(),
        }
    }

    pub fn from_i64(value: i64) -> Self {
        Self::new(value.to_le_bytes().to_vec(), "q")
    }

    pub fn from_double(value: f64) -> Self {
        Self::new(value.to_le_bytes().to_vec(), "d")
    }

    pub fn from_bool(value: bool) -> Self {
        Self::new(vec![value as u8], "B")
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn encoding(&self) -> &str {
        &self.encoding
    }

    pub fn to_i64(&self) -> Option<i64> {
        if self.encoding == "q" && self.bytes.len() == 8 {
            Some(i64::from_le_bytes(self.bytes.clone().try_into().ok()?))
        } else {
            None
        }
    }

    pub fn to_double(&self) -> Option<f64> {
        if self.encoding == "d" && self.bytes.len() == 8 {
            Some(f64::from_le_bytes(self.bytes.clone().try_into().ok()?))
        } else {
            None
        }
    }

    pub fn to_bool(&self) -> Option<bool> {
        if self.encoding == "B" && self.bytes.len() == 1 {
            Some(self.bytes[0] != 0)
        } else {
            None
        }
    }

    /// FNV-1a over the bytes, mixed with the encoding.
    pub fn fnv_hash(&self) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &b in &self.bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        for &b in self.encoding.as_bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }
}

// ------------------------------------------------------------ NSDecimalNumber round 2

impl NSDecimalNumber {
    /// Swift-style `adding(_:)`, with the rounding handler.
    pub fn adding(&self, other: &Self, handler: &NSDecimalNumberHandler) -> Result<Self, ValueError> {
        let sum = self.add(other)?;
        Ok(handler.round_decimal_number(&sum))
    }

    /// Swift-style `subtracting(_:)`.
    pub fn subtracting(&self, other: &Self, handler: &NSDecimalNumberHandler) -> Result<Self, ValueError> {
        let diff = self.subtract(other)?;
        Ok(handler.round_decimal_number(&diff))
    }

    /// Swift-style `multiplying(by:)`.
    pub fn multiplying_by(&self, other: &Self, handler: &NSDecimalNumberHandler) -> Result<Self, ValueError> {
        let product = self.multiply(other)?;
        Ok(handler.round_decimal_number(&product))
    }

    /// Swift-style `dividing(by:)`. Division by zero is a typed
    /// error, never infinity.
    pub fn dividing_by(&self, other: &Self, handler: &NSDecimalNumberHandler) -> Result<Self, ValueError> {
        let quotient = self.divide(other)?;
        Ok(handler.round_decimal_number(&quotient))
    }

    /// Round to the handler's scale and mode.
    pub fn rounding_according_to_behavior(
        &self,
        handler: &NSDecimalNumberHandler,
    ) -> Self {
        handler.round_decimal_number(self)
    }

    /// Raise to a non-negative integer power.
    pub fn power(&self, exponent: u32) -> Result<Self, ValueError> {
        let mut result = Self::one();
        for _ in 0..exponent {
            result = result.multiply(self)?;
        }
        Ok(result)
    }

    /// Absolute value.
    pub fn abs(&self) -> Self {
        if self.compare(&Self::zero()) == std::cmp::Ordering::Less {
            Self::zero().subtract(self).unwrap_or_else(|_| Self::zero())
        } else {
            self.clone()
        }
    }

    /// Negated value.
    pub fn negated(&self) -> Self {
        Self::zero().subtract(self).unwrap_or_else(|_| Self::zero())
    }

    pub fn is_zero(&self) -> bool {
        self.compare(&Self::zero()) == std::cmp::Ordering::Equal
    }

    pub fn is_one(&self) -> bool {
        self.compare(&Self::one()) == std::cmp::Ordering::Equal
    }
}

impl NSDecimalNumberHandler {
    /// Round an `NSDecimalNumber` to this handler's scale and
    /// mode, via the `NSDecimal` path.
    pub fn round_decimal_number(&self, decimal: &NSDecimalNumber) -> NSDecimalNumber {
        let as_decimal = NSDecimal::from_string(&decimal.to_string())
            .unwrap_or_else(|_| NSDecimal::zero());
        match self.round(&as_decimal) {
            Ok(rounded) => NSDecimalNumber::from_string(&rounded.to_string())
                .unwrap_or_else(|_| decimal.clone()),
            Err(_) => decimal.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::NSRoundingMode;

    #[test]
    fn notification_center_filters_by_name_and_object() {
        let mut center = FoundationNotificationCenter::new();
        let all = center.add_observer(None, None);
        let named = center.add_observer(Some("Tick"), None);
        let objected = center.add_observer(Some("Tick"), Some(7));
        let mut info = HashMap::new();
        info.insert("n".to_string(), "21".to_string());
        assert_eq!(center.post("Tick", Some(7), info), 3);
        assert_eq!(center.post("Tock", None, HashMap::new()), 1);
        assert_eq!(center.delivery_count(all), 2);
        assert_eq!(center.delivery_count(named), 1);
        assert_eq!(center.delivery_count(objected), 1);
        assert_eq!(center.delivery_count_for_name("Tick"), 3);
        assert!(center.remove_observer(named));
        assert_eq!(center.post("Tick", Some(7), HashMap::new()), 2);
        assert_eq!(center.observer_count(), 2);
    }

    #[test]
    fn defaults_registered_fallback_and_sync() {
        let mut defaults = FoundationDefaults::new();
        let mut reg = HashMap::new();
        reg.insert("volume".to_string(), DefaultsValue::Int(11));
        reg.insert("name".to_string(), DefaultsValue::String("spy".to_string()));
        defaults.register_defaults(reg);
        assert_eq!(defaults.int("volume"), Some(11));
        assert_eq!(defaults.string("name"), Some("spy"));
        assert_eq!(defaults.bool("missing"), None);
        defaults.set("volume", DefaultsValue::Int(21));
        defaults.set("muted", DefaultsValue::Bool(true));
        assert_eq!(defaults.int("volume"), Some(21));
        assert_eq!(defaults.bool("muted"), Some(true));
        assert_eq!(defaults.synchronize(), 2);
        assert_eq!(defaults.synchronize(), 0);
        assert!(defaults.remove("muted"));
        assert_eq!(defaults.bool("muted"), None);
        assert_eq!(defaults.count(), 1);
    }

    #[test]
    fn bundle_registry_loads_and_localizes() {
        let mut registry = BundleRegistry::new();
        let mut bundle = BundleMetadata::new("com.spyboy.testapp", "1.0");
        bundle.set_info("CFBundleName", "TestApp");
        bundle.add_resource("Icon", "png", "/TestApp.app/Icon.png");
        assert!(registry.load_bundle(bundle));
        assert!(!registry.load_bundle(BundleMetadata::new("com.spyboy.testapp", "1.0")));
        let b = registry.bundle("com.spyboy.testapp").unwrap();
        assert_eq!(b.info_value("CFBundleName"), Some("TestApp"));
        assert_eq!(b.path_for_resource("Icon", "png"), Some("/TestApp.app/Icon.png"));
        assert_eq!(b.path_for_resource("Missing", "png"), None);
        assert_eq!(b.localized_string("CFBundleName"), "TestApp");
        assert_eq!(b.localized_string("NoSuchKey"), "NoSuchKey");
        assert_eq!(b.executable_path(), "/com.spyboy.testapp.app/com.spyboy.testapp");
        assert_eq!(registry.bundle_count(), 1);
        assert_eq!(registry.identifiers(), vec!["com.spyboy.testapp"]);
    }

    #[test]
    fn invocation_dispatcher_records_and_errors() {
        let mut dispatcher = InvocationDispatcher::new();
        dispatcher.register_handler("add:", |args| {
            let a: i64 = args[0].parse().unwrap_or(0);
            let b: i64 = args[1].parse().unwrap_or(0);
            (a + b).to_string()
        });
        let inv = MethodInvocation::new(0x100, "add:", &["21", "21"]);
        assert_eq!(dispatcher.invoke(inv).unwrap(), "42");
        assert_eq!(dispatcher.invocation_count(), 1);
        assert_eq!(dispatcher.invocation_count_for("add:"), 1);
        let bad = MethodInvocation::new(0x100, "nope", &[]);
        assert!(dispatcher.invoke(bad).is_err());
        assert_eq!(dispatcher.log()[0].return_value.as_deref(), Some("42"));
    }

    #[test]
    fn value_box_round_trips_and_hashes() {
        let v = ValueBox::from_i64(42);
        assert_eq!(v.to_i64(), Some(42));
        assert_eq!(v.to_double(), None);
        let d = ValueBox::from_double(2.5);
        assert_eq!(d.to_double(), Some(2.5));
        let b = ValueBox::from_bool(true);
        assert_eq!(b.to_bool(), Some(true));
        assert_ne!(ValueBox::from_i64(1).fnv_hash(), ValueBox::from_i64(2).fnv_hash());
        assert_eq!(
            ValueBox::new(vec![1, 2], "q"),
            ValueBox::new(vec![1, 2], "q")
        );
        assert_ne!(
            ValueBox::new(vec![1, 2], "q"),
            ValueBox::new(vec![1, 2], "d")
        );
    }

    #[test]
    fn decimal_number_round2_arithmetic() {
        let handler = NSDecimalNumberHandler::new(NSRoundingMode::Plain, 2);
        let a = NSDecimalNumber::from_string("21.00").unwrap();
        let b = NSDecimalNumber::from_string("21.00").unwrap();
        assert_eq!(
            a.adding(&b, &handler).unwrap().double_value(),
            42.0
        );
        assert_eq!(a.subtracting(&b, &handler).unwrap().is_zero(), true);
        assert_eq!(
            a.multiplying_by(&NSDecimalNumber::from_string("2").unwrap(), &handler)
                .unwrap()
                .double_value(),
            42.0
        );
        assert_eq!(
            a.dividing_by(&NSDecimalNumber::from_string("2").unwrap(), &handler)
                .unwrap()
                .double_value(),
            10.5
        );
        assert!(a
            .dividing_by(&NSDecimalNumber::zero(), &handler)
            .is_err());
        assert_eq!(
            NSDecimalNumber::from_string("2").unwrap().power(5).unwrap().to_string(),
            "32"
        );
        let neg = NSDecimalNumber::from_string("-21").unwrap();
        assert_eq!(neg.abs().to_string(), "21");
        assert_eq!(neg.negated().to_string(), "21");
        assert!(NSDecimalNumber::one().is_one());
        assert!(NSDecimalNumber::zero().is_zero());
        let rounded = NSDecimalNumber::from_string("21.005")
            .unwrap()
            .rounding_according_to_behavior(&handler);
        assert_eq!(rounded.to_string(), "21.01");
    }
}
