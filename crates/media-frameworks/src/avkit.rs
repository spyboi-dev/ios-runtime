//! AVKit: `AVPlayerViewController` and
//! `AVPictureInPictureController`.
//!
//! Both wrap an `AVPlayer` from AVFoundation. No video is
//! produced on this VM: the player tracks playback state over an
//! in-memory item, and time advances through `advance()`. The
//! picture-in-picture controller is a state machine with the
//! delegate events a real app observes: will/did start, will/did
//! stop, and failed to start with an error.

use crate::MediaFrameworksError;
use avfoundation::{AVError, AVPlayer};

/// How the video fills its view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoGravity {
    #[default]
    ResizeAspect,
    ResizeAspectFill,
    Resize,
}

/// A view controller that presents an `AVPlayer` with playback
/// controls. `ready_for_display` is true once the player has a
/// ready item; playing without a player is a typed error.
#[derive(Debug)]
pub struct AVPlayerViewController {
    player: Option<AVPlayer>,
    pub shows_playback_controls: bool,
    pub enters_full_screen_when_playback_begins: bool,
    pub allows_picture_in_picture_playback: bool,
    pub video_gravity: VideoGravity,
}

impl Default for AVPlayerViewController {
    fn default() -> Self {
        Self::new()
    }
}

impl AVPlayerViewController {
    pub fn new() -> Self {
        Self {
            player: None,
            shows_playback_controls: true,
            enters_full_screen_when_playback_begins: false,
            allows_picture_in_picture_playback: false,
            video_gravity: VideoGravity::ResizeAspect,
        }
    }

    pub fn set_player(&mut self, player: AVPlayer) {
        self.player = Some(player);
    }

    pub fn player(&self) -> Option<&AVPlayer> {
        self.player.as_ref()
    }

    /// True once the player has a ready item. A controller with
    /// no player is never ready to display.
    pub fn ready_for_display(&self) -> bool {
        match &self.player {
            Some(player) => player.item.status == avfoundation::PlayerStatus::ReadyToPlay,
            None => false,
        }
    }

    pub fn play(&mut self) -> Result<(), MediaFrameworksError> {
        let Some(player) = self.player.as_mut() else {
            return Err(MediaFrameworksError::NoPlayer);
        };
        player.play().map_err(|e| match e {
            AVError::NotReady => MediaFrameworksError::PlayerNotReady,
            other => MediaFrameworksError::InvalidImage(other.to_string()),
        })
    }

    pub fn pause(&mut self) {
        if let Some(player) = self.player.as_mut() {
            player.pause();
        }
    }

    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.is_playing())
    }

    pub fn current_time(&self) -> f64 {
        self.player.as_ref().map(|p| p.current_time()).unwrap_or(0.0)
    }

    pub fn seek(&mut self, time: f64) {
        if let Some(player) = self.player.as_mut() {
            player.seek(time);
        }
    }

    /// Advance playback time, at the player's rate, through the
    /// caller-driven clock.
    pub fn advance(&mut self, seconds: f64) {
        if let Some(player) = self.player.as_mut() {
            player.advance(seconds);
        }
    }
}

/// Picture-in-picture state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PiPState {
    #[default]
    Inactive,
    Active,
}

/// A picture-in-picture controller for an `AVPlayer`. Starting
/// requires a ready player and an inactive controller; stopping
/// requires an active one. Every transition records the delegate
/// event a real app would receive, in order. `set_fail_next_start`
/// makes the next start fail with the given error, so the
/// failure path is testable.
#[derive(Debug)]
pub struct AVPictureInPictureController {
    player: Option<AVPlayer>,
    state: PiPState,
    fail_next: Option<String>,
    events: Vec<String>,
}

impl Default for AVPictureInPictureController {
    fn default() -> Self {
        Self::new()
    }
}

impl AVPictureInPictureController {
    pub fn new() -> Self {
        Self {
            player: None,
            state: PiPState::Inactive,
            fail_next: None,
            events: Vec::new(),
        }
    }

    /// PiP is supported on iPhone and iPad in the model.
    pub fn is_picture_in_picture_supported() -> bool {
        true
    }

    pub fn set_player(&mut self, player: AVPlayer) {
        self.player = Some(player);
    }

    pub fn is_picture_in_picture_active(&self) -> bool {
        self.state == PiPState::Active
    }

    /// A start is possible when a ready player is attached and
    /// PiP is not already active.
    pub fn is_picture_in_picture_possible(&self) -> bool {
        match &self.player {
            Some(player) => {
                player.item.status == avfoundation::PlayerStatus::ReadyToPlay
                    && self.state == PiPState::Inactive
            }
            None => false,
        }
    }

    /// Make the next `start_picture_in_picture` fail with
    /// `error`, recording the delegate failure event.
    pub fn set_fail_next_start(&mut self, error: &str) {
        self.fail_next = Some(error.to_string());
    }

