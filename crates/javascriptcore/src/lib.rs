//! JavaScriptCore-compatible JavaScript engine, backed by Boa.
//!
//! `JSContext` evaluates scripts and converts results to `JSValue`.
//! Exceptions surface as `JSError` carrying the message Boa reports.
//! There is no JIT: Boa interprets the script, which is fast enough
//! for the bridge calls guest code makes through `evaluateJavaScript`.
//! `JSContextGroup` groups contexts; here each context is
//! independent, and the group is only a factory.

use boa_engine::builtins::array_buffer::AlignedVec;
use boa_engine::builtins::promise::PromiseState as BoaPromiseState;
use boa_engine::gc::{Gc, GcRefCell};
use boa_engine::object::builtins::{JsArrayBuffer, JsPromise, JsUint8Array};
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{
    Context, JsError, JsNativeError, JsString, JsValue as BoaValue, NativeFunction, Source,
};
use std::fmt;
use std::rc::Rc;

pub mod round2;
pub mod round3;

#[derive(Debug, Clone, PartialEq)]
pub enum JSValue {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(String),
    /// Own enumerable properties, one level deep. A nested object
    /// shows up as the string "[object Object]".
    Object(Vec<(String, JSValue)>),
    /// A wrapped ObjC object handle: the guest object id. In
    /// JavaScript it shows up as `{ __objcHandle: <id> }`, so
    /// script code can pass it around and the host recovers it
    /// with `JSContext::unwrap_objc_handle`.
    ObjectHandle(u64),
}

impl JSValue {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, Self::Undefined)
    }

    /// JavaScript `Number(value)` coercion, partial: strings parse
    /// as floats after trimming, empty string is 0, objects are NaN.
    pub fn to_number(&self) -> f64 {
        match self {
            Self::Number(n) => *n,
            Self::Boolean(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            Self::Null => 0.0,
            Self::Undefined | Self::Object(_) | Self::ObjectHandle(_) => f64::NAN,
        }
    }

    /// JavaScript `String(value)` coercion, partial.
    pub fn to_string_value(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Boolean(b) => b.to_string(),
            Self::Number(n) => {
                if n.is_nan() {
                    "NaN".to_string()
                } else if *n == f64::INFINITY {
                    "Infinity".to_string()
                } else if *n == f64::NEG_INFINITY {
                    "-Infinity".to_string()
                } else {
                    n.to_string()
                }
            }
            Self::String(s) => s.clone(),
            Self::Object(_) => "[object Object]".to_string(),
            Self::ObjectHandle(id) => format!("ObjC({id})"),
        }
    }

    /// JavaScript truthiness: false, 0, NaN, "", null, and
    /// undefined are falsy; everything else, including objects
    /// and the string "false", is truthy.
    pub fn to_bool(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Boolean(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::String(s) => !s.is_empty(),
            Self::Object(_) | Self::ObjectHandle(_) => true,
        }
    }
}

impl fmt::Display for JSValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_string_value())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JSError {
    pub message: String,
}

impl fmt::Display for JSError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JavaScript error: {}", self.message)
    }
}

impl std::error::Error for JSError {}

fn js_error(err: JsError) -> JSError {
    JSError {
        message: err.to_string(),
    }
}

fn from_boa(value: BoaValue, ctx: &mut Context, depth: usize) -> JSValue {
    if value.is_undefined() {
        return JSValue::Undefined;
    }
    if value.is_null() {
        return JSValue::Null;
    }
    if let Some(b) = value.as_boolean() {
        return JSValue::Boolean(b);
    }
    if let Some(n) = value.as_number() {
        return JSValue::Number(n);
    }
    if let Some(s) = value.as_string() {
        return JSValue::String(s.to_std_string_lossy());
    }
    if let Some(obj) = value.as_object() {
        // An object carrying `__objcHandle` is a wrapped ObjC
        // object: recover the handle instead of snapshotting it
        // as a plain object.
        if let Ok(handle) = obj.get(PropertyKey::from(JsString::from("__objcHandle")), ctx) {
            if let Some(n) = handle.as_number() {
                return JSValue::ObjectHandle(n as u64);
            }
        }
        if depth == 0 {
            return JSValue::String("[object Object]".to_string());
        }
        let mut props = Vec::new();
        if let Ok(keys) = obj.own_property_keys(ctx) {
            for key in keys {
                // Array indices arrive as `Index`, not `String`:
                // keep them under their decimal name so arrays
                // convert with their elements, not just `length`.
                let (name_str, lookup) = match &key {
                    PropertyKey::String(name) => {
                        (name.to_std_string_lossy(), key.clone())
                    }
                    PropertyKey::Index(index) => {
                        (index.get().to_string(), key.clone())
                    }
                    PropertyKey::Symbol(_) => continue,
                };
                if let Ok(v) = obj.get(lookup, ctx) {
                    props.push((name_str, from_boa(v, ctx, depth - 1)));
                }
            }
        }
        return JSValue::Object(props);
    }
    JSValue::Undefined
}

