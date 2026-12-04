//! App-environment round 11: shortcut donation
//! relevance ranking, Spotlight index batching,
//! background-task expiration accounting, and share
//! extension activation matching.
//!
//! The shortcuts module records that a phrase was
//! donated; it does not decide which donations the
//! system should surface. `DonationRanker11` models the
//! `INInteraction` side: each donation carries a
//! relevance score and a timestamp, ranking decays
//! relevance with a half-life, boosts intents the user
//! repeats, caps how many suggestions one intent may
//! hold, and prunes donations older than a maximum age.
//! Deleting donations by identifier or by intent
//! follows the `INInteraction` deletion semantics.
//!
//! `SpotlightIndex11` batches index mutations the way
//! `CSSearchableIndex` batches them: operations inside
//! a batch coalesce (index-then-delete is a delete,
//! delete-then-index is an index, repeated indexing
//! keeps the last content), the batch commits
//! atomically with added/updated/removed accounting,
//! and items past their expiration date are purged
//! instead of returned.
//!
//! `BackgroundLedger11` deepens the background-task
//! model: tasks draw from one shared system pool, so
//! one long task starves the others; expirations fire
//! in deadline order; and ending a task after its
//! expiration handler ran is recorded as a violation,
//! the accounting iOS uses before it terminates an app
//! that ignores its handlers.
//!
//! `ShareActivation11` evaluates a share extension's
//! activation rule in its dictionary form
//! (`NSExtensionActivationSupportsImage` and friends,
//! with per-kind maxima) against the attachments a
//! share sheet actually carries, naming every reason
//! the extension stays hidden.

// ---------------------------------------------------------------------
// Donation relevance ranking
// ---------------------------------------------------------------------

/// One donated interaction.
#[derive(Debug, Clone, PartialEq)]
pub struct Donation11 {
    /// Caller-chosen identifier (`INInteraction`
    /// identifier); deletion targets these.
    pub identifier: String,
    pub intent: String,
    /// Relevance the app assigned, clamped to 0..=1.
    pub relevance: f64,
    /// Seconds since 1970 when the interaction ran.
    pub donated_at: i64,
}

impl Donation11 {
    pub fn new11(identifier: &str, intent: &str, relevance: f64, donated_at: i64) -> Self {
        Self {
            identifier: identifier.to_string(),
            intent: intent.to_string(),
            relevance: relevance.clamp(0.0, 1.0),
            donated_at,
        }
    }
}

/// Ranking knobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DonationPolicy11 {
    /// Seconds for relevance to decay to half.
    pub half_life_secs: f64,
    /// Donations older than this are pruned, seconds.
    pub max_age_secs: i64,
    /// Most suggestions one intent may hold.
    pub per_intent_cap: usize,
    /// Most suggestions overall.
    pub limit: usize,
}

impl DonationPolicy11 {
    pub fn standard11() -> Self {
        Self {
            half_life_secs: 7.0 * 86_400.0,
            max_age_secs: 90 * 86_400,
            per_intent_cap: 3,
            limit: 10,
        }
    }
}

impl Default for DonationPolicy11 {
    fn default() -> Self {
        Self::standard11()
    }
}

/// One ranked suggestion with its score breakdown.
#[derive(Debug, Clone, PartialEq)]
pub struct RankedDonation11 {
    pub identifier: String,
    pub intent: String,
    /// Effective score after decay and frequency boost.
    pub score: f64,
    /// The decayed relevance before the boost.
    pub decayed_relevance: f64,
    /// How many times this (intent, identifier) pair
    /// has been donated, replacements included.
    pub frequency: usize,
}

/// The donation store and ranker.
#[derive(Debug, Default)]
pub struct DonationRanker11 {
    donations: Vec<Donation11>,
    /// Donations ever made per (intent, identifier),
    /// including ones a re-donation replaced: the
    /// frequency signal the boost reads.
    counts: std::collections::HashMap<(String, String), usize>,
}

impl DonationRanker11 {
    pub fn new11() -> Self {
        Self::default()
    }

    /// Record a donation. Donating the same identifier
    /// again replaces the older record, the way
    /// re-donating an interaction refreshes it, but the
    /// frequency count keeps rising: repeated donations
    /// are exactly the signal the boost rewards.
    pub fn donate11(&mut self, donation: Donation11) {
        *self
            .counts
            .entry((donation.intent.clone(), donation.identifier.clone()))
            .or_insert(0) += 1;
        self.donations
            .retain(|d| d.identifier != donation.identifier);
        self.donations.push(donation);
    }

