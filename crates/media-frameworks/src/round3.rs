//! Round 3: player UI round 3, PiP round 3, filters round 3,
//! images round 3.
//!
//! The controls model drives a real `AVPlayerViewController`
//! (seek fractions map through the real item duration), the PiP
//! window geometry drives a real
//! `AVPictureInPictureController`, and the filter stack and
//! image batch run real `CIFilter` pixel math on `CIImage`
//! buffers. No video is produced; playback time advances through
//! the caller-driven clock, as everywhere in this crate.

use crate::avkit::{AVPictureInPictureController, AVPlayerViewController};
use crate::coreimage::{CIImage, CIFilter};
use crate::MediaFrameworksError;
use avfoundation::AVPlayer;

// ----------------------------------------------------------------
// Player UI round 3: transport controls
// ----------------------------------------------------------------

/// Transport controls over an `AVPlayerViewController`: play /
/// pause toggle, a seek bar mapping fraction to time through the
/// item's real duration, ±10 s skips clamped to the item, and
/// controls that auto-hide after an idle interval on the
/// caller-driven clock.
#[derive(Debug)]
pub struct PlayerControls3 {
    controller: AVPlayerViewController,
    idle_secs: f64,
    auto_hide_after: f64,
    controls_visible: bool,
    interactions: usize,
}

impl PlayerControls3 {
    pub fn new(auto_hide_after: f64) -> Self {
        Self {
            controller: AVPlayerViewController::new(),
            idle_secs: 0.0,
            auto_hide_after,
            controls_visible: true,
            interactions: 0,
        }
    }

    pub fn set_player(&mut self, player: AVPlayer) {
        self.controller.set_player(player);
    }

    pub fn controller(&self) -> &AVPlayerViewController {
        &self.controller
    }

    fn interact(&mut self) {
        self.idle_secs = 0.0;
        self.controls_visible = true;
        self.interactions += 1;
    }

    pub fn toggle_play_pause(&mut self) -> Result<(), MediaFrameworksError> {
        self.interact();
        if self.controller.is_playing() {
            self.controller.pause();
            Ok(())
        } else {
            self.controller.play()
        }
    }

    pub fn is_playing(&self) -> bool {
        self.controller.is_playing()
    }

    pub fn duration(&self) -> f64 {
        self.controller
            .player()
            .map(|p| p.item.duration())
            .unwrap_or(0.0)
    }

    pub fn current_time(&self) -> f64 {
        self.controller.current_time()
    }

    /// Seek-bar position as a fraction of the duration, 0..=1.
    pub fn seek_fraction(&self) -> f64 {
        let duration = self.duration();
        if duration <= 0.0 {
            return 0.0;
        }
        (self.current_time() / duration).clamp(0.0, 1.0)
    }

    /// Seek to a fraction of the duration. No player is a typed
    /// error; the fraction clamps to 0..=1.
    pub fn seek_to_fraction(&mut self, fraction: f64) -> Result<(), MediaFrameworksError> {
        if self.controller.player().is_none() {
            return Err(MediaFrameworksError::NoPlayer);
        }
        self.interact();
        self.controller.seek(fraction.clamp(0.0, 1.0) * self.duration());
        Ok(())
    }

    pub fn skip_forward(&mut self) -> Result<(), MediaFrameworksError> {
        if self.controller.player().is_none() {
            return Err(MediaFrameworksError::NoPlayer);
        }
        self.interact();
        let target = (self.current_time() + 10.0).min(self.duration());
        self.controller.seek(target);
        Ok(())
    }

    pub fn skip_backward(&mut self) -> Result<(), MediaFrameworksError> {
        if self.controller.player().is_none() {
            return Err(MediaFrameworksError::NoPlayer);
        }
        self.interact();
        let target = (self.current_time() - 10.0).max(0.0);
        self.controller.seek(target);
        Ok(())
    }

    /// Advance playback and the idle clock. Controls hide once
    /// the idle time reaches the auto-hide interval; any
    /// interaction shows them again and restarts the clock.
    pub fn advance(&mut self, seconds: f64) {
        self.controller.advance(seconds);
        self.idle_secs += seconds;
        if self.idle_secs >= self.auto_hide_after {
            self.controls_visible = false;
        }
    }

    pub fn controls_visible(&self) -> bool {
        self.controls_visible
    }

    pub fn show_controls(&mut self) {
        self.interact();
    }

    pub fn interactions(&self) -> usize {
        self.interactions
    }

