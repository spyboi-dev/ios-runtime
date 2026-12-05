//! Photos round 13: photo library change coalescing.
//!
//! `PHPhotoLibraryChangeObserver` delivers change objects
//! describing inserted, removed, and changed assets and
//! collections. A burst of edits arrives as several
//! deliveries; a fetch result applying them one at a time
//! flickers and can index out of bounds mid-burst. The
//! library coalesces a burst into one change set against
//! the snapshot the observer last saw: an asset inserted
//! and then deleted inside the burst never appears, an
//! asset deleted and re-inserted reads as changed, and
//! collection membership changes fold into the asset's
//! changed entry. This round models that coalescing plus
//! the fetch-result application that consumes it.

use std::collections::BTreeMap;

/// One raw change delivery from the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryChange13 {
    Inserted { id: u64 },
    Removed { id: u64 },
    Changed { id: u64 },
    /// The asset's collection membership changed; folds
    /// into a changed entry for the asset.
    MembershipChanged { id: u64 },
}

/// A coalesced change set against a known snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoalescedChanges13 {
    pub inserted: Vec<u64>,
    pub removed: Vec<u64>,
    pub changed: Vec<u64>,
}

/// Coalesce a burst of raw changes against the ids the
/// observer currently holds. Insert-then-remove cancels;
/// remove-then-insert becomes changed; changes to ids the
/// snapshot never held and the burst never inserted are
/// dropped; a change to a removed id is dropped.
pub fn coalesce_changes13(
    snapshot: &[u64],
    burst: &[LibraryChange13],
) -> CoalescedChanges13 {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Present,
        Inserted,
        Removed,
        Changed,
        InsertedChanged,
        Gone,
    }
    let mut state: BTreeMap<u64, State> =
        snapshot.iter().map(|id| (*id, State::Present)).collect();
    for change in burst {
        match change {
            LibraryChange13::Inserted { id } => match state.get(id) {
                None | Some(State::Gone) => {
                    state.insert(*id, State::Inserted);
                }
                Some(State::Removed) => {
                    state.insert(*id, State::Changed);
                }
                Some(_) => {}
            },
            LibraryChange13::Removed { id } => match state.get(id) {
                Some(State::Inserted) | Some(State::InsertedChanged) => {
                    state.insert(*id, State::Gone);
                }
                Some(State::Present) | Some(State::Changed) => {
                    state.insert(*id, State::Removed);
                }
                _ => {}
            },
            LibraryChange13::Changed { id } | LibraryChange13::MembershipChanged { id } => {
                match state.get(id) {
                    Some(State::Present) => {
                        state.insert(*id, State::Changed);
                    }
                    Some(State::Inserted) => {
                        state.insert(*id, State::InsertedChanged);
                    }
                    _ => {}
                }
            }
        }
    }
    let mut out = CoalescedChanges13::default();
    for (id, s) in state {
        match s {
            State::Inserted | State::InsertedChanged => out.inserted.push(id),
            State::Removed => out.removed.push(id),
            State::Changed => out.changed.push(id),
            State::Present | State::Gone => {}
        }
    }
    out
}

