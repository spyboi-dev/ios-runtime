//! App environment round 8: background URLSession
//! transfer scheduling, the notification service
//! extension, WidgetKit timeline reload budgeting, and
//! ActivityKit Live Activities.
//!
//! `BgTransferScheduler8` models a background
//! `URLSession`: the system, not the app, decides when
//! transfers run. Each tick takes the device conditions
//! (network, power, app state) and starts eligible
//! transfers up to a concurrency cap — earliest deadline
//! first, then priority, then submission order — pauses
//! running transfers whose conditions broke (a
//! discretionary transfer pauses in the background on
//! battery or cellular), and fails transfers past their
//! deadline. Progress arrives through `progress8` calls
//! with cumulative byte counts; a transfer completes
//! when its remaining bytes reach zero.
//!
//! `NotificationServiceExt8` models
//! `UNNotificationServiceExtension`: it receives mutable
//! content under a time budget on a caller-driven clock,
//! applies modifications (title, body, badge, sound,
//! attachments under per-attachment and count limits),
//! and delivers the modified content on `finish8`. When
//! the budget expires mid-modification the system
//! delivers the best attempt — the content as modified
//! so far — and expiry before any modification delivers
//! the original.
//!
//! `WidgetReloadBudget8` models WidgetKit reload
//! budgets over a rolling 24-hour window: app-requested
//! reloads cost one budget unit, system-initiated
//! reloads are free, low-relevance requests are denied
//! while the budget is scarce, and very high relevance
//! may borrow a small allowance past exhaustion (the
//! borrowed reloads stay in the rolling window, which
//! is the penalty). `WidgetTimeline8` holds dated
//! timeline entries with staleness.
//!
//! `LiveActivity8` models ActivityKit: fixed attributes
//! plus a mutable content state with a stale date, a
//! start/update/end lifecycle, push-token updates with
//! rotation, dismissal policies, and a frequent-update
//! budget that high relevance may exceed.
//!
//! Clocks are caller-driven (seconds as `i64`, or `f64`
//! where sub-second budgets matter) and every component
//! keeps a journal of its transitions.

use crate::EnvError;

// ---------------------------------------------------------------------
// Background URLSession transfer scheduling
// ---------------------------------------------------------------------

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind8 {
    Download,
    Upload,
}

/// Network reachability at a scheduling decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network8 {
    Unavailable,
    Cellular,
    Unmetered,
}

/// Power source at a scheduling decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power8 {
    Battery,
    Charging,
}

/// App state at a scheduling decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState8 {
    Foreground,
    Background,
}

/// Device conditions for one scheduler tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conditions8 {
    pub now: i64,
    pub network: Network8,
    pub power: Power8,
    pub app_state: AppState8,
}

impl Conditions8 {
    /// Unmetered network, charging, foreground.
    pub fn good(now: i64) -> Self {
        Self {
            now,
            network: Network8::Unmetered,
            power: Power8::Charging,
            app_state: AppState8::Foreground,
        }
    }
}

/// One transfer as submitted by the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferSpec8 {
    pub id: String,
    pub kind: TransferKind8,
    pub bytes_total: u64,
    /// The system may defer it for power/network reasons.
    pub discretionary: bool,
    pub requires_power: bool,
    pub requires_unmetered: bool,
    /// No start before this instant.
    pub earliest_begin: i64,
    /// Fail when a tick runs past this instant.
    pub deadline: Option<i64>,
    /// Higher runs first among equal deadlines.
    pub priority: i32,
}

impl TransferSpec8 {
    pub fn download(id: &str, bytes_total: u64) -> Self {
        Self {
            id: id.to_string(),
            kind: TransferKind8::Download,
            bytes_total,
            discretionary: false,
            requires_power: false,
            requires_unmetered: false,
            earliest_begin: 0,
            deadline: None,
            priority: 0,
        }
    }

    pub fn upload(id: &str, bytes_total: u64) -> Self {
        Self {
            kind: TransferKind8::Upload,
            ..Self::download(id, bytes_total)
        }
    }
}

/// Where one transfer stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferState8 {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

/// Why a running transfer paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason8 {
    NetworkUnavailable,
    NeedsUnmetered,
    NeedsPower,
    /// Discretionary transfer deferred: backgrounded on
    /// battery or a metered network.
    DiscretionaryDeferred,
}

/// Why a transfer failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason8 {
    DeadlineMissed,
}

/// One decision a tick made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgDecision8 {
    Started(String),
    Paused(String, PauseReason8),
    Failed(String, FailReason8),
}

/// One recorded scheduler event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgEvent8 {
    Submitted,
    Started { resumed: bool },
    Paused(PauseReason8),
    Completed,
    Failed(FailReason8),
    Cancelled,
}

/// One journal line: sequence, instant, transfer, event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgJournalEntry8 {
    pub sequence: u64,
    pub at: i64,
    pub transfer_id: String,
    pub event: BgEvent8,
}

#[derive(Debug, Clone)]
struct Transfer8 {
    spec: TransferSpec8,
    sequence: u64,
    bytes_done: u64,
    state: TransferState8,
    ever_started: bool,
}

/// Background transfer scheduling under a concurrency
/// cap, driven tick by tick with device conditions.
#[derive(Debug, Clone)]
pub struct BgTransferScheduler8 {
    max_concurrent: usize,
    transfers: Vec<Transfer8>,
    next_sequence: u64,
    start_events: usize,
    journal: Vec<BgJournalEntry8>,
}