    /// Remaining time, duration minus position.
    pub fn remaining(&self) -> f64 {
        (self.duration() - self.current_time()).max(0.0)
    }
}

// ----------------------------------------------------------------
// PiP round 3: window geometry
// ----------------------------------------------------------------

/// A screen corner the PiP window can anchor to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiPCorner3 {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// PiP window geometry over a real
/// `AVPictureInPictureController`: corner anchoring with a
/// margin, aspect-preserving resize inside the screen bounds,
/// and drag-and-snap to the nearest corner. Starting and
/// stopping PiP goes through the controller, so its state
/// machine and errors apply.
#[derive(Debug)]
pub struct PiPWindow3 {
    controller: AVPictureInPictureController,
    screen: (f64, f64),
    margin: f64,
    aspect: f64, // width / height
    width: f64,
    corner: PiPCorner3,
    position: (f64, f64), // top-left
}

impl PiPWindow3 {
    pub fn new(screen_width: f64, screen_height: f64, aspect: f64, width: f64) -> Self {
        let mut window = Self {
            controller: AVPictureInPictureController::new(),
            screen: (screen_width, screen_height),
            margin: 16.0,
            aspect,
            width,
            corner: PiPCorner3::BottomRight,
            position: (0.0, 0.0),
        };
        window.snap_to(window.corner);
        window
    }

    pub fn set_player(&mut self, player: AVPlayer) {
        self.controller.set_player(player);
    }

    pub fn controller(&self) -> &AVPictureInPictureController {
        &self.controller
    }

    pub fn height(&self) -> f64 {
        self.width / self.aspect
    }

    pub fn size(&self) -> (f64, f64) {
        (self.width, self.height())
    }

    pub fn position(&self) -> (f64, f64) {
        self.position
    }

    pub fn corner(&self) -> PiPCorner3 {
        self.corner
    }

    fn corner_position(&self, corner: PiPCorner3) -> (f64, f64) {
        let (sw, sh) = self.screen;
        let (w, h) = self.size();
        let m = self.margin;
        match corner {
            PiPCorner3::TopLeft => (m, m),
            PiPCorner3::TopRight => (sw - w - m, m),
            PiPCorner3::BottomLeft => (m, sh - h - m),
            PiPCorner3::BottomRight => (sw - w - m, sh - h - m),
        }
    }

    pub fn snap_to(&mut self, corner: PiPCorner3) {
        self.corner = corner;
        self.position = self.corner_position(corner);
    }

    /// Resize to `width`, keeping the aspect ratio and clamping
    /// so the window fits the screen with margins. The anchor
    /// corner stays fixed.
    pub fn resize(&mut self, width: f64) {
        let max_width = (self.screen.0 - 2.0 * self.margin).max(0.0);
        let max_height = (self.screen.1 - 2.0 * self.margin).max(0.0);
        self.width = width.clamp(0.0, max_width.min(max_height * self.aspect));
        self.position = self.corner_position(self.corner);
    }

