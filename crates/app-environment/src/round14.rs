//! App-environment round 14: Siri intent handling,
//! CarPlay template management, call directory rules, and
//! sticker pack validation.
//!
//! A Siri intent moves through three phases. Resolution
//! answers each parameter: a value is ready, missing, in
//! need of disambiguation among candidates, unsupported,
//! or waiting on confirmation. Confirmation asks the user
//! to approve the fully resolved intent. Handling runs
//! the action and reports success, failure, or a request
//! to continue in the app. `IntentHandler14` models the
//! phases strictly: handling before every parameter
//! resolves is refused, a disambiguation answer must name
//! one of the offered candidates, confirmation is required
//! only when a parameter asked for it, and a donated
//! interaction is recorded only after a successful handle.
//!
//! CarPlay presents a stack of templates. The stack holds
//! at most five templates, the root cannot be popped, list
//! templates cap their items, and tab bar templates cap
//! their tabs. `CarPlayStack14` enforces the stack rules
//! and validates list and tab templates before they are
//! pushed.
//!
//! Call directory extensions load phone-number entries
//! that must arrive in ascending order without duplicates;
//! incremental loads add and remove entries against the
//! stored set. `CallDirectory14` validates full loads and
//! applies incremental changes, refusing any load that
//! would leave the directory unsorted or duplicated.
//!
//! Sticker packs ship at most 100 stickers, each a PNG,
//! JPEG, GIF, or APNG between 300x300 and 618x618 pixels
//! and at most 500 KB, with an accessibility description
//! for VoiceOver. `validate_sticker_pack14` collects
//! every violation.

/// Resolution state of one intent parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution14 {
    /// A value is ready.
    Ready(String),
    /// The user must supply a value.
    NeedsValue,
    /// The user must pick one of these candidates.
    Disambiguation(Vec<String>),
    /// The parameter value is not supported.
    Unsupported,
    /// The value needs user confirmation.
    ConfirmationRequired(String),
}

/// Outcome of handling an intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleOutcome14 {
    Success,
    Failure,
    ContinueInApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentError14 {
    /// Handling was attempted before resolution finished.
    UnresolvedParameters { pending: Vec<String> },
    /// Confirmation was required but not given.
    ConfirmationMissing,
    /// A disambiguation answer named no offered candidate.
    BadDisambiguationChoice { parameter: String, choice: String },
    /// A parameter name the intent does not declare.
    UnknownParameter { parameter: String },
    /// The intent was already handled.
    AlreadyHandled,
    /// The user declined confirmation.
    ConfirmationDeclined,
}

/// One intent being resolved, confirmed, and handled.
#[derive(Debug, Clone)]
pub struct IntentHandler14 {
    pub name: String,
    parameters: Vec<(String, Resolution14)>,
    confirmed: bool,
    handled: Option<HandleOutcome14>,
    pub donations: usize,
}

impl IntentHandler14 {
    pub fn new14(name: &str, parameters: Vec<(String, Resolution14)>) -> Self {
        IntentHandler14 {
            name: name.to_string(),
            parameters,
            confirmed: false,
            handled: None,
            donations: 0,
        }
    }