impl BgTransferScheduler8 {
    pub const DEFAULT_MAX_CONCURRENT: usize = 4;

    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.max(1),
            transfers: Vec::new(),
            next_sequence: 0,
            start_events: 0,
            journal: Vec::new(),
        }
    }

    pub fn max_concurrent8(&self) -> usize {
        self.max_concurrent
    }

    pub fn set_max_concurrent8(&mut self, max_concurrent: usize) {
        self.max_concurrent = max_concurrent.max(1);
    }

    pub fn journal8(&self) -> &[BgJournalEntry8] {
        &self.journal
    }

    /// Distinct transfers that have started at least once.
    pub fn transfers_ever_started8(&self) -> usize {
        self.transfers.iter().filter(|t| t.ever_started).count()
    }

    /// Total start events, resumes included.
    pub fn start_events8(&self) -> usize {
        self.start_events
    }

    pub fn running_count8(&self) -> usize {
        self.transfers
            .iter()
            .filter(|t| t.state == TransferState8::Running)
            .count()
    }

    pub fn state8(&self, id: &str) -> Option<TransferState8> {
        self.transfers.iter().find(|t| t.spec.id == id).map(|t| t.state)
    }

    pub fn bytes_remaining8(&self, id: &str) -> Option<u64> {
        self.transfers
            .iter()
            .find(|t| t.spec.id == id)
            .map(|t| t.spec.bytes_total.saturating_sub(t.bytes_done))
    }

    fn record(&mut self, at: i64, transfer_id: &str, event: BgEvent8) {
        self.journal.push(BgJournalEntry8 {
            sequence: self.journal.len() as u64 + 1,
            at,
            transfer_id: transfer_id.to_string(),
            event,
        });
    }

    /// Queue a transfer. Rejects empty transfers,
    /// duplicate ids, and deadlines before the earliest
    /// begin.
    pub fn submit8(&mut self, spec: TransferSpec8, now: i64) -> Result<(), EnvError> {
        if spec.bytes_total == 0 {
            return Err(EnvError::InvalidState(format!(
                "transfer {} has zero bytes",
                spec.id
            )));
        }
        if self.transfers.iter().any(|t| t.spec.id == spec.id) {
            return Err(EnvError::InvalidState(format!(
                "transfer {} already submitted",
                spec.id
            )));
        }
        if let Some(deadline) = spec.deadline {
            if deadline < spec.earliest_begin {
                return Err(EnvError::InvalidState(format!(
                    "transfer {} deadline precedes its earliest begin",
                    spec.id
                )));
            }
        }
        let id = spec.id.clone();
        self.next_sequence += 1;
        self.transfers.push(Transfer8 {
            spec,
            sequence: self.next_sequence,
            bytes_done: 0,
            state: TransferState8::Queued,
            ever_started: false,
        });
        self.record(now, &id, BgEvent8::Submitted);
        Ok(())
    }

    /// The condition blocking this transfer now, if any.
    /// Earliest-begin gating is separate: a transfer that
    /// has not begun yet is waiting, not paused.
    fn blocked_by(spec: &TransferSpec8, conditions: Conditions8) -> Option<PauseReason8> {
        if conditions.network == Network8::Unavailable {
            return Some(PauseReason8::NetworkUnavailable);
        }
        if spec.requires_unmetered && conditions.network != Network8::Unmetered {
            return Some(PauseReason8::NeedsUnmetered);
        }
        if spec.requires_power && conditions.power != Power8::Charging {
            return Some(PauseReason8::NeedsPower);
        }
        if spec.discretionary
            && conditions.app_state == AppState8::Background
            && !(conditions.power == Power8::Charging
                && conditions.network == Network8::Unmetered)
        {
            return Some(PauseReason8::DiscretionaryDeferred);
        }
        None
    }

    /// One scheduling pass: fail transfers past their
    /// deadline, pause running transfers whose conditions
    /// broke, then start eligible transfers up to the
    /// concurrency cap (earliest deadline first, then
    /// higher priority, then submission order). Returns
    /// the decisions made, in the order made.
    pub fn tick8(&mut self, conditions: Conditions8) -> Vec<BgDecision8> {
        let mut decisions = Vec::new();

        for transfer in &mut self.transfers {
            let live = matches!(
                transfer.state,
                TransferState8::Queued | TransferState8::Running | TransferState8::Paused
            );
            if live {
                if let Some(deadline) = transfer.spec.deadline {
                    if conditions.now > deadline {
                        transfer.state = TransferState8::Failed;
                        decisions.push(BgDecision8::Failed(
                            transfer.spec.id.clone(),
                            FailReason8::DeadlineMissed,
                        ));
                    }
                }
            }
        }
        for decision in &decisions {
            if let BgDecision8::Failed(id, reason) = decision {
                self.record(conditions.now, id, BgEvent8::Failed(*reason));
            }
        }

        let mut pauses: Vec<(String, PauseReason8)> = Vec::new();
        for transfer in &mut self.transfers {
            if transfer.state == TransferState8::Running {
                if let Some(reason) = Self::blocked_by(&transfer.spec, conditions) {
                    transfer.state = TransferState8::Paused;
                    pauses.push((transfer.spec.id.clone(), reason));
                }
            }
        }
        for (id, reason) in pauses {
            self.record(conditions.now, &id, BgEvent8::Paused(reason));
            decisions.push(BgDecision8::Paused(id, reason));
        }

        let slots = self.max_concurrent.saturating_sub(self.running_count8());
        if slots > 0 {
            let mut candidates: Vec<usize> = self
                .transfers
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    matches!(t.state, TransferState8::Queued | TransferState8::Paused)
                        && conditions.now >= t.spec.earliest_begin
                        && Self::blocked_by(&t.spec, conditions).is_none()
                })
                .map(|(index, _)| index)
                .collect();
            candidates.sort_by(|&a, &b| {
                let ta = &self.transfers[a];
                let tb = &self.transfers[b];
                ta.spec
                    .deadline
                    .unwrap_or(i64::MAX)
                    .cmp(&tb.spec.deadline.unwrap_or(i64::MAX))
                    .then(tb.spec.priority.cmp(&ta.spec.priority))
                    .then(ta.sequence.cmp(&tb.sequence))
            });
            for index in candidates.into_iter().take(slots) {
                let transfer = &mut self.transfers[index];
                let resumed = transfer.state == TransferState8::Paused;
                transfer.state = TransferState8::Running;
                transfer.ever_started = true;
                self.start_events += 1;
                let id = transfer.spec.id.clone();
                self.record(conditions.now, &id, BgEvent8::Started { resumed });
                decisions.push(BgDecision8::Started(id));
            }
        }
        decisions
    }

    /// Report cumulative progress for a running transfer.
    /// Completes the transfer when the remaining bytes
    /// reach zero. Returns true when this call completed
    /// it.
    pub fn progress8(
        &mut self,
        id: &str,
        bytes_done: u64,
        now: i64,
    ) -> Result<bool, EnvError> {
        let Some(transfer) = self.transfers.iter_mut().find(|t| t.spec.id == id) else {
            return Err(EnvError::MissingKey(id.to_string()));
        };
        if transfer.state != TransferState8::Running {
            return Err(EnvError::InvalidState(format!(
                "transfer {id} is not running"
            )));
        }
        transfer.bytes_done = bytes_done
            .min(transfer.spec.bytes_total)
            .max(transfer.bytes_done);
        if transfer.bytes_done >= transfer.spec.bytes_total {
            transfer.state = TransferState8::Completed;
            self.record(now, id, BgEvent8::Completed);
            return Ok(true);
        }
        Ok(false)
    }

    /// Report an incremental chunk of progress.
    pub fn advance8(&mut self, id: &str, delta: u64, now: i64) -> Result<bool, EnvError> {
        let done = self
            .transfers
            .iter()
            .find(|t| t.spec.id == id)
            .map(|t| t.bytes_done.saturating_add(delta))
            .unwrap_or(0);
        self.progress8(id, done, now)
    }

    /// Cancel a live transfer. Returns false when the id
    /// is unknown or already finished.
    pub fn cancel8(&mut self, id: &str, now: i64) -> bool {
        let Some(transfer) = self.transfers.iter_mut().find(|t| t.spec.id == id) else {
            return false;
        };
        if matches!(
            transfer.state,
            TransferState8::Completed | TransferState8::Failed | TransferState8::Cancelled
        ) {
            return false;
        }
        transfer.state = TransferState8::Cancelled;
        self.record(now, id, BgEvent8::Cancelled);
        true
    }
}

impl Default for BgTransferScheduler8 {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_CONCURRENT)
    }
}

// ---------------------------------------------------------------------
// Notification service extension
// ---------------------------------------------------------------------

/// Per-attachment size limit this model enforces (50 MB).
pub const MAX_ATTACHMENT_BYTES8: u64 = 50 * 1024 * 1024;
/// Attachment count limit this model enforces.
pub const MAX_ATTACHMENTS8: usize = 10;
/// Default extension time budget in seconds.
pub const DEFAULT_BUDGET_SECS8: f64 = 30.0;

/// One notification attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment8 {
    pub id: String,
    pub size_bytes: u64,
    pub type_identifier: String,
}

impl Attachment8 {
    pub fn new(id: &str, size_bytes: u64) -> Self {
        Self {
            id: id.to_string(),
            size_bytes,
            type_identifier: "public.data".to_string(),
        }
    }
}

/// Mutable notification content
/// (`UNMutableNotificationContent` subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutableContent8 {
    pub title: String,
    pub body: String,
    pub badge: Option<i64>,
    pub sound: Option<String>,
    pub attachments: Vec<Attachment8>,
}

impl MutableContent8 {
    pub fn new(title: &str, body: &str) -> Self {
        Self {
            title: title.to_string(),
            body: body.to_string(),
            badge: None,
            sound: None,
            attachments: Vec::new(),
        }
    }
}

/// Extension state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NseState8 {
    Idle,
    Modifying,
    DeliveredModified,
    DeliveredBestAttempt,
}

/// One recorded extension event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NseEvent8 {
    Received,
    TitleChanged,
    BodyChanged,
    BadgeChanged,
    SoundChanged,
    AttachmentAdded(String),
    AttachmentRemoved(String),
    DeliveredModified,
    DeliveredBestAttempt { modified: bool },
}

/// One journal line.
#[derive(Debug, Clone, PartialEq)]
pub struct NseJournalEntry8 {
    pub sequence: u64,
    pub at: f64,
    pub event: NseEvent8,
}