    /// Drag the window's center to (cx, cy), clamped inside the
    /// screen, then snap to the nearest corner.
    pub fn drag_to(&mut self, cx: f64, cy: f64) {
        let (w, h) = self.size();
        let x = (cx - w / 2.0).clamp(0.0, (self.screen.0 - w).max(0.0));
        let y = (cy - h / 2.0).clamp(0.0, (self.screen.1 - h).max(0.0));
        self.position = (x, y);
        let corners = [
            PiPCorner3::TopLeft,
            PiPCorner3::TopRight,
            PiPCorner3::BottomLeft,
            PiPCorner3::BottomRight,
        ];
        let nearest = corners
            .into_iter()
            .min_by(|a, b| {
                let da = self.distance_to_corner(*a);
                let db = self.distance_to_corner(*b);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(self.corner);
        self.snap_to(nearest);
    }

    fn distance_to_corner(&self, corner: PiPCorner3) -> f64 {
        let (cx, cy) = self.corner_position(corner);
        let dx = self.position.0 - cx;
        let dy = self.position.1 - cy;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn start(&mut self) -> Result<(), MediaFrameworksError> {
        self.controller.start_picture_in_picture()
    }

    pub fn stop(&mut self) -> Result<(), MediaFrameworksError> {
        self.controller.stop_picture_in_picture()
    }

    pub fn is_active(&self) -> bool {
        self.controller.is_picture_in_picture_active()
    }
}

// ----------------------------------------------------------------
// Filters round 3: a named, bypassable stack
// ----------------------------------------------------------------

/// One entry in a filter stack: a name and a filter that can be
/// bypassed without removing it.
#[derive(Debug, Clone)]
pub struct StackEntry3 {
    pub name: String,
    pub filter: CIFilter,
    pub enabled: bool,
}

/// A named filter stack. Enabled entries apply in order;
/// bypassed entries are skipped. Applying to a batch reports
/// per-image results, so one bad image does not sink the batch.
#[derive(Debug, Clone, Default)]
pub struct FilterStack3 {
    entries: Vec<StackEntry3>,
}

impl FilterStack3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, name: &str, filter: CIFilter) {
        self.entries.push(StackEntry3 {
            name: name.to_string(),
            filter,
            enabled: true,
        });
    }

    pub fn entries(&self) -> &[StackEntry3] {
        &self.entries
    }

    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> bool {
        match self.entries.iter_mut().find(|e| e.name == name) {
            Some(entry) => {
                entry.enabled = enabled;
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.name != name);
        self.entries.len() != before
    }

    pub fn enabled_count(&self) -> usize {
        self.entries.iter().filter(|e| e.enabled).count()
    }

    /// Names of the enabled filters, in apply order.
    pub fn active_names(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|e| e.enabled)
            .map(|e| e.name.as_str())
            .collect()
    }

    pub fn apply(&self, image: &CIImage) -> Result<CIImage, MediaFrameworksError> {
        let mut current = image.clone();
        for entry in self.entries.iter().filter(|e| e.enabled) {
            current = entry.filter.apply(&current)?;
        }
        Ok(current)
    }

    /// Apply to every image; each result is independent.
    pub fn apply_batch(
        &self,
        images: &[CIImage],
    ) -> Vec<Result<CIImage, MediaFrameworksError>> {
        images.iter().map(|image| self.apply(image)).collect()
    }
}

// ----------------------------------------------------------------
// Images round 3: batch image operations
// ----------------------------------------------------------------

/// Batch image operations over `CIImage` pixels: resize-to-fit
/// (nearest neighbor), a contact sheet composing images into a
/// grid, per-image mean color, and FNV-1a checksums.
pub struct ImageBatch3;

impl ImageBatch3 {
    /// Resize to fit inside (max_width, max_height) keeping the
    /// aspect ratio; never upscales past the original size.
    pub fn resize_to_fit(
        image: &CIImage,
        max_width: usize,
        max_height: usize,
    ) -> Result<CIImage, MediaFrameworksError> {
        if max_width == 0 || max_height == 0 {
            return Err(MediaFrameworksError::InvalidImage(
                "fit bounds must be positive".to_string(),
            ));
        }
        let (w, h) = (image.width(), image.height());
        if w <= max_width && h <= max_height {
            return Ok(image.clone());
        }
        let scale = (max_width as f64 / w as f64).min(max_height as f64 / h as f64);
        let new_w = ((w as f64 * scale).floor() as usize).max(1);
        let new_h = ((h as f64 * scale).floor() as usize).max(1);
        Self::resize(image, new_w, new_h)
    }

    /// Nearest-neighbor resize to an exact size.
    pub fn resize(
        image: &CIImage,
        width: usize,
        height: usize,
    ) -> Result<CIImage, MediaFrameworksError> {
        if width == 0 || height == 0 {
            return Err(MediaFrameworksError::InvalidImage(
                "resize target must be positive".to_string(),
            ));
        }
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let src_y = y * image.height() / height;
            for x in 0..width {
                let src_x = x * image.width() / width;
                let px = image.pixel(src_x, src_y).unwrap_or([0, 0, 0, 0]);
                pixels.extend_from_slice(&px);
            }
        }
        CIImage::from_rgba(width, height, pixels)
    }

    /// Mean RGBA color over all pixels, per channel.
    pub fn mean_color(image: &CIImage) -> [f64; 4] {
        let mut sums = [0f64; 4];
        let count = (image.width() * image.height()) as f64;
        if count == 0.0 {
            return sums;
        }
        for y in 0..image.height() {
            for x in 0..image.width() {
                if let Some(px) = image.pixel(x, y) {
                    for (i, channel) in px.iter().enumerate() {
                        sums[i] += *channel as f64;
                    }
                }
            }
        }
        sums.map(|s| s / count)
    }