    fn parameter_mut14(&mut self, name: &str) -> Result<&mut Resolution14, IntentError14> {
        self.parameters
            .iter_mut()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r)
            .ok_or_else(|| IntentError14::UnknownParameter {
                parameter: name.to_string(),
            })
    }

    /// Supply a value for a parameter that needs one (or
    /// replace an unsupported one).
    pub fn provide_value14(&mut self, name: &str, value: &str) -> Result<(), IntentError14> {
        let slot = self.parameter_mut14(name)?;
        *slot = Resolution14::Ready(value.to_string());
        Ok(())
    }

    /// Answer a disambiguation with one offered candidate.
    pub fn disambiguate14(&mut self, name: &str, choice: &str) -> Result<(), IntentError14> {
        let slot = self.parameter_mut14(name)?;
        match slot {
            Resolution14::Disambiguation(candidates) => {
                if candidates.iter().any(|c| c == choice) {
                    *slot = Resolution14::Ready(choice.to_string());
                    Ok(())
                } else {
                    Err(IntentError14::BadDisambiguationChoice {
                        parameter: name.to_string(),
                        choice: choice.to_string(),
                    })
                }
            }
            _ => Err(IntentError14::BadDisambiguationChoice {
                parameter: name.to_string(),
                choice: choice.to_string(),
            }),
        }
    }

    /// Parameters still blocking handling.
    pub fn pending14(&self) -> Vec<String> {
        self.parameters
            .iter()
            .filter(|(_, r)| !matches!(r, Resolution14::Ready(_)))
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// Whether any parameter asked for confirmation.
    pub fn needs_confirmation14(&self) -> bool {
        self.parameters
            .iter()
            .any(|(_, r)| matches!(r, Resolution14::ConfirmationRequired(_)))
    }

    /// Record the user's confirmation answer. Confirming
    /// settles confirmation-required parameters to ready;
    /// declining ends the intent.
    pub fn confirm14(&mut self, accepted: bool) -> Result<(), IntentError14> {
        if self.handled.is_some() {
            return Err(IntentError14::AlreadyHandled);
        }
        if !accepted {
            self.handled = Some(HandleOutcome14::Failure);
            return Err(IntentError14::ConfirmationDeclined);
        }
        self.confirmed = true;
        for (_, r) in &mut self.parameters {
            if let Resolution14::ConfirmationRequired(value) = r.clone() {
                *r = Resolution14::Ready(value);
            }
        }
        Ok(())
    }

    /// Handle the intent. Refuses until every parameter
    /// is ready and any required confirmation was given.
    /// A successful handle records one donation.
    pub fn handle14(&mut self, outcome: HandleOutcome14) -> Result<HandleOutcome14, IntentError14> {
        if self.handled.is_some() {
            return Err(IntentError14::AlreadyHandled);
        }
        if self.needs_confirmation14() && !self.confirmed {
            return Err(IntentError14::ConfirmationMissing);
        }
        let pending = self.pending14();
        if !pending.is_empty() {
            return Err(IntentError14::UnresolvedParameters { pending });
        }
        self.handled = Some(outcome);
        if outcome == HandleOutcome14::Success {
            self.donations += 1;
        }
        Ok(outcome)
    }

    pub fn outcome14(&self) -> Option<HandleOutcome14> {
        self.handled
    }
}

/// A CarPlay template on the presentation stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CarPlayTemplate14 {
    List {
        title: String,
        sections: Vec<Vec<String>>,
    },
    TabBar {
        tabs: Vec<String>,
    },
    Alert {
        title: String,
        actions: Vec<String>,
    },
    Map {
        buttons: Vec<String>,
    },
}

/// Maximum templates on the CarPlay stack.
pub const CARPLAY_MAX_STACK14: usize = 5;
/// Maximum items across a list template's sections.
pub const CARPLAY_MAX_LIST_ITEMS14: usize = 100;
/// Maximum tabs in a tab bar template.
pub const CARPLAY_MAX_TABS14: usize = 4;
/// Maximum actions on an alert template.
pub const CARPLAY_MAX_ALERT_ACTIONS14: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CarPlayError14 {
    /// The stack already holds five templates.
    StackFull,
    /// The root template cannot be popped.
    PopRoot,
    /// A list template over the item cap.
    TooManyListItems { items: usize },
    /// A tab bar template over the tab cap, or with none.
    BadTabCount { tabs: usize },
    /// An alert template over the action cap, or with none.
    BadActionCount { actions: usize },
    /// A template with an empty title.
    EmptyTitle,
}

fn validate_template14(template: &CarPlayTemplate14) -> Result<(), CarPlayError14> {
    match template {
        CarPlayTemplate14::List { title, sections } => {
            if title.is_empty() {
                return Err(CarPlayError14::EmptyTitle);
            }
            let items: usize = sections.iter().map(|s| s.len()).sum();
            if items > CARPLAY_MAX_LIST_ITEMS14 {
                return Err(CarPlayError14::TooManyListItems { items });
            }
        }
        CarPlayTemplate14::TabBar { tabs } => {
            if tabs.is_empty() || tabs.len() > CARPLAY_MAX_TABS14 {
                return Err(CarPlayError14::BadTabCount { tabs: tabs.len() });
            }
        }
        CarPlayTemplate14::Alert { title, actions } => {
            if title.is_empty() {
                return Err(CarPlayError14::EmptyTitle);
            }
            if actions.is_empty() || actions.len() > CARPLAY_MAX_ALERT_ACTIONS14 {
                return Err(CarPlayError14::BadActionCount {
                    actions: actions.len(),
                });
            }
        }
        CarPlayTemplate14::Map { .. } => {}
    }
    Ok(())
}

