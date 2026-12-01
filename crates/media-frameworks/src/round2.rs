//! AVKit and CoreImage round 2: presenting a player view,
//! picture-in-picture sessions, filter chains and presets, image
//! histograms, and cropping.
//!
//! Milestone 64. No video is produced and no GPU is involved:
//! the presenter is a state machine over the controller from
//! Milestone 20, PiP sessions are timed on the caller-driven
//! clock, and the image work is pixel math over `CIImage`.

use crate::avkit::{AVPictureInPictureController, AVPlayerViewController, VideoGravity};
use crate::coreimage::{CIContext, CIImage, CIFilter};
use crate::MediaFrameworksError;
use avfoundation::AVPlayer;

/// Present/dismiss and fullscreen state around an
/// `AVPlayerViewController`, with a log of gravity changes.
#[derive(Debug)]
pub struct PlayerViewPresenter {
    controller: AVPlayerViewController,
    presented: bool,
    fullscreen: bool,
    gravity_log: Vec<VideoGravity>,
    overlays: Vec<String>,
}

impl PlayerViewPresenter {
    pub fn new() -> Self {
        Self {
            controller: AVPlayerViewController::new(),
            presented: false,
            fullscreen: false,
            gravity_log: vec![VideoGravity::ResizeAspect],
            overlays: Vec::new(),
        }
    }

    pub fn set_player(&mut self, player: AVPlayer) {
        self.controller.set_player(player);
    }

    pub fn controller(&self) -> &AVPlayerViewController {
        &self.controller
    }

    pub fn controller_mut(&mut self) -> &mut AVPlayerViewController {
        &mut self.controller
    }

    /// Present the view. Presenting twice is a no-op.
    pub fn present(&mut self) {
        self.presented = true;
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
        self.fullscreen = false;
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    /// Enter fullscreen. Only works while presented.
    pub fn enter_fullscreen(&mut self) -> Result<(), MediaFrameworksError> {
        if !self.presented {
            return Err(MediaFrameworksError::PlayerNotReady);
        }
        self.fullscreen = true;
        Ok(())
    }

    pub fn exit_fullscreen(&mut self) {
        self.fullscreen = false;
    }

    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Change the video gravity, recording the change.
    pub fn set_gravity(&mut self, gravity: VideoGravity) {
        self.controller.video_gravity = gravity;
        self.gravity_log.push(gravity);
    }

    pub fn gravity(&self) -> VideoGravity {
        self.controller.video_gravity
    }

    pub fn gravity_log(&self) -> &[VideoGravity] {
        &self.gravity_log
    }

    /// Add a named content-overlay view. Duplicates are ignored.
    pub fn add_overlay(&mut self, name: &str) {
        if !self.overlays.iter().any(|o| o == name) {
            self.overlays.push(name.to_string());
        }
    }

    pub fn remove_overlay(&mut self, name: &str) -> bool {
        let before = self.overlays.len();
        self.overlays.retain(|o| o != name);
        self.overlays.len() < before
    }

    pub fn overlay_count(&self) -> usize {
        self.overlays.len()
    }

    pub fn ready_for_display(&self) -> bool {
        self.controller.ready_for_display()
    }
}

/// One picture-in-picture session: start and stop times on the
/// caller-driven clock, plus the events the controller emitted.
#[derive(Debug, Clone, PartialEq)]
pub struct PiPSession {
    pub started_at: f64,
    pub ended_at: Option<f64>,
}

impl PiPSession {
    pub fn duration(&self, now: f64) -> f64 {
        self.ended_at.unwrap_or(now) - self.started_at
    }
}

/// Timed PiP sessions over an `AVPictureInPictureController`,
/// with an auto-start flag for backgrounding.
#[derive(Debug)]
pub struct PiPSessionTracker {
    controller: AVPictureInPictureController,
    clock: f64,
    sessions: Vec<PiPSession>,
    auto_start_on_background: bool,
}

impl PiPSessionTracker {
    pub fn new() -> Self {
        Self {
            controller: AVPictureInPictureController::new(),
            clock: 0.0,
            sessions: Vec::new(),
            auto_start_on_background: false,
        }
    }

    pub fn set_player(&mut self, player: AVPlayer) {
        self.controller.set_player(player);
    }

    pub fn controller(&self) -> &AVPictureInPictureController {
        &self.controller
    }

    pub fn advance(&mut self, seconds: f64) {
        self.clock += seconds;
    }

    pub fn now(&self) -> f64 {
        self.clock
    }