/// A `UNNotificationServiceExtension` run: receive
/// content, modify it inside the time budget, deliver
/// modified or best-attempt content.
#[derive(Debug, Clone)]
pub struct NotificationServiceExt8 {
    budget_secs: f64,
    state: NseState8,
    original: Option<MutableContent8>,
    current: Option<MutableContent8>,
    delivered: Option<MutableContent8>,
    started_at: Option<f64>,
    modified: bool,
    journal: Vec<NseJournalEntry8>,
}

impl NotificationServiceExt8 {
    pub fn new() -> Self {
        Self::with_budget8(DEFAULT_BUDGET_SECS8)
    }

    pub fn with_budget8(budget_secs: f64) -> Self {
        Self {
            budget_secs: budget_secs.max(0.0),
            state: NseState8::Idle,
            original: None,
            current: None,
            delivered: None,
            started_at: None,
            modified: false,
            journal: Vec::new(),
        }
    }

    pub fn state8(&self) -> NseState8 {
        self.state
    }

    pub fn journal8(&self) -> &[NseJournalEntry8] {
        &self.journal
    }

    pub fn was_modified8(&self) -> bool {
        self.modified
    }

    pub fn current_content8(&self) -> Option<&MutableContent8> {
        self.current.as_ref()
    }

    pub fn delivered_content8(&self) -> Option<&MutableContent8> {
        self.delivered.as_ref()
    }

    /// Seconds of budget left at `now` (0 when not
    /// modifying).
    pub fn time_remaining8(&self, now: f64) -> f64 {
        match (self.state, self.started_at) {
            (NseState8::Modifying, Some(started)) => {
                (started + self.budget_secs - now).max(0.0)
            }
            _ => 0.0,
        }
    }

    fn record(&mut self, at: f64, event: NseEvent8) {
        self.journal.push(NseJournalEntry8 {
            sequence: self.journal.len() as u64 + 1,
            at,
            event,
        });
    }

    fn deadline(&self) -> f64 {
        self.started_at.map(|s| s + self.budget_secs).unwrap_or(0.0)
    }

    /// A notification arrived: Idle (or a delivered
    /// state) moves to Modifying and the budget starts.
    pub fn receive8(&mut self, content: MutableContent8, now: f64) -> Result<(), EnvError> {
        if self.state == NseState8::Modifying {
            return Err(EnvError::InvalidState(
                "extension is already modifying a notification".to_string(),
            ));
        }
        self.original = Some(content.clone());
        self.current = Some(content);
        self.delivered = None;
        self.started_at = Some(now);
        self.modified = false;
        self.state = NseState8::Modifying;
        self.record(now, NseEvent8::Received);
        Ok(())
    }

    fn deliver_best_attempt(&mut self, now: f64) -> MutableContent8 {
        let content = if self.modified {
            self.current.clone().unwrap_or_else(|| MutableContent8::new("", ""))
        } else {
            self.original.clone().unwrap_or_else(|| MutableContent8::new("", ""))
        };
        self.delivered = Some(content.clone());
        self.state = NseState8::DeliveredBestAttempt;
        self.record(
            now,
            NseEvent8::DeliveredBestAttempt {
                modified: self.modified,
            },
        );
        content
    }

    /// Gate every modification: outside Modifying, or at
    /// or past the deadline, the modification is refused.
    /// Past the deadline the best attempt is delivered
    /// first, as the system does.
    fn ensure_modifying(&mut self, now: f64) -> Result<(), EnvError> {
        if self.state != NseState8::Modifying {
            return Err(EnvError::InvalidState(
                "extension is not modifying".to_string(),
            ));
        }
        if now >= self.deadline() {
            self.deliver_best_attempt(now);
            return Err(EnvError::InvalidState(
                "time budget expired; best attempt delivered".to_string(),
            ));
        }
        Ok(())
    }

    fn current_mut(&mut self) -> &mut MutableContent8 {
        self.current
            .as_mut()
            .expect("current content exists while modifying")
    }

    pub fn set_title8(&mut self, now: f64, title: &str) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        self.current_mut().title = title.to_string();
        self.modified = true;
        self.record(now, NseEvent8::TitleChanged);
        Ok(())
    }

    pub fn append_title8(&mut self, now: f64, suffix: &str) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        self.current_mut().title.push_str(suffix);
        self.modified = true;
        self.record(now, NseEvent8::TitleChanged);
        Ok(())
    }

    pub fn set_body8(&mut self, now: f64, body: &str) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        self.current_mut().body = body.to_string();
        self.modified = true;
        self.record(now, NseEvent8::BodyChanged);
        Ok(())
    }

    pub fn append_body8(&mut self, now: f64, suffix: &str) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        self.current_mut().body.push_str(suffix);
        self.modified = true;
        self.record(now, NseEvent8::BodyChanged);
        Ok(())
    }

    pub fn set_badge8(&mut self, now: f64, badge: Option<i64>) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        if let Some(value) = badge {
            if value < 0 {
                return Err(EnvError::InvalidState(
                    "badge must not be negative".to_string(),
                ));
            }
        }
        self.current_mut().badge = badge;
        self.modified = true;
        self.record(now, NseEvent8::BadgeChanged);
        Ok(())
    }

    pub fn set_sound8(&mut self, now: f64, sound: Option<&str>) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        self.current_mut().sound = sound.map(|s| s.to_string());
        self.modified = true;
        self.record(now, NseEvent8::SoundChanged);
        Ok(())
    }

    /// Add an attachment under the per-attachment size
    /// and count limits.
    pub fn add_attachment8(
        &mut self,
        now: f64,
        attachment: Attachment8,
    ) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        if attachment.size_bytes > MAX_ATTACHMENT_BYTES8 {
            return Err(EnvError::InvalidState(format!(
                "attachment {} is {} bytes, over the {} byte limit",
                attachment.id, attachment.size_bytes, MAX_ATTACHMENT_BYTES8
            )));
        }
        let current = self.current_mut();
        if current.attachments.len() >= MAX_ATTACHMENTS8 {
            return Err(EnvError::InvalidState(format!(
                "attachment count limit of {MAX_ATTACHMENTS8} reached"
            )));
        }
        if current.attachments.iter().any(|a| a.id == attachment.id) {
            return Err(EnvError::InvalidState(format!(
                "attachment {} already present",
                attachment.id
            )));
        }
        let id = attachment.id.clone();
        current.attachments.push(attachment);
        self.modified = true;
        self.record(now, NseEvent8::AttachmentAdded(id));
        Ok(())
    }

    pub fn remove_attachment8(&mut self, now: f64, id: &str) -> Result<(), EnvError> {
        self.ensure_modifying(now)?;
        let current = self.current_mut();
        let Some(position) = current.attachments.iter().position(|a| a.id == id) else {
            return Err(EnvError::MissingKey(id.to_string()));
        };
        current.attachments.remove(position);
        self.modified = true;
        self.record(now, NseEvent8::AttachmentRemoved(id.to_string()));
        Ok(())
    }

    /// The handler finished: deliver the modified content
    /// when inside the budget, the best attempt when the
    /// budget already expired.
    pub fn finish8(&mut self, now: f64) -> Result<MutableContent8, EnvError> {
        if self.state != NseState8::Modifying {
            return Err(EnvError::InvalidState(
                "extension is not modifying".to_string(),
            ));
        }
        if now >= self.deadline() {
            return Ok(self.deliver_best_attempt(now));
        }
        let content = self
            .current
            .clone()
            .unwrap_or_else(|| MutableContent8::new("", ""));
        self.delivered = Some(content.clone());
        self.state = NseState8::DeliveredModified;
        self.record(now, NseEvent8::DeliveredModified);
        Ok(content)
    }

    /// `serviceExtensionTimeWillExpire`: deliver the best
    /// attempt — modifications so far, or the original
    /// when nothing was modified. Returns None when not
    /// modifying.
    pub fn expire8(&mut self, now: f64) -> Option<MutableContent8> {
        if self.state != NseState8::Modifying {
            return None;
        }
        Some(self.deliver_best_attempt(now))
    }

    /// Advance the clock: an expired budget delivers the
    /// best attempt. Returns true when this tick
    /// delivered.
    pub fn tick8(&mut self, now: f64) -> bool {
        if self.state == NseState8::Modifying && now >= self.deadline() {
            self.deliver_best_attempt(now);
            return true;
        }
        false
    }
}