    /// FNV-1a checksum over the pixel bytes.
    pub fn checksum(image: &CIImage) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for y in 0..image.height() {
            for x in 0..image.width() {
                if let Some(px) = image.pixel(x, y) {
                    for byte in px {
                        hash ^= byte as u64;
                        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
            }
        }
        hash
    }

    /// Compose images into a grid contact sheet: `columns`
    /// across, each cell `cell_width` x `cell_height`, images
    /// resized to fit their cell and placed top-left. Empty
    /// cells stay transparent black. An empty input is a typed
    /// error.
    pub fn contact_sheet(
        images: &[CIImage],
        columns: usize,
        cell_width: usize,
        cell_height: usize,
    ) -> Result<CIImage, MediaFrameworksError> {
        if images.is_empty() || columns == 0 || cell_width == 0 || cell_height == 0 {
            return Err(MediaFrameworksError::InvalidImage(
                "contact sheet needs images and positive geometry".to_string(),
            ));
        }
        let rows = images.len().div_ceil(columns);
        let width = columns * cell_width;
        let height = rows * cell_height;
        let mut pixels = vec![0u8; width * height * 4];
        for (index, image) in images.iter().enumerate() {
            let fitted = Self::resize_to_fit(image, cell_width, cell_height)?;
            let origin_x = (index % columns) * cell_width;
            let origin_y = (index / columns) * cell_height;
            for y in 0..fitted.height() {
                for x in 0..fitted.width() {
                    let px = fitted.pixel(x, y).unwrap_or([0, 0, 0, 0]);
                    let off = (((origin_y + y) * width + (origin_x + x)) * 4) as usize;
                    pixels[off..off + 4].copy_from_slice(&px);
                }
            }
        }
        CIImage::from_rgba(width, height, pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avfoundation::{AVAsset, AVPlayerItem};

    fn ready_player(duration: f64) -> AVPlayer {
        AVPlayer::new(AVPlayerItem::new(AVAsset::new(duration, vec![])))
    }

    fn solid_image(width: usize, height: usize, pixel: [u8; 4]) -> CIImage {
        let mut pixels = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            pixels.extend_from_slice(&pixel);
        }
        CIImage::from_rgba(width, height, pixels).unwrap()
    }

    #[test]
    fn controls_toggle_and_seek_by_fraction() {
        let mut controls = PlayerControls3::new(3.0);
        assert!(matches!(
            controls.toggle_play_pause(),
            Err(MediaFrameworksError::NoPlayer)
        ));
        controls.set_player(ready_player(100.0));
        controls.toggle_play_pause().unwrap();
        assert!(controls.is_playing());
        controls.advance(25.0);
        assert_eq!(controls.current_time(), 25.0);
        assert_eq!(controls.seek_fraction(), 0.25);
        assert_eq!(controls.remaining(), 75.0);
        controls.seek_to_fraction(0.5).unwrap();
        assert_eq!(controls.current_time(), 50.0);
        controls.seek_to_fraction(2.0).unwrap(); // clamps to the end
        assert_eq!(controls.current_time(), 100.0);
        controls.toggle_play_pause().unwrap();
        assert!(!controls.is_playing());
    }

    #[test]
    fn controls_skips_clamp_and_auto_hide() {
        let mut controls = PlayerControls3::new(3.0);
        controls.set_player(ready_player(100.0));
        controls.toggle_play_pause().unwrap();
        controls.skip_forward().unwrap();
        assert_eq!(controls.current_time(), 10.0);
        controls.skip_backward().unwrap();
        controls.skip_backward().unwrap();
        assert_eq!(controls.current_time(), 0.0);
        // Idle 3 s: controls hide. An interaction shows them.
        controls.advance(3.0);
        assert!(!controls.controls_visible());
        controls.show_controls();
        assert!(controls.controls_visible());
        controls.advance(2.0);
        assert!(controls.controls_visible());
        assert!(controls.interactions() >= 4);
    }

    #[test]
    fn pip_window_corners_resize_and_snap() {
        // 400x800 screen, 16:9 window 160 wide -> 90 high.
        let mut window = PiPWindow3::new(400.0, 800.0, 16.0 / 9.0, 160.0);
        assert_eq!(window.size(), (160.0, 90.0));
        assert_eq!(window.corner(), PiPCorner3::BottomRight);
        assert_eq!(window.position(), (224.0, 694.0));
        window.snap_to(PiPCorner3::TopLeft);
        assert_eq!(window.position(), (16.0, 16.0));
        // Drag near the top-right: snaps there.
        window.drag_to(390.0, 30.0);
        assert_eq!(window.corner(), PiPCorner3::TopRight);
        assert_eq!(window.position(), (224.0, 16.0));
        // Resize wider than the screen: clamps to screen minus
        // margins (368 wide, height 207 fits).
        window.resize(1000.0);
        assert_eq!(window.size().0, 368.0);
        assert_eq!(window.position(), (16.0, 16.0));
    }

    #[test]
    fn pip_window_drives_the_controller() {
        let mut window = PiPWindow3::new(400.0, 800.0, 16.0 / 9.0, 160.0);
        assert!(matches!(window.start(), Err(MediaFrameworksError::NoPlayer)));
        window.set_player(ready_player(60.0));
        window.start().unwrap();
        assert!(window.is_active());
        assert!(matches!(
            window.start(),
            Err(MediaFrameworksError::AlreadyActive)
        ));
        window.stop().unwrap();
        assert!(!window.is_active());
        assert!(matches!(window.stop(), Err(MediaFrameworksError::NotActive)));
    }

    #[test]
    fn filter_stack_bypass_and_batch() {
        let mut stack = FilterStack3::new();
        stack.push("invert", CIFilter::ColorInvert);
        stack.push("exposure", CIFilter::ExposureAdjust { ev: 1.0 });
        assert_eq!(stack.active_names(), vec!["invert", "exposure"]);
        let image = solid_image(2, 2, [100, 50, 0, 255]);
        // Invert -> [155, 205, 255]; exposure x2 clamps -> [255, 255, 255].
        let out = stack.apply(&image).unwrap();
        assert_eq!(out.pixel(0, 0), Some([255, 255, 255, 255]));
        // Bypass exposure: invert only.
        assert!(stack.set_enabled("exposure", false));
        assert_eq!(stack.enabled_count(), 1);
        let out = stack.apply(&image).unwrap();
        assert_eq!(out.pixel(0, 0), Some([155, 205, 255, 255]));
        assert!(!stack.set_enabled("nope", true));
        assert!(stack.remove("invert"));
        let batch = stack.apply_batch(&[image.clone(), image]);
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().all(|r| r.is_ok()));
        assert_eq!(batch[0].as_ref().unwrap().pixel(0, 0), Some([100, 50, 0, 255]));
    }

    #[test]
    fn image_batch_resize_to_fit() {
        let image = solid_image(100, 50, [10, 20, 30, 255]);
        let fitted = ImageBatch3::resize_to_fit(&image, 40, 40).unwrap();
        assert_eq!((fitted.width(), fitted.height()), (40, 20));
        assert_eq!(fitted.pixel(0, 0), Some([10, 20, 30, 255]));
        // Already fits: returned at original size, never upscaled.
        let same = ImageBatch3::resize_to_fit(&image, 200, 200).unwrap();
        assert_eq!((same.width(), same.height()), (100, 50));
        assert!(ImageBatch3::resize_to_fit(&image, 0, 40).is_err());
    }

    #[test]
    fn image_batch_mean_color_and_checksum() {
        // 2x1: black and white -> mean 127.5 per color channel.
        let image = CIImage::from_rgba(2, 1, vec![0, 0, 0, 255, 255, 255, 255, 255]).unwrap();
        assert_eq!(ImageBatch3::mean_color(&image), [127.5, 127.5, 127.5, 255.0]);
        let same = image.clone();
        assert_eq!(ImageBatch3::checksum(&image), ImageBatch3::checksum(&same));
        let different = solid_image(2, 1, [1, 0, 0, 255]);
        assert_ne!(ImageBatch3::checksum(&image), ImageBatch3::checksum(&different));
    }

    #[test]
    fn image_batch_contact_sheet() {
        let red = solid_image(10, 10, [255, 0, 0, 255]);
        let green = solid_image(10, 10, [0, 255, 0, 255]);
        let blue = solid_image(10, 10, [0, 0, 255, 255]);
        let sheet = ImageBatch3::contact_sheet(&[red, green, blue], 2, 10, 10).unwrap();
        assert_eq!((sheet.width(), sheet.height()), (20, 20));
        assert_eq!(sheet.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(sheet.pixel(15, 0), Some([0, 255, 0, 255]));
        assert_eq!(sheet.pixel(0, 15), Some([0, 0, 255, 255]));
        // The empty fourth cell stays transparent black.
        assert_eq!(sheet.pixel(15, 15), Some([0, 0, 0, 0]));
        assert!(ImageBatch3::contact_sheet(&[], 2, 10, 10).is_err());
    }
}