/// Apply a coalesced change set to a fetch result,
/// returning the new id list. Inserted ids append in
/// ascending order; removed ids leave; changed ids keep
/// their positions.
pub fn apply_changes13(snapshot: &[u64], changes: &CoalescedChanges13) -> Vec<u64> {
    let removed: std::collections::BTreeSet<u64> = changes.removed.iter().copied().collect();
    let mut out: Vec<u64> = snapshot.iter().copied().filter(|id| !removed.contains(id)).collect();
    for id in &changes.inserted {
        if !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

/// Index paths a collection view must reload for a
/// coalesced set applied to `snapshot`: changed ids map
/// to their snapshot indexes; removed ids to theirs;
/// inserted ids to their indexes in the applied result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexPlan13 {
    pub reload: Vec<usize>,
    pub delete: Vec<usize>,
    pub insert: Vec<usize>,
}

pub fn index_plan13(snapshot: &[u64], changes: &CoalescedChanges13) -> IndexPlan13 {
    let mut plan = IndexPlan13::default();
    for (i, id) in snapshot.iter().enumerate() {
        if changes.removed.contains(id) {
            plan.delete.push(i);
        } else if changes.changed.contains(id) {
            plan.reload.push(i);
        }
    }
    let applied = apply_changes13(snapshot, changes);
    for (i, id) in applied.iter().enumerate() {
        if changes.inserted.contains(id) {
            plan.insert.push(i);
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_then_remove_cancels_out() {
        let burst = vec![
            LibraryChange13::Inserted { id: 9 },
            LibraryChange13::Removed { id: 9 },
        ];
        let out = coalesce_changes13(&[1, 2, 3], &burst);
        assert_eq!(out, CoalescedChanges13::default());
    }

    #[test]
    fn remove_then_insert_reads_as_changed() {
        let burst = vec![
            LibraryChange13::Removed { id: 2 },
            LibraryChange13::Inserted { id: 2 },
        ];
        let out = coalesce_changes13(&[1, 2, 3], &burst);
        assert_eq!(out.changed, vec![2]);
        assert!(out.inserted.is_empty() && out.removed.is_empty());
    }

    #[test]
    fn changes_to_unknown_or_removed_ids_are_dropped() {
        let burst = vec![
            LibraryChange13::Changed { id: 77 },
            LibraryChange13::Removed { id: 1 },
            LibraryChange13::Changed { id: 1 },
            LibraryChange13::MembershipChanged { id: 1 },
        ];
        let out = coalesce_changes13(&[1, 2], &burst);
        assert_eq!(out.removed, vec![1]);
        assert!(out.changed.is_empty());
    }

    #[test]
    fn membership_changes_fold_into_changed() {
        let burst = vec![LibraryChange13::MembershipChanged { id: 3 }];
        let out = coalesce_changes13(&[1, 2, 3], &burst);
        assert_eq!(out.changed, vec![3]);
    }

    #[test]
    fn inserted_then_changed_stays_inserted() {
        let burst = vec![
            LibraryChange13::Inserted { id: 5 },
            LibraryChange13::Changed { id: 5 },
        ];
        let out = coalesce_changes13(&[1], &burst);
        assert_eq!(out.inserted, vec![5]);
        assert!(out.changed.is_empty());
    }

    #[test]
    fn apply_changes_updates_the_fetch_result() {
        let snapshot = vec![1, 2, 3, 4];
        let burst = vec![
            LibraryChange13::Removed { id: 2 },
            LibraryChange13::Inserted { id: 8 },
            LibraryChange13::Inserted { id: 6 },
            LibraryChange13::Changed { id: 3 },
        ];
        let changes = coalesce_changes13(&snapshot, &burst);
        assert_eq!(apply_changes13(&snapshot, &changes), vec![1, 3, 4, 6, 8]);
    }

    #[test]
    fn index_plan_maps_each_kind_to_indexes() {
        let snapshot = vec![1, 2, 3, 4];
        let burst = vec![
            LibraryChange13::Removed { id: 2 },
            LibraryChange13::Changed { id: 4 },
            LibraryChange13::Inserted { id: 9 },
        ];
        let changes = coalesce_changes13(&snapshot, &burst);
        let plan = index_plan13(&snapshot, &changes);
        assert_eq!(plan.delete, vec![1]);
        assert_eq!(plan.reload, vec![3]);
        assert_eq!(plan.insert, vec![3], "applied result is [1,3,4,9]");
    }

    #[test]
    fn repeated_insert_of_present_id_is_ignored() {
        let burst = vec![LibraryChange13::Inserted { id: 2 }];
        let out = coalesce_changes13(&[1, 2, 3], &burst);
        assert_eq!(out, CoalescedChanges13::default());
    }

    #[test]
    fn remove_of_unknown_id_is_ignored_then_insert_counts() {
        let burst = vec![
            LibraryChange13::Removed { id: 42 },
            LibraryChange13::Inserted { id: 42 },
        ];
        let out = coalesce_changes13(&[1], &burst);
        assert_eq!(out.inserted, vec![42]);
        assert!(out.removed.is_empty());
    }

    #[test]
    fn empty_burst_yields_empty_changes() {
        assert_eq!(coalesce_changes13(&[1, 2], &[]), CoalescedChanges13::default());
        assert_eq!(apply_changes13(&[1, 2], &CoalescedChanges13::default()), vec![1, 2]);
    }
}
