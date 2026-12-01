//! AVKit and CoreImage.
//!
//! Milestone 20. `AVPlayerViewController` presents an `AVPlayer`
//! with playback controls, fullscreen behavior, and a
//! picture-in-picture flag; `AVPictureInPictureController` runs
//! the PiP state machine (inactive, starting, active, stopping)
//! with the delegate events a real app observes, including a
//! fail-next path for a start that cannot happen. CoreImage
//! filters run on the CPU over RGBA buffers: color invert, sepia
//! tone, a box blur standing in for Gaussian blur, and exposure
//! adjust. There is no video output on this VM and no GPU: the
//! filters are pure pixel math with exact asserts, and playback
//! time advances through the same caller-driven clock
//! AVFoundation uses.

pub mod avkit;
pub mod coreimage;
pub mod round2;
pub mod round3;

pub use avkit::{AVPictureInPictureController, AVPlayerViewController, VideoGravity};
pub use coreimage::{CIContext, CIImage, CIFilter};
pub use round2::{
    crop_image, FilterChain, FilterPreset, ImageHistogram, PiPSession, PiPSessionTracker,
    PlayerViewPresenter,
};
pub use round3::{
    FilterStack3, ImageBatch3, PiPCorner3, PiPWindow3, PlayerControls3, StackEntry3,
};

use std::fmt;

/// Errors from AVKit and CoreImage.
#[derive(Debug)]
pub enum MediaFrameworksError {
    NoPlayer,
    PlayerNotReady,
    AlreadyActive,
    NotActive,
    InvalidImage(String),
    UnknownFilter(String),
}

impl fmt::Display for MediaFrameworksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPlayer => write!(f, "no player is attached"),
            Self::PlayerNotReady => write!(f, "the player item is not ready to play"),
            Self::AlreadyActive => write!(f, "picture in picture is already active"),
            Self::NotActive => write!(f, "picture in picture is not active"),
            Self::InvalidImage(m) => write!(f, "invalid image: {m}"),
            Self::UnknownFilter(n) => write!(f, "unknown filter: {n}"),
        }
    }
}

impl std::error::Error for MediaFrameworksError {}
