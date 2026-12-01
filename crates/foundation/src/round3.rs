//! Foundation round 9: operation queue round 2, runloop
//! round 2, formatters round 2, regex round 2.
//!
//! Milestone 60. These extend the round 1 types in
//! `operation.rs`, `runloop.rs`, `formatter.rs`, and `regex.rs`:
//! the queue adds barriers and dependency-ordered draining, the
//! runloop adds observers that fire at each activity, the
//! formatters add number styles, byte counts, and measurements,
//! and the regex builder adds named capture groups. Named groups
//! are written `(?<name>...)`; the builder strips the name out
//! before handing the pattern to `NSRegularExpression`, whose
//! engine only knows plain groups, so group indices stay
//! aligned and the names map back onto them.

use super::regex::{NSRegularExpression, RegexError};
use std::collections::HashMap;
use std::fmt;

// ---------------------------------------------------------------
// Operation queue round 2
// ---------------------------------------------------------------

/// Errors from the round 2 operation queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation2Error {
    UnknownDependency(String),
    Cycle(String),
    DuplicateName(String),
}

impl fmt::Display for Operation2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownDependency(name) => write!(f, "unknown dependency {name}"),
            Self::Cycle(name) => write!(f, "dependency cycle at {name}"),
            Self::DuplicateName(name) => write!(f, "duplicate operation {name}"),
        }
    }
}

impl std::error::Error for Operation2Error {}

struct Operation2 {
    name: String,
    dependencies: Vec<String>,
    barrier: bool,
    run: Box<dyn FnMut() -> String>,
}

/// An operation queue with named operations, dependencies, and
/// barriers. `drain` runs operations in dependency order: a
/// barrier runs only after every operation added before it has
/// finished. The queue is caller-driven, like `NSOperationQueue`
/// in round 1, so draining is exact instead of racy.
pub struct OperationQueue2 {
    operations: Vec<Operation2>,
    completed: Vec<String>,
    results: Vec<(String, String)>,
}

impl Default for OperationQueue2 {
    fn default() -> Self {
        Self {
            operations: Vec::new(),
            completed: Vec::new(),
            results: Vec::new(),
        }
    }
}

impl OperationQueue2 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_operation<F>(
        &mut self,
        name: &str,
        dependencies: &[&str],
        run: F,
    ) -> Result<(), Operation2Error>
    where
        F: FnMut() -> String + 'static,
    {
        self.add(name, dependencies, false, run)
    }

    /// A barrier operation: it runs after every operation added
    /// before it, whatever its dependencies say.
    pub fn add_barrier<F>(&mut self, name: &str, run: F) -> Result<(), Operation2Error>
    where
        F: FnMut() -> String + 'static,
    {
        self.add(name, &[], true, run)
    }

    fn add<F>(
        &mut self,
        name: &str,
        dependencies: &[&str],
        barrier: bool,
        run: F,
    ) -> Result<(), Operation2Error>
    where
        F: FnMut() -> String + 'static,
    {
        if self.operations.iter().any(|op| op.name == name)
            || self.completed.iter().any(|n| n == name)
        {
            return Err(Operation2Error::DuplicateName(name.to_string()));
        }
        self.operations.push(Operation2 {
            name: name.to_string(),
            dependencies: dependencies.iter().map(|d| d.to_string()).collect(),
            barrier,
            run: Box::new(run),
        });
        Ok(())
    }

    /// Cancel a pending operation. Completed operations cannot
    /// be cancelled. Returns false when there is no such pending
    /// operation.
    pub fn cancel(&mut self, name: &str) -> bool {
        let before = self.operations.len();
        self.operations.retain(|op| op.name != name);
        self.operations.len() != before
    }

    pub fn pending_count(&self) -> usize {
        self.operations.len()
    }

    pub fn completed(&self) -> &[String] {
        &self.completed
    }

    pub fn result_for(&self, name: &str) -> Option<&str> {
        self.results
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.as_str())
    }

    /// Run every pending operation in dependency order and
    /// return the completion order. A barrier waits for all
    /// operations added before it.
    pub fn drain(&mut self) -> Result<Vec<String>, Operation2Error> {
        let mut order = Vec::new();
        while !self.operations.is_empty() {
            // An operation is ready when its dependencies are
            // done and, for a barrier, every operation added
            // before it is done too.
            let ready = (0..self.operations.len()).find(|&i| {
                let op = &self.operations[i];
                if !op.dependencies.iter().all(|d| self.completed.contains(d)) {
                    return false;
                }
                if op.barrier {
                    return i == 0;
                }
                true
            });
            let Some(index) = ready else {
                // Nothing ready: a missing dependency or a cycle.
                let first = &self.operations[0];
                let missing = first
                    .dependencies
                    .iter()
                    .find(|d| !self.completed.contains(d));
                return Err(match missing {
                    Some(d) => {
                        if self.operations.iter().any(|op| &op.name == d) {
                            Operation2Error::Cycle(first.name.clone())
                        } else {
                            Operation2Error::UnknownDependency(d.clone())
                        }
                    }
                    None => Operation2Error::Cycle(first.name.clone()),
                });
            };
            let mut op = self.operations.remove(index);
            let result = (op.run)();
            self.completed.push(op.name.clone());
            self.results.push((op.name.clone(), result));
            order.push(op.name);
        }
        Ok(order)
    }
}

