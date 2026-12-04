//! App-environment round 10: document file coordination,
//! pasteboard change counting with expiration, user
//! activity continuation validation, and extension point
//! activation rules.
//!
//! Four models, all deterministic and caller-driven:
//!
//! * `FileCoordinator10` is an `NSFileCoordinator` /
//!   `NSFilePresenter` model. Presenters register for a
//!   document, edit it with unsaved (dirty) content, and
//!   are asked to relinquish — saving first — in
//!   registration order before a coordinated access is
//!   granted; they reacquire in reverse order when the
//!   access ends. Reading and writing intents conflict
//!   reader-writer style: readers share, a writer is
//!   exclusive, and a fair FIFO queue per document means
//!   a reader arriving behind a queued writer waits for
//!   the writer instead of starving it. Queued operations
//!   execute when promoted, so a queued read observes the
//!   writer's bytes. Writing with the merging option
//!   three-way merges text against the caller's base
//!   version; replacing with a stale base version is
//!   refused. Moves carry presenters and queued accesses
//!   to the new URL; deletes notify presenters and fail
//!   queued accesses. A reading intent marked
//!   without-changes skips relinquish entirely, so it
//!   observes the last saved bytes.
//! * `Pasteboard10` / `PasteboardCenter10` model
//!   `UIPasteboard`: every content mutation increments
//!   `changeCount`, items set with an expiration are
//!   removed when the caller-driven clock reaches the
//!   deadline (the removal itself is a change), and
//!   local-only items are invisible to remote
//!   (universal-clipboard style) reads. The center holds
//!   the general pasteboard plus named ones, each with
//!   its own change count.
//! * `ActivityCenter10` models `NSUserActivity`:
//!   activity types are declared with required
//!   `userInfo` keys and per-type handoff/search/public
//!   indexing allowances. Validation reports every issue
//!   (undeclared type, missing or empty required keys,
//!   expired, non-HTTPS webpage URL, public indexing
//!   without search, search without a title) and derives
//!   handoff, search, and public-indexing eligibility
//!   from them. Only a handoff-eligible activity may
//!   become current; becoming current resigns the
//!   previous one, and the clock auto-resigns an expired
//!   current activity. A receiving center continues an
//!   incoming snapshot only when it declares the type,
//!   finds the required keys, and the activity is
//!   unexpired; a webpage URL continues as a universal
//!   link.
//! * `ExtensionRegistry10` evaluates
//!   `NSExtensionActivationRule` values against extension
//!   items. The dictionary form checks the documented
//!   support counts (`SupportsText`,
//!   `SupportsImageWithMaxCount`, and friends) with a
//!   per-constraint audit; an attachment whose category
//!   the rule does not support blocks activation. The
//!   predicate-string form parses the canonical
//!   `SUBQUERY(... UTI-CONFORMS-TO ...)` shape plus
//!   text subqueries, `AND`/`OR`/`NOT`, and
//!   `TRUEPREDICATE`/`FALSEPREDICATE`, and evaluates it
//!   over UTI conformance. Registrations are grouped by
//!   extension point.

use crate::EnvError;
use std::collections::HashMap;
use std::fmt;

// ---------------------------------------------------------------------
// Document file coordination
// ---------------------------------------------------------------------

/// Whether a coordinated access reads or writes, and with
/// which `NSFileCoordinator` options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessIntent10 {
    /// `readingIntent`. With `without_changes` the
    /// presenters are not asked to save or relinquish:
    /// the reader observes the last saved bytes.
    Reading10 { without_changes: bool },
    /// `writingIntent` with one of the writing options.
    Writing10 { options: WritingOptions10 },
}

impl AccessIntent10 {
    pub fn is_reading10(&self) -> bool {
        matches!(self, Self::Reading10 { .. })
    }

    pub fn is_writing10(&self) -> bool {
        matches!(self, Self::Writing10 { .. })
    }

    /// Short intent name used in journal details.
    pub fn name10(&self) -> &'static str {
        match self {
            Self::Reading10 { without_changes: false } => "reading",
            Self::Reading10 { without_changes: true } => "reading-without-changes",
            Self::Writing10 { options } => options.name10(),
        }
    }
}

/// The `NSFileWritingOptions` subset this round models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritingOptions10 {
    /// `forMerging`: a stale base version merges instead
    /// of failing.
    Merging10,
    /// `forReplacing`: a stale base version is refused.
    Replacing10,
    /// `forMoving`: the document URL changes.
    Moving10,
    /// `forDeleting`: the document is removed.
    Deleting10,
}

impl WritingOptions10 {
    pub fn name10(&self) -> &'static str {
        match self {
            Self::Merging10 => "writing-for-merging",
            Self::Replacing10 => "writing-for-replacing",
            Self::Moving10 => "writing-for-moving",
            Self::Deleting10 => "writing-for-deleting",
        }
    }
}

/// What a presenter is doing right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenterState10 {
    /// Holding the document normally.
    Active10,
    /// Relinquished to a reader until the read ends.
    RelinquishedToReader10,
    /// Relinquished to a writer until the write ends.
    RelinquishedToWriter10,
}

/// Why a coordination operation was refused. A refusal
/// never changes document, presenter, or access state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileCoordinationRefusal10 {
    EmptyUrl10,
    UnknownDocument10(String),
    DocumentExists10(String),
    EmptyPresenterId10,
    DuplicatePresenter10 { url: String, presenter_id: String },
    UnknownPresenter10 { url: String, presenter_id: String },
    PresenterRelinquished10 { presenter_id: String },
    UnknownAccess10(u64),
    AccessNotActive10 { access_id: u64, state: &'static str },
    VersionConflict10 { url: String, base_version: u64, current_version: u64 },
    MoveTargetExists10(String),
    EmptyMoveTarget10,
    InvalidIntent10 { detail: String },
    DocumentDeleted10(String),
}

impl FileCoordinationRefusal10 {
    pub fn reason10(&self) -> &'static str {
        match self {
            Self::EmptyUrl10 => "empty-url",
            Self::UnknownDocument10(_) => "unknown-document",
            Self::DocumentExists10(_) => "document-exists",
            Self::EmptyPresenterId10 => "empty-presenter-id",
            Self::DuplicatePresenter10 { .. } => "duplicate-presenter",
            Self::UnknownPresenter10 { .. } => "unknown-presenter",
            Self::PresenterRelinquished10 { .. } => "presenter-relinquished",
            Self::UnknownAccess10(_) => "unknown-access",
            Self::AccessNotActive10 { .. } => "access-not-active",
            Self::VersionConflict10 { .. } => "version-conflict",
            Self::MoveTargetExists10(_) => "move-target-exists",
            Self::EmptyMoveTarget10 => "empty-move-target",
            Self::InvalidIntent10 { .. } => "invalid-intent",
            Self::DocumentDeleted10(_) => "document-deleted",
        }
    }
}

impl fmt::Display for FileCoordinationRefusal10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyUrl10 => write!(f, "document url is empty"),
            Self::UnknownDocument10(url) => write!(f, "unknown document {url}"),
            Self::DocumentExists10(url) => write!(f, "document {url} already exists"),
            Self::EmptyPresenterId10 => write!(f, "presenter id is empty"),
            Self::DuplicatePresenter10 { url, presenter_id } => {
                write!(f, "presenter {presenter_id} is already registered for {url}")
            }
            Self::UnknownPresenter10 { url, presenter_id } => {
                write!(f, "presenter {presenter_id} is not registered for {url}")
            }
            Self::PresenterRelinquished10 { presenter_id } => {
                write!(f, "presenter {presenter_id} is relinquished and cannot act")
            }
            Self::UnknownAccess10(id) => write!(f, "unknown access {id}"),
            Self::AccessNotActive10 { access_id, state } => {
                write!(f, "access {access_id} is not active (state: {state})")
            }
            Self::VersionConflict10 { url, base_version, current_version } => write!(
                f,
                "document {url} is at version {current_version}, not base version {base_version}"
            ),
            Self::MoveTargetExists10(url) => {
                write!(f, "move target {url} already exists")
            }
            Self::EmptyMoveTarget10 => write!(f, "move target url is empty"),
            Self::InvalidIntent10 { detail } => write!(f, "invalid access intent: {detail}"),
            Self::DocumentDeleted10(url) => write!(f, "document {url} was deleted"),
        }
    }
}

impl std::error::Error for FileCoordinationRefusal10 {}

impl From<FileCoordinationRefusal10> for EnvError {
    fn from(refusal: FileCoordinationRefusal10) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

/// A granted held access. The caller reads or writes
/// under it, then ends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant10 {
    pub access_id: u64,
    pub url: String,
    pub requester: String,
    pub intent: AccessIntent10,
    /// Presenters that relinquished for this access, in
    /// relinquish order. They reacquire in reverse order
    /// when the access ends.
    pub relinquished_presenters: Vec<String>,
    /// Document version at grant time, after any
    /// presenter saves the relinquish triggered.
    pub version_at_grant: u64,
}

/// The outcome of a completed coordinated operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessResult10 {
    pub access_id: u64,
    pub url: String,
    pub intent: AccessIntent10,
    /// Snapshot bytes for a read; `None` for writes.
    pub read_bytes: Option<Vec<u8>>,
    /// Document version after the operation (the version
    /// read, for a read; 0 after a delete).
    pub version_after: u64,
    /// The write three-way merged against a newer
    /// version instead of applying cleanly.
    pub merged: bool,
    /// The document actually changed (a write with the
    /// same bytes does not bump the version or notify).
    pub changed: bool,
    pub moved_to: Option<String>,
    pub deleted: bool,
}

/// A finished access, successful or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletedAccess10 {
    Done10(AccessResult10),
    Failed10(FileCoordinationRefusal10),
}

/// What submitting an access produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessOutcome10 {
    /// A held access was granted immediately.
    Granted10(AccessGrant10),
    /// The access conflicts with active or earlier queued
    /// accesses and waits in the document's FIFO queue.
    Queued10 {
        access_id: u64,
        /// 1-based position in the document queue.
        position: usize,
        /// Accesses ahead of it: active ones first, then
        /// earlier queued ones.
        blocked_by: Vec<u64>,
    },
    /// A coordinated operation ran to completion.
    Completed10(AccessResult10),
}

impl AccessOutcome10 {
    pub fn access_id10(&self) -> u64 {
        match self {
            Self::Granted10(grant) => grant.access_id,
            Self::Queued10 { access_id, .. } => *access_id,
            Self::Completed10(result) => result.access_id,
        }
    }
}

/// Lifecycle state of one access id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessState10 {
    Active10,
    Queued10 { position: usize },
    Completed10,
    Failed10,
    Unknown10,
}

impl AccessState10 {
    pub fn name10(&self) -> &'static str {
        match self {
            Self::Active10 => "active",
            Self::Queued10 { .. } => "queued",
            Self::Completed10 => "completed",
            Self::Failed10 => "failed",
            Self::Unknown10 => "unknown",
        }
    }
}

/// A snapshot of one presenter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenterSnapshot10 {
    pub presenter_id: String,
    pub url: String,
    pub state: PresenterState10,
    /// The presenter holds unsaved edits.
    pub dirty: bool,
}

/// One recorded coordination event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinationEvent10 {
    DocumentAdded10 { version: u64 },
    PresenterRegistered10 { presenter_id: String },
    PresenterUnregistered10 { presenter_id: String, discarded_dirty: bool },
    PresenterEdited10 { presenter_id: String },
    PresenterSaved10 { presenter_id: String, version: u64, changed: bool },
    Relinquished10 { presenter_id: String, to_writer: bool, position: usize },
    Reacquired10 { presenter_id: String, position: usize },
    AccessGranted10 { access_id: u64, intent: AccessIntent10, promoted: bool },
    AccessQueued10 { access_id: u64, intent: AccessIntent10, position: usize },
    AccessEnded10 { access_id: u64 },
    AccessCompleted10 { access_id: u64, version_after: u64, merged: bool },
    AccessFailed10 { access_id: u64, reason: String },
    DidChange10 { presenter_id: String, version: u64 },
    DidMove10 { presenter_id: String, from: String, to: String },
    DidDelete10 { presenter_id: String },
    Refused10 { operation: &'static str, reason: String },
}

/// One coordination journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinationJournalEntry10 {
    pub sequence: u64,
    pub url: String,
    pub actor: String,
    pub event: CoordinationEvent10,
}

#[derive(Debug, Clone)]
struct PresenterRecord10 {
    id: String,
    dirty: Option<Vec<u8>>,
    state: PresenterState10,
}

#[derive(Debug, Clone)]
struct DocumentRecord10 {
    url: String,
    bytes: Vec<u8>,
    version: u64,
    /// Bytes per version, `history[version - 1]`. Kept
    /// so a merging write can three-way merge against
    /// the caller's base version.
    history: Vec<Vec<u8>>,
    presenters: Vec<PresenterRecord10>,
}

#[derive(Debug, Clone)]
enum QueuedOperation10 {
    Read10,
    Write10 { bytes: Vec<u8>, base_version: Option<u64> },
    Move10 { to: String },
    Delete10,
}

#[derive(Debug, Clone)]
struct ActiveAccess10 {
    access_id: u64,
    url: String,
    requester: String,
    intent: AccessIntent10,
    relinquished: Vec<String>,
    changed: bool,
    move_to: Option<String>,
}

#[derive(Debug, Clone)]
struct QueuedAccess10 {
    access_id: u64,
    url: String,
    requester: String,
    intent: AccessIntent10,
    /// `None` for a held access requested through
    /// `begin_access10`; `Some` for a coordinated
    /// operation that executes on promotion.
    operation: Option<QueuedOperation10>,
    move_to: Option<String>,
}

/// `NSFileCoordinator`-style document coordination over
/// in-memory documents.
#[derive(Debug)]
pub struct FileCoordinator10 {
    documents: Vec<DocumentRecord10>,
    active: Vec<ActiveAccess10>,
    queued: Vec<QueuedAccess10>,
    completed: Vec<(u64, CompletedAccess10)>,
    journal: Vec<CoordinationJournalEntry10>,
    next_access_id: u64,
}

impl FileCoordinator10 {
    pub fn new() -> Self {
        Self {
            documents: Vec::new(),
            active: Vec::new(),
            queued: Vec::new(),
            completed: Vec::new(),
            journal: Vec::new(),
            next_access_id: 0,
        }
    }

    fn record10(&mut self, url: &str, actor: &str, event: CoordinationEvent10) {
        self.journal.push(CoordinationJournalEntry10 {
            sequence: self.journal.len() as u64 + 1,
            url: url.to_string(),
            actor: actor.to_string(),
            event,
        });
    }

    fn refuse10(
        &mut self,
        url: &str,
        actor: &str,
        operation: &'static str,
        refusal: FileCoordinationRefusal10,
    ) -> FileCoordinationRefusal10 {
        self.record10(
            url,
            actor,
            CoordinationEvent10::Refused10 { operation, reason: refusal.to_string() },
        );
        refusal
    }

    fn document_index10(&self, url: &str) -> Option<usize> {
        self.documents.iter().position(|d| d.url == url)
    }

    fn require_document10(
        &mut self,
        url: &str,
        actor: &str,
        operation: &'static str,
    ) -> Result<usize, FileCoordinationRefusal10> {
        if url.trim().is_empty() {
            return Err(self.refuse10(url, actor, operation, FileCoordinationRefusal10::EmptyUrl10));
        }
        match self.document_index10(url) {
            Some(index) => Ok(index),
            None => Err(self.refuse10(
                url,
                actor,
                operation,
                FileCoordinationRefusal10::UnknownDocument10(url.to_string()),
            )),
        }
    }

    /// Add a document at version 1.
    pub fn add_document10(
        &mut self,
        url: &str,
        bytes: &[u8],
    ) -> Result<u64, FileCoordinationRefusal10> {
        if url.trim().is_empty() {
            return Err(self.refuse10(url, "", "add_document", FileCoordinationRefusal10::EmptyUrl10));
        }
        if self.document_index10(url).is_some() {
            return Err(self.refuse10(
                url,
                "",
                "add_document",
                FileCoordinationRefusal10::DocumentExists10(url.to_string()),
            ));
        }
        self.documents.push(DocumentRecord10 {
            url: url.to_string(),
            bytes: bytes.to_vec(),
            version: 1,
            history: vec![bytes.to_vec()],
            presenters: Vec::new(),
        });
        self.record10(url, "", CoordinationEvent10::DocumentAdded10 { version: 1 });
        Ok(1)
    }

    pub fn document_urls10(&self) -> Vec<String> {
        self.documents.iter().map(|d| d.url.clone()).collect()
    }

    /// Uncoordinated snapshot for inspection: the saved
    /// bytes and version. Coordinated reads go through
    /// `coordinated_read10`.
    pub fn document_snapshot10(&self, url: &str) -> Option<(Vec<u8>, u64)> {
        self.documents
            .iter()
            .find(|d| d.url == url)
            .map(|d| (d.bytes.clone(), d.version))
    }

    pub fn document_version10(&self, url: &str) -> Option<u64> {
        self.documents.iter().find(|d| d.url == url).map(|d| d.version)
    }

    /// Register a presenter (`addFilePresenter`). The
    /// document must exist and the presenter id must be
    /// new for that document.
    pub fn register_presenter10(
        &mut self,
        url: &str,
        presenter_id: &str,
    ) -> Result<(), FileCoordinationRefusal10> {
        let index = self.require_document10(url, presenter_id, "register_presenter")?;
        if presenter_id.trim().is_empty() {
            return Err(self.refuse10(
                url,
                presenter_id,
                "register_presenter",
                FileCoordinationRefusal10::EmptyPresenterId10,
            ));
        }
        if self.documents[index].presenters.iter().any(|p| p.id == presenter_id) {
            return Err(self.refuse10(
                url,
                presenter_id,
                "register_presenter",
                FileCoordinationRefusal10::DuplicatePresenter10 {
                    url: url.to_string(),
                    presenter_id: presenter_id.to_string(),
                },
            ));
        }
        self.documents[index].presenters.push(PresenterRecord10 {
            id: presenter_id.to_string(),
            dirty: None,
            state: PresenterState10::Active10,
        });
        self.record10(
            url,
            presenter_id,
            CoordinationEvent10::PresenterRegistered10 { presenter_id: presenter_id.to_string() },
        );
        Ok(())
    }

    /// Remove a presenter (`removeFilePresenter`). A
    /// relinquished presenter cannot be removed mid
    /// access; unsaved edits are discarded and reported.
    pub fn unregister_presenter10(
        &mut self,
        url: &str,
        presenter_id: &str,
    ) -> Result<(), FileCoordinationRefusal10> {
        let index = self.require_document10(url, presenter_id, "unregister_presenter")?;
        let Some(position) = self.documents[index]
            .presenters
            .iter()
            .position(|p| p.id == presenter_id)
        else {
            return Err(self.refuse10(
                url,
                presenter_id,
                "unregister_presenter",
                FileCoordinationRefusal10::UnknownPresenter10 {
                    url: url.to_string(),
                    presenter_id: presenter_id.to_string(),
                },
            ));
        };
        if self.documents[index].presenters[position].state != PresenterState10::Active10 {
            return Err(self.refuse10(
                url,
                presenter_id,
                "unregister_presenter",
                FileCoordinationRefusal10::PresenterRelinquished10 {
                    presenter_id: presenter_id.to_string(),
                },
            ));
        }
        let removed = self.documents[index].presenters.remove(position);
        self.record10(
            url,
            presenter_id,
            CoordinationEvent10::PresenterUnregistered10 {
                presenter_id: presenter_id.to_string(),
                discarded_dirty: removed.dirty.is_some(),
            },
        );
        Ok(())
    }

