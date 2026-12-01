//! JavaScriptCore round 4: a named-script cache and a context
//! pool, value inspection and flattening, promise chains with a
//! settle budget, and a module registry with dependency-ordered
//! loading.
//!
//! Everything runs on the real Boa-backed `JSContext`: cached
//! scripts evaluate through `evaluate_script`, chains settle
//! through Boa's own promise machinery, and modules evaluate
//! their source with an `exports` object the host reads back.

use crate::{JSError, JSContext, JSValue, JsPromiseHandle, JsPromiseState};
use std::collections::HashMap;

// ------------------------------------------------------------ context round 3

/// Named scripts evaluated by name, with hit/miss accounting.
/// Re-registering a name replaces its source. Evaluating an
/// unknown name is a typed error and counts as a miss.
#[derive(Debug, Default)]
pub struct ScriptCache3 {
    scripts: HashMap<String, String>,
    evaluations: HashMap<String, usize>,
    misses: usize,
}

impl ScriptCache3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, name: &str, source: &str) {
        self.scripts.insert(name.to_string(), source.to_string());
    }

    pub fn evaluate(&mut self, ctx: &mut JSContext, name: &str) -> Result<JSValue, JSError> {
        let source = match self.scripts.get(name) {
            Some(source) => source.clone(),
            None => {
                self.misses += 1;
                return Err(JSError {
                    message: format!("no script named {name}"),
                });
            }
        };
        *self.evaluations.entry(name.to_string()).or_insert(0) += 1;
        ctx.evaluate_script(&source)
    }

    pub fn evaluation_count(&self, name: &str) -> usize {
        self.evaluations.get(name).copied().unwrap_or(0)
    }

    pub fn total_evaluations(&self) -> usize {
        self.evaluations.values().sum()
    }

    pub fn misses(&self) -> usize {
        self.misses
    }

    pub fn script_count(&self) -> usize {
        self.scripts.len()
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.scripts.keys().cloned().collect();
        names.sort();
        names
    }
}

/// A pool of JS contexts with a cap on how many exist at once.
/// `acquire` hands out a slot: a released context when one is
/// idle, a fresh one while the pool is under its cap, or `None`
/// when every slot is in use. Released contexts keep their
/// globals, the way a reused `JSContext` does.
struct PoolSlot3 {
    context: Option<JSContext>,
    checked_out: bool,
}

pub struct ContextPool3 {
    slots: Vec<PoolSlot3>,
    max: usize,
    created: usize,
    acquires: usize,
    releases: usize,
}

impl ContextPool3 {
    pub fn new(max: usize) -> Self {
        Self {
            slots: Vec::new(),
            max: max.max(1),
            created: 0,
            acquires: 0,
            releases: 0,
        }
    }

    /// Take a context slot, or `None` when all `max` contexts
    /// are checked out.
    pub fn acquire(&mut self) -> Option<usize> {
        // Reuse an idle slot first.
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if !slot.checked_out {
                slot.checked_out = true;
                self.acquires += 1;
                return Some(index);
            }
        }
        if self.created < self.max {
            self.slots.push(PoolSlot3 {
                context: None,
                checked_out: true,
            });
            self.created += 1;
            self.acquires += 1;
            return Some(self.slots.len() - 1);
        }
        None
    }

    /// The context behind a checked-out slot. The slot's
    /// context is created on first use and kept across
    /// releases, so its globals survive.
    pub fn context(&mut self, slot: usize) -> Option<&mut JSContext> {
        let entry = self.slots.get_mut(slot)?;
        if !entry.checked_out {
            return None;
        }
        if entry.context.is_none() {
            entry.context = Some(JSContext::new());
        }
        entry.context.as_mut()
    }

    /// Return a slot to the pool. Releasing an unknown or
    /// already-released slot is a typed error.
    pub fn release(&mut self, slot: usize) -> Result<(), JSError> {
        match self.slots.get_mut(slot) {
            Some(entry) if entry.checked_out => {
                entry.checked_out = false;
                self.releases += 1;
                Ok(())
            }
            _ => Err(JSError {
                message: format!("context slot {slot} is not checked out"),
            }),
        }
    }

    pub fn created_count(&self) -> usize {
        self.created
    }

    pub fn acquire_count(&self) -> usize {
        self.acquires
    }

    pub fn release_count(&self) -> usize {
        self.releases
    }

    pub fn max(&self) -> usize {
        self.max
    }
}

// ------------------------------------------------------------ values round 3

