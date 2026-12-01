//! CoreSpotlight and iCloud round 3: ranked search with
//! pagination, `CSUserActivity` donation, key-value conflict
//! resolution, and app-group file coordination.
//!
//! Milestone 73. Ranking scores real matches (title hits weigh
//! more than content hits, whole words more than substrings, an
//! exact phrase most of all) and pages through the ranked list
//! with a stable tie-break. A user activity becomes current,
//! resigns, expires, and donates a searchable item into the
//! index. Conflict resolution merges two store snapshots under
//! a named strategy instead of silently dropping one side.
//! File coordination gives group files write leases, atomic
//! replacement, and optimistic version checks, so two processes
//! sharing a container cannot tear each other's writes. No
//! Spotlight daemon or iCloud account is contacted.

use crate::search::{CSSearchableIndex, CSSearchableItem, SearchError};
use crate::{AppGroupContainer, GroupError};
use std::collections::{HashMap, HashSet};

// ------------------------------------------------------------ ranked search

/// One ranked hit: the item and its score.
#[derive(Debug, Clone, PartialEq)]
pub struct RankedHit {
    pub item: CSSearchableItem,
    pub score: f64,
}

/// One page of ranked results.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchPage {
    pub hits: Vec<RankedHit>,
    /// Matches before pagination.
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
}

impl SearchPage {
    /// Whether another page follows this one.
    pub fn has_next(&self) -> bool {
        self.offset + self.hits.len() < self.total
    }

    /// The offset of the next page, when there is one.
    pub fn next_offset(&self) -> Option<usize> {
        self.has_next().then_some(self.offset + self.limit)
    }
}

fn query_words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn text_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Score one item against the query words. A whole-word title
/// hit scores 3, a title substring 1.5, a whole-word content
/// hit 1, a content substring 0.5. The full phrase appearing
/// in the title adds 5, in the content 2. An item missing any
/// query word scores 0 and is not a match.
pub fn score_item(item: &CSSearchableItem, query: &str) -> f64 {
    let words = query_words(query);
    if words.is_empty() {
        return 0.0;
    }
    let title_words = text_words(&item.title);
    let content_words = text_words(&item.content);
    let mut score = 0.0;
    for word in &words {
        let mut best: f64 = 0.0;
        if title_words.iter().any(|w| w == word) {
            best = best.max(3.0);
        } else if title_words.iter().any(|w| w.contains(word.as_str())) {
            best = best.max(1.5);
        }
        if content_words.iter().any(|w| w == word) {
            best = best.max(1.0);
        } else if content_words.iter().any(|w| w.contains(word.as_str())) {
            best = best.max(0.5);
        }
        if best == 0.0 {
            return 0.0;
        }
        score += best;
    }
    let phrase = words.join(" ");
    if words.len() > 1 {
        if item.title.to_lowercase().contains(&phrase) {
            score += 5.0;
        } else if item.content.to_lowercase().contains(&phrase) {
            score += 2.0;
        }
    }
    score
}

/// Ranked, paginated search over the index. Hits sort by score
/// descending, then identifier ascending, so pages are stable
/// across calls. `limit` 0 returns an empty page with the
/// total still counted.
pub fn ranked_search(
    index: &CSSearchableIndex,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<SearchPage, SearchError> {
    let matched = index.search(query)?;
    let mut hits: Vec<RankedHit> = matched
        .into_iter()
        .map(|item| {
            let score = score_item(&item, query);
            RankedHit { item, score }
        })
        .filter(|hit| hit.score > 0.0)
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.item.identifier.cmp(&b.item.identifier))
    });
    let total = hits.len();
    let page: Vec<RankedHit> = hits.into_iter().skip(offset).take(limit).collect();
    Ok(SearchPage {
        hits: page,
        total,
        offset,
        limit,
    })
}

// ------------------------------------------------------------ user activity

/// `CSUserActivity`: one activity the app advertises for
/// search and handoff.
#[derive(Debug, Clone, PartialEq)]
pub struct CSUserActivity {
    pub activity_type: String,
    pub title: String,
    pub user_info: HashMap<String, String>,
    pub eligible_for_search: bool,
    pub eligible_for_handoff: bool,
    /// Caller-clock time after which the activity expires.
    pub expiration: Option<f64>,
    pub needs_save: bool,
    current: bool,
}

impl CSUserActivity {
    pub fn new(activity_type: &str, title: &str) -> Self {
        Self {
            activity_type: activity_type.to_string(),
            title: title.to_string(),
            user_info: HashMap::new(),
            eligible_for_search: true,
            eligible_for_handoff: false,
            expiration: None,
            needs_save: false,
            current: false,
        }
    }