    pub fn donation_count11(&self) -> usize {
        self.donations.len()
    }

    /// Delete donations by identifier. Returns how many
    /// were removed.
    pub fn delete_donations11(&mut self, identifiers: &[&str]) -> usize {
        let before = self.donations.len();
        self.donations
            .retain(|d| !identifiers.contains(&d.identifier.as_str()));
        self.counts
            .retain(|(_, identifier), _| !identifiers.contains(&identifier.as_str()));
        before - self.donations.len()
    }

    /// Delete every donation of one intent.
    pub fn delete_intent11(&mut self, intent: &str) -> usize {
        let before = self.donations.len();
        self.donations.retain(|d| d.intent != intent);
        self.counts.retain(|(i, _), _| i != intent);
        before - self.donations.len()
    }

    /// Rank suggestions at `now`: prune donations older
    /// than the policy's maximum age, decay relevance by
    /// half-life, boost by `1 + log2(frequency)`, then
    /// take the best under the per-intent cap and the
    /// overall limit. Ties break toward the more recent
    /// donation, then by identifier, so ranking is
    /// deterministic.
    pub fn rank11(&self, now: i64, policy: &DonationPolicy11) -> Vec<RankedDonation11> {
        let mut scored: Vec<(RankedDonation11, i64)> = Vec::new();
        for donation in &self.donations {
            let age = now - donation.donated_at;
            if age > policy.max_age_secs {
                continue;
            }
            let frequency = self
                .counts
                .get(&(donation.intent.clone(), donation.identifier.clone()))
                .copied()
                .unwrap_or(1)
                .max(1);
            let decay = if policy.half_life_secs > 0.0 {
                0.5f64.powf(age.max(0) as f64 / policy.half_life_secs)
            } else {
                1.0
            };
            let decayed = donation.relevance * decay;
            let boost = 1.0 + (frequency as f64).log2();
            scored.push((
                RankedDonation11 {
                    identifier: donation.identifier.clone(),
                    intent: donation.intent.clone(),
                    score: decayed * boost,
                    decayed_relevance: decayed,
                    frequency,
                },
                donation.donated_at,
            ));
        }
        scored.sort_by(|a, b| {
            b.0.score
                .partial_cmp(&a.0.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.cmp(&a.1))
                .then(a.0.identifier.cmp(&b.0.identifier))
        });
        let mut ranked = Vec::new();
        let mut per_intent: Vec<(String, usize)> = Vec::new();
        for (entry, _) in scored {
            if ranked.len() >= policy.limit {
                break;
            }
            let count = per_intent
                .iter_mut()
                .find(|(intent, _)| *intent == entry.intent);
            match count {
                Some((_, n)) => {
                    if *n >= policy.per_intent_cap {
                        continue;
                    }
                    *n += 1;
                }
                None => per_intent.push((entry.intent.clone(), 1)),
            }
            ranked.push(entry);
        }
        ranked
    }
}

// ---------------------------------------------------------------------
// Spotlight index batching
// ---------------------------------------------------------------------

/// One searchable item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotlightItem11 {
    pub domain: String,
    pub unique_id: String,
    pub title: String,
    pub content: String,
    /// Unix seconds after which the item is purged.
    pub expiration_unix: Option<i64>,
}

impl SpotlightItem11 {
    pub fn new11(domain: &str, unique_id: &str, title: &str, content: &str) -> Self {
        Self {
            domain: domain.to_string(),
            unique_id: unique_id.to_string(),
            title: title.to_string(),
            content: content.to_string(),
            expiration_unix: None,
        }
    }

    pub fn expires11(mut self, expiration_unix: i64) -> Self {
        self.expiration_unix = Some(expiration_unix);
        self
    }

    fn key11(&self) -> (String, String) {
        (self.domain.clone(), self.unique_id.clone())
    }
}

/// What a committed batch changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpotlightCommit11 {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    /// Expired items purged by this commit.
    pub purged_expired: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingOp11 {
    Index(SpotlightItem11),
    Delete,
}

/// A Spotlight index with batched, coalescing writes.
#[derive(Debug, Default)]
pub struct SpotlightIndex11 {
    items: Vec<SpotlightItem11>,
    pending: Vec<((String, String), PendingOp11)>,
    in_batch: bool,
}

impl SpotlightIndex11 {
    pub fn new11() -> Self {
        Self::default()
    }