/// The CarPlay template stack.
#[derive(Debug, Clone)]
pub struct CarPlayStack14 {
    stack: Vec<CarPlayTemplate14>,
}

impl CarPlayStack14 {
    pub fn new14(root: CarPlayTemplate14) -> Result<Self, CarPlayError14> {
        validate_template14(&root)?;
        Ok(CarPlayStack14 { stack: vec![root] })
    }

    pub fn depth14(&self) -> usize {
        self.stack.len()
    }

    pub fn top14(&self) -> &CarPlayTemplate14 {
        self.stack.last().expect("stack always has a root")
    }

    pub fn push14(&mut self, template: CarPlayTemplate14) -> Result<(), CarPlayError14> {
        validate_template14(&template)?;
        if self.stack.len() >= CARPLAY_MAX_STACK14 {
            return Err(CarPlayError14::StackFull);
        }
        self.stack.push(template);
        Ok(())
    }

    pub fn pop14(&mut self) -> Result<CarPlayTemplate14, CarPlayError14> {
        if self.stack.len() <= 1 {
            return Err(CarPlayError14::PopRoot);
        }
        Ok(self.stack.pop().expect("depth checked"))
    }

    pub fn pop_to_root14(&mut self) {
        self.stack.truncate(1);
    }

    /// Replace the whole stack with a new root.
    pub fn set_root14(&mut self, root: CarPlayTemplate14) -> Result<(), CarPlayError14> {
        validate_template14(&root)?;
        self.stack = vec![root];
        Ok(())
    }
}

/// One call directory entry: a phone number to block or
/// identify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEntry14 {
    /// Digits only, with country code, no leading `+`.
    pub number: String,
    /// Identification label; `None` blocks the number.
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallDirectoryError14 {
    /// Entries not in ascending numeric order.
    NotSorted { index: usize },
    /// The same number appears twice.
    Duplicate { number: String },
    /// A number with non-digit characters or too short.
    BadNumber { number: String },
    /// An incremental removal of an unknown number.
    UnknownRemoval { number: String },
    /// An incremental addition of a stored number.
    DuplicateAddition { number: String },
}

fn check_number14(number: &str) -> Result<u64, CallDirectoryError14> {
    if number.len() < 7 || number.len() > 15 || !number.chars().all(|c| c.is_ascii_digit()) {
        return Err(CallDirectoryError14::BadNumber {
            number: number.to_string(),
        });
    }
    number.parse::<u64>().map_err(|_| CallDirectoryError14::BadNumber {
        number: number.to_string(),
    })
}

fn check_sorted14(entries: &[CallEntry14]) -> Result<(), CallDirectoryError14> {
    let mut previous: Option<u64> = None;
    for (index, entry) in entries.iter().enumerate() {
        let value = check_number14(&entry.number)?;
        if let Some(prev) = previous {
            if value == prev {
                return Err(CallDirectoryError14::Duplicate {
                    number: entry.number.clone(),
                });
            }
            if value < prev {
                return Err(CallDirectoryError14::NotSorted { index });
            }
        }
        previous = Some(value);
    }
    Ok(())
}

/// A call directory's stored entries.
#[derive(Debug, Clone, Default)]
pub struct CallDirectory14 {
    entries: Vec<CallEntry14>,
}

impl CallDirectory14 {
    pub fn new14() -> Self {
        CallDirectory14::default()
    }

    pub fn entries14(&self) -> &[CallEntry14] {
        &self.entries
    }

    /// Replace the directory with a full load. Entries
    /// must be sorted ascending with no duplicates.
    pub fn load_full14(&mut self, entries: Vec<CallEntry14>) -> Result<(), CallDirectoryError14> {
        check_sorted14(&entries)?;
        self.entries = entries;
        Ok(())
    }

    /// Apply an incremental load: additions merge into
    /// the stored order, removals must name stored
    /// numbers. The result is revalidated as a whole.
    pub fn load_incremental14(
        &mut self,
        additions: Vec<CallEntry14>,
        removals: &[String],
    ) -> Result<(), CallDirectoryError14> {
        let mut next = self.entries.clone();
        for number in removals {
            check_number14(number)?;
            match next.iter().position(|e| &e.number == number) {
                Some(pos) => {
                    next.remove(pos);
                }
                None => {
                    return Err(CallDirectoryError14::UnknownRemoval {
                        number: number.clone(),
                    })
                }
            }
        }
        for entry in additions {
            check_number14(&entry.number)?;
            if next.iter().any(|e| e.number == entry.number) {
                return Err(CallDirectoryError14::DuplicateAddition {
                    number: entry.number.clone(),
                });
            }
            next.push(entry);
        }
        next.sort_by(|a, b| {
            a.number
                .parse::<u64>()
                .unwrap_or(0)
                .cmp(&b.number.parse::<u64>().unwrap_or(0))
        });
        check_sorted14(&next)?;
        self.entries = next;
        Ok(())
    }