fn to_boa(value: &JSValue) -> Result<BoaValue, JSError> {
    match value {
        JSValue::Undefined => Ok(BoaValue::undefined()),
        JSValue::Null => Ok(BoaValue::null()),
        JSValue::Boolean(b) => Ok(BoaValue::from(*b)),
        JSValue::Number(n) => Ok(BoaValue::from(*n)),
        JSValue::String(s) => Ok(BoaValue::from(JsString::from(s.as_str()))),
        JSValue::Object(_) => Err(JSError {
            message: "objects cannot be set as globals in this milestone".to_string(),
        }),
        // An ObjC handle needs a context to build its JS object
        // (`{ __objcHandle: <id> }`); `set_global` and
        // `register_global` special-case it before calling this.
        JSValue::ObjectHandle(_) => Err(JSError {
            message: "ObjC handles need a context; use set_global".to_string(),
        }),
    }
}

/// A queue native JS functions push (handler, body) string pairs
/// into. The pairs live in a Boa GC cell so a registered native
/// function can own the queue without Rust-side globals: the
/// context that registered the function and the caller that drains
/// the queue share the same cell.
#[derive(Clone)]
pub struct JsMessageQueue(Gc<GcRefCell<Vec<(String, String)>>>);

impl JsMessageQueue {
    pub fn new() -> Self {
        Self(Gc::new(GcRefCell::new(Vec::new())))
    }

    /// Take every queued pair, in the order they were posted.
    pub fn drain(&self) -> Vec<(String, String)> {
        self.0.borrow_mut().drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for JsMessageQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for JsMessageQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsMessageQueue")
            .field("len", &self.len())
            .finish()
    }
}

/// One host object exposed to JavaScript: the `JSExport`
/// protocol. `name` is the global the object is registered
/// under; each method is a Rust closure called with the
/// converted arguments when script code calls it by name.
pub struct JsExport {
    pub name: String,
    pub methods: Vec<(String, Rc<dyn Fn(&[JSValue]) -> Result<JSValue, JSError>>)>,
}

impl JsExport {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            methods: Vec::new(),
        }
    }

    pub fn method<F>(mut self, name: &str, f: F) -> Self
    where
        F: Fn(&[JSValue]) -> Result<JSValue, JSError> + 'static,
    {
        self.methods.push((name.to_string(), Rc::new(f)));
        self
    }
}

/// The state of a JavaScript promise, converted to `JSValue`s.
#[derive(Debug, Clone, PartialEq)]
pub enum JsPromiseState {
    Pending,
    Fulfilled(JSValue),
    Rejected(JSValue),
}

/// A rejection reason as a readable message. An `Error`
/// object's `message` property carries the text; a plain
/// string is itself; anything else falls back to its string
/// form instead of `[object Object]`.
fn rejection_message(value: &JSValue) -> String {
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

/// A handle to a JavaScript promise created by
/// `evaluate_promise`. The promise object is held alive by the
/// handle; awaiting it needs the context that created it.
pub struct JsPromiseHandle {
    inner: JsPromise,
}

impl JsPromiseHandle {
    /// Read the promise's current state. `Pending` until the job
    /// queue has run far enough to settle it.
    pub fn state(&self, ctx: &mut JSContext) -> JsPromiseState {
        match self.inner.state() {
            BoaPromiseState::Pending => JsPromiseState::Pending,
            BoaPromiseState::Fulfilled(v) => {
                JsPromiseState::Fulfilled(from_boa(v, &mut ctx.inner, 1))
            }
            BoaPromiseState::Rejected(v) => {
                JsPromiseState::Rejected(from_boa(v, &mut ctx.inner, 1))
            }
        }
    }
}

impl fmt::Debug for JsPromiseHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsPromiseHandle").finish_non_exhaustive()
    }
}