/// Shape inspection over `JSValue`: the JavaScript type name,
/// object keys, and numeric aggregates, without evaluating
/// anything.
pub struct ValueInspector3;

impl ValueInspector3 {
    /// The `typeof` name of a value. Null reports "object", as
    /// JavaScript does.
    pub fn type_name(value: &JSValue) -> &'static str {
        match value {
            JSValue::Undefined => "undefined",
            JSValue::Null | JSValue::Object(_) | JSValue::ObjectHandle(_) => "object",
            JSValue::Boolean(_) => "boolean",
            JSValue::Number(_) => "number",
            JSValue::String(_) => "string",
        }
    }

    /// The own property keys of an object value, in property
    /// order. Non-objects have no keys.
    pub fn property_keys(value: &JSValue) -> Vec<String> {
        match value {
            JSValue::Object(props) => props.iter().map(|(k, _)| k.clone()).collect(),
            _ => Vec::new(),
        }
    }

    pub fn property_count(value: &JSValue) -> usize {
        match value {
            JSValue::Object(props) => props.len(),
            _ => 0,
        }
    }

    /// The property value for one key, when the value is an
    /// object holding it.
    pub fn property<'a>(value: &'a JSValue, key: &str) -> Option<&'a JSValue> {
        match value {
            JSValue::Object(props) => props
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sum of the numeric property values of an object. A bare
    /// number sums to itself; anything else contributes 0.
    pub fn numeric_sum(value: &JSValue) -> f64 {
        match value {
            JSValue::Number(n) => *n,
            JSValue::Object(props) => props
                .iter()
                .map(|(_, v)| match v {
                    JSValue::Number(n) => *n,
                    _ => 0.0,
                })
                .sum(),
            _ => 0.0,
        }
    }

    /// Whether the value is an integer-valued number.
    pub fn is_integer(value: &JSValue) -> bool {
        match value {
            JSValue::Number(n) => n.fract() == 0.0 && n.is_finite(),
            _ => false,
        }
    }
}

/// Flatten a value into dotted-path leaves: an object's
/// properties become `key` paths, nested objects recurse as
/// `key.subkey`, and every non-object value is a leaf. A bare
/// non-object flattens to one leaf with an empty path.
pub fn flatten3(value: &JSValue) -> Vec<(String, JSValue)> {
    fn walk(prefix: &str, value: &JSValue, out: &mut Vec<(String, JSValue)>) {
        match value {
            JSValue::Object(props) if !props.is_empty() => {
                for (key, child) in props {
                    let path = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    walk(&path, child, out);
                }
            }
            _ => out.push((prefix.to_string(), value.clone())),
        }
    }
    let mut out = Vec::new();
    walk("", value, &mut out);
    out
}

// ------------------------------------------------------------ promises round 3

/// A promise chain: a starting promise expression followed by
/// `.then` steps, each a JavaScript function expression. The
/// chain runs as one async function through Boa's promise
/// machinery, so a step may return a value or a promise, and a
/// rejection anywhere rejects the chain.
#[derive(Debug, Clone)]
pub struct PromiseChain3 {
    start: String,
    steps: Vec<String>,
}

impl PromiseChain3 {
    /// Start a chain from a promise expression, for example
    /// `Promise.resolve(1)`.
    pub fn new(start: &str) -> Self {
        Self {
            start: start.to_string(),
            steps: Vec::new(),
        }
    }

    /// Append a step: a function expression such as `x => x + 1`
    /// or `async x => x * 2`.
    pub fn then(mut self, step: &str) -> Self {
        self.steps.push(step.to_string());
        self
    }

    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// Run the chain to its settled value. A rejection is `Err`
    /// carrying the rejection reason.
    pub fn run(&self, ctx: &mut JSContext) -> Result<JSValue, JSError> {
        let mut source = format!("(async () => {{ let v = await ({});", self.start);
        for step in &self.steps {
            source.push_str(&format!(" v = await ({step})(v);"));
        }
        source.push_str(" return v; })()");
        ctx.evaluate_async(&source)
    }
}

/// Await a promise with a settle budget: at most `max_drains`
/// job-queue drains. A promise still pending after the budget
/// is a typed error naming the budget, so a caller awaiting a
/// never-settling promise gets a bounded wait instead of the
/// fixed 100-drain cap `await_promise` uses.
pub fn await_with_budget3(
    ctx: &mut JSContext,
    promise: &JsPromiseHandle,
    max_drains: usize,
) -> Result<JSValue, JSError> {
    for _ in 0..max_drains {
        ctx.run_jobs()?;
        match promise.state(ctx) {
            JsPromiseState::Fulfilled(value) => return Ok(value),
            JsPromiseState::Rejected(value) => {
                return Err(JSError {
                    message: format!("promise rejected: {}", rejection_text(&value)),
                });
            }
            JsPromiseState::Pending => {}
        }
    }
    Err(JSError {
        message: format!("promise did not settle within {max_drains} job drains"),
    })
}