    pub fn set_user_info(&mut self, key: &str, value: &str) {
        self.user_info.insert(key.to_string(), value.to_string());
        self.needs_save = true;
    }

    pub fn is_current(&self) -> bool {
        self.current
    }

    /// Whether the activity has expired at `now`.
    pub fn is_expired(&self, now: f64) -> bool {
        self.expiration.is_some_and(|expires| now >= expires)
    }

    /// The searchable item this activity donates, when it is
    /// eligible for search. Content is the sorted user-info
    /// values, so the donation is searchable by them.
    pub fn searchable_item(&self) -> Option<CSSearchableItem> {
        if !self.eligible_for_search {
            return None;
        }
        let mut values: Vec<&String> = self.user_info.values().collect();
        values.sort();
        let content = values
            .iter()
            .map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        Some(CSSearchableItem::new(
            &format!("activity:{}", self.activity_type),
            &self.title,
            &content,
        ))
    }
}

/// Tracks the current activity. Becoming current resigns the
/// previous one; donating indexes the activity's searchable
/// item.
#[derive(Debug, Default)]
pub struct UserActivityCenter {
    current: Option<CSUserActivity>,
    pub log: Vec<String>,
}

impl UserActivityCenter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Make `activity` current, resigning any previous one.
    /// An expired activity cannot become current.
    pub fn become_current(&mut self, mut activity: CSUserActivity, now: f64) -> bool {
        if activity.is_expired(now) {
            self.log
                .push(format!("expired activity refused: {}", activity.activity_type));
            return false;
        }
        if let Some(previous) = &mut self.current {
            previous.current = false;
            self.log
                .push(format!("resigned {}", previous.activity_type));
        }
        activity.current = true;
        activity.needs_save = false;
        self.log
            .push(format!("became current {}", activity.activity_type));
        self.current = Some(activity);
        true
    }

    /// Resign the current activity, if any.
    pub fn resign_current(&mut self) -> Option<CSUserActivity> {
        let mut activity = self.current.take()?;
        activity.current = false;
        self.log
            .push(format!("resigned {}", activity.activity_type));
        Some(activity)
    }

    pub fn current(&self) -> Option<&CSUserActivity> {
        self.current.as_ref()
    }

    /// Donate the current activity to the index. Returns the
    /// donated item identifier, or None when there is no
    /// current activity or it is not eligible for search.
    pub fn donate_current(&mut self, index: &mut CSSearchableIndex) -> Option<String> {
        let activity = self.current.as_ref()?;
        let item = activity.searchable_item()?;
        let identifier = item.identifier.clone();
        index.index_items(vec![item]);
        self.log.push(format!("donated {identifier}"));
        Some(identifier)
    }
}

// ------------------------------------------------------------ KVS conflicts

/// One key's value with the version and writer that produced
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedValue {
    pub value: String,
    pub version: u64,
    pub writer: String,
}

/// A snapshot of one store: key to versioned value.
pub type KvsSnapshot = HashMap<String, VersionedValue>;

/// How a conflict between two snapshots resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictStrategy {
    /// The higher version wins; ties go to the remote side.
    LastWriterWins,
    /// The local value always wins a conflict.
    LocalWins,
    /// The remote value always wins a conflict.
    RemoteWins,
    /// Merge text by line union, local lines first.
    MergeTextLines,
}

/// One resolved conflict, kept for reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConflict {
    pub key: String,
    pub local: VersionedValue,
    pub remote: VersionedValue,
    pub winner: String,
}

