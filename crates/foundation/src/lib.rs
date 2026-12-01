//! Foundation-compatible types backed by real Rust storage and
//! exposed through the Objective-C runtime.
//!
//! Each Foundation object lives in a registry keyed by an object
//! handle. Methods run as Rust code, not as guest code: the
//! Objective-C runtime holds the class and selector registrations
//! so lookup and interning work, and `FoundationRuntime::send_message`
//! dispatches a registered method to its Rust implementation.
//! Unknown classes, selectors, objects, and out-of-range indices
//! return a typed error, never a fabricated value.
//!
//! NSString stores UTF-8 and reports length in UTF-16 code units,
//! matching NSString. NSArray is immutable, NSMutableArray is its
//! mutable subclass in behaviour. NSDictionary keys are NSString
//! handles. NSDate stores seconds since 1970. NSURL parses
//! scheme, host, and path from the string.

pub mod archiver;
pub mod coordinator;
pub mod expression;
pub mod filemanager;
pub mod formatter;
pub mod kvc;
pub mod locale;
pub mod operation;
pub mod pasteboard;
pub mod regex;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod runloop;
pub mod system;
pub mod undo;
pub mod values;

pub use archiver::{ArchivedValue, ArchiveError, NSKeyedArchiver, NSKeyedUnarchiver};
pub use expression::{
    AggregateOp, ComparisonOp, CompoundKind, EvalContext, ExprValue, ExpressionError,
    NSCompoundPredicate, NSExpression, NSPredicate,
};
pub use kvc::CollectionOperator;
pub use locale::{
    LocaleError, NSCalendar, NSDateComponents, NSLocale, NSMeasurement, NSTimeZone, NSUnit,
    UnitDimension,
};
pub use coordinator::{CoordinatorError, FilePresenter, NSFileCoordinator};
pub use system::{
    NSCondition, NSConditionLock, NSFileHandle, NSLock, NSMethodSignature, NSProcessInfo,
    NSRecursiveLock, SystemError,
};
pub use pasteboard::{PasteboardError, UIPasteboard, UTI_PLAIN_TEXT, UTI_PNG, UTI_URL};
pub use undo::{NSUndoManager, UndoAction, UndoError};
pub use values::{
    NSCountedSet, NSDecimal, NSDecimalNumber, NSDecimalNumberHandler, NSHashTable, NSIndexSet,
    NSMapTable, NSNull, NSOrderedSet, NSPointerArray, NSRoundingMode, NSUUID, NSValue,
    PointerFunctionsOptions, ValueError,
};

