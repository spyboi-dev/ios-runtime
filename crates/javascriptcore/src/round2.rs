//! JavaScriptCore round 2: calling and constructing global
//! functions, source URLs and exception reporting, JSON round
//! trips, `DataView` and buffer slicing, and the `Promise`
//! combinators.
//!
//! Everything here runs real Boa code through the public
//! `JSContext` methods. Argument values are inlined as source
//! literals, so only primitives cross the boundary; objects and
//! ObjC handles are rejected with a typed error instead of being
//! silently stringified.

use crate::{JSError, JSContext, JSValue};

/// The JavaScript source literal for a primitive value. Objects
/// and ObjC handles have no literal form and are rejected.
pub fn js_literal(value: &JSValue) -> Result<String, JSError> {
    match value {
        JSValue::Undefined => Ok("undefined".to_string()),
        JSValue::Null => Ok("null".to_string()),
        JSValue::Boolean(b) => Ok(b.to_string()),
        JSValue::Number(n) => {
            if n.is_nan() {
                Ok("NaN".to_string())
            } else if *n == f64::INFINITY {
                Ok("Infinity".to_string())
            } else if *n == f64::NEG_INFINITY {
                Ok("-Infinity".to_string())
            } else {
                Ok(n.to_string())
            }
        }
        JSValue::String(s) => Ok(format!("\"{}\"", escape_js_string(s))),
        JSValue::Object(_) | JSValue::ObjectHandle(_) => Err(JSError {
            message: "objects cannot be passed as call arguments".to_string(),
        }),
    }
}

/// Escape a Rust string for embedding in a double-quoted JS
/// string literal.
pub fn escape_js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn check_name(name: &str) -> Result<(), JSError> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .map(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        .unwrap_or(false);
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if name.is_empty() || !first_ok || !rest_ok {
        return Err(JSError {
            message: format!("'{name}' is not a plain global name"),
        });
    }
    Ok(())
}

fn call_source(name: &str, args: &[JSValue], constructor: bool) -> Result<String, JSError> {
    check_name(name)?;
    let mut literals = Vec::with_capacity(args.len());
    for arg in args {
        literals.push(js_literal(arg)?);
    }
    let joined = literals.join(", ");
    if constructor {
        Ok(format!("new {name}({joined})"))
    } else {
        Ok(format!("{name}({joined})"))
    }
}

/// Call a global function by name with primitive arguments, the
/// way `JSObjectCallAsFunction` invokes a function value.
pub fn call_function(
    ctx: &mut JSContext,
    name: &str,
    args: &[JSValue],
) -> Result<JSValue, JSError> {
    let source = call_source(name, args, false)?;
    ctx.evaluate_script(&source)
}

/// Construct an object with a global constructor, the way
/// `JSObjectCallAsConstructor` does.
pub fn construct(
    ctx: &mut JSContext,
    name: &str,
    args: &[JSValue],
) -> Result<JSValue, JSError> {
    let source = call_source(name, args, true)?;
    ctx.evaluate_script(&source)
}

/// Evaluate a script tagged with a source URL, so tooling can name
/// the file the script came from. The tag is a `//# sourceURL`
/// comment; Boa's error messages do not include it, so callers
/// must not rely on the URL appearing in an error.
pub fn evaluate_with_source_url(
    ctx: &mut JSContext,
    source: &str,
    url: &str,
) -> Result<JSValue, JSError> {
    let tagged = format!("{source}\n//# sourceURL={url}");
    ctx.evaluate_script(&tagged)
}

/// Evaluate a script, and when it throws, report the error to
/// `handler` before returning it. The handler sees the same
/// `JSError` the caller gets.
pub fn evaluate_with_exception_handler(
    ctx: &mut JSContext,
    source: &str,
    handler: &dyn Fn(&JSError),
) -> Result<JSValue, JSError> {
    match ctx.evaluate_script(source) {
        Ok(value) => Ok(value),
        Err(err) => {
            handler(&err);
            Err(err)
        }
    }
}

/// `JSON.stringify(value)`: only primitives stringify directly.
pub fn json_stringify(ctx: &mut JSContext, value: &JSValue) -> Result<String, JSError> {
    let literal = js_literal(value)?;
    match ctx.evaluate_script(&format!("JSON.stringify({literal})"))? {
        JSValue::String(s) => Ok(s),
        other => Ok(other.to_string_value()),
    }
}

