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
pub mod calendars;
pub mod coordinator;
pub mod expression;
pub mod filemanager;
pub mod formatter;
pub mod json;
pub mod kvc;
pub mod locale;
pub mod operation;
pub mod pasteboard;
pub mod plist;
pub mod regex;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod runloop;
pub mod system;
pub mod undo;
pub mod values;
pub mod wave1;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ObjectId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub enum NumberValue {
    Int(i64),
    UInt(u64),
    Double(f64),
    Bool(bool),
    Char(i8),
    UChar(u8),
    Short(i16),
    UShort(u16),
    LongLong(i64),
    ULongLong(u64),
    Float(f32),
}

impl NumberValue {
    /// The Objective-C type encoding NSNumber reports through
    /// objCType for this storage kind.
    pub fn objc_type(&self) -> &'static str {
        match self {
            Self::Int(_) => "i",
            Self::UInt(_) => "I",
            Self::Double(_) => "d",
            Self::Bool(_) => "c",
            Self::Char(_) => "c",
            Self::UChar(_) => "C",
            Self::Short(_) => "s",
            Self::UShort(_) => "S",
            Self::LongLong(_) => "q",
            Self::ULongLong(_) => "Q",
            Self::Float(_) => "f",
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Self::Bool(v) => *v,
            Self::Double(v) => *v != 0.0,
            Self::Float(v) => *v != 0.0,
            _ => self.as_i64() != 0,
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            Self::Int(v) => *v,
            Self::UInt(v) => *v as i64,
            Self::Double(v) => *v as i64,
            Self::Bool(v) => *v as i64,
            Self::Char(v) => *v as i64,
            Self::UChar(v) => *v as i64,
            Self::Short(v) => *v as i64,
            Self::UShort(v) => *v as i64,
            Self::LongLong(v) => *v,
            Self::ULongLong(v) => *v as i64,
            Self::Float(v) => *v as i64,
        }
    }

    pub fn as_u64(&self) -> u64 {
        match self {
            Self::Int(v) => *v as u64,
            Self::UInt(v) => *v,
            Self::Double(v) => *v as u64,
            Self::Bool(v) => *v as u64,
            Self::Char(v) => *v as u64,
            Self::UChar(v) => *v as u64,
            Self::Short(v) => *v as u64,
            Self::UShort(v) => *v as u64,
            Self::LongLong(v) => *v as u64,
            Self::ULongLong(v) => *v,
            Self::Float(v) => *v as u64,
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            Self::Int(v) => *v as f64,
            Self::UInt(v) => *v as f64,
            Self::Double(v) => *v,
            Self::Bool(v) => *v as i64 as f64,
            Self::Char(v) => *v as f64,
            Self::UChar(v) => *v as f64,
            Self::Short(v) => *v as f64,
            Self::UShort(v) => *v as f64,
            Self::LongLong(v) => *v as f64,
            Self::ULongLong(v) => *v as f64,
            Self::Float(v) => *v as f64,
        }
    }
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

/// NSNumber equality: numeric value, across storage kinds.
/// Integers compare exactly; anything involving a float or
/// double compares as f64 (as NSNumber does for mixed kinds).
pub(crate) fn numbers_equal(a: &NumberValue, b: &NumberValue) -> bool {
    let floaty = |n: &NumberValue| matches!(n, NumberValue::Double(_) | NumberValue::Float(_));
    if floaty(a) || floaty(b) {
        a.as_f64() == b.as_f64()
    } else {
        a.as_i64() == b.as_i64() && a.as_u64() == b.as_u64()
    }
}

/// NSNumber stringValue/description rendering.
pub(crate) fn number_string(n: &NumberValue) -> String {
    match n {
        NumberValue::Bool(v) => {
            if *v {
                "1".to_string()
            } else {
                "0".to_string()
            }
        }
        NumberValue::Double(v) => format_double(*v),
        NumberValue::Float(v) => format_double(*v as f64),
        _ => n.as_i64().to_string(),
    }
}

/// Double rendering as NSNumber uses it: shortest round-trip
/// decimal, with integral values printed without a fraction.
pub fn format_double(v: f64) -> String {
    if v.is_nan() {
        return "nan".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf".to_string() } else { "-inf".to_string() };
    }
    let s = format!("{v}");
    s
}

pub(crate) fn parse_url(s: &str) -> UrlParts {
    let (scheme, rest) = match s.find("://") {
        Some(i) => (Some(s[..i].to_string()), &s[i + 3..]),
        None => (None, s),
    };
    let (host, path) = match rest.find('/') {
        Some(i) => {
            let host = &rest[..i];
            let raw_path = &rest[i..];
            let path_end = raw_path
                .find(['?', '#'])
                .unwrap_or(raw_path.len());
            let path = &raw_path[..path_end];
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

/// One attribute run of an NSAttributedString: a UTF-16 range
/// and the NSDictionary of attributes over it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AttrRun {
    pub location: u64,
    pub length: u64,
    pub attributes: ObjectId,
}

/// NSParagraphStyle field set. Values are the documented
/// defaults of `+defaultParagraphStyle`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParagraphFields {
    pub alignment: i64,
    pub line_spacing: f64,
    pub paragraph_spacing: f64,
    pub paragraph_spacing_before: f64,
    pub first_line_head_indent: f64,
    pub head_indent: f64,
    pub tail_indent: f64,
    pub line_break_mode: i64,
    pub minimum_line_height: f64,
    pub maximum_line_height: f64,
    pub line_height_multiple: f64,
    pub hyphenation_factor: f32,
    pub default_tab_interval: f64,
    pub allows_default_tightening: bool,
    pub line_break_strategy: i64,
    pub tab_stops: Vec<f64>,
    pub base_writing_direction: i64,
    pub text_blocks: Vec<ObjectId>,
    pub text_lists: Vec<ObjectId>,
}

impl Default for ParagraphFields {
    fn default() -> Self {
        Self {
            alignment: 0,
            line_spacing: 0.0,
            paragraph_spacing: 0.0,
            paragraph_spacing_before: 0.0,
            first_line_head_indent: 0.0,
            head_indent: 0.0,
            tail_indent: 0.0,
            line_break_mode: 0,
            minimum_line_height: 0.0,
            maximum_line_height: 0.0,
            line_height_multiple: 0.0,
            hyphenation_factor: 0.0,
            default_tab_interval: 0.0,
            allows_default_tightening: false,
            line_break_strategy: 0,
            tab_stops: Vec::new(),
            base_writing_direction: -1,
            text_blocks: Vec::new(),
            text_lists: Vec::new(),
        }
    }
}

/// The payload an NSValue boxes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ValuePayload {
    Int(i64),
    UInt(u64),
    Double(f64),
    Bool(bool),
    Range(u64, u64),
    Point(f64, f64),
    Size(f64, f64),
    Rect(f64, f64, f64, f64),
    Transform([f64; 6]),
    Insets(f64, f64, f64, f64),
    Pointer(u64),
    NonretainedObject(u64),
    Bytes(Vec<u8>, String),
}

impl ValuePayload {
    pub fn objc_type(&self) -> &str {
        match self {
            Self::Int(_) => "q",
            Self::UInt(_) => "Q",
            Self::Double(_) => "d",
            Self::Bool(_) => "c",
            Self::Range(..) => "{_NSRange=QQ}",
            Self::Point(..) => "{CGPoint=dd}",
            Self::Size(..) => "{CGSize=dd}",
            Self::Rect(..) => "{CGRect={CGPoint=dd}{CGSize=dd}}",
            Self::Transform(_) => "{CGAffineTransform=dddddd}",
            Self::Insets(..) => "{UIEdgeInsets=dddd}",
            Self::Pointer(_) => "^v",
            Self::NonretainedObject(_) => "@",
            Self::Bytes(_, types) => types,
        }
    }

