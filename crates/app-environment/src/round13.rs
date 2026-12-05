//! App-environment round 13: background task assertions,
//! share extension activation, document provider
//! enumeration, and user activity continuation.
//!
//! Four system contracts decide what an app may do while
//! it is not frontmost. A background task assertion buys
//! a bounded grace period; the expiration handler fires
//! before the deadline so the app can finish cleanly, and
//! assertions left open past it are force-ended. A share
//! extension declares an activation rule over attachment
//! types and counts; the share sheet shows it only when
//! the incoming items satisfy the rule. A document
//! provider enumerates its container in pages, and the
//! system stops when a page comes back short. A user
//! activity continues on another device only when the
//! receiving app declares the activity type and the
//! activity is eligible for handoff. This round models
//! all four contracts with caller-clocked time.

/// One live background task assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgAssertion13 {
    pub id: u64,
    pub name: String,
    pub began_at: u64,
    pub deadline: u64,
    pub expiration_fired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgEvent13 {
    /// The expiration handler fires at deadline minus the
    /// warning lead.
    ExpirationWarning { id: u64 },
    /// The assertion hit its deadline still open and was
    /// force-ended.
    ForceEnded { id: u64 },
}

/// Background task assertions with a warning lead before
/// each deadline.
#[derive(Debug, Clone)]
pub struct BackgroundTasks13 {
    warning_lead: u64,
    next_id: u64,
    live: Vec<BgAssertion13>,
    ended: Vec<u64>,
}

impl BackgroundTasks13 {
    pub fn new(warning_lead: u64) -> Self {
        BackgroundTasks13 { warning_lead, next_id: 1, live: Vec::new(), ended: Vec::new() }
    }

    /// Begin an assertion granted `budget` seconds from
    /// `now`. Returns the assertion id.
    pub fn begin13(&mut self, name: &str, now: u64, budget: u64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.live.push(BgAssertion13 {
            id,
            name: name.to_string(),
            began_at: now,
            deadline: now + budget,
            expiration_fired: false,
        });
        id
    }

    /// End an assertion cleanly. Ending an unknown or
    /// already-ended id is a no-op returning false.
    pub fn end13(&mut self, id: u64) -> bool {
        if let Some(pos) = self.live.iter().position(|a| a.id == id) {
            self.live.remove(pos);
            self.ended.push(id);
            true
        } else {
            false
        }
    }

    /// Advance the clock: fire expiration warnings whose
    /// lead point passed, force-end assertions at their
    /// deadlines. Events come back in deadline order.
    pub fn tick13(&mut self, now: u64) -> Vec<BgEvent13> {
        let mut events = Vec::new();
        let mut order: Vec<usize> = (0..self.live.len()).collect();
        order.sort_by_key(|i| self.live[*i].deadline);
        let mut force_ended = Vec::new();
        for i in order {
            let a = &mut self.live[i];
            if now >= a.deadline {
                force_ended.push(a.id);
                events.push(BgEvent13::ForceEnded { id: a.id });
            } else if !a.expiration_fired && now + self.warning_lead >= a.deadline {
                a.expiration_fired = true;
                events.push(BgEvent13::ExpirationWarning { id: a.id });
            }
        }
        for id in force_ended {
            self.end13(id);
        }
        events
    }

    /// Seconds of background time remaining: the earliest
    /// live deadline minus now, or none when no assertion
    /// is live.
    pub fn time_remaining13(&self, now: u64) -> Option<u64> {
        self.live.iter().map(|a| a.deadline.saturating_sub(now)).min()
    }

    pub fn live_count13(&self) -> usize {
        self.live.len()
    }
}

/// One incoming share item's attachment types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareItem13 {
    pub types: Vec<String>,
}

/// A share extension activation rule: the share sheet
/// shows the extension when every requirement holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationRule13 {
    /// Type the rule counts, e.g. "public.image".
    pub counted_type: String,
    pub min_count: usize,
    pub max_count: usize,
    /// Types that must each appear at least once across
    /// the items.
    pub required_types: Vec<String>,
    /// The extension accepts text-only shares.
    pub supports_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationVerdict13 {
    Shown,
    TooFew { have: usize, need: usize },
    TooMany { have: usize, max: usize },
    MissingType { type_name: String },
    TextOnlyUnsupported,
}

