//! Swift property wrappers, result builders, key paths, and
//! Sendable checking.
//!
//! A property wrapper is a type that manages a value through a
//! `wrappedValue` and an optional `projectedValue` (the `$`
//! binding). `@AppStorage` is a built-in wrapper backed by
//! UserDefaults; custom wrappers are any type implementing the
//! `PropertyWrapper` trait. Result builders turn a list of
//! declarations into one value: `@ViewBuilder` for view trees,
//! `@ArrayBuilder` for plain element lists. Key paths read and
//! write a property through a composable reference. Sendable
//! checking rejects non-Sendable values captured by a task.
//!
//! All of this is host-side modelling of the language semantics:
//! there is no Swift compiler here, so the wrappers are Rust
//! types with the same shape as the Swift ones.

use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;

// ---------------------------------------------------------------------
// Key-value storage backing @AppStorage
// ---------------------------------------------------------------------

/// The storage a property wrapper backed by defaults reads and
/// writes. Implemented by the in-memory store here and, in the
/// tests, by a thin adapter over the real `NSUserDefaults`.
pub trait KeyValueStore {
    /// Flush pending writes to disk. A no-op for stores that do
    /// not persist.
    fn synchronize(&self) {}

    fn get_string(&self, key: &str) -> Option<String>;
    fn set_string(&mut self, key: &str, value: &str);
    fn get_int(&self, key: &str) -> Option<i64>;
    fn set_int(&mut self, key: &str, value: i64);
    fn get_bool(&self, key: &str) -> Option<bool>;
    fn set_bool(&mut self, key: &str, value: bool);
    fn get_double(&self, key: &str) -> Option<f64>;
    fn set_double(&mut self, key: &str, value: f64);
}

/// In-memory key-value store, for tests and for defaults that do
/// not need to be persisted.
#[derive(Debug, Default)]
pub struct MemoryStore {
    map: HashMap<String, String>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl KeyValueStore for MemoryStore {
    fn get_string(&self, key: &str) -> Option<String> {
        self.map.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: &str) {
        self.map.insert(key.to_string(), value.to_string());
    }

    fn get_int(&self, key: &str) -> Option<i64> {
        self.map.get(key).and_then(|v| v.parse().ok())
    }

    fn set_int(&mut self, key: &str, value: i64) {
        self.map.insert(key.to_string(), value.to_string());
    }

    fn get_bool(&self, key: &str) -> Option<bool> {
        self.map.get(key).and_then(|v| v.parse().ok())
    }

    fn set_bool(&mut self, key: &str, value: bool) {
        self.map.insert(key.to_string(), value.to_string());
    }

    fn get_double(&self, key: &str) -> Option<f64> {
        self.map.get(key).and_then(|v| v.parse().ok())
    }

    fn set_double(&mut self, key: &str, value: f64) {
        self.map.insert(key.to_string(), value.to_string());
    }
}

/// A value an `@AppStorage` property can hold.
pub trait StoredValue: Clone {
    fn read(store: &dyn KeyValueStore, key: &str) -> Option<Self>;
    fn write(store: &mut dyn KeyValueStore, key: &str, value: &Self);
}

impl StoredValue for String {
    fn read(store: &dyn KeyValueStore, key: &str) -> Option<Self> {
        store.get_string(key)
    }

    fn write(store: &mut dyn KeyValueStore, key: &str, value: &Self) {
        store.set_string(key, value);
    }
}

impl StoredValue for i64 {
    fn read(store: &dyn KeyValueStore, key: &str) -> Option<Self> {
        store.get_int(key)
    }

    fn write(store: &mut dyn KeyValueStore, key: &str, value: &Self) {
        store.set_int(key, *value);
    }
}

impl StoredValue for bool {
    fn read(store: &dyn KeyValueStore, key: &str) -> Option<Self> {
        store.get_bool(key)
    }

    fn write(store: &mut dyn KeyValueStore, key: &str, value: &Self) {
        store.set_bool(key, *value);
    }
}

impl StoredValue for f64 {
    fn read(store: &dyn KeyValueStore, key: &str) -> Option<Self> {
        store.get_double(key)
    }

