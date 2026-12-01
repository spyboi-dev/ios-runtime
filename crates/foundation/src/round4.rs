//! Foundation round 10: operation queue round 3, runloop
//! round 3, formatters round 3, regex round 3.
//!
//! Milestone 67. These extend the round 1 and round 2 types
//! in `operation.rs`, `runloop.rs`, `formatter.rs`, and
//! `regex.rs`: the queue adds priority lanes with batched
//! draining and progress, the runloop adds mode-filtered
//! timers with a next-fire query, the formatters add
//! relative dates, durations, lists, and ordinals, and the
//! regex wrapper adds text extraction, first-match
//! replacement, splitting, and full-match checks. Everything
//! runs on caller-driven clocks; nothing sleeps.

use super::operation::OperationPriority;
use super::regex::{NSRegularExpression, RegexError};
use super::runloop::RunLoopMode;
use std::fmt;

// ---------------------------------------------------------------
// Operation queue round 3
// ---------------------------------------------------------------

/// Errors from the round 3 operation queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation3Error {
    UnknownDependency(String),
    Cycle(String),
    DuplicateName(String),
    UnknownOperation(String),
}

impl fmt::Display for Operation3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownDependency(name) => write!(f, "unknown dependency {name}"),
            Self::Cycle(name) => write!(f, "dependency cycle at {name}"),
            Self::DuplicateName(name) => write!(f, "duplicate operation {name}"),
            Self::UnknownOperation(name) => write!(f, "unknown operation {name}"),
        }
    }
}

impl std::error::Error for Operation3Error {}

struct Operation3 {
    name: String,
    priority: OperationPriority,
    dependencies: Vec<String>,
    cancelled: bool,
    run: Box<dyn FnMut() -> i64>,
}

/// An operation queue with priority lanes. Ready operations
/// run highest priority first; ties keep add order. A
/// cancelled operation counts as finished for its dependents,
/// so a dependent still runs. `drain_batch` caps how many
/// operations one call runs, the way
/// `maxConcurrentOperationCount` caps a real queue.
pub struct OperationQueue3 {
    operations: Vec<Operation3>,
    completed: Vec<(String, i64)>,
    skipped: Vec<String>,
    total_added: usize,
}

impl Default for OperationQueue3 {
    fn default() -> Self {
        Self {
            operations: Vec::new(),
            completed: Vec::new(),
            skipped: Vec::new(),
            total_added: 0,
        }
    }
}

