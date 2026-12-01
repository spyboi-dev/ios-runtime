//! MediaPlayer round 3: queries, collections, playlists, artwork,
//! now-playing info, remote commands, and the volume view.
//!
//! Milestone 54. `MPMediaQuery` filters the library by predicates
//! and groups the matches into collections by album, artist, or
//! genre; the grouping is real, not a label: two songs with the
//! same album title land in one collection. `MPMediaItemArtwork`
//! holds real RGBA bytes and scales them with nearest-neighbor
//! sampling. `MPNowPlayingInfoCenter` is a key/value store the
//! host fills in. `MPRemoteCommandCenter` records invocations
//! and refuses disabled commands. `MPVolumeView` is a clamped
//! volume value plus two display flags. No audio is produced
//! anywhere here, same as the rest of the crate.

use crate::{MediaPlayerError, MPMediaItem, MPMediaLibrary, MPMediaType};
use std::collections::HashMap;
use std::fmt;

/// How a query groups its matches into collections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryGrouping {
    Title,
    Album,
    Artist,
    Genre,
    Playlist,
    PodcastTitle,
    Composer,
}

/// One filter on a media query. All predicates must match.
#[derive(Debug, Clone, PartialEq)]
pub enum MPMediaQueryPredicate {
    MediaType(MPMediaType),
    Genre(String),
    Artist(String),
    AlbumTitle(String),
    TitleContains(String),
}

impl MPMediaQueryPredicate {
    fn matches(&self, item: &MPMediaItem) -> bool {
        match self {
            Self::MediaType(t) => item.media_type == *t,
            Self::Genre(g) => item.genre.eq_ignore_ascii_case(g),
            Self::Artist(a) => item.artist.eq_ignore_ascii_case(a),
            Self::AlbumTitle(a) => item.album_title.eq_ignore_ascii_case(a),
            Self::TitleContains(q) => {
                item.title.to_lowercase().contains(&q.to_lowercase())
            }
        }
    }
}

/// A group of items, as `MPMediaItemCollection` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct MPMediaItemCollection {
    items: Vec<MPMediaItem>,
}

impl MPMediaItemCollection {
    pub fn new(items: Vec<MPMediaItem>) -> Self {
        Self { items }
    }

    pub fn items(&self) -> &[MPMediaItem] {
        &self.items
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// The first item, or `None` for an empty collection.
    pub fn representative_item(&self) -> Option<&MPMediaItem> {
        self.items.first()
    }

    /// The media types in this collection, each once, in first
    /// appearance order.
    pub fn media_types(&self) -> Vec<MPMediaType> {
        let mut out = Vec::new();
        for item in &self.items {
            if !out.contains(&item.media_type) {
                out.push(item.media_type);
            }
        }
        out
    }

    /// A property of the representative item: title, artist,
    /// album, or genre. `None` for an empty collection or an
    /// unknown property name.
    pub fn value_for_property(&self, property: &str) -> Option<String> {
        let item = self.representative_item()?;
        match property {
            "title" => Some(item.title.clone()),
            "artist" => Some(item.artist.clone()),
            "album" => Some(item.album_title.clone()),
            "genre" => Some(item.genre.clone()),
            _ => None,
        }
    }
}

/// The base type of items and collections: one entity is either.
#[derive(Debug, Clone, PartialEq)]
pub enum MPMediaEntity {
    Item(MPMediaItem),
    Collection(MPMediaItemCollection),
}

impl MPMediaEntity {
    /// A property of the entity: the item's own value, or the
    /// representative item's value for a collection.
    pub fn value_for_property(&self, property: &str) -> Option<String> {
        match self {
            Self::Item(item) => match property {
                "title" => Some(item.title.clone()),
                "artist" => Some(item.artist.clone()),
                "album" => Some(item.album_title.clone()),
                "genre" => Some(item.genre.clone()),
                _ => None,
            },
            Self::Collection(c) => c.value_for_property(property),
        }
    }