    fn write(store: &mut dyn KeyValueStore, key: &str, value: &Self) {
        store.set_double(key, *value);
    }
}

// ---------------------------------------------------------------------
// Property wrappers
// ---------------------------------------------------------------------

/// A Swift property wrapper: `wrappedValue` is the value the
/// property reads and writes, `projectedValue` is the `$` binding.
pub trait PropertyWrapper {
    type Value: Clone;
    type Projected;

    fn wrapped_value(&self) -> Self::Value;
    fn set_wrapped_value(&mut self, value: Self::Value);
    fn projected_value(&self) -> Self::Projected;
}

/// `@AppStorage`: a property whose value lives in UserDefaults
/// (any `KeyValueStore`) under `key`, falling back to `default`
/// until it is written. The store is shared through `Rc<RefCell>`
/// so the projected binding and the wrapper see the same value.
pub struct AppStorage<T: StoredValue> {
    store: Rc<RefCell<dyn KeyValueStore>>,
    key: String,
    default: T,
}

impl<T: StoredValue> AppStorage<T> {
    pub fn new(store: Rc<RefCell<dyn KeyValueStore>>, key: &str, default: T) -> Self {
        Self {
            store,
            key: key.to_string(),
            default,
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

impl<T: StoredValue> PropertyWrapper for AppStorage<T> {
    type Value = T;
    type Projected = AppStorageBinding<T>;

    fn wrapped_value(&self) -> T {
        let store = self.store.borrow();
        T::read(&*store, &self.key).unwrap_or_else(|| self.default.clone())
    }

    fn set_wrapped_value(&mut self, value: T) {
        let mut store = self.store.borrow_mut();
        T::write(&mut *store, &self.key, &value);
    }

    fn projected_value(&self) -> AppStorageBinding<T> {
        AppStorageBinding {
            store: Rc::clone(&self.store),
            key: self.key.clone(),
            default: self.default.clone(),
            marker: PhantomData,
        }
    }
}

/// The `$` binding of an `@AppStorage` property: reads and writes
/// the same stored value as the wrapper.
pub struct AppStorageBinding<T: StoredValue> {
    store: Rc<RefCell<dyn KeyValueStore>>,
    key: String,
    default: T,
    marker: PhantomData<T>,
}

impl<T: StoredValue> AppStorageBinding<T> {
    pub fn wrapped_value(&self) -> T {
        let store = self.store.borrow();
        T::read(&*store, &self.key).unwrap_or_else(|| self.default.clone())
    }

    pub fn set(&self, value: T) {
        let mut store = self.store.borrow_mut();
        T::write(&mut *store, &self.key, &value);
    }
}

/// A custom property wrapper that clamps its value into `[min,
/// max]`. The projected value is the wrapper itself, so `$count`
/// can read the clamped value and the bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct Clamped<T: Clone + PartialOrd> {
    value: T,
    min: T,
    max: T,
}

impl<T: Clone + PartialOrd> Clamped<T> {
    pub fn new(value: T, min: T, max: T) -> Self {
        let value = if value < min {
            min.clone()
        } else if value > max {
            max.clone()
        } else {
            value
        };
        Self { value, min, max }
    }

    pub fn min(&self) -> &T {
        &self.min
    }

    pub fn max(&self) -> &T {
        &self.max
    }
}

impl<T: Clone + PartialOrd> PropertyWrapper for Clamped<T> {
    type Value = T;
    type Projected = Self;

    fn wrapped_value(&self) -> T {
        self.value.clone()
    }

    fn set_wrapped_value(&mut self, value: T) {
        self.value = if value < self.min {
            self.min.clone()
        } else if value > self.max {
            self.max.clone()
        } else {
            value
        };
    }

    fn projected_value(&self) -> Self {
        self.clone()
    }
}

// ---------------------------------------------------------------------
// Result builders
// ---------------------------------------------------------------------

/// A node a `@ViewBuilder` closure can produce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltNode {
    Text(String),
    Button(String),
    VStack(Vec<BuiltNode>),
    HStack(Vec<BuiltNode>),
}

impl BuiltNode {
    /// The number of leaf nodes in the tree.
    pub fn leaf_count(&self) -> usize {
        match self {
            BuiltNode::Text(_) | BuiltNode::Button(_) => 1,
            BuiltNode::VStack(children) | BuiltNode::HStack(children) => {
                children.iter().map(BuiltNode::leaf_count).sum()
            }
        }
    }
}

/// `@ViewBuilder`: combines view declarations into a list. Each
/// method mirrors a `buildBlock` / `buildEither` /
/// `buildOptional` / `buildArray` result-builder requirement.
pub struct ViewBuilder;

impl ViewBuilder {
    pub fn build_block(nodes: Vec<BuiltNode>) -> Vec<BuiltNode> {
        nodes
    }