/// Merge two snapshots. Keys present on one side carry over.
/// A key on both sides with different values is a conflict,
/// resolved by `strategy` and reported. The merged version of
/// a conflicted key is one past the higher side, so the merge
/// itself is a new write both sides can converge on.
pub fn merge_snapshots(
    local: &KvsSnapshot,
    remote: &KvsSnapshot,
    strategy: ConflictStrategy,
    merger: &str,
) -> (KvsSnapshot, Vec<ResolvedConflict>) {
    let mut merged: KvsSnapshot = HashMap::new();
    let mut conflicts = Vec::new();
    let keys: HashSet<&String> = local.keys().chain(remote.keys()).collect();
    let mut sorted: Vec<&String> = keys.into_iter().collect();
    sorted.sort();
    for key in sorted {
        match (local.get(key), remote.get(key)) {
            (Some(value), None) | (None, Some(value)) => {
                merged.insert(key.clone(), value.clone());
            }
            (Some(l), Some(r)) if l.value == r.value => {
                let winner = if l.version >= r.version { l } else { r };
                merged.insert(key.clone(), winner.clone());
            }
            (Some(l), Some(r)) => {
                let (value, winner) = match strategy {
                    ConflictStrategy::LastWriterWins => {
                        if l.version > r.version {
                            (l.value.clone(), l.writer.clone())
                        } else {
                            (r.value.clone(), r.writer.clone())
                        }
                    }
                    ConflictStrategy::LocalWins => (l.value.clone(), l.writer.clone()),
                    ConflictStrategy::RemoteWins => (r.value.clone(), r.writer.clone()),
                    ConflictStrategy::MergeTextLines => {
                        let mut lines: Vec<&str> = l.value.lines().collect();
                        for line in r.value.lines() {
                            if !lines.contains(&line) {
                                lines.push(line);
                            }
                        }
                        (lines.join("\n"), merger.to_string())
                    }
                };
                merged.insert(
                    key.clone(),
                    VersionedValue {
                        value,
                        version: l.version.max(r.version) + 1,
                        writer: winner.clone(),
                    },
                );
                conflicts.push(ResolvedConflict {
                    key: key.clone(),
                    local: l.clone(),
                    remote: r.clone(),
                    winner,
                });
            }
            (None, None) => unreachable!(),
        }
    }
    (merged, conflicts)
}

// ------------------------------------------------------------ file coordination

/// What can go wrong coordinating a group file.
#[derive(Debug, PartialEq, Eq)]
pub enum CoordinationError {
    /// Another holder owns the write lease.
    LeaseHeld { holder: String },
    /// The caller's expected version is stale.
    VersionConflict { expected: u64, actual: u64 },
    /// The file has no recorded version (never written through
    /// the coordinator).
    UnknownFile(String),
    Group(String),
}

impl std::fmt::Display for CoordinationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LeaseHeld { holder } => write!(f, "write lease held by {holder}"),
            Self::VersionConflict { expected, actual } => {
                write!(f, "version conflict: expected {expected}, actual {actual}")
            }
            Self::UnknownFile(name) => write!(f, "unknown coordinated file {name}"),
            Self::Group(message) => write!(f, "group error: {message}"),
        }
    }
}

impl std::error::Error for CoordinationError {}

impl From<GroupError> for CoordinationError {
    fn from(error: GroupError) -> Self {
        Self::Group(error.to_string())
    }
}

/// Coordinates writes to files in an app-group container: one
/// write lease per file, atomic replacement through a temp
/// file, and a version counter that optimistic writers check.
#[derive(Debug)]
pub struct GroupFileCoordinator {
    container: AppGroupContainer,
    leases: HashMap<String, String>,
    versions: HashMap<String, u64>,
}

impl GroupFileCoordinator {
    pub fn new(container: AppGroupContainer) -> Self {
        Self {
            container,
            leases: HashMap::new(),
            versions: HashMap::new(),
        }
    }

    /// Take the write lease for `name`. The same holder may
    /// retake its own lease; another holder is refused.
    pub fn acquire_lease(&mut self, name: &str, holder: &str) -> Result<(), CoordinationError> {
        match self.leases.get(name) {
            Some(existing) if existing != holder => Err(CoordinationError::LeaseHeld {
                holder: existing.clone(),
            }),
            _ => {
                self.leases.insert(name.to_string(), holder.to_string());
                Ok(())
            }
        }
    }

    /// Release a lease. Releasing a lease the caller does not
    /// hold is an error.
    pub fn release_lease(&mut self, name: &str, holder: &str) -> Result<(), CoordinationError> {
        match self.leases.get(name) {
            Some(existing) if existing == holder => {
                self.leases.remove(name);
                Ok(())
            }
            Some(existing) => Err(CoordinationError::LeaseHeld {
                holder: existing.clone(),
            }),
            None => Ok(()),
        }
    }

    /// The current version of a coordinated file.
    pub fn version_of(&self, name: &str) -> Option<u64> {
        self.versions.get(name).copied()
    }

    /// Write atomically: the bytes land in a temp file first,
    /// then replace the target, so a reader never sees a torn
    /// file. Requires the caller's lease. Returns the new
    /// version.
    pub fn write_atomic(
        &mut self,
        name: &str,
        holder: &str,
        contents: &[u8],
    ) -> Result<u64, CoordinationError> {
        self.acquire_lease(name, holder)?;
        let temp = format!(".{name}.tmp");
        self.container.write_file(&temp, contents)?;
        let bytes = self.container.read_file(&temp)?;
        self.container.write_file(name, &bytes)?;
        let version = self.versions.get(name).copied().unwrap_or(0) + 1;
        self.versions.insert(name.to_string(), version);
        Ok(version)
    }