    pub fn item_count11(&self) -> usize {
        self.items.len()
    }

    pub fn item11(&self, domain: &str, unique_id: &str) -> Option<&SpotlightItem11> {
        self.items
            .iter()
            .find(|i| i.domain == domain && i.unique_id == unique_id)
    }

    /// Open a batch. Operations before `commit11`
    /// coalesce per item key.
    pub fn begin_batch11(&mut self) {
        self.in_batch = true;
    }

    fn record11(&mut self, key: (String, String), op: PendingOp11) {
        if let Some((_, existing)) = self.pending.iter_mut().find(|(k, _)| *k == key) {
            *existing = op;
        } else {
            self.pending.push((key, op));
        }
    }

    /// Index (add or replace) an item. Outside a batch
    /// this commits immediately.
    pub fn index11(&mut self, item: SpotlightItem11) -> SpotlightCommit11 {
        let key = item.key11();
        self.record11(key, PendingOp11::Index(item));
        if self.in_batch {
            SpotlightCommit11::default()
        } else {
            self.commit11(i64::MIN)
        }
    }

    /// Delete one item by key.
    pub fn delete11(&mut self, domain: &str, unique_id: &str) -> SpotlightCommit11 {
        self.record11(
            (domain.to_string(), unique_id.to_string()),
            PendingOp11::Delete,
        );
        if self.in_batch {
            SpotlightCommit11::default()
        } else {
            self.commit11(i64::MIN)
        }
    }

    /// Delete every item in a domain.
    pub fn delete_domain11(&mut self, domain: &str) -> SpotlightCommit11 {
        let keys: Vec<(String, String)> = self
            .items
            .iter()
            .filter(|i| i.domain == domain)
            .map(|i| i.key11())
            .collect();
        for key in keys {
            self.record11(key, PendingOp11::Delete);
        }
        if self.in_batch {
            SpotlightCommit11::default()
        } else {
            self.commit11(i64::MIN)
        }
    }

    /// Apply the pending batch at time `now`, purging
    /// expired items. Indexing an existing key counts
    /// as an update; deleting a missing key counts as
    /// nothing.
    pub fn commit11(&mut self, now: i64) -> SpotlightCommit11 {
        self.in_batch = false;
        let mut report = SpotlightCommit11::default();
        let pending = std::mem::take(&mut self.pending);
        for (key, op) in pending {
            match op {
                PendingOp11::Index(item) => {
                    if let Some(existing) = self
                        .items
                        .iter_mut()
                        .find(|i| i.domain == key.0 && i.unique_id == key.1)
                    {
                        *existing = item;
                        report.updated += 1;
                    } else {
                        self.items.push(item);
                        report.added += 1;
                    }
                }
                PendingOp11::Delete => {
                    let before = self.items.len();
                    self.items
                        .retain(|i| !(i.domain == key.0 && i.unique_id == key.1));
                    if self.items.len() < before {
                        report.removed += 1;
                    }
                }
            }
        }
        if now != i64::MIN {
            let before = self.items.len();
            self.items
                .retain(|i| i.expiration_unix.map_or(true, |exp| exp > now));
            report.purged_expired = before - self.items.len();
        }
        report
    }

    /// Search: every query token must appear in the
    /// title or content (case-insensitive substring).
    /// Title matches outrank content matches; expired
    /// items at `now` are excluded.
    pub fn search11(&self, query: &str, now: i64) -> Vec<&SpotlightItem11> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, &SpotlightItem11)> = Vec::new();
        for item in &self.items {
            if item.expiration_unix.map_or(false, |exp| exp <= now) {
                continue;
            }
            let title = item.title.to_ascii_lowercase();
            let content = item.content.to_ascii_lowercase();
            let mut title_hits = 0usize;
            let mut matched = true;
            for token in &tokens {
                if title.contains(token) {
                    title_hits += 1;
                } else if !content.contains(token) {
                    matched = false;
                    break;
                }
            }
            if matched {
                scored.push((title_hits, item));
            }
        }
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(a.1.domain.cmp(&b.1.domain))
                .then(a.1.unique_id.cmp(&b.1.unique_id))
        });
        scored.into_iter().map(|(_, item)| item).collect()
    }
}

// ---------------------------------------------------------------------
// Background-task expiration accounting
// ---------------------------------------------------------------------