    pub fn set_auto_start_on_background(&mut self, auto_start: bool) {
        self.auto_start_on_background = auto_start;
    }

    /// Start PiP now. Fails when the controller refuses, and a
    /// failed start opens no session.
    pub fn start(&mut self) -> Result<(), MediaFrameworksError> {
        self.controller.start_picture_in_picture()?;
        self.sessions.push(PiPSession {
            started_at: self.clock,
            ended_at: None,
        });
        Ok(())
    }

    /// Stop PiP now, closing the open session.
    pub fn stop(&mut self) -> Result<(), MediaFrameworksError> {
        self.controller.stop_picture_in_picture()?;
        if let Some(session) = self.sessions.iter_mut().rev().find(|s| s.ended_at.is_none()) {
            session.ended_at = Some(self.clock);
        }
        Ok(())
    }

    /// The app went to the background: start PiP when auto-start
    /// is on and PiP is possible.
    pub fn backgrounded(&mut self) -> Result<bool, MediaFrameworksError> {
        if !self.auto_start_on_background {
            return Ok(false);
        }
        if !self.controller.is_picture_in_picture_possible() {
            return Ok(false);
        }
        self.start()?;
        Ok(true)
    }

    pub fn is_active(&self) -> bool {
        self.controller.is_picture_in_picture_active()
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Total time spent in PiP across finished sessions plus the
    /// open one, if any.
    pub fn total_pip_time(&self) -> f64 {
        self.sessions.iter().map(|s| s.duration(self.clock)).sum()
    }
}

/// A list of filters applied in order to one image.
#[derive(Debug, Default)]
pub struct FilterChain {
    filters: Vec<CIFilter>,
}

impl FilterChain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(mut self, filter: CIFilter) -> Self {
        self.filters.push(filter);
        self
    }

    pub fn len(&self) -> usize {
        self.filters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.filters.iter().map(|f| f.name()).collect()
    }

    /// Apply every filter in order. An empty chain returns the
    /// input unchanged.
    pub fn apply(&self, image: &CIImage) -> Result<CIImage, MediaFrameworksError> {
        let mut current = image.clone();
        for filter in &self.filters {
            current = filter.apply(&current)?;
        }
        Ok(current)
    }

    /// Render the chain through a `CIContext`.
    pub fn render(&self, _context: &CIContext, image: &CIImage) -> Result<coregraphics::CGImage, MediaFrameworksError> {
        Ok(self.apply(image)?.into_cg_image())
    }
}

/// Named filter presets: fixed chains with the parameters an
/// app would use for a look.
pub struct FilterPreset;

impl FilterPreset {
    /// Warm the image: sepia plus a small exposure lift.
    pub fn warm() -> FilterChain {
        FilterChain::new()
            .push(CIFilter::SepiaTone { intensity: 0.8 })
            .push(CIFilter::ExposureAdjust { ev: 0.2 })
    }

    /// Soften the image: a light blur.
    pub fn soft() -> FilterChain {
        FilterChain::new().push(CIFilter::GaussianBlur { radius: 2.0 })
    }

    /// Invert the image.
    pub fn invert() -> FilterChain {
        FilterChain::new().push(CIFilter::ColorInvert)
    }

    /// Look a preset up by name. Unknown names are a typed error.
    pub fn named(name: &str) -> Result<FilterChain, MediaFrameworksError> {
        match name {
            "warm" => Ok(Self::warm()),
            "soft" => Ok(Self::soft()),
            "invert" => Ok(Self::invert()),
            other => Err(MediaFrameworksError::UnknownFilter(other.to_string())),
        }
    }
}

/// Per-channel histograms over a `CIImage`.
#[derive(Debug)]
pub struct ImageHistogram {
    red: [u32; 256],
    green: [u32; 256],
    blue: [u32; 256],
    alpha: [u32; 256],
    pixels: usize,
}

impl ImageHistogram {
    pub fn from_image(image: &CIImage) -> Self {
        let mut histogram = Self {
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
            alpha: [0; 256],
            pixels: 0,
        };
        for y in 0..image.height() {
            for x in 0..image.width() {
                if let Some(px) = image.pixel(x, y) {
                    histogram.red[px[0] as usize] += 1;
                    histogram.green[px[1] as usize] += 1;
                    histogram.blue[px[2] as usize] += 1;
                    histogram.alpha[px[3] as usize] += 1;
                    histogram.pixels += 1;
                }
            }
        }
        histogram
    }

