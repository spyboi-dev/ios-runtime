//! Media round 4: library queries as predicates plus sort
//! descriptors, the `MPMediaQuery` shape.
//!
//! A predicate is a tree over the fields an item carries:
//! title contains, artist/album/genre equality, media
//! type, duration bounds, track number, combined with
//! and/or/not. String matching is case-insensitive, the
//! way media queries compare. Sort descriptors apply in
//! order, each with its own direction; item id breaks
//! remaining ties so results are deterministic. A query
//! filters, sorts, then limits.
//!
//! Grouping folds a result set by album, artist, or genre
//! into collections with a representative item and a total
//! duration. A smart playlist is a stored query: evaluating
//! it produces a smart `MPMediaPlaylist`, and refreshing
//! reports which ids entered and left since the last
//! evaluation.

use crate::query::MPMediaPlaylist;
use crate::{MPMediaItem, MPMediaLibrary, MPMediaType, MediaPlayerError};
use std::cmp::Ordering;

/// One node of a media query predicate.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaPredicate4 {
    TitleContains(String),
    ArtistEquals(String),
    AlbumEquals(String),
    GenreEquals(String),
    MediaType(MPMediaType),
    DurationAtLeast(f64),
    DurationAtMost(f64),
    TrackNumber(u32),
    And(Vec<MediaPredicate4>),
    Or(Vec<MediaPredicate4>),
    Not(Box<MediaPredicate4>),
}

impl MediaPredicate4 {
    pub fn matches(&self, item: &MPMediaItem) -> bool {
        match self {
            Self::TitleContains(text) => item
                .title
                .to_lowercase()
                .contains(&text.to_lowercase()),
            Self::ArtistEquals(artist) => item.artist.eq_ignore_ascii_case(artist),
            Self::AlbumEquals(album) => item.album_title.eq_ignore_ascii_case(album),
            Self::GenreEquals(genre) => item.genre.eq_ignore_ascii_case(genre),
            Self::MediaType(media_type) => item.media_type == *media_type,
            Self::DurationAtLeast(secs) => item.duration_secs >= *secs,
            Self::DurationAtMost(secs) => item.duration_secs <= *secs,
            Self::TrackNumber(number) => item.track_number == *number,
            Self::And(parts) => parts.iter().all(|p| p.matches(item)),
            Self::Or(parts) => parts.iter().any(|p| p.matches(item)),
            Self::Not(inner) => !inner.matches(item),
        }
    }

    pub fn and(self, other: MediaPredicate4) -> MediaPredicate4 {
        match self {
            MediaPredicate4::And(mut parts) => {
                parts.push(other);
                MediaPredicate4::And(parts)
            }
            _ => MediaPredicate4::And(vec![self, other]),
        }
    }

    pub fn or(self, other: MediaPredicate4) -> MediaPredicate4 {
        match self {
            MediaPredicate4::Or(mut parts) => {
                parts.push(other);
                MediaPredicate4::Or(parts)
            }
            _ => MediaPredicate4::Or(vec![self, other]),
        }
    }

    pub fn negate(self) -> MediaPredicate4 {
        MediaPredicate4::Not(Box::new(self))
    }
}

/// A field a query can sort by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSortKey4 {
    Title,
    Artist,
    Album,
    Genre,
    Duration,
    TrackNumber,
    Id,
}

/// One sort criterion with its direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortDescriptor4 {
    pub key: MediaSortKey4,
    pub ascending: bool,
}

impl SortDescriptor4 {
    pub fn asc(key: MediaSortKey4) -> Self {
        Self {
            key,
            ascending: true,
        }
    }

    pub fn desc(key: MediaSortKey4) -> Self {
        Self {
            key,
            ascending: false,
        }
    }

    fn compare(&self, a: &MPMediaItem, b: &MPMediaItem) -> Ordering {
        let ordering = match self.key {
            MediaSortKey4::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            MediaSortKey4::Artist => a.artist.to_lowercase().cmp(&b.artist.to_lowercase()),
            MediaSortKey4::Album => a
                .album_title
                .to_lowercase()
                .cmp(&b.album_title.to_lowercase()),
            MediaSortKey4::Genre => a.genre.to_lowercase().cmp(&b.genre.to_lowercase()),
            MediaSortKey4::Duration => a
                .duration_secs
                .partial_cmp(&b.duration_secs)
                .unwrap_or(Ordering::Equal),
            MediaSortKey4::TrackNumber => a.track_number.cmp(&b.track_number),
            MediaSortKey4::Id => a.id.cmp(&b.id),
        };
        if self.ascending {
            ordering
        } else {
            ordering.reverse()
        }
    }
}