/// One live background task in the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerTask11 {
    pub id: u64,
    pub name: String,
    /// Seconds of pool time this task asked for.
    pub requested_secs: u64,
    /// Seconds of pool time it has consumed.
    pub consumed_secs: u64,
    /// Begin order, for expiration tie-breaking.
    pub sequence: u64,
}

/// A task whose expiration handler fired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredTask11 {
    pub id: u64,
    pub name: String,
    pub consumed_secs: u64,
}

/// What ending a task did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndOutcome11 {
    /// Ended while still live.
    Ended,
    /// Ended after the expiration handler already ran:
    /// a violation, counted in the ledger.
    EndedAfterExpiration,
    /// No such task ever existed (or it already ended
    /// cleanly).
    Unknown,
}

/// Background tasks drawing from one shared pool.
#[derive(Debug)]
pub struct BackgroundLedger11 {
    pool_secs: u64,
    pool_remaining: u64,
    tasks: Vec<LedgerTask11>,
    expired_ids: Vec<u64>,
    ended_ids: Vec<u64>,
    next_id: u64,
    next_sequence: u64,
    violations: usize,
    expirations: Vec<ExpiredTask11>,
}

impl BackgroundLedger11 {
    /// A ledger whose system pool grants `pool_secs`
    /// seconds of background time in total.
    pub fn new11(pool_secs: u64) -> Self {
        Self {
            pool_secs,
            pool_remaining: pool_secs,
            tasks: Vec::new(),
            expired_ids: Vec::new(),
            ended_ids: Vec::new(),
            next_id: 1,
            next_sequence: 0,
            violations: 0,
            expirations: Vec::new(),
        }
    }

    /// Begin a task asking for `requested_secs` of pool
    /// time. The request is capped at the pool size; a
    /// task begun with an empty pool expires on the
    /// next advance.
    pub fn begin11(&mut self, name: &str, requested_secs: u64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.tasks.push(LedgerTask11 {
            id,
            name: name.to_string(),
            requested_secs: requested_secs.min(self.pool_secs),
            consumed_secs: 0,
            sequence,
        });
        id
    }

    /// End a task. Ending after expiration is a
    /// violation and is counted.
    pub fn end11(&mut self, id: u64) -> EndOutcome11 {
        if let Some(pos) = self.tasks.iter().position(|t| t.id == id) {
            self.tasks.remove(pos);
            self.ended_ids.push(id);
            return EndOutcome11::Ended;
        }
        if self.expired_ids.contains(&id) {
            self.violations += 1;
            // Count each expired task once: a second end
            // call is merely unknown.
            self.expired_ids.retain(|&e| e != id);
            self.ended_ids.push(id);
            return EndOutcome11::EndedAfterExpiration;
        }
        EndOutcome11::Unknown
    }

    /// Advance the clock `secs` seconds. Live tasks
    /// consume pool time in parallel (each second of
    /// wall time costs one second per live task, the
    /// way concurrent assertions drain the system
    /// budget). A task expires when it has consumed its
    /// request or when the pool runs dry, whichever
    /// comes first; expirations fire in deadline order
    /// (earliest exhaustion first, ties by begin
    /// order). Returns the tasks expired by this
    /// advance, in firing order.
    pub fn advance11(&mut self, secs: u64) -> Vec<ExpiredTask11> {
        let mut fired: Vec<ExpiredTask11> = Vec::new();
        let mut remaining = secs;
        while remaining > 0 && !self.tasks.is_empty() {
            // Seconds until the next expiration event:
            // the smallest per-task remainder, or the
            // pool remainder shared across live tasks.
            let live = self.tasks.len() as u64;
            let pool_step = if live == 0 {
                remaining
            } else {
                self.pool_remaining.div_ceil(live)
            };
            let task_step = self
                .tasks
                .iter()
                .map(|t| t.requested_secs.saturating_sub(t.consumed_secs))
                .min()
                .unwrap_or(remaining);
            let step = remaining.min(pool_step).min(task_step).max(1);
            let step = step.min(remaining);
            for task in self.tasks.iter_mut() {
                task.consumed_secs += step;
            }
            self.pool_remaining = self
                .pool_remaining
                .saturating_sub(step.saturating_mul(live));
            remaining -= step;

            // Fire expirations: tasks at their request,
            // plus every task when the pool is dry.
            let pool_dry = self.pool_remaining == 0;
            let mut expiring: Vec<LedgerTask11> = Vec::new();
            let mut staying: Vec<LedgerTask11> = Vec::new();
            for task in self.tasks.drain(..) {
                if pool_dry || task.consumed_secs >= task.requested_secs {
                    expiring.push(task);
                } else {
                    staying.push(task);
                }
            }
            self.tasks = staying;
            expiring.sort_by_key(|t| t.sequence);
            for task in expiring {
                let expired = ExpiredTask11 {
                    id: task.id,
                    name: task.name,
                    consumed_secs: task.consumed_secs,
                };
                self.expired_ids.push(expired.id);
                self.expirations.push(expired.clone());
                fired.push(expired);
            }
            if step == 0 {
                break;
            }
        }
        fired
    }