/// A JavaScript execution context: one Boa `Context` with a
/// fresh global object.
pub struct JSContext {
    inner: Context,
}

impl JSContext {
    pub fn new() -> Self {
        Self {
            inner: Context::default(),
        }
    }

    /// Evaluate a script and return the converted result.
    /// A thrown value or a syntax error is `JSError`.
    pub fn evaluate_script(&mut self, source: &str) -> Result<JSValue, JSError> {
        let result = self
            .inner
            .eval(Source::from_bytes(source))
            .map_err(js_error)?;
        Ok(from_boa(result, &mut self.inner, 1))
    }

    /// Set a global variable the next script can read. An
    /// `ObjectHandle` becomes `{ __objcHandle: <id> }`, so script
    /// code can pass it to exported methods and the host recovers
    /// it with `unwrap_objc_handle`.
    pub fn set_global(&mut self, name: &str, value: &JSValue) -> Result<(), JSError> {
        let boa_value = if let JSValue::ObjectHandle(id) = value {
            self.objc_handle_object(*id)?
        } else {
            to_boa(value)?
        };
        let global = self.inner.global_object();
        global
            .set(
                PropertyKey::from(JsString::from(name)),
                boa_value,
                false,
                &mut self.inner,
            )
            .map_err(js_error)?;
        Ok(())
    }

    /// Register a global native function `name(handler, body)` that
    /// appends the pair to `queue` and returns undefined. The
    /// function is a plain JS callable, so page code reaches it
    /// through a wrapper such as
    /// `window.webkit.messageHandlers.x.postMessage`. Arguments are
    /// stringified the way JavaScript would (`String(value)`).
    pub fn register_message_sink(
        &mut self,
        name: &str,
        queue: &JsMessageQueue,
    ) -> Result<(), JSError> {
        let native = NativeFunction::from_copy_closure_with_captures(
            move |_this, args, queue: &Gc<GcRefCell<Vec<(String, String)>>>, context| {
                let handler = args
                    .first()
                    .map(|a| from_boa(a.clone(), context, 1).to_string_value())
                    .unwrap_or_default();
                let body = args
                    .get(1)
                    .map(|a| from_boa(a.clone(), context, 1).to_string_value())
                    .unwrap_or_default();
                queue.borrow_mut().push((handler, body));
                Ok(BoaValue::undefined())
            },
            queue.0.clone(),
        );
        self.inner
            .register_global_builtin_callable(JsString::from(name), 2, native)
            .map_err(js_error)
    }

    /// Register a global with explicit attributes. Same as
    /// `set_global` with writable, enumerable, configurable.
    pub fn register_global(
        &mut self,
        name: &str,
        value: &JSValue,
    ) -> Result<(), JSError> {
        let boa_value = if let JSValue::ObjectHandle(id) = value {
            self.objc_handle_object(*id)?
        } else {
            to_boa(value)?
        };
        self.inner
            .register_global_property(
                JsString::from(name),
                boa_value,
                Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
            )
            .map_err(js_error)?;
        Ok(())
    }

    /// Build the JavaScript object for an ObjC handle:
    /// `{ __objcHandle: <id> }`.
    fn objc_handle_object(&mut self, id: u64) -> Result<BoaValue, JSError> {
        self.inner
            .eval(Source::from_bytes(
                format!("({{ __objcHandle: {id} }})").as_bytes(),
            ))
            .map_err(js_error)
    }