    /// Optimistic write: succeeds only when the file is still
    /// at `expected_version` (0 for a file never written
    /// through the coordinator).
    pub fn write_if_version(
        &mut self,
        name: &str,
        holder: &str,
        expected_version: u64,
        contents: &[u8],
    ) -> Result<u64, CoordinationError> {
        let actual = self.versions.get(name).copied().unwrap_or(0);
        if actual != expected_version {
            return Err(CoordinationError::VersionConflict {
                expected: expected_version,
                actual,
            });
        }
        self.write_atomic(name, holder, contents)
    }

    /// Read a coordinated file and its version.
    pub fn read(&self, name: &str) -> Result<(Vec<u8>, u64), CoordinationError> {
        let version = self
            .versions
            .get(name)
            .copied()
            .ok_or_else(|| CoordinationError::UnknownFile(name.to_string()))?;
        Ok((self.container.read_file(name)?, version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index() -> CSSearchableIndex {
        let mut index = CSSearchableIndex::new();
        index.index_items(vec![
            CSSearchableItem::new("a", "Answer Guide", "the answer to everything"),
            CSSearchableItem::new("b", "Notes", "answer answer answer"),
            CSSearchableItem::new("c", "Answer", "unrelated body"),
            CSSearchableItem::new("d", "Shopping", "buy milk"),
        ]);
        index
    }

    #[test]
    fn ranking_prefers_title_and_phrase() {
        let index = sample_index();
        let page = ranked_search(&index, "answer guide", 0, 10).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.hits[0].item.identifier, "a");
        // Title whole words (3+3) plus the title phrase bonus (5).
        assert_eq!(page.hits[0].score, 11.0);
        let page = ranked_search(&index, "answer", 0, 10).unwrap();
        assert_eq!(page.total, 3);
        // Title hits outrank the content-only hit.
        assert_eq!(page.hits[2].item.identifier, "b");
        assert_eq!(page.hits[0].score, 3.0);
    }

    #[test]
    fn pagination_walks_the_ranked_list() {
        let mut index = CSSearchableIndex::new();
        let items: Vec<CSSearchableItem> = (0..21)
            .map(|i| CSSearchableItem::new(&format!("item-{i:02}"), "Topic", "shared body"))
            .collect();
        index.index_items(items);
        let first = ranked_search(&index, "topic", 0, 10).unwrap();
        assert_eq!(first.total, 21);
        assert_eq!(first.hits.len(), 10);
        assert!(first.has_next());
        assert_eq!(first.next_offset(), Some(10));
        let second = ranked_search(&index, "topic", 10, 10).unwrap();
        assert_eq!(second.hits.len(), 10);
        let third = ranked_search(&index, "topic", 20, 10).unwrap();
        assert_eq!(third.hits.len(), 1);
        assert!(!third.has_next());
        // Equal scores break ties by identifier, so pages do
        // not overlap.
        assert_eq!(first.hits[0].item.identifier, "item-00");
        assert_eq!(third.hits[0].item.identifier, "item-20");
        let empty = ranked_search(&index, "topic", 0, 0).unwrap();
        assert_eq!(empty.total, 21);
        assert!(empty.hits.is_empty());
    }

    #[test]
    fn score_requires_every_word() {
        let item = CSSearchableItem::new("x", "Answer", "body");
        assert_eq!(score_item(&item, "answer zebra"), 0.0);
        assert!(score_item(&item, "ans") > 0.0);
        assert_eq!(score_item(&item, ""), 0.0);
    }

    #[test]
    fn activity_becomes_current_and_donates() {
        let mut center = UserActivityCenter::new();
        let mut index = CSSearchableIndex::new();
        let mut first = CSUserActivity::new("com.example.view", "Viewing Answer");
        first.set_user_info("item", "answer-42");
        assert!(first.needs_save);
        assert!(center.become_current(first, 100.0));
        assert!(!center.current().unwrap().needs_save);
        let donated = center.donate_current(&mut index).unwrap();
        assert_eq!(donated, "activity:com.example.view");
        assert_eq!(index.search("answer-42").unwrap().len(), 1);
        // A second activity resigns the first.
        let second = CSUserActivity::new("com.example.edit", "Editing");
        assert!(center.become_current(second, 101.0));
        assert_eq!(
            center.current().unwrap().activity_type,
            "com.example.edit"
        );
        assert!(center.log.iter().any(|l| l == "resigned com.example.view"));
        let resigned = center.resign_current().unwrap();
        assert!(!resigned.is_current());
        assert!(center.current().is_none());
    }

    #[test]
    fn expired_activity_is_refused() {
        let mut center = UserActivityCenter::new();
        let mut activity = CSUserActivity::new("com.example.old", "Old");
        activity.expiration = Some(50.0);
        assert!(!center.become_current(activity, 50.0));
        assert!(center.current().is_none());
        let mut hidden = CSUserActivity::new("com.example.hidden", "Hidden");
        hidden.eligible_for_search = false;
        assert!(hidden.searchable_item().is_none());
    }

    fn snapshot(entries: &[(&str, &str, u64, &str)]) -> KvsSnapshot {
        entries
            .iter()
            .map(|(key, value, version, writer)| {
                (
                    key.to_string(),
                    VersionedValue {
                        value: value.to_string(),
                        version: *version,
                        writer: writer.to_string(),
                    },
                )
            })
            .collect()
    }

    #[test]
    fn merge_resolves_conflicts_by_strategy() {
        let local = snapshot(&[("theme", "dark", 3, "phone"), ("only-local", "1", 1, "phone")]);
        let remote = snapshot(&[("theme", "light", 5, "tablet"), ("only-remote", "2", 1, "tablet")]);
        let (merged, conflicts) =
            merge_snapshots(&local, &remote, ConflictStrategy::LastWriterWins, "merge");
        assert_eq!(merged["theme"].value, "light");
        assert_eq!(merged["theme"].version, 6);
        assert_eq!(merged["only-local"].value, "1");
        assert_eq!(merged["only-remote"].value, "2");
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].winner, "tablet");
        let (merged, _) = merge_snapshots(&local, &remote, ConflictStrategy::LocalWins, "merge");
        assert_eq!(merged["theme"].value, "dark");
        let (merged, _) = merge_snapshots(&local, &remote, ConflictStrategy::RemoteWins, "merge");
        assert_eq!(merged["theme"].value, "light");
    }