    pub fn presenters10(&self, url: &str) -> Vec<PresenterSnapshot10> {
        self.documents
            .iter()
            .find(|d| d.url == url)
            .map(|d| {
                d.presenters
                    .iter()
                    .map(|p| PresenterSnapshot10 {
                        presenter_id: p.id.clone(),
                        url: url.to_string(),
                        state: p.state,
                        dirty: p.dirty.is_some(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn presenter_state10(&self, url: &str, presenter_id: &str) -> Option<PresenterState10> {
        self.documents
            .iter()
            .find(|d| d.url == url)
            .and_then(|d| d.presenters.iter().find(|p| p.id == presenter_id))
            .map(|p| p.state)
    }

    fn presenter_index10(
        &mut self,
        url: &str,
        presenter_id: &str,
        operation: &'static str,
    ) -> Result<(usize, usize), FileCoordinationRefusal10> {
        let doc_index = self.require_document10(url, presenter_id, operation)?;
        match self.documents[doc_index]
            .presenters
            .iter()
            .position(|p| p.id == presenter_id)
        {
            Some(presenter_index) => Ok((doc_index, presenter_index)),
            None => Err(self.refuse10(
                url,
                presenter_id,
                operation,
                FileCoordinationRefusal10::UnknownPresenter10 {
                    url: url.to_string(),
                    presenter_id: presenter_id.to_string(),
                },
            )),
        }
    }

    /// A presenter edits the document. The edit is dirty
    /// until the presenter saves explicitly or relinquishes
    /// to another access.
    pub fn presenter_edit10(
        &mut self,
        url: &str,
        presenter_id: &str,
        bytes: &[u8],
    ) -> Result<(), FileCoordinationRefusal10> {
        let (doc_index, presenter_index) = self.presenter_index10(url, presenter_id, "presenter_edit")?;
        if self.documents[doc_index].presenters[presenter_index].state
            != PresenterState10::Active10
        {
            return Err(self.refuse10(
                url,
                presenter_id,
                "presenter_edit",
                FileCoordinationRefusal10::PresenterRelinquished10 {
                    presenter_id: presenter_id.to_string(),
                },
            ));
        }
        self.documents[doc_index].presenters[presenter_index].dirty = Some(bytes.to_vec());
        self.record10(
            url,
            presenter_id,
            CoordinationEvent10::PresenterEdited10 { presenter_id: presenter_id.to_string() },
        );
        Ok(())
    }

    /// Apply one presenter's dirty bytes to the document.
    /// Returns whether the saved content changed.
    fn apply_presenter_save10(&mut self, doc_index: usize, presenter_index: usize) -> bool {
        let Some(dirty) = self.documents[doc_index].presenters[presenter_index].dirty.take()
        else {
            return false;
        };
        let changed = dirty != self.documents[doc_index].bytes;
        if changed {
            self.documents[doc_index].bytes = dirty;
            self.documents[doc_index].version += 1;
            let bytes = self.documents[doc_index].bytes.clone();
            self.documents[doc_index].history.push(bytes);
        }
        changed
    }

    /// Notify every presenter except `excluding` that the
    /// document changed, in registration order.
    fn notify_did_change10(&mut self, doc_index: usize, excluding: &str) {
        let url = self.documents[doc_index].url.clone();
        let version = self.documents[doc_index].version;
        let ids: Vec<String> = self.documents[doc_index]
            .presenters
            .iter()
            .filter(|p| p.id != excluding)
            .map(|p| p.id.clone())
            .collect();
        for id in ids {
            self.record10(
                &url,
                &id,
                CoordinationEvent10::DidChange10 { presenter_id: id.clone(), version },
            );
        }
    }

    /// A presenter saves explicitly
    /// (`savePresentedItemChanges`). Other presenters are
    /// notified when the content changed.
    pub fn save_presenter10(
        &mut self,
        url: &str,
        presenter_id: &str,
    ) -> Result<bool, FileCoordinationRefusal10> {
        let (doc_index, presenter_index) = self.presenter_index10(url, presenter_id, "save_presenter")?;
        if self.documents[doc_index].presenters[presenter_index].state
            != PresenterState10::Active10
        {
            return Err(self.refuse10(
                url,
                presenter_id,
                "save_presenter",
                FileCoordinationRefusal10::PresenterRelinquished10 {
                    presenter_id: presenter_id.to_string(),
                },
            ));
        }
        let changed = self.apply_presenter_save10(doc_index, presenter_index);
        let version = self.documents[doc_index].version;
        self.record10(
            url,
            presenter_id,
            CoordinationEvent10::PresenterSaved10 {
                presenter_id: presenter_id.to_string(),
                version,
                changed,
            },
        );
        if changed {
            self.notify_did_change10(doc_index, presenter_id);
        }
        Ok(changed)
    }

    /// Reader-writer compatibility against the accesses
    /// currently active on one document.
    fn compatible_with_active10(&self, url: &str, intent: AccessIntent10) -> bool {
        let actives: Vec<&ActiveAccess10> =
            self.active.iter().filter(|a| a.url == url).collect();
        if intent.is_reading10() {
            actives.iter().all(|a| a.intent.is_reading10())
        } else {
            actives.is_empty()
        }
    }

    /// Relinquish every presenter except the requester,
    /// in registration order, saving dirty edits first.
    /// Returns the relinquished presenter ids in order.
    fn relinquish_presenters10(
        &mut self,
        doc_index: usize,
        requester: &str,
        to_writer: bool,
    ) -> Vec<String> {
        let url = self.documents[doc_index].url.clone();
        let mut relinquished = Vec::new();
        for presenter_index in 0..self.documents[doc_index].presenters.len() {
            let presenter_id = self.documents[doc_index].presenters[presenter_index].id.clone();
            if presenter_id == requester {
                continue;
            }
            if self.documents[doc_index].presenters[presenter_index].dirty.is_some() {
                let changed = self.apply_presenter_save10(doc_index, presenter_index);
                let version = self.documents[doc_index].version;
                self.record10(
                    &url,
                    &presenter_id,
                    CoordinationEvent10::PresenterSaved10 {
                        presenter_id: presenter_id.clone(),
                        version,
                        changed,
                    },
                );
            }
            self.documents[doc_index].presenters[presenter_index].state = if to_writer {
                PresenterState10::RelinquishedToWriter10
            } else {
                PresenterState10::RelinquishedToReader10
            };
            let position = relinquished.len() + 1;
            self.record10(
                &url,
                &presenter_id,
                CoordinationEvent10::Relinquished10 {
                    presenter_id: presenter_id.clone(),
                    to_writer,
                    position,
                },
            );
            relinquished.push(presenter_id);
        }
        relinquished
    }

    /// Grant an access: relinquish presenters (unless a
    /// without-changes read) and mark the access active.
    fn grant10(&mut self, queued: QueuedAccess10, promoted: bool) -> AccessGrant10 {
        let doc_index = self
            .document_index10(&queued.url)
            .expect("granted access has a document");
        let relinquished = match queued.intent {
            AccessIntent10::Reading10 { without_changes: true } => Vec::new(),
            intent => self.relinquish_presenters10(doc_index, &queued.requester, intent.is_writing10()),
        };
        let version_at_grant = self.documents[doc_index].version;
        let grant = AccessGrant10 {
            access_id: queued.access_id,
            url: queued.url.clone(),
            requester: queued.requester.clone(),
            intent: queued.intent,
            relinquished_presenters: relinquished.clone(),
            version_at_grant,
        };
        self.active.push(ActiveAccess10 {
            access_id: queued.access_id,
            url: queued.url.clone(),
            requester: queued.requester.clone(),
            intent: queued.intent,
            relinquished,
            changed: false,
            move_to: queued.move_to.clone(),
        });
        self.record10(
            &queued.url,
            &queued.requester,
            CoordinationEvent10::AccessGranted10 {
                access_id: queued.access_id,
                intent: queued.intent,
                promoted,
            },
        );
        grant
    }

    /// End an active access without promoting the queue:
    /// notify changes, then reacquire presenters in
    /// reverse relinquish order.
    fn finish_access10(&mut self, access_id: u64) -> Option<ActiveAccess10> {
        let position = self.active.iter().position(|a| a.access_id == access_id)?;
        let access = self.active.remove(position);
        self.record10(
            &access.url,
            &access.requester,
            CoordinationEvent10::AccessEnded10 { access_id },
        );
        if let Some(doc_index) = self.document_index10(&access.url) {
            if access.changed {
                self.notify_did_change10(doc_index, &access.requester);
            }
            let url = access.url.clone();
            for (offset, presenter_id) in access.relinquished.iter().rev().enumerate() {
                if let Some(presenter) = self.documents[doc_index]
                    .presenters
                    .iter_mut()
                    .find(|p| &p.id == presenter_id)
                {
                    presenter.state = PresenterState10::Active10;
                }
                self.record10(
                    &url,
                    presenter_id,
                    CoordinationEvent10::Reacquired10 {
                        presenter_id: presenter_id.clone(),
                        position: offset + 1,
                    },
                );
            }
        }
        Some(access)
    }

    /// Promote queued accesses for one document in FIFO
    /// order while the head is compatible with the active
    /// set. Operations execute and complete; held accesses
    /// stay active.
    fn promote_queue10(&mut self, url: &str) {
        // A promoted move retargets the queue: accesses
        // that followed the document to its new URL are
        // promoted under that URL.
        let mut current_url = url.to_string();
        loop {
            let Some(head_index) = self.queued.iter().position(|q| q.url == current_url)
            else {
                return;
            };
            let head_intent = self.queued[head_index].intent;
            if self.document_index10(&current_url).is_none() {
                // The document is gone (deleted): every
                // queued access for it fails.
                let failed = self.queued.remove(head_index);
                let refusal =
                    FileCoordinationRefusal10::DocumentDeleted10(current_url.clone());
                self.record10(
                    &current_url.clone(),
                    &failed.requester,
                    CoordinationEvent10::AccessFailed10 {
                        access_id: failed.access_id,
                        reason: refusal.to_string(),
                    },
                );
                self.completed
                    .push((failed.access_id, CompletedAccess10::Failed10(refusal)));
                continue;
            }
            if !self.compatible_with_active10(&current_url, head_intent) {
                return;
            }
            let queued = self.queued.remove(head_index);
            let access_id = queued.access_id;
            let operation = queued.operation.clone();
            self.grant10(queued, true);
            if let Some(operation) = operation {
                match self.execute_operation10(access_id, &operation) {
                    Ok(result) => {
                        if let Some(moved_to) = &result.moved_to {
                            current_url = moved_to.clone();
                        }
                        self.record10(
                            &result.url,
                            "",
                            CoordinationEvent10::AccessCompleted10 {
                                access_id,
                                version_after: result.version_after,
                                merged: result.merged,
                            },
                        );
                        self.completed
                            .push((access_id, CompletedAccess10::Done10(result)));
                    }
                    Err(refusal) => {
                        self.record10(
                            &current_url.clone(),
                            "",
                            CoordinationEvent10::AccessFailed10 {
                                access_id,
                                reason: refusal.to_string(),
                            },
                        );
                        self.completed
                            .push((access_id, CompletedAccess10::Failed10(refusal)));
                    }
                }
                self.finish_access10(access_id);
            }
        }
    }

    /// Execute a coordinated operation under its active
    /// access.
    fn execute_operation10(
        &mut self,
        access_id: u64,
        operation: &QueuedOperation10,
    ) -> Result<AccessResult10, FileCoordinationRefusal10> {
        let access = self
            .active
            .iter()
            .find(|a| a.access_id == access_id)
            .cloned()
            .expect("operation executes under an active access");
        let url = access.url.clone();
        let doc_index = self
            .document_index10(&url)
            .ok_or_else(|| FileCoordinationRefusal10::DocumentDeleted10(url.clone()))?;
        let mut result = AccessResult10 {
            access_id,
            url: url.clone(),
            intent: access.intent,
            read_bytes: None,
            version_after: self.documents[doc_index].version,
            merged: false,
            changed: false,
            moved_to: None,
            deleted: false,
        };
        match operation {
            QueuedOperation10::Read10 => {
                result.read_bytes = Some(self.documents[doc_index].bytes.clone());
            }
            QueuedOperation10::Write10 { bytes, base_version } => {
                let options = match access.intent {
                    AccessIntent10::Writing10 { options } => options,
                    _ => {
                        return Err(FileCoordinationRefusal10::InvalidIntent10 {
                            detail: "write operation under a reading intent".to_string(),
                        })
                    }
                };
                let current_version = self.documents[doc_index].version;
                let mut new_bytes = bytes.clone();
                if let Some(base) = base_version {
                    if *base != current_version {
                        match options {
                            WritingOptions10::Replacing10 => {
                                return Err(FileCoordinationRefusal10::VersionConflict10 {
                                    url: url.clone(),
                                    base_version: *base,
                                    current_version,
                                });
                            }
                            WritingOptions10::Merging10 => {
                                let base_bytes = if *base >= 1
                                    && (*base as usize) <= self.documents[doc_index].history.len()
                                {
                                    self.documents[doc_index].history[*base as usize - 1].clone()
                                } else {
                                    Vec::new()
                                };
                                new_bytes = merge_three_way10(
                                    &base_bytes,
                                    &self.documents[doc_index].bytes.clone(),
                                    bytes,
                                );
                                result.merged = true;
                            }
                            _ => {}
                        }
                    }
                }
                let changed = new_bytes != self.documents[doc_index].bytes;
                if changed {
                    self.documents[doc_index].bytes = new_bytes;
                    self.documents[doc_index].version += 1;
                    let saved = self.documents[doc_index].bytes.clone();
                    self.documents[doc_index].history.push(saved);
                    if let Some(active) =
                        self.active.iter_mut().find(|a| a.access_id == access_id)
                    {
                        active.changed = true;
                    }
                }
                result.changed = changed;
                result.version_after = self.documents[doc_index].version;
            }
            QueuedOperation10::Move10 { to } => {
                if to.trim().is_empty() {
                    return Err(FileCoordinationRefusal10::EmptyMoveTarget10);
                }
                if self.document_index10(to).is_some() {
                    return Err(FileCoordinationRefusal10::MoveTargetExists10(to.clone()));
                }
                let from = url.clone();
                self.documents[doc_index].url = to.clone();
                if let Some(active) = self.active.iter_mut().find(|a| a.access_id == access_id) {
                    active.url = to.clone();
                }
                for queued in self.queued.iter_mut().filter(|q| q.url == from) {
                    queued.url = to.clone();
                }
                let presenter_ids: Vec<String> = self.documents[doc_index]
                    .presenters
                    .iter()
                    .map(|p| p.id.clone())
                    .collect();
                for presenter_id in presenter_ids {
                    self.record10(
                        to,
                        &presenter_id,
                        CoordinationEvent10::DidMove10 {
                            presenter_id: presenter_id.clone(),
                            from: from.clone(),
                            to: to.clone(),
                        },
                    );
                }
                result.url = to.clone();
                result.moved_to = Some(to.clone());
                result.changed = true;
            }
            QueuedOperation10::Delete10 => {
                let presenter_ids: Vec<String> = self.documents[doc_index]
                    .presenters
                    .iter()
                    .map(|p| p.id.clone())
                    .collect();
                self.documents.remove(doc_index);
                for presenter_id in presenter_ids {
                    self.record10(
                        &url,
                        &presenter_id,
                        CoordinationEvent10::DidDelete10 { presenter_id: presenter_id.clone() },
                    );
                }
                result.deleted = true;
                result.changed = true;
                result.version_after = 0;
            }
        }
        Ok(result)
    }

    /// Submit an access: grant it now when the document
    /// queue is empty and the intent is compatible with
    /// the active set, otherwise queue it FIFO.
    fn submit10(
        &mut self,
        url: &str,
        requester: &str,
        intent: AccessIntent10,
        operation: Option<QueuedOperation10>,
        move_to: Option<String>,
        operation_name: &'static str,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        self.require_document10(url, requester, operation_name)?;
        self.next_access_id += 1;
        let access_id = self.next_access_id;
        let queued = QueuedAccess10 {
            access_id,
            url: url.to_string(),
            requester: requester.to_string(),
            intent,
            operation,
            move_to,
        };
        let queue_empty = !self.queued.iter().any(|q| q.url == url);
        if queue_empty && self.compatible_with_active10(url, intent) {
            let operation = queued.operation.clone();
            let grant = self.grant10(queued, false);
            match operation {
                None => Ok(AccessOutcome10::Granted10(grant)),
                Some(operation) => match self.execute_operation10(access_id, &operation) {
                    Ok(result) => {
                        self.record10(
                            &result.url,
                            requester,
                            CoordinationEvent10::AccessCompleted10 {
                                access_id,
                                version_after: result.version_after,
                                merged: result.merged,
                            },
                        );
                        self.completed
                            .push((access_id, CompletedAccess10::Done10(result.clone())));
                        let finished_url = result
                            .moved_to
                            .clone()
                            .unwrap_or_else(|| result.url.clone());
                        self.finish_access10(access_id);
                        self.promote_queue10(&finished_url);
                        Ok(AccessOutcome10::Completed10(result))
                    }
                    Err(refusal) => {
                        self.record10(
                            url,
                            requester,
                            CoordinationEvent10::AccessFailed10 {
                                access_id,
                                reason: refusal.to_string(),
                            },
                        );
                        self.completed
                            .push((access_id, CompletedAccess10::Failed10(refusal.clone())));
                        self.finish_access10(access_id);
                        self.promote_queue10(url);
                        Err(refusal)
                    }
                },
            }
        } else {
            let mut blocked_by: Vec<u64> = self
                .active
                .iter()
                .filter(|a| a.url == url)
                .map(|a| a.access_id)
                .collect();
            blocked_by.extend(
                self.queued.iter().filter(|q| q.url == url).map(|q| q.access_id),
            );
            let position = self.queued.iter().filter(|q| q.url == url).count() + 1;
            self.queued.push(queued);
            self.record10(
                url,
                requester,
                CoordinationEvent10::AccessQueued10 { access_id, intent, position },
            );
            Ok(AccessOutcome10::Queued10 { access_id, position, blocked_by })
        }
    }

    /// Begin a held access (`coordinateAccess` with an
    /// accessor block that spans calls). Read or write
    /// under it, then `end_access10`.
    pub fn begin_access10(
        &mut self,
        url: &str,
        requester: &str,
        intent: AccessIntent10,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        if matches!(intent, AccessIntent10::Writing10 { options: WritingOptions10::Moving10 }) {
            return Err(self.refuse10(
                url,
                requester,
                "begin_access",
                FileCoordinationRefusal10::InvalidIntent10 {
                    detail: "a moving access needs a target; use begin_move_access10".to_string(),
                },
            ));
        }
        self.submit10(url, requester, intent, None, None, "begin_access")
    }

    /// Begin a held moving access. Call
    /// `perform_move10` under it, then end it.
    pub fn begin_move_access10(
        &mut self,
        url: &str,
        requester: &str,
        to: &str,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        if to.trim().is_empty() {
            return Err(self.refuse10(
                url,
                requester,
                "begin_move_access",
                FileCoordinationRefusal10::EmptyMoveTarget10,
            ));
        }
        self.submit10(
            url,
            requester,
            AccessIntent10::Writing10 { options: WritingOptions10::Moving10 },
            None,
            Some(to.to_string()),
            "begin_move_access",
        )
    }

    /// Coordinated read. Presenters save and relinquish
    /// first, so the read observes their latest edits —
    /// unless `without_changes`, which reads the last
    /// saved bytes without disturbing presenters.
    pub fn coordinated_read10(
        &mut self,
        url: &str,
        requester: &str,
        without_changes: bool,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        self.submit10(
            url,
            requester,
            AccessIntent10::Reading10 { without_changes },
            Some(QueuedOperation10::Read10),
            None,
            "coordinated_read",
        )
    }

    /// Coordinated write with merging or replacing
    /// semantics against `base_version`.
    pub fn coordinated_write10(
        &mut self,
        url: &str,
        requester: &str,
        bytes: &[u8],
        options: WritingOptions10,
        base_version: Option<u64>,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        if matches!(options, WritingOptions10::Moving10 | WritingOptions10::Deleting10) {
            return Err(self.refuse10(
                url,
                requester,
                "coordinated_write",
                FileCoordinationRefusal10::InvalidIntent10 {
                    detail: "moving and deleting have their own coordinated calls".to_string(),
                },
            ));
        }
        self.submit10(
            url,
            requester,
            AccessIntent10::Writing10 { options },
            Some(QueuedOperation10::Write10 { bytes: bytes.to_vec(), base_version }),
            None,
            "coordinated_write",
        )
    }

    /// Coordinated move. Presenters are notified with
    /// `DidMove` and follow the document; queued accesses
    /// follow too.
    pub fn coordinated_move10(
        &mut self,
        url: &str,
        requester: &str,
        to: &str,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        if to.trim().is_empty() {
            return Err(self.refuse10(
                url,
                requester,
                "coordinated_move",
                FileCoordinationRefusal10::EmptyMoveTarget10,
            ));
        }
        self.submit10(
            url,
            requester,
            AccessIntent10::Writing10 { options: WritingOptions10::Moving10 },
            Some(QueuedOperation10::Move10 { to: to.to_string() }),
            None,
            "coordinated_move",
        )
    }

    /// Coordinated delete. Presenters are notified with
    /// `DidDelete` and unregistered; queued accesses for
    /// the document fail as deleted.
    pub fn coordinated_delete10(
        &mut self,
        url: &str,
        requester: &str,
    ) -> Result<AccessOutcome10, FileCoordinationRefusal10> {
        self.submit10(
            url,
            requester,
            AccessIntent10::Writing10 { options: WritingOptions10::Deleting10 },
            Some(QueuedOperation10::Delete10),
            None,
            "coordinated_delete",
        )
    }

    fn require_active10(
        &mut self,
        access_id: u64,
        operation: &'static str,
    ) -> Result<usize, FileCoordinationRefusal10> {
        match self.active.iter().position(|a| a.access_id == access_id) {
            Some(index) => Ok(index),
            None => {
                let state = self.access_state10(access_id);
                if state == AccessState10::Unknown10 {
                    Err(self.refuse10(
                        "",
                        "",
                        operation,
                        FileCoordinationRefusal10::UnknownAccess10(access_id),
                    ))
                } else {
                    Err(self.refuse10(
                        "",
                        "",
                        operation,
                        FileCoordinationRefusal10::AccessNotActive10 {
                            access_id,
                            state: state.name10(),
                        },
                    ))
                }
            }
        }
    }

    /// Read under a held access.
    pub fn read_under_access10(
        &mut self,
        access_id: u64,
    ) -> Result<(Vec<u8>, u64), FileCoordinationRefusal10> {
        let index = self.require_active10(access_id, "read_under_access")?;
        let url = self.active[index].url.clone();
        match self.document_snapshot10(&url) {
            Some(snapshot) => Ok(snapshot),
            None => Err(self.refuse10(
                &url,
                "",
                "read_under_access",
                FileCoordinationRefusal10::DocumentDeleted10(url.clone()),
            )),
        }
    }

    /// Write under a held merging/replacing access. The
    /// version bumps when the bytes change; presenters
    /// are notified once, when the access ends.
    pub fn write_under_access10(
        &mut self,
        access_id: u64,
        bytes: &[u8],
    ) -> Result<u64, FileCoordinationRefusal10> {
        let index = self.require_active10(access_id, "write_under_access")?;
        let access = self.active[index].clone();
        match access.intent {
            AccessIntent10::Writing10 {
                options: WritingOptions10::Merging10 | WritingOptions10::Replacing10,
            } => {}
            _ => {
                return Err(self.refuse10(
                    &access.url,
                    &access.requester,
                    "write_under_access",
                    FileCoordinationRefusal10::InvalidIntent10 {
                        detail: "write_under_access needs a merging or replacing writing access"
                            .to_string(),
                    },
                ));
            }
        }
        let doc_index = self.require_document10(&access.url, &access.requester, "write_under_access")?;
        if bytes != self.documents[doc_index].bytes.as_slice() {
            self.documents[doc_index].bytes = bytes.to_vec();
            self.documents[doc_index].version += 1;
            let saved = self.documents[doc_index].bytes.clone();
            self.documents[doc_index].history.push(saved);
            self.active[index].changed = true;
        }
        Ok(self.documents[doc_index].version)
    }

    /// Perform the move a held moving access declared.
    pub fn perform_move10(
        &mut self,
        access_id: u64,
    ) -> Result<String, FileCoordinationRefusal10> {
        let index = self.require_active10(access_id, "perform_move")?;
        let access = self.active[index].clone();
        let Some(to) = access.move_to.clone() else {
            return Err(self.refuse10(
                &access.url,
                &access.requester,
                "perform_move",
                FileCoordinationRefusal10::InvalidIntent10 {
                    detail: "perform_move needs a moving access with a target".to_string(),
                },
            ));
        };
        let result = self.execute_operation10(access_id, &QueuedOperation10::Move10 { to })?;
        Ok(result.moved_to.expect("move result carries the target"))
    }

    /// Perform the delete a held deleting access declared.
    /// The access still ends normally afterwards.
    pub fn perform_delete10(
        &mut self,
        access_id: u64,
    ) -> Result<(), FileCoordinationRefusal10> {
        let index = self.require_active10(access_id, "perform_delete")?;
        let access = self.active[index].clone();
        if access.intent
            != (AccessIntent10::Writing10 { options: WritingOptions10::Deleting10 })
        {
            return Err(self.refuse10(
                &access.url,
                &access.requester,
                "perform_delete",
                FileCoordinationRefusal10::InvalidIntent10 {
                    detail: "perform_delete needs a deleting access".to_string(),
                },
            ));
        }
        self.execute_operation10(access_id, &QueuedOperation10::Delete10)?;
        Ok(())
    }

    /// End a held access: notify changes, reacquire
    /// presenters in reverse order, and promote the
    /// document queue.
    pub fn end_access10(
        &mut self,
        access_id: u64,
    ) -> Result<(), FileCoordinationRefusal10> {
        self.require_active10(access_id, "end_access")?;
        let access = self.finish_access10(access_id).expect("active access finishes");
        self.promote_queue10(&access.url);
        Ok(())
    }

    pub fn access_state10(&self, access_id: u64) -> AccessState10 {
        if self.active.iter().any(|a| a.access_id == access_id) {
            return AccessState10::Active10;
        }
        if let Some(queued) = self.queued.iter().find(|q| q.access_id == access_id) {
            let position = self
                .queued
                .iter()
                .filter(|q| q.url == queued.url)
                .position(|q| q.access_id == access_id)
                .map(|p| p + 1)
                .unwrap_or(0);
            return AccessState10::Queued10 { position };
        }
        match self.completed.iter().find(|(id, _)| *id == access_id) {
            Some((_, CompletedAccess10::Done10(_))) => AccessState10::Completed10,
            Some((_, CompletedAccess10::Failed10(_))) => AccessState10::Failed10,
            None => AccessState10::Unknown10,
        }
    }

    pub fn completed_access10(&self, access_id: u64) -> Option<&CompletedAccess10> {
        self.completed
            .iter()
            .find(|(id, _)| *id == access_id)
            .map(|(_, completed)| completed)
    }

    pub fn active_access_ids10(&self, url: &str) -> Vec<u64> {
        self.active.iter().filter(|a| a.url == url).map(|a| a.access_id).collect()
    }

    pub fn queued_access_ids10(&self, url: &str) -> Vec<u64> {
        self.queued.iter().filter(|q| q.url == url).map(|q| q.access_id).collect()
    }

    pub fn journal10(&self) -> &[CoordinationJournalEntry10] {
        &self.journal
    }

    /// Presenter ids that relinquished for one access, in
    /// relinquish order, read back from the journal.
    pub fn relinquish_order10(&self, access_id: u64) -> Vec<String> {
        // Relinquishes (and the saves they trigger)
        // immediately precede their grant in the journal;
        // walk backwards from the grant collecting the
        // contiguous run.
        let Some(grant_index) = self.journal.iter().position(|entry| {
            matches!(
                entry.event,
                CoordinationEvent10::AccessGranted10 { access_id: granted, .. }
                    if granted == access_id
            )
        }) else {
            return Vec::new();
        };
        let mut backwards = Vec::new();
        let mut index = grant_index;
        while index > 0 {
            index -= 1;
            match &self.journal[index].event {
                CoordinationEvent10::Relinquished10 { presenter_id, .. } => {
                    backwards.push(presenter_id.clone());
                }
                CoordinationEvent10::PresenterSaved10 { .. } => {}
                _ => break,
            }
        }
        backwards.reverse();
        backwards
    }
}

impl Default for FileCoordinator10 {
    fn default() -> Self {
        Self::new()
    }
}

/// Three-way line merge: the current lines plus the
/// lines the incoming side added relative to the base
/// that the current side does not already have.
/// Non-text input falls back to the incoming bytes.
pub fn merge_three_way10(base: &[u8], current: &[u8], incoming: &[u8]) -> Vec<u8> {
    let (Ok(base_text), Ok(current_text), Ok(incoming_text)) = (
        std::str::from_utf8(base),
        std::str::from_utf8(current),
        std::str::from_utf8(incoming),
    ) else {
        return incoming.to_vec();
    };
    let base_lines: Vec<&str> = base_text.lines().collect();
    let current_lines: Vec<&str> = current_text.lines().collect();
    let incoming_lines: Vec<&str> = incoming_text.lines().collect();
    let mut base_counts: HashMap<&str, usize> = HashMap::new();
    for line in &base_lines {
        *base_counts.entry(line).or_insert(0) += 1;
    }
    let mut current_counts: HashMap<&str, usize> = HashMap::new();
    for line in &current_lines {
        *current_counts.entry(line).or_insert(0) += 1;
    }
    let mut merged: Vec<&str> = current_lines.clone();
    let mut seen_incoming: HashMap<&str, usize> = HashMap::new();
    for line in &incoming_lines {
        let seen = seen_incoming.entry(line).or_insert(0);
        *seen += 1;
        let in_base = base_counts.get(line).copied().unwrap_or(0);
        if *seen > in_base {
            let in_current = current_counts.get(line).copied().unwrap_or(0);
            let added_so_far = merged.iter().filter(|l| *l == line).count() - in_current;
            if added_so_far == 0 {
                merged.push(line);
            }
        }
    }
    let mut out = merged.join("\n");
    if current_text.ends_with('\n') || incoming_text.ends_with('\n') {
        out.push('\n');
    }
    out.into_bytes()
}

// ---------------------------------------------------------------------
// Pasteboard change counting with expiration
// ---------------------------------------------------------------------

/// The plain-text pasteboard type.
pub const PASTEBOARD_TYPE_TEXT10: &str = "public.utf8-plain-text";
/// The URL pasteboard type.
pub const PASTEBOARD_TYPE_URL10: &str = "public.url";
/// The PNG pasteboard type.
pub const PASTEBOARD_TYPE_PNG10: &str = "public.png";

/// Who is reading a pasteboard: the local device, or a
/// remote device through universal-clipboard style
/// sharing. Local-only items never cross to remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteboardScope10 {
    Local10,
    Remote10,
}

/// One pasteboard item: one or more typed
/// representations of the same content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteboardItem10 {
    pub representations: Vec<(String, Vec<u8>)>,
}

impl PasteboardItem10 {
    pub fn new10(representations: Vec<(String, Vec<u8>)>) -> Self {
        Self { representations }
    }

    pub fn with_text10(text: &str) -> Self {
        Self {
            representations: vec![(
                PASTEBOARD_TYPE_TEXT10.to_string(),
                text.as_bytes().to_vec(),
            )],
        }
    }

    pub fn with_url10(url: &str) -> Self {
        Self {
            representations: vec![(
                PASTEBOARD_TYPE_URL10.to_string(),
                url.as_bytes().to_vec(),
            )],
        }
    }

    pub fn with_data10(type_identifier: &str, bytes: &[u8]) -> Self {
        Self {
            representations: vec![(type_identifier.to_string(), bytes.to_vec())],
        }
    }

    pub fn add_representation10(&mut self, type_identifier: &str, bytes: &[u8]) {
        self.representations
            .push((type_identifier.to_string(), bytes.to_vec()));
    }

    pub fn data_for_type10(&self, type_identifier: &str) -> Option<&[u8]> {
        self.representations
            .iter()
            .find(|(t, _)| t == type_identifier)
            .map(|(_, bytes)| bytes.as_slice())
    }

    pub fn type_identifiers10(&self) -> Vec<&str> {
        self.representations.iter().map(|(t, _)| t.as_str()).collect()
    }
}

/// Options applied to a set of items, matching
/// `UIPasteboard.setItems(_:options:)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardOptions10 {
    /// Items are removed when the clock reaches this
    /// time. Must be in the future at set time.
    pub expiration: Option<u64>,
    /// Items stay on this device; remote reads skip
    /// them.
    pub local_only: bool,
}

impl PasteboardOptions10 {
    pub fn new10() -> Self {
        Self { expiration: None, local_only: false }
    }

    pub fn expiring_at10(expiration: u64) -> Self {
        Self { expiration: Some(expiration), local_only: false }
    }

    pub fn local_only10() -> Self {
        Self { expiration: None, local_only: true }
    }
}

impl Default for PasteboardOptions10 {
    fn default() -> Self {
        Self::new10()
    }
}

/// Why a pasteboard operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteboardRefusal10 {
    EmptyItems10,
    EmptyItem10 { index: usize },
    EmptyTypeIdentifier10 { index: usize },
    DuplicateRepresentation10 { type_identifier: String },
    ExpirationInPast10 { expiration: u64, now: u64 },
    ClockBackwards10 { now: u64, to: u64 },
    InvalidUrl10(String),
    EmptyPasteboardName10,
    DuplicatePasteboard10(String),
    UnknownPasteboard10(String),
    CannotRemoveGeneral10,
}

impl PasteboardRefusal10 {
    pub fn reason10(&self) -> &'static str {
        match self {
            Self::EmptyItems10 => "empty-items",
            Self::EmptyItem10 { .. } => "empty-item",
            Self::EmptyTypeIdentifier10 { .. } => "empty-type-identifier",
            Self::DuplicateRepresentation10 { .. } => "duplicate-representation",
            Self::ExpirationInPast10 { .. } => "expiration-in-past",
            Self::ClockBackwards10 { .. } => "clock-backwards",
            Self::InvalidUrl10(_) => "invalid-url",
            Self::EmptyPasteboardName10 => "empty-pasteboard-name",
            Self::DuplicatePasteboard10(_) => "duplicate-pasteboard",
            Self::UnknownPasteboard10(_) => "unknown-pasteboard",
            Self::CannotRemoveGeneral10 => "cannot-remove-general",
        }
    }
}

impl fmt::Display for PasteboardRefusal10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyItems10 => write!(f, "no items given; use clear to empty a pasteboard"),
            Self::EmptyItem10 { index } => {
                write!(f, "pasteboard item {index} has no representations")
            }
            Self::EmptyTypeIdentifier10 { index } => {
                write!(f, "pasteboard item {index} has an empty type identifier")
            }
            Self::DuplicateRepresentation10 { type_identifier } => {
                write!(f, "item carries {type_identifier} twice")
            }
            Self::ExpirationInPast10 { expiration, now } => {
                write!(f, "expiration {expiration} is not after the current time {now}")
            }
            Self::ClockBackwards10 { now, to } => {
                write!(f, "clock cannot move backwards from {now} to {to}")
            }
            Self::InvalidUrl10(url) => write!(f, "invalid url {url}"),
            Self::EmptyPasteboardName10 => write!(f, "pasteboard name is empty"),
            Self::DuplicatePasteboard10(name) => {
                write!(f, "pasteboard {name} already exists")
            }
            Self::UnknownPasteboard10(name) => write!(f, "unknown pasteboard {name}"),
            Self::CannotRemoveGeneral10 => {
                write!(f, "the general pasteboard cannot be removed")
            }
        }
    }
}