impl Default for NotificationServiceExt8 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Widget timeline reload budgeting
// ---------------------------------------------------------------------

/// Default daily reload budget.
pub const DEFAULT_DAILY_BUDGET8: usize = 50;
/// Rolling budget window in seconds (24 hours).
pub const WINDOW_SECS8: i64 = 86_400;
/// Below this relevance, reloads are denied while the
/// budget is scarce (under a quarter remaining).
pub const SCARCE_RELEVANCE_THRESHOLD8: f64 = 0.5;
/// At or above this relevance, reloads may borrow past
/// exhaustion up to the borrow allowance.
pub const BORROW_RELEVANCE8: f64 = 0.9;

/// Who asked for a reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadOrigin8 {
    App,
    System,
}

/// Why a reload was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadDeny8 {
    BudgetExhausted,
    LowRelevanceWhenScarce,
}

/// The budget's answer to one reload request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadDecision8 {
    Granted,
    GrantedBorrowed,
    Denied(ReloadDeny8),
}

/// One journal line.
#[derive(Debug, Clone, PartialEq)]
pub struct WidgetJournalEntry8 {
    pub sequence: u64,
    pub at: i64,
    pub relevance: f64,
    pub origin: ReloadOrigin8,
    pub decision: ReloadDecision8,
}

/// WidgetKit reload budgeting over a rolling 24-hour
/// window. App reloads cost one unit; system reloads
/// are free; very high relevance may borrow up to a
/// tenth of the budget past exhaustion, and borrowed
/// reloads stay in the window until it rolls.
#[derive(Debug, Clone)]
pub struct WidgetReloadBudget8 {
    budget: usize,
    reloads: Vec<i64>,
    granted_total: usize,
    journal: Vec<WidgetJournalEntry8>,
}

impl WidgetReloadBudget8 {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            reloads: Vec::new(),
            granted_total: 0,
            journal: Vec::new(),
        }
    }

    pub fn default_budget() -> Self {
        Self::new(DEFAULT_DAILY_BUDGET8)
    }

    pub fn budget8(&self) -> usize {
        self.budget
    }

    pub fn journal8(&self) -> &[WidgetJournalEntry8] {
        &self.journal
    }

    /// App reloads granted over the budget's lifetime.
    pub fn granted_total8(&self) -> usize {
        self.granted_total
    }

    fn max_borrow(&self) -> usize {
        self.budget / 10
    }

    /// Reloads charged inside the window ending at `now`.
    pub fn used_in_window8(&self, now: i64) -> usize {
        self.reloads
            .iter()
            .filter(|&&at| at > now - WINDOW_SECS8)
            .count()
    }

    /// Budget units left at `now` (0 once borrowed past
    /// exhaustion).
    pub fn remaining_budget8(&self, now: i64) -> usize {
        self.budget.saturating_sub(self.used_in_window8(now))
    }

    /// When the oldest charged reload leaves the window,
    /// freeing a unit. None when the window is empty.
    pub fn next_reset8(&self, now: i64) -> Option<i64> {
        self.reloads
            .iter()
            .filter(|&&at| at > now - WINDOW_SECS8)
            .min()
            .map(|oldest| oldest + WINDOW_SECS8)
    }

    /// Ask for a reload at `now` with relevance 0..1.
    pub fn request_reload8(
        &mut self,
        now: i64,
        relevance: f64,
        origin: ReloadOrigin8,
    ) -> Result<ReloadDecision8, EnvError> {
        if !(0.0..=1.0).contains(&relevance) {
            return Err(EnvError::InvalidState(format!(
                "relevance {relevance} is outside 0..1"
            )));
        }
        self.reloads.retain(|&at| at > now - WINDOW_SECS8);
        let decision = match origin {
            ReloadOrigin8::System => ReloadDecision8::Granted,
            ReloadOrigin8::App => {
                let used = self.reloads.len();
                if used < self.budget {
                    let remaining = self.budget - used;
                    if remaining * 4 < self.budget
                        && relevance < SCARCE_RELEVANCE_THRESHOLD8
                    {
                        ReloadDecision8::Denied(ReloadDeny8::LowRelevanceWhenScarce)
                    } else {
                        self.reloads.push(now);
                        self.granted_total += 1;
                        ReloadDecision8::Granted
                    }
                } else if relevance >= BORROW_RELEVANCE8
                    && used < self.budget + self.max_borrow()
                {
                    self.reloads.push(now);
                    self.granted_total += 1;
                    ReloadDecision8::GrantedBorrowed
                } else {
                    ReloadDecision8::Denied(ReloadDeny8::BudgetExhausted)
                }
            }
        };
        self.journal.push(WidgetJournalEntry8 {
            sequence: self.journal.len() as u64 + 1,
            at: now,
            relevance,
            origin,
            decision,
        });
        Ok(decision)
    }
}

impl Default for WidgetReloadBudget8 {
    fn default() -> Self {
        Self::default_budget()
    }
}

/// One dated timeline entry.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEntry8 {
    pub date: i64,
    pub stale_date: Option<i64>,
    pub relevance: f64,
    pub payload: String,
}

impl TimelineEntry8 {
    pub fn new(date: i64, payload: &str) -> Self {
        Self {
            date,
            stale_date: None,
            relevance: 0.5,
            payload: payload.to_string(),
        }
    }

    pub fn is_expired8(&self, now: i64) -> bool {
        self.stale_date.map(|stale| now >= stale).unwrap_or(false)
    }
}

/// A widget timeline: dated entries in date order.
#[derive(Debug, Clone, Default)]
pub struct WidgetTimeline8 {
    entries: Vec<TimelineEntry8>,
}

impl WidgetTimeline8 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries8(&self) -> &[TimelineEntry8] {
        &self.entries
    }

    pub fn add_entry8(&mut self, entry: TimelineEntry8) {
        let position = self
            .entries
            .iter()
            .position(|e| e.date > entry.date)
            .unwrap_or(self.entries.len());
        self.entries.insert(position, entry);
    }

    /// The first entry dated after `after`.
    pub fn next_entry8(&self, after: i64) -> Option<&TimelineEntry8> {
        self.entries.iter().find(|e| e.date > after)
    }

    /// The entry in effect at `now`: the latest dated at
    /// or before `now` that has not expired.
    pub fn current_entry8(&self, now: i64) -> Option<&TimelineEntry8> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.date <= now && !e.is_expired8(now))
    }

    /// Drop entries whose stale date has passed. Returns
    /// how many were dropped.
    pub fn prune_expired8(&mut self, now: i64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| !e.is_expired8(now));
        before - self.entries.len()
    }
}

// ---------------------------------------------------------------------
// Live Activities
// ---------------------------------------------------------------------

/// Default dismissal delay after end (4 hours).
pub const DEFAULT_DISMISSAL_SECS8: i64 = 14_400;
/// Default frequent-update budget per rolling hour.
pub const DEFAULT_MAX_UPDATES_PER_HOUR8: usize = 12;
/// Relevance at or above which updates may exceed the
/// frequent-update budget.
pub const HIGH_RELEVANCE8: f64 = 0.8;
/// Rolling frequent-update window in seconds.
pub const UPDATE_WINDOW_SECS8: i64 = 3_600;

/// Fixed activity attributes, set at start and never
/// changed (`ActivityAttributes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityAttributes8 {
    pub activity_id: String,
    pub kind: String,
    pub fields: Vec<(String, String)>,
}

impl ActivityAttributes8 {
    pub fn new(activity_id: &str, kind: &str) -> Self {
        Self {
            activity_id: activity_id.to_string(),
            kind: kind.to_string(),
            fields: Vec::new(),
        }
    }
}

/// Mutable activity content (`ContentState`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityContentState8 {
    pub status: String,
    pub detail: String,
    pub progress: Option<f64>,
    pub stale_date: Option<i64>,
    pub relevance: f64,
}