    pub fn is_item(&self) -> bool {
        matches!(self, Self::Item(_))
    }
}

/// A query over the media library: predicates plus a grouping.
#[derive(Debug, Clone)]
pub struct MPMediaQuery {
    predicates: Vec<MPMediaQueryPredicate>,
    grouping: QueryGrouping,
}

impl MPMediaQuery {
    fn with(media_type: MPMediaType, grouping: QueryGrouping) -> Self {
        Self {
            predicates: vec![MPMediaQueryPredicate::MediaType(media_type)],
            grouping,
        }
    }

    pub fn songs() -> Self {
        Self::with(MPMediaType::Music, QueryGrouping::Title)
    }

    pub fn albums() -> Self {
        Self::with(MPMediaType::Music, QueryGrouping::Album)
    }

    pub fn artists() -> Self {
        Self::with(MPMediaType::Music, QueryGrouping::Artist)
    }

    pub fn playlists() -> Self {
        Self::with(MPMediaType::Music, QueryGrouping::Playlist)
    }

    pub fn podcasts() -> Self {
        Self::with(MPMediaType::Podcast, QueryGrouping::PodcastTitle)
    }

    pub fn audiobooks() -> Self {
        Self::with(MPMediaType::AudioBook, QueryGrouping::Title)
    }

    pub fn grouping(&self) -> QueryGrouping {
        self.grouping
    }

    pub fn add_filter_predicate(&mut self, predicate: MPMediaQueryPredicate) {
        self.predicates.push(predicate);
    }

    /// Items matching every predicate, in library order.
    /// Unauthorized is a typed error, like every other library
    /// query.
    pub fn items(&self, library: &MPMediaLibrary) -> Result<Vec<MPMediaItem>, MediaPlayerError> {
        let all = library.all_items()?;
        Ok(all
            .into_iter()
            .filter(|i| self.predicates.iter().all(|p| p.matches(i)))
            .collect())
    }

    /// Matches grouped into collections by the query's grouping:
    /// album title for albums, artist for artists, genre for
    /// genre grouping, one collection per item for title
    /// grouping. Groups keep first-appearance order.
    pub fn collections(
        &self,
        library: &MPMediaLibrary,
    ) -> Result<Vec<MPMediaItemCollection>, MediaPlayerError> {
        let items = self.items(library)?;
        let key_of = |item: &MPMediaItem| -> String {
            match self.grouping {
                QueryGrouping::Album => item.album_title.clone(),
                QueryGrouping::Artist => item.artist.clone(),
                QueryGrouping::Genre => item.genre.clone(),
                QueryGrouping::Playlist => item.album_title.clone(),
                QueryGrouping::PodcastTitle => item.album_title.clone(),
                QueryGrouping::Composer => item.artist.clone(),
                QueryGrouping::Title => format!("{}\0{}", item.id, item.title),
            }
        };
        let mut groups: Vec<(String, Vec<MPMediaItem>)> = Vec::new();
        for item in items {
            let key = key_of(&item);
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, g)) => g.push(item),
                None => groups.push((key, vec![item])),
            }
        }
        Ok(groups
            .into_iter()
            .map(|(_, items)| MPMediaItemCollection::new(items))
            .collect())
    }
}

/// A playlist: a named list of items.
#[derive(Debug, Clone, PartialEq)]
pub struct MPMediaPlaylist {
    pub name: String,
    /// A smart playlist is defined by rules, not by its items;
    /// the flag is recorded, the items are still listed.
    pub is_smart: bool,
    items: Vec<MPMediaItem>,
}

impl MPMediaPlaylist {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            is_smart: false,
            items: Vec::new(),
        }
    }

    pub fn smart(name: &str) -> Self {
        Self {
            name: name.to_string(),
            is_smart: true,
            items: Vec::new(),
        }
    }

    pub fn add_item(&mut self, item: MPMediaItem) {
        self.items.push(item);
    }

    /// Remove by id. Returns whether an item was removed.
    pub fn remove_item(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.id != id);
        self.items.len() != before
    }

    pub fn items(&self) -> &[MPMediaItem] {
        &self.items
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn representative_item(&self) -> Option<&MPMediaItem> {
        self.items.first()
    }
}