    /// The 256-bin histogram for channel 0-3 (red, green, blue,
    /// alpha). Out-of-range channels read as empty.
    pub fn channel_hist(&self, channel: usize) -> &[u32; 256] {
        match channel {
            0 => &self.red,
            1 => &self.green,
            2 => &self.blue,
            3 => &self.alpha,
            _ => &[0; 256],
        }
    }

    pub fn pixel_count(&self) -> usize {
        self.pixels
    }

    /// Mean brightness across RGB, 0-255.
    pub fn mean_brightness(&self) -> f64 {
        if self.pixels == 0 {
            return 0.0;
        }
        let total: u64 = (0..256)
            .map(|v| {
                (self.red[v] as u64 + self.green[v] as u64 + self.blue[v] as u64) * v as u64
            })
            .sum();
        total as f64 / (self.pixels as f64 * 3.0)
    }

    /// True when the mean brightness is under 64.
    pub fn is_mostly_dark(&self) -> bool {
        self.mean_brightness() < 64.0
    }

    /// The channel with the highest mean value: 0 red, 1 green,
    /// 2 blue. Alpha does not count.
    pub fn dominant_channel(&self) -> usize {
        let means = [0, 1, 2].map(|c| {
            let hist = self.channel_hist(c);
            let total: u64 = (0..256).map(|v| hist[v] as u64 * v as u64).sum();
            total as f64 / self.pixels.max(1) as f64
        });
        means
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap())
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
}

/// Crop a `CIImage` to a rectangle. Out-of-bounds crops are a
/// typed error, not a clipped result.
pub fn crop_image(
    image: &CIImage,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
) -> Result<CIImage, MediaFrameworksError> {
    if x + width > image.width() || y + height > image.height() {
        return Err(MediaFrameworksError::InvalidImage(format!(
            "crop {x},{y} {width}x{height} exceeds {}x{}",
            image.width(),
            image.height()
        )));
    }
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in y..y + height {
        for col in x..x + width {
            let px = image.pixel(col, row).unwrap_or([0, 0, 0, 0]);
            pixels.extend_from_slice(&px);
        }
    }
    CIImage::from_rgba(width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use avfoundation::{AVAsset, AVPlayerItem};

    fn solid(width: usize, height: usize, px: [u8; 4]) -> CIImage {
        let mut pixels = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            pixels.extend_from_slice(&px);
        }
        CIImage::from_rgba(width, height, pixels).unwrap()
    }

    fn ready_player() -> AVPlayer {
        AVPlayer::new(AVPlayerItem::new(AVAsset::new(10.0, vec![])))
    }

    #[test]
    fn presenter_state_machine_and_gravity_log() {
        let mut presenter = PlayerViewPresenter::new();
        assert!(!presenter.is_presented());
        assert!(presenter.enter_fullscreen().is_err());
        presenter.present();
        assert!(presenter.is_presented());
        presenter.enter_fullscreen().unwrap();
        assert!(presenter.is_fullscreen());
        presenter.set_gravity(VideoGravity::ResizeAspectFill);
        presenter.set_gravity(VideoGravity::Resize);
        assert_eq!(presenter.gravity(), VideoGravity::Resize);
        assert_eq!(
            presenter.gravity_log(),
            &[
                VideoGravity::ResizeAspect,
                VideoGravity::ResizeAspectFill,
                VideoGravity::Resize
            ]
        );
        presenter.add_overlay("caption");
        presenter.add_overlay("caption");
        presenter.add_overlay("watermark");
        assert_eq!(presenter.overlay_count(), 2);
        assert!(presenter.remove_overlay("caption"));
        assert!(!presenter.remove_overlay("caption"));
        assert_eq!(presenter.overlay_count(), 1);
        presenter.dismiss();
        assert!(!presenter.is_presented());
        assert!(!presenter.is_fullscreen());
    }

    #[test]
    fn presenter_ready_for_display_needs_ready_player() {
        let mut presenter = PlayerViewPresenter::new();
        assert!(!presenter.ready_for_display());
        presenter.set_player(ready_player());
        assert!(presenter.ready_for_display());
        presenter.controller_mut().play().unwrap();
        assert!(presenter.controller().is_playing());
        presenter.controller_mut().advance(4.0);
        assert!((presenter.controller().current_time() - 4.0).abs() < 1e-9);
    }

    #[test]
    fn pip_sessions_time_and_auto_start() {
        let mut tracker = PiPSessionTracker::new();
        tracker.set_player(ready_player());
        tracker.start().unwrap();
        assert!(tracker.is_active());
        tracker.advance(5.0);
        tracker.stop().unwrap();
        assert!(!tracker.is_active());
        assert_eq!(tracker.session_count(), 1);
        assert!((tracker.total_pip_time() - 5.0).abs() < 1e-9);
        // Backgrounding does nothing with auto-start off.
        tracker.advance(1.0);
        assert!(!tracker.backgrounded().unwrap());
        assert_eq!(tracker.session_count(), 1);
        tracker.set_auto_start_on_background(true);
        assert!(tracker.backgrounded().unwrap());
        assert_eq!(tracker.session_count(), 2);
        tracker.advance(3.0);
        tracker.stop().unwrap();
        assert!((tracker.total_pip_time() - 8.0).abs() < 1e-9);
    }

    #[test]
    fn pip_start_without_player_fails_without_session() {
        let mut tracker = PiPSessionTracker::new();
        assert!(tracker.start().is_err());
        assert_eq!(tracker.session_count(), 0);
    }

    #[test]
    fn filter_chain_applies_in_order_and_names() {
        let image = solid(1, 1, [10, 20, 30, 255]);
        let chain = FilterChain::new()
            .push(CIFilter::ColorInvert)
            .push(CIFilter::ColorInvert);
        assert_eq!(chain.names(), vec!["CIColorInvert", "CIColorInvert"]);
        // Inverting twice returns the original pixel.
        let out = chain.apply(&image).unwrap();
        assert_eq!(out.pixel(0, 0), Some([10, 20, 30, 255]));
        // An empty chain is the identity.
        assert_eq!(
            FilterChain::new().apply(&image).unwrap().pixel(0, 0),
            Some([10, 20, 30, 255])
        );
        let rendered = chain.render(&CIContext::new(), &image).unwrap();
        assert_eq!(rendered.width, 1);
    }

    #[test]
    fn filter_presets_by_name() {
        assert_eq!(FilterPreset::named("warm").unwrap().names().len(), 2);
        assert_eq!(FilterPreset::named("soft").unwrap().names(), vec!["CIGaussianBlur"]);
        assert_eq!(
            FilterPreset::named("invert").unwrap().names(),
            vec!["CIColorInvert"]
        );
        assert!(FilterPreset::named("noir").is_err());
        // Warm on [100, 150, 200]: sepia at 0.8 gives
        // [174, 167, 147], then +0.2 EV scales by 2^0.2.
        let image = solid(1, 1, [100, 150, 200, 255]);
        let out = FilterPreset::warm().apply(&image).unwrap();
        assert_eq!(out.pixel(0, 0), Some([200, 192, 169, 255]));
    }

    #[test]
    fn histogram_counts_mean_and_dominant_channel() {
        // Two red pixels, one green, one blue.
        let mut pixels = Vec::new();
        pixels.extend_from_slice(&[255, 0, 0, 255]);
        pixels.extend_from_slice(&[255, 0, 0, 255]);
        pixels.extend_from_slice(&[0, 255, 0, 255]);
        pixels.extend_from_slice(&[0, 0, 255, 255]);
        let image = CIImage::from_rgba(2, 2, pixels).unwrap();
        let histogram = ImageHistogram::from_image(&image);
        assert_eq!(histogram.pixel_count(), 4);
        assert_eq!(histogram.channel_hist(0)[255], 2);
        assert_eq!(histogram.channel_hist(1)[255], 1);
        assert_eq!(histogram.channel_hist(2)[255], 1);
        assert_eq!(histogram.channel_hist(4)[0], 0);
        // Mean brightness: (255+255+255+255) / 12 = 85.
        assert!((histogram.mean_brightness() - 85.0).abs() < 1e-9);
        assert!(!histogram.is_mostly_dark());
        assert_eq!(histogram.dominant_channel(), 0);
        let black = ImageHistogram::from_image(&solid(2, 2, [0, 0, 0, 255]));
        assert_eq!(black.mean_brightness(), 0.0);
        assert!(black.is_mostly_dark());
        assert_eq!(ImageHistogram::from_image(&solid(1, 1, [0, 0, 0, 0])).pixel_count(), 1);
    }

    #[test]
    fn crop_image_bounds_checked() {
        let image = solid(4, 4, [10, 20, 30, 255]);
        let cropped = crop_image(&image, 1, 1, 2, 2).unwrap();
        assert_eq!(cropped.width(), 2);
        assert_eq!(cropped.height(), 2);
        assert_eq!(cropped.pixel(0, 0), Some([10, 20, 30, 255]));
        assert!(crop_image(&image, 3, 3, 2, 2).is_err());
        assert!(crop_image(&image, 0, 0, 5, 1).is_err());
    }
}