/// `JSON.parse(text)`: the parsed value, one level deep like every
/// other object result.
pub fn json_parse(ctx: &mut JSContext, text: &str) -> Result<JSValue, JSError> {
    let literal = format!("\"{}\"", escape_js_string(text));
    ctx.evaluate_script(&format!("JSON.parse({literal})"))
}

/// `typeof name` for a global.
pub fn typeof_value(ctx: &mut JSContext, name: &str) -> Result<String, JSError> {
    check_name(name)?;
    match ctx.evaluate_script(&format!("typeof {name}"))? {
        JSValue::String(s) => Ok(s),
        other => Ok(other.to_string_value()),
    }
}

/// `Array.isArray(name)` for a global.
pub fn is_array_value(ctx: &mut JSContext, name: &str) -> Result<bool, JSError> {
    check_name(name)?;
    Ok(ctx
        .evaluate_script(&format!("Array.isArray({name})"))?
        .to_bool())
}

/// `typeof name === 'function'` for a global.
pub fn is_function_value(ctx: &mut JSContext, name: &str) -> Result<bool, JSError> {
    Ok(typeof_value(ctx, name)? == "function")
}

/// Create a `DataView` global over an existing `ArrayBuffer`
/// global: `name = new DataView(buffer, offset, length)`.
pub fn create_data_view(
    ctx: &mut JSContext,
    name: &str,
    buffer_name: &str,
    byte_offset: usize,
    byte_length: usize,
) -> Result<(), JSError> {
    check_name(name)?;
    check_name(buffer_name)?;
    ctx.evaluate_script(&format!(
        "{name} = new DataView({buffer_name}, {byte_offset}, {byte_length})"
    ))?;
    Ok(())
}

fn data_view_get(
    ctx: &mut JSContext,
    name: &str,
    method: &str,
    index: usize,
    little_endian: bool,
) -> Result<f64, JSError> {
    check_name(name)?;
    Ok(ctx
        .evaluate_script(&format!(
            "{name}.{method}({index}, {little_endian})"
        ))?
        .to_number())
}

/// `DataView` getters, by element type. `little_endian` selects
/// the byte order, matching the Web API.
pub fn data_view_get_u8(ctx: &mut JSContext, name: &str, index: usize) -> Result<u8, JSError> {
    check_name(name)?;
    Ok(ctx
        .evaluate_script(&format!("{name}.getUint8({index})"))?
        .to_number() as u8)
}

pub fn data_view_get_u16(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    little_endian: bool,
) -> Result<u16, JSError> {
    Ok(data_view_get(ctx, name, "getUint16", index, little_endian)? as u16)
}

pub fn data_view_get_u32(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    little_endian: bool,
) -> Result<u32, JSError> {
    Ok(data_view_get(ctx, name, "getUint32", index, little_endian)? as u32)
}

pub fn data_view_get_i16(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    little_endian: bool,
) -> Result<i16, JSError> {
    Ok(data_view_get(ctx, name, "getInt16", index, little_endian)? as i16)
}

pub fn data_view_get_i32(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    little_endian: bool,
) -> Result<i32, JSError> {
    Ok(data_view_get(ctx, name, "getInt32", index, little_endian)? as i32)
}

pub fn data_view_get_f32(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    little_endian: bool,
) -> Result<f32, JSError> {
    Ok(data_view_get(ctx, name, "getFloat32", index, little_endian)? as f32)
}

pub fn data_view_get_f64(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    little_endian: bool,
) -> Result<f64, JSError> {
    data_view_get(ctx, name, "getFloat64", index, little_endian)
}

fn data_view_set(
    ctx: &mut JSContext,
    name: &str,
    method: &str,
    index: usize,
    value: f64,
    little_endian: bool,
) -> Result<(), JSError> {
    check_name(name)?;
    ctx.evaluate_script(&format!(
        "{name}.{method}({index}, {value}, {little_endian})"
    ))?;
    Ok(())
}

/// `DataView` setters, by element type.
pub fn data_view_set_u8(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    value: u8,
) -> Result<(), JSError> {
    check_name(name)?;
    ctx.evaluate_script(&format!("{name}.setUint8({index}, {value})"))?;
    Ok(())
}

pub fn data_view_set_u16(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    value: u16,
    little_endian: bool,
) -> Result<(), JSError> {
    data_view_set(ctx, name, "setUint16", index, value as f64, little_endian)
}

