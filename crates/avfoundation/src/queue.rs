//! AVFoundation round 3: the queue player and the player layer.
//!
//! Milestone 44. `AVQueuePlayer` plays `AVPlayerItem`s in
//! order: `advance()` moves the current item, and when an item
//! reaches its duration the player moves to the next one, at
//! the same rate, until the queue runs out. `AVPlayerLayer`
//! binds a player to a layer with a video gravity; it is ready
//! for display when the bound player has a video track frame at
//! its current time. No media is decoded and nothing here
//! makes sound.

use crate::video::VideoFrame;
use crate::{AVError, AVPlayer, AVPlayerItem, PlayerStatus};

/// How a video layer scales its video inside its bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoGravity {
    /// Fit inside, letterboxed.
    ResizeAspect,
    /// Fill, cropping the overflow.
    ResizeAspectFill,
    /// Stretch to fill.
    Resize,
}

/// A player over a queue of items, played in order.
#[derive(Debug)]
pub struct AVQueuePlayer {
    items: Vec<AVPlayerItem>,
    current: usize,
    rate: f32,
    items_played: u32,
}

impl AVQueuePlayer {
    pub fn new(items: Vec<AVPlayerItem>) -> Self {
        Self {
            items,
            current: 0,
            rate: 0.0,
            items_played: 0,
        }
    }