    /// Pool seconds left: the system's
    /// `backgroundTimeRemaining`.
    pub fn time_remaining11(&self) -> u64 {
        self.pool_remaining
    }

    pub fn live_tasks11(&self) -> &[LedgerTask11] {
        &self.tasks
    }

    pub fn violations11(&self) -> usize {
        self.violations
    }

    pub fn expirations11(&self) -> &[ExpiredTask11] {
        &self.expirations
    }
}

// ---------------------------------------------------------------------
// Share extension activation matching
// ---------------------------------------------------------------------

/// Attachment kinds a share sheet can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentKind11 {
    Text,
    WebUrl,
    WebPage,
    Image,
    Movie,
    File,
    Other,
}

/// The attachments in one share request, by kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AttachmentSet11 {
    pub text: usize,
    pub web_url: usize,
    pub web_page: usize,
    pub image: usize,
    pub movie: usize,
    pub file: usize,
    pub other: usize,
}

impl AttachmentSet11 {
    pub fn total11(&self) -> usize {
        self.text + self.web_url + self.web_page + self.image + self.movie + self.file + self.other
    }

    fn count11(&self, kind: AttachmentKind11) -> usize {
        match kind {
            AttachmentKind11::Text => self.text,
            AttachmentKind11::WebUrl => self.web_url,
            AttachmentKind11::WebPage => self.web_page,
            AttachmentKind11::Image => self.image,
            AttachmentKind11::Movie => self.movie,
            AttachmentKind11::File => self.file,
            AttachmentKind11::Other => self.other,
        }
    }
}

/// A share extension's activation rule in dictionary
/// form. `None` for a kind means unsupported; `Some(n)`
/// caps that kind at `n` attachments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareActivationRule11 {
    pub text_max: Option<usize>,
    pub web_url_max: Option<usize>,
    pub web_page_max: Option<usize>,
    pub image_max: Option<usize>,
    pub movie_max: Option<usize>,
    pub file_max: Option<usize>,
    /// Cap across all kinds
    /// (`NSExtensionActivationSupportsAttachmentsWithMaxCount`).
    pub attachments_max: Option<usize>,
    /// `TRUEPREDICATE`: accept any non-empty share.
    pub true_predicate: bool,
}

impl ShareActivationRule11 {
    /// A rule supporting nothing; set fields to open it.
    pub fn none11() -> Self {
        Self {
            text_max: None,
            web_url_max: None,
            web_page_max: None,
            image_max: None,
            movie_max: None,
            file_max: None,
            attachments_max: None,
            true_predicate: false,
        }
    }

    fn max_for11(&self, kind: AttachmentKind11) -> Option<usize> {
        match kind {
            AttachmentKind11::Text => self.text_max,
            AttachmentKind11::WebUrl => self.web_url_max,
            AttachmentKind11::WebPage => self.web_page_max,
            AttachmentKind11::Image => self.image_max,
            AttachmentKind11::Movie => self.movie_max,
            AttachmentKind11::File => self.file_max,
            AttachmentKind11::Other => None,
        }
    }
}

/// Why a share extension stays hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationRefusal11 {
    /// The share carries no attachments.
    NoAttachments,
    /// A kind present in the share is not supported.
    UnsupportedKind { kind: AttachmentKind11, count: usize },
    /// A kind exceeds its per-kind maximum.
    KindOverMax {
        kind: AttachmentKind11,
        count: usize,
        max: usize,
    },
    /// The total exceeds the overall maximum.
    OverAttachmentsMax { total: usize, max: usize },
}

/// The activation verdict for one share request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationVerdict11 {
    pub active: bool,
    pub refusals: Vec<ActivationRefusal11>,
}