// ---------------------------------------------------------------
// Runloop round 2
// ---------------------------------------------------------------

/// Runloop activities, in the order they fire during a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunLoopActivity {
    Entry,
    BeforeTimers,
    BeforeSources,
    BeforeWaiting,
    AfterWaiting,
    Exit,
}

impl RunLoopActivity {
    pub fn name(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::BeforeTimers => "before-timers",
            Self::BeforeSources => "before-sources",
            Self::BeforeWaiting => "before-waiting",
            Self::AfterWaiting => "after-waiting",
            Self::Exit => "exit",
        }
    }

    pub fn all() -> [RunLoopActivity; 6] {
        [
            Self::Entry,
            Self::BeforeTimers,
            Self::BeforeSources,
            Self::BeforeWaiting,
            Self::AfterWaiting,
            Self::Exit,
        ]
    }
}

/// One runloop observer: an activity and a fire count.
#[derive(Debug, Clone)]
pub struct RunLoopObserver {
    pub id: u64,
    pub activity: RunLoopActivity,
    pub fired: u32,
}

/// A runloop with observers. `run_mode` walks the activities
/// in order and fires every observer registered for each one,
/// recording the firing order in the log. `perform_in_modes`
/// runs a block once per mode, like performing a selector in
/// the modes a timer is registered for.
#[derive(Debug, Default)]
pub struct RunLoop2 {
    observers: Vec<RunLoopObserver>,
    next_id: u64,
    log: Vec<String>,
    mode: String,
}

impl RunLoop2 {
    pub fn new() -> Self {
        Self {
            mode: "default".to_string(),
            ..Self::default()
        }
    }

    pub fn add_observer(&mut self, activity: RunLoopActivity) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.observers.push(RunLoopObserver {
            id,
            activity,
            fired: 0,
        });
        id
    }

    pub fn remove_observer(&mut self, id: u64) -> bool {
        let before = self.observers.len();
        self.observers.retain(|o| o.id != id);
        self.observers.len() != before
    }

    pub fn fired_count(&self, id: u64) -> Option<u32> {
        self.observers.iter().find(|o| o.id == id).map(|o| o.fired)
    }

    /// Run one pass of `mode`: every activity fires in order.
    /// The mode is recorded in the log, then the activity, so a
    /// test can read the exact firing sequence.
    pub fn run_mode(&mut self, mode: &str) {
        self.mode = mode.to_string();
        for activity in RunLoopActivity::all() {
            self.log.push(format!("{mode}:{}", activity.name()));
            for observer in self.observers.iter_mut() {
                if observer.activity == activity {
                    observer.fired += 1;
                }
            }
        }
    }

    /// Run a block once per mode, recording each run.
    pub fn perform_in_modes<F>(&mut self, modes: &[&str], mut block: F) -> Vec<String>
    where
        F: FnMut(&str) -> String,
    {
        let mut results = Vec::new();
        for mode in modes {
            self.log.push(format!("perform:{mode}"));
            results.push(block(mode));
        }
        results
    }

    pub fn log(&self) -> &[String] {
        &self.log
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }
}

// ---------------------------------------------------------------
// Formatters round 2
// ---------------------------------------------------------------

/// Number styles for the round 2 formatter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberStyle {
    Decimal,
    Currency,
    Percent,
    Scientific,
}

/// A number formatter: decimal with grouping separators,
/// currency with a `$` prefix, percent, and scientific. The
/// fraction digit count is fixed at construction.
#[derive(Debug, Clone)]
pub struct NSNumberFormatter2 {
    pub style: NumberStyle,
    pub fraction_digits: usize,
}

impl NSNumberFormatter2 {
    pub fn new(style: NumberStyle, fraction_digits: usize) -> Self {
        Self {
            style,
            fraction_digits,
        }
    }