use objc_runtime::{ObjCClass, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;
use std::fmt;

/// A Foundation object handle, used as the receiver in
/// `send_message` and as the value in `FoundationValue::Object`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub enum NumberValue {
    Int(i64),
    UInt(u64),
    Double(f64),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlParts {
    pub string: String,
    pub scheme: Option<String>,
    pub host: Option<String>,
    pub path: String,
}

/// Parse the leading number of a string, as NSString
/// doubleValue does: whitespace skipped, 0.0 when the string
/// does not start with a number.
fn parse_leading_double(s: &str) -> f64 {
    let trimmed = s.trim_start();
    for end in (1..=trimmed.len()).rev() {
        if !trimmed.is_char_boundary(end) {
            continue;
        }
        if let Ok(v) = trimmed[..end].parse::<f64>() {
            return v;
        }
    }
    0.0
}

fn parse_url(s: &str) -> UrlParts {
    let (scheme, rest) = match s.find("://") {
        Some(i) => (Some(s[..i].to_string()), &s[i + 3..]),
        None => (None, s),
    };
    let (host, path) = match rest.find('/') {
        Some(i) => {
            let host = &rest[..i];
            let path = &rest[i..];
            (
                if host.is_empty() { None } else { Some(host.to_string()) },
                path.to_string(),
            )
        }
        None => (
            if rest.is_empty() { None } else { Some(rest.to_string()) },
            String::new(),
        ),
    };
    UrlParts {
        string: s.to_string(),
        scheme,
        host,
        path,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum FoundationObject {
    String(String),
    MutableString(String),
    Number(NumberValue),
    Array(Vec<ObjectId>),
    MutableArray(Vec<ObjectId>),
    Dictionary(HashMap<String, ObjectId>),
    Date(f64),
    Url(UrlParts),
}

/// NSNotFound: the location of a range that was not found.
pub const NS_NOT_FOUND: u64 = i64::MAX as u64;

/// A value passed to or returned from a Foundation method.
#[derive(Debug, Clone, PartialEq)]
pub enum FoundationValue {
    Int(i64),
    Double(f64),
    Bool(bool),
    String(String),
    Object(ObjectId),
    /// An NSRange: location and length in UTF-16 code units.
    Range { location: u64, length: u64 },
    Null,
}

impl FoundationValue {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<ObjectId> {
        match self {
            Self::Object(id) => Some(*id),
            _ => None,
        }
    }

    pub fn as_range(&self) -> Option<(u64, u64)> {
        match self {
            Self::Range { location, length } => Some((*location, *length)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundationError {
    UnknownClass(String),
    UnknownSelector(String),
    NoMethod { class: String, selector: String },
    InvalidObject(ObjectId),
    TypeMismatch { expected: &'static str, value: String },
    OutOfBounds { index: usize, count: usize },
    InvalidArgument { call: &'static str, value: String },
}

impl fmt::Display for FoundationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownClass(n) => write!(f, "unknown Foundation class {n}"),
            Self::UnknownSelector(n) => write!(f, "unknown Foundation selector {n}"),
            Self::NoMethod { class, selector } => {
                write!(f, "class {class} has no method {selector}")
            }
            Self::InvalidObject(id) => write!(f, "invalid Foundation object {}", id.0),
            Self::TypeMismatch { expected, value } => {
                write!(f, "expected {expected}, got {value}")
            }
            Self::OutOfBounds { index, count } => {
                write!(f, "index {index} out of bounds (count {count})")
            }
            Self::InvalidArgument { call, value } => {
                write!(f, "invalid argument to {call}: {value}")
            }
        }
    }
}

impl std::error::Error for FoundationError {}

fn method(class: &str, name: &str, types: &str) -> ObjCMethod {
    let _ = class;
    ObjCMethod {
        name: name.to_string(),
        types: types.to_string(),
        imp: 0,
        sel_ptr: 0,
    }
}

fn class_entry(name: &str, methods: Vec<ObjCMethod>) -> ObjCClass {
    ObjCClass {
        id: objc_runtime::ClassId(0),
        name: name.to_string(),
        superclass: None,
        class_vmaddr: 0,
        methods,
        ivars: Vec::new(),
        properties: Vec::new(),
    }
}

/// The Foundation runtime: object registry plus the Objective-C
/// class and selector registrations for the implemented classes.
pub struct FoundationRuntime {
    pub objc: ObjCRuntime,
    objects: HashMap<ObjectId, FoundationObject>,
    next_id: u64,
}

impl FoundationRuntime {
    pub fn new() -> Self {
        let mut runtime = Self {
            objc: ObjCRuntime::new(),
            objects: HashMap::new(),
            next_id: 1,
        };
        runtime.register_classes();
        runtime
    }

    fn register_classes(&mut self) {
        let classes = vec![
            class_entry(
                "NSString",
                vec![
                    method("NSString", "stringWithFormat:", "@@:@"),
                    method("NSString", "length", "Q@:"),
                    method("NSString", "isEqualToString:", "c@:@"),
                    method("NSString", "stringByAppendingString:", "@@:@"),
                    method("NSString", "UTF8String", "*@:"),
                    method("NSString", "rangeOfString:", "{_NSRange=QQ}@:@"),
                    method("NSString", "characterAtIndex:", "S@:Q"),
                ],
            ),
            class_entry(
                "NSMutableString",
                vec![
                    method("NSMutableString", "length", "Q@:"),
                    method("NSMutableString", "stringWithString:", "@@:@"),
                    method("NSMutableString", "stringWithFormat:", "@@:@"),
                    method("NSMutableString", "doubleValue", "d@:"),
                    method("NSMutableString", "appendFormat:", "v@:@"),
                    method("NSMutableString", "appendString:", "v@:@"),
                    method("NSMutableString", "setString:", "v@:@"),
                    method("NSMutableString", "rangeOfString:", "{_NSRange=QQ}@:@"),
                    method("NSMutableString", "characterAtIndex:", "S@:Q"),
                    method(
                        "NSMutableString",
                        "replaceCharactersInRange:withString:",
                        "v@:{_NSRange=QQ}@",
                    ),
                ],
            ),
            class_entry(
                "NSNumber",
                vec![
                    method("NSNumber", "numberWithDouble:", "@@:d"),
                    method("NSNumber", "intValue", "i@:"),
                    method("NSNumber", "doubleValue", "d@:"),
                    method("NSNumber", "boolValue", "c@:"),
                ],
            ),
            class_entry(
                "NSArray",
                vec![
                    method("NSArray", "count", "Q@:"),
                    method("NSArray", "objectAtIndex:", "@@:Q"),
                    method("NSArray", "containsObject:", "c@:@"),
                    method("NSArray", "valueForKey:", "@@:@"),
                    method("NSArray", "valueForKeyPath:", "@@:@"),
                ],
            ),
            class_entry(
                "NSMutableArray",
                vec![
                    method("NSMutableArray", "count", "Q@:"),
                    method("NSMutableArray", "objectAtIndex:", "@@:Q"),
                    method("NSMutableArray", "addObject:", "v@:@"),
                    method("NSMutableArray", "removeObjectAtIndex:", "v@:Q"),
                    method("NSMutableArray", "valueForKey:", "@@:@"),
                    method("NSMutableArray", "valueForKeyPath:", "@@:@"),
                ],
            ),
            class_entry(
                "NSDictionary",
                vec![
                    method("NSDictionary", "count", "Q@:"),
                    method("NSDictionary", "objectForKey:", "@@:@"),
                    method("NSDictionary", "setObject:forKey:", "v@:@@"),
                    method("NSDictionary", "valueForKey:", "@@:@"),
                    method("NSDictionary", "valueForKeyPath:", "@@:@"),
                ],
            ),
            class_entry(
                "NSDate",
                vec![method("NSDate", "timeIntervalSince1970", "d@:")],
            ),
            class_entry(
                "NSURL",
                vec![
                    method("NSURL", "absoluteString", "@@:"),
                    method("NSURL", "host", "@@:"),
                    method("NSURL", "path", "@@:"),
                    method("NSURL", "scheme", "@@:"),
                ],
            ),
        ];
        for (i, mut class) in classes.into_iter().enumerate() {
            class.id = objc_runtime::ClassId((i + 1) as u32);
            for m in &class.methods {
                self.objc.register_selector(&m.name);
            }
            self.objc.classes.push(class);
        }
    }

    fn alloc(&mut self, object: FoundationObject) -> ObjectId {
        let id = ObjectId(self.next_id);
        self.next_id += 1;
        self.objects.insert(id, object);
        id
    }

    fn get(&self, id: ObjectId) -> Result<&FoundationObject, FoundationError> {
        self.objects
            .get(&id)
            .ok_or(FoundationError::InvalidObject(id))
    }

    fn get_mut(&mut self, id: ObjectId) -> Result<&mut FoundationObject, FoundationError> {
        self.objects
            .get_mut(&id)
            .ok_or(FoundationError::InvalidObject(id))
    }

    /// The class name of a registered object, for KVC dispatch.
    pub fn object_class_name(&self, id: ObjectId) -> Result<&'static str, FoundationError> {
        self.class_name_of(id)
    }

    fn class_name_of(&self, id: ObjectId) -> Result<&'static str, FoundationError> {
        match self.get(id)? {
            FoundationObject::String(_) => Ok("NSString"),
            FoundationObject::MutableString(_) => Ok("NSMutableString"),
            FoundationObject::Number(_) => Ok("NSNumber"),
            FoundationObject::Array(_) => Ok("NSArray"),
            FoundationObject::MutableArray(_) => Ok("NSMutableArray"),
            FoundationObject::Dictionary(_) => Ok("NSDictionary"),
            FoundationObject::Date(_) => Ok("NSDate"),
            FoundationObject::Url(_) => Ok("NSURL"),
        }
    }

    /// Create an NSString.
    pub fn nsstring(&mut self, s: &str) -> ObjectId {
        self.alloc(FoundationObject::String(s.to_string()))
    }

    /// The UTF-8 contents of an NSString or NSMutableString, or
    /// None for other types.
    pub fn nsstring_value(&self, id: ObjectId) -> Option<String> {
        match self.objects.get(&id) {
            Some(FoundationObject::String(s)) => Some(s.clone()),
            Some(FoundationObject::MutableString(s)) => Some(s.clone()),
            _ => None,
        }
    }

    /// NSString length in UTF-16 code units.
    pub fn nsstring_length(&self, id: ObjectId) -> Result<usize, FoundationError> {
        match self.get(id)? {
            FoundationObject::String(s) => Ok(s.encode_utf16().count()),
            FoundationObject::MutableString(s) => Ok(s.encode_utf16().count()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSString",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    /// Create an empty NSMutableString.
    pub fn nsmutable_string(&mut self) -> ObjectId {
        self.alloc(FoundationObject::MutableString(String::new()))
    }

    /// Create an NSMutableString with contents.
    pub fn nsmutable_string_with(&mut self, s: &str) -> ObjectId {
        self.alloc(FoundationObject::MutableString(s.to_string()))
    }

    fn mutable_string(&mut self, id: ObjectId) -> Result<&mut String, FoundationError> {
        // Validate first so a missing id reports InvalidObject.
        let _ = self.get(id)?;
        match self.get_mut(id)? {
            FoundationObject::MutableString(s) => Ok(s),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSMutableString",
                value: format!("object {}", id.0),
            }),
        }
    }

    /// Append a Rust string to an NSMutableString.
    pub fn mutable_string_append_str(&mut self, id: ObjectId, s: &str) -> Result<(), FoundationError> {
        self.mutable_string(id)?.push_str(s);
        Ok(())
    }

    /// Replace an NSMutableString's contents.
    pub fn mutable_string_set(&mut self, id: ObjectId, s: &str) -> Result<(), FoundationError> {
        *self.mutable_string(id)? = s.to_string();
        Ok(())
    }

    /// NSString doubleValue: parse the leading number, skipping
    /// whitespace; 0.0 when the string does not start with one.
    pub fn nsstring_double_value(&self, id: ObjectId) -> Result<f64, FoundationError> {
        let s = self.nsstring_value(id).ok_or(FoundationError::TypeMismatch {
            expected: "NSString",
            value: format!("{:?}", self.get(id)?),
        })?;
        Ok(parse_leading_double(&s))
    }

    /// Find a substring, in UTF-16 code units. Not found is
    /// (NSNotFound, 0).
    pub fn nsstring_range_of(
        &self,
        id: ObjectId,
        needle: &str,
    ) -> Result<(u64, u64), FoundationError> {
        let s = self.nsstring_value(id).ok_or(FoundationError::TypeMismatch {
            expected: "NSString",
            value: format!("{:?}", self.get(id)?),
        })?;
        let hay: Vec<u16> = s.encode_utf16().collect();
        let ndl: Vec<u16> = needle.encode_utf16().collect();
        if ndl.is_empty() {
            return Ok((0, 0));
        }
        if ndl.len() > hay.len() {
            return Ok((NS_NOT_FOUND, 0));
        }
        for start in 0..=(hay.len() - ndl.len()) {
            if hay[start..start + ndl.len()] == ndl[..] {
                return Ok((start as u64, ndl.len() as u64));
            }
        }
        Ok((NS_NOT_FOUND, 0))
    }

    /// The UTF-16 code unit at an index.
    pub fn nsstring_character_at(
        &self,
        id: ObjectId,
        index: usize,
    ) -> Result<u16, FoundationError> {
        let s = self.nsstring_value(id).ok_or(FoundationError::TypeMismatch {
            expected: "NSString",
            value: format!("{:?}", self.get(id)?),
        })?;
        let units: Vec<u16> = s.encode_utf16().collect();
        units.get(index).copied().ok_or(FoundationError::OutOfBounds {
            index,
            count: units.len(),
        })
    }

    /// Replace a UTF-16 range with a replacement string.
    pub fn mutable_string_replace_range(
        &mut self,
        id: ObjectId,
        location: usize,
        length: usize,
        replacement: &str,
    ) -> Result<(), FoundationError> {
        let mut units: Vec<u16> = self
            .nsstring_value(id)
            .ok_or(FoundationError::TypeMismatch {
                expected: "NSMutableString",
                value: format!("{:?}", self.get(id)?),
            })?
            .encode_utf16()
            .collect();
        if location > units.len() || location + length > units.len() {
            return Err(FoundationError::OutOfBounds {
                index: location,
                count: units.len(),
            });
        }
        let repl: Vec<u16> = replacement.encode_utf16().collect();
        units.splice(location..location + length, repl);
        let new_string = String::from_utf16_lossy(&units);
        self.mutable_string_set(id, &new_string)
    }

    /// Create an NSNumber holding an integer.
    pub fn nsnumber_int(&mut self, v: i64) -> ObjectId {
        self.alloc(FoundationObject::Number(NumberValue::Int(v)))
    }

    pub fn nsnumber_double(&mut self, v: f64) -> ObjectId {
        self.alloc(FoundationObject::Number(NumberValue::Double(v)))
    }

    pub fn nsnumber_bool(&mut self, v: bool) -> ObjectId {
        self.alloc(FoundationObject::Number(NumberValue::Bool(v)))
    }

    /// NSNumber intValue: integers pass through, doubles truncate,
    /// booleans are 1 or 0.
    pub fn nsnumber_int_value(&self, id: ObjectId) -> Result<i64, FoundationError> {
        match self.get(id)? {
            FoundationObject::Number(NumberValue::Int(v)) => Ok(*v),
            FoundationObject::Number(NumberValue::UInt(v)) => Ok(*v as i64),
            FoundationObject::Number(NumberValue::Double(v)) => Ok(*v as i64),
            FoundationObject::Number(NumberValue::Bool(v)) => Ok(*v as i64),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSNumber",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsnumber_double_value(&self, id: ObjectId) -> Result<f64, FoundationError> {
        match self.get(id)? {
            FoundationObject::Number(NumberValue::Int(v)) => Ok(*v as f64),
            FoundationObject::Number(NumberValue::UInt(v)) => Ok(*v as f64),
            FoundationObject::Number(NumberValue::Double(v)) => Ok(*v),
            FoundationObject::Number(NumberValue::Bool(v)) => Ok(*v as i64 as f64),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSNumber",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    /// Create an NSArray from object handles.
    pub fn nsarray(&mut self, items: &[ObjectId]) -> ObjectId {
        self.alloc(FoundationObject::Array(items.to_vec()))
    }

    /// Create an empty NSMutableArray.
    pub fn nsmutable_array(&mut self) -> ObjectId {
        self.alloc(FoundationObject::MutableArray(Vec::new()))
    }

    pub fn nsarray_count(&self, id: ObjectId) -> Result<usize, FoundationError> {
        match self.get(id)? {
            FoundationObject::Array(items) => Ok(items.len()),
            FoundationObject::MutableArray(items) => Ok(items.len()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSArray",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsarray_object_at(&self, id: ObjectId, index: usize) -> Result<ObjectId, FoundationError> {
        let items = match self.get(id)? {
            FoundationObject::Array(items) => items,
            FoundationObject::MutableArray(items) => items,
            _ => {
                return Err(FoundationError::TypeMismatch {
                    expected: "NSArray",
                    value: format!("{:?}", self.get(id)?),
                })
            }
        };
        items.get(index).copied().ok_or(FoundationError::OutOfBounds {
            index,
            count: items.len(),
        })
    }

    /// Sum the intValues of every NSNumber in an array.
    pub fn array_sum_ints(&self, id: ObjectId) -> Result<i64, FoundationError> {
        let count = self.nsarray_count(id)?;
        let mut sum = 0i64;
        for i in 0..count {
            let item = self.nsarray_object_at(id, i)?;
            sum += self.nsnumber_int_value(item)?;
        }
        Ok(sum)
    }

    pub fn mutable_array_add(&mut self, id: ObjectId, item: ObjectId) -> Result<(), FoundationError> {
        match self.get_mut(id)? {
            FoundationObject::MutableArray(items) => {
                items.push(item);
                Ok(())
            }
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSMutableArray",
                value: "not a mutable array".to_string(),
            }),
        }
    }

    pub fn mutable_array_remove_at(&mut self, id: ObjectId, index: usize) -> Result<(), FoundationError> {
        match self.get_mut(id)? {
            FoundationObject::MutableArray(items) => {
                if index >= items.len() {
                    return Err(FoundationError::OutOfBounds {
                        index,
                        count: items.len(),
                    });
                }
                items.remove(index);
                Ok(())
            }
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSMutableArray",
                value: "not a mutable array".to_string(),
            }),
        }
    }

    /// Create an NSDictionary from (key, value) pairs. Keys are
    /// NSString handles.
    pub fn nsdictionary(&mut self, pairs: &[(ObjectId, ObjectId)]) -> Result<ObjectId, FoundationError> {
        let mut map = HashMap::new();
        for (key, value) in pairs {
            let key_string = self.nsstring_value(*key).ok_or(FoundationError::TypeMismatch {
                expected: "NSString key",
                value: format!("{:?}", key),
            })?;
            map.insert(key_string, *value);
        }
        Ok(self.alloc(FoundationObject::Dictionary(map)))
    }

    pub fn nsdictionary_count(&self, id: ObjectId) -> Result<usize, FoundationError> {
        match self.get(id)? {
            FoundationObject::Dictionary(map) => Ok(map.len()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSDictionary",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsdictionary_object_for_key(
        &self,
        id: ObjectId,
        key: ObjectId,
    ) -> Result<Option<ObjectId>, FoundationError> {
        let key_string = self.nsstring_value(key).ok_or(FoundationError::TypeMismatch {
            expected: "NSString key",
            value: format!("{:?}", key),
        })?;
        match self.get(id)? {
            FoundationObject::Dictionary(map) => Ok(map.get(&key_string).copied()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSDictionary",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsdictionary_set(
        &mut self,
        id: ObjectId,
        key: ObjectId,
        value: ObjectId,
    ) -> Result<(), FoundationError> {
        let key_string = self.nsstring_value(key).ok_or(FoundationError::TypeMismatch {
            expected: "NSString key",
            value: format!("{:?}", key),
        })?;
        match self.get_mut(id)? {
            FoundationObject::Dictionary(map) => {
                map.insert(key_string, value);
                Ok(())
            }
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSDictionary",
                value: "not a dictionary".to_string(),
            }),
        }
    }

    /// Create an NSDate.
    pub fn nsdate(&mut self, seconds_since_1970: f64) -> ObjectId {
        self.alloc(FoundationObject::Date(seconds_since_1970))
    }

    pub fn nsdate_interval(&self, id: ObjectId) -> Result<f64, FoundationError> {
        match self.get(id)? {
            FoundationObject::Date(t) => Ok(*t),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSDate",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    /// Create an NSURL.
    pub fn nsurl(&mut self, s: &str) -> ObjectId {
        self.alloc(FoundationObject::Url(parse_url(s)))
    }

    pub fn nsurl_absolute_string(&self, id: ObjectId) -> Result<String, FoundationError> {
        match self.get(id)? {
            FoundationObject::Url(parts) => Ok(parts.string.clone()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSURL",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsurl_host(&self, id: ObjectId) -> Result<Option<String>, FoundationError> {
        match self.get(id)? {
            FoundationObject::Url(parts) => Ok(parts.host.clone()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSURL",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsurl_path(&self, id: ObjectId) -> Result<String, FoundationError> {
        match self.get(id)? {
            FoundationObject::Url(parts) => Ok(parts.path.clone()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSURL",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsurl_scheme(&self, id: ObjectId) -> Result<Option<String>, FoundationError> {
        match self.get(id)? {
            FoundationObject::Url(parts) => Ok(parts.scheme.clone()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSURL",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    /// Render an NSString format string, consuming the varargs
    /// in order. Supports %d %i %u %ld %lu %lld %f %.Nf %g %e %@
    /// %s %c %%. A %@ object renders as its string contents when
    /// it is a string, else as its number.
    pub fn format_string(
        &self,
        fmt: &str,
        args: &[FoundationValue],
    ) -> Result<String, FoundationError> {
        let mut out = String::new();
        let mut chars = fmt.chars().peekable();
        let mut arg_i = 0usize;
        let next = |arg_i: &mut usize| -> Result<&FoundationValue, FoundationError> {
            let v = args.get(*arg_i).ok_or(FoundationError::InvalidArgument {
                call: "stringWithFormat:",
                value: "missing format argument".to_string(),
            })?;
            *arg_i += 1;
            Ok(v)
        };
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let mut precision: Option<usize> = None;
            if chars.peek() == Some(&'.') {
                chars.next();
                let mut digits = String::new();
                while let Some(d) = chars.peek() {
                    if d.is_ascii_digit() {
                        digits.push(*d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                precision = digits.parse().ok();
            }
            let mut conv = chars.next().ok_or(FoundationError::InvalidArgument {
                call: "stringWithFormat:",
                value: "dangling %".to_string(),
            })?;
            // Long modifiers: %ld %lu %lld %lli.
            let mut long = false;
            if conv == 'l' {
                long = true;
                conv = chars.next().ok_or(FoundationError::InvalidArgument {
                    call: "stringWithFormat:",
                    value: "dangling %l".to_string(),
                })?;
                if conv == 'l' {
                    conv = chars.next().ok_or(FoundationError::InvalidArgument {
                        call: "stringWithFormat:",
                        value: "dangling %ll".to_string(),
                    })?;
                }
            }
            let _ = long;
            match conv {
                '%' => out.push('%'),
                'd' | 'i' => {
                    let v = next(&mut arg_i)?;
                    let n = match v {
                        FoundationValue::Int(n) => *n,
                        FoundationValue::Double(d) => *d as i64,
                        FoundationValue::Bool(b) => *b as i64,
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "integer for %d",
                                value: format!("{other:?}"),
                            })
                        }
                    };
                    out.push_str(&n.to_string());
                }
                'u' => {
                    let v = next(&mut arg_i)?;
                    let n = match v {
                        FoundationValue::Int(n) => *n as u64,
                        FoundationValue::Double(d) => *d as u64,
                        FoundationValue::Bool(b) => *b as u64,
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "integer for %u",
                                value: format!("{other:?}"),
                            })
                        }
                    };
                    out.push_str(&n.to_string());
                }
                'f' => {
                    let v = next(&mut arg_i)?;
                    let d = match v {
                        FoundationValue::Double(d) => *d,
                        FoundationValue::Int(n) => *n as f64,
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "number for %f",
                                value: format!("{other:?}"),
                            })
                        }
                    };
                    let prec = precision.unwrap_or(6);
                    out.push_str(&format!("{d:.prec$}"));
                }
                'g' => {
                    let v = next(&mut arg_i)?;
                    let d = match v {
                        FoundationValue::Double(d) => *d,
                        FoundationValue::Int(n) => *n as f64,
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "number for %g",
                                value: format!("{other:?}"),
                            })
                        }
                    };
                    out.push_str(&d.to_string());
                }
                'e' => {
                    let v = next(&mut arg_i)?;
                    let d = match v {
                        FoundationValue::Double(d) => *d,
                        FoundationValue::Int(n) => *n as f64,
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "number for %e",
                                value: format!("{other:?}"),
                            })
                        }
                    };
                    out.push_str(&format!("{d:e}"));
                }
                '@' | 's' => {
                    let v = next(&mut arg_i)?;
                    match v {
                        FoundationValue::String(s) => out.push_str(s),
                        FoundationValue::Object(id) => {
                            let text = self.nsstring_value(*id).unwrap_or_else(|| {
                                self.nsnumber_double_value(*id)
                                    .map(|d| d.to_string())
                                    .unwrap_or_default()
                            });
                            out.push_str(&text);
                        }
                        FoundationValue::Int(n) => out.push_str(&n.to_string()),
                        FoundationValue::Double(d) => out.push_str(&d.to_string()),
                        FoundationValue::Bool(b) => out.push_str(&b.to_string()),
                        FoundationValue::Range { location, length } => {
                            out.push_str(&format!("{{{location}, {length}}}"));
                        }
                        FoundationValue::Null => out.push_str("(null)"),
                    }
                }
                'c' => {
                    let v = next(&mut arg_i)?;
                    let n = match v {
                        FoundationValue::Int(n) => *n,
                        other => {
                            return Err(FoundationError::TypeMismatch {
                                expected: "integer for %c",
                                value: format!("{other:?}"),
                            })
                        }
                    };
                    if let Some(ch) = char::from_u32(n as u32) {
                        out.push(ch);
                    }
                }
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
        }
        Ok(out)
    }

    fn object_arg(&self, arg: &FoundationValue) -> Result<ObjectId, FoundationError> {
        match arg {
            FoundationValue::Object(id) => Ok(*id),
            other => Err(FoundationError::TypeMismatch {
                expected: "object",
                value: format!("{other:?}"),
            }),
        }
    }

    fn int_arg(&self, arg: &FoundationValue) -> Result<i64, FoundationError> {
        match arg {
            FoundationValue::Int(v) => Ok(*v),
            other => Err(FoundationError::TypeMismatch {
                expected: "integer",
                value: format!("{other:?}"),
            }),
        }
    }

    /// Dispatch a message through the registered Objective-C
    /// classes: look the method up in the runtime, then run the
    /// Rust implementation for that class and selector. The
    /// receiver is a Foundation object handle.
    pub fn send_message(
        &mut self,
        class: &str,
        selector: &str,
        receiver: ObjectId,
        args: &[FoundationValue],
    ) -> Result<FoundationValue, FoundationError> {
        let class_id = self
            .objc
            .class_id(class)
            .ok_or_else(|| FoundationError::UnknownClass(class.to_string()))?;
        let sel_id = self
            .objc
            .selector_id(selector)
            .ok_or_else(|| FoundationError::UnknownSelector(selector.to_string()))?;
        let _method = self.objc.lookup_method(class_id, sel_id).ok_or(
            FoundationError::NoMethod {
                class: class.to_string(),
                selector: selector.to_string(),
            },
        )?;
        let actual = self.class_name_of(receiver)?;
        // Subclass receivers are valid: NSMutableArray is an
        // NSArray, NSMutableString is an NSString.
        let subclass_ok = (class == "NSArray" && actual == "NSMutableArray")
            || (class == "NSString" && actual == "NSMutableString");
        if actual != class && !subclass_ok {
            return Err(FoundationError::TypeMismatch {
                expected: "receiver class",
                value: format!("{actual} is not {class}"),
            });
        }
        match (class, selector) {
            ("NSString", "length") | ("NSMutableString", "length") => {
                Ok(FoundationValue::Int(
                    self.nsstring_length(receiver)? as i64,
                ))
            }
            ("NSString", "isEqualToString:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "isEqualToString:",
                    value: "missing argument".to_string(),
                })?)?;
                let a = self.nsstring_value(receiver).unwrap_or_default();
                let b = self.nsstring_value(other).unwrap_or_default();
                Ok(FoundationValue::Bool(a == b))
            }
            ("NSString", "stringByAppendingString:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "stringByAppendingString:",
                    value: "missing argument".to_string(),
                })?)?;
                let a = self.nsstring_value(receiver).unwrap_or_default();
                let b = self.nsstring_value(other).unwrap_or_default();
                Ok(FoundationValue::Object(self.nsstring(&format!("{a}{b}"))))
            }
            ("NSString", "UTF8String") => Ok(FoundationValue::String(
                self.nsstring_value(receiver).unwrap_or_default(),
            )),
            ("NSString", "rangeOfString:") | ("NSMutableString", "rangeOfString:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "rangeOfString:",
                    value: "missing argument".to_string(),
                })?)?;
                let needle = self.nsstring_value(other).unwrap_or_default();
                let (location, length) = self.nsstring_range_of(receiver, &needle)?;
                Ok(FoundationValue::Range { location, length })
            }
            ("NSString", "characterAtIndex:")
            | ("NSMutableString", "characterAtIndex:") => {
                let index = self.int_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "characterAtIndex:",
                    value: "missing argument".to_string(),
                })?)?;
                if index < 0 {
                    return Err(FoundationError::OutOfBounds {
                        index: index as usize,
                        count: self.nsstring_length(receiver)?,
                    });
                }
                let ch = self.nsstring_character_at(receiver, index as usize)?;
                Ok(FoundationValue::Int(ch as i64))
            }
            ("NSMutableString", "doubleValue") => Ok(FoundationValue::Double(
                self.nsstring_double_value(receiver)?,
            )),
            ("NSMutableString", "appendString:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "appendString:",
                    value: "missing argument".to_string(),
                })?)?;
                let text = self.nsstring_value(other).unwrap_or_default();
                self.mutable_string_append_str(receiver, &text)?;
                Ok(FoundationValue::Null)
            }
            ("NSMutableString", "appendFormat:") => {
                let fmt_obj = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "appendFormat:",
                    value: "missing format".to_string(),
                })?)?;
                let fmt = self.nsstring_value(fmt_obj).unwrap_or_default();
                let text = self.format_string(&fmt, &args[1..])?;
                self.mutable_string_append_str(receiver, &text)?;
                Ok(FoundationValue::Null)
            }
            ("NSMutableString", "setString:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "setString:",
                    value: "missing argument".to_string(),
                })?)?;
                let text = self.nsstring_value(other).unwrap_or_default();
                self.mutable_string_set(receiver, &text)?;
                Ok(FoundationValue::Null)
            }
            ("NSMutableString", "replaceCharactersInRange:withString:") => {
                let (location, length) =
                    args.first()
                        .and_then(|a| a.as_range())
                        .ok_or(FoundationError::InvalidArgument {
                            call: "replaceCharactersInRange:withString:",
                            value: "missing range".to_string(),
                        })?;
                let other = self.object_arg(args.get(1).ok_or(FoundationError::InvalidArgument {
                    call: "replaceCharactersInRange:withString:",
                    value: "missing replacement".to_string(),
                })?)?;
                let text = self.nsstring_value(other).unwrap_or_default();
                self.mutable_string_replace_range(
                    receiver,
                    location as usize,
                    length as usize,
                    &text,
                )?;
                Ok(FoundationValue::Null)
            }
            ("NSNumber", "intValue") => Ok(FoundationValue::Int(
                self.nsnumber_int_value(receiver)?,
            )),
            ("NSNumber", "doubleValue") => Ok(FoundationValue::Double(
                self.nsnumber_double_value(receiver)?,
            )),
            ("NSNumber", "boolValue") => Ok(FoundationValue::Bool(
                self.nsnumber_int_value(receiver)? != 0,
            )),
            ("NSArray", "count") | ("NSMutableArray", "count") => Ok(FoundationValue::Int(
                self.nsarray_count(receiver)? as i64,
            )),
            ("NSArray", "objectAtIndex:") | ("NSMutableArray", "objectAtIndex:") => {
                let index = self.int_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "objectAtIndex:",
                    value: "missing argument".to_string(),
                })?)?;
                if index < 0 {
                    return Err(FoundationError::OutOfBounds {
                        index: index as usize,
                        count: self.nsarray_count(receiver)?,
                    });
                }
                Ok(FoundationValue::Object(
                    self.nsarray_object_at(receiver, index as usize)?,
                ))
            }
            ("NSArray", "containsObject:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "containsObject:",
                    value: "missing argument".to_string(),
                })?)?;
                let count = self.nsarray_count(receiver)?;
                let mut found = false;
                for i in 0..count {
                    if self.nsarray_object_at(receiver, i)? == other {
                        found = true;
                        break;
                    }
                }
                Ok(FoundationValue::Bool(found))
            }
            ("NSMutableArray", "addObject:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "addObject:",
                    value: "missing argument".to_string(),
                })?)?;
                self.mutable_array_add(receiver, other)?;
                Ok(FoundationValue::Null)
            }
            ("NSMutableArray", "removeObjectAtIndex:") => {
                let index = self.int_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "removeObjectAtIndex:",
                    value: "missing argument".to_string(),
                })?)?;
                self.mutable_array_remove_at(receiver, index as usize)?;
                Ok(FoundationValue::Null)
            }
            ("NSDictionary", "count") => Ok(FoundationValue::Int(
                self.nsdictionary_count(receiver)? as i64,
            )),
            ("NSDictionary", "objectForKey:") => {
                let key = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "objectForKey:",
                    value: "missing argument".to_string(),
                })?)?;
                match self.nsdictionary_object_for_key(receiver, key)? {
                    Some(id) => Ok(FoundationValue::Object(id)),
                    None => Ok(FoundationValue::Null),
                }
            }
            ("NSDictionary", "setObject:forKey:") => {
                let value = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "setObject:forKey:",
                    value: "missing value".to_string(),
                })?)?;
                let key = self.object_arg(args.get(1).ok_or(FoundationError::InvalidArgument {
                    call: "setObject:forKey:",
                    value: "missing key".to_string(),
                })?)?;
                self.nsdictionary_set(receiver, key, value)?;
                Ok(FoundationValue::Null)
            }
            ("NSArray", "valueForKey:")
            | ("NSMutableArray", "valueForKey:")
            | ("NSDictionary", "valueForKey:") => {
                let key = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "valueForKey:",
                    value: "missing key".to_string(),
                })?)?;
                let key_string = self.nsstring_value(key).unwrap_or_default();
                self.value_for_key(receiver, &key_string)
            }
            ("NSArray", "valueForKeyPath:")
            | ("NSMutableArray", "valueForKeyPath:")
            | ("NSDictionary", "valueForKeyPath:") => {
                let path = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "valueForKeyPath:",
                    value: "missing key path".to_string(),
                })?)?;
                let path_string = self.nsstring_value(path).unwrap_or_default();
                self.value_for_key_path(receiver, &path_string)
            }
            ("NSDate", "timeIntervalSince1970") => Ok(FoundationValue::Double(
                self.nsdate_interval(receiver)?,
            )),
            ("NSURL", "absoluteString") => Ok(FoundationValue::String(
                self.nsurl_absolute_string(receiver)?,
            )),
            ("NSURL", "host") => match self.nsurl_host(receiver)? {
                Some(h) => Ok(FoundationValue::String(h)),
                None => Ok(FoundationValue::Null),
            },
            ("NSURL", "path") => Ok(FoundationValue::String(
                self.nsurl_path(receiver)?,
            )),
            ("NSURL", "scheme") => match self.nsurl_scheme(receiver)? {
                Some(s) => Ok(FoundationValue::String(s)),
                None => Ok(FoundationValue::Null),
            },
            _ => Err(FoundationError::NoMethod {
                class: class.to_string(),
                selector: selector.to_string(),
            }),
        }
    }

    /// Dispatch a class method: no receiver object, the class
    /// itself is the target. Used for +stringWithString:,
    /// +stringWithFormat: and +numberWithDouble:.
    pub fn send_class_message(
        &mut self,
        class: &str,
        selector: &str,
        args: &[FoundationValue],
    ) -> Result<FoundationValue, FoundationError> {
        let class_id = self
            .objc
            .class_id(class)
            .ok_or_else(|| FoundationError::UnknownClass(class.to_string()))?;
        let sel_id = self
            .objc
            .selector_id(selector)
            .ok_or_else(|| FoundationError::UnknownSelector(selector.to_string()))?;
        let _method = self.objc.lookup_method(class_id, sel_id).ok_or(
            FoundationError::NoMethod {
                class: class.to_string(),
                selector: selector.to_string(),
            },
        )?;
        match (class, selector) {
            ("NSString", "stringWithFormat:") => {
                let fmt_obj = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "stringWithFormat:",
                    value: "missing format".to_string(),
                })?)?;
                let fmt = self.nsstring_value(fmt_obj).unwrap_or_default();
                let text = self.format_string(&fmt, &args[1..])?;
                Ok(FoundationValue::Object(self.nsstring(&text)))
            }
            ("NSMutableString", "stringWithString:") => {
                let other = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "stringWithString:",
                    value: "missing argument".to_string(),
                })?)?;
                let text = self.nsstring_value(other).unwrap_or_default();
                Ok(FoundationValue::Object(self.nsmutable_string_with(&text)))
            }
            ("NSMutableString", "stringWithFormat:") => {
                let fmt_obj = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "stringWithFormat:",
                    value: "missing format".to_string(),
                })?)?;
                let fmt = self.nsstring_value(fmt_obj).unwrap_or_default();
                let text = self.format_string(&fmt, &args[1..])?;
                Ok(FoundationValue::Object(self.nsmutable_string_with(&text)))
            }
            ("NSNumber", "numberWithDouble:") => {
                let v = args.first().ok_or(FoundationError::InvalidArgument {
                    call: "numberWithDouble:",
                    value: "missing argument".to_string(),
                })?;
                let d = match v {
                    FoundationValue::Double(d) => *d,
                    FoundationValue::Int(n) => *n as f64,
                    other => {
                        return Err(FoundationError::TypeMismatch {
                            expected: "number for numberWithDouble:",
                            value: format!("{other:?}"),
                        })
                    }
                };
                Ok(FoundationValue::Object(self.nsnumber_double(d)))
            }
            _ => Err(FoundationError::NoMethod {
                class: class.to_string(),
                selector: selector.to_string(),
            }),
        }
    }
}