impl ActivityContentState8 {
    pub fn new(status: &str) -> Self {
        Self {
            status: status.to_string(),
            detail: String::new(),
            progress: None,
            stale_date: None,
            relevance: 0.5,
        }
    }
}

/// How an ended activity leaves the screen
/// (`ActivityUIDismissalPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DismissalPolicy8 {
    Immediate,
    After(i64),
    Default,
}

/// Where the activity stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveActivityState8 {
    Active,
    Ended,
    Dismissed,
}

/// One recorded activity event.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent8 {
    Started,
    Updated,
    UpdateRejected(&'static str),
    RelevanceUpdated(f64),
    TokenRotated,
    BecameStale,
    Ended { dismissal_date: i64 },
    Dismissed,
}

/// One journal line.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveJournalEntry8 {
    pub sequence: u64,
    pub at: i64,
    pub event: LiveEvent8,
}

/// One Live Activity: attributes, content state, push
/// token, update budget, and dismissal.
#[derive(Debug, Clone)]
pub struct LiveActivity8 {
    attributes: ActivityAttributes8,
    content: ActivityContentState8,
    state: LiveActivityState8,
    push_token: String,
    started_at: i64,
    ended_at: Option<i64>,
    dismissal_date: Option<i64>,
    max_updates_per_hour: usize,
    update_times: Vec<i64>,
    updates_total: usize,
    stale_journaled: bool,
    journal: Vec<LiveJournalEntry8>,
}

impl LiveActivity8 {
    /// Start an activity (`Activity.request`).
    pub fn start8(
        attributes: ActivityAttributes8,
        content: ActivityContentState8,
        push_token: &str,
        now: i64,
    ) -> Result<Self, EnvError> {
        if attributes.activity_id.is_empty() {
            return Err(EnvError::InvalidState(
                "activity id must not be empty".to_string(),
            ));
        }
        if push_token.is_empty() {
            return Err(EnvError::InvalidState(
                "push token must not be empty".to_string(),
            ));
        }
        Self::validate_content(&content)?;
        let mut activity = Self {
            attributes,
            content,
            state: LiveActivityState8::Active,
            push_token: push_token.to_string(),
            started_at: now,
            ended_at: None,
            dismissal_date: None,
            max_updates_per_hour: DEFAULT_MAX_UPDATES_PER_HOUR8,
            update_times: Vec::new(),
            updates_total: 0,
            stale_journaled: false,
            journal: Vec::new(),
        };
        activity.record(now, LiveEvent8::Started);
        activity.note_staleness(now);
        Ok(activity)
    }

    fn validate_content(content: &ActivityContentState8) -> Result<(), EnvError> {
        if !(0.0..=1.0).contains(&content.relevance) {
            return Err(EnvError::InvalidState(format!(
                "relevance {} is outside 0..1",
                content.relevance
            )));
        }
        if let Some(progress) = content.progress {
            if !(0.0..=1.0).contains(&progress) {
                return Err(EnvError::InvalidState(format!(
                    "progress {progress} is outside 0..1"
                )));
            }
        }
        Ok(())
    }

    pub fn attributes8(&self) -> &ActivityAttributes8 {
        &self.attributes
    }

    pub fn content8(&self) -> &ActivityContentState8 {
        &self.content
    }

    pub fn state8(&self) -> LiveActivityState8 {
        self.state
    }

    pub fn push_token8(&self) -> &str {
        &self.push_token
    }

    pub fn started_at8(&self) -> i64 {
        self.started_at
    }

    pub fn dismissal_date8(&self) -> Option<i64> {
        self.dismissal_date
    }

    pub fn journal8(&self) -> &[LiveJournalEntry8] {
        &self.journal
    }

    pub fn updates_total8(&self) -> usize {
        self.updates_total
    }

    pub fn set_max_updates_per_hour8(&mut self, max: usize) {
        self.max_updates_per_hour = max;
    }

    /// Updates charged inside the rolling hour at `now`.
    pub fn updates_in_last_hour8(&self, now: i64) -> usize {
        self.update_times
            .iter()
            .filter(|&&at| at > now - UPDATE_WINDOW_SECS8)
            .count()
    }

    /// Content is stale once `now` reaches its stale
    /// date, while the activity is active.
    pub fn is_stale8(&self, now: i64) -> bool {
        self.state == LiveActivityState8::Active
            && self
                .content
                .stale_date
                .map(|stale| now >= stale)
                .unwrap_or(false)
    }

    /// On screen at `now`: active, or ended but not yet
    /// past its dismissal date.
    pub fn is_visible8(&self, now: i64) -> bool {
        match self.state {
            LiveActivityState8::Active => true,
            LiveActivityState8::Ended => self
                .dismissal_date
                .map(|dismissal| now < dismissal)
                .unwrap_or(false),
            LiveActivityState8::Dismissed => false,
        }
    }

    fn record(&mut self, at: i64, event: LiveEvent8) {
        self.journal.push(LiveJournalEntry8 {
            sequence: self.journal.len() as u64 + 1,
            at,
            event,
        });
    }

    fn note_staleness(&mut self, now: i64) {
        if self.is_stale8(now) && !self.stale_journaled {
            self.stale_journaled = true;
            self.record(now, LiveEvent8::BecameStale);
        }
    }

    /// Apply a content update. Refused after end, and
    /// refused past the frequent-update budget unless
    /// the new relevance is high. Refusals are journaled.
    pub fn update8(
        &mut self,
        now: i64,
        new_state: ActivityContentState8,
    ) -> Result<(), EnvError> {
        if self.state != LiveActivityState8::Active {
            self.record(now, LiveEvent8::UpdateRejected("activity has ended"));
            return Err(EnvError::InvalidState(
                "live activity has ended".to_string(),
            ));
        }
        Self::validate_content(&new_state)?;
        self.update_times
            .retain(|&at| at > now - UPDATE_WINDOW_SECS8);
        if self.update_times.len() >= self.max_updates_per_hour
            && new_state.relevance < HIGH_RELEVANCE8
        {
            self.record(now, LiveEvent8::UpdateRejected("frequent-update budget"));
            return Err(EnvError::InvalidState(
                "frequent-update budget exhausted".to_string(),
            ));
        }
        self.content = new_state;
        self.update_times.push(now);
        self.updates_total += 1;
        self.stale_journaled = false;
        self.record(now, LiveEvent8::Updated);
        self.note_staleness(now);
        Ok(())
    }

    /// Apply an update delivered by push: the token must
    /// be the activity's current token.
    pub fn update_via_push8(
        &mut self,
        token: &str,
        now: i64,
        new_state: ActivityContentState8,
    ) -> Result<(), EnvError> {
        if token != self.push_token {
            self.record(now, LiveEvent8::UpdateRejected("stale push token"));
            return Err(EnvError::InvalidState(
                "push token does not match the activity".to_string(),
            ));
        }
        self.update8(now, new_state)
    }

    /// Rotate the push token; updates addressed to the
    /// old token stop working.
    pub fn rotate_push_token8(
        &mut self,
        new_token: &str,
        now: i64,
    ) -> Result<(), EnvError> {
        if new_token.is_empty() {
            return Err(EnvError::InvalidState(
                "push token must not be empty".to_string(),
            ));
        }
        if self.state != LiveActivityState8::Active {
            return Err(EnvError::InvalidState(
                "live activity has ended".to_string(),
            ));
        }
        self.push_token = new_token.to_string();
        self.record(now, LiveEvent8::TokenRotated);
        Ok(())
    }

    /// Adjust relevance without a content update; not
    /// charged against the frequent-update budget.
    pub fn set_relevance8(&mut self, now: i64, relevance: f64) -> Result<(), EnvError> {
        if !(0.0..=1.0).contains(&relevance) {
            return Err(EnvError::InvalidState(format!(
                "relevance {relevance} is outside 0..1"
            )));
        }
        if self.state != LiveActivityState8::Active {
            return Err(EnvError::InvalidState(
                "live activity has ended".to_string(),
            ));
        }
        self.content.relevance = relevance;
        self.record(now, LiveEvent8::RelevanceUpdated(relevance));
        Ok(())
    }