    fn grouped(&self, value: f64) -> String {
        let negative = value < 0.0;
        let abs = value.abs();
        let scaled = (abs * 10f64.powi(self.fraction_digits as i32)).round() as u64;
        let divisor = 10u64.pow(self.fraction_digits as u32);
        let whole = scaled / divisor;
        let frac = scaled % divisor;
        let mut digits = whole.to_string();
        let mut grouped = String::new();
        while digits.len() > 3 {
            let split = digits.len() - 3;
            let tail = digits.split_off(split);
            grouped = format!(",{tail}{grouped}");
        }
        grouped = format!("{digits}{grouped}");
        let sign = if negative { "-" } else { "" };
        if self.fraction_digits == 0 {
            format!("{sign}{grouped}")
        } else {
            format!("{sign}{grouped}.{frac:0width$}", width = self.fraction_digits)
        }
    }

    pub fn format(&self, value: f64) -> String {
        match self.style {
            NumberStyle::Decimal => self.grouped(value),
            NumberStyle::Currency => format!("${}", self.grouped(value)),
            NumberStyle::Percent => format!("{}%", self.grouped(value * 100.0)),
            NumberStyle::Scientific => format!("{:.*e}", self.fraction_digits, value),
        }
    }

    /// Parse back what `format` produced. Strips grouping
    /// separators, `$`, and `%` (a percent divides by 100).
    pub fn parse(&self, text: &str) -> Option<f64> {
        let mut cleaned: String = text
            .chars()
            .filter(|c| *c != ',' && *c != '$' && !c.is_whitespace())
            .collect();
        let percent = cleaned.ends_with('%');
        if percent {
            cleaned.pop();
        }
        let value: f64 = cleaned.parse().ok()?;
        Some(if percent { value / 100.0 } else { value })
    }
}

/// Byte counts in the Finder shape: "512 B", "1.5 KB",
/// "2.0 MB". One decimal above bytes, no trailing zeros on
/// whole values.
pub struct ByteCountFormatter2;

impl ByteCountFormatter2 {
    pub fn format(bytes: u64) -> String {
        const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
        if bytes < 1024 {
            return format!("{bytes} B");
        }
        let mut value = bytes as f64;
        let mut unit = 0usize;
        while value >= 1024.0 && unit < UNITS.len() - 1 {
            value /= 1024.0;
            unit += 1;
        }
        if value.fract() == 0.0 {
            format!("{value:.0} {}", UNITS[unit])
        } else {
            format!("{value:.1} {}", UNITS[unit])
        }
    }
}

/// A measurement formatter: a value rounded to two decimals
/// plus its unit, as in "5.00 km".
pub struct MeasurementFormatter2;

impl MeasurementFormatter2 {
    pub fn format(value: f64, unit: &str) -> String {
        format!("{value:.2} {unit}")
    }
}

// ---------------------------------------------------------------
// Regex round 2
// ---------------------------------------------------------------

/// A regex with named capture groups. The pattern may use
/// `(?<name>...)`; the builder strips the names before the
/// pattern reaches `NSRegularExpression` and maps group indices
/// back onto names in order of appearance. No `Debug` impl:
/// `NSRegularExpression` does not implement it.
pub struct RegexBuilder2 {
    inner: NSRegularExpression,
    names: Vec<String>,
    pattern: String,
}