    /// Recover an ObjC handle from a value: either an
    /// `ObjectHandle` itself, or an object carrying a numeric
    /// `__objcHandle` property (for example one that came back
    /// from script code that wrapped the handle).
    pub fn unwrap_objc_handle(value: &JSValue) -> Option<u64> {
        match value {
            JSValue::ObjectHandle(id) => Some(*id),
            JSValue::Object(props) => props.iter().find_map(|(k, v)| {
                if k == "__objcHandle" {
                    match v {
                        JSValue::Number(n) => Some(*n as u64),
                        _ => None,
                    }
                } else {
                    None
                }
            }),
            _ => None,
        }
    }

    /// Expose a host object to JavaScript under `export.name`:
    /// each method becomes a callable property that runs its Rust
    /// closure with the converted arguments. This is the
    /// `JSExport` protocol: an ObjC class exposes its methods to
    /// JS by name, and `this` inside a method is the exported
    /// object. A closure returning `Err` throws that message in
    /// JavaScript.
    pub fn export(&mut self, export: JsExport) -> Result<(), JSError> {
        let object = self
            .inner
            .eval(Source::from_bytes("({})"))
            .map_err(js_error)?
            .as_object()
            .ok_or_else(|| JSError {
                message: "could not create the export object".to_string(),
            })?;
        for (name, method) in export.methods {
            let native = unsafe {
                NativeFunction::from_closure(move |_this, args, context| {
                    let converted: Vec<JSValue> = args
                        .iter()
                        .map(|a| from_boa(a.clone(), context, 1))
                        .collect();
                    match method(&converted) {
                        Ok(result) => to_boa(&result).map_err(|e| {
                            JsNativeError::error().with_message(e.message).into()
                        }),
                        Err(e) => Err(JsNativeError::error().with_message(e.message).into()),
                    }
                })
            };
            let function = native.to_js_function(self.inner.realm());
            object
                .set(
                    PropertyKey::from(JsString::from(name.as_str())),
                    BoaValue::from(function),
                    false,
                    &mut self.inner,
                )
                .map_err(js_error)?;
        }
        self.inner
            .global_object()
            .set(
                PropertyKey::from(JsString::from(export.name.as_str())),
                BoaValue::from(object),
                false,
                &mut self.inner,
            )
            .map_err(js_error)?;
        Ok(())
    }

    /// Drain Boa's job queue: promise reactions and async
    /// continuations run now, in order.
    pub fn run_jobs(&mut self) -> Result<(), JSError> {
        self.inner.run_jobs().map_err(js_error)
    }

    /// Evaluate a script that must produce a promise, and return
    /// a handle to it. A non-promise result is a typed error.
    pub fn evaluate_promise(&mut self, source: &str) -> Result<JsPromiseHandle, JSError> {
        let value = self
            .inner
            .eval(Source::from_bytes(source))
            .map_err(js_error)?;
        match value.as_promise() {
            Some(promise) => Ok(JsPromiseHandle { inner: promise }),
            None => Err(JSError {
                message: "script did not return a promise".to_string(),
            }),
        }
    }

    /// Run jobs until `promise` settles, then return its value.
    /// A rejection is `Err` carrying the rejection reason. A
    /// promise that never settles is a typed error after 100 job
    /// drains, so a caller cannot hang forever.
    pub fn await_promise(&mut self, promise: &JsPromiseHandle) -> Result<JSValue, JSError> {
        for _ in 0..100 {
            self.run_jobs()?;
            match promise.state(self) {
                JsPromiseState::Fulfilled(value) => return Ok(value),
                JsPromiseState::Rejected(value) => {
                    return Err(JSError {
                        message: format!("promise rejected: {}", rejection_message(&value)),
                    });
                }
                JsPromiseState::Pending => {}
            }
        }
        Err(JSError {
            message: "promise did not settle".to_string(),
        })
    }

    /// Evaluate a script that returns a promise (for example an
    /// async function call) and await its result from the host.
    pub fn evaluate_async(&mut self, source: &str) -> Result<JSValue, JSError> {
        let promise = self.evaluate_promise(source)?;
        self.await_promise(&promise)
    }