impl Default for FoundationRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nsstring_length_counts_utf16_units() {
        let mut rt = FoundationRuntime::new();
        let s = rt.nsstring("hello");
        assert_eq!(rt.nsstring_length(s).unwrap(), 5);
        let emoji = rt.nsstring("a\u{1F600}");
        assert_eq!(rt.nsstring_length(emoji).unwrap(), 3);
        let len = rt
            .send_message("NSString", "length", s, &[])
            .unwrap()
            .as_int()
            .unwrap();
        assert_eq!(len, 5);
    }

    #[test]
    fn nsstring_append_and_equality_go_through_dispatch() {
        let mut rt = FoundationRuntime::new();
        let a = rt.nsstring("foo");
        let b = rt.nsstring("bar");
        let joined = rt
            .send_message(
                "NSString",
                "stringByAppendingString:",
                a,
                &[FoundationValue::Object(b)],
            )
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsstring_value(joined).unwrap(), "foobar");
        let foo_again = rt.nsstring("foo");
        let eq = rt
            .send_message(
                "NSString",
                "isEqualToString:",
                a,
                &[FoundationValue::Object(foo_again)],
            )
            .unwrap();
        assert_eq!(eq, FoundationValue::Bool(true));
        let ne = rt
            .send_message(
                "NSString",
                "isEqualToString:",
                a,
                &[FoundationValue::Object(b)],
            )
            .unwrap();
        assert_eq!(ne, FoundationValue::Bool(false));
    }

    #[test]
    fn nsarray_count_index_and_sum() {
        let mut rt = FoundationRuntime::new();
        let items: Vec<ObjectId> = [10i64, 20, 12]
            .iter()
            .map(|v| rt.nsnumber_int(*v))
            .collect();
        let array = rt.nsarray(&items);
        assert_eq!(rt.nsarray_count(array).unwrap(), 3);
        assert_eq!(rt.array_sum_ints(array).unwrap(), 42);
        let second = rt.nsarray_object_at(array, 1).unwrap();
        assert_eq!(rt.nsnumber_int_value(second).unwrap(), 20);
        assert!(matches!(
            rt.nsarray_object_at(array, 3),
            Err(FoundationError::OutOfBounds { index: 3, count: 3 })
        ));
        let count = rt
            .send_message("NSArray", "count", array, &[])
            .unwrap()
            .as_int()
            .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn mutable_array_add_and_remove() {
        let mut rt = FoundationRuntime::new();
        let array = rt.nsmutable_array();
        let one = rt.nsnumber_int(1);
        let two = rt.nsnumber_int(2);
        rt.send_message(
            "NSMutableArray",
            "addObject:",
            array,
            &[FoundationValue::Object(one)],
        )
        .unwrap();
        rt.mutable_array_add(array, two).unwrap();
        assert_eq!(rt.nsarray_count(array).unwrap(), 2);
        rt.mutable_array_remove_at(array, 0).unwrap();
        assert_eq!(rt.nsarray_count(array).unwrap(), 1);
        assert_eq!(rt.nsarray_object_at(array, 0).unwrap(), two);
    }

    #[test]
    fn nsdictionary_lookup_set_and_missing_key() {
        let mut rt = FoundationRuntime::new();
        let key = rt.nsstring("answer");
        let value = rt.nsnumber_int(42);
        let dict = rt.nsdictionary(&[(key, value)]).unwrap();
        assert_eq!(rt.nsdictionary_count(dict).unwrap(), 1);
        let found = rt
            .send_message(
                "NSDictionary",
                "objectForKey:",
                dict,
                &[FoundationValue::Object(key)],
            )
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsnumber_int_value(found).unwrap(), 42);
        let missing = rt.nsstring("nope");
        let none = rt
            .send_message(
                "NSDictionary",
                "objectForKey:",
                dict,
                &[FoundationValue::Object(missing)],
            )
            .unwrap();
        assert_eq!(none, FoundationValue::Null);
        let key2 = rt.nsstring("other");
        let value2 = rt.nsnumber_int(7);
        rt.send_message(
            "NSDictionary",
            "setObject:forKey:",
            dict,
            &[
                FoundationValue::Object(value2),
                FoundationValue::Object(key2),
            ],
        )
        .unwrap();
        assert_eq!(rt.nsdictionary_count(dict).unwrap(), 2);
    }

    #[test]
    fn nsdate_and_nsurl_parse() {
        let mut rt = FoundationRuntime::new();
        let date = rt.nsdate(1_700_000_000.0);
        let t = rt
            .send_message("NSDate", "timeIntervalSince1970", date, &[])
            .unwrap();
        assert_eq!(t, FoundationValue::Double(1_700_000_000.0));
        let url = rt.nsurl("https://example.com/path/to/page");
        assert_eq!(
            rt.send_message("NSURL", "absoluteString", url, &[]).unwrap(),
            FoundationValue::String("https://example.com/path/to/page".to_string())
        );
        assert_eq!(
            rt.send_message("NSURL", "host", url, &[]).unwrap(),
            FoundationValue::String("example.com".to_string())
        );
        assert_eq!(
            rt.send_message("NSURL", "path", url, &[]).unwrap(),
            FoundationValue::String("/path/to/page".to_string())
        );
        assert_eq!(
            rt.send_message("NSURL", "scheme", url, &[]).unwrap(),
            FoundationValue::String("https".to_string())
        );
    }

    #[test]
    fn dispatch_rejects_unknown_class_selector_and_object() {
        let mut rt = FoundationRuntime::new();
        let s = rt.nsstring("x");
        assert!(matches!(
            rt.send_message("NoSuchClass", "length", s, &[]),
            Err(FoundationError::UnknownClass(_))
        ));
        assert!(matches!(
            rt.send_message("NSString", "noSuchMethod", s, &[]),
            Err(FoundationError::UnknownSelector(_))
        ));
        assert!(matches!(
            rt.send_message("NSString", "length", ObjectId(9999), &[]),
            Err(FoundationError::InvalidObject(_))
        ));
        // A number is not a string: length is a type mismatch.
        let n = rt.nsnumber_int(1);
        assert!(matches!(
            rt.send_message("NSString", "length", n, &[]),
            Err(FoundationError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn objc_runtime_holds_foundation_classes_and_selectors() {
        let rt = FoundationRuntime::new();
        assert!(rt.objc.class_id("NSString").is_some());
        assert!(rt.objc.class_id("NSArray").is_some());
        assert!(rt.objc.class_id("NSDictionary").is_some());
        assert!(rt.objc.selector_id("objectAtIndex:").is_some());
        let class = rt.objc.class_id("NSArray").unwrap();
        let sel = rt.objc.selector_id("count").unwrap();
        assert!(rt.objc.lookup_method(class, sel).is_some());
    }

    #[test]
    fn mutable_string_build_format_and_replace() {
        let mut rt = FoundationRuntime::new();
        let ms = rt.nsmutable_string();
        let one = rt.nsstring("1");
        rt.send_message(
            "NSMutableString",
            "appendString:",
            ms,
            &[FoundationValue::Object(one)],
        )
        .unwrap();
        let two = rt.nsstring("2");
        rt.send_message(
            "NSMutableString",
            "appendString:",
            ms,
            &[FoundationValue::Object(two)],
        )
        .unwrap();
        assert_eq!(rt.nsstring_value(ms).unwrap(), "12");
        // appendFormat: with %g, like a calculator display update.
        let fmt = rt.nsstring("%g");
        rt.send_message(
            "NSMutableString",
            "appendFormat:",
            ms,
            &[FoundationValue::Object(fmt), FoundationValue::Double(3.5)],
        )
        .unwrap();
        assert_eq!(rt.nsstring_value(ms).unwrap(), "123.5");
        // doubleValue parses the leading number.
        let d = rt
            .send_message("NSMutableString", "doubleValue", ms, &[])
            .unwrap();
        assert_eq!(d, FoundationValue::Double(123.5));
        // rangeOfString: finds "3.5" at UTF-16 offset 2.
        let needle = rt.nsstring("3.5");
        let range = rt
            .send_message("NSMutableString", "rangeOfString:", ms, &[FoundationValue::Object(needle)])
            .unwrap();
        assert_eq!(range, FoundationValue::Range { location: 2, length: 3 });
        // characterAtIndex: returns the UTF-16 unit.
        let ch = rt
            .send_message(
                "NSMutableString",
                "characterAtIndex:",
                ms,
                &[FoundationValue::Int(0)],
            )
            .unwrap();
        assert_eq!(ch, FoundationValue::Int(b'1' as i64));
        // replaceCharactersInRange: swap "3.5" for "4".
        let four = rt.nsstring("4");
        rt.send_message(
            "NSMutableString",
            "replaceCharactersInRange:withString:",
            ms,
            &[
                FoundationValue::Range { location: 2, length: 3 },
                FoundationValue::Object(four),
            ],
        )
        .unwrap();
        assert_eq!(rt.nsstring_value(ms).unwrap(), "124");
        // setString: replaces the whole contents.
        let zero = rt.nsstring("0");
        rt.send_message(
            "NSMutableString",
            "setString:",
            ms,
            &[FoundationValue::Object(zero)],
        )
        .unwrap();
        assert_eq!(rt.nsstring_value(ms).unwrap(), "0");
        // rangeOfString: misses with NSNotFound.
        let nope = rt.nsstring("9");
        let missed = rt
            .send_message("NSMutableString", "rangeOfString:", ms, &[FoundationValue::Object(nope)])
            .unwrap();
        assert_eq!(
            missed,
            FoundationValue::Range { location: NS_NOT_FOUND, length: 0 }
        );
        // NSString rangeOfString:/characterAtIndex: work too.
        let s = rt.nsstring("hello");
        let el = rt.nsstring("l");
        let found = rt
            .send_message("NSString", "rangeOfString:", s, &[FoundationValue::Object(el)])
            .unwrap();
        assert_eq!(found, FoundationValue::Range { location: 2, length: 1 });
        let at = rt
            .send_message("NSString", "characterAtIndex:", s, &[FoundationValue::Int(1)])
            .unwrap();
        assert_eq!(at, FoundationValue::Int(b'e' as i64));
    }

    #[test]
    fn class_methods_string_with_string_and_number_with_double() {
        let mut rt = FoundationRuntime::new();
        let src = rt.nsstring("42");
        let copy = rt
            .send_class_message(
                "NSMutableString",
                "stringWithString:",
                &[FoundationValue::Object(src)],
            )
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsstring_value(copy).unwrap(), "42");
        let fmt = rt.nsstring("ans=%d");
        let formatted = rt
            .send_class_message(
                "NSMutableString",
                "stringWithFormat:",
                &[FoundationValue::Object(fmt), FoundationValue::Int(42)],
            )
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsstring_value(formatted).unwrap(), "ans=42");
        let num = rt
            .send_class_message(
                "NSNumber",
                "numberWithDouble:",
                &[FoundationValue::Double(42.5)],
            )
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsnumber_double_value(num).unwrap(), 42.5);
    }

    #[test]
    fn format_string_specifiers() {
        let mut rt = FoundationRuntime::new();
        let name = rt.nsstring("calc");
        let rendered = rt
            .format_string(
                "%@=%d %.2f %g %%",
                &[
                    FoundationValue::Object(name),
                    FoundationValue::Int(42),
                    FoundationValue::Double(3.14159),
                    FoundationValue::Double(2.5),
                ],
            )
            .unwrap();
        assert_eq!(rendered, "calc=42 3.14 2.5 %");
        // doubleValue parses a leading number and stops at text.
        let mut rt = FoundationRuntime::new();
        let s = rt.nsstring("  -12.5abc");
        assert_eq!(rt.nsstring_double_value(s).unwrap(), -12.5);
        let t = rt.nsstring("no number here");
        assert_eq!(rt.nsstring_double_value(t).unwrap(), 0.0);
    }
}