impl RegexBuilder2 {
    pub fn new(pattern: &str) -> Result<Self, RegexError> {
        let (stripped, names) = strip_group_names(pattern);
        let inner = NSRegularExpression::new(&stripped)?;
        Ok(Self {
            inner,
            names,
            pattern: pattern.to_string(),
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    pub fn group_names(&self) -> &[String] {
        &self.names
    }

    /// The first match with its named groups, or None.
    pub fn first_match_named(&self, text: &str) -> Option<HashMap<String, String>> {
        let m = self.inner.first_match(text)?;
        let mut out = HashMap::new();
        for (i, name) in self.names.iter().enumerate() {
            if let Some(Some((start, end))) = m.groups.get(i) {
                let start = *start as usize;
                let end = *end as usize;
                if start <= end && end <= text.len() {
                    out.insert(name.clone(), text[start..end].to_string());
                }
            }
        }
        Some(out)
    }

    /// Split the text on the pattern, like components separated
    /// by the match.
    pub fn split(&self, text: &str) -> Vec<String> {
        let matches = self.inner.matches_in(text);
        let mut out = Vec::new();
        let mut last = 0usize;
        for m in &matches {
            let (start, end) = m.range;
            let (start, end) = (start as usize, end as usize);
            out.push(text[last..start].to_string());
            last = end;
        }
        out.push(text[last..].to_string());
        out
    }

    /// Replace every match with `template`: `$name` and `$1`
    /// are group values, `$$` is a literal `$`, `$0` is the
    /// whole match.
    pub fn replacing(&self, text: &str, template: &str) -> String {
        let matches = self.inner.matches_in(text);
        let mut out = String::new();
        let mut last = 0usize;
        for m in &matches {
            let (start, end) = m.range;
            let (start, end) = (start as usize, end as usize);
            out.push_str(&text[last..start]);
            out.push_str(&self.expand(template, text, m));
            last = end;
        }
        out.push_str(&text[last..]);
        out
    }

    fn expand(&self, template: &str, text: &str, m: &super::regex::RegexMatch) -> String {
        let mut out = String::new();
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '$' {
                out.push(c);
                continue;
            }
            match chars.peek() {
                Some('$') => {
                    chars.next();
                    out.push('$');
                }
                Some('0') => {
                    chars.next();
                    let (s, e) = m.range;
                    out.push_str(&text[s as usize..e as usize]);
                }
                Some(d) if d.is_ascii_digit() => {
                    let digit = chars.next().unwrap();
                    let index = digit as usize - '0' as usize;
                    if let Some(Some((s, e))) = m.groups.get(index - 1) {
                        out.push_str(&text[*s as usize..*e as usize]);
                    }
                }
                Some(_) => {
                    // $name: letters, digits, underscores.
                    let mut name = String::new();
                    while let Some(&c) = chars.peek() {
                        if c.is_alphanumeric() || c == '_' {
                            name.push(c);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(pos) = self.names.iter().position(|n| *n == name) {
                        if let Some(Some((s, e))) = m.groups.get(pos) {
                            out.push_str(&text[*s as usize..*e as usize]);
                        }
                    }
                }
                None => out.push('$'),
            }
        }
        out
    }
}

/// Strip `(?<name>` groups down to plain `(` and return the
/// stripped pattern plus the names in order.
fn strip_group_names(pattern: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut names = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '(' && chars.peek() == Some(&'?') {
            // Look ahead for `(?<name>`.
            let mut ahead = chars.clone();
            ahead.next(); // '?'
            if ahead.peek() == Some(&'<') {
                ahead.next(); // '<'
                let mut name = String::new();
                let mut closed = false;
                for ch in ahead {
                    if ch == '>' {
                        closed = true;
                        break;
                    }
                    name.push(ch);
                }
                if closed && !name.is_empty() {
                    // Consume `?<name>` from the real iterator.
                    chars.next(); // '?'
                    chars.next(); // '<'
                    for _ in 0..name.chars().count() {
                        chars.next();
                    }
                    chars.next(); // '>'
                    names.push(name);
                    out.push('(');
                    continue;
                }
            }
        }
        out.push(c);
    }
    (out, names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_queue_drain_respects_dependencies() {
        let mut queue = OperationQueue2::new();
        queue
            .add_operation("fetch", &[], || "fetched".to_string())
            .unwrap();
        queue
            .add_operation("parse", &["fetch"], || "parsed".to_string())
            .unwrap();
        queue
            .add_operation("render", &["parse"], || "rendered".to_string())
            .unwrap();
        queue.add_barrier("save", || "saved".to_string()).unwrap();
        queue
            .add_operation("notify", &["save"], || "notified".to_string())
            .unwrap();
        let order = queue.drain().unwrap();
        assert_eq!(order, vec!["fetch", "parse", "render", "save", "notify"]);
        assert_eq!(queue.result_for("parse"), Some("parsed"));
        assert_eq!(queue.pending_count(), 0);
    }

    #[test]
    fn operation_queue_errors_are_typed() {
        let mut queue = OperationQueue2::new();
        queue
            .add_operation("a", &["missing"], || String::new())
            .unwrap();
        assert_eq!(
            queue.drain(),
            Err(Operation2Error::UnknownDependency("missing".to_string()))
        );
        let mut queue = OperationQueue2::new();
        queue
            .add_operation("a", &["b"], || String::new())
            .unwrap();
        queue
            .add_operation("b", &["a"], || String::new())
            .unwrap();
        assert!(matches!(queue.drain(), Err(Operation2Error::Cycle(_))));
        let mut queue = OperationQueue2::new();
        queue
            .add_operation("a", &[], || String::new())
            .unwrap();
        assert_eq!(
            queue.add_operation("a", &[], || String::new()),
            Err(Operation2Error::DuplicateName("a".to_string()))
        );
        assert!(queue.cancel("a"));
        assert!(!queue.cancel("a"));
        assert_eq!(queue.drain().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn runloop_observers_fire_in_activity_order() {
        let mut runloop = RunLoop2::new();
        let entry = runloop.add_observer(RunLoopActivity::Entry);
        let waiting = runloop.add_observer(RunLoopActivity::BeforeWaiting);
        let exit = runloop.add_observer(RunLoopActivity::Exit);
        runloop.run_mode("default");
        runloop.run_mode("tracking");
        assert_eq!(runloop.fired_count(entry), Some(2));
        assert_eq!(runloop.fired_count(waiting), Some(2));
        assert_eq!(runloop.fired_count(exit), Some(2));
        assert_eq!(
            runloop.log()[0], "default:entry",
            "log starts with mode and first activity"
        );
        assert_eq!(runloop.log()[5], "default:exit");
        assert_eq!(runloop.log()[6], "tracking:entry");
        assert!(runloop.remove_observer(waiting));
        runloop.run_mode("default");
        assert_eq!(runloop.fired_count(waiting), None);
        assert_eq!(runloop.fired_count(entry), Some(3));
        let results = runloop.perform_in_modes(&["default", "tracking"], |mode| {
            format!("ran in {mode}")
        });
        assert_eq!(results, vec!["ran in default", "ran in tracking"]);
    }

    #[test]
    fn number_formatter_styles_and_round_trip() {
        let decimal = NSNumberFormatter2::new(NumberStyle::Decimal, 2);
        assert_eq!(decimal.format(1_234_567.89), "1,234,567.89");
        assert_eq!(decimal.format(-42.5), "-42.50");
        assert_eq!(decimal.format(7.0), "7.00");
        assert_eq!(decimal.parse("1,234,567.89"), Some(1_234_567.89));
        let currency = NSNumberFormatter2::new(NumberStyle::Currency, 2);
        assert_eq!(currency.format(1234.5), "$1,234.50");
        assert_eq!(currency.parse("$1,234.50"), Some(1234.5));
        let percent = NSNumberFormatter2::new(NumberStyle::Percent, 1);
        assert_eq!(percent.format(0.42), "42.0%");
        assert_eq!(percent.parse("42.0%"), Some(0.42));
        let scientific = NSNumberFormatter2::new(NumberStyle::Scientific, 2);
        assert_eq!(scientific.format(1234.0), "1.23e3");
        let whole = NSNumberFormatter2::new(NumberStyle::Decimal, 0);
        assert_eq!(whole.format(1234.9), "1,235");
    }

    #[test]
    fn byte_count_and_measurement_formatters() {
        assert_eq!(ByteCountFormatter2::format(512), "512 B");
        assert_eq!(ByteCountFormatter2::format(1023), "1023 B");
        assert_eq!(ByteCountFormatter2::format(1536), "1.5 KB");
        assert_eq!(ByteCountFormatter2::format(2048), "2 KB");
        assert_eq!(ByteCountFormatter2::format(2_097_152), "2 MB");
        assert_eq!(ByteCountFormatter2::format(1_610_612_736), "1.5 GB");
        assert_eq!(MeasurementFormatter2::format(5.0, "km"), "5.00 km");
        assert_eq!(MeasurementFormatter2::format(1.5, "kg"), "1.50 kg");
    }

    #[test]
    fn regex_builder_named_groups_split_and_replace() {
        let re = RegexBuilder2::new(r"(?<area>\d+)-(?<number>\d+)").unwrap();
        assert_eq!(re.group_names(), vec!["area", "number"]);
        let m = re
            .first_match_named("call 415-5550132 now")
            .expect("match");
        assert_eq!(m.get("area"), Some(&"415".to_string()));
        assert_eq!(m.get("number"), Some(&"5550132".to_string()));
        assert_eq!(
            re.split("one 415-5550132 two 212-5550000 three"),
            vec![
                "one ".to_string(),
                " two ".to_string(),
                " three".to_string()
            ]
        );
        assert_eq!(
            re.replacing("call 415-5550132", "($area) $number"),
            "call (415) 5550132"
        );
        assert_eq!(
            re.replacing("call 415-5550132", "$2-$1"),
            "call 5550132-415"
        );
        assert_eq!(
            re.replacing("call 415-5550132", "$$ $0"),
            "call $ 415-5550132"
        );
        // A pattern with no named groups still works.
        let plain = RegexBuilder2::new(r"\d+").unwrap();
        assert!(plain.group_names().is_empty());
        assert_eq!(
            plain.split("a1b22c"),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
    }
}