/// Artwork: real RGBA bytes at a fixed size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MPMediaItemArtwork {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl MPMediaItemArtwork {
    /// `rgba` must hold exactly `width * height * 4` bytes.
    pub fn try_new(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<Self, MediaPlayerError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .unwrap_or(usize::MAX);
        if rgba.len() != expected {
            return Err(MediaPlayerError::InvalidArtwork(format!(
                "artwork is {} bytes for {}x{} (need {expected})",
                rgba.len(),
                width,
                height
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// A solid-color artwork of the given size.
    pub fn solid(width: u32, height: u32, pixel: [u8; 4]) -> Self {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            rgba.extend_from_slice(&pixel);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    pub fn bounds(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn image_data(&self) -> &[u8] {
        &self.rgba
    }

    /// The pixel at (x, y), or `None` outside the bounds.
    pub fn pixel_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = ((y * self.width + x) * 4) as usize;
        Some([
            self.rgba[off],
            self.rgba[off + 1],
            self.rgba[off + 2],
            self.rgba[off + 3],
        ])
    }

    /// Nearest-neighbor scale to a new size. Zero width or
    /// height is `None`.
    pub fn image_with_size(&self, width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let src_y = (y as u64 * self.height as u64) / height as u64;
            for x in 0..width {
                let src_x = (x as u64 * self.width as u64) / width as u64;
                let pixel = self
                    .pixel_at(src_x as u32, src_y as u32)
                    .unwrap_or([0, 0, 0, 0]);
                rgba.extend_from_slice(&pixel);
            }
        }
        Some(Self {
            width,
            height,
            rgba,
        })
    }
}

/// One now-playing info value: text or a number.
#[derive(Debug, Clone, PartialEq)]
pub enum NowPlayingValue {
    Text(String),
    Number(f64),
}

/// The now-playing info center: a key/value store the host
/// fills in. Keys are the real `MPNowPlayingInfoProperty` names
/// (`MPMediaItemPropertyTitle`, `MPNowPlayingInfoPropertyElapsedPlaybackTime`,
/// and so on); the center stores whatever the host sets.
#[derive(Debug, Default)]
pub struct MPNowPlayingInfoCenter {
    info: HashMap<String, NowPlayingValue>,
}

impl MPNowPlayingInfoCenter {
    pub fn default_center() -> Self {
        Self::default()
    }

    pub fn set_now_playing_info(&mut self, info: Vec<(String, NowPlayingValue)>) {
        self.info = info.into_iter().collect();
    }

    pub fn now_playing_info(&self) -> &HashMap<String, NowPlayingValue> {
        &self.info
    }

    pub fn set_value(&mut self, key: &str, value: NowPlayingValue) {
        self.info.insert(key.to_string(), value);
    }

    pub fn value(&self, key: &str) -> Option<&NowPlayingValue> {
        self.info.get(key)
    }

    pub fn set_elapsed_playback_time(&mut self, secs: f64) {
        self.set_value(
            "MPNowPlayingInfoPropertyElapsedPlaybackTime",
            NowPlayingValue::Number(secs),
        );
    }

    pub fn elapsed_playback_time(&self) -> Option<f64> {
        match self.value("MPNowPlayingInfoPropertyElapsedPlaybackTime") {
            Some(NowPlayingValue::Number(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn set_playback_rate(&mut self, rate: f64) {
        self.set_value(
            "MPNowPlayingInfoPropertyPlaybackRate",
            NowPlayingValue::Number(rate),
        );
    }

    pub fn playback_rate(&self) -> Option<f64> {
        match self.value("MPNowPlayingInfoPropertyPlaybackRate") {
            Some(NowPlayingValue::Number(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn clear(&mut self) {
        self.info.clear();
    }
}

/// One remote command: enabled flag, a handler, and a count of
/// invocations. Invoking a disabled command does nothing and
/// returns false.
pub struct MPRemoteCommand {
    pub enabled: bool,
    invocations: u32,
    /// Last value passed to `invoke_with_value`, if any.
    last_value: Option<f64>,
    handler: Option<Box<dyn Fn()>>,
}

impl MPRemoteCommand {
    pub fn new() -> Self {
        Self {
            enabled: true,
            invocations: 0,
            last_value: None,
            handler: None,
        }
    }

    pub fn set_handler(&mut self, handler: Box<dyn Fn()>) {
        self.handler = Some(handler);
    }

    /// Invoke with no value. Returns whether the handler ran.
    pub fn invoke(&mut self) -> bool {
        self.invoke_with_value(None)
    }

    /// Invoke with a value (playback position for the seek
    /// command). Returns whether the handler ran.
    pub fn invoke_with_value(&mut self, value: Option<f64>) -> bool {
        if !self.enabled {
            return false;
        }
        self.invocations += 1;
        self.last_value = value;
        if let Some(handler) = &self.handler {
            handler();
        }
        true
    }

    pub fn invocations(&self) -> u32 {
        self.invocations
    }

    pub fn last_value(&self) -> Option<f64> {
        self.last_value
    }
}

impl Default for MPRemoteCommand {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MPRemoteCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MPRemoteCommand")
            .field("enabled", &self.enabled)
            .field("invocations", &self.invocations)
            .field("last_value", &self.last_value)
            .finish_non_exhaustive()
    }
}

/// The remote command center: one command per control.
#[derive(Debug)]
pub struct MPRemoteCommandCenter {
    pub play: MPRemoteCommand,
    pub pause: MPRemoteCommand,
    pub toggle_play_pause: MPRemoteCommand,
    pub next_track: MPRemoteCommand,
    pub previous_track: MPRemoteCommand,
    pub seek_forward: MPRemoteCommand,
    pub seek_backward: MPRemoteCommand,
    pub change_playback_position: MPRemoteCommand,
    pub skip_forward: MPRemoteCommand,
    pub skip_backward: MPRemoteCommand,
}

impl MPRemoteCommandCenter {
    pub fn shared() -> Self {
        Self {
            play: MPRemoteCommand::new(),
            pause: MPRemoteCommand::new(),
            toggle_play_pause: MPRemoteCommand::new(),
            next_track: MPRemoteCommand::new(),
            previous_track: MPRemoteCommand::new(),
            seek_forward: MPRemoteCommand::new(),
            seek_backward: MPRemoteCommand::new(),
            change_playback_position: MPRemoteCommand::new(),
            skip_forward: MPRemoteCommand::new(),
            skip_backward: MPRemoteCommand::new(),
        }
    }
}

impl Default for MPRemoteCommandCenter {
    fn default() -> Self {
        Self::shared()
    }
}

/// The volume view: a volume value plus two display flags.
#[derive(Debug, Clone, PartialEq)]
pub struct MPVolumeView {
    pub shows_volume_slider: bool,
    pub shows_route_button: bool,
    volume: f32,
}

impl MPVolumeView {
    pub fn new() -> Self {
        Self {
            shows_volume_slider: true,
            shows_route_button: true,
            volume: 1.0,
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Clamped to 0.0-1.0.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_shows_volume_slider(&mut self, shows: bool) {
        self.shows_volume_slider = shows;
    }

    pub fn set_shows_route_button(&mut self, shows: bool) {
        self.shows_route_button = shows;
    }
}

impl Default for MPVolumeView {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_with_songs() -> MPMediaLibrary {
        let mut lib = MPMediaLibrary::new();
        lib.set_authorization(crate::MPMediaLibraryAuthorizationStatus::Authorized);
        let mut a = MPMediaItem::new(0, "Blue", "Artist A", 180.0);
        a.album_title = "First".to_string();
        a.genre = "Rock".to_string();
        lib.add_item(a);
        let mut b = MPMediaItem::new(0, "Red", "Artist A", 200.0);
        b.album_title = "First".to_string();
        b.genre = "Rock".to_string();
        lib.add_item(b);
        let mut c = MPMediaItem::new(0, "Green", "Artist B", 150.0);
        c.album_title = "Second".to_string();
        c.genre = "Jazz".to_string();
        lib.add_item(c);
        let mut p = MPMediaItem::new(0, "Talk", "Host", 600.0);
        p.media_type = MPMediaType::Podcast;
        lib.add_item(p);
        lib
    }

    #[test]
    fn query_filters_by_type_and_predicate() {
        let lib = library_with_songs();
        assert_eq!(MPMediaQuery::songs().items(&lib).unwrap().len(), 3);
        assert_eq!(MPMediaQuery::podcasts().items(&lib).unwrap().len(), 1);
        let mut q = MPMediaQuery::songs();
        q.add_filter_predicate(MPMediaQueryPredicate::Genre("rock".to_string()));
        assert_eq!(q.items(&lib).unwrap().len(), 2);
        let mut q2 = MPMediaQuery::songs();
        q2.add_filter_predicate(MPMediaQueryPredicate::Artist("artist b".to_string()));
        q2.add_filter_predicate(MPMediaQueryPredicate::TitleContains("gre".to_string()));
        assert_eq!(q2.items(&lib).unwrap().len(), 1);
        let mut unauth = MPMediaLibrary::new();
        unauth.add_item(MPMediaItem::new(0, "X", "Y", 10.0));
        assert!(MPMediaQuery::songs().items(&unauth).is_err());
    }

    #[test]
    fn collections_group_by_album_and_artist() {
        let lib = library_with_songs();
        let albums = MPMediaQuery::albums().collections(&lib).unwrap();
        assert_eq!(albums.len(), 2);
        assert_eq!(albums[0].count(), 2);
        assert_eq!(
            albums[0].value_for_property("album").as_deref(),
            Some("First")
        );
        assert_eq!(albums[1].count(), 1);
        let artists = MPMediaQuery::artists().collections(&lib).unwrap();
        assert_eq!(artists.len(), 2);
        assert_eq!(artists[0].representative_item().unwrap().artist, "Artist A");
        let titles = MPMediaQuery::songs().collections(&lib).unwrap();
        assert_eq!(titles.len(), 3);
        assert_eq!(titles[0].media_types(), vec![MPMediaType::Music]);
    }

    #[test]
    fn entity_value_for_property() {
        let item = MPMediaItem::new(7, "Blue", "Artist A", 180.0);
        let entity = MPMediaEntity::Item(item);
        assert!(entity.is_item());
        assert_eq!(entity.value_for_property("title").as_deref(), Some("Blue"));
        assert_eq!(entity.value_for_property("nope"), None);
        let collection =
            MPMediaEntity::Collection(MPMediaItemCollection::new(vec![MPMediaItem::new(
                8, "Red", "Artist B", 200.0,
            )]));
        assert!(!collection.is_item());
        assert_eq!(
            collection.value_for_property("artist").as_deref(),
            Some("Artist B")
        );
        assert_eq!(
            MPMediaEntity::Collection(MPMediaItemCollection::new(vec![]))
                .value_for_property("title"),
            None
        );
    }

    #[test]
    fn playlist_add_remove_and_smart_flag() {
        let mut list = MPMediaPlaylist::new("Road");
        assert!(!list.is_smart);
        list.add_item(MPMediaItem::new(1, "One", "A", 10.0));
        list.add_item(MPMediaItem::new(2, "Two", "A", 10.0));
        assert_eq!(list.count(), 2);
        assert_eq!(list.representative_item().unwrap().title, "One");
        assert!(list.remove_item(1));
        assert_eq!(list.count(), 1);
        assert!(!list.remove_item(1));
        assert!(MPMediaPlaylist::smart("Auto").is_smart);
    }

    #[test]
    fn artwork_scales_with_nearest_neighbor() {
        // 2x1: red then green.
        let art = MPMediaItemArtwork::try_new(
            2,
            1,
            vec![255, 0, 0, 255, 0, 255, 0, 255],
        )
        .unwrap();
        assert_eq!(art.bounds(), (2, 1));
        assert_eq!(art.pixel_at(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(art.pixel_at(1, 0), Some([0, 255, 0, 255]));
        assert_eq!(art.pixel_at(2, 0), None);
        let scaled = art.image_with_size(4, 1).unwrap();
        assert_eq!(scaled.bounds(), (4, 1));
        assert_eq!(scaled.pixel_at(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(scaled.pixel_at(1, 0), Some([255, 0, 0, 255]));
        assert_eq!(scaled.pixel_at(2, 0), Some([0, 255, 0, 255]));
        assert_eq!(scaled.pixel_at(3, 0), Some([0, 255, 0, 255]));
        assert_eq!(art.image_with_size(0, 1), None);
        assert!(matches!(
            MPMediaItemArtwork::try_new(2, 2, vec![0; 8]),
            Err(MediaPlayerError::InvalidArtwork(_))
        ));
        let solid = MPMediaItemArtwork::solid(2, 2, [1, 2, 3, 4]);
        assert_eq!(solid.pixel_at(1, 1), Some([1, 2, 3, 4]));
    }

    #[test]
    fn now_playing_info_center_stores_values() {
        let mut center = MPNowPlayingInfoCenter::default_center();
        center.set_value(
            "MPMediaItemPropertyTitle",
            NowPlayingValue::Text("Blue".to_string()),
        );
        center.set_elapsed_playback_time(21.0);
        center.set_playback_rate(1.0);
        assert_eq!(
            center.value("MPMediaItemPropertyTitle"),
            Some(&NowPlayingValue::Text("Blue".to_string()))
        );
        assert_eq!(center.elapsed_playback_time(), Some(21.0));
        assert_eq!(center.playback_rate(), Some(1.0));
        assert_eq!(center.now_playing_info().len(), 3);
        center.clear();
        assert!(center.now_playing_info().is_empty());
        assert_eq!(center.elapsed_playback_time(), None);
    }

    #[test]
    fn remote_commands_count_invocations_and_refuse_when_disabled() {
        let mut center = MPRemoteCommandCenter::shared();
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let calls2 = calls.clone();
        center
            .play
            .set_handler(Box::new(move || calls2.set(calls2.get() + 1)));
        assert!(center.play.invoke());
        assert!(center.play.invoke());
        assert_eq!(center.play.invocations(), 2);
        assert_eq!(calls.get(), 2);
        center.pause.enabled = false;
        assert!(!center.pause.invoke());
        assert_eq!(center.pause.invocations(), 0);
        assert!(center
            .change_playback_position
            .invoke_with_value(Some(42.0)));
        assert_eq!(
            center.change_playback_position.last_value(),
            Some(42.0)
        );
        assert!(center.next_track.invoke());
        assert_eq!(center.next_track.invocations(), 1);
    }

    #[test]
    fn volume_view_clamps_and_toggles_flags() {
        let mut view = MPVolumeView::new();
        assert!(view.shows_volume_slider);
        assert!(view.shows_route_button);
        view.set_volume(2.0);
        assert_eq!(view.volume(), 1.0);
        view.set_volume(-1.0);
        assert_eq!(view.volume(), 0.0);
        view.set_volume(0.5);
        assert_eq!(view.volume(), 0.5);
        view.set_shows_volume_slider(false);
        view.set_shows_route_button(false);
        assert!(!view.shows_volume_slider);
        assert!(!view.shows_route_button);
    }
}
