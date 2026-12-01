//! CoreSpotlight search, iCloud key-value storage, and app
//! group containers. Milestone 28.
//!
//! The search index is real: items are indexed by their words
//! and queries run against that inverted index. The key-value
//! store syncs between two store instances through a shared hub
//! with per-key versions and tombstones, last writer wins. App
//! groups share a container directory on disk. No Apple server
//! is contacted: there is no Spotlight daemon, no iCloud
//! account, and no network here.

pub mod groups;
pub mod keyvalue;
pub mod round3;
pub mod round4;
pub mod search;

pub use groups::{AppGroupContainer, GroupError};
pub use keyvalue::NSUbiquitousKeyValueStore;
pub use round3::{
    is_valid_kvs_key, CSIndexExtension, CSSearchQuery, CSSearchableItemAttributeSet,
    GroupDefaults, GroupFilePresenter, KVSChange, KVSChangeLog, KVSChangeReason,
    KVS_MAX_KEY_LEN,
};
pub use round4::{
    merge_snapshots, ranked_search, score_item, CSUserActivity, ConflictStrategy,
    CoordinationError, GroupFileCoordinator, KvsSnapshot, RankedHit, ResolvedConflict,
    SearchPage, UserActivityCenter, VersionedValue,
};
pub use search::{CSSearchableIndex, CSSearchableItem, SearchError};