    /// The label for a number, `Some(None)` when blocked,
    /// `None` when the number is not in the directory.
    pub fn lookup14(&self, number: &str) -> Option<Option<&str>> {
        self.entries
            .iter()
            .find(|e| e.number == number)
            .map(|e| e.label.as_deref())
    }
}

/// Sticker image format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickerFormat14 {
    Png,
    Jpeg,
    Gif,
    Apng,
    Other,
}

/// One sticker in a pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker14 {
    pub format: StickerFormat14,
    pub pixels: (u32, u32),
    pub bytes: usize,
    pub accessibility: Option<String>,
}

/// Maximum stickers in one pack.
pub const STICKER_MAX_COUNT14: usize = 100;
/// Maximum sticker file size in bytes (500 KB).
pub const STICKER_MAX_BYTES14: usize = 500 * 1024;
/// Sticker dimension bounds in pixels.
pub const STICKER_MIN_PIXELS14: u32 = 300;
pub const STICKER_MAX_PIXELS14: u32 = 618;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StickerIssue14 {
    /// More than 100 stickers.
    TooManyStickers { count: usize },
    /// A pack with no stickers.
    EmptyPack,
    /// An unsupported image format.
    UnsupportedFormat { index: usize },
    /// Dimensions outside 300..=618 on either axis.
    BadDimensions { index: usize, pixels: (u32, u32) },
    /// A sticker over 500 KB.
    TooLarge { index: usize, bytes: usize },
    /// No accessibility description for VoiceOver.
    MissingAccessibility { index: usize },
}