impl std::error::Error for PasteboardRefusal10 {}

impl From<PasteboardRefusal10> for EnvError {
    fn from(refusal: PasteboardRefusal10) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

/// One recorded pasteboard change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteboardEvent10 {
    ItemsSet10 { count: usize, local_only: bool },
    ItemsAdded10 { count: usize, local_only: bool },
    Cleared10,
    Expired10 { count: usize },
}

/// One pasteboard journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteboardJournalEntry10 {
    pub sequence: u64,
    pub at: u64,
    pub change_count_after: u64,
    pub event: PasteboardEvent10,
}

#[derive(Debug, Clone)]
struct StoredPasteboardItem10 {
    item: PasteboardItem10,
    expiration: Option<u64>,
    local_only: bool,
}

/// One `UIPasteboard`: typed items, a change count that
/// increments on every content mutation, and expiration
/// on a caller-driven clock.
#[derive(Debug)]
pub struct Pasteboard10 {
    name: String,
    items: Vec<StoredPasteboardItem10>,
    change_count: u64,
    now: u64,
    journal: Vec<PasteboardJournalEntry10>,
}

impl Pasteboard10 {
    pub fn new10(name: &str) -> Self {
        Self {
            name: name.to_string(),
            items: Vec::new(),
            change_count: 0,
            now: 0,
            journal: Vec::new(),
        }
    }

    pub fn name10(&self) -> &str {
        &self.name
    }

    pub fn now10(&self) -> u64 {
        self.now
    }

    /// `changeCount`: increments on every mutation,
    /// expiration removals included.
    pub fn change_count10(&self) -> u64 {
        self.change_count
    }

    /// Whether the contents changed since a snapshot of
    /// `change_count10` was taken.
    pub fn changed_since10(&self, snapshot: u64) -> bool {
        snapshot != self.change_count
    }

    fn record10(&mut self, event: PasteboardEvent10) {
        self.journal.push(PasteboardJournalEntry10 {
            sequence: self.journal.len() as u64 + 1,
            at: self.now,
            change_count_after: self.change_count,
            event,
        });
    }

    fn validate_items10(
        &self,
        items: &[PasteboardItem10],
        options: PasteboardOptions10,
    ) -> Result<(), PasteboardRefusal10> {
        if items.is_empty() {
            return Err(PasteboardRefusal10::EmptyItems10);
        }
        for (index, item) in items.iter().enumerate() {
            if item.representations.is_empty() {
                return Err(PasteboardRefusal10::EmptyItem10 { index });
            }
            let mut seen: Vec<&str> = Vec::new();
            for (type_identifier, _) in &item.representations {
                if type_identifier.trim().is_empty() {
                    return Err(PasteboardRefusal10::EmptyTypeIdentifier10 { index });
                }
                if seen.contains(&type_identifier.as_str()) {
                    return Err(PasteboardRefusal10::DuplicateRepresentation10 {
                        type_identifier: type_identifier.clone(),
                    });
                }
                seen.push(type_identifier.as_str());
            }
        }
        if let Some(expiration) = options.expiration {
            if expiration <= self.now {
                return Err(PasteboardRefusal10::ExpirationInPast10 {
                    expiration,
                    now: self.now,
                });
            }
        }
        Ok(())
    }

    fn store10(&self, items: &[PasteboardItem10], options: PasteboardOptions10) -> Vec<StoredPasteboardItem10> {
        items
            .iter()
            .map(|item| StoredPasteboardItem10 {
                item: item.clone(),
                expiration: options.expiration,
                local_only: options.local_only,
            })
            .collect()
    }

    /// Replace all items (`setItems`). Returns the new
    /// change count.
    pub fn set_items10(
        &mut self,
        items: &[PasteboardItem10],
        options: PasteboardOptions10,
    ) -> Result<u64, PasteboardRefusal10> {
        self.validate_items10(items, options)?;
        self.items = self.store10(items, options);
        self.change_count += 1;
        self.record10(PasteboardEvent10::ItemsSet10 {
            count: items.len(),
            local_only: options.local_only,
        });
        Ok(self.change_count)
    }

    /// Append items (`addItems`). Returns the new change
    /// count.
    pub fn add_items10(
        &mut self,
        items: &[PasteboardItem10],
        options: PasteboardOptions10,
    ) -> Result<u64, PasteboardRefusal10> {
        self.validate_items10(items, options)?;
        self.items.extend(self.store10(items, options));
        self.change_count += 1;
        self.record10(PasteboardEvent10::ItemsAdded10 {
            count: items.len(),
            local_only: options.local_only,
        });
        Ok(self.change_count)
    }

    pub fn set_string10(
        &mut self,
        text: &str,
        options: PasteboardOptions10,
    ) -> Result<u64, PasteboardRefusal10> {
        self.set_items10(&[PasteboardItem10::with_text10(text)], options)
    }

    pub fn set_url10(
        &mut self,
        url: &str,
        options: PasteboardOptions10,
    ) -> Result<u64, PasteboardRefusal10> {
        if !url_has_scheme10(url) {
            return Err(PasteboardRefusal10::InvalidUrl10(url.to_string()));
        }
        self.set_items10(&[PasteboardItem10::with_url10(url)], options)
    }

    /// Empty the pasteboard. Clearing an already empty
    /// pasteboard changes nothing and does not bump the
    /// change count.
    pub fn clear10(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        self.items.clear();
        self.change_count += 1;
        self.record10(PasteboardEvent10::Cleared10);
        true
    }

    /// Move the clock forward. Items whose expiration
    /// has been reached are removed; a removal is a
    /// content change and bumps the change count.
    /// Returns how many items expired.
    pub fn advance_time10(&mut self, to: u64) -> Result<usize, PasteboardRefusal10> {
        if to < self.now {
            return Err(PasteboardRefusal10::ClockBackwards10 { now: self.now, to });
        }
        self.now = to;
        let before = self.items.len();
        self.items
            .retain(|stored| stored.expiration.map(|e| e > to).unwrap_or(true));
        let expired = before - self.items.len();
        if expired > 0 {
            self.change_count += 1;
            self.record10(PasteboardEvent10::Expired10 { count: expired });
        }
        Ok(expired)
    }

    /// The next expiration deadline among stored items.
    pub fn next_expiration10(&self) -> Option<u64> {
        self.items.iter().filter_map(|s| s.expiration).min()
    }

    fn visible10(&self, scope: PasteboardScope10) -> Vec<&StoredPasteboardItem10> {
        self.items
            .iter()
            .filter(|stored| scope == PasteboardScope10::Local10 || !stored.local_only)
            .collect()
    }

    pub fn item_count10(&self, scope: PasteboardScope10) -> usize {
        self.visible10(scope).len()
    }

    pub fn items10(&self, scope: PasteboardScope10) -> Vec<&PasteboardItem10> {
        self.visible10(scope).iter().map(|s| &s.item).collect()
    }

    /// Every type identifier present, sorted and unique.
    pub fn types10(&self, scope: PasteboardScope10) -> Vec<String> {
        let mut types: Vec<String> = Vec::new();
        for stored in self.visible10(scope) {
            for type_identifier in stored.item.type_identifiers10() {
                if !types.iter().any(|t| t == type_identifier) {
                    types.push(type_identifier.to_string());
                }
            }
        }
        types.sort();
        types
    }

    pub fn contains_types10(&self, scope: PasteboardScope10, type_identifiers: &[&str]) -> bool {
        let types = self.types10(scope);
        type_identifiers.iter().all(|t| types.iter().any(|present| present == t))
    }

    /// The first item's data for a type, if any item
    /// carries it.
    pub fn data_for_type10(
        &self,
        scope: PasteboardScope10,
        type_identifier: &str,
    ) -> Option<&[u8]> {
        self.visible10(scope)
            .iter()
            .find_map(|stored| stored.item.data_for_type10(type_identifier))
    }

    pub fn string10(&self, scope: PasteboardScope10) -> Option<String> {
        self.data_for_type10(scope, PASTEBOARD_TYPE_TEXT10)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(|text| text.to_string())
    }

    pub fn url10(&self, scope: PasteboardScope10) -> Option<String> {
        self.data_for_type10(scope, PASTEBOARD_TYPE_URL10)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(|url| url.to_string())
    }

    pub fn has_strings10(&self, scope: PasteboardScope10) -> bool {
        self.data_for_type10(scope, PASTEBOARD_TYPE_TEXT10).is_some()
    }

    pub fn has_urls10(&self, scope: PasteboardScope10) -> bool {
        self.data_for_type10(scope, PASTEBOARD_TYPE_URL10).is_some()
    }

    /// Any representation whose type conforms to
    /// `public.image`.
    pub fn has_images10(&self, scope: PasteboardScope10) -> bool {
        self.visible10(scope).iter().any(|stored| {
            stored
                .item
                .type_identifiers10()
                .iter()
                .any(|t| uti_conforms10(t, "public.image"))
        })
    }

    pub fn journal10(&self) -> &[PasteboardJournalEntry10] {
        &self.journal
    }
}

/// The general pasteboard plus named pasteboards, each
/// with independent items and change counts.
#[derive(Debug)]
pub struct PasteboardCenter10 {
    general: Pasteboard10,
    named: Vec<Pasteboard10>,
}

impl PasteboardCenter10 {
    pub fn new() -> Self {
        Self {
            general: Pasteboard10::new10("general"),
            named: Vec::new(),
        }
    }

    pub fn general10(&mut self) -> &mut Pasteboard10 {
        &mut self.general
    }

    pub fn general_ref10(&self) -> &Pasteboard10 {
        &self.general
    }