    /// Create a `Uint8Array` global named `name` holding a copy
    /// of `bytes`. The copy is a snapshot of the guest bytes the
    /// caller read: script code reads and writes the array, and
    /// the host reads the elements back with the methods below.
    /// Use `uint8_array_bytes` to copy the array back out, for
    /// example into guest memory.
    pub fn create_uint8_array(&mut self, name: &str, bytes: &[u8]) -> Result<(), JSError> {
        let block = AlignedVec::from_iter(64, bytes.iter().copied());
        let buffer = JsArrayBuffer::from_byte_block(block, &mut self.inner).map_err(js_error)?;
        let array = JsUint8Array::from_array_buffer(buffer, &mut self.inner).map_err(js_error)?;
        self.inner
            .global_object()
            .set(
                PropertyKey::from(JsString::from(name)),
                BoaValue::from(array),
                false,
                &mut self.inner,
            )
            .map_err(js_error)?;
        Ok(())
    }

    fn uint8_array(&mut self, name: &str) -> Result<JsUint8Array, JSError> {
        let global = self.inner.global_object();
        let value = global
            .get(PropertyKey::from(JsString::from(name)), &mut self.inner)
            .map_err(js_error)?;
        let object = value.as_object().ok_or_else(|| JSError {
            message: format!("{name} is not an object"),
        })?;
        JsUint8Array::from_object(object).map_err(js_error)
    }

    /// Read one element of a `Uint8Array` global.
    pub fn uint8_array_get(&mut self, name: &str, index: usize) -> Result<u8, JSError> {
        let array = self.uint8_array(name)?;
        let value = array.at(index as i64, &mut self.inner).map_err(js_error)?;
        Ok(value.as_number().unwrap_or(0.0) as u8)
    }

    /// Write one element of a `Uint8Array` global.
    pub fn uint8_array_set(&mut self, name: &str, index: usize, value: u8) -> Result<(), JSError> {
        let array = self.uint8_array(name)?;
        array
            .set(
                PropertyKey::from(index as u32),
                BoaValue::from(f64::from(value)),
                false,
                &mut self.inner,
            )
            .map_err(js_error)?;
        Ok(())
    }

    /// Copy a `Uint8Array` global back out as bytes.
    pub fn uint8_array_bytes(&mut self, name: &str) -> Result<Vec<u8>, JSError> {
        let array = self.uint8_array(name)?;
        Ok(array.iter(&mut self.inner).collect())
    }

    /// The length of a `Uint8Array` global.
    pub fn uint8_array_len(&mut self, name: &str) -> Result<usize, JSError> {
        let array = self.uint8_array(name)?;
        array.length(&mut self.inner).map_err(js_error)
    }
}

impl Default for JSContext {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for JSContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JSContext").finish_non_exhaustive()
    }
}

/// A group of contexts. In JavaScriptCore, contexts in a group
/// can share objects; here each context is independent and the
/// group is only a factory, which the docs say.
pub struct JSContextGroup;

impl JSContextGroup {
    pub fn new() -> Self {
        Self
    }

    pub fn new_context(&self) -> JSContext {
        JSContext::new()
    }
}

impl Default for JSContextGroup {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_returns_number() {
        let mut ctx = JSContext::new();
        assert_eq!(
            ctx.evaluate_script("21 + 21").unwrap(),
            JSValue::Number(42.0)
        );
    }

    #[test]
    fn string_concat_and_number_coercion() {
        let mut ctx = JSContext::new();
        assert_eq!(
            ctx.evaluate_script("'hello' + ' ' + 'world'").unwrap(),
            JSValue::String("hello world".to_string())
        );
        assert_eq!(
            ctx.evaluate_script("'21' * 2").unwrap(),
            JSValue::Number(42.0)
        );
    }

    #[test]
    fn function_call_and_variables() {
        let mut ctx = JSContext::new();
        let result = ctx
            .evaluate_script("function double(x) { return x * 2; } double(21);")
            .unwrap();
        assert_eq!(result, JSValue::Number(42.0));
        ctx.evaluate_script("var answer = 42;").unwrap();
        assert_eq!(
            ctx.evaluate_script("answer").unwrap(),
            JSValue::Number(42.0)
        );
    }