    pub fn items(&self) -> &[AVPlayerItem] {
        &self.items
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current_item(&self) -> Option<&AVPlayerItem> {
        self.items.get(self.current)
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn is_playing(&self) -> bool {
        self.rate > 0.0
    }

    pub fn current_time(&self) -> f64 {
        self.current_item().map_or(0.0, |i| i.current_time)
    }

    pub fn items_played(&self) -> u32 {
        self.items_played
    }

    pub fn play(&mut self) -> Result<(), AVError> {
        let Some(item) = self.items.get(self.current) else {
            return Err(AVError::NotReady);
        };
        if item.status != PlayerStatus::ReadyToPlay {
            return Err(AVError::NotReady);
        }
        if item.current_time >= item.duration() {
            self.items[self.current].current_time = 0.0;
        }
        self.rate = 1.0;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.rate = 0.0;
    }

    /// Advance the current item, crossing item boundaries: when
    /// an item ends, the remaining time carries into the next
    /// one at the same rate; when the queue runs out, stop.
    pub fn advance(&mut self, seconds: f64) {
        if self.rate <= 0.0 || seconds <= 0.0 {
            return;
        }
        let mut remaining = seconds * self.rate as f64;
        while remaining > 0.0 {
            let Some(item) = self.items.get_mut(self.current) else {
                self.rate = 0.0;
                return;
            };
            let left = item.duration() - item.current_time;
            if remaining < left {
                item.current_time += remaining;
                return;
            }
            remaining -= left;
            item.current_time = item.duration();
            self.items_played += 1;
            if self.current + 1 < self.items.len() {
                self.current += 1;
                self.items[self.current].current_time = 0.0;
            } else {
                self.rate = 0.0;
                return;
            }
        }
    }

    /// Skip to the next item, resetting its position. False
    /// when the current item is the last one.
    pub fn advance_to_next_item(&mut self) -> bool {
        if self.current + 1 >= self.items.len() {
            return false;
        }
        self.items_played += 1;
        self.current += 1;
        self.items[self.current].current_time = 0.0;
        true
    }

    pub fn insert_item(&mut self, item: AVPlayerItem, at: usize) -> Result<(), AVError> {
        if at > self.items.len() {
            return Err(AVError::UnknownTrack(at as u32));
        }
        let was_empty = self.items.is_empty();
        self.items.insert(at, item);
        // Inserting at or before the current item shifts it right.
        if !was_empty && at <= self.current {
            self.current += 1;
        }
        Ok(())
    }

    /// Remove the item at `at`. False when the index is out of
    /// range. Removing the current item stops playback.
    pub fn remove_item(&mut self, at: usize) -> bool {
        if at >= self.items.len() {
            return false;
        }
        self.items.remove(at);
        if at == self.current {
            self.rate = 0.0;
            if self.current >= self.items.len() && !self.items.is_empty() {
                self.current = self.items.len() - 1;
            }
        } else if at < self.current {
            self.current -= 1;
        }
        true
    }

    pub fn remove_all_items(&mut self) {
        self.items.clear();
        self.current = 0;
        self.rate = 0.0;
    }
}

/// A layer showing a player's video with a video gravity.
#[derive(Debug, Default)]
pub struct AVPlayerLayer {
    player: Option<AVPlayer>,
    video_gravity: VideoGravity,
}

impl Default for VideoGravity {
    fn default() -> Self {
        Self::ResizeAspect
    }
}

impl AVPlayerLayer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_player(&mut self, player: Option<AVPlayer>) {
        self.player = player;
    }

    pub fn player(&self) -> Option<&AVPlayer> {
        self.player.as_ref()
    }

    pub fn video_gravity(&self) -> VideoGravity {
        self.video_gravity
    }

    pub fn set_video_gravity(&mut self, gravity: VideoGravity) {
        self.video_gravity = gravity;
    }

    /// Ready when a player is bound and it has a video frame at
    /// its current time.
    pub fn ready_for_display(&self) -> bool {
        self.player
            .as_ref()
            .and_then(|p| p.current_video_frame())
            .is_some()
    }

    pub fn current_frame(&self) -> Option<VideoFrame> {
        self.player.as_ref()?.current_video_frame()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AVAsset, AVAssetTrack, TrackKind};

    fn item(duration: f64) -> AVPlayerItem {
        AVPlayerItem::new(AVAsset::new(
            duration,
            vec![AVAssetTrack {
                id: 1,
                kind: TrackKind::Video,
                duration,
            }],
        ))
    }

    #[test]
    fn queue_player_plays_items_in_order() {
        let mut player = AVQueuePlayer::new(vec![item(10.0), item(10.0), item(10.0)]);
        assert!(player.play().is_ok());
        assert!(player.is_playing());
        player.advance(10.0);
        assert_eq!(player.current_index(), 1);
        assert_eq!(player.current_time(), 0.0);
        assert_eq!(player.items_played(), 1);
        assert!(player.is_playing());
        player.advance(10.0);
        assert_eq!(player.current_index(), 2);
        player.advance(10.0);
        assert_eq!(player.current_index(), 2);
        assert!(!player.is_playing());
        assert_eq!(player.items_played(), 3);
        assert_eq!(player.current_time(), 10.0);
    }

    #[test]
    fn queue_player_skips_and_inserts_and_removes() {
        let mut player = AVQueuePlayer::new(vec![item(10.0), item(20.0)]);
        assert!(player.advance_to_next_item());
        assert_eq!(player.current_index(), 1);
        assert_eq!(player.items_played(), 1);
        assert!(!player.advance_to_next_item());
        player.insert_item(item(5.0), 1).unwrap();
        assert_eq!(player.item_count(), 3);
        // Inserting before the current item shifts it.
        assert_eq!(player.current_index(), 2);
        assert!(player.insert_item(item(5.0), 99).is_err());
        assert!(player.remove_item(0));
        assert_eq!(player.current_index(), 1);
        assert_eq!(player.item_count(), 2);
        assert!(!player.remove_item(99));
        player.remove_all_items();
        assert_eq!(player.item_count(), 0);
        assert!(player.play().is_err());
    }

    #[test]
    fn queue_player_refuses_items_that_are_not_ready() {
        let mut player = AVQueuePlayer::new(vec![AVPlayerItem::new(AVAsset::new(0.0, vec![]))]);
        assert!(player.play().is_err());
        assert!(!player.is_playing());
        player.pause();
        player.advance(5.0);
        assert_eq!(player.current_time(), 0.0);
    }

    #[test]
    fn player_layer_ready_when_a_frame_exists() {
        let mut player = AVPlayer::new(item(10.0));
        let track = crate::video::AVVideoTrack::new(1, 2.0, 4, 4, 2);
        player.set_video_track(track);
        player.play().unwrap();
        let mut layer = AVPlayerLayer::new();
        assert!(!layer.ready_for_display());
        assert_eq!(layer.video_gravity(), VideoGravity::ResizeAspect);
        layer.set_video_gravity(VideoGravity::ResizeAspectFill);
        layer.set_player(Some(player));
        assert!(layer.ready_for_display());
        assert!(layer.current_frame().is_some());
        layer.set_player(None);
        assert!(!layer.ready_for_display());
    }
}