    /// Create a named pasteboard
    /// (`UIPasteboard(name:create:)` with create true).
    pub fn create_named10(
        &mut self,
        name: &str,
    ) -> Result<&mut Pasteboard10, PasteboardRefusal10> {
        if name.trim().is_empty() {
            return Err(PasteboardRefusal10::EmptyPasteboardName10);
        }
        if name == "general" || self.named.iter().any(|p| p.name == name) {
            return Err(PasteboardRefusal10::DuplicatePasteboard10(name.to_string()));
        }
        self.named.push(Pasteboard10::new10(name));
        Ok(self.named.last_mut().expect("just pushed"))
    }

    pub fn named10(&mut self, name: &str) -> Option<&mut Pasteboard10> {
        if name == "general" {
            return Some(&mut self.general);
        }
        self.named.iter_mut().find(|p| p.name == name)
    }

    pub fn named_ref10(&self, name: &str) -> Option<&Pasteboard10> {
        if name == "general" {
            return Some(&self.general);
        }
        self.named.iter().find(|p| p.name == name)
    }

    pub fn pasteboard_names10(&self) -> Vec<String> {
        let mut names = vec!["general".to_string()];
        names.extend(self.named.iter().map(|p| p.name.clone()));
        names
    }

    /// Remove a named pasteboard. The general pasteboard
    /// cannot be removed.
    pub fn remove_named10(&mut self, name: &str) -> Result<bool, PasteboardRefusal10> {
        if name == "general" {
            return Err(PasteboardRefusal10::CannotRemoveGeneral10);
        }
        match self.named.iter().position(|p| p.name == name) {
            Some(index) => {
                self.named.remove(index);
                Ok(true)
            }
            None => Err(PasteboardRefusal10::UnknownPasteboard10(name.to_string())),
        }
    }

    /// Advance every pasteboard's clock; returns the
    /// total items expired across all of them.
    pub fn advance_time10(&mut self, to: u64) -> Result<usize, PasteboardRefusal10> {
        let mut expired = self.general.advance_time10(to)?;
        for pasteboard in &mut self.named {
            expired += pasteboard.advance_time10(to)?;
        }
        Ok(expired)
    }
}

impl Default for PasteboardCenter10 {
    fn default() -> Self {
        Self::new()
    }
}

fn url_has_scheme10(url: &str) -> bool {
    match url.find(':') {
        Some(colon) => {
            let scheme = &url[..colon];
            let rest = &url[colon + 1..];
            !scheme.is_empty()
                && !rest.is_empty()
                && scheme
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
        }
        None => false,
    }
}

// ---------------------------------------------------------------------
// User activity continuation validation
// ---------------------------------------------------------------------

/// One `userInfo` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityValue10 {
    String10(String),
    Integer10(i64),
    Bool10(bool),
}

impl ActivityValue10 {
    pub fn as_str10(&self) -> Option<&str> {
        match self {
            Self::String10(value) => Some(value),
            _ => None,
        }
    }

    /// A string value that is empty after trimming does
    /// not satisfy a required key.
    pub fn is_empty_string10(&self) -> bool {
        matches!(self, Self::String10(value) if value.trim().is_empty())
    }
}

/// Lifecycle state of one activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState10 {
    Created10,
    Current10,
    Resigned10,
    Invalidated10,
}

/// A declared activity type: the `NSUserActivityTypes`
/// entry plus the keys a continuation needs and the
/// surfaces the type may appear on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityTypeSpec10 {
    pub activity_type: String,
    pub required_keys: Vec<String>,
    pub allows_handoff: bool,
    pub allows_search: bool,
    pub allows_public_indexing: bool,
}

impl ActivityTypeSpec10 {
    pub fn new10(activity_type: &str, required_keys: &[&str]) -> Self {
        Self {
            activity_type: activity_type.to_string(),
            required_keys: required_keys.iter().map(|k| k.to_string()).collect(),
            allows_handoff: true,
            allows_search: true,
            allows_public_indexing: false,
        }
    }
}

/// One `NSUserActivity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserActivity10 {
    pub id: String,
    pub activity_type: String,
    pub title: Option<String>,
    pub user_info: Vec<(String, ActivityValue10)>,
    pub webpage_url: Option<String>,
    pub expiration: Option<u64>,
    pub eligible_for_handoff: bool,
    pub eligible_for_search: bool,
    pub eligible_for_public_indexing: bool,
    pub state: ActivityState10,
}

impl UserActivity10 {
    pub fn user_info_value10(&self, key: &str) -> Option<&ActivityValue10> {
        self.user_info.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// The transferable form of an activity, as another
/// device receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivitySnapshot10 {
    pub activity_type: String,
    pub title: Option<String>,
    pub user_info: Vec<(String, ActivityValue10)>,
    pub webpage_url: Option<String>,
    pub expiration: Option<u64>,
}

impl ActivitySnapshot10 {
    pub fn user_info_value10(&self, key: &str) -> Option<&ActivityValue10> {
        self.user_info.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// One validation problem with an activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityIssue10 {
    UndeclaredType10 { activity_type: String },
    MissingRequiredKey10 { key: String },
    EmptyRequiredValue10 { key: String },
    HandoffNotAllowedByType10,
    HandoffFlagOff10,
    SearchNotAllowedByType10,
    SearchFlagOff10,
    PublicIndexingNotAllowedByType10,
    PublicIndexingFlagOff10,
    PublicIndexingWithoutSearch10,
    MissingTitleForSearch10,
    Expired10 { expiration: u64, now: u64 },
    WebpageUrlInvalid10 { url: String },
    WebpageUrlNotHttps10 { url: String },
    Invalidated10,
}

impl ActivityIssue10 {
    pub fn reason10(&self) -> &'static str {
        match self {
            Self::UndeclaredType10 { .. } => "undeclared-type",
            Self::MissingRequiredKey10 { .. } => "missing-required-key",
            Self::EmptyRequiredValue10 { .. } => "empty-required-value",
            Self::HandoffNotAllowedByType10 => "handoff-not-allowed-by-type",
            Self::HandoffFlagOff10 => "handoff-flag-off",
            Self::SearchNotAllowedByType10 => "search-not-allowed-by-type",
            Self::SearchFlagOff10 => "search-flag-off",
            Self::PublicIndexingNotAllowedByType10 => "public-indexing-not-allowed-by-type",
            Self::PublicIndexingFlagOff10 => "public-indexing-flag-off",
            Self::PublicIndexingWithoutSearch10 => "public-indexing-without-search",
            Self::MissingTitleForSearch10 => "missing-title-for-search",
            Self::Expired10 { .. } => "expired",
            Self::WebpageUrlInvalid10 { .. } => "webpage-url-invalid",
            Self::WebpageUrlNotHttps10 { .. } => "webpage-url-not-https",
            Self::Invalidated10 => "invalidated",
        }
    }

    /// Issues that block handoff eligibility.
    fn blocks_handoff10(&self) -> bool {
        matches!(
            self,
            Self::UndeclaredType10 { .. }
                | Self::MissingRequiredKey10 { .. }
                | Self::EmptyRequiredValue10 { .. }
                | Self::HandoffNotAllowedByType10
                | Self::HandoffFlagOff10
                | Self::Expired10 { .. }
                | Self::WebpageUrlInvalid10 { .. }
                | Self::WebpageUrlNotHttps10 { .. }
                | Self::Invalidated10
        )
    }

    /// Issues that block search eligibility.
    fn blocks_search10(&self) -> bool {
        matches!(
            self,
            Self::UndeclaredType10 { .. }
                | Self::MissingRequiredKey10 { .. }
                | Self::EmptyRequiredValue10 { .. }
                | Self::SearchNotAllowedByType10
                | Self::SearchFlagOff10
                | Self::MissingTitleForSearch10
                | Self::Expired10 { .. }
                | Self::Invalidated10
        )
    }

    /// Issues that block public indexing eligibility.
    fn blocks_public_indexing10(&self) -> bool {
        self.blocks_search10()
            || matches!(
                self,
                Self::PublicIndexingNotAllowedByType10
                    | Self::PublicIndexingFlagOff10
                    | Self::PublicIndexingWithoutSearch10
            )
    }
}

impl fmt::Display for ActivityIssue10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UndeclaredType10 { activity_type } => {
                write!(f, "activity type {activity_type} is not declared")
            }
            Self::MissingRequiredKey10 { key } => {
                write!(f, "required userInfo key {key} is missing")
            }
            Self::EmptyRequiredValue10 { key } => {
                write!(f, "required userInfo key {key} has an empty value")
            }
            Self::HandoffNotAllowedByType10 => {
                write!(f, "the activity type does not allow handoff")
            }
            Self::HandoffFlagOff10 => write!(f, "eligibleForHandoff is off"),
            Self::SearchNotAllowedByType10 => {
                write!(f, "the activity type does not allow search")
            }
            Self::SearchFlagOff10 => write!(f, "eligibleForSearch is off"),
            Self::PublicIndexingNotAllowedByType10 => {
                write!(f, "the activity type does not allow public indexing")
            }
            Self::PublicIndexingFlagOff10 => {
                write!(f, "eligibleForPublicIndexing is off")
            }
            Self::PublicIndexingWithoutSearch10 => {
                write!(f, "public indexing requires search eligibility")
            }
            Self::MissingTitleForSearch10 => {
                write!(f, "search indexing needs a title")
            }
            Self::Expired10 { expiration, now } => {
                write!(f, "activity expired at {expiration} (now {now})")
            }
            Self::WebpageUrlInvalid10 { url } => write!(f, "webpage url {url} is invalid"),
            Self::WebpageUrlNotHttps10 { url } => {
                write!(f, "webpage url {url} is not https")
            }
            Self::Invalidated10 => write!(f, "activity was invalidated"),
        }
    }
}

/// The validation outcome for one activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityValidation10 {
    pub activity_id: String,
    pub issues: Vec<ActivityIssue10>,
    pub handoff_eligible: bool,
    pub search_eligible: bool,
    pub public_indexing_eligible: bool,
}

impl ActivityValidation10 {
    pub fn has_issue10(&self, reason: &str) -> bool {
        self.issues.iter().any(|issue| issue.reason10() == reason)
    }
}

/// How a continuation reached the receiving app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinuationVia10 {
    Handoff10,
    UniversalLink10,
}

/// A successful continuation: what the receiving app
/// gets to restore from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuationOutcome10 {
    pub activity_type: String,
    pub title: Option<String>,
    pub user_info: Vec<(String, ActivityValue10)>,
    pub webpage_url: Option<String>,
    pub via: ContinuationVia10,
}

impl ContinuationOutcome10 {
    pub fn user_info_value10(&self, key: &str) -> Option<&ActivityValue10> {
        self.user_info.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// Why an activity operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityRefusal10 {
    InvalidActivityType10 { activity_type: String, detail: String },
    DuplicateActivityType10(String),
    DuplicateRequiredKey10 { key: String },
    EmptyUserInfoKey10,
    UnknownActivity10(String),
    InvalidatedActivity10(String),
    NotHandoffEligible10 { activity_id: String, issues: Vec<ActivityIssue10> },
    UnsupportedType10(String),
    MissingRequiredKey10 { key: String },
    EmptyRequiredValue10 { key: String },
    ExpiredActivity10 { expiration: u64, now: u64 },
    InvalidWebpageUrl10(String),
    ClockBackwards10 { now: u64, to: u64 },
}

impl ActivityRefusal10 {
    pub fn reason10(&self) -> &'static str {
        match self {
            Self::InvalidActivityType10 { .. } => "invalid-activity-type",
            Self::DuplicateActivityType10(_) => "duplicate-activity-type",
            Self::DuplicateRequiredKey10 { .. } => "duplicate-required-key",
            Self::EmptyUserInfoKey10 => "empty-user-info-key",
            Self::UnknownActivity10(_) => "unknown-activity",
            Self::InvalidatedActivity10(_) => "invalidated-activity",
            Self::NotHandoffEligible10 { .. } => "not-handoff-eligible",
            Self::UnsupportedType10(_) => "unsupported-type",
            Self::MissingRequiredKey10 { .. } => "missing-required-key",
            Self::EmptyRequiredValue10 { .. } => "empty-required-value",
            Self::ExpiredActivity10 { .. } => "expired-activity",
            Self::InvalidWebpageUrl10(_) => "invalid-webpage-url",
            Self::ClockBackwards10 { .. } => "clock-backwards",
        }
    }
}

impl fmt::Display for ActivityRefusal10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidActivityType10 { activity_type, detail } => {
                write!(f, "invalid activity type {activity_type}: {detail}")
            }
            Self::DuplicateActivityType10(activity_type) => {
                write!(f, "activity type {activity_type} is already declared")
            }
            Self::DuplicateRequiredKey10 { key } => {
                write!(f, "required key {key} is listed twice")
            }
            Self::EmptyUserInfoKey10 => write!(f, "userInfo key is empty"),
            Self::UnknownActivity10(id) => write!(f, "unknown activity {id}"),
            Self::InvalidatedActivity10(id) => {
                write!(f, "activity {id} was invalidated")
            }
            Self::NotHandoffEligible10 { activity_id, issues } => {
                let reasons: Vec<&str> = issues.iter().map(|i| i.reason10()).collect();
                write!(
                    f,
                    "activity {activity_id} is not handoff eligible: {}",
                    reasons.join(", ")
                )
            }
            Self::UnsupportedType10(activity_type) => {
                write!(f, "activity type {activity_type} is not supported here")
            }
            Self::MissingRequiredKey10 { key } => {
                write!(f, "required userInfo key {key} is missing")
            }
            Self::EmptyRequiredValue10 { key } => {
                write!(f, "required userInfo key {key} has an empty value")
            }
            Self::ExpiredActivity10 { expiration, now } => {
                write!(f, "activity expired at {expiration} (now {now})")
            }
            Self::InvalidWebpageUrl10(url) => write!(f, "invalid webpage url {url}"),
            Self::ClockBackwards10 { now, to } => {
                write!(f, "clock cannot move backwards from {now} to {to}")
            }
        }
    }
}

impl std::error::Error for ActivityRefusal10 {}

impl From<ActivityRefusal10> for EnvError {
    fn from(refusal: ActivityRefusal10) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

/// Validate an activity type: reverse-DNS style, at
/// least two dot-separated labels.
pub fn validate_activity_type10(activity_type: &str) -> Result<(), ActivityRefusal10> {
    let invalid = |detail: &str| ActivityRefusal10::InvalidActivityType10 {
        activity_type: activity_type.to_string(),
        detail: detail.to_string(),
    };
    let labels: Vec<&str> = activity_type.split('.').collect();
    if labels.len() < 2 {
        return Err(invalid("activity type needs at least two dot-separated labels"));
    }
    if labels.iter().any(|label| !valid_dns_label10(label)) {
        return Err(invalid("labels must start and end alphanumeric"));
    }
    Ok(())
}

fn valid_dns_label10(label: &str) -> bool {
    !label.is_empty()
        && label.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && label.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// One recorded activity event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityEvent10 {
    TypeDeclared10 { activity_type: String },
    ActivityCreated10 { activity_id: String, activity_type: String },
    BecameCurrent10 { activity_id: String },
    Resigned10 { activity_id: String, reason: &'static str },
    Invalidated10 { activity_id: String },
    ContinuationAccepted10 { activity_type: String, via: ContinuationVia10 },
    ContinuationRefused10 { activity_type: String, reason: String },
}

/// One activity journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityJournalEntry10 {
    pub sequence: u64,
    pub at: u64,
    pub event: ActivityEvent10,
}

/// One app's activity declarations, live activities, and
/// the current (advertised) activity.
#[derive(Debug)]
pub struct ActivityCenter10 {
    specs: Vec<ActivityTypeSpec10>,
    activities: Vec<UserActivity10>,
    current_id: Option<String>,
    now: u64,
    next_id: u64,
    journal: Vec<ActivityJournalEntry10>,
}

impl ActivityCenter10 {
    pub fn new() -> Self {
        Self {
            specs: Vec::new(),
            activities: Vec::new(),
            current_id: None,
            now: 0,
            next_id: 0,
            journal: Vec::new(),
        }
    }

    pub fn now10(&self) -> u64 {
        self.now
    }

    fn record10(&mut self, event: ActivityEvent10) {
        self.journal.push(ActivityJournalEntry10 {
            sequence: self.journal.len() as u64 + 1,
            at: self.now,
            event,
        });
    }

    fn spec10(&self, activity_type: &str) -> Option<&ActivityTypeSpec10> {
        self.specs.iter().find(|s| s.activity_type == activity_type)
    }

    pub fn declared_types10(&self) -> Vec<String> {
        self.specs.iter().map(|s| s.activity_type.clone()).collect()
    }

    /// Declare an activity type (an `NSUserActivityTypes`
    /// entry with its continuation contract).
    pub fn declare_type10(
        &mut self,
        spec: ActivityTypeSpec10,
    ) -> Result<(), ActivityRefusal10> {
        validate_activity_type10(&spec.activity_type)?;
        if self.spec10(&spec.activity_type).is_some() {
            return Err(ActivityRefusal10::DuplicateActivityType10(
                spec.activity_type.clone(),
            ));
        }
        let mut seen: Vec<&str> = Vec::new();
        for key in &spec.required_keys {
            if key.trim().is_empty() {
                return Err(ActivityRefusal10::EmptyUserInfoKey10);
            }
            if seen.contains(&key.as_str()) {
                return Err(ActivityRefusal10::DuplicateRequiredKey10 { key: key.clone() });
            }
            seen.push(key.as_str());
        }
        let activity_type = spec.activity_type.clone();
        self.specs.push(spec);
        self.record10(ActivityEvent10::TypeDeclared10 { activity_type });
        Ok(())
    }

    /// Create an activity. The type's format must be
    /// valid; an undeclared type creates fine but fails
    /// validation, exactly like a type missing from
    /// `NSUserActivityTypes` fails handoff.
    pub fn create_activity10(
        &mut self,
        activity_type: &str,
    ) -> Result<String, ActivityRefusal10> {
        validate_activity_type10(activity_type)?;
        self.next_id += 1;
        let id = format!("activity-{}", self.next_id);
        self.activities.push(UserActivity10 {
            id: id.clone(),
            activity_type: activity_type.to_string(),
            title: None,
            user_info: Vec::new(),
            webpage_url: None,
            expiration: None,
            eligible_for_handoff: true,
            eligible_for_search: true,
            eligible_for_public_indexing: false,
            state: ActivityState10::Created10,
        });
        self.record10(ActivityEvent10::ActivityCreated10 {
            activity_id: id.clone(),
            activity_type: activity_type.to_string(),
        });
        Ok(id)
    }

    fn activity_index10(&self, activity_id: &str) -> Result<usize, ActivityRefusal10> {
        self.activities
            .iter()
            .position(|a| a.id == activity_id)
            .ok_or_else(|| ActivityRefusal10::UnknownActivity10(activity_id.to_string()))
    }

    fn mutable_activity10(
        &mut self,
        activity_id: &str,
    ) -> Result<&mut UserActivity10, ActivityRefusal10> {
        let index = self.activity_index10(activity_id)?;
        if self.activities[index].state == ActivityState10::Invalidated10 {
            return Err(ActivityRefusal10::InvalidatedActivity10(activity_id.to_string()));
        }
        Ok(&mut self.activities[index])
    }

    pub fn activity10(&self, activity_id: &str) -> Option<&UserActivity10> {
        self.activities.iter().find(|a| a.id == activity_id)
    }

    pub fn set_title10(
        &mut self,
        activity_id: &str,
        title: &str,
    ) -> Result<(), ActivityRefusal10> {
        self.mutable_activity10(activity_id)?.title = Some(title.to_string());
        Ok(())
    }

    pub fn set_user_info10(
        &mut self,
        activity_id: &str,
        key: &str,
        value: ActivityValue10,
    ) -> Result<(), ActivityRefusal10> {
        if key.trim().is_empty() {
            return Err(ActivityRefusal10::EmptyUserInfoKey10);
        }
        let activity = self.mutable_activity10(activity_id)?;
        match activity.user_info.iter_mut().find(|(k, _)| k == key) {
            Some((_, existing)) => *existing = value,
            None => activity.user_info.push((key.to_string(), value)),
        }
        Ok(())
    }

    pub fn add_user_info_entries10(
        &mut self,
        activity_id: &str,
        entries: &[(&str, ActivityValue10)],
    ) -> Result<(), ActivityRefusal10> {
        for (key, value) in entries {
            self.set_user_info10(activity_id, key, value.clone())?;
        }
        Ok(())
    }

    pub fn set_webpage_url10(
        &mut self,
        activity_id: &str,
        url: &str,
    ) -> Result<(), ActivityRefusal10> {
        if !url_has_scheme10(url) {
            return Err(ActivityRefusal10::InvalidWebpageUrl10(url.to_string()));
        }
        self.mutable_activity10(activity_id)?.webpage_url = Some(url.to_string());
        Ok(())
    }

    pub fn set_expiration10(
        &mut self,
        activity_id: &str,
        expiration: Option<u64>,
    ) -> Result<(), ActivityRefusal10> {
        self.mutable_activity10(activity_id)?.expiration = expiration;
        Ok(())
    }

    pub fn set_eligibility10(
        &mut self,
        activity_id: &str,
        handoff: bool,
        search: bool,
        public_indexing: bool,
    ) -> Result<(), ActivityRefusal10> {
        let activity = self.mutable_activity10(activity_id)?;
        activity.eligible_for_handoff = handoff;
        activity.eligible_for_search = search;
        activity.eligible_for_public_indexing = public_indexing;
        Ok(())
    }

    /// Validate one activity against its type spec and
    /// derive the three eligibilities.
    pub fn validate10(
        &self,
        activity_id: &str,
    ) -> Result<ActivityValidation10, ActivityRefusal10> {
        let index = self.activity_index10(activity_id)?;
        let activity = &self.activities[index];
        Ok(self.validate_activity10(activity))
    }