    pub fn build_either(
        first: Option<Vec<BuiltNode>>,
        second: Option<Vec<BuiltNode>>,
    ) -> Vec<BuiltNode> {
        first.or(second).unwrap_or_default()
    }

    pub fn build_optional(node: Option<BuiltNode>) -> Vec<BuiltNode> {
        node.into_iter().collect()
    }

    pub fn build_array(groups: Vec<Vec<BuiltNode>>) -> Vec<BuiltNode> {
        groups.into_iter().flatten().collect()
    }

    pub fn build_limited_availability(node: BuiltNode) -> Vec<BuiltNode> {
        vec![node]
    }
}

/// `@ArrayBuilder`: the same combinators for plain element lists,
/// e.g. building `[Int]` from literal declarations.
pub struct ArrayBuilder;

impl ArrayBuilder {
    pub fn build_block<T: Clone>(items: Vec<T>) -> Vec<T> {
        items
    }

    pub fn build_either<T: Clone>(
        first: Option<Vec<T>>,
        second: Option<Vec<T>>,
    ) -> Vec<T> {
        first.or(second).unwrap_or_default()
    }

    pub fn build_optional<T: Clone>(item: Option<T>) -> Vec<T> {
        item.into_iter().collect()
    }

    pub fn build_array<T: Clone>(groups: Vec<Vec<T>>) -> Vec<T> {
        groups.into_iter().flatten().collect()
    }
}

// ---------------------------------------------------------------------
// Key paths
// ---------------------------------------------------------------------

/// A Swift key path: reads and writes one property of `Root`.
/// `append` composes two key paths, so
/// `\Settings.counter.count` is `counter` appended with `count`.
pub struct KeyPath<Root: 'static, Value: Clone + 'static> {
    get: Rc<dyn Fn(&Root) -> Value>,
    set: Rc<dyn Fn(&mut Root, Value)>,
}

impl<Root: 'static, Value: Clone + 'static> KeyPath<Root, Value> {
    pub fn new(
        get: impl Fn(&Root) -> Value + 'static,
        set: impl Fn(&mut Root, Value) + 'static,
    ) -> Self {
        Self {
            get: Rc::new(get),
            set: Rc::new(set),
        }
    }

    pub fn get(&self, root: &Root) -> Value {
        (self.get)(root)
    }

    pub fn set(&self, root: &mut Root, value: Value) {
        (self.set)(root, value);
    }

    /// Compose with a key path on the value type. Writing through
    /// the composed path reads the intermediate value, writes the
    /// leaf, and writes the intermediate back.
    pub fn append<Next: Clone + 'static>(&self, next: KeyPath<Value, Next>) -> KeyPath<Root, Next> {
        let outer_get = Rc::clone(&self.get);
        let outer_get_for_set = Rc::clone(&self.get);
        let outer_set = Rc::clone(&self.set);
        let inner_get = next.get;
        let inner_set = next.set;
        KeyPath {
            get: Rc::new(move |root: &Root| inner_get(&outer_get(root))),
            set: Rc::new(move |root: &mut Root, value: Next| {
                let mut mid = outer_get_for_set(root);
                inner_set(&mut mid, value);
                outer_set(root, mid);
            }),
        }
    }
}

impl<Root: 'static, Value: Clone + 'static> Clone for KeyPath<Root, Value> {
    fn clone(&self) -> Self {
        Self {
            get: Rc::clone(&self.get),
            set: Rc::clone(&self.set),
        }
    }
}

// ---------------------------------------------------------------------
// Sendable checking
// ---------------------------------------------------------------------

/// A value a task closure captures, with whether the value's type
/// is Sendable. A non-Sendable capture is a typed error at spawn
/// time, not a data race at run time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedValue {
    pub name: String,
    pub type_name: String,
    pub sendable: bool,
}