/// Evaluate a share activation rule against incoming
/// items. A type matches when an item carries it or a
/// subtype (prefix "type." in the UTI hierarchy, e.g.
/// "public.jpeg" conforms to "public.image" by the
/// caller's conformance list passed as `conforms`).
pub fn evaluate_activation13(
    rule: &ActivationRule13,
    items: &[ShareItem13],
    conforms: &dyn Fn(&str, &str) -> bool,
) -> ActivationVerdict13 {
    let text_only = !items.is_empty()
        && items.iter().all(|i| i.types.iter().all(|t| conforms(t, "public.text")));
    if text_only && !rule.supports_text {
        return ActivationVerdict13::TextOnlyUnsupported;
    }
    let counted = items
        .iter()
        .filter(|i| i.types.iter().any(|t| conforms(t, &rule.counted_type)))
        .count();
    if counted < rule.min_count {
        return ActivationVerdict13::TooFew { have: counted, need: rule.min_count };
    }
    if counted > rule.max_count {
        return ActivationVerdict13::TooMany { have: counted, max: rule.max_count };
    }
    for required in &rule.required_types {
        let present = items.iter().any(|i| i.types.iter().any(|t| conforms(t, required)));
        if !present {
            return ActivationVerdict13::MissingType { type_name: required.clone() };
        }
    }
    ActivationVerdict13::Shown
}

/// One entry in a document provider container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEntry13 {
    pub name: String,
    pub is_directory: bool,
    pub bytes: u64,
}

/// A document provider container enumerated in pages.
#[derive(Debug, Clone)]
pub struct DocumentProvider13 {
    entries: Vec<ProviderEntry13>,
}

impl DocumentProvider13 {
    pub fn new(mut entries: Vec<ProviderEntry13>) -> Self {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        DocumentProvider13 { entries }
    }

    /// One page of enumeration starting at `offset`.
    /// Returns the page and whether more entries follow;
    /// a short page (fewer than `page_size`) ends the
    /// enumeration, matching the system contract.
    pub fn enumerate_page13(&self, offset: usize, page_size: usize) -> (Vec<ProviderEntry13>, bool) {
        if page_size == 0 || offset >= self.entries.len() {
            return (Vec::new(), false);
        }
        let end = (offset + page_size).min(self.entries.len());
        let page = self.entries[offset..end].to_vec();
        let more = page.len() == page_size && end < self.entries.len();
        (page, more)
    }

    /// Enumerate everything by paging, returning the
    /// entries and the number of pages fetched.
    pub fn enumerate_all13(&self, page_size: usize) -> (Vec<ProviderEntry13>, usize) {
        let mut all = Vec::new();
        let mut pages = 0usize;
        let mut offset = 0usize;
        loop {
            let (page, more) = self.enumerate_page13(offset, page_size);
            pages += 1;
            offset += page.len();
            all.extend(page);
            if !more {
                break;
            }
        }
        (all, pages)
    }
}

/// A user activity offered for continuation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserActivity13 {
    pub activity_type: String,
    pub title: String,
    pub eligible_for_handoff: bool,
    pub eligible_for_search: bool,
    pub needs_save: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuationVerdict13 {
    Continue,
    /// The receiving app does not declare this type.
    UndeclaredType,
    /// The activity opted out of handoff.
    NotEligible,
    /// The activity has unsaved state; the sender must
    /// save before it can continue.
    NeedsSave,
}