    pub fn start_picture_in_picture(&mut self) -> Result<(), MediaFrameworksError> {
        if self.state == PiPState::Active {
            return Err(MediaFrameworksError::AlreadyActive);
        }
        if let Some(error) = self.fail_next.take() {
            self.events.push(format!(
                "pictureInPictureController:failedToStartPictureInPictureWithError:{error}"
            ));
            return Err(MediaFrameworksError::InvalidImage(error));
        }
        if !self.is_picture_in_picture_possible() {
            let reason = if self.player.is_none() {
                "no player"
            } else {
                "player not ready"
            };
            self.events.push(format!(
                "pictureInPictureController:failedToStartPictureInPictureWithError:{reason}"
            ));
            return Err(if self.player.is_none() {
                MediaFrameworksError::NoPlayer
            } else {
                MediaFrameworksError::PlayerNotReady
            });
        }
        self.events
            .push("pictureInPictureControllerWillStartPictureInPicture:".to_string());
        self.state = PiPState::Active;
        self.events
            .push("pictureInPictureControllerDidStartPictureInPicture:".to_string());
        Ok(())
    }

    pub fn stop_picture_in_picture(&mut self) -> Result<(), MediaFrameworksError> {
        if self.state != PiPState::Active {
            return Err(MediaFrameworksError::NotActive);
        }
        self.events
            .push("pictureInPictureControllerWillStopPictureInPicture:".to_string());
        self.state = PiPState::Inactive;
        self.events
            .push("pictureInPictureControllerDidStopPictureInPicture:".to_string());
        Ok(())
    }

    /// Delegate events recorded so far, in order.
    pub fn events(&self) -> &[String] {
        &self.events
    }

    pub fn take_events(&mut self) -> Vec<String> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avfoundation::{AVAsset, AVPlayerItem};

    fn ready_player(duration: f64) -> AVPlayer {
        let asset = AVAsset::new(duration, vec![]);
        AVPlayer::new(AVPlayerItem::new(asset))
    }

    #[test]
    fn player_view_controller_plays_and_seeks() {
        let mut vc = AVPlayerViewController::new();
        assert!(!vc.ready_for_display());
        assert!(matches!(vc.play(), Err(MediaFrameworksError::NoPlayer)));
        vc.set_player(ready_player(10.0));
        assert!(vc.ready_for_display());
        vc.play().unwrap();
        assert!(vc.is_playing());
        vc.advance(4.0);
        assert_eq!(vc.current_time(), 4.0);
        vc.seek(2.0);
        assert_eq!(vc.current_time(), 2.0);
        vc.pause();
        assert!(!vc.is_playing());
    }

    #[test]
    fn player_view_controller_rejects_unready_item() {
        let mut vc = AVPlayerViewController::new();
        let asset = AVAsset::new(0.0, vec![]);
        vc.set_player(AVPlayer::new(AVPlayerItem::new(asset)));
        assert!(!vc.ready_for_display());
        assert!(matches!(
            vc.play(),
            Err(MediaFrameworksError::PlayerNotReady)
        ));
    }

    #[test]
    fn pip_start_stop_records_delegate_events_in_order() {
        let mut pip = AVPictureInPictureController::new();
        assert!(AVPictureInPictureController::is_picture_in_picture_supported());
        assert!(!pip.is_picture_in_picture_possible());
        assert!(matches!(
            pip.start_picture_in_picture(),
            Err(MediaFrameworksError::NoPlayer)
        ));
        pip.set_player(ready_player(10.0));
        assert!(pip.is_picture_in_picture_possible());
        pip.start_picture_in_picture().unwrap();
        assert!(pip.is_picture_in_picture_active());
        assert!(!pip.is_picture_in_picture_possible());
        assert!(matches!(
            pip.start_picture_in_picture(),
            Err(MediaFrameworksError::AlreadyActive)
        ));
        pip.stop_picture_in_picture().unwrap();
        assert!(!pip.is_picture_in_picture_active());
        assert!(matches!(
            pip.stop_picture_in_picture(),
            Err(MediaFrameworksError::NotActive)
        ));
        assert_eq!(
            pip.events(),
            [
                "pictureInPictureController:failedToStartPictureInPictureWithError:no player",
                "pictureInPictureControllerWillStartPictureInPicture:",
                "pictureInPictureControllerDidStartPictureInPicture:",
                "pictureInPictureControllerWillStopPictureInPicture:",
                "pictureInPictureControllerDidStopPictureInPicture:",
            ]
        );
    }

    #[test]
    fn pip_fail_next_start_reports_the_error() {
        let mut pip = AVPictureInPictureController::new();
        pip.set_player(ready_player(10.0));
        pip.set_fail_next_start("audio session interrupted");
        let err = pip.start_picture_in_picture().unwrap_err();
        assert!(matches!(err, MediaFrameworksError::InvalidImage(_)));
        assert!(!pip.is_picture_in_picture_active());
        assert_eq!(
            pip.events(),
            ["pictureInPictureController:failedToStartPictureInPictureWithError:audio session interrupted"]
        );
        // The failure is one-shot: the next start works.
        pip.start_picture_in_picture().unwrap();
        assert!(pip.is_picture_in_picture_active());
    }
}