impl CapturedValue {
    pub fn sendable(name: &str, type_name: &str) -> Self {
        Self {
            name: name.to_string(),
            type_name: type_name.to_string(),
            sendable: true,
        }
    }

    pub fn non_sendable(name: &str, type_name: &str) -> Self {
        Self {
            name: name.to_string(),
            type_name: type_name.to_string(),
            sendable: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SwiftError;

    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    struct Counter {
        count: u64,
        label: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    struct Settings {
        counter: Counter,
    }

    #[test]
    fn app_storage_defaults_then_persists_in_memory_store() {
        let store: Rc<RefCell<dyn KeyValueStore>> =
            Rc::new(RefCell::new(MemoryStore::new()));
        let mut launches: AppStorage<i64> =
            AppStorage::new(Rc::clone(&store), "launches", 0);
        assert_eq!(launches.wrapped_value(), 0);
        launches.set_wrapped_value(21);
        assert_eq!(launches.wrapped_value(), 21);
        // A fresh wrapper over the same store sees the stored value.
        let again: AppStorage<i64> = AppStorage::new(Rc::clone(&store), "launches", 0);
        assert_eq!(again.wrapped_value(), 21);
    }

    #[test]
    fn app_storage_projected_binding_writes_through() {
        let store: Rc<RefCell<dyn KeyValueStore>> =
            Rc::new(RefCell::new(MemoryStore::new()));
        let mut name: AppStorage<String> =
            AppStorage::new(Rc::clone(&store), "name", "guest".to_string());
        name.set_wrapped_value("spyboy".to_string());
        let binding = name.projected_value();
        assert_eq!(binding.wrapped_value(), "spyboy");
        binding.set("spyboy2".to_string());
        assert_eq!(name.wrapped_value(), "spyboy2");
    }

    #[test]
    fn app_storage_backed_by_real_user_defaults() {
        use app_environment::{NSUserDefaults, Sandbox};
        struct DefaultsStore(NSUserDefaults);
        impl KeyValueStore for DefaultsStore {
            fn synchronize(&self) {
                let _ = self.0.synchronize();
            }

            fn get_string(&self, key: &str) -> Option<String> {
                self.0.string_for_key(key).map(|s| s.to_string())
            }

            fn set_string(&mut self, key: &str, value: &str) {
                self.0.set_string(key, value);
            }

            fn get_int(&self, key: &str) -> Option<i64> {
                self.0.integer_for_key(key)
            }

            fn set_int(&mut self, key: &str, value: i64) {
                self.0.set_integer(key, value);
            }

            fn get_bool(&self, key: &str) -> Option<bool> {
                self.0.bool_for_key(key)
            }

            fn set_bool(&mut self, key: &str, value: bool) {
                self.0.set_bool(key, value);
            }

            fn get_double(&self, key: &str) -> Option<f64> {
                self.0.double_for_key(key)
            }

            fn set_double(&mut self, key: &str, value: f64) {
                self.0.set_double(key, value);
            }
        }
        let sandbox = Sandbox::new_temp().unwrap();
        let defaults =
            NSUserDefaults::new(&sandbox.preferences(), "com.spyboy.testapp").unwrap();
        let store: Rc<RefCell<dyn KeyValueStore>> =
            Rc::new(RefCell::new(DefaultsStore(defaults)));
        let mut launches: AppStorage<i64> =
            AppStorage::new(Rc::clone(&store), "launches", 0);
        assert_eq!(launches.wrapped_value(), 0);
        launches.set_wrapped_value(21);
        store.borrow().synchronize();
        // A new defaults object over the same directory reads the
        // persisted value back after synchronize.
        let defaults2 =
            NSUserDefaults::new(&sandbox.preferences(), "com.spyboy.testapp").unwrap();
        let store2: Rc<RefCell<dyn KeyValueStore>> =
            Rc::new(RefCell::new(DefaultsStore(defaults2)));
        let again: AppStorage<i64> = AppStorage::new(store2, "launches", 0);
        assert_eq!(again.wrapped_value(), 21);
        let _ = std::fs::remove_dir_all(&sandbox.root);
    }

    #[test]
    fn custom_wrapper_clamps_on_read_and_write() {
        let mut health: Clamped<i64> = Clamped::new(150, 0, 100);
        assert_eq!(health.wrapped_value(), 100);
        health.set_wrapped_value(-5);
        assert_eq!(health.wrapped_value(), 0);
        health.set_wrapped_value(21);
        assert_eq!(health.wrapped_value(), 21);
        let projected = health.projected_value();
        assert_eq!(*projected.min(), 0);
        assert_eq!(*projected.max(), 100);
        assert_eq!(projected.wrapped_value(), 21);
    }

    #[test]
    fn view_builder_combines_branches_and_loops() {
        let nodes = ViewBuilder::build_block(vec![
            BuiltNode::Text("hello".to_string()),
            BuiltNode::VStack(ViewBuilder::build_array(vec![
                ViewBuilder::build_block(vec![BuiltNode::Text("a".to_string())]),
                ViewBuilder::build_optional(Some(BuiltNode::Text("b".to_string()))),
            ])),
            BuiltNode::Button("go".to_string()),
        ]);
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes.iter().map(BuiltNode::leaf_count).sum::<usize>(), 4);
        // if/else branch: only the taken arm contributes.
        let branch = ViewBuilder::build_either(
            Some(vec![BuiltNode::Text("on".to_string())]),
            None,
        );
        assert_eq!(branch.len(), 1);
        let branch = ViewBuilder::build_either(
            None,
            Some(vec![BuiltNode::Text("off".to_string())]),
        );
        assert_eq!(branch, vec![BuiltNode::Text("off".to_string())]);
    }

    #[test]
    fn array_builder_builds_a_list_of_twenty_one() {
        let items = ArrayBuilder::build_array(vec![
            ArrayBuilder::build_block((1..=10).collect()),
            ArrayBuilder::build_optional(Some(11)),
            ArrayBuilder::build_either(Some(vec![12, 13, 14, 15, 16, 17, 18, 19, 20, 21]), None),
        ]);
        assert_eq!(items.len(), 21);
        assert_eq!(items, (1..=21).collect::<Vec<i64>>());
    }

    #[test]
    fn key_path_reads_writes_and_composes() {
        let count_path = KeyPath::new(
            |c: &Counter| c.count,
            |c: &mut Counter, v: u64| c.count = v,
        );
        let mut counter = Counter {
            count: 20,
            label: "taps".to_string(),
        };
        assert_eq!(count_path.get(&counter), 20);
        count_path.set(&mut counter, 21);
        assert_eq!(counter.count, 21);
        // Composed path: \Settings.counter.count
        let counter_path = KeyPath::new(
            |s: &Settings| s.counter.clone(),
            |s: &mut Settings, v: Counter| s.counter = v,
        );
        let full = counter_path.append(count_path);
        let mut settings = Settings::default();
        full.set(&mut settings, 42);
        assert_eq!(settings.counter.count, 42);
        assert_eq!(full.get(&settings), 42);
    }

    #[test]
    fn sendable_check_rejects_non_sendable_captures() {
        let mut runtime = crate::TaskRuntime::new();
        let bad = runtime.spawn_checked(
            &[CapturedValue::non_sendable("view", "UIView")],
            |_| Ok(0),
        );
        assert!(matches!(
            bad,
            Err(SwiftError::NotSendable { .. })
        ));
        let ok = runtime
            .spawn_checked(
                &[CapturedValue::sendable("count", "Int")],
                |_| Ok(42),
            )
            .unwrap();
        let value = runtime.wait(ok).unwrap();
        assert_eq!(value, 42);
    }
}