pub fn data_view_set_u32(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    value: u32,
    little_endian: bool,
) -> Result<(), JSError> {
    data_view_set(ctx, name, "setUint32", index, value as f64, little_endian)
}

pub fn data_view_set_f32(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    value: f32,
    little_endian: bool,
) -> Result<(), JSError> {
    data_view_set(
        ctx,
        name,
        "setFloat32",
        index,
        value as f64,
        little_endian,
    )
}

pub fn data_view_set_f64(
    ctx: &mut JSContext,
    name: &str,
    index: usize,
    value: f64,
    little_endian: bool,
) -> Result<(), JSError> {
    data_view_set(ctx, name, "setFloat64", index, value, little_endian)
}

/// `new_name = name.slice(start, end)`: a new `ArrayBuffer`
/// holding a copy of the byte range.
pub fn array_buffer_slice(
    ctx: &mut JSContext,
    name: &str,
    new_name: &str,
    start: usize,
    end: usize,
) -> Result<(), JSError> {
    check_name(name)?;
    check_name(new_name)?;
    ctx.evaluate_script(&format!("{new_name} = {name}.slice({start}, {end})"))?;
    Ok(())
}

/// `name.byteLength` for an `ArrayBuffer` global.
pub fn array_buffer_byte_length(ctx: &mut JSContext, name: &str) -> Result<usize, JSError> {
    check_name(name)?;
    Ok(ctx
        .evaluate_script(&format!("{name}.byteLength"))?
        .to_number() as usize)
}

/// `new_name = name.subarray(start, end)`: a `Uint8Array` view
/// over the same bytes, so writes through it show up in the
/// original.
pub fn uint8_array_subarray(
    ctx: &mut JSContext,
    name: &str,
    new_name: &str,
    start: usize,
    end: usize,
) -> Result<(), JSError> {
    check_name(name)?;
    check_name(new_name)?;
    ctx.evaluate_script(&format!(
        "{new_name} = {name}.subarray({start}, {end})"
    ))?;
    Ok(())
}

/// `Promise.all([...])` over scripts that each produce a promise,
/// awaited to the array of values.
pub fn promise_all(ctx: &mut JSContext, exprs: &[&str]) -> Result<JSValue, JSError> {
    let joined = exprs.join(", ");
    let promise = ctx.evaluate_promise(&format!("Promise.all([{joined}])"))?;
    ctx.await_promise(&promise)
}

/// `Promise.race([...])`, awaited to the first settled value. A
/// first rejection is an error carrying the rejection reason.
pub fn promise_race(ctx: &mut JSContext, exprs: &[&str]) -> Result<JSValue, JSError> {
    let joined = exprs.join(", ");
    let promise = ctx.evaluate_promise(&format!("Promise.race([{joined}])"))?;
    ctx.await_promise(&promise)
}

/// `Promise.any([...])`, awaited to the first fulfilled value. All
/// rejecting is an error carrying the aggregate reason.
pub fn promise_any(ctx: &mut JSContext, exprs: &[&str]) -> Result<JSValue, JSError> {
    let joined = exprs.join(", ");
    let promise = ctx.evaluate_promise(&format!("Promise.any([{joined}])"))?;
    ctx.await_promise(&promise)
}

/// `Promise.allSettled([...])` as a JSON string, so the per-promise
/// `{status, value}` / `{status, reason}` records survive the
/// one-level object conversion: `[{"status":"fulfilled","value":21}]`.
pub fn promise_all_settled_json(ctx: &mut JSContext, exprs: &[&str]) -> Result<String, JSError> {
    let joined = exprs.join(", ");
    let source = format!(
        "Promise.allSettled([{joined}]).then(rs => JSON.stringify(rs))"
    );
    match ctx.evaluate_async(&source)? {
        JSValue::String(s) => Ok(s),
        other => Ok(other.to_string_value()),
    }
}