    #[test]
    fn boolean_null_undefined() {
        let mut ctx = JSContext::new();
        assert_eq!(
            ctx.evaluate_script("1 < 2").unwrap(),
            JSValue::Boolean(true)
        );
        assert_eq!(ctx.evaluate_script("null").unwrap(), JSValue::Null);
        assert_eq!(
            ctx.evaluate_script("undefined").unwrap(),
            JSValue::Undefined
        );
        assert_eq!(
            ctx.evaluate_script("typeof 42").unwrap(),
            JSValue::String("number".to_string())
        );
    }

    #[test]
    fn object_snapshot_lists_own_properties() {
        let mut ctx = JSContext::new();
        let value = ctx.evaluate_script("({ answer: 42, label: 'x' })").unwrap();
        let props = match value {
            JSValue::Object(p) => p,
            other => panic!("expected object, got {other:?}"),
        };
        assert_eq!(props.len(), 2);
        assert!(props.contains(&("answer".to_string(), JSValue::Number(42.0))));
        assert!(props.contains(&(
            "label".to_string(),
            JSValue::String("x".to_string())
        )));
    }

    #[test]
    fn arrays_and_methods() {
        let mut ctx = JSContext::new();
        assert_eq!(
            ctx.evaluate_script("[1, 2, 3].length").unwrap(),
            JSValue::Number(3.0)
        );
        assert_eq!(
            ctx.evaluate_script("[7, 7, 7].reduce((a, b) => a + b, 0)").unwrap(),
            JSValue::Number(21.0)
        );
    }

    #[test]
    fn exception_is_captured_with_message() {
        let mut ctx = JSContext::new();
        let err = ctx
            .evaluate_script("throw new Error('boom')")
            .unwrap_err();
        assert!(err.message.contains("boom"), "message: {}", err.message);
        // A syntax error is also an error, never a panic.
        let err = ctx.evaluate_script("function (").unwrap_err();
        assert!(!err.message.is_empty());
        // The context still works after an exception.
        assert_eq!(
            ctx.evaluate_script("21 + 21").unwrap(),
            JSValue::Number(42.0)
        );
    }

    #[test]
    fn globals_round_trip_and_coercions() {
        let mut ctx = JSContext::new();
        ctx.set_global("base", &JSValue::Number(21.0)).unwrap();
        assert_eq!(
            ctx.evaluate_script("base * 2").unwrap(),
            JSValue::Number(42.0)
        );
        assert_eq!(JSValue::Number(42.0).to_string_value(), "42");
        assert_eq!(JSValue::String("21".to_string()).to_number(), 21.0);
        assert!(JSValue::String("false".to_string()).to_bool());
        assert!(!JSValue::Number(0.0).to_bool());
        assert!(JSValue::Null.to_number() == 0.0);
        assert!(JSValue::Undefined.to_number().is_nan());
    }

    #[test]
    fn context_group_makes_independent_contexts() {
        let group = JSContextGroup::new();
        let mut a = group.new_context();
        let mut b = group.new_context();
        a.evaluate_script("var answer = 42;").unwrap();
        assert_eq!(a.evaluate_script("answer").unwrap(), JSValue::Number(42.0));
        // `b` has no `answer` global: reading it throws a
        // ReferenceError, it does not return undefined.
        let err = b.evaluate_script("answer").unwrap_err();
        assert!(err.message.contains("answer"), "message: {}", err.message);
    }

    #[test]
    fn objc_handle_wraps_and_unwraps_through_js() {
        let mut ctx = JSContext::new();
        ctx.set_global("view", &JSValue::ObjectHandle(42)).unwrap();
        // Script code sees the handle as an object property.
        assert_eq!(
            ctx.evaluate_script("view.__objcHandle").unwrap(),
            JSValue::Number(42.0)
        );
        // Evaluating the object itself recovers the handle.
        let value = ctx.evaluate_script("view").unwrap();
        assert_eq!(value, JSValue::ObjectHandle(42));
        assert_eq!(JSContext::unwrap_objc_handle(&value), Some(42));
        // A plain object with the same property unwraps too, and
        // anything else does not.
        let plain = JSValue::Object(vec![(
            "__objcHandle".to_string(),
            JSValue::Number(7.0),
        )]);
        assert_eq!(JSContext::unwrap_objc_handle(&plain), Some(7));
        assert_eq!(JSContext::unwrap_objc_handle(&JSValue::Number(3.0)), None);
        // Handles are truthy and stringify as ObjC(n).
        assert!(JSValue::ObjectHandle(42).to_bool());
        assert_eq!(JSValue::ObjectHandle(42).to_string_value(), "ObjC(42)");
        assert!(JSValue::ObjectHandle(42).to_number().is_nan());
    }