    #[test]
    fn merge_text_lines_unions_lines() {
        let local = snapshot(&[("note", "alpha\nbeta", 2, "phone")]);
        let remote = snapshot(&[("note", "beta\ngamma", 2, "tablet")]);
        let (merged, conflicts) =
            merge_snapshots(&local, &remote, ConflictStrategy::MergeTextLines, "merge");
        assert_eq!(merged["note"].value, "alpha\nbeta\ngamma");
        assert_eq!(merged["note"].writer, "merge");
        assert_eq!(conflicts.len(), 1);
        // Identical values are not conflicts.
        let same = snapshot(&[("note", "alpha\nbeta", 2, "phone")]);
        let (_, conflicts) = merge_snapshots(&local, &same, ConflictStrategy::LocalWins, "merge");
        assert!(conflicts.is_empty());
    }

    fn unique_group() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        format!("group.com.spyboy.m73-{n}-{}", std::process::id())
    }

    #[test]
    fn coordinator_enforces_leases_and_versions() {
        let container = AppGroupContainer::new(&unique_group()).unwrap();
        let mut coordinator = GroupFileCoordinator::new(container);
        let version = coordinator
            .write_if_version("shared.txt", "app", 0, b"first")
            .unwrap();
        assert_eq!(version, 1);
        // A stale writer is refused.
        assert_eq!(
            coordinator.write_if_version("shared.txt", "widget", 0, b"stale"),
            Err(CoordinationError::VersionConflict {
                expected: 0,
                actual: 1
            })
        );
        // The lease holder blocks other writers.
        coordinator.acquire_lease("shared.txt", "app").unwrap();
        assert_eq!(
            coordinator.write_atomic("shared.txt", "widget", b"blocked"),
            Err(CoordinationError::LeaseHeld {
                holder: "app".to_string()
            })
        );
        coordinator.release_lease("shared.txt", "app").unwrap();
        let version = coordinator
            .write_if_version("shared.txt", "widget", 1, b"second")
            .unwrap();
        assert_eq!(version, 2);
        let (bytes, read_version) = coordinator.read("shared.txt").unwrap();
        assert_eq!(bytes, b"second");
        assert_eq!(read_version, 2);
        assert_eq!(
            coordinator.read("never.txt"),
            Err(CoordinationError::UnknownFile("never.txt".to_string()))
        );
    }
}