    fn validate_activity10(&self, activity: &UserActivity10) -> ActivityValidation10 {
        let mut issues = Vec::new();
        if activity.state == ActivityState10::Invalidated10 {
            issues.push(ActivityIssue10::Invalidated10);
        }
        match self.spec10(&activity.activity_type) {
            None => issues.push(ActivityIssue10::UndeclaredType10 {
                activity_type: activity.activity_type.clone(),
            }),
            Some(spec) => {
                for key in &spec.required_keys {
                    match activity.user_info_value10(key) {
                        None => issues.push(ActivityIssue10::MissingRequiredKey10 {
                            key: key.clone(),
                        }),
                        Some(value) if value.is_empty_string10() => {
                            issues.push(ActivityIssue10::EmptyRequiredValue10 {
                                key: key.clone(),
                            })
                        }
                        Some(_) => {}
                    }
                }
                if !spec.allows_handoff {
                    issues.push(ActivityIssue10::HandoffNotAllowedByType10);
                }
                if !spec.allows_search {
                    issues.push(ActivityIssue10::SearchNotAllowedByType10);
                }
                if !spec.allows_public_indexing {
                    issues.push(ActivityIssue10::PublicIndexingNotAllowedByType10);
                }
            }
        }
        if !activity.eligible_for_handoff {
            issues.push(ActivityIssue10::HandoffFlagOff10);
        }
        if !activity.eligible_for_search {
            issues.push(ActivityIssue10::SearchFlagOff10);
        }
        if !activity.eligible_for_public_indexing {
            issues.push(ActivityIssue10::PublicIndexingFlagOff10);
        }
        if activity.eligible_for_public_indexing && !activity.eligible_for_search {
            issues.push(ActivityIssue10::PublicIndexingWithoutSearch10);
        }
        if activity.eligible_for_search
            && activity.title.as_deref().map(|t| t.trim().is_empty()).unwrap_or(true)
        {
            issues.push(ActivityIssue10::MissingTitleForSearch10);
        }
        if let Some(expiration) = activity.expiration {
            if expiration <= self.now {
                issues.push(ActivityIssue10::Expired10 { expiration, now: self.now });
            }
        }
        if let Some(url) = &activity.webpage_url {
            if !url_has_scheme10(url) {
                issues.push(ActivityIssue10::WebpageUrlInvalid10 { url: url.clone() });
            } else if !url.starts_with("https://") {
                issues.push(ActivityIssue10::WebpageUrlNotHttps10 { url: url.clone() });
            }
        }
        ActivityValidation10 {
            activity_id: activity.id.clone(),
            handoff_eligible: !issues.iter().any(|i| i.blocks_handoff10()),
            search_eligible: !issues.iter().any(|i| i.blocks_search10()),
            public_indexing_eligible: !issues.iter().any(|i| i.blocks_public_indexing10()),
            issues,
        }
    }

    pub fn handoff_eligible10(&self, activity_id: &str) -> bool {
        self.validate10(activity_id).map(|v| v.handoff_eligible).unwrap_or(false)
    }

    fn resign10(&mut self, activity_id: &str, reason: &'static str) {
        if let Some(activity) = self.activities.iter_mut().find(|a| a.id == activity_id) {
            if activity.state == ActivityState10::Current10 {
                activity.state = ActivityState10::Resigned10;
            }
        }
        if self.current_id.as_deref() == Some(activity_id) {
            self.current_id = None;
        }
        self.record10(ActivityEvent10::Resigned10 {
            activity_id: activity_id.to_string(),
            reason,
        });
    }

    /// `becomeCurrent`: advertise the activity for
    /// handoff. Refused unless handoff-eligible; the
    /// previous current activity resigns.
    pub fn become_current10(
        &mut self,
        activity_id: &str,
    ) -> Result<(), ActivityRefusal10> {
        let index = self.activity_index10(activity_id)?;
        if self.activities[index].state == ActivityState10::Invalidated10 {
            return Err(ActivityRefusal10::InvalidatedActivity10(activity_id.to_string()));
        }
        let validation = self.validate_activity10(&self.activities[index].clone());
        if !validation.handoff_eligible {
            return Err(ActivityRefusal10::NotHandoffEligible10 {
                activity_id: activity_id.to_string(),
                issues: validation.issues,
            });
        }
        if let Some(previous) = self.current_id.clone() {
            if previous != activity_id {
                self.resign10(&previous, "replaced");
            }
        }
        self.activities[index].state = ActivityState10::Current10;
        self.current_id = Some(activity_id.to_string());
        self.record10(ActivityEvent10::BecameCurrent10 {
            activity_id: activity_id.to_string(),
        });
        Ok(())
    }

    /// `resignCurrent`: stop advertising the current
    /// activity. Returns the resigned id, if any.
    pub fn resign_current10(&mut self) -> Option<String> {
        let current = self.current_id.clone()?;
        self.resign10(&current, "resigned");
        Some(current)
    }

    /// `invalidate`: the activity can never become
    /// current again; a current activity stops being
    /// advertised.
    pub fn invalidate10(&mut self, activity_id: &str) -> Result<(), ActivityRefusal10> {
        let index = self.activity_index10(activity_id)?;
        if self.activities[index].state == ActivityState10::Invalidated10 {
            return Err(ActivityRefusal10::InvalidatedActivity10(activity_id.to_string()));
        }
        if self.current_id.as_deref() == Some(activity_id) {
            self.current_id = None;
        }
        self.activities[index].state = ActivityState10::Invalidated10;
        self.record10(ActivityEvent10::Invalidated10 {
            activity_id: activity_id.to_string(),
        });
        Ok(())
    }

    pub fn current_activity10(&self) -> Option<&UserActivity10> {
        self.current_id
            .as_deref()
            .and_then(|id| self.activities.iter().find(|a| a.id == id))
    }

    /// Move the clock forward. A current activity whose
    /// expiration has been reached resigns automatically.
    /// Returns the resigned ids.
    pub fn advance_time10(&mut self, to: u64) -> Result<Vec<String>, ActivityRefusal10> {
        if to < self.now {
            return Err(ActivityRefusal10::ClockBackwards10 { now: self.now, to });
        }
        self.now = to;
        let mut resigned = Vec::new();
        if let Some(current) = self.current_activity10().cloned() {
            if current.expiration.map(|e| e <= to).unwrap_or(false) {
                self.resign10(&current.id, "expired");
                resigned.push(current.id);
            }
        }
        Ok(resigned)
    }

    /// The snapshot another device would receive. Only a
    /// handoff-eligible activity is advertised, so only
    /// one can be snapshotted for handoff.
    pub fn handoff_snapshot10(
        &self,
        activity_id: &str,
    ) -> Result<ActivitySnapshot10, ActivityRefusal10> {
        let index = self.activity_index10(activity_id)?;
        let validation = self.validate_activity10(&self.activities[index]);
        if !validation.handoff_eligible {
            return Err(ActivityRefusal10::NotHandoffEligible10 {
                activity_id: activity_id.to_string(),
                issues: validation.issues,
            });
        }
        let activity = &self.activities[index];
        Ok(ActivitySnapshot10 {
            activity_type: activity.activity_type.clone(),
            title: activity.title.clone(),
            user_info: activity.user_info.clone(),
            webpage_url: activity.webpage_url.clone(),
            expiration: activity.expiration,
        })
    }

    /// Continue an incoming activity
    /// (`continueUserActivity`): this center must
    /// declare the type, find every required key, and
    /// the activity must be unexpired. A webpage URL
    /// continues as a universal link and must be HTTPS.
    pub fn continue_activity10(
        &mut self,
        snapshot: &ActivitySnapshot10,
    ) -> Result<ContinuationOutcome10, ActivityRefusal10> {
        let refuse = |center: &mut Self, refusal: ActivityRefusal10| {
            center.record10(ActivityEvent10::ContinuationRefused10 {
                activity_type: snapshot.activity_type.clone(),
                reason: refusal.to_string(),
            });
            refusal
        };
        let Some(spec) = self.spec10(&snapshot.activity_type).cloned() else {
            return Err(refuse(
                self,
                ActivityRefusal10::UnsupportedType10(snapshot.activity_type.clone()),
            ));
        };
        if let Some(expiration) = snapshot.expiration {
            if expiration <= self.now {
                return Err(refuse(
                    self,
                    ActivityRefusal10::ExpiredActivity10 { expiration, now: self.now },
                ));
            }
        }
        for key in &spec.required_keys {
            match snapshot.user_info_value10(key) {
                None => {
                    return Err(refuse(
                        self,
                        ActivityRefusal10::MissingRequiredKey10 { key: key.clone() },
                    ))
                }
                Some(value) if value.is_empty_string10() => {
                    return Err(refuse(
                        self,
                        ActivityRefusal10::EmptyRequiredValue10 { key: key.clone() },
                    ))
                }
                Some(_) => {}
            }
        }
        let via = match &snapshot.webpage_url {
            Some(url) => {
                if !url.starts_with("https://") {
                    return Err(refuse(
                        self,
                        ActivityRefusal10::InvalidWebpageUrl10(url.clone()),
                    ));
                }
                ContinuationVia10::UniversalLink10
            }
            None => ContinuationVia10::Handoff10,
        };
        self.record10(ActivityEvent10::ContinuationAccepted10 {
            activity_type: snapshot.activity_type.clone(),
            via,
        });
        Ok(ContinuationOutcome10 {
            activity_type: snapshot.activity_type.clone(),
            title: snapshot.title.clone(),
            user_info: snapshot.user_info.clone(),
            webpage_url: snapshot.webpage_url.clone(),
            via,
        })
    }

    pub fn journal10(&self) -> &[ActivityJournalEntry10] {
        &self.journal
    }
}

impl Default for ActivityCenter10 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Extension point activation rules
// ---------------------------------------------------------------------

/// The share extension point.
pub const EXTENSION_POINT_SHARE10: &str = "com.apple.share-services";
/// The action extension point.
pub const EXTENSION_POINT_ACTION10: &str = "com.apple.action-services";
/// The photo editing extension point.
pub const EXTENSION_POINT_PHOTO_EDITING10: &str = "com.apple.photo-editing";

/// Direct parents of a UTI in the conformance hierarchy
/// this round models. Unknown UTIs have no parents and
/// conform only to themselves.
fn uti_parents10(uti: &str) -> &'static [&'static str] {
    match uti {
        "public.data" => &[],
        "public.content" => &["public.data"],
        "public.text" => &["public.data", "public.content"],
        "public.plain-text" => &["public.text"],
        "public.utf8-plain-text" => &["public.plain-text"],
        "public.html" => &["public.text"],
        "public.url" => &["public.data"],
        "public.file-url" => &["public.url"],
        "public.image" => &["public.data", "public.content"],
        "public.png" => &["public.image"],
        "public.jpeg" => &["public.image"],
        "public.heic" => &["public.image"],
        "public.gif" => &["public.image"],
        "public.audiovisual-content" => &["public.content", "public.data"],
        "public.movie" => &["public.audiovisual-content"],
        "public.mpeg-4" => &["public.movie"],
        "com.apple.quicktime-movie" => &["public.movie"],
        "public.audio" => &["public.audiovisual-content"],
        "public.mp3" => &["public.audio"],
        "com.adobe.pdf" => &["public.data", "public.content"],
        "public.archive" => &["public.data"],
        _ => &[],
    }
}

/// Whether `uti` conforms to `ancestor`, walking the
/// conformance hierarchy. Conformance is reflexive.
pub fn uti_conforms10(uti: &str, ancestor: &str) -> bool {
    if uti == ancestor {
        return true;
    }
    let mut stack: Vec<&str> = uti_parents10(uti).to_vec();
    let mut visited: Vec<&str> = Vec::new();
    while let Some(current) = stack.pop() {
        if current == ancestor {
            return true;
        }
        if visited.contains(&current) {
            continue;
        }
        visited.push(current);
        stack.extend(uti_parents10(current));
    }
    false
}

/// One attachment (`NSItemProvider`) with its registered
/// type identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment10 {
    pub type_identifiers: Vec<String>,
}

impl Attachment10 {
    pub fn new10(type_identifiers: &[&str]) -> Self {
        Self {
            type_identifiers: type_identifiers.iter().map(|t| t.to_string()).collect(),
        }
    }

    pub fn conforms_to10(&self, uti: &str) -> bool {
        self.type_identifiers.iter().any(|t| uti_conforms10(t, uti))
    }

    pub fn has_exact_type10(&self, uti: &str) -> bool {
        self.type_identifiers.iter().any(|t| t == uti)
    }
}

/// One extension item (`NSExtensionItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionItem10 {
    pub attachments: Vec<Attachment10>,
    pub attributed_text: Option<String>,
}

impl ExtensionItem10 {
    pub fn new10(attachments: Vec<Attachment10>) -> Self {
        Self { attachments, attributed_text: None }
    }

    pub fn with_text10(text: &str) -> Self {
        Self { attachments: Vec::new(), attributed_text: Some(text.to_string()) }
    }

    pub fn add_attachment10(&mut self, attachment: Attachment10) {
        self.attachments.push(attachment);
    }

    pub fn set_text10(&mut self, text: &str) {
        self.attributed_text = Some(text.to_string());
    }

    fn has_text10(&self) -> bool {
        self.attributed_text
            .as_deref()
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false)
    }
}

/// The input an activation rule is evaluated against:
/// the extension items the host offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationContext10 {
    pub items: Vec<ExtensionItem10>,
}

impl ActivationContext10 {
    pub fn new10(items: Vec<ExtensionItem10>) -> Self {
        Self { items }
    }

    pub fn single10(item: ExtensionItem10) -> Self {
        Self { items: vec![item] }
    }

    pub fn empty10() -> Self {
        Self { items: Vec::new() }
    }
}

/// The activation category one attachment counts
/// toward. Each attachment counts exactly once, by
/// priority: movie, image, web page, file URL, web URL,
/// text, then file for anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentCategory10 {
    Text10,
    WebUrl10,
    WebPage10,
    Image10,
    Movie10,
    File10,
}

impl AttachmentCategory10 {
    pub fn name10(&self) -> &'static str {
        match self {
            Self::Text10 => "text",
            Self::WebUrl10 => "web-url",
            Self::WebPage10 => "web-page",
            Self::Image10 => "image",
            Self::Movie10 => "movie",
            Self::File10 => "file",
        }
    }
}

pub fn classify_attachment10(attachment: &Attachment10) -> AttachmentCategory10 {
    if attachment.conforms_to10("public.movie") {
        AttachmentCategory10::Movie10
    } else if attachment.conforms_to10("public.image") {
        AttachmentCategory10::Image10
    } else if attachment.conforms_to10("public.html") {
        AttachmentCategory10::WebPage10
    } else if attachment.conforms_to10("public.file-url") {
        AttachmentCategory10::File10
    } else if attachment.conforms_to10("public.url") {
        AttachmentCategory10::WebUrl10
    } else if attachment.conforms_to10("public.text") {
        AttachmentCategory10::Text10
    } else {
        AttachmentCategory10::File10
    }
}

/// Attachment counts an activation rule is checked
/// against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActivationCounts10 {
    pub text_attachments: usize,
    pub web_urls: usize,
    pub web_pages: usize,
    pub images: usize,
    pub movies: usize,
    pub files: usize,
    pub total_attachments: usize,
    pub items: usize,
    /// Attributed text or a text attachment is present.
    pub has_text: bool,
}

impl ActivationCounts10 {
    pub fn count_for10(&self, category: AttachmentCategory10) -> usize {
        match category {
            AttachmentCategory10::Text10 => self.text_attachments,
            AttachmentCategory10::WebUrl10 => self.web_urls,
            AttachmentCategory10::WebPage10 => self.web_pages,
            AttachmentCategory10::Image10 => self.images,
            AttachmentCategory10::Movie10 => self.movies,
            AttachmentCategory10::File10 => self.files,
        }
    }
}

pub fn activation_counts10(context: &ActivationContext10) -> ActivationCounts10 {
    let mut counts = ActivationCounts10 {
        items: context.items.len(),
        ..ActivationCounts10::default()
    };
    for item in &context.items {
        if item.has_text10() {
            counts.has_text = true;
        }
        for attachment in &item.attachments {
            counts.total_attachments += 1;
            match classify_attachment10(attachment) {
                AttachmentCategory10::Text10 => {
                    counts.text_attachments += 1;
                    counts.has_text = true;
                }
                AttachmentCategory10::WebUrl10 => counts.web_urls += 1,
                AttachmentCategory10::WebPage10 => counts.web_pages += 1,
                AttachmentCategory10::Image10 => counts.images += 1,
                AttachmentCategory10::Movie10 => counts.movies += 1,
                AttachmentCategory10::File10 => counts.files += 1,
            }
        }
    }
    counts
}

/// The dictionary form of `NSExtensionActivationRule`:
/// the `NSExtensionActivationSupports*` keys. A `None`
/// max count means the category is not supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportsRule10 {
    /// `NSExtensionActivationSupportsText`.
    pub supports_text: bool,
    /// `NSExtensionActivationSupportsWebURLWithMaxCount`.
    pub max_web_urls: Option<u32>,
    /// `NSExtensionActivationSupportsWebPageWithMaxCount`.
    pub max_web_pages: Option<u32>,
    /// `NSExtensionActivationSupportsImageWithMaxCount`.
    pub max_images: Option<u32>,
    /// `NSExtensionActivationSupportsMovieWithMaxCount`.
    pub max_movies: Option<u32>,
    /// `NSExtensionActivationSupportsFileWithMaxCount`.
    pub max_files: Option<u32>,
    /// `NSExtensionActivationSupportsAttachmentsWithMaxCount`.
    pub max_attachments: Option<u32>,
    /// `NSExtensionActivationSupportsAttachmentsWithMinCount`.
    pub min_attachments: Option<u32>,
}

impl SupportsRule10 {
    pub fn new10() -> Self {
        Self {
            supports_text: false,
            max_web_urls: None,
            max_web_pages: None,
            max_images: None,
            max_movies: None,
            max_files: None,
            max_attachments: None,
            min_attachments: None,
        }
    }

    pub fn with_text10(mut self) -> Self {
        self.supports_text = true;
        self
    }

    pub fn with_max_images10(mut self, max: u32) -> Self {
        self.max_images = Some(max);
        self
    }

    pub fn with_max_movies10(mut self, max: u32) -> Self {
        self.max_movies = Some(max);
        self
    }

    pub fn with_max_web_urls10(mut self, max: u32) -> Self {
        self.max_web_urls = Some(max);
        self
    }

    pub fn with_max_web_pages10(mut self, max: u32) -> Self {
        self.max_web_pages = Some(max);
        self
    }

    pub fn with_max_files10(mut self, max: u32) -> Self {
        self.max_files = Some(max);
        self
    }

    pub fn with_attachment_range10(mut self, min: Option<u32>, max: Option<u32>) -> Self {
        self.min_attachments = min;
        self.max_attachments = max;
        self
    }

    fn max_for10(&self, category: AttachmentCategory10) -> Option<u32> {
        match category {
            AttachmentCategory10::Text10 => None,
            AttachmentCategory10::WebUrl10 => self.max_web_urls,
            AttachmentCategory10::WebPage10 => self.max_web_pages,
            AttachmentCategory10::Image10 => self.max_images,
            AttachmentCategory10::Movie10 => self.max_movies,
            AttachmentCategory10::File10 => self.max_files,
        }
    }

    fn supports_category10(&self, category: AttachmentCategory10) -> bool {
        match category {
            AttachmentCategory10::Text10 => self.supports_text,
            other => self.max_for10(other).is_some(),
        }
    }
}

impl Default for SupportsRule10 {
    fn default() -> Self {
        Self::new10()
    }
}

/// One `NSExtensionActivationRule` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationRule10 {
    /// The dictionary of support counts.
    Supports10(SupportsRule10),
    /// A predicate string in the canonical `SUBQUERY`
    /// shape.
    Predicate10(String),
    /// `TRUEPREDICATE`: always activates (also the
    /// behavior when no rule is declared).
    Always10,
    /// `FALSEPREDICATE`: never activates.
    Never10,
}

/// One checked constraint in an activation decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationCheck10 {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// The outcome of evaluating one rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationDecision10 {
    pub activated: bool,
    pub counts: ActivationCounts10,
    pub checks: Vec<ActivationCheck10>,
}

impl ActivationDecision10 {
    pub fn failed_checks10(&self) -> Vec<&ActivationCheck10> {
        self.checks.iter().filter(|c| !c.passed).collect()
    }
}

/// A comparison in a predicate subquery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateCmp10 {
    Ge10,
    Le10,
    Eq10,
    Ne10,
    Gt10,
    Lt10,
}

impl PredicateCmp10 {
    pub fn apply10(&self, left: usize, right: usize) -> bool {
        match self {
            Self::Ge10 => left >= right,
            Self::Le10 => left <= right,
            Self::Eq10 => left == right,
            Self::Ne10 => left != right,
            Self::Gt10 => left > right,
            Self::Lt10 => left < right,
        }
    }

    pub fn symbol10(&self) -> &'static str {
        match self {
            Self::Ge10 => ">=",
            Self::Le10 => "<=",
            Self::Eq10 => "==",
            Self::Ne10 => "!=",
            Self::Gt10 => ">",
            Self::Lt10 => "<",
        }
    }
}