    /// End the activity (`activity.end`), optionally with
    /// a final content state. Returns the dismissal
    /// date. An immediate dismissal dismisses now.
    pub fn end8(
        &mut self,
        now: i64,
        policy: DismissalPolicy8,
        final_state: Option<ActivityContentState8>,
    ) -> Result<i64, EnvError> {
        if self.state != LiveActivityState8::Active {
            return Err(EnvError::InvalidState(
                "live activity has already ended".to_string(),
            ));
        }
        let dismissal = match policy {
            DismissalPolicy8::Immediate => now,
            DismissalPolicy8::After(date) => {
                if date < now {
                    return Err(EnvError::InvalidState(
                        "dismissal date precedes the end".to_string(),
                    ));
                }
                date
            }
            DismissalPolicy8::Default => now + DEFAULT_DISMISSAL_SECS8,
        };
        if let Some(state) = final_state {
            Self::validate_content(&state)?;
            self.content = state;
        }
        self.ended_at = Some(now);
        self.dismissal_date = Some(dismissal);
        self.state = LiveActivityState8::Ended;
        self.record(now, LiveEvent8::Ended { dismissal_date: dismissal });
        if dismissal <= now {
            self.state = LiveActivityState8::Dismissed;
            self.record(now, LiveEvent8::Dismissed);
        }
        Ok(dismissal)
    }