impl OperationQueue3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_operation<F>(
        &mut self,
        name: &str,
        priority: OperationPriority,
        dependencies: &[&str],
        run: F,
    ) -> Result<(), Operation3Error>
    where
        F: FnMut() -> i64 + 'static,
    {
        if self.operations.iter().any(|op| op.name == name)
            || self.completed.iter().any(|(n, _)| n == name)
            || self.skipped.iter().any(|n| n == name)
        {
            return Err(Operation3Error::DuplicateName(name.to_string()));
        }
        self.operations.push(Operation3 {
            name: name.to_string(),
            priority,
            dependencies: dependencies.iter().map(|d| d.to_string()).collect(),
            cancelled: false,
            run: Box::new(run),
        });
        self.total_added += 1;
        Ok(())
    }

    /// Cancel a pending operation by name. The operation is
    /// skipped at drain time and still counts as finished
    /// for dependents.
    pub fn cancel(&mut self, name: &str) -> Result<(), Operation3Error> {
        match self.operations.iter_mut().find(|op| op.name == name) {
            Some(op) => {
                op.cancelled = true;
                Ok(())
            }
            None => Err(Operation3Error::UnknownOperation(name.to_string())),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.operations.len()
    }

    pub fn completed_count(&self) -> usize {
        self.completed.len()
    }

    pub fn skipped_count(&self) -> usize {
        self.skipped.len()
    }

    /// Fraction of added operations that have finished
    /// (completed or skipped), 0.0 to 1.0. An empty queue
    /// reports 1.0.
    pub fn progress(&self) -> f64 {
        if self.total_added == 0 {
            return 1.0;
        }
        (self.completed.len() + self.skipped.len()) as f64 / self.total_added as f64
    }

    pub fn result_for(&self, name: &str) -> Option<i64> {
        self.completed
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    pub fn completed_names(&self) -> Vec<String> {
        self.completed.iter().map(|(n, _)| n.clone()).collect()
    }

    fn is_finished(&self, name: &str) -> bool {
        self.completed.iter().any(|(n, _)| n == name)
            || self.skipped.iter().any(|n| n == name)
    }

    /// Run at most `max` ready operations and return how many
    /// ran. Cancelled operations are skipped without counting
    /// against `max`. Errors when nothing is ready but work
    /// remains: a missing dependency or a cycle.
    pub fn drain_batch(&mut self, max: usize) -> Result<usize, Operation3Error> {
        let mut ran = 0usize;
        loop {
            if self.operations.is_empty() || ran >= max {
                return Ok(ran);
            }
            // Highest priority ready operation; ties keep add
            // order because `max_by` is not used, the scan
            // keeps the first best.
            let mut best: Option<usize> = None;
            for (i, op) in self.operations.iter().enumerate() {
                if !op.dependencies.iter().all(|d| self.is_finished(d)) {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some(b) => op.priority > self.operations[b].priority,
                };
                if better {
                    best = Some(i);
                }
            }
            let Some(index) = best else {
                let first = &self.operations[0];
                let missing = first
                    .dependencies
                    .iter()
                    .find(|d| !self.is_finished(d));
                return Err(match missing {
                    Some(d) => {
                        if self.operations.iter().any(|op| &op.name == d) {
                            Operation3Error::Cycle(first.name.clone())
                        } else {
                            Operation3Error::UnknownDependency(d.clone())
                        }
                    }
                    None => Operation3Error::Cycle(first.name.clone()),
                });
            };
            let mut op = self.operations.remove(index);
            if op.cancelled {
                self.skipped.push(op.name);
            } else {
                let value = (op.run)();
                self.completed.push((op.name, value));
                ran += 1;
            }
        }
    }

    /// Run every pending operation. Returns the completion
    /// order of the operations that ran.
    pub fn drain(&mut self) -> Result<Vec<String>, Operation3Error> {
        self.drain_batch(usize::MAX)?;
        Ok(self.completed_names())
    }
}

// ---------------------------------------------------------------
// Runloop round 3
// ---------------------------------------------------------------

/// One mode-filtered timer in the round 3 runloop.
#[derive(Debug, Clone)]
struct Timer3 {
    id: u64,
    name: String,
    fire_date: f64,
    interval: f64,
    repeats: bool,
    modes: Vec<RunLoopMode>,
    valid: bool,
}

/// A runloop whose timers fire only in their listed modes,
/// on a caller-driven clock. `Common` in a timer's mode list
/// matches every mode, the way `kCFRunLoopCommonModes`
/// behaves. Sources fire in registration order.
pub struct RunLoop3 {
    now: f64,
    mode: RunLoopMode,
    timers: Vec<Timer3>,
    next_timer: u64,
    sources: Vec<String>,
    /// (timer name, scheduled fire date) of every firing.
    pub fired: Vec<(String, f64)>,
    /// Input sources fired, in order.
    pub performed_sources: Vec<String>,
}

impl Default for RunLoop3 {
    fn default() -> Self {
        Self::new()
    }
}

impl RunLoop3 {
    pub fn new() -> Self {
        Self {
            now: 0.0,
            mode: RunLoopMode::Default,
            timers: Vec::new(),
            next_timer: 1,
            sources: Vec::new(),
            fired: Vec::new(),
            performed_sources: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn mode(&self) -> RunLoopMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: RunLoopMode) {
        self.mode = mode;
    }

    /// Schedule a timer for the given modes. An empty mode
    /// list means the default mode.
    pub fn schedule_timer(
        &mut self,
        name: &str,
        fire_date: f64,
        interval: f64,
        repeats: bool,
        modes: &[RunLoopMode],
    ) -> u64 {
        let id = self.next_timer;
        self.next_timer += 1;
        self.timers.push(Timer3 {
            id,
            name: name.to_string(),
            fire_date,
            interval,
            repeats,
            modes: if modes.is_empty() {
                vec![RunLoopMode::Default]
            } else {
                modes.to_vec()
            },
            valid: true,
        });
        id
    }

    pub fn invalidate_timer(&mut self, id: u64) -> bool {
        match self.timers.iter_mut().find(|t| t.id == id) {
            Some(timer) => {
                let was = timer.valid;
                timer.valid = false;
                was
            }
            None => false,
        }
    }

    fn mode_matches(&self, timer: &Timer3) -> bool {
        timer.modes.contains(&RunLoopMode::Common) || timer.modes.contains(&self.mode)
    }

    /// The earliest fire date among valid timers that can
    /// fire in the current mode.
    pub fn next_fire_date(&self) -> Option<f64> {
        self.timers
            .iter()
            .filter(|t| t.valid && self.mode_matches(t))
            .map(|t| t.fire_date)
            .fold(None, |best: Option<f64>, date| match best {
                None => Some(date),
                Some(b) => Some(b.min(date)),
            })
    }

    pub fn valid_timer_count(&self) -> usize {
        self.timers.iter().filter(|t| t.valid).count()
    }

    /// Advance the clock to `t`, firing due timers that match
    /// the current mode, in fire-date order. A repeating
    /// timer fires once per advance and reschedules.
    pub fn advance_to(&mut self, t: f64) {
        self.now = t;
        let mut due: Vec<(f64, u64)> = self
            .timers
            .iter()
            .filter(|timer| timer.valid && timer.fire_date <= t && self.mode_matches(timer))
            .map(|timer| (timer.fire_date, timer.id))
            .collect();
        due.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        for (fire_date, id) in due {
            let Some(timer) = self.timers.iter_mut().find(|timer| timer.id == id) else {
                continue;
            };
            if !timer.valid || timer.fire_date != fire_date {
                continue;
            }
            let name = timer.name.clone();
            self.fired.push((name, fire_date));
            if timer.repeats && timer.interval > 0.0 {
                timer.fire_date += timer.interval;
            } else {
                timer.valid = false;
            }
        }
    }

    pub fn add_input_source(&mut self, name: &str) {
        if !self.sources.iter().any(|s| s == name) {
            self.sources.push(name.to_string());
        }
    }

    /// Fire every registered source in registration order.
    /// Returns how many fired.
    pub fn perform_all_sources(&mut self) -> usize {
        let count = self.sources.len();
        for source in &self.sources {
            self.performed_sources.push(source.clone());
        }
        count
    }

    pub fn source_count(&self) -> usize {
        self.sources.len()
    }
}

// ---------------------------------------------------------------
// Formatters round 3
// ---------------------------------------------------------------

/// Relative date phrasing: "in 3 days", "2 hours ago",
/// "now". Units are seconds, minutes, hours, days, weeks,
/// and 30-day months; the largest unit that fits wins.
pub fn relative_date(delta_seconds: f64) -> String {
    let abs = delta_seconds.abs();
    if abs < 1.0 {
        return "now".to_string();
    }
    let (value, unit) = if abs < 60.0 {
        (abs as u64, "second")
    } else if abs < 3600.0 {
        ((abs / 60.0) as u64, "minute")
    } else if abs < 86_400.0 {
        ((abs / 3600.0) as u64, "hour")
    } else if abs < 604_800.0 {
        ((abs / 86_400.0) as u64, "day")
    } else if abs < 2_592_000.0 {
        ((abs / 604_800.0) as u64, "week")
    } else {
        ((abs / 2_592_000.0) as u64, "month")
    };
    let plural = if value == 1 { "" } else { "s" };
    if delta_seconds > 0.0 {
        format!("in {value} {unit}{plural}")
    } else {
        format!("{value} {unit}{plural} ago")
    }
}

/// Duration phrasing in the `DateComponentsFormatter`
/// abbreviated shape: "1h 2m 3s", skipping zero units. Zero
/// seconds is "0s"; a negative duration keeps its sign.
pub fn format_duration(seconds: f64) -> String {
    let negative = seconds < 0.0;
    let total = seconds.abs() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(format!("{secs}s"));
    }
    let sign = if negative { "-" } else { "" };
    format!("{sign}{}", parts.join(" "))
}

/// Duration as a clock reading: "1:02:03", or "2:03" under
/// an hour.
pub fn format_clock_duration(seconds: f64) -> String {
    let negative = seconds < 0.0;
    let total = seconds.abs() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    let sign = if negative { "-" } else { "" };
    if hours > 0 {
        format!("{sign}{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{sign}{minutes}:{secs:02}")
    }
}

/// A list in prose: "a", "a and b", "a, b, and c" with the
/// Oxford comma.
pub fn format_list(items: &[&str]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].to_string(),
        2 => format!("{} and {}", items[0], items[1]),
        _ => {
            let head = items[..items.len() - 1].join(", ");
            format!("{head}, and {}", items[items.len() - 1])
        }
    }
}