/// Validate a sticker pack, collecting every issue.
pub fn validate_sticker_pack14(stickers: &[Sticker14]) -> Vec<StickerIssue14> {
    let mut issues = Vec::new();
    if stickers.is_empty() {
        issues.push(StickerIssue14::EmptyPack);
        return issues;
    }
    if stickers.len() > STICKER_MAX_COUNT14 {
        issues.push(StickerIssue14::TooManyStickers {
            count: stickers.len(),
        });
    }
    for (index, s) in stickers.iter().enumerate() {
        if s.format == StickerFormat14::Other {
            issues.push(StickerIssue14::UnsupportedFormat { index });
        }
        let (w, h) = s.pixels;
        if !(STICKER_MIN_PIXELS14..=STICKER_MAX_PIXELS14).contains(&w)
            || !(STICKER_MIN_PIXELS14..=STICKER_MAX_PIXELS14).contains(&h)
        {
            issues.push(StickerIssue14::BadDimensions {
                index,
                pixels: s.pixels,
            });
        }
        if s.bytes > STICKER_MAX_BYTES14 {
            issues.push(StickerIssue14::TooLarge {
                index,
                bytes: s.bytes,
            });
        }
        if s.accessibility.as_deref().map_or(true, |a| a.is_empty()) {
            issues.push(StickerIssue14::MissingAccessibility { index });
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_intent14() -> IntentHandler14 {
        IntentHandler14::new14(
            "SendMessage",
            vec![
                ("recipient".into(), Resolution14::Ready("Asha".into())),
                ("body".into(), Resolution14::Ready("hi".into())),
            ],
        )
    }

    #[test]
    fn resolved_intent_handles_and_donates() {
        let mut intent = ready_intent14();
        assert_eq!(intent.handle14(HandleOutcome14::Success), Ok(HandleOutcome14::Success));
        assert_eq!(intent.donations, 1);
        assert_eq!(intent.handle14(HandleOutcome14::Success), Err(IntentError14::AlreadyHandled));
    }

    #[test]
    fn unresolved_parameter_blocks_handling() {
        let mut intent = IntentHandler14::new14(
            "SendMessage",
            vec![("recipient".into(), Resolution14::NeedsValue)],
        );
        assert_eq!(
            intent.handle14(HandleOutcome14::Success),
            Err(IntentError14::UnresolvedParameters {
                pending: vec!["recipient".into()]
            })
        );
        intent.provide_value14("recipient", "Asha").unwrap();
        assert!(intent.handle14(HandleOutcome14::Success).is_ok());
    }

    #[test]
    fn disambiguation_requires_an_offered_candidate() {
        let mut intent = IntentHandler14::new14(
            "Call",
            vec![(
                "contact".into(),
                Resolution14::Disambiguation(vec!["Asha K".into(), "Asha R".into()]),
            )],
        );
        assert!(matches!(
            intent.disambiguate14("contact", "Nobody"),
            Err(IntentError14::BadDisambiguationChoice { .. })
        ));
        intent.disambiguate14("contact", "Asha R").unwrap();
        assert!(intent.pending14().is_empty());
    }

    #[test]
    fn confirmation_gates_handling() {
        let mut intent = IntentHandler14::new14(
            "Pay",
            vec![(
                "amount".into(),
                Resolution14::ConfirmationRequired("50".into()),
            )],
        );
        assert_eq!(
            intent.handle14(HandleOutcome14::Success),
            Err(IntentError14::ConfirmationMissing)
        );
        intent.confirm14(true).unwrap();
        assert!(intent.handle14(HandleOutcome14::Success).is_ok());
    }

    #[test]
    fn declined_confirmation_fails_the_intent() {
        let mut intent = IntentHandler14::new14(
            "Pay",
            vec![(
                "amount".into(),
                Resolution14::ConfirmationRequired("50".into()),
            )],
        );
        assert_eq!(intent.confirm14(false), Err(IntentError14::ConfirmationDeclined));
        assert_eq!(intent.outcome14(), Some(HandleOutcome14::Failure));
        assert_eq!(intent.donations, 0);
    }

    #[test]
    fn failed_handle_does_not_donate() {
        let mut intent = ready_intent14();
        intent.handle14(HandleOutcome14::Failure).unwrap();
        assert_eq!(intent.donations, 0);
    }

    #[test]
    fn unknown_parameter_is_refused() {
        let mut intent = ready_intent14();
        assert_eq!(
            intent.provide_value14("nope", "x"),
            Err(IntentError14::UnknownParameter {
                parameter: "nope".into()
            })
        );
    }

    fn list_template14(items: usize) -> CarPlayTemplate14 {
        CarPlayTemplate14::List {
            title: "Songs".into(),
            sections: vec![(0..items).map(|i| format!("song{i}")).collect()],
        }
    }

    #[test]
    fn carplay_stack_pushes_and_pops() {
        let mut stack = CarPlayStack14::new14(list_template14(3)).unwrap();
        stack.push14(list_template14(2)).unwrap();
        assert_eq!(stack.depth14(), 2);
        assert!(stack.pop14().is_ok());
        assert_eq!(stack.depth14(), 1);
        assert_eq!(stack.pop14(), Err(CarPlayError14::PopRoot));
    }

    #[test]
    fn carplay_stack_caps_at_five() {
        let mut stack = CarPlayStack14::new14(list_template14(1)).unwrap();
        for _ in 0..4 {
            stack.push14(list_template14(1)).unwrap();
        }
        assert_eq!(stack.push14(list_template14(1)), Err(CarPlayError14::StackFull));
        stack.pop_to_root14();
        assert_eq!(stack.depth14(), 1);
    }

    #[test]
    fn carplay_list_item_cap_is_enforced() {
        assert_eq!(
            CarPlayStack14::new14(list_template14(101)).unwrap_err(),
            CarPlayError14::TooManyListItems { items: 101 }
        );
        assert!(CarPlayStack14::new14(list_template14(100)).is_ok());
    }

    #[test]
    fn carplay_tab_and_alert_caps_are_enforced() {
        let tabs = CarPlayTemplate14::TabBar {
            tabs: vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into()],
        };
        assert_eq!(
            CarPlayStack14::new14(tabs).unwrap_err(),
            CarPlayError14::BadTabCount { tabs: 5 }
        );
        let alert = CarPlayTemplate14::Alert {
            title: "Hi".into(),
            actions: vec![],
        };
        assert_eq!(
            CarPlayStack14::new14(alert).unwrap_err(),
            CarPlayError14::BadActionCount { actions: 0 }
        );
    }

    #[test]
    fn carplay_set_root_replaces_stack() {
        let mut stack = CarPlayStack14::new14(list_template14(1)).unwrap();
        stack.push14(list_template14(1)).unwrap();
        stack
            .set_root14(CarPlayTemplate14::Map { buttons: vec!["zoom".into()] })
            .unwrap();
        assert_eq!(stack.depth14(), 1);
        assert!(matches!(stack.top14(), CarPlayTemplate14::Map { .. }));
    }

    fn entry14(number: &str, label: Option<&str>) -> CallEntry14 {
        CallEntry14 {
            number: number.into(),
            label: label.map(|l| l.to_string()),
        }
    }

    #[test]
    fn full_load_requires_sorted_unique_numbers() {
        let mut dir = CallDirectory14::new14();
        dir.load_full14(vec![
            entry14("14155550100", Some("Bank")),
            entry14("14155550200", None),
        ])
        .unwrap();
        assert_eq!(dir.lookup14("14155550100"), Some(Some("Bank")));
        assert_eq!(dir.lookup14("14155550200"), Some(None));
        assert_eq!(dir.lookup14("19999999999"), None);
    }

    #[test]
    fn unsorted_full_load_is_refused() {
        let mut dir = CallDirectory14::new14();
        assert_eq!(
            dir.load_full14(vec![
                entry14("14155550200", None),
                entry14("14155550100", None),
            ]),
            Err(CallDirectoryError14::NotSorted { index: 1 })
        );
    }

    #[test]
    fn duplicate_and_bad_numbers_are_refused() {
        let mut dir = CallDirectory14::new14();
        assert!(matches!(
            dir.load_full14(vec![
                entry14("14155550100", None),
                entry14("14155550100", None),
            ]),
            Err(CallDirectoryError14::Duplicate { .. })
        ));
        assert!(matches!(
            dir.load_full14(vec![entry14("+14155550100", None)]),
            Err(CallDirectoryError14::BadNumber { .. })
        ));
    }

    #[test]
    fn incremental_load_merges_and_removes() {
        let mut dir = CallDirectory14::new14();
        dir.load_full14(vec![
            entry14("14155550100", Some("Bank")),
            entry14("14155550300", None),
        ])
        .unwrap();
        dir.load_incremental14(
            vec![entry14("14155550200", Some("Clinic"))],
            &["14155550100".to_string()],
        )
        .unwrap();
        let numbers: Vec<&str> = dir.entries14().iter().map(|e| e.number.as_str()).collect();
        assert_eq!(numbers, vec!["14155550200", "14155550300"]);
    }

    #[test]
    fn incremental_load_refuses_unknown_removal_and_duplicate_addition() {
        let mut dir = CallDirectory14::new14();
        dir.load_full14(vec![entry14("14155550100", None)]).unwrap();
        assert!(matches!(
            dir.load_incremental14(vec![], &["14155550999".to_string()]),
            Err(CallDirectoryError14::UnknownRemoval { .. })
        ));
        assert!(matches!(
            dir.load_incremental14(vec![entry14("14155550100", None)], &[]),
            Err(CallDirectoryError14::DuplicateAddition { .. })
        ));
    }

    fn sticker14() -> Sticker14 {
        Sticker14 {
            format: StickerFormat14::Png,
            pixels: (512, 512),
            bytes: 120_000,
            accessibility: Some("a cat".into()),
        }
    }

    #[test]
    fn clean_sticker_pack_passes() {
        assert!(validate_sticker_pack14(&[sticker14(), sticker14()]).is_empty());
    }

    #[test]
    fn sticker_violations_are_collected() {
        let mut bad = sticker14();
        bad.format = StickerFormat14::Other;
        bad.pixels = (200, 700);
        bad.bytes = 600_000;
        bad.accessibility = None;
        let issues = validate_sticker_pack14(&[bad]);
        assert!(issues.contains(&StickerIssue14::UnsupportedFormat { index: 0 }));
        assert!(issues.contains(&StickerIssue14::BadDimensions {
            index: 0,
            pixels: (200, 700)
        }));
        assert!(issues.contains(&StickerIssue14::TooLarge {
            index: 0,
            bytes: 600_000
        }));
        assert!(issues.contains(&StickerIssue14::MissingAccessibility { index: 0 }));
    }

    #[test]
    fn sticker_count_cap_and_empty_pack_are_flagged() {
        assert_eq!(
            validate_sticker_pack14(&[]),
            vec![StickerIssue14::EmptyPack]
        );
        let many = vec![sticker14(); 101];
        assert!(validate_sticker_pack14(&many)
            .contains(&StickerIssue14::TooManyStickers { count: 101 }));
    }
}