    /// Advance the clock: journal staleness once when the
    /// stale date passes, and dismiss an ended activity
    /// at its dismissal date.
    pub fn tick8(&mut self, now: i64) {
        self.note_staleness(now);
        if self.state == LiveActivityState8::Ended {
            if let Some(dismissal) = self.dismissal_date {
                if now >= dismissal {
                    self.state = LiveActivityState8::Dismissed;
                    self.record(now, LiveEvent8::Dismissed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Background transfers ------------------------------------------

    #[test]
    fn tick_starts_by_deadline_then_priority_then_submission() {
        let mut scheduler = BgTransferScheduler8::new(2);
        let mut late = TransferSpec8::download("late", 100);
        late.deadline = Some(10_000);
        late.priority = 100;
        scheduler.submit8(late, 0).unwrap();
        let mut urgent = TransferSpec8::download("urgent", 100);
        urgent.deadline = Some(500);
        scheduler.submit8(urgent, 0).unwrap();
        let mut soon_low = TransferSpec8::download("soon-low", 100);
        soon_low.deadline = Some(1000);
        soon_low.priority = 1;
        scheduler.submit8(soon_low, 0).unwrap();
        let mut soon_high = TransferSpec8::download("soon-high", 100);
        soon_high.deadline = Some(1000);
        soon_high.priority = 9;
        scheduler.submit8(soon_high, 0).unwrap();

        let decisions = scheduler.tick8(Conditions8::good(10));
        assert_eq!(
            decisions,
            vec![
                BgDecision8::Started("urgent".to_string()),
                BgDecision8::Started("soon-high".to_string()),
            ]
        );
        assert_eq!(scheduler.running_count8(), 2);
        assert_eq!(scheduler.state8("late"), Some(TransferState8::Queued));
        assert_eq!(scheduler.transfers_ever_started8(), 2);

        // Completing one frees a slot for the next in line.
        assert!(scheduler.progress8("urgent", 100, 20).unwrap());
        assert_eq!(scheduler.state8("urgent"), Some(TransferState8::Completed));
        assert_eq!(scheduler.bytes_remaining8("urgent"), Some(0));
        let decisions = scheduler.tick8(Conditions8::good(30));
        assert_eq!(decisions, vec![BgDecision8::Started("soon-low".to_string())]);

        assert!(scheduler
            .submit8(TransferSpec8::download("urgent", 10), 40)
            .is_err());
        assert!(scheduler
            .submit8(TransferSpec8::download("empty", 0), 40)
            .is_err());
        assert!(scheduler.progress8("late", 10, 40).is_err());
        assert!(scheduler.progress8("missing", 10, 40).is_err());
    }

    #[test]
    fn discretionary_pauses_in_background_on_battery_or_cellular() {
        let mut scheduler = BgTransferScheduler8::new(4);
        let mut spec = TransferSpec8::download("photo-sync", 1000);
        spec.discretionary = true;
        scheduler.submit8(spec, 0).unwrap();
        scheduler.submit8(TransferSpec8::download("plain", 1000), 0).unwrap();

        // Background on battery: the discretionary transfer
        // stays queued, the plain one runs.
        let background_battery = Conditions8 {
            now: 10,
            network: Network8::Unmetered,
            power: Power8::Battery,
            app_state: AppState8::Background,
        };
        let decisions = scheduler.tick8(background_battery);
        assert_eq!(decisions, vec![BgDecision8::Started("plain".to_string())]);

        // Foreground on battery: discretionary may run.
        let foreground = Conditions8 {
            app_state: AppState8::Foreground,
            ..background_battery
        };
        let decisions = scheduler.tick8(Conditions8 { now: 20, ..foreground });
        assert_eq!(decisions, vec![BgDecision8::Started("photo-sync".to_string())]);

        // Background on cellular pauses it again.
        let background_cellular = Conditions8 {
            now: 30,
            network: Network8::Cellular,
            power: Power8::Charging,
            app_state: AppState8::Background,
        };
        let decisions = scheduler.tick8(background_cellular);
        assert_eq!(
            decisions,
            vec![BgDecision8::Paused(
                "photo-sync".to_string(),
                PauseReason8::DiscretionaryDeferred
            )]
        );
        assert_eq!(scheduler.state8("photo-sync"), Some(TransferState8::Paused));
        assert_eq!(scheduler.state8("plain"), Some(TransferState8::Running));

        // Charging on unmetered in the background resumes it.
        let decisions = scheduler.tick8(Conditions8 {
            now: 40,
            network: Network8::Unmetered,
            power: Power8::Charging,
            app_state: AppState8::Background,
        });
        assert_eq!(decisions, vec![BgDecision8::Started("photo-sync".to_string())]);
        assert!(scheduler.journal8().iter().any(|entry| {
            entry.transfer_id == "photo-sync"
                && entry.event == BgEvent8::Started { resumed: true }
        }));
        // A resume is not a second distinct transfer.
        assert_eq!(scheduler.transfers_ever_started8(), 2);
        assert_eq!(scheduler.start_events8(), 3);
    }

    #[test]
    fn requirements_earliest_begin_and_deadline_gate_transfers() {
        let mut scheduler = BgTransferScheduler8::new(4);
        let mut spec = TransferSpec8::upload("backup", 500);
        spec.requires_power = true;
        spec.requires_unmetered = true;
        spec.earliest_begin = 100;
        spec.deadline = Some(200);
        scheduler.submit8(spec, 0).unwrap();
        let mut doomed = TransferSpec8::download("doomed", 500);
        doomed.deadline = Some(150);
        scheduler.submit8(doomed, 0).unwrap();

        // Before earliest_begin nothing starts, even with
        // perfect conditions for the other transfer it does.
        let decisions = scheduler.tick8(Conditions8::good(50));
        assert_eq!(decisions, vec![BgDecision8::Started("doomed".to_string())]);

        // Cellular on battery blocks backup twice over; the
        // unmetered requirement reports first.
        let weak = Conditions8 {
            now: 120,
            network: Network8::Cellular,
            power: Power8::Battery,
            app_state: AppState8::Foreground,
        };
        assert!(scheduler.tick8(weak).is_empty());
        assert_eq!(scheduler.state8("backup"), Some(TransferState8::Queued));

        // Past doomed's deadline it fails; backup starts
        // once conditions are good, then fails too when its
        // own deadline passes unfinished.
        let decisions = scheduler.tick8(Conditions8::good(151));
        assert_eq!(
            decisions,
            vec![
                BgDecision8::Failed("doomed".to_string(), FailReason8::DeadlineMissed),
                BgDecision8::Started("backup".to_string()),
            ]
        );
        assert!(!scheduler.progress8("backup", 250, 160).unwrap());
        assert_eq!(scheduler.bytes_remaining8("backup"), Some(250));
        let decisions = scheduler.tick8(Conditions8::good(201));
        assert_eq!(
            decisions,
            vec![BgDecision8::Failed(
                "backup".to_string(),
                FailReason8::DeadlineMissed
            )]
        );
        assert_eq!(scheduler.state8("backup"), Some(TransferState8::Failed));
        assert!(!scheduler.cancel8("backup", 210));
    }

    #[test]
    fn twenty_one_transfers_all_start_across_ticks() {
        let mut scheduler = BgTransferScheduler8::new(4);
        for i in 0..21 {
            scheduler
                .submit8(TransferSpec8::download(&format!("t{i}"), 100), 0)
                .unwrap();
        }
        let mut now = 0;
        while scheduler.transfers_ever_started8() < 21 {
            scheduler.tick8(Conditions8::good(now));
            // Complete everything running so slots recycle.
            let running: Vec<String> = (0..21)
                .map(|i| format!("t{i}"))
                .filter(|id| scheduler.state8(id) == Some(TransferState8::Running))
                .collect();
            assert!(!running.is_empty(), "scheduler stalled at {now}");
            for id in running {
                assert!(scheduler.progress8(&id, 100, now).unwrap());
            }
            now += 10;
            assert!(now < 10_000, "21 transfers never all started");
        }
        assert_eq!(scheduler.transfers_ever_started8(), 21);
        assert_eq!(scheduler.start_events8(), 21);
        assert_eq!(scheduler.running_count8(), 0);
        let started = scheduler
            .journal8()
            .iter()
            .filter(|entry| matches!(entry.event, BgEvent8::Started { .. }))
            .count();
        assert_eq!(started, 21);
    }

    // -- Notification service extension ---------------------------------

    #[test]
    fn extension_modifies_and_delivers_within_budget() {
        let mut ext = NotificationServiceExt8::new();
        assert_eq!(ext.state8(), NseState8::Idle);
        ext.receive8(MutableContent8::new("Hello", "body"), 100.0)
            .unwrap();
        assert_eq!(ext.state8(), NseState8::Modifying);
        assert!((ext.time_remaining8(110.0) - 20.0).abs() < 1e-9);
        ext.append_title8(105.0, " there").unwrap();
        ext.set_body8(106.0, "rich body").unwrap();
        ext.set_badge8(107.0, Some(3)).unwrap();
        assert!(ext.set_badge8(107.0, Some(-1)).is_err());
        ext.set_sound8(108.0, Some("ding.caf")).unwrap();
        ext.add_attachment8(109.0, Attachment8::new("img", 1024)).unwrap();

        let delivered = ext.finish8(120.0).unwrap();
        assert_eq!(ext.state8(), NseState8::DeliveredModified);
        assert_eq!(delivered.title, "Hello there");
        assert_eq!(delivered.body, "rich body");
        assert_eq!(delivered.badge, Some(3));
        assert_eq!(delivered.sound.as_deref(), Some("ding.caf"));
        assert_eq!(delivered.attachments.len(), 1);
        assert_eq!(ext.delivered_content8(), Some(&delivered));
        assert!(ext.finish8(121.0).is_err());
    }

    #[test]
    fn extension_enforces_attachment_limits() {
        let mut ext = NotificationServiceExt8::new();
        ext.receive8(MutableContent8::new("t", "b"), 0.0).unwrap();
        assert!(ext
            .add_attachment8(1.0, Attachment8::new("huge", MAX_ATTACHMENT_BYTES8 + 1))
            .is_err());
        ext.add_attachment8(1.0, Attachment8::new("max", MAX_ATTACHMENT_BYTES8))
            .unwrap();
        assert!(ext
            .add_attachment8(2.0, Attachment8::new("max", 1))
            .is_err());
        for i in 0..MAX_ATTACHMENTS8 - 1 {
            ext.add_attachment8(3.0, Attachment8::new(&format!("a{i}"), 1))
                .unwrap();
        }
        assert!(ext.add_attachment8(4.0, Attachment8::new("extra", 1)).is_err());
        ext.remove_attachment8(5.0, "a0").unwrap();
        assert!(ext.remove_attachment8(5.0, "a0").is_err());
        ext.add_attachment8(6.0, Attachment8::new("extra", 1)).unwrap();
        let delivered = ext.finish8(7.0).unwrap();
        assert_eq!(delivered.attachments.len(), MAX_ATTACHMENTS8);
    }

    #[test]
    fn expiry_mid_modification_delivers_best_attempt() {
        let mut ext = NotificationServiceExt8::with_budget8(30.0);
        ext.receive8(MutableContent8::new("Original", "body"), 0.0)
            .unwrap();
        ext.set_title8(10.0, "Modified").unwrap();
        // The clock passes the deadline: the tick delivers
        // the content as modified so far.
        assert!(ext.tick8(31.0));
        assert_eq!(ext.state8(), NseState8::DeliveredBestAttempt);
        let delivered = ext.delivered_content8().unwrap();
        assert_eq!(delivered.title, "Modified");
        assert_eq!(delivered.body, "body");
        assert!(ext.journal8().iter().any(|entry| {
            entry.event == NseEvent8::DeliveredBestAttempt { modified: true }
        }));
        assert!(!ext.tick8(32.0));
    }

    #[test]
    fn expiry_before_modification_delivers_original() {
        let mut ext = NotificationServiceExt8::with_budget8(30.0);
        let original = MutableContent8::new("Original", "untouched");
        ext.receive8(original.clone(), 0.0).unwrap();
        // A modification attempted at the deadline is
        // refused and the original goes out.
        assert!(ext.set_title8(30.0, "Too late").is_err());
        assert_eq!(ext.state8(), NseState8::DeliveredBestAttempt);
        assert_eq!(ext.delivered_content8(), Some(&original));
        assert!(!ext.was_modified8());

        // A fresh cycle: serviceExtensionTimeWillExpire
        // with no modifications also delivers the original.
        ext.receive8(original.clone(), 100.0).unwrap();
        assert_eq!(ext.state8(), NseState8::Modifying);
        assert_eq!(ext.expire8(120.0), Some(original));
        assert_eq!(ext.expire8(121.0), None);
        assert!(ext.journal8().iter().any(|entry| {
            entry.event == NseEvent8::DeliveredBestAttempt { modified: false }
        }));
    }

    // -- Widget reload budget -------------------------------------------

    #[test]
    fn reload_budget_consumes_and_rolls_after_a_day() {
        let mut budget = WidgetReloadBudget8::new(3);
        assert_eq!(budget.remaining_budget8(0), 3);
        for at in [0, 10, 20] {
            assert_eq!(
                budget.request_reload8(at, 0.9, ReloadOrigin8::App).unwrap(),
                ReloadDecision8::Granted
            );
        }
        assert_eq!(budget.remaining_budget8(30), 0);
        assert_eq!(budget.used_in_window8(30), 3);
        assert_eq!(budget.next_reset8(30), Some(WINDOW_SECS8));
        // System reloads never count.
        assert_eq!(
            budget.request_reload8(30, 0.1, ReloadOrigin8::System).unwrap(),
            ReloadDecision8::Granted
        );
        assert_eq!(budget.used_in_window8(30), 3);
        // Exhausted for the app, even at moderate relevance.
        assert_eq!(
            budget.request_reload8(30, 0.5, ReloadOrigin8::App).unwrap(),
            ReloadDecision8::Denied(ReloadDeny8::BudgetExhausted)
        );
        assert!(budget.request_reload8(30, 1.5, ReloadOrigin8::App).is_err());
        // Once the last charged reload ages out, the
        // window has rolled.
        assert_eq!(budget.remaining_budget8(WINDOW_SECS8 + 21), 3);
        assert_eq!(
            budget
                .request_reload8(WINDOW_SECS8 + 21, 0.5, ReloadOrigin8::App)
                .unwrap(),
            ReloadDecision8::Granted
        );
        assert_eq!(budget.granted_total8(), 4);
    }

    #[test]
    fn scarce_budget_denies_low_relevance_and_borrows_for_high() {
        let mut budget = WidgetReloadBudget8::new(50);
        for i in 0..38 {
            assert_eq!(
                budget.request_reload8(i, 0.9, ReloadOrigin8::App).unwrap(),
                ReloadDecision8::Granted
            );
        }
        // 12 remain: under a quarter of 50, so the budget
        // is scarce and low relevance is denied.
        assert_eq!(budget.remaining_budget8(100), 12);
        assert_eq!(
            budget.request_reload8(100, 0.3, ReloadOrigin8::App).unwrap(),
            ReloadDecision8::Denied(ReloadDeny8::LowRelevanceWhenScarce)
        );
        assert_eq!(budget.remaining_budget8(100), 12);
        for i in 0..12 {
            assert_eq!(
                budget.request_reload8(200 + i, 0.6, ReloadOrigin8::App).unwrap(),
                ReloadDecision8::Granted
            );
        }
        assert_eq!(budget.remaining_budget8(300), 0);
        // Very high relevance borrows up to a tenth of the
        // budget (5), then borrowing stops too.
        for i in 0..5 {
            assert_eq!(
                budget.request_reload8(300 + i, 0.95, ReloadOrigin8::App).unwrap(),
                ReloadDecision8::GrantedBorrowed
            );
        }
        assert_eq!(
            budget.request_reload8(310, 0.95, ReloadOrigin8::App).unwrap(),
            ReloadDecision8::Denied(ReloadDeny8::BudgetExhausted)
        );
        assert_eq!(budget.used_in_window8(310), 55);
        assert_eq!(budget.remaining_budget8(310), 0);
    }

    #[test]
    fn timeline_picks_next_and_current_and_prunes_expired() {
        let mut timeline = WidgetTimeline8::new();
        let mut first = TimelineEntry8::new(100, "morning");
        first.stale_date = Some(300);
        timeline.add_entry8(TimelineEntry8::new(500, "evening"));
        timeline.add_entry8(first);
        timeline.add_entry8(TimelineEntry8::new(300, "midday"));

        assert_eq!(timeline.next_entry8(0).unwrap().payload, "morning");
        assert_eq!(timeline.next_entry8(100).unwrap().payload, "midday");
        assert_eq!(timeline.next_entry8(500), None);
        assert_eq!(timeline.current_entry8(50), None);
        assert_eq!(timeline.current_entry8(150).unwrap().payload, "morning");
        assert_eq!(timeline.current_entry8(350).unwrap().payload, "midday");
        // At 300 the morning entry is stale, but midday is
        // already in effect.
        assert!(timeline.entries8()[0].is_expired8(300));
        assert_eq!(timeline.prune_expired8(300), 1);
        assert_eq!(timeline.entries8().len(), 2);
        assert_eq!(timeline.current_entry8(300).unwrap().payload, "midday");
    }

    // -- Live Activities -------------------------------------------------

    fn started_activity() -> LiveActivity8 {
        let mut content = ActivityContentState8::new("preparing");
        content.progress = Some(0.1);
        LiveActivity8::start8(
            ActivityAttributes8::new("order-1", "delivery"),
            content,
            "token-a",
            1000,
        )
        .unwrap()
    }

    #[test]
    fn live_activity_lifecycle_and_dismissal_policies() {
        let mut activity = started_activity();
        assert_eq!(activity.state8(), LiveActivityState8::Active);
        assert!(activity.is_visible8(1000));
        let mut update = ActivityContentState8::new("on its way");
        update.progress = Some(0.5);
        activity.update8(1100, update).unwrap();
        assert_eq!(activity.content8().status, "on its way");
        assert_eq!(activity.updates_total8(), 1);

        let dismissal = activity
            .end8(1200, DismissalPolicy8::Default, None)
            .unwrap();
        assert_eq!(dismissal, 1200 + DEFAULT_DISMISSAL_SECS8);
        assert_eq!(activity.state8(), LiveActivityState8::Ended);
        assert!(activity.is_visible8(1300));
        assert!(activity
            .update8(1300, ActivityContentState8::new("late"))
            .is_err());
        assert!(activity
            .end8(1300, DismissalPolicy8::Immediate, None)
            .is_err());
        activity.tick8(dismissal - 1);
        assert_eq!(activity.state8(), LiveActivityState8::Ended);
        activity.tick8(dismissal);
        assert_eq!(activity.state8(), LiveActivityState8::Dismissed);
        assert!(!activity.is_visible8(dismissal));

        let mut immediate = started_activity();
        assert_eq!(
            immediate.end8(2000, DismissalPolicy8::Immediate, None).unwrap(),
            2000
        );
        assert_eq!(immediate.state8(), LiveActivityState8::Dismissed);

        let mut scheduled = started_activity();
        assert!(scheduled
            .end8(2000, DismissalPolicy8::After(1500), None)
            .is_err());
        let mut final_state = ActivityContentState8::new("delivered");
        final_state.progress = Some(1.0);
        assert_eq!(
            scheduled
                .end8(2000, DismissalPolicy8::After(2600), Some(final_state))
                .unwrap(),
            2600
        );
        assert_eq!(scheduled.content8().status, "delivered");
        assert!(scheduled.is_visible8(2599));
        assert!(!scheduled.is_visible8(2600));
    }

    #[test]
    fn live_activity_staleness_follows_stale_date() {
        let mut activity = started_activity();
        let mut update = ActivityContentState8::new("waiting");
        update.stale_date = Some(1500);
        activity.update8(1100, update).unwrap();
        assert!(!activity.is_stale8(1499));
        assert!(activity.is_stale8(1500));
        activity.tick8(1500);
        activity.tick8(1600);
        let stale_events = activity
            .journal8()
            .iter()
            .filter(|entry| entry.event == LiveEvent8::BecameStale)
            .count();
        assert_eq!(stale_events, 1);

        let mut fresh = ActivityContentState8::new("moving");
        fresh.stale_date = Some(3000);
        activity.update8(1700, fresh).unwrap();
        assert!(!activity.is_stale8(1700));
        assert!(activity.is_stale8(3000));
        // An ended activity is not stale, it is over.
        activity.end8(3100, DismissalPolicy8::Default, None).unwrap();
        assert!(!activity.is_stale8(3200));
    }

    #[test]
    fn push_token_rotation_and_frequent_update_budget() {
        let mut activity = started_activity();
        activity.set_max_updates_per_hour8(2);
        assert!(activity
            .update_via_push8("token-a", 1100, ActivityContentState8::new("p1"))
            .is_ok());
        activity.rotate_push_token8("token-b", 1150).unwrap();
        assert!(activity
            .update_via_push8("token-a", 1200, ActivityContentState8::new("old"))
            .is_err());
        assert!(activity
            .update_via_push8("token-b", 1200, ActivityContentState8::new("p2"))
            .is_ok());
        assert_eq!(activity.updates_in_last_hour8(1200), 2);

        // The hourly budget is spent: a low-relevance
        // update is refused, a high-relevance one goes.
        let mut low = ActivityContentState8::new("low");
        low.relevance = 0.3;
        assert!(activity.update8(1250, low).is_err());
        let mut high = ActivityContentState8::new("high");
        high.relevance = 0.9;
        activity.update8(1250, high).unwrap();
        assert_eq!(activity.content8().status, "high");
        assert!(activity.journal8().iter().any(|entry| {
            entry.event == LiveEvent8::UpdateRejected("frequent-update budget")
        }));

        // An hour after the last charged update the
        // window frees.
        activity
            .update8(1250 + UPDATE_WINDOW_SECS8 + 1, ActivityContentState8::new("later"))
            .unwrap();
        activity.set_relevance8(4900, 0.7).unwrap();
        assert!((activity.content8().relevance - 0.7).abs() < 1e-9);
        assert!(activity.set_relevance8(4900, 1.2).is_err());
        assert!(LiveActivity8::start8(
            ActivityAttributes8::new("", "delivery"),
            ActivityContentState8::new("x"),
            "token",
            0,
        )
        .is_err());
    }
}