/// Evaluate an activation rule against a share's
/// attachments, collecting every refusal.
pub fn evaluate_activation11(
    rule: &ShareActivationRule11,
    attachments: &AttachmentSet11,
) -> ActivationVerdict11 {
    let mut refusals = Vec::new();
    if attachments.total11() == 0 {
        refusals.push(ActivationRefusal11::NoAttachments);
        return ActivationVerdict11 {
            active: false,
            refusals,
        };
    }
    if rule.true_predicate {
        return ActivationVerdict11 {
            active: true,
            refusals,
        };
    }
    for kind in [
        AttachmentKind11::Text,
        AttachmentKind11::WebUrl,
        AttachmentKind11::WebPage,
        AttachmentKind11::Image,
        AttachmentKind11::Movie,
        AttachmentKind11::File,
        AttachmentKind11::Other,
    ] {
        let count = attachments.count11(kind);
        if count == 0 {
            continue;
        }
        match rule.max_for11(kind) {
            None => refusals.push(ActivationRefusal11::UnsupportedKind { kind, count }),
            Some(max) if count > max => {
                refusals.push(ActivationRefusal11::KindOverMax { kind, count, max })
            }
            Some(_) => {}
        }
    }
    if let Some(max) = rule.attachments_max {
        if attachments.total11() > max {
            refusals.push(ActivationRefusal11::OverAttachmentsMax {
                total: attachments.total11(),
                max,
            });
        }
    }
    ActivationVerdict11 {
        active: refusals.is_empty(),
        refusals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY11: i64 = 86_400;

    #[test]
    fn donations_decay_and_prune() {
        let now = 100 * DAY11;
        let mut ranker = DonationRanker11::new11();
        ranker.donate11(Donation11::new11("fresh", "OrderIntent", 0.8, now));
        ranker.donate11(Donation11::new11(
            "week-old",
            "OrderIntent",
            0.8,
            now - 7 * DAY11,
        ));
        ranker.donate11(Donation11::new11(
            "ancient",
            "OrderIntent",
            1.0,
            now - 200 * DAY11,
        ));
        let ranked = ranker.rank11(now, &DonationPolicy11::standard11());
        assert_eq!(ranked.len(), 2, "ancient donation pruned");
        assert_eq!(ranked[0].identifier, "fresh");
        assert!((ranked[0].decayed_relevance - 0.8).abs() < 1e-9);
        // One half-life old: relevance halves.
        assert_eq!(ranked[1].identifier, "week-old");
        assert!((ranked[1].decayed_relevance - 0.4).abs() < 1e-9);
    }

    #[test]
    fn donations_frequency_boost_and_caps() {
        let now = 50 * DAY11;
        let mut ranker = DonationRanker11::new11();
        // Re-donating an identifier replaces the record
        // but raises its frequency: two donations of "a"
        // give frequency 2 and a 1 + log2(2) = 2 boost.
        ranker.donate11(Donation11::new11("a", "OrderIntent", 0.5, now));
        ranker.donate11(Donation11::new11("a", "OrderIntent", 0.9, now));
        assert_eq!(ranker.donation_count11(), 1);
        let ranked = ranker.rank11(now, &DonationPolicy11::standard11());
        assert!((ranked[0].decayed_relevance - 0.9).abs() < 1e-9);
        assert_eq!(ranked[0].frequency, 2);
        assert!((ranked[0].score - 1.8).abs() < 1e-9);

        // A repeatedly donated shortcut outranks a
        // single donation of equal relevance.
        let mut ranker = DonationRanker11::new11();
        ranker.donate11(Donation11::new11("once", "OrderIntent", 0.6, now));
        for _ in 0..4 {
            ranker.donate11(Donation11::new11("often", "OrderIntent", 0.6, now));
        }
        let ranked = ranker.rank11(now, &DonationPolicy11::standard11());
        assert_eq!(ranked[0].identifier, "often");
        assert_eq!(ranked[0].frequency, 4);
        assert_eq!(ranked[1].identifier, "once");

        // Per-intent cap: five OrderIntent donations,
        // cap three.
        let mut ranker = DonationRanker11::new11();
        for i in 0..5 {
            ranker.donate11(Donation11::new11(
                &format!("order{i}"),
                "OrderIntent",
                0.9 - i as f64 * 0.01,
                now,
            ));
        }
        ranker.donate11(Donation11::new11("ticket", "TicketsIntent", 0.1, now));
        let ranked = ranker.rank11(now, &DonationPolicy11::standard11());
        assert_eq!(ranked.len(), 4);
        assert_eq!(
            ranked.iter().filter(|r| r.intent == "OrderIntent").count(),
            3
        );
        assert_eq!(ranked[3].identifier, "ticket");
    }

    #[test]
    fn donations_delete_by_id_and_intent() {
        let now = 10 * DAY11;
        let mut ranker = DonationRanker11::new11();
        ranker.donate11(Donation11::new11("a", "OrderIntent", 0.5, now));
        ranker.donate11(Donation11::new11("b", "OrderIntent", 0.5, now));
        ranker.donate11(Donation11::new11("c", "TicketsIntent", 0.5, now));
        assert_eq!(ranker.delete_donations11(&["a", "missing"]), 1);
        assert_eq!(ranker.delete_intent11("OrderIntent"), 1);
        assert_eq!(ranker.donation_count11(), 1);
        let ranked = ranker.rank11(now, &DonationPolicy11::standard11());
        assert_eq!(ranked[0].identifier, "c");
    }

    #[test]
    fn spotlight_batch_coalesces_operations() {
        let mut index = SpotlightIndex11::new11();
        index.index11(SpotlightItem11::new11("docs", "1", "Alpha", "first"));
        assert_eq!(index.item_count11(), 1);

        index.begin_batch11();
        // Index then delete in one batch: a delete.
        index.index11(SpotlightItem11::new11("docs", "2", "Beta", "second"));
        index.delete11("docs", "2");
        // Delete then index: an update with new content.
        index.delete11("docs", "1");
        index.index11(SpotlightItem11::new11("docs", "1", "Alpha v2", "revised"));
        // Repeated indexing keeps the last content.
        index.index11(SpotlightItem11::new11("docs", "3", "Gamma", "draft"));
        index.index11(SpotlightItem11::new11("docs", "3", "Gamma", "final"));
        let commit = index.commit11(1000);
        assert_eq!(commit.added, 1);
        assert_eq!(commit.updated, 1);
        assert_eq!(commit.removed, 0);
        assert_eq!(index.item_count11(), 2);
        assert_eq!(index.item11("docs", "1").unwrap().title, "Alpha v2");
        assert_eq!(index.item11("docs", "3").unwrap().content, "final");
        assert!(index.item11("docs", "2").is_none());
    }

    #[test]
    fn spotlight_expiry_and_domain_delete() {
        let mut index = SpotlightIndex11::new11();
        index.index11(
            SpotlightItem11::new11("docs", "keep", "Keep", "stays").expires11(2000),
        );
        index.index11(
            SpotlightItem11::new11("docs", "gone", "Gone", "expires").expires11(500),
        );
        index.index11(SpotlightItem11::new11("mail", "m1", "Mail", "hello"));
        // Commit at 1000 purges the item expired at 500.
        let commit = index.commit11(1000);
        assert_eq!(commit.purged_expired, 1);
        assert!(index.item11("docs", "gone").is_none());
        assert!(index.item11("docs", "keep").is_some());
        // Search also excludes expired items.
        assert!(index.search11("expires", 1000).is_empty());
        assert_eq!(index.search11("stays", 1000).len(), 1);
        // Domain delete removes the rest of docs.
        let commit = index.delete_domain11("docs");
        assert_eq!(commit.removed, 1);
        assert_eq!(index.item_count11(), 1);
    }

    #[test]
    fn spotlight_search_ranks_title_hits_first() {
        let mut index = SpotlightIndex11::new11();
        index.index11(SpotlightItem11::new11(
            "docs",
            "content-hit",
            "Notes",
            "the quarterly report draft",
        ));
        index.index11(SpotlightItem11::new11(
            "docs",
            "title-hit",
            "Quarterly report",
            "summary inside",
        ));
        index.index11(SpotlightItem11::new11(
            "docs",
            "partial",
            "Quarterly",
            "no second token here",
        ));
        let results = index.search11("quarterly report", 0);
        assert_eq!(results.len(), 2, "every token must match");
        assert_eq!(results[0].unique_id, "title-hit");
        assert_eq!(results[1].unique_id, "content-hit");
        assert!(index.search11("", 0).is_empty());
    }

    #[test]
    fn ledger_tasks_expire_at_their_request() {
        let mut ledger = BackgroundLedger11::new11(100);
        let short = ledger.begin11("short", 10);
        let long = ledger.begin11("long", 40);
        let fired = ledger.advance11(10);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].id, short);
        assert_eq!(fired[0].consumed_secs, 10);
        assert_eq!(ledger.live_tasks11().len(), 1);
        // Ending the expired task is a violation.
        assert_eq!(ledger.end11(short), EndOutcome11::EndedAfterExpiration);
        assert_eq!(ledger.violations11(), 1);
        // A second end is merely unknown.
        assert_eq!(ledger.end11(short), EndOutcome11::Unknown);
        assert_eq!(ledger.violations11(), 1);
        // The long task ends cleanly.
        assert_eq!(ledger.end11(long), EndOutcome11::Ended);
        assert_eq!(ledger.end11(999), EndOutcome11::Unknown);
    }

    #[test]
    fn ledger_pool_starvation_expires_everything() {
        // Pool of 20 seconds; two tasks asking 15 each.
        // Concurrent consumption drains the pool in 10
        // wall seconds, expiring both.
        let mut ledger = BackgroundLedger11::new11(20);
        let first = ledger.begin11("first", 15);
        let second = ledger.begin11("second", 15);
        let fired = ledger.advance11(30);
        assert_eq!(fired.len(), 2);
        assert_eq!(fired[0].id, first, "begin order breaks ties");
        assert_eq!(fired[1].id, second);
        assert_eq!(fired[0].consumed_secs, 10);
        assert_eq!(ledger.time_remaining11(), 0);
        assert!(ledger.live_tasks11().is_empty());
    }

    #[test]
    fn ledger_deadline_order_across_tasks() {
        let mut ledger = BackgroundLedger11::new11(1000);
        let late = ledger.begin11("late", 50);
        let early = ledger.begin11("early", 20);
        let mid = ledger.begin11("mid", 35);
        let fired = ledger.advance11(60);
        let order: Vec<u64> = fired.iter().map(|f| f.id).collect();
        assert_eq!(order, [early, mid, late]);
        assert_eq!(ledger.expirations11().len(), 3);
        // Pool accounting: 20s x3 tasks + 15s x2 + 15s x1.
        assert_eq!(ledger.time_remaining11(), 1000 - (60 + 30 + 15));
    }

    #[test]
    fn share_activation_dictionary_rules() {
        let mut rule = ShareActivationRule11::none11();
        rule.image_max = Some(3);
        rule.text_max = Some(1);
        rule.attachments_max = Some(4);

        let ok = AttachmentSet11 {
            image: 2,
            text: 1,
            ..Default::default()
        };
        assert!(evaluate_activation11(&rule, &ok).active);

        let too_many_images = AttachmentSet11 {
            image: 4,
            ..Default::default()
        };
        let verdict = evaluate_activation11(&rule, &too_many_images);
        assert!(!verdict.active);
        assert!(verdict.refusals.contains(&ActivationRefusal11::KindOverMax {
            kind: AttachmentKind11::Image,
            count: 4,
            max: 3,
        }));

        let unsupported = AttachmentSet11 {
            movie: 1,
            ..Default::default()
        };
        let verdict = evaluate_activation11(&rule, &unsupported);
        assert!(verdict
            .refusals
            .contains(&ActivationRefusal11::UnsupportedKind {
                kind: AttachmentKind11::Movie,
                count: 1,
            }));

        let over_total = AttachmentSet11 {
            image: 3,
            text: 1,
            file: 1,
            ..Default::default()
        };
        let verdict = evaluate_activation11(&rule, &over_total);
        assert!(verdict
            .refusals
            .contains(&ActivationRefusal11::OverAttachmentsMax { total: 5, max: 4 }));
        // The unsupported file is named too.
        assert!(verdict
            .refusals
            .contains(&ActivationRefusal11::UnsupportedKind {
                kind: AttachmentKind11::File,
                count: 1,
            }));
    }

    #[test]
    fn share_activation_empty_and_true_predicate() {
        let rule = ShareActivationRule11::none11();
        let verdict = evaluate_activation11(&rule, &AttachmentSet11::default());
        assert!(!verdict.active);
        assert_eq!(verdict.refusals, [ActivationRefusal11::NoAttachments]);

        let mut rule = ShareActivationRule11::none11();
        rule.true_predicate = true;
        let anything = AttachmentSet11 {
            other: 7,
            ..Default::default()
        };
        assert!(evaluate_activation11(&rule, &anything).active);
        // TRUEPREDICATE still refuses an empty share.
        assert!(!evaluate_activation11(&rule, &AttachmentSet11::default()).active);
    }
}