/// Sort items by the descriptors in order; id ascending
/// breaks any remaining tie.
pub fn sort_items4(items: &mut [MPMediaItem], descriptors: &[SortDescriptor4]) {
    items.sort_by(|a, b| {
        for descriptor in descriptors {
            let ordering = descriptor.compare(a, b);
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        a.id.cmp(&b.id)
    });
}

/// Run a query: filter by predicate (all items when
/// `None`), sort, then take at most `limit` (all when
/// `None`). Authorization errors propagate.
pub fn query_media4(
    library: &MPMediaLibrary,
    predicate: Option<&MediaPredicate4>,
    descriptors: &[SortDescriptor4],
    limit: Option<usize>,
) -> Result<Vec<MPMediaItem>, MediaPlayerError> {
    let mut items: Vec<MPMediaItem> = library
        .all_items()?
        .into_iter()
        .filter(|item| predicate.map_or(true, |p| p.matches(item)))
        .collect();
    sort_items4(&mut items, descriptors);
    if let Some(limit) = limit {
        items.truncate(limit);
    }
    Ok(items)
}

/// The field a grouped query folds by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaGroupKey4 {
    Album,
    Artist,
    Genre,
}

/// One group of a grouped query.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaGroup4 {
    pub key: String,
    pub items: Vec<MPMediaItem>,
    pub total_duration_secs: f64,
}

impl MediaGroup4 {
    /// The first item after sorting, as a collection's
    /// representative.
    pub fn representative(&self) -> Option<&MPMediaItem> {
        self.items.first()
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }
}

/// Group a query's results by album, artist, or genre.
/// Groups come out in key order (case-insensitive); items
/// inside a group follow the sort descriptors. Grouping
/// keys compare case-insensitively, keeping the first
/// item's spelling.
pub fn group_media4(
    library: &MPMediaLibrary,
    predicate: Option<&MediaPredicate4>,
    descriptors: &[SortDescriptor4],
    group_by: MediaGroupKey4,
) -> Result<Vec<MediaGroup4>, MediaPlayerError> {
    let items = query_media4(library, predicate, descriptors, None)?;
    let mut groups: Vec<MediaGroup4> = Vec::new();
    for item in items {
        let key = match group_by {
            MediaGroupKey4::Album => item.album_title.clone(),
            MediaGroupKey4::Artist => item.artist.clone(),
            MediaGroupKey4::Genre => item.genre.clone(),
        };
        match groups
            .iter_mut()
            .find(|g| g.key.eq_ignore_ascii_case(&key))
        {
            Some(group) => {
                group.total_duration_secs += item.duration_secs;
                group.items.push(item);
            }
            None => groups.push(MediaGroup4 {
                total_duration_secs: item.duration_secs,
                key,
                items: vec![item],
            }),
        }
    }
    groups.sort_by(|a, b| a.key.to_lowercase().cmp(&b.key.to_lowercase()));
    Ok(groups)
}

/// What changed between two smart-playlist evaluations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaylistRefresh4 {
    pub added: Vec<u64>,
    pub removed: Vec<u64>,
}

/// A smart playlist: a stored query re-evaluated against
/// the library on demand.
#[derive(Debug, Clone)]
pub struct SmartPlaylist4 {
    pub name: String,
    pub predicate: Option<MediaPredicate4>,
    pub descriptors: Vec<SortDescriptor4>,
    pub limit: Option<usize>,
    last_ids: Vec<u64>,
}

impl SmartPlaylist4 {
    pub fn new(
        name: &str,
        predicate: Option<MediaPredicate4>,
        descriptors: Vec<SortDescriptor4>,
        limit: Option<usize>,
    ) -> Self {
        Self {
            name: name.to_string(),
            predicate,
            descriptors,
            limit,
            last_ids: Vec::new(),
        }
    }

    /// Evaluate against the library and return the playlist
    /// plus what entered and left since the last evaluation
    /// (the first evaluation reports everything as added).
    pub fn refresh(
        &mut self,
        library: &MPMediaLibrary,
    ) -> Result<(MPMediaPlaylist, PlaylistRefresh4), MediaPlayerError> {
        let items = query_media4(
            library,
            self.predicate.as_ref(),
            &self.descriptors,
            self.limit,
        )?;
        let ids: Vec<u64> = items.iter().map(|i| i.id).collect();
        let refresh = PlaylistRefresh4 {
            added: ids
                .iter()
                .filter(|id| !self.last_ids.contains(id))
                .copied()
                .collect(),
            removed: self
                .last_ids
                .iter()
                .filter(|id| !ids.contains(id))
                .copied()
                .collect(),
        };
        self.last_ids = ids;
        let mut playlist = MPMediaPlaylist::smart(&self.name);
        for item in items {
            playlist.add_item(item);
        }
        Ok((playlist, refresh))
    }