    #[test]
    fn jsexport_exposes_host_methods_to_js() {
        let mut ctx = JSContext::new();
        let calc = JsExport::new("calc").method("add", |args| {
            let a = args.first().map(|v| v.to_number()).unwrap_or(0.0);
            let b = args.get(1).map(|v| v.to_number()).unwrap_or(0.0);
            Ok(JSValue::Number(a + b))
        });
        ctx.export(calc).unwrap();
        assert_eq!(
            ctx.evaluate_script("calc.add(21, 21)").unwrap(),
            JSValue::Number(42.0)
        );
        // A method that returns Err throws its message in JS.
        let failing = JsExport::new("failing").method("boom", |_args| {
            Err(JSError {
                message: "boom".to_string(),
            })
        });
        ctx.export(failing).unwrap();
        let err = ctx.evaluate_script("failing.boom()").unwrap_err();
        assert!(err.message.contains("boom"), "message: {}", err.message);
        // Calling a method that was never exported is a JS error.
        let err = ctx.evaluate_script("calc.nope()").unwrap_err();
        assert!(!err.message.is_empty());

        // An exported object with shared Rust state: a label whose
        // text JS can set and read back.
        let text = Rc::new(std::cell::RefCell::new(String::new()));
        let text_set = text.clone();
        let text_get = text.clone();
        let label = JsExport::new("label")
            .method("setText", move |args| {
                let s = args
                    .first()
                    .map(|v| v.to_string_value())
                    .unwrap_or_default();
                *text_set.borrow_mut() = s;
                Ok(JSValue::Undefined)
            })
            .method("text", move |_args| {
                Ok(JSValue::String(text_get.borrow().clone()))
            });
        ctx.export(label).unwrap();
        ctx.evaluate_script("label.setText('hi')").unwrap();
        assert_eq!(
            ctx.evaluate_script("label.text()").unwrap(),
            JSValue::String("hi".to_string())
        );
        assert_eq!(*text.borrow(), "hi");
    }

    #[test]
    fn uint8_array_reads_and_writes_from_both_sides() {
        let mut ctx = JSContext::new();
        ctx.create_uint8_array("arr", &[21, 21]).unwrap();
        assert_eq!(ctx.uint8_array_len("arr").unwrap(), 2);
        assert_eq!(ctx.uint8_array_get("arr", 0).unwrap(), 21);
        // JavaScript reads the array.
        assert_eq!(
            ctx.evaluate_script("arr[0] + arr[1]").unwrap(),
            JSValue::Number(42.0)
        );
        // JavaScript writes an element; the host sees it.
        ctx.evaluate_script("arr[1] = 42").unwrap();
        assert_eq!(ctx.uint8_array_get("arr", 1).unwrap(), 42);
        // The host writes an element; JavaScript sees it.
        ctx.uint8_array_set("arr", 0, 0).unwrap();
        assert_eq!(
            ctx.evaluate_script("arr[0] + arr[1]").unwrap(),
            JSValue::Number(42.0)
        );
        assert_eq!(ctx.uint8_array_bytes("arr").unwrap(), vec![0, 42]);
        // A missing array is a typed error, not a panic.
        assert!(ctx.uint8_array_get("nope", 0).is_err());
    }