/// Decide whether `activity` continues into an app
/// declaring `declared_types`.
pub fn continuation_verdict13(
    activity: &UserActivity13,
    declared_types: &[String],
) -> ContinuationVerdict13 {
    if !declared_types.iter().any(|t| t == &activity.activity_type) {
        return ContinuationVerdict13::UndeclaredType;
    }
    if !activity.eligible_for_handoff {
        return ContinuationVerdict13::NotEligible;
    }
    if activity.needs_save {
        return ContinuationVerdict13::NeedsSave;
    }
    ContinuationVerdict13::Continue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiration_warning_fires_at_the_lead_point_once() {
        let mut bg = BackgroundTasks13::new(5);
        let id = bg.begin13("upload", 100, 30);
        assert!(bg.tick13(124).is_empty());
        assert_eq!(bg.tick13(125), vec![BgEvent13::ExpirationWarning { id }]);
        assert!(bg.tick13(126).is_empty(), "warning fires once");
        assert_eq!(bg.time_remaining13(126), Some(4));
    }

    #[test]
    fn assertions_force_end_at_deadline_and_end_cleanly_before() {
        let mut bg = BackgroundTasks13::new(5);
        let a = bg.begin13("a", 0, 10);
        let b = bg.begin13("b", 0, 20);
        assert!(bg.end13(a));
        assert!(!bg.end13(a), "double end is a no-op");
        assert_eq!(bg.tick13(20), vec![BgEvent13::ForceEnded { id: b }]);
        assert_eq!(bg.live_count13(), 0);
        assert_eq!(bg.time_remaining13(20), None);
    }

    #[test]
    fn events_come_back_in_deadline_order() {
        let mut bg = BackgroundTasks13::new(100);
        let late = bg.begin13("late", 0, 50);
        let early = bg.begin13("early", 0, 10);
        assert_eq!(
            bg.tick13(60),
            vec![BgEvent13::ForceEnded { id: early }, BgEvent13::ForceEnded { id: late }]
        );
    }

    fn conforms(t: &str, parent: &str) -> bool {
        t == parent
            || (parent == "public.image" && (t == "public.jpeg" || t == "public.png"))
            || (parent == "public.text" && t == "public.plain-text")
    }

    fn rule() -> ActivationRule13 {
        ActivationRule13 {
            counted_type: "public.image".into(),
            min_count: 1,
            max_count: 3,
            required_types: vec![],
            supports_text: false,
        }
    }

    fn item(types: &[&str]) -> ShareItem13 {
        ShareItem13 { types: types.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn activation_counts_conforming_types() {
        let items = vec![item(&["public.jpeg"]), item(&["public.png"])];
        assert_eq!(evaluate_activation13(&rule(), &items, &conforms), ActivationVerdict13::Shown);
    }

    #[test]
    fn activation_enforces_count_bounds() {
        let many: Vec<ShareItem13> = (0..4).map(|_| item(&["public.jpeg"])).collect();
        assert_eq!(
            evaluate_activation13(&rule(), &many, &conforms),
            ActivationVerdict13::TooMany { have: 4, max: 3 }
        );
        assert_eq!(
            evaluate_activation13(&rule(), &[], &conforms),
            ActivationVerdict13::TooFew { have: 0, need: 1 }
        );
    }

    #[test]
    fn activation_requires_declared_types_and_text_support() {
        let mut r = rule();
        r.required_types = vec!["public.url".into()];
        assert_eq!(
            evaluate_activation13(&r, &[item(&["public.jpeg"])], &conforms),
            ActivationVerdict13::MissingType { type_name: "public.url".into() }
        );
        assert_eq!(
            evaluate_activation13(&rule(), &[item(&["public.plain-text"])], &conforms),
            ActivationVerdict13::TextOnlyUnsupported
        );
    }

    fn provider() -> DocumentProvider13 {
        DocumentProvider13::new(
            (0..7)
                .map(|i| ProviderEntry13 { name: format!("f{i}"), is_directory: i == 0, bytes: 10 })
                .collect(),
        )
    }

    #[test]
    fn enumeration_pages_until_a_short_page() {
        let p = provider();
        let (page1, more1) = p.enumerate_page13(0, 3);
        assert_eq!(page1.len(), 3);
        assert!(more1);
        let (page3, more3) = p.enumerate_page13(6, 3);
        assert_eq!(page3.len(), 1);
        assert!(!more3);
        let (all, pages) = p.enumerate_all13(3);
        assert_eq!(all.len(), 7);
        assert_eq!(pages, 3);
        assert_eq!(all[0].name, "f0");
    }

    #[test]
    fn exact_multiple_ends_on_the_full_final_page() {
        let p = DocumentProvider13::new(
            (0..6)
                .map(|i| ProviderEntry13 { name: format!("f{i}"), is_directory: false, bytes: 1 })
                .collect(),
        );
        let (all, pages) = p.enumerate_all13(3);
        assert_eq!(all.len(), 6);
        assert_eq!(pages, 2, "the second full page reaches the end and stops");
        let (empty, more) = p.enumerate_page13(6, 3);
        assert!(empty.is_empty() && !more);
    }

    #[test]
    fn continuation_needs_declaration_eligibility_and_saved_state() {
        let declared = vec!["com.example.edit".to_string()];
        let mut act = UserActivity13 {
            activity_type: "com.example.edit".into(),
            title: "Draft".into(),
            eligible_for_handoff: true,
            eligible_for_search: false,
            needs_save: false,
        };
        assert_eq!(continuation_verdict13(&act, &declared), ContinuationVerdict13::Continue);
        act.needs_save = true;
        assert_eq!(continuation_verdict13(&act, &declared), ContinuationVerdict13::NeedsSave);
        act.needs_save = false;
        act.eligible_for_handoff = false;
        assert_eq!(continuation_verdict13(&act, &declared), ContinuationVerdict13::NotEligible);
        act.activity_type = "com.other.view".into();
        assert_eq!(continuation_verdict13(&act, &declared), ContinuationVerdict13::UndeclaredType);
    }
}