fn rejection_text(value: &JSValue) -> String {
    match value {
        JSValue::String(s) => s.clone(),
        JSValue::Object(props) => props
            .iter()
            .find(|(k, _)| k == "message")
            .and_then(|(_, v)| match v {
                JSValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| value.to_string_value()),
        _ => value.to_string_value(),
    }
}

// ------------------------------------------------------------ modules round 3

/// One registered module: its source and the names it depends
/// on. The source assigns to an `exports` object and reads each
/// dependency through a binding named after it, for example
/// `exports.total = a.answer + 1;` for a dependency `a`.
#[derive(Debug, Clone)]
pub struct ModuleDef3 {
    pub name: String,
    pub source: String,
    pub dependencies: Vec<String>,
}

/// A module registry with dependency-ordered loading. Loading a
/// module loads its dependencies first (each once), evaluates
/// the source with its dependencies in scope, and keeps the
/// exports both JS-side (in a `__modules` table later modules
/// read) and host-side for `import`. A dependency cycle or an
/// unknown name is a typed error.
#[derive(Debug, Default)]
pub struct ModuleRegistry3 {
    modules: HashMap<String, ModuleDef3>,
    loaded: HashMap<String, JSValue>,
    load_order: Vec<String>,
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

impl ModuleRegistry3 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a module. The name and every dependency name
    /// must be valid JavaScript identifiers, since dependencies
    /// are bound by name in the module's scope.
    pub fn register(
        &mut self,
        name: &str,
        source: &str,
        dependencies: &[&str],
    ) -> Result<(), JSError> {
        if !is_identifier(name) {
            return Err(JSError {
                message: format!("module name {name} is not a valid identifier"),
            });
        }
        for dep in dependencies {
            if !is_identifier(dep) {
                return Err(JSError {
                    message: format!("dependency name {dep} is not a valid identifier"),
                });
            }
        }
        self.modules.insert(
            name.to_string(),
            ModuleDef3 {
                name: name.to_string(),
                source: source.to_string(),
                dependencies: dependencies.iter().map(|d| d.to_string()).collect(),
            },
        );
        Ok(())
    }

    /// Load a module and its dependencies, dependencies first.
    /// Returns the module's exports. Loading an already-loaded
    /// module returns the cached exports without re-evaluating.
    pub fn load(&mut self, ctx: &mut JSContext, name: &str) -> Result<JSValue, JSError> {
        let mut visiting = Vec::new();
        self.load_inner(ctx, name, &mut visiting)
    }

    fn load_inner(
        &mut self,
        ctx: &mut JSContext,
        name: &str,
        visiting: &mut Vec<String>,
    ) -> Result<JSValue, JSError> {
        if let Some(exports) = self.loaded.get(name) {
            return Ok(exports.clone());
        }
        if visiting.iter().any(|v| v == name) {
            let mut cycle = visiting.clone();
            cycle.push(name.to_string());
            return Err(JSError {
                message: format!("module dependency cycle: {}", cycle.join(" -> ")),
            });
        }
        let def = self.modules.get(name).cloned().ok_or_else(|| JSError {
            message: format!("no module named {name}"),
        })?;
        visiting.push(name.to_string());
        for dep in &def.dependencies {
            self.load_inner(ctx, dep, visiting)?;
        }
        visiting.pop();

        // Bind each dependency by name from the JS-side table,
        // evaluate the source against a fresh exports object,
        // and publish the exports for later modules.
        let mut bindings = String::new();
        for dep in &def.dependencies {
            bindings.push_str(&format!("const {dep} = __modules[\"{dep}\"]; "));
        }
        let source = format!(
            "if (typeof __modules === \"undefined\") {{ globalThis.__modules = {{}}; }} \
             (() => {{ {bindings} const exports = {{}}; {} \
             __modules[\"{name}\"] = exports; return exports; }})()",
            def.source
        );
        let exports = ctx.evaluate_script(&source)?;
        self.loaded.insert(name.to_string(), exports.clone());
        self.load_order.push(name.to_string());
        Ok(exports)
    }

    /// The exports of a loaded module, or `None` when it has not
    /// been loaded.
    pub fn import(&self, name: &str) -> Option<&JSValue> {
        self.loaded.get(name)
    }

    pub fn is_loaded(&self, name: &str) -> bool {
        self.loaded.contains_key(name)
    }

    /// Module names in the order they finished loading:
    /// dependencies always precede their dependents.
    pub fn load_order(&self) -> &[String] {
        &self.load_order
    }

    pub fn registered_count(&self) -> usize {
        self.modules.len()
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_cache_evaluates_by_name() {
        let mut ctx = JSContext::new();
        let mut cache = ScriptCache3::new();
        cache.register("answer", "40 + 2");
        cache.register("greet", "'hello'");
        assert_eq!(cache.script_count(), 2);
        assert_eq!(
            cache.evaluate(&mut ctx, "answer").unwrap(),
            JSValue::Number(42.0)
        );
        assert_eq!(
            cache.evaluate(&mut ctx, "answer").unwrap(),
            JSValue::Number(42.0)
        );
        assert_eq!(cache.evaluation_count("answer"), 2);
        assert_eq!(cache.total_evaluations(), 2);
        assert!(cache.evaluate(&mut ctx, "missing").is_err());
        assert_eq!(cache.misses(), 1);
        // Re-registering replaces the source.
        cache.register("answer", "1 + 1");
        assert_eq!(
            cache.evaluate(&mut ctx, "answer").unwrap(),
            JSValue::Number(2.0)
        );
        assert_eq!(cache.names(), vec!["answer".to_string(), "greet".to_string()]);
    }

    #[test]
    fn context_pool_reuses_released_contexts() {
        let mut pool = ContextPool3::new(2);
        let first = pool.acquire().unwrap();
        let second = pool.acquire().unwrap();
        assert_ne!(first, second);
        assert_eq!(pool.created_count(), 2);
        // Both slots are checked out: no third context.
        assert_eq!(pool.acquire(), None);

        pool.context(first)
            .unwrap()
            .set_global("marker", &JSValue::Number(7.0))
            .unwrap();
        pool.release(first).unwrap();
        assert!(pool.release(first).is_err());

        // The released slot is reused and keeps its globals.
        let reused = pool.acquire().unwrap();
        assert_eq!(reused, first);
        assert_eq!(pool.created_count(), 2);
        let value = pool
            .context(reused)
            .unwrap()
            .evaluate_script("marker")
            .unwrap();
        assert_eq!(value, JSValue::Number(7.0));
        assert_eq!(pool.acquire_count(), 3);
        assert_eq!(pool.release_count(), 1);
    }

    #[test]
    fn value_inspector_reports_shape() {
        assert_eq!(ValueInspector3::type_name(&JSValue::Undefined), "undefined");
        assert_eq!(ValueInspector3::type_name(&JSValue::Null), "object");
        assert_eq!(ValueInspector3::type_name(&JSValue::Number(1.0)), "number");
        assert_eq!(
            ValueInspector3::type_name(&JSValue::String("x".into())),
            "string"
        );
        let object = JSValue::Object(vec![
            ("a".to_string(), JSValue::Number(2.0)),
            ("b".to_string(), JSValue::String("text".into())),
            ("c".to_string(), JSValue::Number(40.0)),
        ]);
        assert_eq!(
            ValueInspector3::property_keys(&object),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(ValueInspector3::property_count(&object), 3);
        assert_eq!(
            ValueInspector3::property(&object, "a"),
            Some(&JSValue::Number(2.0))
        );
        assert_eq!(ValueInspector3::property(&object, "z"), None);
        assert_eq!(ValueInspector3::numeric_sum(&object), 42.0);
        assert_eq!(ValueInspector3::numeric_sum(&JSValue::Number(5.0)), 5.0);
        assert!(ValueInspector3::is_integer(&JSValue::Number(42.0)));
        assert!(!ValueInspector3::is_integer(&JSValue::Number(4.5)));
    }

    #[test]
    fn flatten3_produces_dotted_paths() {
        let value = JSValue::Object(vec![
            (
                "user".to_string(),
                JSValue::Object(vec![
                    ("name".to_string(), JSValue::String("spy".into())),
                    ("age".to_string(), JSValue::Number(30.0)),
                ]),
            ),
            ("active".to_string(), JSValue::Boolean(true)),
        ]);
        let flat = flatten3(&value);
        assert_eq!(flat.len(), 3);
        assert_eq!(
            flat[0],
            ("user.name".to_string(), JSValue::String("spy".into()))
        );
        assert_eq!(flat[1], ("user.age".to_string(), JSValue::Number(30.0)));
        assert_eq!(flat[2], ("active".to_string(), JSValue::Boolean(true)));
        // A bare value flattens to one leaf with an empty path.
        let flat = flatten3(&JSValue::Number(42.0));
        assert_eq!(flat, vec![(String::new(), JSValue::Number(42.0))]);
        // An empty object is a leaf, not zero leaves.
        let flat = flatten3(&JSValue::Object(Vec::new()));
        assert_eq!(flat.len(), 1);
    }

    #[test]
    fn promise_chain_applies_steps_in_order() {
        let mut ctx = JSContext::new();
        let chain = PromiseChain3::new("Promise.resolve(1)")
            .then("x => x + 1")
            .then("x => x * 10")
            .then("async x => x + 2");
        assert_eq!(chain.step_count(), 3);
        assert_eq!(chain.run(&mut ctx).unwrap(), JSValue::Number(22.0));

        // A chain with no steps returns the start value.
        let chain = PromiseChain3::new("Promise.resolve('done')");
        assert_eq!(
            chain.run(&mut ctx).unwrap(),
            JSValue::String("done".into())
        );

        // A rejecting step rejects the chain.
        let chain = PromiseChain3::new("Promise.resolve(1)")
            .then("x => { throw new Error('boom'); }");
        let err = chain.run(&mut ctx).unwrap_err();
        assert!(err.message.contains("boom"), "got: {}", err.message);
    }

    #[test]
    fn await_with_budget_bounds_the_wait() {
        let mut ctx = JSContext::new();
        let settled = ctx.evaluate_promise("Promise.resolve(42)").unwrap();
        assert_eq!(
            await_with_budget3(&mut ctx, &settled, 5).unwrap(),
            JSValue::Number(42.0)
        );

        let never = ctx.evaluate_promise("new Promise(() => {})").unwrap();
        let err = await_with_budget3(&mut ctx, &never, 3).unwrap_err();
        assert!(
            err.message.contains("did not settle within 3"),
            "got: {}",
            err.message
        );

        let rejected = ctx
            .evaluate_promise("Promise.reject(new Error('nope'))")
            .unwrap();
        let err = await_with_budget3(&mut ctx, &rejected, 5).unwrap_err();
        assert!(err.message.contains("nope"), "got: {}", err.message);
    }

    #[test]
    fn module_registry_loads_in_dependency_order() {
        let mut ctx = JSContext::new();
        let mut registry = ModuleRegistry3::new();
        registry
            .register("c", "exports.total = b.value + 2;", &["b"])
            .unwrap();
        registry
            .register("b", "exports.value = a.answer - 2;", &["a"])
            .unwrap();
        registry.register("a", "exports.answer = 42;", &[]).unwrap();
        assert_eq!(registry.registered_count(), 3);

        let exports = registry.load(&mut ctx, "c").unwrap();
        assert_eq!(
            registry.load_order(),
            &["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(
            ValueInspector3::property(&exports, "total"),
            Some(&JSValue::Number(42.0))
        );
        assert!(registry.is_loaded("a"));
        assert_eq!(registry.loaded_count(), 3);
        assert_eq!(
            ValueInspector3::property(registry.import("b").unwrap(), "value"),
            Some(&JSValue::Number(40.0))
        );

        // Loading again returns the cache without re-evaluating.
        registry.load(&mut ctx, "c").unwrap();
        assert_eq!(registry.load_order().len(), 3);
    }

    #[test]
    fn module_registry_rejects_cycles_and_unknown_names() {
        let mut ctx = JSContext::new();
        let mut registry = ModuleRegistry3::new();
        registry.register("x", "exports.v = y.v;", &["y"]).unwrap();
        registry.register("y", "exports.v = x.v;", &["x"]).unwrap();
        let err = registry.load(&mut ctx, "x").unwrap_err();
        assert!(err.message.contains("cycle"), "got: {}", err.message);
        assert!(!registry.is_loaded("x"));

        registry
            .register("needs", "exports.v = ghost.v;", &["ghost"])
            .unwrap();
        let err = registry.load(&mut ctx, "needs").unwrap_err();
        assert!(err.message.contains("ghost"), "got: {}", err.message);

        assert!(registry.load(&mut ctx, "absent").is_err());
        assert!(registry.register("not a name", "", &[]).is_err());
        assert!(registry.register("ok", "", &["bad-name"]).is_err());
    }
}