impl JSValue {
    /// `typeof value === 'number'` in the host's terms.
    pub fn is_number(&self) -> bool {
        matches!(self, Self::Number(_))
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_))
    }

    pub fn is_bool(&self) -> bool {
        matches!(self, Self::Boolean(_))
    }

    /// An object or a wrapped ObjC handle.
    pub fn is_object(&self) -> bool {
        matches!(self, Self::Object(_) | Self::ObjectHandle(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_and_construct_globals() {
        let mut ctx = JSContext::new();
        ctx.evaluate_script("function add(a, b) { return a + b; }")
            .unwrap();
        assert_eq!(
            call_function(
                &mut ctx,
                "add",
                &[JSValue::Number(21.0), JSValue::Number(21.0)]
            )
            .unwrap(),
            JSValue::Number(42.0)
        );
        ctx.evaluate_script("function greet(name) { return 'hi ' + name; }")
            .unwrap();
        assert_eq!(
            call_function(&mut ctx, "greet", &[JSValue::String("spyboy".into())])
                .unwrap(),
            JSValue::String("hi spyboy".into())
        );
        // A constructed Date is an object; its year reads back.
        let date = construct(&mut ctx, "Date", &[JSValue::Number(0.0)]).unwrap();
        assert!(date.is_object());
        ctx.evaluate_script("function Box(v) { this.v = v; }").unwrap();
        let boxed = construct(&mut ctx, "Box", &[JSValue::Number(42.0)]).unwrap();
        assert!(boxed.is_object());
        if let JSValue::Object(props) = boxed {
            assert_eq!(props[0], ("v".to_string(), JSValue::Number(42.0)));
        } else {
            panic!("expected an object");
        }
        // Objects cannot cross as call arguments.
        let err = call_function(
            &mut ctx,
            "add",
            &[JSValue::Object(vec![]), JSValue::Number(1.0)],
        )
        .unwrap_err();
        assert!(err.message.contains("objects cannot be passed"));
        assert!(call_function(&mut ctx, "not a name", &[]).is_err());
    }

    #[test]
    fn source_url_and_exception_handler() {
        let mut ctx = JSContext::new();
        let err = evaluate_with_source_url(&mut ctx, "throw new Error('boom')", "app.js")
            .unwrap_err();
        assert!(err.message.contains("boom"), "message was: {}", err.message);
        let seen: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
        let result = evaluate_with_exception_handler(
            &mut ctx,
            "throw new Error('handled')",
            &|e: &JSError| seen.borrow_mut().push(e.message.clone()),
        );
        assert!(result.is_err());
        assert_eq!(seen.borrow().len(), 1);
        assert!(seen.borrow()[0].contains("handled"));
        let ok = evaluate_with_exception_handler(&mut ctx, "21 + 21", &|_| {
            panic!("handler must not run on success")
        })
        .unwrap();
        assert_eq!(ok, JSValue::Number(42.0));
    }

    #[test]
    fn json_round_trip() {
        let mut ctx = JSContext::new();
        assert_eq!(
            json_stringify(&mut ctx, &JSValue::Number(42.0)).unwrap(),
            "42"
        );
        assert_eq!(
            json_stringify(&mut ctx, &JSValue::String("hi".into())).unwrap(),
            "\"hi\""
        );
        assert_eq!(
            json_parse(&mut ctx, "{\"a\": 21, \"b\": 2}").unwrap(),
            JSValue::Object(vec![
                ("a".to_string(), JSValue::Number(21.0)),
                ("b".to_string(), JSValue::Number(2.0)),
            ])
        );
        // One level only: a nested array comes back as its
        // string form, not as a nested object.
        assert_eq!(
            json_parse(&mut ctx, "{\"a\": 21, \"b\": [1, 2]}").unwrap(),
            JSValue::Object(vec![
                ("a".to_string(), JSValue::Number(21.0)),
                (
                    "b".to_string(),
                    JSValue::String("[object Object]".to_string())
                ),
            ])
        );
    }

    #[test]
    fn value_predicates_and_typeof() {
        let mut ctx = JSContext::new();
        assert!(JSValue::Number(1.0).is_number());
        assert!(JSValue::String("x".into()).is_string());
        assert!(JSValue::Boolean(true).is_bool());
        assert!(JSValue::Object(vec![]).is_object());
        assert!(JSValue::ObjectHandle(7).is_object());
        assert!(!JSValue::Null.is_number());
        ctx.evaluate_script("var arr = [1, 2, 3]; function fnv() {}")
            .unwrap();
        assert!(is_array_value(&mut ctx, "arr").unwrap());
        assert!(!is_array_value(&mut ctx, "fnv").unwrap());
        assert!(is_function_value(&mut ctx, "fnv").unwrap());
        assert!(!is_function_value(&mut ctx, "arr").unwrap());
        assert_eq!(typeof_value(&mut ctx, "arr").unwrap(), "object");
        assert_eq!(typeof_value(&mut ctx, "fnv").unwrap(), "function");
    }

    #[test]
    fn data_view_reads_and_writes_with_endianness() {
        let mut ctx = JSContext::new();
        ctx.create_uint8_array("buf", &[0x34, 0x12, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00])
            .unwrap();
        ctx.evaluate_script("var raw = buf.buffer;").unwrap();
        create_data_view(&mut ctx, "view", "raw", 0, 8).unwrap();
        assert_eq!(data_view_get_u8(&mut ctx, "view", 0).unwrap(), 0x34);
        assert_eq!(
            data_view_get_u16(&mut ctx, "view", 0, true).unwrap(),
            0x1234
        );
        assert_eq!(
            data_view_get_u16(&mut ctx, "view", 0, false).unwrap(),
            0x3412
        );
        data_view_set_u16(&mut ctx, "view", 2, 0xBEEF, true).unwrap();
        assert_eq!(data_view_get_u16(&mut ctx, "view", 2, true).unwrap(), 0xBEEF);
        assert_eq!(ctx.uint8_array_get("buf", 2).unwrap(), 0xEF);
        data_view_set_f64(&mut ctx, "view", 0, 21.5, true).unwrap();
        assert_eq!(data_view_get_f64(&mut ctx, "view", 0, true).unwrap(), 21.5);
        // The low 4 bytes of 21.5 as f64 are all zero, so reading
        // them as f32 is 0.0; write f32 to check the f32 path.
        data_view_set_f32(&mut ctx, "view", 0, 21.5, true).unwrap();
        assert_eq!(
            data_view_get_f32(&mut ctx, "view", 0, true).unwrap(),
            21.5f32
        );
    }

    #[test]
    fn buffer_slice_and_subarray_share_bytes() {
        let mut ctx = JSContext::new();
        ctx.create_uint8_array("buf", &[1, 2, 3, 4, 5]).unwrap();
        ctx.evaluate_script("var raw = buf.buffer;").unwrap();
        array_buffer_slice(&mut ctx, "raw", "part", 1, 4).unwrap();
        assert_eq!(array_buffer_byte_length(&mut ctx, "part").unwrap(), 3);
        // A slice copies: writing through it leaves the original
        // bytes alone.
        ctx.evaluate_script("var partView = new Uint8Array(part); partView[0] = 99;")
            .unwrap();
        assert_eq!(ctx.uint8_array_get("buf", 1).unwrap(), 2);
        uint8_array_subarray(&mut ctx, "buf", "sub", 1, 4).unwrap();
        ctx.uint8_array_set("sub", 0, 99).unwrap();
        // A subarray is a view: the write shows up in the original.
        assert_eq!(ctx.uint8_array_get("buf", 1).unwrap(), 99);
        assert_eq!(ctx.uint8_array_len("sub").unwrap(), 3);
    }

    #[test]
    fn promise_combinators() {
        let mut ctx = JSContext::new();
        let all = promise_all(
            &mut ctx,
            &["Promise.resolve(21)", "Promise.resolve(21)"],
        )
        .unwrap();
        if let JSValue::Object(props) = all {
            // Boa lists `length` first, so look keys up by name.
            let get = |key: &str| {
                props
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            };
            assert_eq!(get("0"), Some(JSValue::Number(21.0)));
            assert_eq!(get("1"), Some(JSValue::Number(21.0)));
            assert_eq!(get("length"), Some(JSValue::Number(2.0)));
        } else {
            panic!("expected an array object, got {all:?}");
        }
        let race = promise_race(
            &mut ctx,
            &["new Promise(() => {})", "Promise.resolve(42)"],
        )
        .unwrap();
        assert_eq!(race, JSValue::Number(42.0));
        let any = promise_any(
            &mut ctx,
            &["Promise.reject('no')", "Promise.resolve(21)"],
        )
        .unwrap();
        assert_eq!(any, JSValue::Number(21.0));
        let settled = promise_all_settled_json(
            &mut ctx,
            &["Promise.resolve(21)", "Promise.reject('bad')"],
        )
        .unwrap();
        assert!(settled.contains("\"status\":\"fulfilled\""), "{settled}");
        assert!(settled.contains("\"value\":21"), "{settled}");
        assert!(settled.contains("\"status\":\"rejected\""), "{settled}");
        assert!(settled.contains("\"reason\":\"bad\""), "{settled}");
        let rejected = promise_all(&mut ctx, &["Promise.reject('boom')"]).unwrap_err();
        assert!(rejected.message.contains("boom"), "{}", rejected.message);
    }
}