/// A parsed activation predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PredicateExpr10 {
    True10,
    False10,
    And10(Box<PredicateExpr10>, Box<PredicateExpr10>),
    Or10(Box<PredicateExpr10>, Box<PredicateExpr10>),
    Not10(Box<PredicateExpr10>),
    /// `SUBQUERY(extensionItems, $extensionItem,
    /// SUBQUERY($extensionItem.attachments, $attachment,
    /// ANY $attachment.registeredTypeIdentifiers
    /// UTI-CONFORMS-TO "uti").@count CMP n).@count CMP m`
    AttachmentSubquery10 {
        uti: String,
        /// `==` instead of `UTI-CONFORMS-TO`.
        exact: bool,
        inner_cmp: PredicateCmp10,
        inner_count: usize,
        outer_cmp: PredicateCmp10,
        outer_count: usize,
    },
    /// `SUBQUERY(extensionItems, $extensionItem,
    /// $extensionItem.attributedContentText != nil)
    /// .@count CMP n`
    TextSubquery10 { cmp: PredicateCmp10, count: usize },
}

/// Evaluate a parsed predicate against a context.
pub fn evaluate_predicate10(expr: &PredicateExpr10, context: &ActivationContext10) -> bool {
    match expr {
        PredicateExpr10::True10 => true,
        PredicateExpr10::False10 => false,
        PredicateExpr10::And10(left, right) => {
            evaluate_predicate10(left, context) && evaluate_predicate10(right, context)
        }
        PredicateExpr10::Or10(left, right) => {
            evaluate_predicate10(left, context) || evaluate_predicate10(right, context)
        }
        PredicateExpr10::Not10(inner) => !evaluate_predicate10(inner, context),
        PredicateExpr10::AttachmentSubquery10 {
            uti,
            exact,
            inner_cmp,
            inner_count,
            outer_cmp,
            outer_count,
        } => {
            let matching_items = context
                .items
                .iter()
                .filter(|item| {
                    let matching = item
                        .attachments
                        .iter()
                        .filter(|attachment| {
                            if *exact {
                                attachment.has_exact_type10(uti)
                            } else {
                                attachment.conforms_to10(uti)
                            }
                        })
                        .count();
                    inner_cmp.apply10(matching, *inner_count)
                })
                .count();
            outer_cmp.apply10(matching_items, *outer_count)
        }
        PredicateExpr10::TextSubquery10 { cmp, count } => {
            let text_items = context.items.iter().filter(|item| item.has_text10()).count();
            cmp.apply10(text_items, *count)
        }
    }
}

struct PredicateParser10<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> PredicateParser10<'a> {
    fn new10(input: &'a str) -> Self {
        Self { input: input.as_bytes(), position: 0 }
    }

    fn error10(&self, detail: &str) -> ExtensionRefusal10 {
        ExtensionRefusal10::PredicateParse10 {
            detail: format!("{detail} at position {}", self.position),
        }
    }

    fn skip_ws10(&mut self) {
        while self.position < self.input.len() && self.input[self.position].is_ascii_whitespace() {
            self.position += 1;
        }
    }

    fn peek10(&mut self) -> Option<u8> {
        self.skip_ws10();
        self.input.get(self.position).copied()
    }

    fn eat10(&mut self, byte: u8) -> bool {
        if self.peek10() == Some(byte) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn expect10(&mut self, byte: u8, what: &str) -> Result<(), ExtensionRefusal10> {
        if self.eat10(byte) {
            Ok(())
        } else {
            Err(self.error10(&format!("expected {what}")))
        }
    }

    fn word10(&mut self) -> String {
        self.skip_ws10();
        let start = self.position;
        while self.position < self.input.len() {
            let byte = self.input[self.position];
            if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.' {
                self.position += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.input[start..self.position]).to_string()
    }

    fn peek_word10(&mut self) -> String {
        let saved = self.position;
        let word = self.word10();
        self.position = saved;
        word
    }

    fn expect_word10(&mut self, expected: &str) -> Result<(), ExtensionRefusal10> {
        let word = self.word10();
        if word.eq_ignore_ascii_case(expected) {
            Ok(())
        } else {
            Err(self.error10(&format!("expected {expected}, found {word}")))
        }
    }

    fn variable10(&mut self) -> Result<String, ExtensionRefusal10> {
        self.skip_ws10();
        if !self.eat10(b'$') {
            return Err(self.error10("expected a $variable"));
        }
        // A variable name stops at the '.' of a key path
        // such as $extensionItem.attachments.
        let start = self.position;
        while self.position < self.input.len() {
            let byte = self.input[self.position];
            if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' {
                self.position += 1;
            } else {
                break;
            }
        }
        if start == self.position {
            return Err(self.error10("expected a variable name after $"));
        }
        Ok(String::from_utf8_lossy(&self.input[start..self.position]).to_string())
    }

    fn quoted10(&mut self) -> Result<String, ExtensionRefusal10> {
        self.skip_ws10();
        if !self.eat10(b'"') {
            return Err(self.error10("expected a quoted string"));
        }
        let start = self.position;
        while self.position < self.input.len() && self.input[self.position] != b'"' {
            self.position += 1;
        }
        if self.position >= self.input.len() {
            return Err(self.error10("unterminated string"));
        }
        let value = String::from_utf8_lossy(&self.input[start..self.position]).to_string();
        self.position += 1;
        Ok(value)
    }

    fn number10(&mut self) -> Result<usize, ExtensionRefusal10> {
        self.skip_ws10();
        let start = self.position;
        while self.position < self.input.len() && self.input[self.position].is_ascii_digit() {
            self.position += 1;
        }
        if start == self.position {
            return Err(self.error10("expected a number"));
        }
        String::from_utf8_lossy(&self.input[start..self.position])
            .parse::<usize>()
            .map_err(|_| self.error10("number out of range"))
    }

    fn comparison10(&mut self) -> Result<PredicateCmp10, ExtensionRefusal10> {
        self.skip_ws10();
        let two = |parser: &Self| -> Option<PredicateCmp10> {
            let bytes = parser.input.get(parser.position..parser.position + 2)?;
            match bytes {
                b">=" => Some(PredicateCmp10::Ge10),
                b"<=" => Some(PredicateCmp10::Le10),
                b"==" => Some(PredicateCmp10::Eq10),
                b"!=" => Some(PredicateCmp10::Ne10),
                _ => None,
            }
        };
        if let Some(cmp) = two(self) {
            self.position += 2;
            return Ok(cmp);
        }
        match self.peek10() {
            Some(b'>') => {
                self.position += 1;
                Ok(PredicateCmp10::Gt10)
            }
            Some(b'<') => {
                self.position += 1;
                Ok(PredicateCmp10::Lt10)
            }
            Some(b'=') => {
                self.position += 1;
                Ok(PredicateCmp10::Eq10)
            }
            _ => Err(self.error10("expected a comparison operator")),
        }
    }

    fn count_suffix10(&mut self) -> Result<(PredicateCmp10, usize), ExtensionRefusal10> {
        // ".@count CMP n"
        self.expect10(b'.', "'.@count'")?;
        self.expect10(b'@', "'.@count'")?;
        self.expect_word10("count")?;
        let cmp = self.comparison10()?;
        let count = self.number10()?;
        Ok((cmp, count))
    }

    fn subquery10(&mut self) -> Result<PredicateExpr10, ExtensionRefusal10> {
        self.expect_word10("SUBQUERY")?;
        self.expect10(b'(', "'('")?;
        self.expect_word10("extensionItems")?;
        self.expect10(b',', "','")?;
        let item_var = self.variable10()?;
        self.expect10(b',', "','")?;
        if self.peek_word10().eq_ignore_ascii_case("SUBQUERY") {
            self.expect_word10("SUBQUERY")?;
            self.expect10(b'(', "'('")?;
            let owner = self.variable10()?;
            if owner != item_var {
                return Err(self.error10("inner subquery must range over the item variable"));
            }
            self.expect10(b'.', "'.attachments'")?;
            self.expect_word10("attachments")?;
            self.expect10(b',', "','")?;
            let attachment_var = self.variable10()?;
            self.expect10(b',', "','")?;
            self.expect_word10("ANY")?;
            let subject = self.variable10()?;
            if subject != attachment_var {
                return Err(self.error10("ANY must range over the attachment variable"));
            }
            self.expect10(b'.', "'.registeredTypeIdentifiers'")?;
            self.expect_word10("registeredTypeIdentifiers")?;
            let exact = if self.peek_word10().eq_ignore_ascii_case("UTI-CONFORMS-TO") {
                self.word10();
                false
            } else {
                let cmp = self.comparison10()?;
                if cmp != PredicateCmp10::Eq10 {
                    return Err(self.error10("expected UTI-CONFORMS-TO or =="));
                }
                true
            };
            let uti = self.quoted10()?;
            if uti.trim().is_empty() {
                return Err(self.error10("empty UTI in subquery"));
            }
            self.expect10(b')', "')'")?;
            let (inner_cmp, inner_count) = self.count_suffix10()?;
            self.expect10(b')', "')'")?;
            let (outer_cmp, outer_count) = self.count_suffix10()?;
            Ok(PredicateExpr10::AttachmentSubquery10 {
                uti,
                exact,
                inner_cmp,
                inner_count,
                outer_cmp,
                outer_count,
            })
        } else {
            let subject = self.variable10()?;
            if subject != item_var {
                return Err(self.error10("text subquery must range over the item variable"));
            }
            self.expect10(b'.', "'.attributedContentText'")?;
            self.expect_word10("attributedContentText")?;
            let cmp = self.comparison10()?;
            if cmp != PredicateCmp10::Ne10 {
                return Err(self.error10("expected != nil for attributedContentText"));
            }
            self.expect_word10("nil")?;
            self.expect10(b')', "')'")?;
            let (cmp, count) = self.count_suffix10()?;
            Ok(PredicateExpr10::TextSubquery10 { cmp, count })
        }
    }

    fn term10(&mut self) -> Result<PredicateExpr10, ExtensionRefusal10> {
        if self.eat10(b'(') {
            let expr = self.or_expr10()?;
            self.expect10(b')', "')'")?;
            return Ok(expr);
        }
        let word = self.peek_word10();
        if word.eq_ignore_ascii_case("TRUEPREDICATE") {
            self.word10();
            Ok(PredicateExpr10::True10)
        } else if word.eq_ignore_ascii_case("FALSEPREDICATE") {
            self.word10();
            Ok(PredicateExpr10::False10)
        } else if word.eq_ignore_ascii_case("NOT") {
            self.word10();
            Ok(PredicateExpr10::Not10(Box::new(self.term10()?)))
        } else if word.eq_ignore_ascii_case("SUBQUERY") {
            self.subquery10()
        } else {
            Err(self.error10("expected TRUEPREDICATE, FALSEPREDICATE, NOT, or SUBQUERY"))
        }
    }

    fn and_expr10(&mut self) -> Result<PredicateExpr10, ExtensionRefusal10> {
        let mut expr = self.term10()?;
        loop {
            if self.peek_word10().eq_ignore_ascii_case("AND") {
                self.word10();
                let right = self.term10()?;
                expr = PredicateExpr10::And10(Box::new(expr), Box::new(right));
            } else {
                return Ok(expr);
            }
        }
    }

    fn or_expr10(&mut self) -> Result<PredicateExpr10, ExtensionRefusal10> {
        let mut expr = self.and_expr10()?;
        loop {
            if self.peek_word10().eq_ignore_ascii_case("OR") {
                self.word10();
                let right = self.and_expr10()?;
                expr = PredicateExpr10::Or10(Box::new(expr), Box::new(right));
            } else {
                return Ok(expr);
            }
        }
    }
}

/// Parse an activation predicate string.
pub fn parse_activation_predicate10(
    predicate: &str,
) -> Result<PredicateExpr10, ExtensionRefusal10> {
    let mut parser = PredicateParser10::new10(predicate);
    let expr = parser.or_expr10()?;
    parser.skip_ws10();
    if parser.position != parser.input.len() {
        return Err(parser.error10("trailing input after predicate"));
    }
    Ok(expr)
}

/// Evaluate a supports rule with a per-constraint audit.
pub fn evaluate_supports_rule10(
    rule: &SupportsRule10,
    context: &ActivationContext10,
) -> ActivationDecision10 {
    let counts = activation_counts10(context);
    let mut checks: Vec<ActivationCheck10> = Vec::new();
    let categories = [
        AttachmentCategory10::Text10,
        AttachmentCategory10::WebUrl10,
        AttachmentCategory10::WebPage10,
        AttachmentCategory10::Image10,
        AttachmentCategory10::Movie10,
        AttachmentCategory10::File10,
    ];
    for category in categories {
        let count = counts.count_for10(category);
        let present = if category == AttachmentCategory10::Text10 {
            counts.has_text
        } else {
            count > 0
        };
        if !rule.supports_category10(category) {
            if present {
                checks.push(ActivationCheck10 {
                    name: format!("unsupported-category:{}", category.name10()),
                    passed: false,
                    detail: format!(
                        "{} present but the rule does not support it",
                        category.name10()
                    ),
                });
            }
            continue;
        }
        if let Some(max) = rule.max_for10(category) {
            checks.push(ActivationCheck10 {
                name: format!("{}<={}", category.name10(), max),
                passed: count <= max as usize,
                detail: format!("{} count {count} against max {max}", category.name10()),
            });
        }
    }
    if let Some(min) = rule.min_attachments {
        checks.push(ActivationCheck10 {
            name: format!("attachments>={min}"),
            passed: counts.total_attachments >= min as usize,
            detail: format!(
                "attachment count {} against min {min}",
                counts.total_attachments
            ),
        });
    }
    if let Some(max) = rule.max_attachments {
        checks.push(ActivationCheck10 {
            name: format!("attachments<={max}"),
            passed: counts.total_attachments <= max as usize,
            detail: format!(
                "attachment count {} against max {max}",
                counts.total_attachments
            ),
        });
    }
    let has_supported_content = (counts.has_text && rule.supports_text)
        || categories.iter().any(|category| {
            *category != AttachmentCategory10::Text10
                && rule.supports_category10(*category)
                && counts.count_for10(*category) > 0
        });
    checks.push(ActivationCheck10 {
        name: "has-supported-content".to_string(),
        passed: has_supported_content,
        detail: if has_supported_content {
            "the context carries content the rule supports".to_string()
        } else {
            "the context carries nothing the rule supports".to_string()
        },
    });
    let activated = checks.iter().all(|check| check.passed);
    ActivationDecision10 { activated, counts, checks }
}

/// Evaluate any activation rule.
pub fn evaluate_activation_rule10(
    rule: &ActivationRule10,
    context: &ActivationContext10,
) -> Result<ActivationDecision10, ExtensionRefusal10> {
    let counts = activation_counts10(context);
    match rule {
        ActivationRule10::Supports10(supports) => {
            Ok(evaluate_supports_rule10(supports, context))
        }
        ActivationRule10::Always10 => Ok(ActivationDecision10 {
            activated: true,
            counts,
            checks: vec![ActivationCheck10 {
                name: "truepredicate".to_string(),
                passed: true,
                detail: "TRUEPREDICATE always activates".to_string(),
            }],
        }),
        ActivationRule10::Never10 => Ok(ActivationDecision10 {
            activated: false,
            counts,
            checks: vec![ActivationCheck10 {
                name: "falsepredicate".to_string(),
                passed: false,
                detail: "FALSEPREDICATE never activates".to_string(),
            }],
        }),
        ActivationRule10::Predicate10(predicate) => {
            let expr = parse_activation_predicate10(predicate)?;
            let activated = evaluate_predicate10(&expr, context);
            Ok(ActivationDecision10 {
                activated,
                counts,
                checks: vec![ActivationCheck10 {
                    name: "predicate".to_string(),
                    passed: activated,
                    detail: format!(
                        "predicate {} against {} item(s)",
                        if activated { "matched" } else { "did not match" },
                        counts.items
                    ),
                }],
            })
        }
    }
}

/// Why an extension operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionRefusal10 {
    InvalidExtensionId10 { extension_id: String, detail: String },
    InvalidExtensionPoint10 { extension_point_id: String, detail: String },
    DuplicateExtension10(String),
    UnknownExtension10(String),
    InvalidRule10 { detail: String },
    PredicateParse10 { detail: String },
}

impl ExtensionRefusal10 {
    pub fn reason10(&self) -> &'static str {
        match self {
            Self::InvalidExtensionId10 { .. } => "invalid-extension-id",
            Self::InvalidExtensionPoint10 { .. } => "invalid-extension-point",
            Self::DuplicateExtension10(_) => "duplicate-extension",
            Self::UnknownExtension10(_) => "unknown-extension",
            Self::InvalidRule10 { .. } => "invalid-rule",
            Self::PredicateParse10 { .. } => "predicate-parse",
        }
    }
}

impl fmt::Display for ExtensionRefusal10 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidExtensionId10 { extension_id, detail } => {
                write!(f, "invalid extension id {extension_id}: {detail}")
            }
            Self::InvalidExtensionPoint10 { extension_point_id, detail } => {
                write!(f, "invalid extension point {extension_point_id}: {detail}")
            }
            Self::DuplicateExtension10(id) => {
                write!(f, "extension {id} is already registered")
            }
            Self::UnknownExtension10(id) => write!(f, "unknown extension {id}"),
            Self::InvalidRule10 { detail } => write!(f, "invalid activation rule: {detail}"),
            Self::PredicateParse10 { detail } => {
                write!(f, "activation predicate parse error: {detail}")
            }
        }
    }
}

impl std::error::Error for ExtensionRefusal10 {}

impl From<ExtensionRefusal10> for EnvError {
    fn from(refusal: ExtensionRefusal10) -> Self {
        EnvError::InvalidState(refusal.to_string())
    }
}

fn validate_reverse_dns10(id: &str) -> Result<(), String> {
    let labels: Vec<&str> = id.split('.').collect();
    if labels.len() < 2 {
        return Err("needs at least two dot-separated labels".to_string());
    }
    if labels.iter().any(|label| !valid_dns_label10(label)) {
        return Err("labels must start and end alphanumeric".to_string());
    }
    Ok(())
}