    /// The payload as raw little-endian bytes, as getValue:
    /// writes them.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut push_f64 = |v: f64| out.extend_from_slice(&v.to_le_bytes());
        match self {
            Self::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::UInt(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::Double(v) => push_f64(*v),
            Self::Bool(v) => out.push(u8::from(*v)),
            Self::Range(a, b) => {
                out.extend_from_slice(&a.to_le_bytes());
                out.extend_from_slice(&b.to_le_bytes());
            }
            Self::Point(a, b) | Self::Size(a, b) => {
                push_f64(*a);
                push_f64(*b);
            }
            Self::Rect(a, b, c, d) | Self::Insets(a, b, c, d) => {
                push_f64(*a);
                push_f64(*b);
                push_f64(*c);
                push_f64(*d);
            }
            Self::Transform(v) => {
                for x in v {
                    push_f64(*x);
                }
            }
            Self::Pointer(v) | Self::NonretainedObject(v) => {
                out.extend_from_slice(&v.to_le_bytes())
            }
            Self::Bytes(bytes, _) => out.extend_from_slice(bytes),
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
enum FoundationObject {
    /// A plain NSObject instance with no subclass state.
    PlainObject,
    String(String),
    MutableString(String),
    Number(NumberValue),
    Array(Vec<ObjectId>),
    MutableArray(Vec<ObjectId>),
    Dictionary {
        entries: Vec<(ObjectId, ObjectId)>,
        mutable: bool,
    },
    Date(f64),
    Url(UrlParts),
    Data(Vec<u8>),
    MutableData(Vec<u8>),
    Set(Vec<ObjectId>),
    MutableSet(Vec<ObjectId>),
    CountedSet(Vec<(ObjectId, usize)>),
    OrderedSet(Vec<ObjectId>),
    MutableOrderedSet(Vec<ObjectId>),
    Error {
        domain: String,
        code: i64,
        user_info: Option<ObjectId>,
    },
    Uuid(String),
    Value(ValuePayload),
    Null,
    IndexPath(Vec<i64>),
    IndexSet {
        ranges: Vec<(u64, u64)>,
        mutable: bool,
    },
    CharacterSet {
        ranges: Vec<(u32, u32)>,
        mutable: bool,
    },
    AttributedString {
        text: String,
        runs: Vec<AttrRun>,
        mutable: bool,
    },
    ParagraphStyle {
        fields: ParagraphFields,
        mutable: bool,
    },
    Cache {
        entries: Vec<(ObjectId, ObjectId, usize)>,
        count_limit: usize,
        total_cost_limit: usize,
        name: String,
        delegate: Option<ObjectId>,
    },
    UrlComponents(crate::wave1::UrlComponentsState),
    QueryItem {
        name: String,
        value: Option<String>,
    },
    DateComponents(crate::wave1::DateComponentsState),
    Calendar(crate::wave1::CalendarState),
    TimeZone {
        name: String,
    },
    Locale {
        identifier: String,
    },
    Formatter,
    DateFormatter(crate::wave1::DateFormatterState),
    NumberFormatter(crate::wave1::NumberFormatterState),
    ByteCountFormatter(crate::wave1::ByteCountFormatterState),
    MeasurementFormatter(crate::wave1::MeasurementFormatterState),
    ListFormatter {
        locale: Option<ObjectId>,
    },
    RelativeDateTimeFormatter(crate::wave1::RelativeDateTimeFormatterState),
    DateComponentsFormatter(crate::wave1::DateComponentsFormatterState),
    DateIntervalFormatter(crate::wave1::DateIntervalFormatterState),
    DateInterval {
        start: f64,
        duration: f64,
    },
    DecimalNumber(crate::values::NSDecimalNumber),
    DecimalNumberHandler(crate::values::NSDecimalNumberHandler),
    Regex(crate::wave1::RegexState),
    TextCheckingResult(crate::wave1::TextCheckingState),
    Predicate(crate::wave1::PredicateState),
    Expression(crate::wave1::ExpressionState),
    SortDescriptor {
        key: String,
        ascending: bool,
        selector: Option<String>,
    },
    Notification {
        name: String,
        object: Option<ObjectId>,
        user_info: Option<ObjectId>,
    },
    NotificationCenter(crate::wave1::NotificationCenterState),
    Timer(crate::wave1::TimerState),
    RunLoop(crate::wave1::RunLoopState),
    Operation(crate::wave1::OperationState),
    BlockOperation(crate::wave1::BlockOperationState),
    OperationQueue(crate::wave1::OperationQueueState),
    UndoManager(crate::wave1::UndoManagerState),
    Lock {
        count: u32,
        name: Option<String>,
        recursive: bool,
    },
    Condition {
        lock_count: u32,
        name: Option<String>,
    },
    ConditionLock {
        condition: i32,
        locked: bool,
        name: Option<String>,
    },
    MethodSignature {
        types: String,
    },
    Invocation(crate::wave1::InvocationState),
    KeyedArchiver(crate::wave1::ArchiverState),
    KeyedUnarchiver(crate::wave1::UnarchiverState),
    Coder(crate::wave1::CoderState),
    FileHandle(crate::wave1::FileHandleState),
    FileManager,
    Bundle(crate::wave1::BundleState),
    ProcessInfo,
    Progress(crate::wave1::ProgressState),
    UserActivity(crate::wave1::UserActivityState),
    ItemProvider(crate::wave1::ItemProviderState),
    Stream(crate::wave1::StreamState),
    HttpCookie(crate::wave1::HttpCookieState),
    HttpCookieStorage(crate::wave1::HttpCookieStorageState),
    UrlCache(crate::wave1::UrlCacheState),
    CachedUrlResponse(crate::wave1::CachedUrlResponseState),
    UrlCredential(crate::wave1::UrlCredentialState),
    UrlCredentialStorage(crate::wave1::UrlCredentialStorageState),
    UrlProtectionSpace(crate::wave1::UrlProtectionSpaceState),
    UrlAuthenticationChallenge(crate::wave1::UrlAuthenticationChallengeState),
    UrlRequest(crate::wave1::UrlRequestState),
    UrlResponse(crate::wave1::UrlResponseState),
    UrlSession(crate::wave1::UrlSessionState),
    UrlSessionConfiguration(crate::wave1::UrlSessionConfigurationState),
    UrlSessionTask(crate::wave1::UrlSessionTaskState),
    Measurement {
        value: f64,
        unit: ObjectId,
    },
    Unit {
        symbol: String,
        dimension: String,
        coefficient: f64,
        constant: f64,
    },
    Enumerator {
        items: Vec<ObjectId>,
        index: usize,
    },
    MapTable(crate::wave1::MapTableState),
    HashTable(crate::wave1::HashTableState),
    PointerArray(Vec<Option<ObjectId>>),
    XmlParser(crate::wave1::XmlParserState),
    UserDefaults {
        suite: String,
    },
    ValueTransformer {
        name: Option<String>,
    },
    AutoreleasePool {
        depth: usize,
    },
    Exception {
        name: String,
        reason: Option<String>,
        user_info: Option<ObjectId>,
    },
    Thread {
        name: Option<String>,
        dictionary: Option<ObjectId>,
        main: bool,
        cancelled: bool,
        finished: bool,
        executing: bool,
        target_addr: u64,
        target: Option<ObjectId>,
        selector: String,
        object: Option<ObjectId>,
        block: u64,
        stack_size: i64,
        priority: f64,
        quality_of_service: i64,
    },
    Port {
        name: Option<String>,
        host: Option<String>,
        valid: bool,
        delegate_addr: u64,
        mach_port: i64,
        kind: &'static str,
    },
    LinguisticTagger {
        schemes: Vec<String>,
        options: i64,
        string: Option<String>,
        orthography: Option<ObjectId>,
    },
    Orthography {
        dominant_script: String,
        language_map: Vec<(String, Vec<String>)>,
    },
    PersonNameComponents {
        given_name: Option<String>,
        family_name: Option<String>,
        middle_name: Option<String>,
        name_prefix: Option<String>,
        name_suffix: Option<String>,
        nickname: Option<String>,
        phonetic: Option<ObjectId>,
    },
    PersonNameFormatter {
        style: i64,
        phonetic: bool,
    },
    Iso8601Formatter {
        options: i64,
        time_zone: Option<ObjectId>,
    },
    EnergyFormatter {
        number_formatter: Option<ObjectId>,
        for_food: bool,
        unit_style: i64,
    },
    MassFormatter {
        number_formatter: Option<ObjectId>,
        for_person: bool,
        unit_style: i64,
    },
    LengthFormatter {
        number_formatter: Option<ObjectId>,
        for_person: bool,
        unit_style: i64,
    },
    Scanner(crate::wave1::ScannerState),
    DiffChange {
        change_type: i64,
        index: i64,
        object: ObjectId,
        associated_index: i64,
    },
    Diff {
        insertions: Vec<ObjectId>,
        removals: Vec<ObjectId>,
    },
    BundleResourceRequest {
        tags: Vec<ObjectId>,
        priority: f64,
        accessing: bool,
        progress: Option<ObjectId>,
    },
    FileVersion {
        url: ObjectId,
        resolved: bool,
    },
    FileAccessIntent {
        url: ObjectId,
        writing: bool,
        options: i64,
    },
    TaskMetrics(crate::wave1::TaskMetricsState),
    TransactionMetrics(crate::wave1::TransactionMetricsState),
    WebSocketMessage {
        kind: i64,
        data: Option<ObjectId>,
        string: Option<String>,
    },
    UrlProtocol {
        request: Option<ObjectId>,
        cached: Option<ObjectId>,
        client_addr: u64,
    },
    AssertionHandler,
    PointerFunctions {
        options: i64,
        functions: Vec<(String, u64)>,
        uses_weak_barriers: bool,
        uses_strong_barrier: bool,
        personality: i64,
        memory_type: i64,
    },
    TextTab {
        alignment: i64,
        location: f64,
        options: Option<ObjectId>,
    },
    TextBlock {
        values: Vec<(i64, f64, i64)>,
        widths: Vec<(i64, i64, f64, i64)>,
        background_color: Option<ObjectId>,
        border_colors: Vec<(i64, ObjectId)>,
    },
    TextList {
        marker_format: String,
        options: i64,
        starting_item_number: i64,
    },
    /// Recording proxy returned by
    /// -[NSUndoManager prepareWithInvocationTarget:].
    UndoProxy {
        manager: ObjectId,
        target: Option<ObjectId>,
        target_addr: u64,
    },
    /// Proxy returned by KVC mutable collection accessors.
    /// kind: 0 array, 1 set, 2 ordered set.
    KvcProxy {
        target: ObjectId,
        key: String,
        kind: i64,
    },
    /// Token returned by NSProcessInfo activity APIs.
    ActivityToken {
        id: u64,
    },
    /// An object outside the Foundation registry (a guest
    /// object or another framework's object) held by address.
    External {
        addr: u64,
        class: String,
    },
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
    /// A CGPoint (x, y).
    Point(f64, f64),
    /// A CGSize (width, height).
    Size(f64, f64),
    /// A CGRect (x, y, width, height).
    Rect(f64, f64, f64, f64),
    /// A CGAffineTransform (a, b, c, d, tx, ty).
    Transform([f64; 6]),
    /// A UIEdgeInsets (top, left, bottom, right).
    Insets(f64, f64, f64, f64),
    /// A raw guest address: a block, a target, or an object
    /// outside the Foundation registry.
    GuestAddr(u64),
    /// Raw bytes (NSData payloads crossing the bridge).
    Bytes(Vec<u8>),
    /// A C struct passed by value, as its little-endian
    /// bytes (NSOperatingSystemVersion, NSDecimal, ...).
    StructBytes(Vec<u8>),
    Null,
    /// A void method's return.
    Void,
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

    pub fn as_double(&self) -> Option<f64> {
        match self {
            Self::Double(v) => Some(*v),
            Self::Int(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            Self::Int(v) => Some(*v != 0),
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
    /// A failure an NSError reports: the bridge turns this
    /// into an NSError object for `error:` out-parameters.
    Cocoa {
        domain: String,
        code: i64,
        description: String,
    },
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
            Self::Cocoa {
                domain,
                code,
                description,
            } => write!(f, "{domain} error {code}: {description}"),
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

/// Superclass of a Foundation class, by the public headers.
/// Classes outside the table are NSObject subclasses.
fn is_mutable_counterpart(receiver_class: &str, defining_class: &str) -> bool {
    matches!(
        (receiver_class, defining_class),
        ("NSMutableString", "NSString")
            | ("NSMutableArray", "NSArray")
            | ("NSMutableDictionary", "NSDictionary")
            | ("NSMutableSet", "NSSet")
            | ("NSMutableData", "NSData")
            | ("NSMutableAttributedString", "NSAttributedString")
            | ("NSMutableParagraphStyle", "NSParagraphStyle")
            | ("NSMutableIndexSet", "NSIndexSet")
            | ("NSMutableCharacterSet", "NSCharacterSet")
            | ("NSMutableOrderedSet", "NSOrderedSet")
            | ("NSMutableURLRequest", "NSURLRequest")
    )
}

pub fn foundation_superclass(name: &str) -> Option<&'static str> {
    Some(match name {
        "NSObject" => return None,
        "NSMutableString" => "NSString",
        "NSDecimalNumber" => "NSNumber",
        "NSNumber" => "NSValue",
        "NSMutableArray" => "NSArray",
        "NSMutableDictionary" => "NSDictionary",
        "NSMutableSet" => "NSSet",
        "NSCountedSet" => "NSMutableSet",
        "NSMutableOrderedSet" => "NSOrderedSet",
        "NSMutableData" => "NSData",
        "NSMutableIndexSet" => "NSIndexSet",
        "NSMutableCharacterSet" => "NSCharacterSet",
        "NSMutableAttributedString" => "NSAttributedString",
        "NSMutableParagraphStyle" => "NSParagraphStyle",
        "NSCompoundPredicate" => "NSPredicate",
        "NSComparisonPredicate" => "NSPredicate",
        "NSBlockOperation" => "NSOperation",
        "NSRecursiveLock" => "NSObject",
        "NSKeyedArchiver" => "NSArchiver",
        "NSKeyedUnarchiver" => "NSUnarchiver",
        "NSDateFormatter" => "NSFormatter",
        "NSNumberFormatter" => "NSFormatter",
        "NSByteCountFormatter" => "NSFormatter",
        "NSMeasurementFormatter" => "NSFormatter",
        "NSListFormatter" => "NSFormatter",
        "NSRelativeDateTimeFormatter" => "NSFormatter",
        "NSDateComponentsFormatter" => "NSFormatter",
        "NSDateIntervalFormatter" => "NSFormatter",
        "NSHTTPURLResponse" => "NSURLResponse",
        "NSMutableURLRequest" => "NSURLRequest",
        "NSURLSessionDataTask" => "NSURLSessionTask",
        "NSURLSessionDownloadTask" => "NSURLSessionTask",
        "NSURLSessionUploadTask" => "NSURLSessionDataTask",
        "NSURLSessionStreamTask" => "NSURLSessionTask",
        "NSURLSessionWebSocketTask" => "NSURLSessionTask",
        "NSInputStream" => "NSStream",
        "NSOutputStream" => "NSStream",
        "NSUnitConverterLinear" => "NSUnitConverter",
        "NSDimension" => "NSUnit",
        "NSArchiver" => "NSCoder",
        "NSUnarchiver" => "NSCoder",
        "NSDirectoryEnumerator" => "NSEnumerator",
        "NSISO8601DateFormatter" => "NSFormatter",
        "NSPersonNameComponentsFormatter" => "NSFormatter",
        "NSEnergyFormatter" => "NSFormatter",
        "NSMassFormatter" => "NSFormatter",
        "NSLengthFormatter" => "NSFormatter",
        "NSMachPort" => "NSPort",
        "NSMessagePort" => "NSPort",
        "NSMachPortNameServer" => "NSPortNameServer",
        "NSMessagePortNameServer" => "NSPortNameServer",
        "NSDistributedNotificationCenter" => "NSNotificationCenter",
        "NSUnitLength" | "NSUnitAngle" | "NSUnitArea" | "NSUnitDuration" | "NSUnitMass"
        | "NSUnitTemperature" | "NSUnitVolume" | "NSUnitSpeed" | "NSUnitEnergy"
        | "NSUnitPower" | "NSUnitPressure" | "NSUnitElectricCharge"
        | "NSUnitElectricCurrent" | "NSUnitElectricPotentialDifference"
        | "NSUnitElectricResistance" | "NSUnitFrequency" | "NSUnitIlluminance"
        | "NSUnitInformationStorage" | "NSUnitAcceleration" | "NSUnitConcentrationMass"
        | "NSUnitDispersion" | "NSUnitFuelEfficiency" => "NSDimension",
        _ => "NSObject",
    })
}

/// True when `actual` is `class` or a subclass of it in the
/// Foundation hierarchy.
pub fn is_subclass_of(actual: &str, class: &str) -> bool {
    let mut current = Some(actual);
    for _ in 0..32 {
        let Some(name) = current else { return false };
        if name == class {
            return true;
        }
        current = foundation_superclass(name);
    }
    false
}

/// The Foundation runtime: object registry plus the Objective-C
/// class and selector registrations for the implemented classes.
pub struct FoundationRuntime {
    pub objc: ObjCRuntime,
    objects: HashMap<ObjectId, FoundationObject>,
    next_id: u64,
    /// Singleton objects by role: "notificationCenter",
    /// "runLoop", "mainRunLoop", "processInfo", "fileManager",
    /// "mainBundle", "null", "cookieStorage", "urlCache",
    /// "credentialStorage", "operationQueue.main".
    pub(crate) singletons: HashMap<&'static str, ObjectId>,
    /// Host directory guest sandbox paths resolve under.
    pub(crate) sandbox_root: std::path::PathBuf,
    /// The app bundle's file table (relative path to bytes),
    /// filled by the bridge at launch.
    pub(crate) bundle_name: String,
    pub(crate) bundle_files: HashMap<String, Vec<u8>>,
    pub(crate) bundle_info: Option<ObjectId>,
    pub(crate) process_arguments: Vec<String>,
    pub(crate) process_environment: HashMap<String, String>,
    /// Test clock override for NSDate/NSTimer/NSRunLoop.
    pub(crate) now_override: Option<f64>,
    pub(crate) kvo: Vec<crate::wave1::KvoEntry>,
    pub(crate) scheduled_performs: Vec<crate::wave1::ScheduledPerform>,
    /// KVO changes waiting for bridge delivery.
    pub(crate) pending_kvo: Vec<crate::wave1::PendingKvo>,
    /// performSelector requests waiting for bridge delivery.
    pub(crate) pending_performs: Vec<crate::wave1::PendingPerform>,
    /// Notifications waiting for bridge delivery to guest
    /// observers.
    pub(crate) pending_notifications: Vec<crate::wave1::PendingNotification>,
    /// Timers waiting for bridge delivery (target/selector
    /// and block timers).
    pub(crate) pending_timers: Vec<crate::wave1::PendingTimer>,
    /// XML parser delegate events waiting for bridge delivery.
    pub(crate) pending_xml_events: Vec<crate::wave1::PendingXmlEvent>,
    /// Block invocations waiting for bridge execution:
    /// (block address, integer arguments).
    pub(crate) pending_blocks: Vec<crate::wave1::PendingBlock>,
    pub(crate) current_progress: Option<ObjectId>,
    pub(crate) start_time: f64,
    /// NSUserDefaults persistent domains by suite name.
    pub(crate) defaults_stores: HashMap<String, Vec<(String, ObjectId)>>,
    /// NSUserDefaults registration domain.
    pub(crate) defaults_registration: Vec<(String, ObjectId)>,
    /// NSURL resource values set by the app, by URL string.
    pub(crate) url_resource_values: HashMap<String, Vec<(String, ObjectId)>>,
    /// Registered NSValueTransformers by name.
    pub(crate) value_transformers: Vec<(String, ObjectId)>,
    /// Fast-enumeration mutation counters by collection.
    pub(crate) mutation_counters: HashMap<ObjectId, u64>,
    pub(crate) next_activity_id: u64,
    /// Guest NSURLProtocol subclasses registered by address.
    pub(crate) registered_protocol_classes: Vec<u64>,
    /// The default time zone name (setDefaultTimeZone:).
    pub(crate) default_time_zone: Option<String>,
    /// The shared NSURLCache override (setSharedURLCache:).
    pub(crate) shared_url_cache: Option<ObjectId>,
    /// Fields harvested from guest objects' encodeWithCoder:,
    /// by the object's foundation id, for archiving.
    pub(crate) archived_fields: Vec<(ObjectId, Vec<(String, crate::wave1::ArchivedField)>)>,
    /// Guest-class objects produced by unarchiving, waiting
    /// for the bridge to allocate the guest instance and call
    /// initWithCoder:.
    pub(crate) pending_unarchives: Vec<(ObjectId, Vec<(String, crate::wave1::ArchivedField)>)>,
    /// NSProgress becomeCurrent stack.
    pub(crate) progress_stack: Vec<ObjectId>,
    /// Next NSURLSessionTask identifier.
    pub(crate) next_task_id: u64,
    pub(crate) default_archiver_class_names: Vec<(String, String)>,
    pub(crate) default_unarchiver_class_map: Vec<(String, String)>,
    pub(crate) external_objects: Vec<(u64, ObjectId)>,
    pub(crate) dependent_keys:
        std::collections::HashMap<(String, String), Vec<String>>,
    pub(crate) default_decimal_behavior: Option<ObjectId>,
    pub(crate) attr_string_backing: std::collections::HashMap<ObjectId, ObjectId>,
}

impl FoundationRuntime {
    pub fn new() -> Self {
        let start_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let mut runtime = Self {
            objc: ObjCRuntime::new(),
            objects: HashMap::new(),
            next_id: 1,
            singletons: HashMap::new(),
            sandbox_root: std::env::temp_dir().join("ios-runtime-sandbox"),
            bundle_name: "App".to_string(),
            bundle_files: HashMap::new(),
            bundle_info: None,
            process_arguments: vec!["iOSRuntime".to_string()],
            process_environment: HashMap::new(),
            now_override: None,
            kvo: Vec::new(),
            scheduled_performs: Vec::new(),
            pending_kvo: Vec::new(),
            pending_performs: Vec::new(),
            pending_notifications: Vec::new(),
            pending_timers: Vec::new(),
            pending_xml_events: Vec::new(),
            pending_blocks: Vec::new(),
            current_progress: None,
            start_time,
            defaults_stores: HashMap::new(),
            defaults_registration: Vec::new(),
            url_resource_values: HashMap::new(),
            value_transformers: Vec::new(),
            mutation_counters: HashMap::new(),
            next_activity_id: 1,
            registered_protocol_classes: Vec::new(),
            default_time_zone: None,
            shared_url_cache: None,
            archived_fields: Vec::new(),
            pending_unarchives: Vec::new(),
            progress_stack: Vec::new(),
            next_task_id: 1,
            default_archiver_class_names: Vec::new(),
            default_unarchiver_class_map: Vec::new(),
            external_objects: Vec::new(),
            dependent_keys: std::collections::HashMap::new(),
            default_decimal_behavior: None,
            attr_string_backing: std::collections::HashMap::new(),
        };
        runtime.register_classes();
        runtime
    }

    /// Point guest sandbox paths at a host directory.
    pub fn set_sandbox_root(&mut self, root: std::path::PathBuf) {
        self.sandbox_root = root;
    }

    /// Install the app bundle's files (relative paths such as
    /// "Info.plist" and "Localizable.strings").
    pub fn set_bundle(&mut self, name: String, files: HashMap<String, Vec<u8>>) {
        self.bundle_name = name;
        self.bundle_files = files;
        self.bundle_info = None;
    }

    pub fn set_process_info(
        &mut self,
        arguments: Vec<String>,
        environment: HashMap<String, String>,
    ) {
        self.process_arguments = arguments;
        self.process_environment = environment;
    }

    /// Pin the clock (tests); None restores the wall clock.
    pub fn set_now_override(&mut self, now: Option<f64>) {
        self.now_override = now;
    }

    pub fn now(&self) -> f64 {
        self.now_override.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0)
        })
    }

    fn register_classes(&mut self) {
        let classes = crate::wave1::all_classes();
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
    pub fn object_class_name(&self, id: ObjectId) -> Result<String, FoundationError> {
        self.class_name_of(id)
    }

    pub fn class_name_of(&self, id: ObjectId) -> Result<String, FoundationError> {
        Ok(match self.get(id)? {
            FoundationObject::PlainObject => "NSObject".to_string(),
            FoundationObject::String(_) => "NSString".to_string(),
            FoundationObject::MutableString(_) => "NSMutableString".to_string(),
            FoundationObject::Number(_) => "NSNumber".to_string(),
            FoundationObject::Array(_) => "NSArray".to_string(),
            FoundationObject::MutableArray(_) => "NSMutableArray".to_string(),
            FoundationObject::Dictionary { mutable, .. } => {
                if *mutable {
                    "NSMutableDictionary".to_string()
                } else {
                    "NSDictionary".to_string()
                }
            }
            FoundationObject::Date(_) => "NSDate".to_string(),
            FoundationObject::Url(_) => "NSURL".to_string(),
            FoundationObject::Data(_) => "NSData".to_string(),
            FoundationObject::MutableData(_) => "NSMutableData".to_string(),
            FoundationObject::Set(_) => "NSSet".to_string(),
            FoundationObject::MutableSet(_) => "NSMutableSet".to_string(),
            FoundationObject::CountedSet(_) => "NSCountedSet".to_string(),
            FoundationObject::OrderedSet(_) => "NSOrderedSet".to_string(),
            FoundationObject::MutableOrderedSet(_) => "NSMutableOrderedSet".to_string(),
            FoundationObject::Error { .. } => "NSError".to_string(),
            FoundationObject::Uuid(_) => "NSUUID".to_string(),
            FoundationObject::Value(_) => "NSValue".to_string(),
            FoundationObject::Null => "NSNull".to_string(),
            FoundationObject::IndexPath(_) => "NSIndexPath".to_string(),
            FoundationObject::IndexSet { mutable, .. } => {
                if *mutable {
                    "NSMutableIndexSet".to_string()
                } else {
                    "NSIndexSet".to_string()
                }
            }
            FoundationObject::CharacterSet { mutable, .. } => {
                if *mutable {
                    "NSMutableCharacterSet".to_string()
                } else {
                    "NSCharacterSet".to_string()
                }
            }
            FoundationObject::AttributedString { mutable, .. } => {
                if *mutable {
                    "NSMutableAttributedString".to_string()
                } else {
                    "NSAttributedString".to_string()
                }
            }
            FoundationObject::ParagraphStyle { mutable, .. } => {
                if *mutable {
                    "NSMutableParagraphStyle".to_string()
                } else {
                    "NSParagraphStyle".to_string()
                }
            }
            FoundationObject::Cache { .. } => "NSCache".to_string(),
            FoundationObject::UrlComponents(_) => "NSURLComponents".to_string(),
            FoundationObject::QueryItem { .. } => "NSURLQueryItem".to_string(),
            FoundationObject::DateComponents(_) => "NSDateComponents".to_string(),
            FoundationObject::Calendar(_) => "NSCalendar".to_string(),
            FoundationObject::TimeZone { .. } => "NSTimeZone".to_string(),
            FoundationObject::Locale { .. } => "NSLocale".to_string(),
            FoundationObject::Formatter => "NSFormatter".to_string(),
            FoundationObject::DateFormatter(_) => "NSDateFormatter".to_string(),
            FoundationObject::NumberFormatter(_) => "NSNumberFormatter".to_string(),
            FoundationObject::ByteCountFormatter(_) => "NSByteCountFormatter".to_string(),
            FoundationObject::MeasurementFormatter(_) => "NSMeasurementFormatter".to_string(),
            FoundationObject::ListFormatter { .. } => "NSListFormatter".to_string(),
            FoundationObject::RelativeDateTimeFormatter(_) => {
                "NSRelativeDateTimeFormatter".to_string()
            }
            FoundationObject::DateComponentsFormatter(_) => {
                "NSDateComponentsFormatter".to_string()
            }
            FoundationObject::DateIntervalFormatter(_) => "NSDateIntervalFormatter".to_string(),
            FoundationObject::DateInterval { .. } => "NSDateInterval".to_string(),
            FoundationObject::DecimalNumber(_) => "NSDecimalNumber".to_string(),
            FoundationObject::DecimalNumberHandler(_) => "NSDecimalNumberHandler".to_string(),
            FoundationObject::Regex(_) => "NSRegularExpression".to_string(),
            FoundationObject::TextCheckingResult(_) => "NSTextCheckingResult".to_string(),
            FoundationObject::Predicate(state) => state.class_name().to_string(),
            FoundationObject::Expression(_) => "NSExpression".to_string(),
            FoundationObject::SortDescriptor { .. } => "NSSortDescriptor".to_string(),
            FoundationObject::Notification { .. } => "NSNotification".to_string(),
            FoundationObject::NotificationCenter(_) => "NSNotificationCenter".to_string(),
            FoundationObject::Timer(_) => "NSTimer".to_string(),
            FoundationObject::RunLoop(_) => "NSRunLoop".to_string(),
            FoundationObject::Operation(_) => "NSOperation".to_string(),
            FoundationObject::BlockOperation(_) => "NSBlockOperation".to_string(),
            FoundationObject::OperationQueue(_) => "NSOperationQueue".to_string(),
            FoundationObject::UndoManager(_) => "NSUndoManager".to_string(),
            FoundationObject::Lock { recursive, .. } => {
                if *recursive {
                    "NSRecursiveLock".to_string()
                } else {
                    "NSLock".to_string()
                }
            }
            FoundationObject::Condition { .. } => "NSCondition".to_string(),
            FoundationObject::ConditionLock { .. } => "NSConditionLock".to_string(),
            FoundationObject::MethodSignature { .. } => "NSMethodSignature".to_string(),
            FoundationObject::Invocation(_) => "NSInvocation".to_string(),
            FoundationObject::KeyedArchiver(_) => "NSKeyedArchiver".to_string(),
            FoundationObject::KeyedUnarchiver(_) => "NSKeyedUnarchiver".to_string(),
            FoundationObject::Coder(_) => "NSCoder".to_string(),
            FoundationObject::FileHandle(_) => "NSFileHandle".to_string(),
            FoundationObject::FileManager => "NSFileManager".to_string(),
            FoundationObject::Bundle(_) => "NSBundle".to_string(),
            FoundationObject::ProcessInfo => "NSProcessInfo".to_string(),
            FoundationObject::Progress(_) => "NSProgress".to_string(),
            FoundationObject::UserActivity(_) => "NSUserActivity".to_string(),
            FoundationObject::ItemProvider(_) => "NSItemProvider".to_string(),
            FoundationObject::Stream(state) => state.class_name().to_string(),
            FoundationObject::HttpCookie(_) => "NSHTTPCookie".to_string(),
            FoundationObject::HttpCookieStorage(_) => "NSHTTPCookieStorage".to_string(),
            FoundationObject::UrlCache(_) => "NSURLCache".to_string(),
            FoundationObject::CachedUrlResponse(_) => "NSCachedURLResponse".to_string(),
            FoundationObject::UrlCredential(_) => "NSURLCredential".to_string(),
            FoundationObject::UrlCredentialStorage(_) => "NSURLCredentialStorage".to_string(),
            FoundationObject::UrlProtectionSpace(_) => "NSURLProtectionSpace".to_string(),
            FoundationObject::UrlAuthenticationChallenge(_) => {
                "NSURLAuthenticationChallenge".to_string()
            }
            FoundationObject::UrlRequest(state) => {
                if state.mutable {
                    "NSMutableURLRequest".to_string()
                } else {
                    "NSURLRequest".to_string()
                }
            }
            FoundationObject::UrlResponse(state) => {
                if state.http {
                    "NSHTTPURLResponse".to_string()
                } else {
                    "NSURLResponse".to_string()
                }
            }
            FoundationObject::UrlSession(_) => "NSURLSession".to_string(),
            FoundationObject::UrlSessionConfiguration(_) => {
                "NSURLSessionConfiguration".to_string()
            }
            FoundationObject::UrlSessionTask(state) => state.class_name().to_string(),
            FoundationObject::Measurement { .. } => "NSMeasurement".to_string(),
            FoundationObject::Unit { dimension, .. } => dimension.clone(),
            FoundationObject::Enumerator { .. } => "NSEnumerator".to_string(),
            FoundationObject::MapTable(_) => "NSMapTable".to_string(),
            FoundationObject::HashTable(_) => "NSHashTable".to_string(),
            FoundationObject::PointerArray(_) => "NSPointerArray".to_string(),
            FoundationObject::XmlParser(_) => "NSXMLParser".to_string(),
            FoundationObject::UserDefaults { .. } => "NSUserDefaults".to_string(),
            FoundationObject::ValueTransformer { .. } => "NSValueTransformer".to_string(),
            FoundationObject::AutoreleasePool { .. } => "NSAutoreleasePool".to_string(),
            FoundationObject::Exception { .. } => "NSException".to_string(),
            FoundationObject::Thread { .. } => "NSThread".to_string(),
            FoundationObject::Port { kind, .. } => kind.to_string(),
            FoundationObject::LinguisticTagger { .. } => "NSLinguisticTagger".to_string(),
            FoundationObject::Orthography { .. } => "NSOrthography".to_string(),
            FoundationObject::PersonNameComponents { .. } => {
                "NSPersonNameComponents".to_string()
            }
            FoundationObject::PersonNameFormatter { .. } => {
                "NSPersonNameComponentsFormatter".to_string()
            }
            FoundationObject::Iso8601Formatter { .. } => "NSISO8601DateFormatter".to_string(),
            FoundationObject::EnergyFormatter { .. } => "NSEnergyFormatter".to_string(),
            FoundationObject::MassFormatter { .. } => "NSMassFormatter".to_string(),
            FoundationObject::LengthFormatter { .. } => "NSLengthFormatter".to_string(),
            FoundationObject::Scanner(_) => "NSScanner".to_string(),
            FoundationObject::DiffChange { .. } => "NSOrderedCollectionChange".to_string(),
            FoundationObject::Diff { .. } => "NSOrderedCollectionDifference".to_string(),
            FoundationObject::BundleResourceRequest { .. } => {
                "NSBundleResourceRequest".to_string()
            }
            FoundationObject::FileVersion { .. } => "NSFileVersion".to_string(),
            FoundationObject::FileAccessIntent { .. } => "NSFileAccessIntent".to_string(),
            FoundationObject::TaskMetrics(_) => "NSURLSessionTaskMetrics".to_string(),
            FoundationObject::TransactionMetrics(_) => {
                "NSURLSessionTaskTransactionMetrics".to_string()
            }
            FoundationObject::WebSocketMessage { .. } => {
                "NSURLSessionWebSocketMessage".to_string()
            }
            FoundationObject::UrlProtocol { .. } => "NSURLProtocol".to_string(),
            FoundationObject::AssertionHandler => "NSAssertionHandler".to_string(),
            FoundationObject::PointerFunctions { .. } => "NSPointerFunctions".to_string(),
            FoundationObject::TextTab { .. } => "NSTextTab".to_string(),
            FoundationObject::TextBlock { .. } => "NSTextBlock".to_string(),
            FoundationObject::TextList { .. } => "NSTextList".to_string(),
            FoundationObject::UndoProxy { .. } => "NSUndoManagerProxy".to_string(),
            FoundationObject::KvcProxy { .. } => "NSKVCProxy".to_string(),
            FoundationObject::ActivityToken { .. } => "NSObject".to_string(),
            FoundationObject::External { class, .. } => class.clone(),
        })
    }

    /// The guest address an External object stands for.
    pub fn external_addr(&self, id: ObjectId) -> Option<u64> {
        match self.objects.get(&id) {
            Some(FoundationObject::External { addr, .. }) => Some(*addr),
            _ => None,
        }
    }

    /// Register (or fetch) the External stand-in for a guest
    /// address outside the Foundation registry.
    pub fn external(&mut self, addr: u64, class: &str) -> ObjectId {
        for (id, object) in &self.objects {
            if let FoundationObject::External { addr: a, .. } = object {
                if *a == addr {
                    return *id;
                }
            }
        }
        self.alloc(FoundationObject::External {
            addr,
            class: class.to_string(),
        })
    }

    /// Create an NSString.
    pub fn nsstring(&mut self, s: &str) -> ObjectId {
        self.alloc(FoundationObject::String(s.to_string()))
    }

    /// The UTF-8 contents of an NSString or NSMutableString, or
    /// None for other types.
    /// Serialize NSUserDefaults persistent domains to a
    /// line format the bridge persists in the app sandbox:
    /// suite, key, type tag, escaped value. Strings, numbers,
    /// booleans, and arrays of strings round-trip; other
    /// value types are skipped.
    /// All persistent-domain entries as (suite, key, id),
    /// for bridge-side materialization of guest values.
    pub fn defaults_entries(&self) -> Vec<(String, String, ObjectId)> {
        let mut out = Vec::new();
        for (suite, store) in &self.defaults_stores {
            for (key, id) in store {
                out.push((suite.clone(), key.clone(), *id));
            }
        }
        out
    }

    /// Replace one persistent-domain value (materialized
    /// guest values become foundation values here).
    pub fn set_default_value(&mut self, suite: &str, key: &str, id: ObjectId) {
        let store = self.defaults_stores.entry(suite.to_string()).or_default();
        if let Some(slot) = store.iter_mut().find(|(k, _)| k == key) {
            slot.1 = id;
        } else {
            store.push((key.to_string(), id));
        }
    }

    /// A foundation NSArray of foundation NSStrings.
    pub fn make_string_array(&mut self, items: &[String]) -> ObjectId {
        let ids: Vec<ObjectId> = items
            .iter()
            .map(|item| self.alloc(FoundationObject::String(item.clone())))
            .collect();
        self.alloc(FoundationObject::Array(ids))
    }

    pub fn export_defaults(&self) -> String {
        fn esc(v: &str) -> String {
            v.replace('\\', "\\\\")
                .replace('\t', "\\t")
                .replace('\n', "\\n")
                .replace('\u{1f}', "\\u001f")
        }
        let mut out = String::new();
        let mut suites: Vec<&String> = self.defaults_stores.keys().collect();
        suites.sort();
        for suite in suites {
            for (key, id) in &self.defaults_stores[suite] {
                let (tag, value) = match self.objects.get(id) {
                    Some(FoundationObject::String(v))
                    | Some(FoundationObject::MutableString(v)) => ("s", esc(v)),
                    Some(FoundationObject::Number(n)) => match n {
                        NumberValue::Bool(b) => ("b", if *b { "1".into() } else { "0".into() }),
                        NumberValue::Int(i) => ("i", i.to_string()),
                        NumberValue::UInt(u) => ("i", u.to_string()),
                        NumberValue::Double(d) => ("f", d.to_string()),
                        NumberValue::Float(f) => ("f", f.to_string()),
                        other => ("i", format!("{}", other.as_i64())),
                    },
                    Some(FoundationObject::Array(items))
                    | Some(FoundationObject::MutableArray(items)) => {
                        let parts: Vec<String> = items
                            .iter()
                            .filter_map(|item| self.nsstring_value(*item))
                            .map(|v| esc(&v))
                            .collect();
                        ("a", parts.join("\u{1f}"))
                    }
                    _ => continue,
                };
                out.push_str(&format!("{}\t{}\t{}\t{}\n", esc(suite), esc(key), tag, value));
            }
        }
        out
    }

    /// Load NSUserDefaults persistent domains written by
    /// `export_defaults`.
    pub fn import_defaults(&mut self, text: &str) {
        fn unesc(v: &str) -> String {
            let mut out = String::new();
            let mut chars = v.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some('t') => out.push('\t'),
                        Some('n') => out.push('\n'),
                        Some('u') => {
                            let hex: String = chars.by_ref().take(4).collect();
                            if let Ok(n) = u32::from_str_radix(&hex, 16) {
                                if let Some(ch) = char::from_u32(n) {
                                    out.push(ch);
                                }
                            }
                        }
                        Some(other) => out.push(other),
                        None => out.push('\\'),
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        for line in text.lines() {
            let fields: Vec<&str> = line.splitn(4, '\t').collect();
            if fields.len() != 4 {
                continue;
            }
            let suite = unesc(fields[0]);
            let key = unesc(fields[1]);
            let id = match fields[2] {
                "s" => self.alloc(FoundationObject::String(unesc(fields[3]))),
                "b" => self.alloc(FoundationObject::Number(NumberValue::Bool(fields[3] == "1"))),
                "i" => match fields[3].parse::<i64>() {
                    Ok(v) => self.alloc(FoundationObject::Number(NumberValue::Int(v))),
                    Err(_) => continue,
                },
                "f" => match fields[3].parse::<f64>() {
                    Ok(v) => self.alloc(FoundationObject::Number(NumberValue::Double(v))),
                    Err(_) => continue,
                },
                "a" => {
                    let items: Vec<ObjectId> = if fields[3].is_empty() {
                        Vec::new()
                    } else {
                        fields[3]
                            .split('\u{1f}')
                            .map(|v| self.alloc(FoundationObject::String(unesc(v))))
                            .collect()
                    };
                    self.alloc(FoundationObject::Array(items))
                }
                _ => continue,
            };
            let store = self.defaults_stores.entry(suite).or_default();
            store.retain(|(k, _)| *k != key);
            store.push((key, id));
        }
    }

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
            FoundationObject::Number(v) => Ok(v.as_i64()),
            FoundationObject::DecimalNumber(d) => Ok(d.double_value() as i64),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSNumber",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsnumber_double_value(&self, id: ObjectId) -> Result<f64, FoundationError> {
        match self.get(id)? {
            FoundationObject::Number(v) => Ok(v.as_f64()),
            FoundationObject::DecimalNumber(d) => Ok(d.double_value()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSNumber",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    pub fn nsnumber_value(&self, id: ObjectId) -> Option<NumberValue> {
        match self.objects.get(&id) {
            Some(FoundationObject::Number(v)) => Some(v.clone()),
            Some(FoundationObject::DecimalNumber(d)) => {
                Some(NumberValue::Double(d.double_value()))
            }
            _ => None,
        }
    }

    /// Create an NSArray from object handles.
    pub fn nsarray(&mut self, items: &[ObjectId]) -> ObjectId {
        self.alloc(FoundationObject::Array(items.to_vec()))
    }

    /// The shared NSNull instance.
    pub fn nsnull(&mut self) -> ObjectId {
        if let Some(id) = self.singletons.get("null") {
            return *id;
        }
        let id = self.alloc(FoundationObject::Null);
        self.singletons.insert("null", id);
        id
    }

    /// Set a value in a mutable dictionary.
    pub fn nsmutabledictionary_set_object_for_key(
        &mut self,
        dict: ObjectId,
        object: ObjectId,
        key: ObjectId,
    ) -> Result<(), FoundationError> {
        let mut entries = match self.get(dict)? {
            FoundationObject::Dictionary { entries, mutable: true } => entries.clone(),
            FoundationObject::Dictionary { mutable: false, .. } => {
                return Err(FoundationError::TypeMismatch {
                    expected: "NSMutableDictionary",
                    value: "NSDictionary".to_string(),
                })
            }
            _ => {
                return Err(FoundationError::TypeMismatch {
                    expected: "NSMutableDictionary",
                    value: format!("{:?}", self.get(dict)?),
                })
            }
        };
        match entries.iter_mut().find(|(k, _)| self.objects_equal(*k, key)) {
            Some(slot) => slot.1 = object,
            None => entries.push((key, object)),
        }
        if let Some(FoundationObject::Dictionary { entries: e, .. }) = self.objects.get_mut(&dict) {
            *e = entries;
        }
        Ok(())
    }

    /// Remove a key from a mutable dictionary.
    pub fn nsmutabledictionary_remove_object_for_key(
        &mut self,
        dict: ObjectId,
        key: ObjectId,
    ) -> Result<(), FoundationError> {
        let mut entries = match self.get(dict)? {
            FoundationObject::Dictionary { entries, mutable: true } => entries.clone(),
            FoundationObject::Dictionary { mutable: false, .. } => {
                return Err(FoundationError::TypeMismatch {
                    expected: "NSMutableDictionary",
                    value: "NSDictionary".to_string(),
                })
            }
            _ => {
                return Err(FoundationError::TypeMismatch {
                    expected: "NSMutableDictionary",
                    value: format!("{:?}", self.get(dict)?),
                })
            }
        };
        entries.retain(|(k, _)| !self.objects_equal(*k, key));
        if let Some(FoundationObject::Dictionary { entries: e, .. }) = self.objects.get_mut(&dict) {
            *e = entries;
        }
        Ok(())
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

    /// Create an NSDictionary from (key, value) pairs. Keys
    /// match by value equality, as NSDictionary keys do.
    pub fn nsdictionary(&mut self, pairs: &[(ObjectId, ObjectId)]) -> Result<ObjectId, FoundationError> {
        let id = self.alloc(FoundationObject::Dictionary {
            entries: Vec::new(),
            mutable: false,
        });
        for (key, value) in pairs {
            self.nsdictionary_set(id, *key, *value)?;
        }
        Ok(id)
    }

    pub fn nsmutable_dictionary(&mut self) -> ObjectId {
        self.alloc(FoundationObject::Dictionary {
            entries: Vec::new(),
            mutable: true,
        })
    }

    pub fn nsdictionary_count(&self, id: ObjectId) -> Result<usize, FoundationError> {
        match self.get(id)? {
            FoundationObject::Dictionary { entries, .. } => Ok(entries.len()),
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
        match self.get(id)? {
            FoundationObject::Dictionary { entries, .. } => {
                for (k, v) in entries {
                    if self.objects_equal(*k, key) {
                        return Ok(Some(*v));
                    }
                }
                Ok(None)
            }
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
        // Find an equal key first (needs &self), then mutate.
        let existing = match self.get(id)? {
            FoundationObject::Dictionary { entries, .. } => entries
                .iter()
                .position(|(k, _)| self.objects_equal(*k, key)),
            _ => {
                return Err(FoundationError::TypeMismatch {
                    expected: "NSDictionary",
                    value: "not a dictionary".to_string(),
                })
            }
        };
        match self.get_mut(id)? {
            FoundationObject::Dictionary { entries, .. } => {
                match existing {
                    Some(index) => entries[index].1 = value,
                    None => entries.push((key, value)),
                }
                Ok(())
            }
            _ => unreachable!(),
        }
    }

    pub fn nsdictionary_entries(
        &self,
        id: ObjectId,
    ) -> Result<Vec<(ObjectId, ObjectId)>, FoundationError> {
        match self.get(id)? {
            FoundationObject::Dictionary { entries, .. } => Ok(entries.clone()),
            _ => Err(FoundationError::TypeMismatch {
                expected: "NSDictionary",
                value: format!("{:?}", self.get(id)?),
            }),
        }
    }

    /// Create an NSData from bytes.
    pub fn nsdata(&mut self, bytes: &[u8]) -> ObjectId {
        self.alloc(FoundationObject::Data(bytes.to_vec()))
    }

    /// Create an NSMutableData from bytes.
    pub fn nsmutable_data(&mut self, bytes: &[u8]) -> ObjectId {
        self.alloc(FoundationObject::MutableData(bytes.to_vec()))
    }

    /// The bytes of an NSData or NSMutableData.
    pub fn nsdata_bytes(&self, id: ObjectId) -> Option<Vec<u8>> {
        match self.objects.get(&id) {
            Some(FoundationObject::Data(b)) => Some(b.clone()),
            Some(FoundationObject::MutableData(b)) => Some(b.clone()),
            _ => None,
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

    /// Value equality as isEqual: defines it for the value
    /// classes; identity for everything else. Collections
    /// compare element-wise.
    pub fn objects_equal(&self, a: ObjectId, b: ObjectId) -> bool {
        self.objects_equal_depth(a, b, 0)
    }

    fn objects_equal_depth(&self, a: ObjectId, b: ObjectId, depth: usize) -> bool {
        if a == b {
            return true;
        }
        if depth > 32 {
            return false;
        }
        let (Some(x), Some(y)) = (self.objects.get(&a), self.objects.get(&b)) else {
            return false;
        };
        use FoundationObject as O;
        match (x, y) {
            (O::String(s), O::String(t))
            | (O::String(s), O::MutableString(t))
            | (O::MutableString(s), O::String(t))
            | (O::MutableString(s), O::MutableString(t)) => s == t,
            (O::Number(n), O::Number(m)) => numbers_equal(n, m),
            (O::DecimalNumber(d), O::DecimalNumber(e)) => {
                d.compare(e) == std::cmp::Ordering::Equal
            }
            (O::Number(n), O::DecimalNumber(d)) | (O::DecimalNumber(d), O::Number(n)) => {
                n.as_f64() == d.double_value()
            }
            (O::Array(v), O::Array(w))
            | (O::Array(v), O::MutableArray(w))
            | (O::MutableArray(v), O::Array(w))
            | (O::MutableArray(v), O::MutableArray(w)) => {
                v.len() == w.len()
                    && v.iter()
                        .zip(w.iter())
                        .all(|(p, q)| self.objects_equal_depth(*p, *q, depth + 1))
            }
            (O::Dictionary { entries: v, .. }, O::Dictionary { entries: w, .. }) => {
                v.len() == w.len()
                    && v.iter().all(|(k, val)| {
                        w.iter().any(|(k2, v2)| {
                            self.objects_equal_depth(*k, *k2, depth + 1)
                                && self.objects_equal_depth(*val, *v2, depth + 1)
                        })
                    })
            }
            (O::Date(t), O::Date(u)) => t == u,
            (O::Url(p), O::Url(q)) => p.string == q.string,
            (O::Data(v), O::Data(w))
            | (O::Data(v), O::MutableData(w))
            | (O::MutableData(v), O::Data(w))
            | (O::MutableData(v), O::MutableData(w)) => v == w,
            (O::Set(v), O::Set(w))
            | (O::Set(v), O::MutableSet(w))
            | (O::MutableSet(v), O::Set(w))
            | (O::MutableSet(v), O::MutableSet(w)) => {
                v.len() == w.len()
                    && v.iter()
                        .all(|p| w.iter().any(|q| self.objects_equal_depth(*p, *q, depth + 1)))
            }
            (O::OrderedSet(v), O::OrderedSet(w))
            | (O::OrderedSet(v), O::MutableOrderedSet(w))
            | (O::MutableOrderedSet(v), O::OrderedSet(w))
            | (O::MutableOrderedSet(v), O::MutableOrderedSet(w)) => {
                v.len() == w.len()
                    && v.iter()
                        .zip(w.iter())
                        .all(|(p, q)| self.objects_equal_depth(*p, *q, depth + 1))
            }
            (O::Uuid(s), O::Uuid(t)) => s == t,
            (O::Value(p), O::Value(q)) => p == q,
            (O::Null, O::Null) => true,
            (O::IndexPath(v), O::IndexPath(w)) => v == w,
            (
                O::IndexSet { ranges: v, .. },
                O::IndexSet { ranges: w, .. },
            ) => v == w,
            (
                O::CharacterSet { ranges: v, .. },
                O::CharacterSet { ranges: w, .. },
            ) => v == w,
            (
                O::AttributedString {
                    text: s, runs: r, ..
                },
                O::AttributedString {
                    text: t, runs: u, ..
                },
            ) => {
                s == t
                    && r.len() == u.len()
                    && r.iter().zip(u.iter()).all(|(p, q)| {
                        p.location == q.location
                            && p.length == q.length
                            && self.objects_equal_depth(p.attributes, q.attributes, depth + 1)
                    })
            }
            (
                O::Error {
                    domain: d,
                    code: c,
                    user_info: u,
                },
                O::Error {
                    domain: e,
                    code: f,
                    user_info: v,
                },
            ) => {
                d == e
                    && c == f
                    && match (u, v) {
                        (None, None) => true,
                        (Some(p), Some(q)) => self.objects_equal_depth(*p, *q, depth + 1),
                        _ => false,
                    }
            }
            (O::External { addr: p, .. }, O::External { addr: q, .. }) => p == q,
            (
                O::Measurement {
                    value: v,
                    unit: u,
                },
                O::Measurement {
                    value: w,
                    unit: x,
                },
            ) => {
                self.objects_equal_depth(*u, *x, depth + 1) && v == w
            }
            _ => false,
        }
    }

    /// A hash consistent with objects_equal, as hash defines
    /// it for the value classes; identity otherwise.
    pub fn object_hash(&self, id: ObjectId) -> u64 {
        fn fnv(bytes: &[u8]) -> u64 {
            let mut hash: u64 = 0xcbf29ce484222325;
            for byte in bytes {
                hash ^= *byte as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
            hash
        }
        use FoundationObject as O;
        match self.objects.get(&id) {
            Some(O::String(s)) | Some(O::MutableString(s)) => fnv(s.as_bytes()),
            Some(O::Number(n)) => {
                // Equal numbers hash equal across storage kinds:
                // hash the f64 value when it is integral-safe.
                let d = n.as_f64();
                if d == d.trunc() && d.abs() < 9.007_199_254_740_992e15 {
                    fnv(&(d as i64).to_le_bytes())
                } else {
                    fnv(&d.to_bits().to_le_bytes())
                }
            }
            Some(O::DecimalNumber(d)) => fnv(&d.double_value().to_bits().to_le_bytes()),
            Some(O::Data(v)) | Some(O::MutableData(v)) => fnv(v),
            Some(O::Date(t)) => fnv(&t.to_bits().to_le_bytes()),
            Some(O::Url(p)) => fnv(p.string.as_bytes()),
            Some(O::Uuid(s)) => fnv(s.as_bytes()),
            Some(O::IndexPath(v)) => {
                let mut bytes = Vec::new();
                for index in v {
                    bytes.extend_from_slice(&index.to_le_bytes());
                }
                fnv(&bytes)
            }
            Some(O::Array(v)) | Some(O::MutableArray(v)) => {
                // NSArray hash is its count.
                v.len() as u64
            }
            Some(O::Dictionary { entries, .. }) => entries.len() as u64,
            Some(O::Set(v)) | Some(O::MutableSet(v)) => v.len() as u64,
            Some(O::Value(p)) => fnv(&p.bytes()),
            Some(O::External { addr, .. }) => *addr,
            _ => id.0,
        }
    }

    /// The description string of an object, as -description
    /// produces it: strings describe as themselves, collections
    /// in the plist-style layout, others as <Class: 0xADDR> is
    /// left to the bridge (it knows the guest address); here a
    /// class-only form is used for non-value objects.
    pub fn object_description(&self, id: ObjectId) -> String {
        self.description_depth(id, 0)
    }

    fn description_depth(&self, id: ObjectId, depth: usize) -> String {
        use FoundationObject as O;
        let Some(object) = self.objects.get(&id) else {
            return "(null)".to_string();
        };
        match object {
            O::String(s) | O::MutableString(s) => s.clone(),
            O::Number(n) => number_string(n),
            O::DecimalNumber(d) => d.to_string(),
            O::Array(v) | O::MutableArray(v) => {
                if depth > 8 {
                    return "(...)".to_string();
                }
                let items: Vec<String> = v
                    .iter()
                    .map(|item| self.description_depth(*item, depth + 1))
                    .collect();
                format!("({})", items.join(", "))
            }
            O::Dictionary { entries, .. } => {
                if depth > 8 {
                    return "{...}".to_string();
                }
                let mut parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| {
                        format!(
                            "{} = {};",
                            self.description_depth(*k, depth + 1),
                            self.description_depth(*v, depth + 1)
                        )
                    })
                    .collect();
                parts.sort();
                format!("{{{}}}", parts.join(" "))
            }
            O::Set(v) | O::MutableSet(v) => {
                if depth > 8 {
                    return "{(...)}".to_string();
                }
                let items: Vec<String> = v
                    .iter()
                    .map(|item| self.description_depth(*item, depth + 1))
                    .collect();
                format!("{{({})}}", items.join(", "))
            }
            O::OrderedSet(v) | O::MutableOrderedSet(v) => {
                if depth > 8 {
                    return "{(...)}".to_string();
                }
                let items: Vec<String> = v
                    .iter()
                    .map(|item| self.description_depth(*item, depth + 1))
                    .collect();
                format!("{{({})}}", items.join(", "))
            }
            O::Date(t) => crate::wave1::date_description(*t),
            O::Url(p) => p.string.clone(),
            O::Data(v) | O::MutableData(v) => {
                let hex: Vec<String> = v.iter().map(|b| format!("{b:02x}")).collect();
                let mut out = String::from("<");
                for (i, chunk) in hex.chunks(4).enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(&chunk.join(""));
                }
                out.push('>');
                out
            }
            O::Uuid(s) => s.clone(),
            O::Null => "<null>".to_string(),
            O::Error { domain, code, .. } => {
                format!("Error Domain={domain} Code={code}")
            }
            O::AttributedString { text, .. } => text.clone(),
            O::IndexPath(v) => {
                let parts: Vec<String> = v.iter().map(|i| i.to_string()).collect();
                format!("<NSIndexPath: {}>", parts.join(" "))
            }
            O::Value(p) => format!("<NSValue: {}>", p.objc_type()),
            O::External { addr, class } => format!("<{class}: 0x{addr:x}>"),
            other => {
                let class = self
                    .class_name_of(id)
                    .unwrap_or_else(|_| "NSObject".to_string());
                let _ = other;
                format!("<{class}: 0x{:x}>", id.0)
            }
        }
    }

    /// Copy an object as copy/mutableCopy do: value classes
    /// copy their contents; everything else retains (returns
    /// the same handle), matching NSObject's default for
    /// classes that do not implement NSCopying is an exception
    /// on iOS, but the bridge treats copy of a non-copying
    /// object as retain rather than aborting the guest.
    pub fn copy_object(
        &mut self,
        id: ObjectId,
        mutable: bool,
    ) -> Result<ObjectId, FoundationError> {
        use FoundationObject as O;
        let object = self.get(id)?.clone();
        Ok(match object {
            O::String(s) => {
                if mutable {
                    self.alloc(O::MutableString(s))
                } else {
                    self.alloc(O::String(s))
                }
            }
            O::MutableString(s) => {
                if mutable {
                    self.alloc(O::MutableString(s))
                } else {
                    self.alloc(O::String(s))
                }
            }
            O::Array(v) | O::MutableArray(v) => {
                if mutable {
                    self.alloc(O::MutableArray(v))
                } else {
                    self.alloc(O::Array(v))
                }
            }
            O::Dictionary { entries, .. } => self.alloc(O::Dictionary {
                entries,
                mutable,
            }),
            O::Data(v) | O::MutableData(v) => {
                if mutable {
                    self.alloc(O::MutableData(v))
                } else {
                    self.alloc(O::Data(v))
                }
            }
            O::Set(v) | O::MutableSet(v) => {
                if mutable {
                    self.alloc(O::MutableSet(v))
                } else {
                    self.alloc(O::Set(v))
                }
            }
            O::CountedSet(v) => self.alloc(O::CountedSet(v)),
            O::OrderedSet(v) | O::MutableOrderedSet(v) => {
                if mutable {
                    self.alloc(O::MutableOrderedSet(v))
                } else {
                    self.alloc(O::OrderedSet(v))
                }
            }
            O::IndexSet { ranges, .. } => self.alloc(O::IndexSet {
                ranges,
                mutable,
            }),
            O::CharacterSet { ranges, .. } => self.alloc(O::CharacterSet {
                ranges,
                mutable,
            }),
            O::AttributedString { text, runs, .. } => self.alloc(O::AttributedString {
                text,
                runs,
                mutable,
            }),
            O::ParagraphStyle { fields, .. } => self.alloc(O::ParagraphStyle {
                fields,
                mutable,
            }),
            O::Number(_) | O::DecimalNumber(_) | O::Date(_) | O::Url(_) | O::Uuid(_)
            | O::Value(_) | O::Null | O::IndexPath(_) | O::Error { .. } => id,
            _ => id,
        })
    }

    /// Render an NSString format string, consuming the varargs
    /// in order. Supports %d %i %u %ld %lu %lld %f %.Nf %g %e %@
    /// %s %c %%. A %@ object renders as its description.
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
                            out.push_str(&self.object_description(*id));
                        }
                        FoundationValue::Int(n) => out.push_str(&n.to_string()),
                        FoundationValue::Double(d) => out.push_str(&d.to_string()),
                        FoundationValue::Bool(b) => out.push_str(&b.to_string()),
                        FoundationValue::Range { location, length } => {
                            out.push_str(&format!("{{{location}, {length}}}"));
                        }
                        FoundationValue::GuestAddr(addr) => {
                            out.push_str(&format!("<0x{addr:x}>"));
                        }
                        FoundationValue::Bytes(bytes) => {
                            out.push_str(&format!("<{} bytes>", bytes.len()));
                        }
                        FoundationValue::Null => out.push_str("(null)"),
                        FoundationValue::Point(x, y) => {
                            out.push_str(&format!("{{{x}, {y}}}"));
                        }
                        FoundationValue::Size(w, h) => {
                            out.push_str(&format!("{{{w}, {h}}}"));
                        }
                        FoundationValue::Rect(x, y, w, h) => {
                            out.push_str(&format!("{{{{{x}, {y}}}, {{{w}, {h}}}}}"));
                        }
                        FoundationValue::Transform(t) => {
                            out.push_str(&format!(
                                "[{}, {}, {}, {}, {}, {}]",
                                t[0], t[1], t[2], t[3], t[4], t[5]
                            ));
                        }
                        FoundationValue::Insets(t, l, b, r) => {
                            out.push_str(&format!("{{{t}, {l}, {b}, {r}}}"));
                        }
                        FoundationValue::Void => out.push_str("(null)"),
                        FoundationValue::StructBytes(bytes) => {
                            out.push_str(&format!("<struct {} bytes>", bytes.len()));
                        }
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

    /// The class in `class`'s superclass chain that declares
    /// `selector`, or None when no class in the chain does.
    fn defining_class(&self, class: &str, selector: &str) -> Option<String> {
        let sel_id = self.objc.selector_id(selector)?;
        let mut current = Some(class.to_string());
        for _ in 0..32 {
            let name = current?;
            if let Some(class_id) = self.objc.class_id(&name) {
                if self.objc.lookup_method(class_id, sel_id).is_some() {
                    return Some(name);
                }
            }
            current = foundation_superclass(&name).map(|s| s.to_string());
        }
        None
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
        // The undo recording proxy answers every selector by
        // registering it with its undo manager.
        if let Some(crate::FoundationObject::UndoProxy { manager, target, .. }) =
            self.objects.get(&receiver).cloned()
        {
            if let Some(target) = target {
                let object = match args.first() {
                    Some(FoundationValue::Object(id)) => Some(*id),
                    _ => None,
                };
                self.register_undo(manager, target, selector.to_string(), object);
            }
            return Ok(FoundationValue::Null);
        }
        // The authentication challenge sender is a protocol
        // object with no registered class; route it directly.
        if let Some(crate::FoundationObject::External { class, .. }) =
            self.objects.get(&receiver)
        {
            if class == "NSURLAuthenticationChallengeSender" {
                return self.sender_send_message(selector, receiver, args);
            }
        }
        // Resolve the defining class by walking the superclass
        // chain, as objc_msgSend does: a subclass receiver
        // answers its superclass's methods. The walk starts
        // at the receiver's actual class, so an
        // NSMutableString receiver finds NSMutableString
        // methods even when the caller named NSString.
        if self.objc.class_id(class).is_none() {
            return Err(FoundationError::UnknownClass(class.to_string()));
        }
        let actual = self.class_name_of(receiver)?;
        let walk_start = if self.objc.class_id(&actual).is_some() {
            actual.as_str()
        } else {
            class
        };
        // Some Foundation variants cover a subclass pair
        // (NSEnumerator/NSDirectoryEnumerator): the actual
        // class name is the superclass, so fall back to the
        // caller's class when the actual walk finds nothing.
        let defining = self
            .defining_class(walk_start, selector)
            .or_else(|| self.defining_class(class, selector))
            .ok_or(FoundationError::NoMethod {
                class: class.to_string(),
                selector: selector.to_string(),
            })?;
        let caller_class = class;
        let class = defining.as_str();
        // Subclass receivers are valid: an NSMutableArray
        // answers NSArray methods, and so on down the
        // Foundation hierarchy. A variant-collapsed
        // receiver (actual is the caller's superclass) is
        // valid when the caller class answers the method.
        let receiver_ok = is_subclass_of(&actual, class)
            || (is_subclass_of(caller_class, class) && is_subclass_of(caller_class, &actual));
        if !receiver_ok {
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
                // Expanded variadic values format here; a single
                // argument is the bridge's pre-formatted string.
                let text = if args.len() > 1 {
                    self.format_string(&fmt, &args[1..])?
                } else {
                    fmt
                };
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
            _ => self.wave1_send_message(class, selector, receiver, args),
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
        if self.objc.class_id(class).is_none() {
            return Err(FoundationError::UnknownClass(class.to_string()));
        }
        let defining = self.defining_class(class, selector).ok_or(
            FoundationError::NoMethod {
                class: class.to_string(),
                selector: selector.to_string(),
            },
        )?;
        // Class-cluster constructors allocate the receiver
        // class: [NSMutableString stringWithString:] returns
        // an NSMutableString even though NSString defines
        // the method. Dispatch as the defining class, then
        // convert an object result to the mutable variant.
        let receiver_class = class.to_string();
        let class = defining.as_str();
        let result = match (class, selector) {
            ("NSString", "stringWithFormat:") => {
                let fmt_obj = self.object_arg(args.first().ok_or(FoundationError::InvalidArgument {
                    call: "stringWithFormat:",
                    value: "missing format".to_string(),
                })?)?;
                let fmt = self.nsstring_value(fmt_obj).unwrap_or_default();
                let text = if args.len() > 1 {
                    self.format_string(&fmt, &args[1..])?
                } else {
                    fmt
                };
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
                let text = if args.len() > 1 {
                    self.format_string(&fmt, &args[1..])?
                } else {
                    fmt
                };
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
            _ => self.wave1_send_class_message(class, selector, args),
        };
        let result = result?;
        if receiver_class != class {
            if let FoundationValue::Object(id) = result {
                if receiver_class == "NSCountedSet" && class == "NSSet" {
                    let items = self.bridge_set_items(id);
                    let counted: Vec<(ObjectId, usize)> =
                        items.into_iter().map(|item| (item, 1)).collect();
                    return Ok(FoundationValue::Object(
                        self.alloc(FoundationObject::CountedSet(counted)),
                    ));
                }
                if is_mutable_counterpart(&receiver_class, class) {
                    if let Ok(mutable_id) = self.copy_object(id, true) {
                        return Ok(FoundationValue::Object(mutable_id));
                    }
                }
            }
        }
        Ok(result)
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


    fn tz_name(rt: &mut FoundationRuntime, selector: &str) -> String {
        let zone = rt
            .send_class_message("NSTimeZone", selector, &[])
            .unwrap()
            .as_object()
            .unwrap();
        let name = rt
            .send_message("NSTimeZone", "name", zone, &[])
            .unwrap()
            .as_object()
            .unwrap();
        rt.nsstring_value(name).unwrap()
    }

    #[test]
    fn system_and_default_time_zones_are_split() {
        let _guard = crate::locale::TZ_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("IOS_RUNTIME_TIME_ZONE").ok();
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "Asia/Kolkata");
        let mut rt = FoundationRuntime::new();
        rt.send_class_message("NSTimeZone", "resetSystemTimeZone", &[])
            .unwrap();
        assert_eq!(tz_name(&mut rt, "systemTimeZone"), "Asia/Kolkata");
        assert_eq!(tz_name(&mut rt, "localTimeZone"), "Asia/Kolkata");
        assert_eq!(tz_name(&mut rt, "defaultTimeZone"), "Asia/Kolkata");
        // setDefaultTimeZone: moves default and local, not system.
        let berlin_name = rt.nsstring("Europe/Berlin");
        let berlin = rt
            .send_class_message(
                "NSTimeZone",
                "timeZoneWithName:",
                &[FoundationValue::Object(berlin_name)],
            )
            .unwrap()
            .as_object()
            .unwrap();
        rt.send_class_message(
            "NSTimeZone",
            "setDefaultTimeZone:",
            &[FoundationValue::Object(berlin)],
        )
        .unwrap();
        assert_eq!(tz_name(&mut rt, "defaultTimeZone"), "Europe/Berlin");
        assert_eq!(tz_name(&mut rt, "localTimeZone"), "Europe/Berlin");
        assert_eq!(tz_name(&mut rt, "systemTimeZone"), "Asia/Kolkata");
        // resetSystemTimeZone picks up a changed host zone and
        // leaves the default alone.
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "Australia/Sydney");
        rt.send_class_message("NSTimeZone", "resetSystemTimeZone", &[])
            .unwrap();
        assert_eq!(tz_name(&mut rt, "systemTimeZone"), "Australia/Sydney");
        assert_eq!(tz_name(&mut rt, "defaultTimeZone"), "Europe/Berlin");
        // A bad host name keeps the previous system zone.
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "../etc/passwd");
        rt.send_class_message("NSTimeZone", "resetSystemTimeZone", &[])
            .unwrap();
        assert_eq!(tz_name(&mut rt, "systemTimeZone"), "Australia/Sydney");
        match saved {
            Some(v) => std::env::set_var("IOS_RUNTIME_TIME_ZONE", v),
            None => std::env::remove_var("IOS_RUNTIME_TIME_ZONE"),
        }
        crate::locale::NSTimeZone::reset_system_time_zone();
    }

    #[test]
    fn formatter_and_calendar_default_to_system_zone() {
        let _guard = crate::locale::TZ_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("IOS_RUNTIME_TIME_ZONE").ok();
        std::env::set_var("IOS_RUNTIME_TIME_ZONE", "Asia/Kolkata");
        crate::locale::NSTimeZone::reset_system_time_zone();
        let mut rt = FoundationRuntime::new();
        let formatter = rt.alloc_default("NSDateFormatter").unwrap();
        let zone = rt
            .send_message("NSDateFormatter", "timeZone", formatter, &[])
            .unwrap()
            .as_object()
            .unwrap();
        let name = rt
            .send_message("NSTimeZone", "name", zone, &[])
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsstring_value(name).unwrap(), "Asia/Kolkata");
        let calendar = rt
            .send_class_message("NSCalendar", "currentCalendar", &[])
            .unwrap()
            .as_object()
            .unwrap();
        let zone = rt
            .send_message("NSCalendar", "timeZone", calendar, &[])
            .unwrap()
            .as_object()
            .unwrap();
        let name = rt
            .send_message("NSTimeZone", "name", zone, &[])
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(rt.nsstring_value(name).unwrap(), "Asia/Kolkata");
        match saved {
            Some(v) => std::env::set_var("IOS_RUNTIME_TIME_ZONE", v),
            None => std::env::remove_var("IOS_RUNTIME_TIME_ZONE"),
        }
        crate::locale::NSTimeZone::reset_system_time_zone();
    }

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
        let dict = rt.nsmutable_dictionary();
        rt.send_message(
            "NSMutableDictionary",
            "setObject:forKey:",
            dict,
            &[
                FoundationValue::Object(value),
                FoundationValue::Object(key),
            ],
        )
        .unwrap();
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
            "NSMutableDictionary",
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
            Err(FoundationError::NoMethod { .. })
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

    // --- Wave 1 dispatch tests ---

    fn obj(v: FoundationValue) -> ObjectId {
        match v {
            FoundationValue::Object(id) => id,
            other => panic!("expected object, got {other:?}"),
        }
    }

    fn int(v: FoundationValue) -> i64 {
        match v {
            FoundationValue::Int(n) => n,
            other => panic!("expected int, got {other:?}"),
        }
    }

    fn send(
        rt: &mut FoundationRuntime,
        class: &str,
        selector: &str,
        receiver: ObjectId,
        args: &[FoundationValue],
    ) -> FoundationValue {
        rt.send_message(class, selector, receiver, args)
            .unwrap_or_else(|e| panic!("{class} {selector}: {e}"))
    }

    fn send_class(
        rt: &mut FoundationRuntime,
        class: &str,
        selector: &str,
        args: &[FoundationValue],
    ) -> FoundationValue {
        rt.send_class_message(class, selector, args)
            .unwrap_or_else(|e| panic!("{class} {selector}: {e}"))
    }

    fn text(rt: &FoundationRuntime, id: ObjectId) -> String {
        rt.string_value(id).unwrap_or_default()
    }

    fn strval(rt: &FoundationRuntime, value: FoundationValue) -> String {
        match value {
            FoundationValue::String(s) => s,
            FoundationValue::Object(id) => text(rt, id),
            other => panic!("expected string value, got {other:?}"),
        }
    }

    #[test]
    fn wave1_nsstring_surface() {
        let mut rt = FoundationRuntime::new();
        let s = rt.nsstring("Hello, World");
        assert_eq!(int(send(&mut rt, "NSString", "length", s, &[])), 12);
        let upper = obj(send(&mut rt, "NSString", "uppercaseString", s, &[]));
        assert_eq!(text(&rt, upper), "HELLO, WORLD");
        let world = rt.nsstring("World");
        let range = send(&mut rt, "NSString", "rangeOfString:", s, &[FoundationValue::Object(world)]);
        assert!(matches!(range, FoundationValue::Range { location: 7, length: 5 }));
        let comma = rt.nsstring(", ");
        let parts = obj(send(&mut rt, "NSString", "componentsSeparatedByString:", s, &[FoundationValue::Object(comma)]));
        assert_eq!(rt.bridge_array_items(parts).len(), 2);
        let there = rt.nsstring("There");
        let replaced = obj(send(
            &mut rt,
            "NSString",
            "stringByReplacingOccurrencesOfString:withString:",
            s,
            &[FoundationValue::Object(world), FoundationValue::Object(there)],
        ));
        assert_eq!(text(&rt, replaced), "Hello, There");
        let emoji = rt.nsstring("a\u{1F600}b");
        assert_eq!(int(send(&mut rt, "NSString", "length", emoji, &[])), 4);
        let path = rt.nsstring("/a/b/file.txt");
        let last = obj(send(&mut rt, "NSString", "lastPathComponent", path, &[]));
        assert_eq!(text(&rt, last), "file.txt");
        let no_ext = obj(send(&mut rt, "NSString", "stringByDeletingPathExtension", path, &[]));
        assert_eq!(text(&rt, no_ext), "/a/b/file");
        let data = obj(send(&mut rt, "NSString", "dataUsingEncoding:", s, &[FoundationValue::Int(4)]));
        assert_eq!(rt.data_value(data).unwrap(), b"Hello, World".to_vec());
        let hell = rt.nsstring("Hell");
        let prefix = send(&mut rt, "NSString", "hasPrefix:", s, &[FoundationValue::Object(hell)]);
        assert!(matches!(prefix, FoundationValue::Bool(true)));
    }

    #[test]
    fn wave1_class_cluster_constructors_keep_receiver_class() {
        let mut rt = FoundationRuntime::new();
        // [NSMutableString stringWithString:] must produce an
        // NSMutableString even though NSString defines the
        // method; the calculator's resultText depends on it.
        let zero = rt.nsstring("0");
        let mutable = obj(send_class(
            &mut rt,
            "NSMutableString",
            "stringWithString:",
            &[FoundationValue::Object(zero)],
        ));
        assert_eq!(rt.class_name_of(mutable).unwrap(), "NSMutableString");
        let seven = rt.nsstring("7");
        let _ = send(
            &mut rt,
            "NSMutableString",
            "appendString:",
            mutable,
            &[FoundationValue::Object(seven)],
        );
        assert_eq!(text(&rt, mutable), "07");
        // Instance dispatch walks from the receiver's actual
        // class: appendString: resolves even when the caller
        // names NSString.
        let eight = rt.nsstring("8");
        let _ = send(
            &mut rt,
            "NSString",
            "appendString:",
            mutable,
            &[FoundationValue::Object(eight)],
        );
        assert_eq!(text(&rt, mutable), "078");
        // [NSMutableArray arrayWithObject:] is mutable.
        let array = obj(send_class(
            &mut rt,
            "NSMutableArray",
            "arrayWithObject:",
            &[FoundationValue::Object(zero)],
        ));
        assert_eq!(rt.class_name_of(array).unwrap(), "NSMutableArray");
        let _ = send(
            &mut rt,
            "NSMutableArray",
            "addObject:",
            array,
            &[FoundationValue::Object(zero)],
        );
        assert_eq!(int(send(&mut rt, "NSArray", "count", array, &[])), 2);
    }

    #[test]
    fn wave1_format_selectors_format_expanded_args() {
        let mut rt = FoundationRuntime::new();
        // appendFormat: with expanded variadic values formats
        // them; appending the format string literally was the
        // calculator stage 7 defect ("0%d" reads back as "0").
        let zero = rt.nsstring("0");
        let mutable = obj(send_class(
            &mut rt,
            "NSMutableString",
            "stringWithString:",
            &[FoundationValue::Object(zero)],
        ));
        let fmt = rt.nsstring("%d");
        let _ = send(
            &mut rt,
            "NSMutableString",
            "appendFormat:",
            mutable,
            &[FoundationValue::Object(fmt), FoundationValue::Int(7)],
        );
        assert_eq!(text(&rt, mutable), "07");
        // A single argument is the bridge's pre-formatted
        // string and appends literally.
        let pct = rt.nsstring("100%");
        let _ = send(
            &mut rt,
            "NSMutableString",
            "appendFormat:",
            mutable,
            &[FoundationValue::Object(pct)],
        );
        assert_eq!(text(&rt, mutable), "07100%");
        // stringWithFormat: and stringByAppendingFormat: format
        // expanded values the same way.
        let pair_fmt = rt.nsstring("%@=%d");
        let key = rt.nsstring("n");
        let made = obj(send_class(
            &mut rt,
            "NSString",
            "stringWithFormat:",
            &[
                FoundationValue::Object(pair_fmt),
                FoundationValue::Object(key),
                FoundationValue::Int(42),
            ],
        ));
        assert_eq!(text(&rt, made), "n=42");
        let appended = obj(send(
            &mut rt,
            "NSString",
            "stringByAppendingFormat:",
            made,
            &[FoundationValue::Object(fmt), FoundationValue::Int(3)],
        ));
        assert_eq!(text(&rt, appended), "n=423");
    }

    #[test]
    fn wave1_nsnumber_and_decimal() {
        let mut rt = FoundationRuntime::new();
        let a = obj(send_class(&mut rt, "NSNumber", "numberWithDouble:", &[FoundationValue::Double(2.5)]));
        let b = obj(send_class(&mut rt, "NSNumber", "numberWithInt:", &[FoundationValue::Int(3)]));
        let cmp = send(&mut rt, "NSNumber", "compare:", a, &[FoundationValue::Object(b)]);
        assert_eq!(int(cmp), -1);
        let one_twenty = rt.nsstring("1.20");
        let d1 = obj(send_class(&mut rt, "NSDecimalNumber", "decimalNumberWithString:", &[FoundationValue::Object(one_twenty)]));
        let two_thirty = rt.nsstring("2.30");
        let d2 = obj(send_class(&mut rt, "NSDecimalNumber", "decimalNumberWithString:", &[FoundationValue::Object(two_thirty)]));
        let sum = obj(send(&mut rt, "NSDecimalNumber", "decimalNumberByAdding:", d1, &[FoundationValue::Object(d2)]));
        let sum_text = obj(send(&mut rt, "NSDecimalNumber", "stringValue", sum, &[]));
        assert_eq!(text(&rt, sum_text), "3.5");
        let zero = obj(send_class(&mut rt, "NSDecimalNumber", "zero", &[]));
        let divided = rt.send_message("NSDecimalNumber", "decimalNumberByDividingBy:", d1, &[FoundationValue::Object(zero)]);
        assert!(matches!(
            divided,
            Err(FoundationError::Cocoa { ref domain, .. }) if domain == "NSDecimalNumberDivideByZeroException"
        ));
    }

    #[test]
    fn wave1_collections_predicates() {
        let mut rt = FoundationRuntime::new();
        let n3 = rt.nsnumber_int(3);
        let n1 = rt.nsnumber_int(1);
        let n2 = rt.nsnumber_int(2);
        let numbers = rt.nsarray(&[n3, n1, n2]);
        let sorted = obj(send(&mut rt, "NSArray", "sortedArrayUsingSelector:", numbers, &[FoundationValue::String("compare:".to_string())]));
        let items = rt.bridge_array_items(sorted);
        assert_eq!(rt.nsnumber_int_value(items[0]).unwrap(), 1);
        assert_eq!(rt.nsnumber_int_value(items[2]).unwrap(), 3);
        let format = rt.nsstring("SELF > 1");
        let predicate = obj(send_class(&mut rt, "NSPredicate", "predicateWithFormat:", &[FoundationValue::Object(format)]));
        let filtered = obj(send(&mut rt, "NSArray", "filteredArrayUsingPredicate:", numbers, &[FoundationValue::Object(predicate)]));
        assert_eq!(rt.bridge_array_items(filtered).len(), 2);
        let v1 = rt.nsstring("v1");
        let k1 = rt.nsstring("k1");
        let v2 = rt.nsstring("v2");
        let k2 = rt.nsstring("k2");
        let dict = obj(send_class(
            &mut rt,
            "NSDictionary",
            "dictionaryWithObjectsAndKeys:",
            &[
                FoundationValue::Object(v1),
                FoundationValue::Object(k1),
                FoundationValue::Object(v2),
                FoundationValue::Object(k2),
            ],
        ));
        assert_eq!(int(send(&mut rt, "NSDictionary", "count", dict, &[])), 2);
        let value = obj(send(&mut rt, "NSDictionary", "objectForKey:", dict, &[FoundationValue::Object(k2)]));
        assert_eq!(text(&rt, value), "v2");
        let set = obj(send_class(&mut rt, "NSSet", "setWithArray:", &[FoundationValue::Object(numbers)]));
        assert_eq!(int(send(&mut rt, "NSSet", "count", set, &[])), 3);
        let two = rt.nsnumber_int(2);
        let contains = send(&mut rt, "NSSet", "containsObject:", set, &[FoundationValue::Object(two)]);
        assert!(matches!(contains, FoundationValue::Bool(true)));
    }

    #[test]
    fn wave1_data_json_plist() {
        let mut rt = FoundationRuntime::new();
        let data = rt.make_data(b"hello".to_vec());
        let b64 = obj(send(&mut rt, "NSData", "base64EncodedStringWithOptions:", data, &[FoundationValue::Int(0)]));
        assert_eq!(text(&rt, b64), "aGVsbG8=");
        let b64_text = rt.nsstring("aGVsbG8=");
        let decoded = rt.alloc_default("NSData").unwrap();
        let decoded = obj(send(
            &mut rt,
            "NSData",
            "initWithBase64EncodedString:options:",
            decoded,
            &[FoundationValue::Object(b64_text), FoundationValue::Int(0)],
        ));
        assert_eq!(rt.data_value(decoded).unwrap(), b"hello".to_vec());
        let json = rt.make_data(br#"{"name":"x","n":42,"list":[1,true,null]}"#.to_vec());
        let parsed = obj(send_class(
            &mut rt,
            "NSJSONSerialization",
            "JSONObjectWithData:options:error:",
            &[FoundationValue::Object(json), FoundationValue::Int(0), FoundationValue::GuestAddr(0)],
        ));
        let name_key = rt.nsstring("name");
        let name = obj(send(&mut rt, "NSDictionary", "objectForKey:", parsed, &[FoundationValue::Object(name_key)]));
        assert_eq!(text(&rt, name), "x");
        let written = obj(send_class(
            &mut rt,
            "NSJSONSerialization",
            "dataWithJSONObject:options:error:",
            &[FoundationValue::Object(parsed), FoundationValue::Int(2), FoundationValue::GuestAddr(0)],
        ));
        let written_text = String::from_utf8(rt.data_value(written).unwrap()).unwrap();
        assert!(written_text.contains("\"name\":\"x\"") || written_text.contains("\"name\": \"x\""));
        let date = rt.nsdate(0.0);
        let rejected = rt.send_class_message(
            "NSJSONSerialization",
            "dataWithJSONObject:options:error:",
            &[FoundationValue::Object(date), FoundationValue::Int(0), FoundationValue::GuestAddr(0)],
        );
        assert!(rejected.is_err());
        let n_key = rt.nsstring("n");
        let plist_name = rt.nsstring("x");
        let plist_n = rt.nsnumber_int(42);
        let plist_dict = obj(send_class(
            &mut rt,
            "NSDictionary",
            "dictionaryWithObjectsAndKeys:",
            &[
                FoundationValue::Object(plist_name),
                FoundationValue::Object(name_key),
                FoundationValue::Object(plist_n),
                FoundationValue::Object(n_key),
            ],
        ));
        let plist_data = obj(send_class(
            &mut rt,
            "NSPropertyListSerialization",
            "dataWithPropertyList:format:options:error:",
            &[FoundationValue::Object(plist_dict), FoundationValue::Int(200), FoundationValue::Int(0), FoundationValue::GuestAddr(0)],
        ));
        assert!(rt.data_value(plist_data).unwrap().starts_with(b"bplist00"));
        let round_trip = obj(send_class(
            &mut rt,
            "NSPropertyListSerialization",
            "propertyListWithData:options:format:error:",
            &[FoundationValue::Object(plist_data), FoundationValue::Int(0), FoundationValue::GuestAddr(0), FoundationValue::GuestAddr(0)],
        ));
        let n_key = rt.nsstring("n");
        let n = obj(send(&mut rt, "NSDictionary", "objectForKey:", round_trip, &[FoundationValue::Object(n_key)]));
        assert_eq!(rt.nsnumber_int_value(n).unwrap(), 42);
    }

    #[test]
    fn wave1_url_and_components() {
        let mut rt = FoundationRuntime::new();
        let url_text = rt.nsstring("https://example.com/a/b?x=1#frag");
        let url = obj(send_class(&mut rt, "NSURL", "URLWithString:", &[FoundationValue::Object(url_text)]));
        let host = send(&mut rt, "NSURL", "host", url, &[]);
        assert_eq!(strval(&rt, host), "example.com");
        let path = send(&mut rt, "NSURL", "path", url, &[]);
        assert_eq!(strval(&rt, path), "/a/b");
        let component = rt.nsstring("c.txt");
        let appended = obj(send(&mut rt, "NSURL", "URLByAppendingPathComponent:", url, &[FoundationValue::Object(component)]));
        let absolute = send(&mut rt, "NSURL", "absoluteString", appended, &[]);
        assert_eq!(strval(&rt, absolute), "https://example.com/a/b/c.txt?x=1#frag");
        let base_text = rt.nsstring("https://example.com/a/b/");
        let base = obj(send_class(&mut rt, "NSURL", "URLWithString:", &[FoundationValue::Object(base_text)]));
        let rel_text = rt.nsstring("../c");
        let relative = obj(send_class(
            &mut rt,
            "NSURL",
            "URLWithString:relativeToURL:",
            &[FoundationValue::Object(rel_text), FoundationValue::Object(base)],
        ));
        let resolved = obj(send(&mut rt, "NSURL", "absoluteURL", relative, &[]));
        let resolved_text = send(&mut rt, "NSURL", "absoluteString", resolved, &[]);
        assert_eq!(strval(&rt, resolved_text), "https://example.com/a/c");
        let components_text = rt.nsstring("https://example.com/p?a=1&b=2");
        let components = obj(send_class(&mut rt, "NSURLComponents", "componentsWithString:", &[FoundationValue::Object(components_text)]));
        let items = obj(send(&mut rt, "NSURLComponents", "queryItems", components, &[]));
        assert_eq!(rt.bridge_array_items(items).len(), 2);
    }

    #[test]
    fn wave1_keyed_archiving_round_trip() {
        let mut rt = FoundationRuntime::new();
        let one = rt.nsstring("one");
        let two = rt.nsnumber_int(2);
        let inner = rt.nsarray(&[one, two]);
        let date = rt.nsdate(1000.0);
        let list_key = rt.nsstring("list");
        let when_key = rt.nsstring("when");
        let name_key = rt.nsstring("name");
        let name_value = rt.nsstring("test");
        let dict = rt
            .nsdictionary(&[(list_key, inner), (when_key, date), (name_key, name_value)])
            .unwrap();
        let data = obj(send_class(&mut rt, "NSKeyedArchiver", "archivedDataWithRootObject:", &[FoundationValue::Object(dict)]));
        let bytes = rt.data_value(data).unwrap();
        assert!(bytes.starts_with(b"bplist00"));
        let restored = obj(send_class(&mut rt, "NSKeyedUnarchiver", "unarchiveObjectWithData:", &[FoundationValue::Object(data)]));
        let name = obj(send(&mut rt, "NSDictionary", "objectForKey:", restored, &[FoundationValue::Object(name_key)]));
        assert_eq!(text(&rt, name), "test");
        let list = obj(send(&mut rt, "NSDictionary", "objectForKey:", restored, &[FoundationValue::Object(list_key)]));
        assert_eq!(rt.bridge_array_items(list).len(), 2);
        let when = obj(send(&mut rt, "NSDictionary", "objectForKey:", restored, &[FoundationValue::Object(when_key)]));
        assert_eq!(rt.date_value(when).unwrap(), 1000.0);
    }

    #[test]
    fn wave1_notifications_and_timers() {
        let mut rt = FoundationRuntime::new();
        let center = obj(send_class(&mut rt, "NSNotificationCenter", "defaultCenter", &[]));
        let note_name = rt.nsstring("TestNote");
        let token = send(
            &mut rt,
            "NSNotificationCenter",
            "addObserverForName:object:queue:usingBlock:",
            center,
            &[
                FoundationValue::Object(note_name),
                FoundationValue::Null,
                FoundationValue::Null,
                FoundationValue::GuestAddr(4242),
            ],
        );
        assert!(matches!(token, FoundationValue::Object(_)));
        let _ = send(
            &mut rt,
            "NSNotificationCenter",
            "postNotificationName:object:",
            center,
            &[FoundationValue::Object(note_name), FoundationValue::Null],
        );
        let pending = rt.take_pending_notifications();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].block, 4242);
        let _timer = obj(send_class(
            &mut rt,
            "NSTimer",
            "scheduledTimerWithTimeInterval:repeats:block:",
            &[FoundationValue::Double(5.0), FoundationValue::Bool(false), FoundationValue::GuestAddr(777)],
        ));
        let now = rt.now_reference();
        assert!(!rt.advance_run_loop(now + 1.0));
        assert!(rt.advance_run_loop(now + 10.0));
        let timers = rt.take_pending_timers();
        assert_eq!(timers.len(), 1);
        assert_eq!(timers[0].block, 777);
    }

    #[test]
    fn wave1_operations_and_undo() {
        let mut rt = FoundationRuntime::new();
        let queue = obj(send_class(&mut rt, "NSOperationQueue", "mainQueue", &[]));
        let _ = send(&mut rt, "NSOperationQueue", "addOperationWithBlock:", queue, &[FoundationValue::GuestAddr(99)]);
        let blocks = rt.take_pending_blocks();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].block, 99);
        let undo = rt.alloc_default("NSUndoManager").unwrap();
        let target = rt.nsmutable_string();
        let before = rt.nsstring("before");
        let _ = send(&mut rt, "NSMutableString", "setString:", target, &[FoundationValue::Object(before)]);
        let _ = send(
            &mut rt,
            "NSUndoManager",
            "registerUndoWithTarget:selector:object:",
            undo,
            &[
                FoundationValue::Object(target),
                FoundationValue::String("setString:".to_string()),
                FoundationValue::Object(before),
            ],
        );
        let after = rt.nsstring("after");
        let _ = send(&mut rt, "NSMutableString", "setString:", target, &[FoundationValue::Object(after)]);
        assert_eq!(text(&rt, target), "after");
        assert!(matches!(send(&mut rt, "NSUndoManager", "canUndo", undo, &[]), FoundationValue::Bool(true)));
        let _ = send(&mut rt, "NSUndoManager", "undo", undo, &[]);
        assert_eq!(text(&rt, target), "before");
        // setString: registers no inverse during undo, so
        // there is nothing to redo (real NSUndoManager
        // behavior for selector-registered actions).
        assert!(matches!(send(&mut rt, "NSUndoManager", "canRedo", undo, &[]), FoundationValue::Bool(false)));
        assert!(matches!(send(&mut rt, "NSUndoManager", "canUndo", undo, &[]), FoundationValue::Bool(false)));
    }

    #[test]
    fn wave1_file_manager_and_bundle() {
        let mut rt = FoundationRuntime::new();
        let root = std::env::temp_dir().join(format!("wave1-fm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        rt.set_sandbox_root(root.clone());
        let manager = obj(send_class(&mut rt, "NSFileManager", "defaultManager", &[]));
        let dir = rt.nsstring("/docs");
        let created = send(
            &mut rt,
            "NSFileManager",
            "createDirectoryAtPath:withIntermediateDirectories:attributes:error:",
            manager,
            &[FoundationValue::Object(dir), FoundationValue::Bool(true), FoundationValue::Null, FoundationValue::GuestAddr(0)],
        );
        assert!(matches!(created, FoundationValue::Bool(true)));
        let file = rt.nsstring("/docs/a.txt");
        let contents = rt.make_data(b"abc".to_vec());
        let written = send(
            &mut rt,
            "NSFileManager",
            "createFileAtPath:contents:attributes:",
            manager,
            &[FoundationValue::Object(file), FoundationValue::Object(contents), FoundationValue::Null],
        );
        assert!(matches!(written, FoundationValue::Bool(true)));
        let listing = obj(send(
            &mut rt,
            "NSFileManager",
            "contentsOfDirectoryAtPath:error:",
            manager,
            &[FoundationValue::Object(dir), FoundationValue::GuestAddr(0)],
        ));
        let names = rt.bridge_array_items(listing);
        assert_eq!(names.len(), 1);
        assert_eq!(text(&rt, names[0]), "a.txt");
        let attrs = obj(send(
            &mut rt,
            "NSFileManager",
            "attributesOfItemAtPath:error:",
            manager,
            &[FoundationValue::Object(file), FoundationValue::GuestAddr(0)],
        ));
        let size_key = rt.nsstring("NSFileSize");
        let size = obj(send(&mut rt, "NSDictionary", "objectForKey:", attrs, &[FoundationValue::Object(size_key)]));
        assert_eq!(rt.nsnumber_int_value(size).unwrap(), 3);
        let removed = send(
            &mut rt,
            "NSFileManager",
            "removeItemAtPath:error:",
            manager,
            &[FoundationValue::Object(file), FoundationValue::GuestAddr(0)],
        );
        assert!(matches!(removed, FoundationValue::Bool(true)));
        let bundle = obj(send_class(&mut rt, "NSBundle", "mainBundle", &[]));
        let path = obj(send(&mut rt, "NSBundle", "bundlePath", bundle, &[]));
        assert!(text(&rt, path).starts_with('/'));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dotdot_lookup_classifies_prefixes() {
        let mut rt = FoundationRuntime::new();
        let root = std::env::temp_dir().join(format!("dotdot-fm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        rt.set_sandbox_root(root.clone());
        let manager = obj(send_class(&mut rt, "NSFileManager", "defaultManager", &[]));
        let make_dir = |rt: &mut FoundationRuntime, path: &str| {
            let p = rt.nsstring(path);
            send(
                rt,
                "NSFileManager",
                "createDirectoryAtPath:withIntermediateDirectories:attributes:error:",
                manager,
                &[
                    FoundationValue::Object(p),
                    FoundationValue::Bool(true),
                    FoundationValue::Null,
                    FoundationValue::GuestAddr(0),
                ],
            )
        };
        let make_file = |rt: &mut FoundationRuntime, path: &str, bytes: &[u8]| {
            let p = rt.nsstring(path);
            let data = rt.make_data(bytes.to_vec());
            send(
                rt,
                "NSFileManager",
                "createFileAtPath:contents:attributes:",
                manager,
                &[
                    FoundationValue::Object(p),
                    FoundationValue::Object(data),
                    FoundationValue::Null,
                ],
            )
        };
        let exists = |rt: &mut FoundationRuntime, path: &str| {
            let p = rt.nsstring(path);
            matches!(
                send(
                    rt,
                    "NSFileManager",
                    "fileExistsAtPath:",
                    manager,
                    &[FoundationValue::Object(p)]
                ),
                FoundationValue::Bool(true)
            )
        };
        let contents = |rt: &mut FoundationRuntime, path: &str| {
            let p = rt.nsstring(path);
            send(
                rt,
                "NSFileManager",
                "contentsAtPath:",
                manager,
                &[FoundationValue::Object(p)],
            )
        };
        assert!(matches!(
            make_dir(&mut rt, "/dir/sub"),
            FoundationValue::Bool(true)
        ));
        assert!(matches!(
            make_dir(&mut rt, "/other/dir"),
            FoundationValue::Bool(true)
        ));
        assert!(matches!(
            make_file(&mut rt, "/dir/file", b"DIRFILE"),
            FoundationValue::Bool(true)
        ));
        assert!(matches!(
            make_file(&mut rt, "/file", b"ROOTFILE"),
            FoundationValue::Bool(true)
        ));
        assert!(matches!(
            make_file(&mut rt, "/other/file", b"OTHER"),
            FoundationValue::Bool(true)
        ));
        let link = rt.nsstring("/link");
        let dest = rt.nsstring("/other/dir");
        let linked = send(
            &mut rt,
            "NSFileManager",
            "createSymbolicLinkAtPath:withDestinationPath:error:",
            manager,
            &[
                FoundationValue::Object(link),
                FoundationValue::Object(dest),
                FoundationValue::GuestAddr(0),
            ],
        );
        assert!(matches!(linked, FoundationValue::Bool(true)));
        // File and missing prefixes classify instead of
        // collapsing to the lexical parent.
        assert!(!exists(&mut rt, "/dir/file/.."));
        assert!(!exists(&mut rt, "/missing/../dir"));
        assert!(matches!(
            contents(&mut rt, "/missing/../dir/file"),
            FoundationValue::Null
        ));
        assert!(matches!(
            contents(&mut rt, "/file/../other/file"),
            FoundationValue::Null
        ));
        // Ordinary dot-dot and the symlink parent resolve.
        assert!(exists(&mut rt, "/dir/sub/../file"));
        assert!(exists(&mut rt, "/dir/."));
        assert!(exists(&mut rt, "/../file"));
        let other = obj(contents(&mut rt, "/link/../file"));
        assert_eq!(rt.data_value(other).unwrap(), b"OTHER".to_vec());
        // Creating under a file is an ENOTDIR error, and
        // attributes through a missing prefix are ENOENT.
        let bad_dir = rt.nsstring("/file/sub");
        let created = rt.send_message(
            "NSFileManager",
            "createDirectoryAtPath:withIntermediateDirectories:attributes:error:",
            manager,
            &[
                FoundationValue::Object(bad_dir),
                FoundationValue::Bool(true),
                FoundationValue::Null,
                FoundationValue::GuestAddr(0),
            ],
        );
        assert!(matches!(
            created,
            Err(FoundationError::Cocoa { code: 20, .. })
        ));
        let missing_attrs = rt.nsstring("/missing/../file");
        let attrs = rt.send_message(
            "NSFileManager",
            "attributesOfItemAtPath:error:",
            manager,
            &[
                FoundationValue::Object(missing_attrs),
                FoundationValue::GuestAddr(0),
            ],
        );
        assert!(matches!(attrs, Err(FoundationError::Cocoa { code: 2, .. })));
        // Escape attempts stay inside the sandbox root: a
        // symlink naming a host file outside the root reads
        // as missing, and `..` past the root clamps.
        let outside = std::env::temp_dir().join(format!("dotdot-fm-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), b"SECRET").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("escape")).unwrap();
        assert!(!exists(&mut rt, "/escape"));
        assert!(matches!(contents(&mut rt, "/escape"), FoundationValue::Null));
        let clamped = obj(contents(&mut rt, "/../../../file"));
        assert_eq!(rt.data_value(clamped).unwrap(), b"ROOTFILE".to_vec());
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave1_calendar_timezone_locale() {
        let mut rt = FoundationRuntime::new();
        let calendar = obj(send_class(&mut rt, "NSCalendar", "currentCalendar", &[]));
        let components = rt.alloc_default("NSDateComponents").unwrap();
        for (selector, value) in [("setYear:", 2024), ("setMonth:", 1), ("setDay:", 15), ("setHour:", 12)] {
            let _ = send(&mut rt, "NSDateComponents", selector, components, &[FoundationValue::Int(value)]);
        }
        let date = obj(send(&mut rt, "NSCalendar", "dateFromComponents:", calendar, &[FoundationValue::Object(components)]));
        let back = obj(send(
            &mut rt,
            "NSCalendar",
            "components:fromDate:",
            calendar,
            &[FoundationValue::Int(4 | 8 | 16 | 32), FoundationValue::Object(date)],
        ));
        assert_eq!(int(send(&mut rt, "NSDateComponents", "year", back, &[])), 2024);
        assert_eq!(int(send(&mut rt, "NSDateComponents", "month", back, &[])), 1);
        assert_eq!(int(send(&mut rt, "NSDateComponents", "day", back, &[])), 15);
        assert_eq!(int(send(&mut rt, "NSDateComponents", "hour", back, &[])), 12);
        let zone_name = rt.nsstring("Asia/Kolkata");
        let zone = obj(send_class(&mut rt, "NSTimeZone", "timeZoneWithName:", &[FoundationValue::Object(zone_name)]));
        assert_eq!(int(send(&mut rt, "NSTimeZone", "secondsFromGMT", zone, &[])), 19800);
        let locale_id = rt.nsstring("en_US");
        let locale = obj(send_class(&mut rt, "NSLocale", "localeWithLocaleIdentifier:", &[FoundationValue::Object(locale_id)]));
        let language = obj(send(&mut rt, "NSLocale", "languageCode", locale, &[]));
        assert_eq!(text(&rt, language), "en");
        let country = obj(send(&mut rt, "NSLocale", "countryCode", locale, &[]));
        assert_eq!(text(&rt, country), "US");
    }

    #[test]
    fn wave1_formatters() {
        let mut rt = FoundationRuntime::new();
        let formatter = rt.alloc_default("NSDateFormatter").unwrap();
        let format = rt.nsstring("yyyy-MM-dd HH:mm");
        let _ = send(&mut rt, "NSDateFormatter", "setDateFormat:", formatter, &[FoundationValue::Object(format)]);
        let date_text = rt.nsstring("2024-01-15 12:30");
        let date = obj(send(&mut rt, "NSDateFormatter", "dateFromString:", formatter, &[FoundationValue::Object(date_text)]));
        let rendered = obj(send(&mut rt, "NSDateFormatter", "stringFromDate:", formatter, &[FoundationValue::Object(date)]));
        assert_eq!(text(&rt, rendered), "2024-01-15 12:30");
        let number_formatter = rt.alloc_default("NSNumberFormatter").unwrap();
        let _ = send(&mut rt, "NSNumberFormatter", "setNumberStyle:", number_formatter, &[FoundationValue::Int(2)]);
        let amount = rt.nsnumber_double(1234.5);
        let money = obj(send(&mut rt, "NSNumberFormatter", "stringFromNumber:", number_formatter, &[FoundationValue::Object(amount)]));
        assert_eq!(text(&rt, money), "$1,234.50");
        let bytes = obj(send_class(
            &mut rt,
            "NSByteCountFormatter",
            "stringFromByteCount:countStyle:",
            &[FoundationValue::Int(1500), FoundationValue::Int(0)],
        ));
        assert_eq!(text(&rt, bytes), "1.5 KB");
        let a = rt.nsstring("a");
        let b = rt.nsstring("b");
        let c = rt.nsstring("c");
        let list = rt.nsarray(&[a, b, c]);
        let joined = obj(send_class(&mut rt, "NSListFormatter", "localizedStringByJoiningStrings:", &[FoundationValue::Object(list)]));
        assert_eq!(text(&rt, joined), "a, b, and c");
    }

    #[test]
    fn wave1_regex_predicate_expression() {
        let mut rt = FoundationRuntime::new();
        let pattern = rt.nsstring("(\\d+)");
        let regex = obj(send_class(
            &mut rt,
            "NSRegularExpression",
            "regularExpressionWithPattern:options:error:",
            &[FoundationValue::Object(pattern), FoundationValue::Int(0), FoundationValue::GuestAddr(0)],
        ));
        let source = rt.nsstring("a12 b345");
        let count = send(
            &mut rt,
            "NSRegularExpression",
            "numberOfMatchesInString:options:range:",
            regex,
            &[FoundationValue::Object(source), FoundationValue::Int(0), FoundationValue::Range { location: 0, length: 8 }],
        );
        assert_eq!(int(count), 2);
        let template = rt.nsstring("[$1]");
        let replaced = obj(send(
            &mut rt,
            "NSRegularExpression",
            "stringByReplacingMatchesInString:options:range:withTemplate:",
            regex,
            &[
                FoundationValue::Object(source),
                FoundationValue::Int(0),
                FoundationValue::Range { location: 0, length: 8 },
                FoundationValue::Object(template),
            ],
        ));
        assert_eq!(text(&rt, replaced), "a[12] b[345]");
        let name_key = rt.nsstring("name");
        let name_value = rt.nsstring("x");
        let age_key = rt.nsstring("age");
        let age_value = rt.nsnumber_int(5);
        let person = rt.nsdictionary(&[(name_key, name_value), (age_key, age_value)]).unwrap();
        let format = rt.nsstring("name == 'x' AND age > 3");
        let predicate = obj(send_class(&mut rt, "NSPredicate", "predicateWithFormat:", &[FoundationValue::Object(format)]));
        let matched = send(&mut rt, "NSPredicate", "evaluateWithObject:", predicate, &[FoundationValue::Object(person)]);
        assert!(matches!(matched, FoundationValue::Bool(true)));
        let key_path = rt.nsstring("age");
        let expression = obj(send_class(&mut rt, "NSExpression", "expressionForKeyPath:", &[FoundationValue::Object(key_path)]));
        let value = obj(send(
            &mut rt,
            "NSExpression",
            "expressionValueWithObject:context:",
            expression,
            &[FoundationValue::Object(person), FoundationValue::Null],
        ));
        assert_eq!(rt.nsnumber_int_value(value).unwrap(), 5);
    }

    #[test]
    fn wave1_defaults_measurements_xml_network() {
        let mut rt = FoundationRuntime::new();
        let defaults = obj(send_class(&mut rt, "NSUserDefaults", "standardUserDefaults", &[]));
        let key = rt.nsstring("wave1-count");
        let _ = send(&mut rt, "NSUserDefaults", "setInteger:forKey:", defaults, &[FoundationValue::Int(7), FoundationValue::Object(key)]);
        assert_eq!(int(send(&mut rt, "NSUserDefaults", "integerForKey:", defaults, &[FoundationValue::Object(key)])), 7);
        let _ = send(&mut rt, "NSUserDefaults", "removeObjectForKey:", defaults, &[FoundationValue::Object(key)]);
        assert_eq!(int(send(&mut rt, "NSUserDefaults", "integerForKey:", defaults, &[FoundationValue::Object(key)])), 0);
        let meters = obj(send_class(&mut rt, "NSUnitLength", "meters", &[]));
        let kilometers = obj(send_class(&mut rt, "NSUnitLength", "kilometers", &[]));
        let measurement = rt.alloc_default("NSMeasurement").unwrap();
        let measurement = obj(send(
            &mut rt,
            "NSMeasurement",
            "initWithValue:unit:",
            measurement,
            &[FoundationValue::Double(1500.0), FoundationValue::Object(meters)],
        ));
        let converted = obj(send(&mut rt, "NSMeasurement", "measurementByConvertingToUnit:", measurement, &[FoundationValue::Object(kilometers)]));
        match send(&mut rt, "NSMeasurement", "doubleValue", converted, &[]) {
            FoundationValue::Double(v) => assert!((v - 1.5).abs() < 1e-9),
            other => panic!("expected double, got {other:?}"),
        }
        let xml_data = rt.make_data(b"<root a=\"1\"><child>text</child></root>".to_vec());
        let parser = rt.alloc_default("NSXMLParser").unwrap();
        let parser = obj(send(&mut rt, "NSXMLParser", "initWithData:", parser, &[FoundationValue::Object(xml_data)]));
        let parsed = send(&mut rt, "NSXMLParser", "parse", parser, &[]);
        assert!(matches!(parsed, FoundationValue::Bool(true)));
        let events = rt.take_pending_xml_events();
        assert!(events.iter().any(|e| matches!(
            &e.kind,
            crate::wave1::XmlEventKind::StartElement { name, attributes, .. }
                if name == "root" && attributes.iter().any(|(k, v)| k == "a" && v == "1")
        )));
        let session = obj(send_class(&mut rt, "NSURLSession", "sharedSession", &[]));
        let url_text = rt.nsstring("https://example.com/");
        let url = obj(send_class(&mut rt, "NSURL", "URLWithString:", &[FoundationValue::Object(url_text)]));
        let task = obj(send(&mut rt, "NSURLSession", "dataTaskWithURL:", session, &[FoundationValue::Object(url)]));
        assert_eq!(int(send(&mut rt, "NSURLSessionTask", "state", task, &[])), 1);
        let _ = send(&mut rt, "NSURLSessionTask", "resume", task, &[]);
        assert_eq!(int(send(&mut rt, "NSURLSessionTask", "state", task, &[])), 0);
        let info = rt.task_request_info(task).unwrap();
        assert_eq!(info.url, "https://example.com/");
        assert_eq!(info.method, "GET");
    }

    #[test]
    fn wave1_scanner_value_uuid_progress() {
        let mut rt = FoundationRuntime::new();
        let scan_text = rt.nsstring("  42 rest");
        let scanner = obj(send_class(&mut rt, "NSScanner", "scannerWithString:", &[FoundationValue::Object(scan_text)]));
        let scanned = send(&mut rt, "NSScanner", "scanInt:", scanner, &[FoundationValue::GuestAddr(0)]);
        assert_eq!(int(scanned), 42);
        let value = obj(send_class(
            &mut rt,
            "NSValue",
            "valueWithRange:",
            &[FoundationValue::Range { location: 3, length: 5 }],
        ));
        let range = send(&mut rt, "NSValue", "rangeValue", value, &[]);
        assert!(matches!(range, FoundationValue::Range { location: 3, length: 5 }));
        let uuid = obj(send_class(&mut rt, "NSUUID", "UUID", &[]));
        let uuid_text_id = obj(send(&mut rt, "NSUUID", "UUIDString", uuid, &[]));
        let uuid_text = text(&rt, uuid_text_id);
        assert_eq!(uuid_text.len(), 36);
        let restored = rt.alloc_default("NSUUID").unwrap();
        let uuid_arg = rt.nsstring(&uuid_text);
        let restored = obj(send(&mut rt, "NSUUID", "initWithUUIDString:", restored, &[FoundationValue::Object(uuid_arg)]));
        let restored_text_id = obj(send(&mut rt, "NSUUID", "UUIDString", restored, &[]));
        assert_eq!(text(&rt, restored_text_id), uuid_text);
        let progress = obj(send_class(&mut rt, "NSProgress", "progressWithTotalUnitCount:", &[FoundationValue::Int(10)]));
        let _ = send(&mut rt, "NSProgress", "setCompletedUnitCount:", progress, &[FoundationValue::Int(5)]);
        match send(&mut rt, "NSProgress", "fractionCompleted", progress, &[]) {
            FoundationValue::Double(v) => assert!((v - 0.5).abs() < 1e-9),
            other => panic!("expected double, got {other:?}"),
        }
    }

    /// Selectors implemented by the bridge (guest-memory and
    /// block selectors) rather than Foundation dispatch.
    const BRIDGE_ONLY_SELECTORS: &[&str] = &[
        // NSObject basics (bridge basics()).
        "class", "superclass", "alloc", "new", "init", "dealloc", "retain", "release",
        "autorelease", "retainCount", "copy", "mutableCopy", "description", "hash", "isEqual:",
        "respondsToSelector:", "isKindOfClass:", "isMemberOfClass:", "conformsToProtocol:",
        "isProxy", "zone", "performSelector:", "performSelector:withObject:",
        "performSelector:withObject:withObject:",
        // NSString guest-memory selectors.
        "initWithCharacters:length:", "stringWithCharacters:length:", "initWithUTF8String:",
        "stringWithUTF8String:", "initWithCString:encoding:", "stringWithCString:encoding:",
        "initWithBytes:length:encoding:", "getCharacters:range:", "getCharacters:",
        "getCString:maxLength:encoding:",
        "getBytes:maxLength:usedLength:encoding:options:range:remainingRange:",
        "fileSystemRepresentation", "getFileSystemRepresentation:maxLength:",
        "availableStringEncodings", "getLineStart:end:contentsEnd:forRange:",
        "getParagraphStart:end:contentsEnd:forRange:",
        "completePathIntoString:caseSensitive:matchesIntoArray:filterTypes:",
        // NSData guest-memory selectors.
        "initWithBytes:length:", "dataWithBytes:length:", "initWithBytesNoCopy:length:",
        "dataWithBytesNoCopy:length:", "initWithBytesNoCopy:length:freeWhenDone:",
        "dataWithBytesNoCopy:length:freeWhenDone:", "bytes", "getBytes:length:", "getBytes:range:",
        // Value extraction.
        "getValue:", "getUUIDBytes:", "getIndexes:maxCount:inIndexRange:",
        "getObjects:range:", "getObjects:",
        // Invocation argument memory.
        "setArgument:atIndex:", "getArgument:atIndex:", "getReturnValue:", "setReturnValue:",
        // Stream buffers.
        "read:maxLength:", "write:maxLength:", "getBuffer:length:",
        // Fast enumeration.
        "countByEnumeratingWithState:objects:count:",
        // Block selectors (bridge invokes guest blocks).
        "enumerateObjectsUsingBlock:", "enumerateObjectsWithOptions:usingBlock:",
        "enumerateKeysAndObjectsUsingBlock:", "enumerateKeysAndObjectsWithOptions:usingBlock:",
        "indexOfObjectPassingTest:", "indexOfObjectWithOptions:passingTest:",
        "indexesOfObjectsPassingTest:", "indexesOfObjectsWithOptions:passingTest:",
        "sortedArrayUsingComparator:", "sortedArrayWithOptions:usingComparator:",
        "sortUsingComparator:", "sortWithOptions:usingComparator:",
        "sortedArrayUsingFunction:context:", "sortUsingFunction:context:",
        "keysSortedByValueUsingComparator:", "keysSortedByValueWithOptions:usingComparator:",
        "enumerateIndexesUsingBlock:", "enumerateIndexesInRange:options:usingBlock:",
        "enumerateLinesUsingBlock:", "enumerateSubstringsInRange:options:usingBlock:",
        "enumerateAttributesInRange:options:usingBlock:",
        "enumerateAttribute:inRange:options:usingBlock:", "enumerateByteRangesUsingBlock:",
        "enumerateTagsInRange:scheme:options:usingBlock:",
        "enumerateMatchesInString:options:range:usingBlock:",
        // Wave 1 bridge additions: guest-memory constructors
        // and extraction, block searches and sorts.
        "cStringUsingEncoding:", "initWithBytesNoCopy:length:encoding:freeWhenDone:",
        "initWithCharactersNoCopy:length:freeWhenDone:", "initWithCString:",
        "stringWithCString:", "mutableBytes", "getValue:size:",
        "getObjects:andKeys:", "getObjects:andKeys:count:", "getIndexes:range:",
        "indexOfObject:inSortedRange:options:usingComparator:",
        "sortedArrayUsingFunction:context:hint:",
        "enumerateObjectsAtIndexes:options:usingBlock:",
        "keysOfEntriesPassingTest:", "keysOfEntriesWithOptions:passingTest:",
        "objectsPassingTest:", "objectsWithOptions:passingTest:",
        "sortRange:options:usingComparator:",
        "enumerateIndexesWithOptions:usingBlock:", "enumerateRangesUsingBlock:",
        "enumerateRangesWithOptions:usingBlock:", "indexPassingTest:",
        "indexesPassingTest:", "indexWithOptions:passingTest:",
        "indexesWithOptions:passingTest:", "indexInRange:options:passingTest:",
        "indexesInRange:options:passingTest:",
    ];

    fn parse_dummy_type(chars: &[char], pos: &mut usize) -> String {
        while *pos < chars.len() && "rnNoORV".contains(chars[*pos]) {
            *pos += 1;
        }
        if *pos >= chars.len() {
            return String::new();
        }
        let start = *pos;
        match chars[*pos] {
            '{' | '(' | '[' => {
                let open = chars[*pos];
                let close = match open {
                    '{' => '}',
                    '(' => ')',
                    _ => ']',
                };
                let mut depth = 0i32;
                while *pos < chars.len() {
                    if chars[*pos] == open {
                        depth += 1;
                    } else if chars[*pos] == close {
                        depth -= 1;
                        if depth == 0 {
                            *pos += 1;
                            break;
                        }
                    }
                    *pos += 1;
                }
            }
            '^' => {
                *pos += 1;
                let _ = parse_dummy_type(chars, pos);
            }
            '@' => {
                *pos += 1;
                if *pos < chars.len() && chars[*pos] == '?' {
                    *pos += 1;
                } else if *pos < chars.len() && chars[*pos] == '"' {
                    *pos += 1;
                    while *pos < chars.len() && chars[*pos] != '"' {
                        *pos += 1;
                    }
                    *pos += 1;
                }
            }
            _ => {
                *pos += 1;
            }
        }
        while *pos < chars.len() && chars[*pos].is_ascii_digit() {
            *pos += 1;
        }
        chars[start..*pos].iter().collect()
    }

    fn dummy_args(rt: &mut FoundationRuntime, types: &str) -> Vec<FoundationValue> {
        let chars: Vec<char> = types.chars().collect();
        let mut pos = 0usize;
        let _ = parse_dummy_type(&chars, &mut pos); // return
        let _ = parse_dummy_type(&chars, &mut pos); // self
        let _ = parse_dummy_type(&chars, &mut pos); // _cmd
        let mut args = Vec::new();
        while pos < chars.len() {
            let enc = parse_dummy_type(&chars, &mut pos);
            if enc.is_empty() {
                break;
            }
            args.push(match enc.chars().next() {
                Some('@') if enc == "@?" => FoundationValue::GuestAddr(0),
                Some('@') => FoundationValue::Object(rt.nsnull()),
                Some('#') => FoundationValue::Object(rt.external_object(0, "NSObject")),
                Some(':') => FoundationValue::String("compare:".to_string()),
                Some('c' | 'B') => FoundationValue::Bool(false),
                Some('f' | 'd') => FoundationValue::Double(0.0),
                Some('*') => FoundationValue::Object(rt.nsstring("")),
                Some('^') => FoundationValue::GuestAddr(0),
                Some('{') => {
                    if enc.contains("NSRange") {
                        FoundationValue::Range {
                            location: 0,
                            length: 0,
                        }
                    } else if enc.contains("CGPoint") {
                        FoundationValue::Point(0.0, 0.0)
                    } else if enc.contains("CGSize") {
                        FoundationValue::Size(0.0, 0.0)
                    } else if enc.contains("CGRect") {
                        FoundationValue::Rect(0.0, 0.0, 0.0, 0.0)
                    } else if enc.contains("CGAffineTransform") {
                        FoundationValue::Transform([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
                    } else if enc.contains("UIEdgeInsets") {
                        FoundationValue::Insets(0.0, 0.0, 0.0, 0.0)
                    } else {
                        FoundationValue::StructBytes(vec![0u8; 64])
                    }
                }
                _ => FoundationValue::Int(0),
            });
        }
        args
    }

    #[test]
    fn wave1_declaration_honesty_audit() {
        let mut rt = FoundationRuntime::new();
        let root = std::env::temp_dir().join(format!("wave1-audit-{}", std::process::id()));
        rt.set_sandbox_root(root);
        let classes: Vec<(String, Vec<(String, String)>)> = rt
            .objc
            .classes
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    c.methods
                        .iter()
                        .map(|m| (m.name.clone(), m.types.clone()))
                        .collect(),
                )
            })
            .collect();
        let mut unimplemented: Vec<String> = Vec::new();
        for (class, methods) in &classes {
            for (selector, types) in methods {
                let receiver = rt.alloc_default(class);
                if BRIDGE_ONLY_SELECTORS.contains(&selector.as_str()) {
                    continue;
                }
                let args = dummy_args(&mut rt, types);
                let instance_ok = match receiver {
                    Some(receiver) => !matches!(
                        rt.send_message(class, selector, receiver, &args),
                        Err(FoundationError::NoMethod { .. })
                            | Err(FoundationError::UnknownSelector(_))
                    ),
                    None => false,
                };
                let class_ok = !matches!(
                    rt.send_class_message(class, selector, &args),
                    Err(FoundationError::NoMethod { .. })
                        | Err(FoundationError::UnknownSelector(_))
                );
                if !instance_ok && !class_ok {
                    unimplemented.push(format!("{class} {selector}"));
                }
            }
        }
        assert!(
            unimplemented.is_empty(),
            "declared but unimplemented selectors:\n{}",
            unimplemented.join("\n")
        );
    }
}