    #[test]
    fn promises_resolve_reject_and_chain() {
        let mut ctx = JSContext::new();
        assert_eq!(
            ctx.evaluate_async("Promise.resolve(21).then(v => v * 2)")
                .unwrap(),
            JSValue::Number(42.0)
        );
        // A rejection caught by `catch` still resolves.
        assert_eq!(
            ctx.evaluate_async("Promise.reject(new Error('no')).catch(() => 42)")
                .unwrap(),
            JSValue::Number(42.0)
        );
        // An uncaught rejection is an error carrying the reason.
        let err = ctx
            .evaluate_async("Promise.reject(new Error('boom'))")
            .unwrap_err();
        assert!(err.message.contains("boom"), "message: {}", err.message);
        // An async function evaluates and awaits from the host.
        assert_eq!(
            ctx.evaluate_async(
                "(async () => { const x = await Promise.resolve(21); return x * 2; })()"
            )
            .unwrap(),
            JSValue::Number(42.0)
        );
        // A promise that never settles is a typed error, not a hang.
        let err = ctx.evaluate_async("new Promise(() => {})").unwrap_err();
        assert_eq!(err.message, "promise did not settle");
        // Evaluating something that is not a promise is an error.
        assert!(ctx.evaluate_promise("21 + 21").is_err());
        // A handle reports its state: pending, then fulfilled
        // after the jobs run. A deferred promise is pending at
        // creation; `Promise.resolve(21)` would already be
        // fulfilled, so the test uses a deferred one.
        let handle = ctx
            .evaluate_promise("new Promise((r) => { globalThis.__r = r; })")
            .unwrap();
        assert_eq!(handle.state(&mut ctx), JsPromiseState::Pending);
        ctx.evaluate_script("globalThis.__r(21)").unwrap();
        assert_eq!(ctx.await_promise(&handle).unwrap(), JSValue::Number(21.0));
        assert_eq!(
            handle.state(&mut ctx),
            JsPromiseState::Fulfilled(JSValue::Number(21.0))
        );
    }
}

/// Milestone 10 integration proof. AArch64 only: the trampoline
/// is compiled out on x86_64, and this test is excluded there.
/// JavaScript evaluates to 21, CoreData stores 21 in a SQLite
/// database and reads it back, and guest code returns 42 through
/// the trampoline.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use guest_memory::RealMapping;
    use native_executor::{enter_guest, GuestState};
    use persistence::{
        Attribute, AttributeType, Entity, FetchRequest, ManagedObjectContext,
        ManagedObjectModel, Value,
    };
    use std::collections::HashMap;

    #[test]
    fn javascript_coredata_guest_returns_42() {
        // 1. JavaScript evaluates to 21.
        let mut ctx = JSContext::new();
        let js_value = ctx.evaluate_script("7 * 3").unwrap();
        let js_number = match js_value {
            JSValue::Number(n) => n as i64,
            other => panic!("expected a number, got {other:?}"),
        };
        assert_eq!(js_number, 21);

        // 2. CoreData stores 21 in SQLite and reads it back
        // after the context is dropped and reopened.
        let dir = std::env::temp_dir().join("ios-runtime-m10-integration");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("answers.sqlite");
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Answer".to_string(),
                attributes: vec![Attribute {
                    name: "value".to_string(),
                    ty: AttributeType::Integer,
                    optional: false,
                }],
            relationships: vec![],
            }],
        };
        {
            let mut store = ManagedObjectContext::new(model.clone());
            let mut values = HashMap::new();
            values.insert("value".to_string(), Value::Integer(js_number));
            store.insert("Answer", values).unwrap();
            store.save_sqlite(&path).unwrap();
        }
        let mut reopened = ManagedObjectContext::new(model);
        reopened.load_sqlite(&path).unwrap();
        let found = reopened
            .fetch(&FetchRequest {
                entity: "Answer".to_string(),
                predicate: Some(("value".to_string(), Value::Integer(21))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        let stored = match found[0].get("value") {
            Some(Value::Integer(v)) => *v,
            _ => panic!("stored value is not an integer"),
        };
        assert_eq!(stored, 21);
        std::fs::remove_dir_all(&dir).unwrap();

        // 3. Guest code returns 42 through the trampoline:
        // `mov x0, #42; ret`.
        let code: [u8; 8] = [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let exec = RealMapping::new_exec(&code).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let guest_ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(guest_ret, 42);
        assert_eq!(js_number + stored, 42);
    }
}