fn validate_supports_rule10(rule: &SupportsRule10) -> Result<(), ExtensionRefusal10> {
    if let (Some(min), Some(max)) = (rule.min_attachments, rule.max_attachments) {
        if min > max {
            return Err(ExtensionRefusal10::InvalidRule10 {
                detail: format!("min attachments {min} exceeds max attachments {max}"),
            });
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct ExtensionRecord10 {
    extension_id: String,
    extension_point_id: String,
    rule: ActivationRule10,
    parsed_predicate: Option<PredicateExpr10>,
}

/// Registered extensions grouped by extension point,
/// with activation evaluation against a context.
#[derive(Debug)]
pub struct ExtensionRegistry10 {
    extensions: Vec<ExtensionRecord10>,
}

impl ExtensionRegistry10 {
    pub fn new() -> Self {
        Self { extensions: Vec::new() }
    }

    /// Register an extension under an extension point.
    /// The rule is validated now: attachment ranges must
    /// be ordered and predicates must parse.
    pub fn register_extension10(
        &mut self,
        extension_id: &str,
        extension_point_id: &str,
        rule: ActivationRule10,
    ) -> Result<(), ExtensionRefusal10> {
        validate_reverse_dns10(extension_id).map_err(|detail| {
            ExtensionRefusal10::InvalidExtensionId10 {
                extension_id: extension_id.to_string(),
                detail,
            }
        })?;
        validate_reverse_dns10(extension_point_id).map_err(|detail| {
            ExtensionRefusal10::InvalidExtensionPoint10 {
                extension_point_id: extension_point_id.to_string(),
                detail,
            }
        })?;
        if self.extensions.iter().any(|e| e.extension_id == extension_id) {
            return Err(ExtensionRefusal10::DuplicateExtension10(extension_id.to_string()));
        }
        let parsed_predicate = match &rule {
            ActivationRule10::Supports10(supports) => {
                validate_supports_rule10(supports)?;
                None
            }
            ActivationRule10::Predicate10(predicate) => {
                Some(parse_activation_predicate10(predicate)?)
            }
            ActivationRule10::Always10 | ActivationRule10::Never10 => None,
        };
        self.extensions.push(ExtensionRecord10 {
            extension_id: extension_id.to_string(),
            extension_point_id: extension_point_id.to_string(),
            rule,
            parsed_predicate,
        });
        Ok(())
    }

    pub fn extension_ids10(&self) -> Vec<String> {
        self.extensions.iter().map(|e| e.extension_id.clone()).collect()
    }

    pub fn extension_points10(&self) -> Vec<String> {
        let mut points: Vec<String> = Vec::new();
        for extension in &self.extensions {
            if !points.contains(&extension.extension_point_id) {
                points.push(extension.extension_point_id.clone());
            }
        }
        points
    }

    pub fn extensions_for_point10(&self, extension_point_id: &str) -> Vec<String> {
        self.extensions
            .iter()
            .filter(|e| e.extension_point_id == extension_point_id)
            .map(|e| e.extension_id.clone())
            .collect()
    }

    fn decision_for10(
        &self,
        record: &ExtensionRecord10,
        context: &ActivationContext10,
    ) -> ActivationDecision10 {
        match &record.rule {
            ActivationRule10::Supports10(supports) => {
                evaluate_supports_rule10(supports, context)
            }
            ActivationRule10::Predicate10(_) => {
                let counts = activation_counts10(context);
                let activated = record
                    .parsed_predicate
                    .as_ref()
                    .map(|expr| evaluate_predicate10(expr, context))
                    .unwrap_or(false);
                ActivationDecision10 {
                    activated,
                    counts,
                    checks: vec![ActivationCheck10 {
                        name: "predicate".to_string(),
                        passed: activated,
                        detail: format!(
                            "predicate {} against {} item(s)",
                            if activated { "matched" } else { "did not match" },
                            counts.items
                        ),
                    }],
                }
            }
            ActivationRule10::Always10 | ActivationRule10::Never10 => {
                evaluate_activation_rule10(&record.rule, context)
                    .expect("always/never rules evaluate without parsing")
            }
        }
    }

    /// Evaluate one extension's rule.
    pub fn evaluate10(
        &self,
        extension_id: &str,
        context: &ActivationContext10,
    ) -> Result<ActivationDecision10, ExtensionRefusal10> {
        let record = self
            .extensions
            .iter()
            .find(|e| e.extension_id == extension_id)
            .ok_or_else(|| ExtensionRefusal10::UnknownExtension10(extension_id.to_string()))?;
        Ok(self.decision_for10(record, context))
    }

    /// Every decision for one extension point, in
    /// registration order.
    pub fn evaluate_all10(
        &self,
        extension_point_id: &str,
        context: &ActivationContext10,
    ) -> Vec<(String, ActivationDecision10)> {
        self.extensions
            .iter()
            .filter(|e| e.extension_point_id == extension_point_id)
            .map(|record| {
                (record.extension_id.clone(), self.decision_for10(record, context))
            })
            .collect()
    }

    /// The extensions at one point that activate for a
    /// context, in registration order — the list a share
    /// sheet would offer.
    pub fn activated_extensions10(
        &self,
        extension_point_id: &str,
        context: &ActivationContext10,
    ) -> Vec<String> {
        self.evaluate_all10(extension_point_id, context)
            .into_iter()
            .filter(|(_, decision)| decision.activated)
            .map(|(extension_id, _)| extension_id)
            .collect()
    }
}

impl Default for ExtensionRegistry10 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "file:///Documents/note.txt";

    fn coordinator_with_presenters10() -> FileCoordinator10 {
        let mut coordinator = FileCoordinator10::new();
        coordinator.add_document10(DOC, b"v1\n").unwrap();
        coordinator.register_presenter10(DOC, "editor").unwrap();
        coordinator.register_presenter10(DOC, "preview").unwrap();
        coordinator
    }

    fn completed_result10(coordinator: &FileCoordinator10, access_id: u64) -> AccessResult10 {
        match coordinator.completed_access10(access_id) {
            Some(CompletedAccess10::Done10(result)) => result.clone(),
            other => panic!("access {access_id} not completed: {other:?}"),
        }
    }

    #[test]
    fn coordinator_read_write_and_versions() {
        let mut coordinator = coordinator_with_presenters10();
        let read = coordinator.coordinated_read10(DOC, "reader", false).unwrap();
        let AccessOutcome10::Completed10(result) = read else {
            panic!("read should complete immediately");
        };
        assert_eq!(result.read_bytes.as_deref(), Some(b"v1\n".as_slice()));
        assert_eq!(result.version_after, 1);

        let write = coordinator
            .coordinated_write10(DOC, "editor", b"v2\n", WritingOptions10::Replacing10, Some(1))
            .unwrap();
        let AccessOutcome10::Completed10(result) = write else {
            panic!("write should complete immediately");
        };
        assert!(result.changed);
        assert_eq!(result.version_after, 2);
        assert_eq!(coordinator.document_snapshot10(DOC), Some((b"v2\n".to_vec(), 2)));

        // Writing the same bytes changes nothing and does
        // not bump the version.
        let write = coordinator
            .coordinated_write10(DOC, "editor", b"v2\n", WritingOptions10::Replacing10, Some(2))
            .unwrap();
        let AccessOutcome10::Completed10(result) = write else {
            panic!("write should complete immediately");
        };
        assert!(!result.changed);
        assert_eq!(result.version_after, 2);
        // The other presenter was notified exactly once.
        let changes = coordinator
            .journal10()
            .iter()
            .filter(|e| matches!(e.event, CoordinationEvent10::DidChange10 { .. }))
            .count();
        assert_eq!(changes, 1);
    }

    #[test]
    fn coordinator_presenter_save_on_relinquish() {
        let mut coordinator = coordinator_with_presenters10();
        coordinator.presenter_edit10(DOC, "editor", b"edited\n").unwrap();
        assert_eq!(coordinator.document_snapshot10(DOC), Some((b"v1\n".to_vec(), 1)));

        // An external read forces the editor to save
        // before relinquishing, so the read sees the edit.
        let read = coordinator.coordinated_read10(DOC, "external", false).unwrap();
        let AccessOutcome10::Completed10(result) = read else {
            panic!("read should complete immediately");
        };
        assert_eq!(result.read_bytes.as_deref(), Some(b"edited\n".as_slice()));
        assert_eq!(result.version_after, 2);
        assert!(!coordinator.presenters10(DOC)[0].dirty);
        assert_eq!(
            coordinator.presenter_state10(DOC, "editor"),
            Some(PresenterState10::Active10)
        );
    }

    #[test]
    fn coordinator_without_changes_read_skips_relinquish() {
        let mut coordinator = coordinator_with_presenters10();
        coordinator.presenter_edit10(DOC, "editor", b"edited\n").unwrap();
        let read = coordinator.coordinated_read10(DOC, "external", true).unwrap();
        let AccessOutcome10::Completed10(result) = read else {
            panic!("read should complete immediately");
        };
        // Without-changes reads the last saved bytes and
        // leaves the presenter dirty.
        assert_eq!(result.read_bytes.as_deref(), Some(b"v1\n".as_slice()));
        assert!(coordinator.presenters10(DOC)[0].dirty);
        assert!(coordinator.relinquish_order10(result.access_id).is_empty());
    }

    #[test]
    fn coordinator_relinquish_and_reacquire_ordering() {
        let mut coordinator = coordinator_with_presenters10();
        coordinator.register_presenter10(DOC, "outline").unwrap();
        let grant = coordinator
            .begin_access10(
                DOC,
                "external-writer",
                AccessIntent10::Writing10 { options: WritingOptions10::Replacing10 },
            )
            .unwrap();
        let AccessOutcome10::Granted10(grant) = grant else {
            panic!("writer should be granted");
        };
        // Relinquish follows registration order.
        assert_eq!(grant.relinquished_presenters, vec!["editor", "preview", "outline"]);
        assert_eq!(
            coordinator.relinquish_order10(grant.access_id),
            vec!["editor", "preview", "outline"]
        );
        assert_eq!(
            coordinator.presenter_state10(DOC, "preview"),
            Some(PresenterState10::RelinquishedToWriter10)
        );
        // A relinquished presenter cannot edit.
        let refused = coordinator.presenter_edit10(DOC, "preview", b"x");
        assert_eq!(refused.unwrap_err().reason10(), "presenter-relinquished");

        coordinator.end_access10(grant.access_id).unwrap();
        // Reacquire unwinds in reverse order.
        let reacquired: Vec<String> = coordinator
            .journal10()
            .iter()
            .filter_map(|e| match &e.event {
                CoordinationEvent10::Reacquired10 { presenter_id, .. } => {
                    Some(presenter_id.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(reacquired, vec!["outline", "preview", "editor"]);
        assert_eq!(
            coordinator.presenter_state10(DOC, "editor"),
            Some(PresenterState10::Active10)
        );
    }

    #[test]
    fn coordinator_fair_queue_writer_before_late_reader() {
        let mut coordinator = coordinator_with_presenters10();
        // Hold a read access.
        let first = coordinator
            .begin_access10(DOC, "reader-a", AccessIntent10::Reading10 { without_changes: false })
            .unwrap();
        let AccessOutcome10::Granted10(first) = first else {
            panic!("first reader should be granted");
        };
        // A write queues behind the reader.
        let write = coordinator
            .coordinated_write10(DOC, "writer", b"v2\n", WritingOptions10::Replacing10, None)
            .unwrap();
        let AccessOutcome10::Queued10 { access_id: write_id, position, blocked_by } = write
        else {
            panic!("write should queue behind the reader");
        };
        assert_eq!(position, 1);
        assert_eq!(blocked_by, vec![first.access_id]);
        // A second reader is compatible with the first but
        // queues behind the writer: FIFO fairness.
        let second = coordinator
            .coordinated_read10(DOC, "reader-b", false)
            .unwrap();
        let AccessOutcome10::Queued10 { access_id: read_id, position, blocked_by } = second
        else {
            panic!("second reader should queue behind the writer");
        };
        assert_eq!(position, 2);
        assert_eq!(blocked_by, vec![first.access_id, write_id]);
        assert_eq!(coordinator.access_state10(read_id), AccessState10::Queued10 { position: 2 });

        // Ending the first read promotes the writer, which
        // executes, then the queued read observes v2.
        coordinator.end_access10(first.access_id).unwrap();
        assert_eq!(coordinator.access_state10(write_id), AccessState10::Completed10);
        assert_eq!(coordinator.access_state10(read_id), AccessState10::Completed10);
        let write_result = completed_result10(&coordinator, write_id);
        assert_eq!(write_result.version_after, 2);
        let read_result = completed_result10(&coordinator, read_id);
        assert_eq!(read_result.read_bytes.as_deref(), Some(b"v2\n".as_slice()));
        assert_eq!(read_result.version_after, 2);
    }

    #[test]
    fn coordinator_readers_share_and_writer_waits() {
        let mut coordinator = coordinator_with_presenters10();
        let a = coordinator
            .begin_access10(DOC, "a", AccessIntent10::Reading10 { without_changes: false })
            .unwrap();
        let b = coordinator
            .begin_access10(DOC, "b", AccessIntent10::Reading10 { without_changes: false })
            .unwrap();
        assert!(matches!(a, AccessOutcome10::Granted10(_)));
        assert!(matches!(b, AccessOutcome10::Granted10(_)));
        assert_eq!(coordinator.active_access_ids10(DOC).len(), 2);
        let w = coordinator
            .begin_access10(
                DOC,
                "w",
                AccessIntent10::Writing10 { options: WritingOptions10::Merging10 },
            )
            .unwrap();
        assert!(matches!(w, AccessOutcome10::Queued10 { .. }));
        coordinator.end_access10(a.access_id10()).unwrap();
        // One reader remains: the writer still waits.
        assert!(matches!(
            coordinator.access_state10(w.access_id10()),
            AccessState10::Queued10 { .. }
        ));
        coordinator.end_access10(b.access_id10()).unwrap();
        assert_eq!(coordinator.access_state10(w.access_id10()), AccessState10::Active10);
        let version = coordinator.write_under_access10(w.access_id10(), b"held\n").unwrap();
        assert_eq!(version, 2);
        let (bytes, _) = coordinator.read_under_access10(w.access_id10()).unwrap();
        assert_eq!(bytes, b"held\n");
        coordinator.end_access10(w.access_id10()).unwrap();
        assert_eq!(coordinator.document_snapshot10(DOC), Some((b"held\n".to_vec(), 2)));
    }

    #[test]
    fn coordinator_merge_and_replace_version_rules() {
        let mut coordinator = FileCoordinator10::new();
        coordinator.add_document10(DOC, b"a\nb\n").unwrap();
        coordinator
            .coordinated_write10(DOC, "w", b"a\nb\nc\n", WritingOptions10::Replacing10, Some(1))
            .unwrap();
        // Replacing against the stale base version 1 is
        // refused and changes nothing.
        let refused = coordinator.coordinated_write10(
            DOC,
            "w",
            b"a\nb\nd\n",
            WritingOptions10::Replacing10,
            Some(1),
        );
        assert_eq!(refused.unwrap_err().reason10(), "version-conflict");
        assert_eq!(coordinator.document_snapshot10(DOC), Some((b"a\nb\nc\n".to_vec(), 2)));
        // Merging against base 1 keeps c and adds d.
        let merged = coordinator
            .coordinated_write10(DOC, "w", b"a\nb\nd\n", WritingOptions10::Merging10, Some(1))
            .unwrap();
        let AccessOutcome10::Completed10(result) = merged else {
            panic!("merge should complete");
        };
        assert!(result.merged);
        assert_eq!(result.version_after, 3);
        assert_eq!(
            coordinator.document_snapshot10(DOC),
            Some((b"a\nb\nc\nd\n".to_vec(), 3))
        );
        // The merge helper itself: non-text falls back to
        // the incoming bytes.
        assert_eq!(merge_three_way10(&[0xff], &[0xfe], &[0x01]), vec![0x01]);
    }

    #[test]
    fn coordinator_move_carries_presenters_and_queue() {
        let mut coordinator = coordinator_with_presenters10();
        let held = coordinator
            .begin_access10(DOC, "holder", AccessIntent10::Reading10 { without_changes: false })
            .unwrap();
        let moved_url = "file:///Documents/renamed.txt";
        let queued_move = coordinator.coordinated_move10(DOC, "mover", moved_url).unwrap();
        assert!(matches!(queued_move, AccessOutcome10::Queued10 { .. }));
        let queued_read = coordinator.coordinated_read10(DOC, "reader", false).unwrap();
        assert!(matches!(queued_read, AccessOutcome10::Queued10 { .. }));

        coordinator.end_access10(held.access_id10()).unwrap();
        // The move executed and the queued read followed
        // the document to its new URL.
        let move_result = completed_result10(&coordinator, queued_move.access_id10());
        assert_eq!(move_result.moved_to.as_deref(), Some(moved_url));
        let read_result = completed_result10(&coordinator, queued_read.access_id10());
        assert_eq!(read_result.url, moved_url);
        assert_eq!(coordinator.document_urls10(), vec![moved_url]);
        assert_eq!(coordinator.presenters10(moved_url).len(), 2);
        let moves = coordinator
            .journal10()
            .iter()
            .filter(|e| matches!(e.event, CoordinationEvent10::DidMove10 { .. }))
            .count();
        assert_eq!(moves, 2);
        // Moving onto an existing document is refused.
        coordinator.add_document10("file:///Documents/other.txt", b"x").unwrap();
        let refused = coordinator.coordinated_move10(moved_url, "mover", "file:///Documents/other.txt");
        assert_eq!(refused.unwrap_err().reason10(), "move-target-exists");
    }

    #[test]
    fn coordinator_delete_notifies_and_fails_queue() {
        let mut coordinator = coordinator_with_presenters10();
        let held = coordinator
            .begin_access10(DOC, "holder", AccessIntent10::Reading10 { without_changes: false })
            .unwrap();
        let delete = coordinator.coordinated_delete10(DOC, "deleter").unwrap();
        assert!(matches!(delete, AccessOutcome10::Queued10 { .. }));
        let read = coordinator.coordinated_read10(DOC, "reader", false).unwrap();
        assert!(matches!(read, AccessOutcome10::Queued10 { .. }));

        coordinator.end_access10(held.access_id10()).unwrap();
        let delete_result = completed_result10(&coordinator, delete.access_id10());
        assert!(delete_result.deleted);
        assert_eq!(delete_result.version_after, 0);
        assert!(coordinator.document_urls10().is_empty());
        // The queued read failed as deleted.
        match coordinator.completed_access10(read.access_id10()) {
            Some(CompletedAccess10::Failed10(refusal)) => {
                assert_eq!(refusal.reason10(), "document-deleted");
            }
            other => panic!("queued read should fail: {other:?}"),
        }
        let deletes = coordinator
            .journal10()
            .iter()
            .filter(|e| matches!(e.event, CoordinationEvent10::DidDelete10 { .. }))
            .count();
        assert_eq!(deletes, 2);
    }

    #[test]
    fn coordinator_refusals_and_access_states() {
        let mut coordinator = coordinator_with_presenters10();
        assert_eq!(
            coordinator.add_document10(DOC, b"x").unwrap_err().reason10(),
            "document-exists"
        );
        assert_eq!(
            coordinator.register_presenter10(DOC, "editor").unwrap_err().reason10(),
            "duplicate-presenter"
        );
        assert_eq!(
            coordinator.coordinated_read10("file:///nope", "r", false).unwrap_err().reason10(),
            "unknown-document"
        );
        assert_eq!(
            coordinator.presenter_edit10(DOC, "ghost", b"x").unwrap_err().reason10(),
            "unknown-presenter"
        );
        assert_eq!(coordinator.end_access10(999).unwrap_err().reason10(), "unknown-access");
        let done = coordinator.coordinated_read10(DOC, "r", false).unwrap();
        assert_eq!(
            coordinator.end_access10(done.access_id10()).unwrap_err().reason10(),
            "access-not-active"
        );
        assert_eq!(coordinator.access_state10(999), AccessState10::Unknown10);
        // Explicit presenter save notifies the other
        // presenter and bumps the version once.
        coordinator.presenter_edit10(DOC, "editor", b"saved\n").unwrap();
        assert!(coordinator.save_presenter10(DOC, "editor").unwrap());
        assert!(!coordinator.save_presenter10(DOC, "editor").unwrap());
        assert_eq!(coordinator.document_version10(DOC), Some(2));
    }

    #[test]
    fn pasteboard_change_count_tracks_every_mutation() {
        let mut board = Pasteboard10::new10("general");
        assert_eq!(board.change_count10(), 0);
        let snapshot = board.change_count10();
        assert_eq!(
            board.set_string10("hello", PasteboardOptions10::new10()).unwrap(),
            1
        );
        assert!(board.changed_since10(snapshot));
        assert_eq!(board.string10(PasteboardScope10::Local10).as_deref(), Some("hello"));
        board
            .add_items10(
                &[PasteboardItem10::with_url10("https://example.com")],
                PasteboardOptions10::new10(),
            )
            .unwrap();
        assert_eq!(board.change_count10(), 2);
        assert_eq!(board.item_count10(PasteboardScope10::Local10), 2);
        assert!(board.has_strings10(PasteboardScope10::Local10));
        assert!(board.has_urls10(PasteboardScope10::Local10));
        assert_eq!(
            board.url10(PasteboardScope10::Local10).as_deref(),
            Some("https://example.com")
        );
        assert!(board.clear10());
        assert_eq!(board.change_count10(), 3);
        // Clearing an empty board is not a change.
        assert!(!board.clear10());
        assert_eq!(board.change_count10(), 3);
        assert_eq!(board.journal10().len(), 3);
    }

    #[test]
    fn pasteboard_expiration_removes_and_counts() {
        let mut board = Pasteboard10::new10("general");
        board
            .set_items10(
                &[
                    PasteboardItem10::with_text10("short"),
                    PasteboardItem10::with_text10("also-short"),
                ],
                PasteboardOptions10::expiring_at10(100),
            )
            .unwrap();
        board
            .add_items10(&[PasteboardItem10::with_text10("kept")], PasteboardOptions10::new10())
            .unwrap();
        assert_eq!(board.next_expiration10(), Some(100));
        assert_eq!(board.advance_time10(99).unwrap(), 0);
        assert_eq!(board.change_count10(), 2);
        // At the deadline the items expire; the removal
        // is itself a change.
        assert_eq!(board.advance_time10(100).unwrap(), 2);
        assert_eq!(board.change_count10(), 3);
        assert_eq!(board.item_count10(PasteboardScope10::Local10), 1);
        assert_eq!(board.string10(PasteboardScope10::Local10).as_deref(), Some("kept"));
        assert_eq!(board.next_expiration10(), None);
        assert_eq!(board.advance_time10(50).unwrap_err().reason10(), "clock-backwards");
    }

    #[test]
    fn pasteboard_local_only_hidden_from_remote() {
        let mut board = Pasteboard10::new10("general");
        board
            .set_items10(
                &[PasteboardItem10::with_text10("secret-ish")],
                PasteboardOptions10::local_only10(),
            )
            .unwrap();
        board
            .add_items10(
                &[PasteboardItem10::with_url10("https://example.com")],
                PasteboardOptions10::new10(),
            )
            .unwrap();
        assert_eq!(board.item_count10(PasteboardScope10::Local10), 2);
        assert_eq!(board.item_count10(PasteboardScope10::Remote10), 1);
        assert_eq!(board.string10(PasteboardScope10::Remote10), None);
        assert_eq!(
            board.url10(PasteboardScope10::Remote10).as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            board.types10(PasteboardScope10::Remote10),
            vec![PASTEBOARD_TYPE_URL10.to_string()]
        );
        assert!(board.contains_types10(
            PasteboardScope10::Local10,
            &[PASTEBOARD_TYPE_TEXT10, PASTEBOARD_TYPE_URL10]
        ));
    }

    #[test]
    fn pasteboard_validation_and_image_detection() {
        let mut board = Pasteboard10::new10("general");
        assert_eq!(
            board.set_items10(&[], PasteboardOptions10::new10()).unwrap_err().reason10(),
            "empty-items"
        );
        assert_eq!(
            board
                .set_items10(&[PasteboardItem10::new10(vec![])], PasteboardOptions10::new10())
                .unwrap_err()
                .reason10(),
            "empty-item"
        );
        let mut duplicate = PasteboardItem10::with_text10("a");
        duplicate.add_representation10(PASTEBOARD_TYPE_TEXT10, b"b");
        assert_eq!(
            board
                .set_items10(&[duplicate], PasteboardOptions10::new10())
                .unwrap_err()
                .reason10(),
            "duplicate-representation"
        );
        board.advance_time10(10).unwrap();
        assert_eq!(
            board
                .set_string10("x", PasteboardOptions10::expiring_at10(10))
                .unwrap_err()
                .reason10(),
            "expiration-in-past"
        );
        assert_eq!(
            board.set_url10("not-a-url", PasteboardOptions10::new10()).unwrap_err().reason10(),
            "invalid-url"
        );
        board
            .set_items10(
                &[PasteboardItem10::with_data10(PASTEBOARD_TYPE_PNG10, &[1, 2, 3])],
                PasteboardOptions10::new10(),
            )
            .unwrap();
        assert!(board.has_images10(PasteboardScope10::Local10));
        assert_eq!(
            board.data_for_type10(PasteboardScope10::Local10, PASTEBOARD_TYPE_PNG10),
            Some([1, 2, 3].as_slice())
        );
    }

    #[test]
    fn pasteboard_center_named_boards_are_independent() {
        let mut center = PasteboardCenter10::new();
        center.general10().set_string10("general text", PasteboardOptions10::new10()).unwrap();
        center
            .create_named10("com.example.drag")
            .unwrap()
            .set_items10(
                &[PasteboardItem10::with_text10("drag")],
                PasteboardOptions10::expiring_at10(50),
            )
            .unwrap();
        assert_eq!(center.pasteboard_names10(), vec!["general", "com.example.drag"]);
        assert_eq!(center.general_ref10().change_count10(), 1);
        assert_eq!(center.named_ref10("com.example.drag").unwrap().change_count10(), 1);
        assert_eq!(
            center.create_named10("com.example.drag").unwrap_err().reason10(),
            "duplicate-pasteboard"
        );
        assert_eq!(center.advance_time10(50).unwrap(), 1);
        assert_eq!(center.named_ref10("com.example.drag").unwrap().change_count10(), 2);
        assert_eq!(center.general_ref10().change_count10(), 1);
        assert_eq!(center.remove_named10("general").unwrap_err().reason10(), "cannot-remove-general");
        assert!(center.remove_named10("com.example.drag").unwrap());
        assert_eq!(center.remove_named10("com.example.drag").unwrap_err().reason10(), "unknown-pasteboard");
    }

    fn activity_center10() -> ActivityCenter10 {
        let mut center = ActivityCenter10::new();
        center
            .declare_type10(ActivityTypeSpec10::new10(
                "com.example.view-document",
                &["documentId"],
            ))
            .unwrap();
        center
    }

    #[test]
    fn activity_type_declaration_rules() {
        let mut center = ActivityCenter10::new();
        assert_eq!(
            center
                .declare_type10(ActivityTypeSpec10::new10("nodots", &[]))
                .unwrap_err()
                .reason10(),
            "invalid-activity-type"
        );
        center
            .declare_type10(ActivityTypeSpec10::new10("com.example.view-document", &["id"]))
            .unwrap();
        assert_eq!(
            center
                .declare_type10(ActivityTypeSpec10::new10("com.example.view-document", &[]))
                .unwrap_err()
                .reason10(),
            "duplicate-activity-type"
        );
        assert_eq!(
            center
                .declare_type10(ActivityTypeSpec10::new10("com.example.other", &["id", "id"]))
                .unwrap_err()
                .reason10(),
            "duplicate-required-key"
        );
        assert_eq!(center.declared_types10(), vec!["com.example.view-document"]);
    }

    #[test]
    fn activity_validation_reports_missing_and_empty_keys() {
        let mut center = activity_center10();
        let id = center.create_activity10("com.example.view-document").unwrap();
        let validation = center.validate10(&id).unwrap();
        assert!(!validation.handoff_eligible);
        assert!(validation.has_issue10("missing-required-key"));
        assert!(validation.has_issue10("missing-title-for-search"));
        center
            .set_user_info10(&id, "documentId", ActivityValue10::String10("  ".to_string()))
            .unwrap();
        let validation = center.validate10(&id).unwrap();
        assert!(validation.has_issue10("empty-required-value"));
        center.set_title10(&id, "Quarterly report").unwrap();
        center
            .set_user_info10(&id, "documentId", ActivityValue10::String10("doc-7".to_string()))
            .unwrap();
        let validation = center.validate10(&id).unwrap();
        assert!(validation.handoff_eligible, "issues: {:?}", validation.issues);
        assert!(validation.search_eligible);
        // Public indexing is off by default and the type
        // does not allow it.
        assert!(!validation.public_indexing_eligible);
        assert!(validation.has_issue10("public-indexing-not-allowed-by-type"));
    }

    #[test]
    fn activity_undeclared_type_and_flag_rules() {
        let mut center = activity_center10();
        let ghost = center.create_activity10("com.example.undeclared").unwrap();
        let validation = center.validate10(&ghost).unwrap();
        assert!(validation.has_issue10("undeclared-type"));
        assert!(!validation.handoff_eligible);
        assert_eq!(
            center.become_current10(&ghost).unwrap_err().reason10(),
            "not-handoff-eligible"
        );
        // Handoff flag off blocks handoff but not search.
        let id = center.create_activity10("com.example.view-document").unwrap();
        center.set_title10(&id, "Doc").unwrap();
        center
            .set_user_info10(&id, "documentId", ActivityValue10::String10("d1".to_string()))
            .unwrap();
        center.set_eligibility10(&id, false, true, false).unwrap();
        let validation = center.validate10(&id).unwrap();
        assert!(!validation.handoff_eligible);
        assert!(validation.search_eligible);
        // Public indexing without search is its own issue.
        center.set_eligibility10(&id, true, false, true).unwrap();
        let validation = center.validate10(&id).unwrap();
        assert!(validation.has_issue10("public-indexing-without-search"));
        assert!(!validation.public_indexing_eligible);
    }

    #[test]
    fn activity_become_current_replaces_and_expires() {
        let mut center = activity_center10();
        let first = center.create_activity10("com.example.view-document").unwrap();
        center.set_title10(&first, "First").unwrap();
        center
            .set_user_info10(&first, "documentId", ActivityValue10::String10("d1".to_string()))
            .unwrap();
        center.set_expiration10(&first, Some(100)).unwrap();
        center.become_current10(&first).unwrap();
        assert_eq!(center.current_activity10().unwrap().id, first);

        let second = center.create_activity10("com.example.view-document").unwrap();
        center.set_title10(&second, "Second").unwrap();
        center
            .set_user_info10(&second, "documentId", ActivityValue10::String10("d2".to_string()))
            .unwrap();
        center.become_current10(&second).unwrap();
        assert_eq!(center.current_activity10().unwrap().id, second);
        assert_eq!(center.activity10(&first).unwrap().state, ActivityState10::Resigned10);

        // The clock resigns an expired current activity.
        center.set_expiration10(&second, Some(50)).unwrap();
        assert!(center.advance_time10(49).unwrap().is_empty());
        assert_eq!(center.advance_time10(50).unwrap(), vec![second.clone()]);
        assert!(center.current_activity10().is_none());
        let validation = center.validate10(&second).unwrap();
        assert!(validation.has_issue10("expired"));
        assert_eq!(center.advance_time10(10).unwrap_err().reason10(), "clock-backwards");
    }

    #[test]
    fn activity_invalidate_is_terminal() {
        let mut center = activity_center10();
        let id = center.create_activity10("com.example.view-document").unwrap();
        center.set_title10(&id, "Doc").unwrap();
        center
            .set_user_info10(&id, "documentId", ActivityValue10::String10("d1".to_string()))
            .unwrap();
        center.become_current10(&id).unwrap();
        center.invalidate10(&id).unwrap();
        assert!(center.current_activity10().is_none());
        assert_eq!(center.become_current10(&id).unwrap_err().reason10(), "invalidated-activity");
        assert_eq!(
            center.set_title10(&id, "New").unwrap_err().reason10(),
            "invalidated-activity"
        );
        assert_eq!(center.invalidate10(&id).unwrap_err().reason10(), "invalidated-activity");
    }

    #[test]
    fn activity_continuation_across_centers() {
        let mut sender = activity_center10();
        let id = sender.create_activity10("com.example.view-document").unwrap();
        sender.set_title10(&id, "Report").unwrap();
        sender
            .set_user_info10(&id, "documentId", ActivityValue10::String10("doc-9".to_string()))
            .unwrap();
        sender.become_current10(&id).unwrap();
        let snapshot = sender.handoff_snapshot10(&id).unwrap();

        let mut receiver = activity_center10();
        let outcome = receiver.continue_activity10(&snapshot).unwrap();
        assert_eq!(outcome.via, ContinuationVia10::Handoff10);
        assert_eq!(
            outcome.user_info_value10("documentId").and_then(|v| v.as_str10()),
            Some("doc-9")
        );

        // A center that does not declare the type refuses.
        let mut stranger = ActivityCenter10::new();
        assert_eq!(
            stranger.continue_activity10(&snapshot).unwrap_err().reason10(),
            "unsupported-type"
        );
        // A snapshot missing the required key refuses.
        let mut broken = snapshot.clone();
        broken.user_info.clear();
        assert_eq!(
            receiver.continue_activity10(&broken).unwrap_err().reason10(),
            "missing-required-key"
        );
        // An expired snapshot refuses.
        let mut stale = snapshot.clone();
        stale.expiration = Some(10);
        receiver.advance_time10(10).unwrap();
        assert_eq!(
            receiver.continue_activity10(&stale).unwrap_err().reason10(),
            "expired-activity"
        );
    }

    #[test]
    fn activity_webpage_url_continues_as_universal_link() {
        let mut sender = activity_center10();
        let id = sender.create_activity10("com.example.view-document").unwrap();
        sender.set_title10(&id, "Report").unwrap();
        sender
            .set_user_info10(&id, "documentId", ActivityValue10::String10("doc-3".to_string()))
            .unwrap();
        // Plain HTTP blocks handoff eligibility.
        sender.set_webpage_url10(&id, "http://example.com/doc/3").unwrap();
        let validation = sender.validate10(&id).unwrap();
        assert!(validation.has_issue10("webpage-url-not-https"));
        assert!(!validation.handoff_eligible);
        sender.set_webpage_url10(&id, "https://example.com/doc/3").unwrap();
        assert!(sender.validate10(&id).unwrap().handoff_eligible);
        let snapshot = sender.handoff_snapshot10(&id).unwrap();
        let mut receiver = activity_center10();
        let outcome = receiver.continue_activity10(&snapshot).unwrap();
        assert_eq!(outcome.via, ContinuationVia10::UniversalLink10);
        assert_eq!(outcome.webpage_url.as_deref(), Some("https://example.com/doc/3"));
    }

    #[test]
    fn uti_conformance_walks_the_hierarchy() {
        assert!(uti_conforms10("public.png", "public.image"));
        assert!(uti_conforms10("public.png", "public.data"));
        assert!(uti_conforms10("public.utf8-plain-text", "public.text"));
        assert!(uti_conforms10("public.file-url", "public.url"));
        assert!(uti_conforms10("public.mpeg-4", "public.movie"));
        assert!(uti_conforms10("public.image", "public.image"));
        assert!(!uti_conforms10("public.image", "public.movie"));
        assert!(!uti_conforms10("public.url", "public.file-url"));
        assert!(!uti_conforms10("com.example.custom", "public.data"));
        assert!(uti_conforms10("com.example.custom", "com.example.custom"));
    }

    #[test]
    fn extension_supports_rule_counts_and_categories() {
        let rule = SupportsRule10::new10().with_text10().with_max_images10(2);
        let image_context = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.png"]),
        ]));
        let decision = evaluate_supports_rule10(&rule, &image_context);
        assert!(decision.activated, "checks: {:?}", decision.checks);
        assert_eq!(decision.counts.images, 1);

        // Three images exceed the max of two.
        let many = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.png"]),
            Attachment10::new10(&["public.jpeg"]),
            Attachment10::new10(&["public.heic"]),
        ]));
        let decision = evaluate_supports_rule10(&rule, &many);
        assert!(!decision.activated);
        assert!(decision.failed_checks10().iter().any(|c| c.name == "image<=2"));

        // A movie is an unsupported category and blocks
        // activation even beside a supported image.
        let movie = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.png"]),
            Attachment10::new10(&["public.mpeg-4"]),
        ]));
        let decision = evaluate_supports_rule10(&rule, &movie);
        assert!(!decision.activated);
        assert!(decision
            .failed_checks10()
            .iter()
            .any(|c| c.name == "unsupported-category:movie"));

        // Text alone activates a text-supporting rule.
        let text = ActivationContext10::single10(ExtensionItem10::with_text10("hello"));
        assert!(evaluate_supports_rule10(&rule, &text).activated);
        // An empty context activates nothing.
        let decision = evaluate_supports_rule10(&rule, &ActivationContext10::empty10());
        assert!(!decision.activated);
        assert!(decision
            .failed_checks10()
            .iter()
            .any(|c| c.name == "has-supported-content"));
    }

    #[test]
    fn extension_attachment_range_and_url_classification() {
        let rule = SupportsRule10::new10()
            .with_max_web_urls10(1)
            .with_max_files10(3)
            .with_attachment_range10(Some(1), Some(2));
        // A file URL counts as a file, not a web URL.
        let file_context = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.file-url", "public.url"]),
        ]));
        let counts = activation_counts10(&file_context);
        assert_eq!(counts.files, 1);
        assert_eq!(counts.web_urls, 0);
        assert!(evaluate_supports_rule10(&rule, &file_context).activated);

        let web_context = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.url"]),
            Attachment10::new10(&["public.url"]),
        ]));
        let decision = evaluate_supports_rule10(&rule, &web_context);
        assert!(!decision.activated);
        assert!(decision.failed_checks10().iter().any(|c| c.name == "web-url<=1"));

        // Three files break the total attachment max.
        let three = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["com.adobe.pdf"]),
            Attachment10::new10(&["public.archive"]),
            Attachment10::new10(&["com.example.custom"]),
        ]));
        let decision = evaluate_supports_rule10(&rule, &three);
        assert!(!decision.activated);
        assert!(decision.failed_checks10().iter().any(|c| c.name == "attachments<=2"));
    }

    #[test]
    fn extension_predicate_subquery_evaluation() {
        let predicate = "SUBQUERY(extensionItems, $extensionItem, \
            SUBQUERY($extensionItem.attachments, $attachment, \
            ANY $attachment.registeredTypeIdentifiers UTI-CONFORMS-TO \"public.image\")\
            .@count >= 1).@count >= 1";
        let expr = parse_activation_predicate10(predicate).unwrap();
        let image = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.heic"]),
        ]));
        assert!(evaluate_predicate10(&expr, &image));
        let text_only = ActivationContext10::single10(ExtensionItem10::with_text10("hi"));
        assert!(!evaluate_predicate10(&expr, &text_only));

        // Two images required in one item.
        let two = "SUBQUERY(extensionItems, $extensionItem, \
            SUBQUERY($extensionItem.attachments, $attachment, \
            ANY $attachment.registeredTypeIdentifiers UTI-CONFORMS-TO \"public.image\")\
            .@count >= 2).@count == 1";
        let expr = parse_activation_predicate10(two).unwrap();
        assert!(!evaluate_predicate10(&expr, &image));
        let pair = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.png"]),
            Attachment10::new10(&["public.jpeg"]),
        ]));
        assert!(evaluate_predicate10(&expr, &pair));
        // Exact-type matching does not conform.
        let exact = "SUBQUERY(extensionItems, $extensionItem, \
            SUBQUERY($extensionItem.attachments, $attachment, \
            ANY $attachment.registeredTypeIdentifiers == \"public.png\")\
            .@count >= 1).@count >= 1";
        let expr = parse_activation_predicate10(exact).unwrap();
        assert!(!evaluate_predicate10(&expr, &image));
        assert!(evaluate_predicate10(&expr, &pair));
    }

    #[test]
    fn extension_predicate_logic_and_parse_errors() {
        let combined = "SUBQUERY(extensionItems, $extensionItem, \
            $extensionItem.attributedContentText != nil).@count >= 1 AND \
            SUBQUERY(extensionItems, $extensionItem, \
            SUBQUERY($extensionItem.attachments, $attachment, \
            ANY $attachment.registeredTypeIdentifiers UTI-CONFORMS-TO \"public.url\")\
            .@count >= 1).@count >= 1";
        let expr = parse_activation_predicate10(combined).unwrap();
        let mut item = ExtensionItem10::with_text10("see this");
        item.add_attachment10(Attachment10::new10(&["public.url"]));
        assert!(evaluate_predicate10(&expr, &ActivationContext10::single10(item)));
        let text_only = ActivationContext10::single10(ExtensionItem10::with_text10("see this"));
        assert!(!evaluate_predicate10(&expr, &text_only));

        let either = "TRUEPREDICATE OR FALSEPREDICATE";
        assert!(evaluate_predicate10(
            &parse_activation_predicate10(either).unwrap(),
            &ActivationContext10::empty10()
        ));
        let negated = "NOT FALSEPREDICATE";
        assert!(evaluate_predicate10(
            &parse_activation_predicate10(negated).unwrap(),
            &ActivationContext10::empty10()
        ));
        for bad in [
            "SUBQUERY(extensionItems, $extensionItem, $extensionItem.attachments)",
            "SUBQUERY(items, $x, $x.attributedContentText != nil).@count >= 1",
            "TRUEPREDICATE AND",
            "SUBQUERY(extensionItems, $extensionItem, SUBQUERY($extensionItem.attachments, $a, ANY $a.registeredTypeIdentifiers UTI-CONFORMS-TO \"\").@count >= 1).@count >= 1",
            "nonsense",
        ] {
            assert_eq!(
                parse_activation_predicate10(bad).unwrap_err().reason10(),
                "predicate-parse",
                "predicate: {bad}"
            );
        }
    }

    #[test]
    fn extension_registry_activation_per_point() {
        let mut registry = ExtensionRegistry10::new();
        registry
            .register_extension10(
                "com.example.photo-share",
                EXTENSION_POINT_SHARE10,
                ActivationRule10::Supports10(
                    SupportsRule10::new10().with_max_images10(5).with_text10(),
                ),
            )
            .unwrap();
        registry
            .register_extension10(
                "com.example.link-saver",
                EXTENSION_POINT_SHARE10,
                ActivationRule10::Predicate10(
                    "SUBQUERY(extensionItems, $extensionItem, \
                     SUBQUERY($extensionItem.attachments, $attachment, \
                     ANY $attachment.registeredTypeIdentifiers UTI-CONFORMS-TO \"public.url\")\
                     .@count >= 1).@count >= 1"
                        .to_string(),
                ),
            )
            .unwrap();
        registry
            .register_extension10(
                "com.example.photo-editor",
                EXTENSION_POINT_PHOTO_EDITING10,
                ActivationRule10::Supports10(SupportsRule10::new10().with_max_images10(1)),
            )
            .unwrap();
        assert_eq!(
            registry
                .register_extension10(
                    "com.example.photo-share",
                    EXTENSION_POINT_SHARE10,
                    ActivationRule10::Always10,
                )
                .unwrap_err()
                .reason10(),
            "duplicate-extension"
        );
        assert_eq!(
            registry
                .register_extension10(
                    "com.example.bad-range",
                    EXTENSION_POINT_SHARE10,
                    ActivationRule10::Supports10(
                        SupportsRule10::new10().with_attachment_range10(Some(3), Some(1)),
                    ),
                )
                .unwrap_err()
                .reason10(),
            "invalid-rule"
        );
        assert_eq!(
            registry
                .register_extension10("nodots", EXTENSION_POINT_SHARE10, ActivationRule10::Always10)
                .unwrap_err()
                .reason10(),
            "invalid-extension-id"
        );

        let photo = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.png"]),
        ]));
        assert_eq!(
            registry.activated_extensions10(EXTENSION_POINT_SHARE10, &photo),
            vec!["com.example.photo-share"]
        );
        assert_eq!(
            registry.activated_extensions10(EXTENSION_POINT_PHOTO_EDITING10, &photo),
            vec!["com.example.photo-editor"]
        );
        let link = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&["public.url"]),
        ]));
        assert_eq!(
            registry.activated_extensions10(EXTENSION_POINT_SHARE10, &link),
            vec!["com.example.link-saver"]
        );
        let decisions = registry.evaluate_all10(EXTENSION_POINT_SHARE10, &link);
        assert_eq!(decisions.len(), 2);
        assert_eq!(
            registry.evaluate10("com.example.ghost", &link).unwrap_err().reason10(),
            "unknown-extension"
        );
        assert_eq!(
            registry.extension_points10(),
            vec![EXTENSION_POINT_SHARE10, EXTENSION_POINT_PHOTO_EDITING10]
        );
    }

    #[test]
    fn handoff_document_read_and_share_activation() {
        // One flow across all four models: an activity
        // hands a document reference to another center,
        // the receiving side reads the document under
        // coordination, and a share extension activates
        // for the document's image attachment while the
        // pasteboard carries it with an expiration.
        let mut coordinator = coordinator_with_presenters10();
        coordinator.presenter_edit10(DOC, "editor", b"final draft\n").unwrap();

        let mut sender = activity_center10();
        let activity = sender.create_activity10("com.example.view-document").unwrap();
        sender.set_title10(&activity, "Note").unwrap();
        sender
            .set_user_info10(
                &activity,
                "documentId",
                ActivityValue10::String10(DOC.to_string()),
            )
            .unwrap();
        sender.become_current10(&activity).unwrap();
        let snapshot = sender.handoff_snapshot10(&activity).unwrap();

        let mut receiver = activity_center10();
        let outcome = receiver.continue_activity10(&snapshot).unwrap();
        let continued_url = outcome
            .user_info_value10("documentId")
            .and_then(|v| v.as_str10())
            .unwrap()
            .to_string();
        let read = coordinator.coordinated_read10(&continued_url, "receiver", false).unwrap();
        let AccessOutcome10::Completed10(result) = read else {
            panic!("coordinated read should complete");
        };
        assert_eq!(result.read_bytes.as_deref(), Some(b"final draft\n".as_slice()));

        let mut board = Pasteboard10::new10("general");
        board
            .set_items10(
                &[PasteboardItem10::with_data10(PASTEBOARD_TYPE_PNG10, &[9, 9])],
                PasteboardOptions10::expiring_at10(30),
            )
            .unwrap();
        let mut registry = ExtensionRegistry10::new();
        registry
            .register_extension10(
                "com.example.photo-share",
                EXTENSION_POINT_SHARE10,
                ActivationRule10::Supports10(SupportsRule10::new10().with_max_images10(1)),
            )
            .unwrap();
        let context = ActivationContext10::single10(ExtensionItem10::new10(vec![
            Attachment10::new10(&[PASTEBOARD_TYPE_PNG10]),
        ]));
        assert_eq!(
            registry.activated_extensions10(EXTENSION_POINT_SHARE10, &context),
            vec!["com.example.photo-share"]
        );
        assert_eq!(board.advance_time10(30).unwrap(), 1);
        assert!(!board.has_images10(PasteboardScope10::Local10));
    }
}