    pub fn last_ids(&self) -> &[u64] {
        &self.last_ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MPMediaLibraryAuthorizationStatus;

    fn item(title: &str, artist: &str, album: &str, genre: &str, track: u32, secs: f64) -> MPMediaItem {
        let mut item = MPMediaItem::new(0, title, artist, secs);
        item.album_title = album.to_string();
        item.genre = genre.to_string();
        item.track_number = track;
        item
    }

    fn library() -> MPMediaLibrary {
        let mut library = MPMediaLibrary::new();
        library.set_authorization(MPMediaLibraryAuthorizationStatus::Authorized);
        library.add_item(item("Midnight Run", "The Vectors", "Night Drive", "Synthwave", 1, 214.0));
        library.add_item(item("midnight city", "The Vectors", "Night Drive", "Synthwave", 2, 187.0));
        library.add_item(item("Paper Sun", "Aria Vale", "Daylight", "Indie", 1, 243.0));
        library.add_item(item("Long Way Home", "Aria Vale", "Daylight", "Indie", 2, 402.0));
        let mut podcast = item("Dev Talk 12", "Runtime Weekly", "Season 2", "Tech", 12, 1800.0);
        podcast.media_type = MPMediaType::Podcast;
        library.add_item(podcast);
        library
    }

    #[test]
    fn predicates_filter_case_insensitively() {
        let library = library();
        let predicate = MediaPredicate4::TitleContains("MIDNIGHT".to_string());
        let results = query_media4(&library, Some(&predicate), &[], None).unwrap();
        assert_eq!(results.len(), 2);

        let predicate = MediaPredicate4::ArtistEquals("aria vale".to_string())
            .and(MediaPredicate4::DurationAtLeast(300.0));
        let results = query_media4(&library, Some(&predicate), &[], None).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Long Way Home");

        let predicate = MediaPredicate4::MediaType(MPMediaType::Music)
            .and(MediaPredicate4::GenreEquals("Indie".to_string()).negate());
        let results = query_media4(&library, Some(&predicate), &[], None).unwrap();
        assert_eq!(results.len(), 2);

        let predicate = MediaPredicate4::TrackNumber(1)
            .or(MediaPredicate4::DurationAtMost(200.0));
        let results = query_media4(&library, Some(&predicate), &[], None).unwrap();
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn sort_descriptors_apply_in_order_with_limit() {
        let library = library();
        let descriptors = [
            SortDescriptor4::asc(MediaSortKey4::Artist),
            SortDescriptor4::desc(MediaSortKey4::Duration),
        ];
        let results = query_media4(
            &library,
            Some(&MediaPredicate4::MediaType(MPMediaType::Music)),
            &descriptors,
            Some(3),
        )
        .unwrap();
        let titles: Vec<&str> = results.iter().map(|i| i.title.as_str()).collect();
        // Aria Vale first (longer track first), then The Vectors.
        assert_eq!(titles, vec!["Long Way Home", "Paper Sun", "Midnight Run"]);

        let descriptors = [SortDescriptor4::asc(MediaSortKey4::Title)];
        let results = query_media4(&library, None, &descriptors, None).unwrap();
        let titles: Vec<&str> = results.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Dev Talk 12",
                "Long Way Home",
                "midnight city",
                "Midnight Run",
                "Paper Sun"
            ]
        );
    }

    #[test]
    fn grouping_folds_by_album() {
        let library = library();
        let groups = group_media4(
            &library,
            Some(&MediaPredicate4::MediaType(MPMediaType::Music)),
            &[SortDescriptor4::asc(MediaSortKey4::TrackNumber)],
            MediaGroupKey4::Album,
        )
        .unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key, "Daylight");
        assert_eq!(groups[0].count(), 2);
        assert_eq!(groups[0].total_duration_secs, 645.0);
        assert_eq!(groups[0].representative().unwrap().title, "Paper Sun");
        assert_eq!(groups[1].key, "Night Drive");
        assert_eq!(groups[1].total_duration_secs, 401.0);
    }

    #[test]
    fn smart_playlist_refresh_reports_the_diff() {
        let mut library = library();
        let mut playlist = SmartPlaylist4::new(
            "Short songs",
            Some(
                MediaPredicate4::MediaType(MPMediaType::Music)
                    .and(MediaPredicate4::DurationAtMost(250.0)),
            ),
            vec![SortDescriptor4::asc(MediaSortKey4::Title)],
            None,
        );
        let (evaluated, refresh) = playlist.refresh(&library).unwrap();
        assert!(evaluated.is_smart);
        assert_eq!(evaluated.count(), 3);
        assert_eq!(refresh.added.len(), 3);
        assert!(refresh.removed.is_empty());
        // A new short song enters; nothing leaves.
        let new_id = library.add_item(item("Blink", "Aria Vale", "Daylight", "Indie", 3, 95.0));
        let (evaluated, refresh) = playlist.refresh(&library).unwrap();
        assert_eq!(evaluated.count(), 4);
        assert_eq!(refresh.added, vec![new_id]);
        assert!(refresh.removed.is_empty());
        assert_eq!(playlist.last_ids().len(), 4);
    }

    #[test]
    fn unauthorized_library_refuses_queries() {
        let library = MPMediaLibrary::new();
        assert!(query_media4(&library, None, &[], None).is_err());
    }
}