/// An ordinal: "1st", "2nd", "3rd", "4th", with 11, 12, and
/// 13 taking "th" in every hundred.
pub fn format_ordinal(value: u64) -> String {
    let suffix = match (value % 100, value % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{value}{suffix}")
}

// ---------------------------------------------------------------
// Regex round 3
// ---------------------------------------------------------------

fn utf16_to_char(chars: &[char], utf16_offset: usize) -> usize {
    let mut offset = 0usize;
    for (i, ch) in chars.iter().enumerate() {
        if offset == utf16_offset {
            return i;
        }
        offset += ch.len_utf16();
    }
    chars.len()
}

fn slice_utf16(chars: &[char], range: (u64, u64)) -> String {
    let start = utf16_to_char(chars, range.0 as usize);
    let end = utf16_to_char(chars, range.1 as usize);
    chars[start..end].iter().collect()
}

/// A regex wrapper with text-level helpers over
/// `NSRegularExpression`: matched strings, capture-group
/// strings, first-match replacement, splitting, and
/// full-match checks. Ranges from the engine are UTF-16
/// offsets; this wrapper converts them back to text.
pub struct Regex3 {
    inner: NSRegularExpression,
}

impl Regex3 {
    pub fn new(pattern: &str) -> Result<Self, RegexError> {
        Ok(Self {
            inner: NSRegularExpression::new(pattern)?,
        })
    }

    pub fn pattern(&self) -> &str {
        self.inner.pattern()
    }

    /// Every match as text, leftmost first.
    pub fn find_all_text(&self, text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        self.inner
            .matches_in(text)
            .iter()
            .map(|m| slice_utf16(&chars, m.range))
            .collect()
    }

    pub fn first_text(&self, text: &str) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        self.inner
            .first_match(text)
            .map(|m| slice_utf16(&chars, m.range))
    }

    /// Capture groups of the first match as text. A group
    /// that did not participate is `None`.
    pub fn first_groups_text(&self, text: &str) -> Option<Vec<Option<String>>> {
        let chars: Vec<char> = text.chars().collect();
        self.inner.first_match(text).map(|m| {
            m.groups
                .iter()
                .map(|g| g.map(|range| slice_utf16(&chars, range)))
                .collect()
        })
    }

    /// Number of capture groups in the pattern, read from
    /// the first match (0 when there is no match).
    pub fn group_count(&self, text: &str) -> usize {
        self.inner
            .first_match(text)
            .map(|m| m.groups.len())
            .unwrap_or(0)
    }

    /// True when a match covers the whole text.
    pub fn is_full_match(&self, text: &str) -> bool {
        match self.inner.first_match(text) {
            Some(m) => m.range == (0, text.encode_utf16().count() as u64),
            None => false,
        }
    }

    /// Replace only the first match. The template follows
    /// the engine's rules: `$0` whole match, `$1`..`$9`
    /// groups, `$$` a literal dollar.
    pub fn replace_first(&self, text: &str, template: &str) -> String {
        let Some(m) = self.inner.first_match(text) else {
            return text.to_string();
        };
        let chars: Vec<char> = text.chars().collect();
        let start = utf16_to_char(&chars, m.range.0 as usize);
        let end = utf16_to_char(&chars, m.range.1 as usize);
        let matched: String = chars[start..end].iter().collect();
        let replacement = self.inner.string_by_replacing_matches(&matched, template);
        let mut out: String = chars[..start].iter().collect();
        out.push_str(&replacement);
        out.extend(&chars[end..]);
        out
    }

    /// Split the text on every match. Empty pieces at the
    /// edges are kept, the way `components(separatedBy:)`
    /// keeps them.
    pub fn split_by(&self, text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let matches = self.inner.matches_in(text);
        if matches.is_empty() {
            return vec![text.to_string()];
        }
        let mut out = Vec::new();
        let mut cursor = 0usize;
        for m in &matches {
            let start = utf16_to_char(&chars, m.range.0 as usize);
            let end = utf16_to_char(&chars, m.range.1 as usize);
            out.push(chars[cursor..start].iter().collect());
            cursor = end;
        }
        out.push(chars[cursor..].iter().collect());
        out
    }

    /// Count matches through a callback, returning the
    /// callback's accumulated value.
    pub fn enumerate_matches<T, F: FnMut(T, &str) -> T>(
        &self,
        text: &str,
        init: T,
        mut visit: F,
    ) -> T {
        let mut acc = init;
        for matched in self.find_all_text(text) {
            acc = visit(acc, &matched);
        }
        acc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_queue3_priority_order() {
        let mut queue = OperationQueue3::new();
        queue
            .add_operation("low", OperationPriority::Low, &[], || 1)
            .unwrap();
        queue
            .add_operation("high", OperationPriority::High, &[], || 2)
            .unwrap();
        queue
            .add_operation("normal", OperationPriority::Normal, &[], || 3)
            .unwrap();
        let order = queue.drain().unwrap();
        assert_eq!(order, vec!["high", "normal", "low"]);
        assert_eq!(queue.result_for("high"), Some(2));
        assert_eq!(queue.progress(), 1.0);
    }

    #[test]
    fn operation_queue3_dependencies_and_batches() {
        let mut queue = OperationQueue3::new();
        queue
            .add_operation("first", OperationPriority::Normal, &[], || 10)
            .unwrap();
        queue
            .add_operation("second", OperationPriority::VeryHigh, &["first"], || 20)
            .unwrap();
        // One at a time: the dependency runs before the
        // higher-priority dependent.
        assert_eq!(queue.drain_batch(1).unwrap(), 1);
        assert_eq!(queue.completed_names(), vec!["first"]);
        assert_eq!(queue.pending_count(), 1);
        assert_eq!(queue.drain_batch(1).unwrap(), 1);
        assert_eq!(queue.completed_names(), vec!["first", "second"]);
        assert_eq!(queue.completed_count(), 2);
    }

    #[test]
    fn operation_queue3_cancel_counts_as_finished() {
        let mut queue = OperationQueue3::new();
        queue
            .add_operation("cancelled", OperationPriority::Normal, &[], || 1)
            .unwrap();
        queue
            .add_operation("dependent", OperationPriority::Normal, &["cancelled"], || 2)
            .unwrap();
        queue.cancel("cancelled").unwrap();
        let order = queue.drain().unwrap();
        assert_eq!(order, vec!["dependent"]);
        assert_eq!(queue.skipped_count(), 1);
        assert_eq!(queue.progress(), 1.0);
        assert!(matches!(
            queue.cancel("missing"),
            Err(Operation3Error::UnknownOperation(_))
        ));
    }

    #[test]
    fn operation_queue3_errors() {
        let mut queue = OperationQueue3::new();
        queue
            .add_operation("a", OperationPriority::Normal, &["ghost"], || 1)
            .unwrap();
        assert!(matches!(
            queue.drain(),
            Err(Operation3Error::UnknownDependency(_))
        ));
        let mut queue = OperationQueue3::new();
        queue
            .add_operation("a", OperationPriority::Normal, &[], || 1)
            .unwrap();
        assert!(matches!(
            queue.add_operation("a", OperationPriority::Normal, &[], || 2),
            Err(Operation3Error::DuplicateName(_))
        ));
    }

    #[test]
    fn runloop3_mode_filtered_timers() {
        let mut runloop = RunLoop3::new();
        runloop.schedule_timer("default", 5.0, 0.0, false, &[RunLoopMode::Default]);
        runloop.schedule_timer("tracking", 5.0, 0.0, false, &[RunLoopMode::Tracking]);
        runloop.schedule_timer("common", 3.0, 0.0, false, &[RunLoopMode::Common]);
        assert_eq!(runloop.next_fire_date(), Some(3.0));
        runloop.advance_to(10.0);
        // Tracking timer does not fire in the default mode.
        assert_eq!(
            runloop.fired,
            vec![("common".to_string(), 3.0), ("default".to_string(), 5.0)]
        );
        runloop.set_mode(RunLoopMode::Tracking);
        assert_eq!(runloop.next_fire_date(), Some(5.0));
        runloop.advance_to(10.0);
        assert_eq!(runloop.fired.len(), 3);
        assert_eq!(runloop.valid_timer_count(), 0);
    }

    #[test]
    fn runloop3_repeating_and_sources() {
        let mut runloop = RunLoop3::new();
        let id = runloop.schedule_timer("tick", 1.0, 2.0, true, &[]);
        runloop.advance_to(1.0);
        runloop.advance_to(3.0);
        runloop.advance_to(5.0);
        assert_eq!(runloop.fired.len(), 3);
        assert_eq!(runloop.next_fire_date(), Some(7.0));
        assert!(runloop.invalidate_timer(id));
        assert!(!runloop.invalidate_timer(id));
        assert_eq!(runloop.next_fire_date(), None);
        runloop.add_input_source("socket");
        runloop.add_input_source("socket");
        runloop.add_input_source("file");
        assert_eq!(runloop.source_count(), 2);
        assert_eq!(runloop.perform_all_sources(), 2);
        assert_eq!(runloop.performed_sources, vec!["socket", "file"]);
    }

    #[test]
    fn formatters_round3() {
        assert_eq!(relative_date(0.0), "now");
        assert_eq!(relative_date(30.0), "in 30 seconds");
        assert_eq!(relative_date(-3600.0), "1 hour ago");
        assert_eq!(relative_date(3.0 * 86_400.0), "in 3 days");
        assert_eq!(relative_date(-2.0 * 604_800.0), "2 weeks ago");
        assert_eq!(format_duration(3723.0), "1h 2m 3s");
        assert_eq!(format_duration(120.0), "2m");
        assert_eq!(format_duration(0.0), "0s");
        assert_eq!(format_duration(-90.0), "-1m 30s");
        assert_eq!(format_clock_duration(3723.0), "1:02:03");
        assert_eq!(format_clock_duration(123.0), "2:03");
        assert_eq!(format_list(&[]), "");
        assert_eq!(format_list(&["a"]), "a");
        assert_eq!(format_list(&["a", "b"]), "a and b");
        assert_eq!(format_list(&["a", "b", "c"]), "a, b, and c");
        assert_eq!(format_ordinal(1), "1st");
        assert_eq!(format_ordinal(2), "2nd");
        assert_eq!(format_ordinal(3), "3rd");
        assert_eq!(format_ordinal(11), "11th");
        assert_eq!(format_ordinal(12), "12th");
        assert_eq!(format_ordinal(23), "23rd");
        assert_eq!(format_ordinal(111), "111th");
    }

    #[test]
    fn regex3_text_helpers() {
        let regex = Regex3::new("[0-9]+").unwrap();
        assert_eq!(regex.find_all_text("a12 b3 c456"), vec!["12", "3", "456"]);
        assert_eq!(regex.first_text("a12 b3").as_deref(), Some("12"));
        assert_eq!(regex.first_text("no digits"), None);
        assert!(regex.is_full_match("12345"));
        assert!(!regex.is_full_match("123a"));
        let total = regex.enumerate_matches("1 22 333", 0usize, |acc, m| acc + m.len());
        assert_eq!(total, 6);
    }

    #[test]
    fn regex3_groups_replace_split() {
        let regex = Regex3::new("([a-z]+)([0-9]+)").unwrap();
        assert_eq!(regex.group_count("abc123"), 2);
        assert_eq!(
            regex.first_groups_text("abc123"),
            Some(vec![Some("abc".to_string()), Some("123".to_string())])
        );
        assert_eq!(regex.replace_first("abc123 def456", "$2$1"), "123abc def456");
        let comma = Regex3::new(", *").unwrap();
        assert_eq!(comma.split_by("a, b,c"), vec!["a", "b", "c"]);
        assert_eq!(comma.split_by("single"), vec!["single"]);
        assert_eq!(comma.split_by(",a"), vec!["", "a"]);
    }

    #[test]
    fn regex3_unicode_offsets() {
        // The emoji is two UTF-16 units; text extraction must
        // still slice on char boundaries.
        let regex = Regex3::new("[0-9]+").unwrap();
        assert_eq!(regex.find_all_text("a\u{1F600}42b"), vec!["42"]);
        assert_eq!(regex.replace_first("a\u{1F600}42b7", "N"), "a\u{1F600}Nb7");
    }
}
