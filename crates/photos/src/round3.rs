//! Photos round 6: library statistics and asset search, named
//! edit pipelines with pixel adjustments, album organizing, and
//! batched change/export requests.
//!
//! Everything runs over the real library: statistics count the
//! fetched assets, pipelines apply the real `EditTransform`
//! pixel operations step by step, adjustments rewrite real RGBA
//! pixels, organizing uses the library's own albums, and
//! exports encode real PNG bytes.

use crate::editing::{apply_edit, EditTransform};
use crate::requests::PHAssetChangeRequest;
use crate::{MediaType, PHPhotoLibrary, PhotoError, UIImage};
use std::collections::HashMap;

// ------------------------------------------------------------ library round 3

/// Library-wide counts: assets by media type, favorites,
/// hidden assets, total image pixels, and the creation-date
/// span. Dates are `None` for an empty library.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryStats3 {
    pub total: usize,
    pub images: usize,
    pub videos: usize,
    pub audio: usize,
    pub favorites: usize,
    pub hidden: usize,
    pub total_pixels: u64,
    pub earliest_creation: Option<f64>,
    pub latest_creation: Option<f64>,
}

impl LibraryStats3 {
    pub fn compute(library: &PHPhotoLibrary) -> Result<Self, PhotoError> {
        let assets = library.fetch_assets()?;
        let mut stats = LibraryStats3 {
            total: assets.len(),
            images: 0,
            videos: 0,
            audio: 0,
            favorites: 0,
            hidden: 0,
            total_pixels: 0,
            earliest_creation: None,
            latest_creation: None,
        };
        for asset in assets {
            match asset.media_type {
                MediaType::Image => {
                    stats.images += 1;
                    stats.total_pixels += asset.width as u64 * asset.height as u64;
                }
                MediaType::Video => stats.videos += 1,
                MediaType::Audio => stats.audio += 1,
            }
            if asset.is_favorite {
                stats.favorites += 1;
            }
            if asset.is_hidden {
                stats.hidden += 1;
            }
            stats.earliest_creation = Some(
                stats
                    .earliest_creation
                    .map_or(asset.creation_date, |e| e.min(asset.creation_date)),
            );
            stats.latest_creation = Some(
                stats
                    .latest_creation
                    .map_or(asset.creation_date, |l| l.max(asset.creation_date)),
            );
        }
        Ok(stats)
    }
}

/// An asset search: every set filter must match. Hidden assets
/// are excluded unless `include_hidden` is set, the way the
/// Photos app keeps them out of ordinary fetches. Results are
/// asset ids ordered by creation date, then id.
#[derive(Debug, Clone, Default)]
pub struct AssetSearch3 {
    pub media_type: Option<MediaType>,
    pub favorites_only: bool,
    pub include_hidden: bool,
    pub min_width: Option<u32>,
    pub min_height: Option<u32>,
    pub created_after: Option<f64>,
    pub created_before: Option<f64>,
}

impl AssetSearch3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn media_type(mut self, media_type: MediaType) -> Self {
        self.media_type = Some(media_type);
        self
    }

    pub fn favorites_only(mut self) -> Self {
        self.favorites_only = true;
        self
    }

    pub fn include_hidden(mut self) -> Self {
        self.include_hidden = true;
        self
    }

    pub fn min_dimensions(mut self, width: u32, height: u32) -> Self {
        self.min_width = Some(width);
        self.min_height = Some(height);
        self
    }

    pub fn created_between(mut self, after: f64, before: f64) -> Self {
        self.created_after = Some(after);
        self.created_before = Some(before);
        self
    }

    pub fn run(&self, library: &PHPhotoLibrary) -> Result<Vec<u64>, PhotoError> {
        let mut matches: Vec<(f64, u64)> = library
            .fetch_assets()?
            .into_iter()
            .filter(|asset| {
                if let Some(media_type) = self.media_type {
                    if asset.media_type != media_type {
                        return false;
                    }
                }
                if self.favorites_only && !asset.is_favorite {
                    return false;
                }
                if !self.include_hidden && asset.is_hidden {
                    return false;
                }
                if let Some(min_width) = self.min_width {
                    if asset.width < min_width {
                        return false;
                    }
                }
                if let Some(min_height) = self.min_height {
                    if asset.height < min_height {
                        return false;
                    }
                }
                if let Some(after) = self.created_after {
                    if asset.creation_date < after {
                        return false;
                    }
                }
                if let Some(before) = self.created_before {
                    if asset.creation_date > before {
                        return false;
                    }
                }
                true
            })
            .map(|asset| (asset.creation_date, asset.id))
            .collect();
        matches.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        Ok(matches.into_iter().map(|(_, id)| id).collect())
    }
}

// ------------------------------------------------------------ editing round 3

/// A named sequence of edit steps. Steps run in order over the
/// real pixel transforms; a failing step reports its index and
/// name, so an editor can point at the step that broke instead
/// of a bare dimension error.
#[derive(Debug, Clone, Default)]
pub struct EditPipeline3 {
    steps: Vec<(String, EditTransform)>,
}

impl EditPipeline3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, name: &str, transform: EditTransform) {
        self.steps.push((name.to_string(), transform));
    }

    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    pub fn step_names(&self) -> Vec<&str> {
        self.steps.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// The dimensions after the whole pipeline, computed from
    /// the transforms alone. A crop that does not fit the
    /// dimensions at its step fails the same way `run` fails.
    pub fn output_dimensions(
        &self,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32), PhotoError> {
        let (mut w, mut h) = (width, height);
        for (index, (name, transform)) in self.steps.iter().enumerate() {
            match *transform {
                EditTransform::Crop {
                    x,
                    y,
                    width: cw,
                    height: ch,
                } => {
                    if cw == 0
                        || ch == 0
                        || x.checked_add(cw).map_or(true, |end| end > w)
                        || y.checked_add(ch).map_or(true, |end| end > h)
                    {
                        return Err(step_error(index, name, "crop does not fit"));
                    }
                    w = cw;
                    h = ch;
                }
                EditTransform::Rotate { quarter_turns } => {
                    if quarter_turns.rem_euclid(4) % 2 == 1 {
                        std::mem::swap(&mut w, &mut h);
                    }
                }
                EditTransform::FlipHorizontal | EditTransform::FlipVertical => {}
            }
        }
        Ok((w, h))
    }

    /// Run the pipeline over an image, step by step.
    pub fn run(&self, image: &UIImage) -> Result<UIImage, PhotoError> {
        let mut current = image.clone();
        for (index, (name, transform)) in self.steps.iter().enumerate() {
            current = apply_edit(&current, &[*transform])
                .map_err(|e| step_error(index, name, &e.to_string()))?;
        }
        Ok(current)
    }
}

fn step_error(index: usize, name: &str, message: &str) -> PhotoError {
    PhotoError::InvalidImageData(format!("step {index} ({name}): {message}"))
}

/// Per-pixel color adjustments over real RGBA pixels. Alpha is
/// never touched. Brightness adds a signed delta with clamping;
/// contrast scales around mid-gray 128; grayscale uses the
/// Rec. 601 luminance weights.
pub struct ImageAdjust3;

impl ImageAdjust3 {
    pub fn brightness(image: &UIImage, delta: i16) -> UIImage {
        let mut pixels = image.pixels.clone();
        for chunk in pixels.chunks_exact_mut(4) {
            for channel in &mut chunk[..3] {
                *channel = (*channel as i16 + delta).clamp(0, 255) as u8;
            }
        }
        UIImage {
            width: image.width,
            height: image.height,
            pixels,
        }
    }

    pub fn contrast(image: &UIImage, factor: f32) -> UIImage {
        let mut pixels = image.pixels.clone();
        for chunk in pixels.chunks_exact_mut(4) {
            for channel in &mut chunk[..3] {
                let adjusted = (*channel as f32 - 128.0) * factor + 128.0;
                *channel = adjusted.round().clamp(0.0, 255.0) as u8;
            }
        }
        UIImage {
            width: image.width,
            height: image.height,
            pixels,
        }
    }

    pub fn grayscale(image: &UIImage) -> UIImage {
        let mut pixels = image.pixels.clone();
        for chunk in pixels.chunks_exact_mut(4) {
            let luminance =
                (0.299 * chunk[0] as f32 + 0.587 * chunk[1] as f32 + 0.114 * chunk[2] as f32)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            chunk[0] = luminance;
            chunk[1] = luminance;
            chunk[2] = luminance;
        }
        UIImage {
            width: image.width,
            height: image.height,
            pixels,
        }
    }

    /// The mean luminance of the image, 0..=255.
    pub fn mean_luminance(image: &UIImage) -> f64 {
        if image.pixels.is_empty() {
            return 0.0;
        }
        let total: f64 = image
            .pixels
            .chunks_exact(4)
            .map(|chunk| {
                0.299 * chunk[0] as f64 + 0.587 * chunk[1] as f64 + 0.114 * chunk[2] as f64
            })
            .sum();
        total / (image.width as f64 * image.height as f64)
    }
}

// ------------------------------------------------------------ albums round 3

/// The outcome of one organize pass: each album's title and
/// its member count after organizing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizeReport3 {
    pub albums: Vec<(String, usize)>,
}

impl OrganizeReport3 {
    pub fn count_for(&self, title: &str) -> usize {
        self.albums
            .iter()
            .find(|(t, _)| t == title)
            .map(|(_, count)| *count)
            .unwrap_or(0)
    }
}

/// Organizes a library into albums it creates and remembers:
/// by media type ("Images", "Videos") and by favorite flag
/// ("Favorites"). Organizing again reuses the same albums, and
/// the library dedupes membership, so a second pass changes
/// nothing.
#[derive(Debug, Default)]
pub struct AlbumOrganizer3 {
    albums: HashMap<String, u64>,
}

impl AlbumOrganizer3 {
    pub fn new() -> Self {
        Self::default()
    }

    fn album_id(
        &mut self,
        library: &mut PHPhotoLibrary,
        title: &str,
    ) -> Result<u64, PhotoError> {
        if let Some(id) = self.albums.get(title) {
            return Ok(*id);
        }
        let id = library.create_album(title)?;
        self.albums.insert(title.to_string(), id);
        Ok(id)
    }

    fn fill(
        &mut self,
        library: &mut PHPhotoLibrary,
        title: &str,
        asset_ids: &[u64],
    ) -> Result<usize, PhotoError> {
        let album = self.album_id(library, title)?;
        for id in asset_ids {
            library.add_asset_to_collection(album, *id)?;
        }
        Ok(library.fetch_collection_assets(album)?.len())
    }

    /// Group every asset into "Images" or "Videos" by media
    /// type. Audio assets join neither.
    pub fn organize_by_type(
        &mut self,
        library: &mut PHPhotoLibrary,
    ) -> Result<OrganizeReport3, PhotoError> {
        let assets = library.fetch_assets()?;
        let images: Vec<u64> = assets
            .iter()
            .filter(|a| a.media_type == MediaType::Image)
            .map(|a| a.id)
            .collect();
        let videos: Vec<u64> = assets
            .iter()
            .filter(|a| a.media_type == MediaType::Video)
            .map(|a| a.id)
            .collect();
        let image_count = self.fill(library, "Images", &images)?;
        let video_count = self.fill(library, "Videos", &videos)?;
        Ok(OrganizeReport3 {
            albums: vec![
                ("Images".to_string(), image_count),
                ("Videos".to_string(), video_count),
            ],
        })
    }

    /// Group every favorite asset into "Favorites".
    pub fn organize_favorites(
        &mut self,
        library: &mut PHPhotoLibrary,
    ) -> Result<OrganizeReport3, PhotoError> {
        let favorites: Vec<u64> = library
            .fetch_assets()?
            .into_iter()
            .filter(|a| a.is_favorite)
            .map(|a| a.id)
            .collect();
        let count = self.fill(library, "Favorites", &favorites)?;
        Ok(OrganizeReport3 {
            albums: vec![("Favorites".to_string(), count)],
        })
    }
}

// ------------------------------------------------------------ requests round 3

/// The outcome of a batch change: how many requests applied,
/// and the failures as (asset id, error message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchReport3 {
    pub succeeded: usize,
    pub failures: Vec<(u64, String)>,
}

/// A batch of asset change requests, performed in order. A
/// failing request is recorded and the batch continues, the
/// way a `performChanges` block reports per-request errors
/// without rolling back the rest.
#[derive(Debug, Default)]
pub struct BatchChange3 {
    requests: Vec<PHAssetChangeRequest>,
}

impl BatchChange3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, request: PHAssetChangeRequest) {
        self.requests.push(request);
    }

    pub fn request_count(&self) -> usize {
        self.requests.len()
    }

    pub fn perform(&self, library: &mut PHPhotoLibrary) -> BatchReport3 {
        let mut report = BatchReport3 {
            succeeded: 0,
            failures: Vec::new(),
        };
        for request in &self.requests {
            match request.perform(library) {
                Ok(()) => report.succeeded += 1,
                Err(e) => report.failures.push((request.asset_id, e.to_string())),
            }
        }
        report
    }
}

/// The outcome of an export batch: exported assets as (id, PNG
/// byte count), failures as (id, error message), and the total
/// exported bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport3 {
    pub exported: Vec<(u64, usize)>,
    pub failures: Vec<(u64, String)>,
    pub total_bytes: usize,
}

/// A queue of PNG exports. Processing encodes each queued
/// asset's image to real PNG bytes; assets without image data
/// and unknown ids are recorded as failures.
#[derive(Debug, Default)]
pub struct ExportQueue3 {
    queue: Vec<u64>,
}

impl ExportQueue3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, asset_id: u64) {
        self.queue.push(asset_id);
    }

    pub fn queued_count(&self) -> usize {
        self.queue.len()
    }

    pub fn process(&mut self, library: &PHPhotoLibrary) -> ExportReport3 {
        let queue = std::mem::take(&mut self.queue);
        let mut report = ExportReport3 {
            exported: Vec::new(),
            failures: Vec::new(),
            total_bytes: 0,
        };
        for id in queue {
            match library.asset(id) {
                Ok(asset) => match &asset.image {
                    Some(image) => {
                        let bytes = image.png_data();
                        report.total_bytes += bytes.len();
                        report.exported.push((id, bytes.len()));
                    }
                    None => report
                        .failures
                        .push((id, "asset has no image data".to_string())),
                },
                Err(e) => report.failures.push((id, e.to_string())),
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> PHPhotoLibrary {
        let mut library = PHPhotoLibrary::new();
        library.request_authorization();
        library
    }

    fn patterned(width: u32, height: u32) -> UIImage {
        // Pixel (x, y) holds [x, y, 0, 255] so every move is visible.
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                pixels.extend_from_slice(&[x as u8, y as u8, 0, 255]);
            }
        }
        UIImage::new(width, height, pixels).unwrap()
    }

    #[test]
    fn library_stats_counts_assets() {
        let mut library = library();
        let first = library.save_image(patterned(2, 2)).unwrap();
        library.save_image(patterned(4, 4)).unwrap();
        library.save_video(1920, 1080).unwrap();
        PHAssetChangeRequest::new(first)
            .set_favorite(true)
            .perform(&mut library)
            .unwrap();
        let second = library.fetch_assets().unwrap()[1].id;
        PHAssetChangeRequest::new(second)
            .set_hidden(true)
            .perform(&mut library)
            .unwrap();

        let stats = LibraryStats3::compute(&library).unwrap();
        assert_eq!(stats.total, 3);
        assert_eq!(stats.images, 2);
        assert_eq!(stats.videos, 1);
        assert_eq!(stats.audio, 0);
        assert_eq!(stats.favorites, 1);
        assert_eq!(stats.hidden, 1);
        assert_eq!(stats.total_pixels, 4 + 16);
        assert_eq!(stats.earliest_creation, Some(1_700_000_000.0));
        assert_eq!(stats.latest_creation, Some(1_700_000_000.0));
    }

    #[test]
    fn asset_search_filters_and_sorts() {
        let mut library = library();
        let small = library.save_image(patterned(2, 2)).unwrap();
        let big = library.save_image(patterned(8, 8)).unwrap();
        let video = library.save_video(640, 480).unwrap();
        PHAssetChangeRequest::new(big)
            .set_favorite(true)
            .perform(&mut library)
            .unwrap();
        PHAssetChangeRequest::new(small)
            .set_hidden(true)
            .perform(&mut library)
            .unwrap();

        // Hidden assets are out by default.
        let found = AssetSearch3::new().run(&library).unwrap();
        assert_eq!(found, vec![big, video]);
        let found = AssetSearch3::new().include_hidden().run(&library).unwrap();
        assert_eq!(found, vec![small, big, video]);
        let found = AssetSearch3::new()
            .media_type(MediaType::Image)
            .include_hidden()
            .run(&library)
            .unwrap();
        assert_eq!(found, vec![small, big]);
        let found = AssetSearch3::new().favorites_only().run(&library).unwrap();
        assert_eq!(found, vec![big]);
        let found = AssetSearch3::new()
            .min_dimensions(4, 4)
            .include_hidden()
            .run(&library)
            .unwrap();
        assert_eq!(found, vec![big, video]);
        let found = AssetSearch3::new()
            .created_between(1_800_000_000.0, 1_900_000_000.0)
            .run(&library)
            .unwrap();
        assert!(found.is_empty());
    }

    #[test]
    fn edit_pipeline_applies_named_steps() {
        let image = patterned(4, 4);
        let mut pipeline = EditPipeline3::new();
        pipeline.add(
            "crop",
            EditTransform::Crop {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            },
        );
        pipeline.add("flip", EditTransform::FlipHorizontal);
        assert_eq!(pipeline.step_count(), 2);
        assert_eq!(pipeline.step_names(), vec!["crop", "flip"]);
        assert_eq!(pipeline.output_dimensions(4, 4).unwrap(), (2, 2));

        let edited = pipeline.run(&image).unwrap();
        assert_eq!((edited.width, edited.height), (2, 2));
        // Crop kept (1,1),(2,1),(1,2),(2,2); the flip swaps columns.
        assert_eq!(edited.pixel(0, 0), Some([2, 1, 0, 255]));
        assert_eq!(edited.pixel(1, 0), Some([1, 1, 0, 255]));
        assert_eq!(edited.pixel(0, 1), Some([2, 2, 0, 255]));

        // A crop that does not fit names its step.
        let mut bad = EditPipeline3::new();
        bad.add("ok", EditTransform::FlipVertical);
        bad.add(
            "too-big",
            EditTransform::Crop {
                x: 0,
                y: 0,
                width: 9,
                height: 9,
            },
        );
        let err = bad.run(&image).unwrap_err();
        assert!(err.to_string().contains("step 1 (too-big)"), "got: {err}");
        assert!(bad.output_dimensions(4, 4).is_err());
    }

    #[test]
    fn pipeline_output_dimensions_tracks_rotate() {
        let mut pipeline = EditPipeline3::new();
        pipeline.add("turn", EditTransform::Rotate { quarter_turns: 1 });
        assert_eq!(pipeline.output_dimensions(4, 2).unwrap(), (2, 4));
        pipeline.add("turn-back", EditTransform::Rotate { quarter_turns: 3 });
        assert_eq!(pipeline.output_dimensions(4, 2).unwrap(), (4, 2));
        let image = patterned(4, 2);
        let edited = pipeline.run(&image).unwrap();
        assert_eq!((edited.width, edited.height), (4, 2));
        assert_eq!(edited.pixel(0, 0), Some([0, 0, 0, 255]));
    }

    #[test]
    fn image_adjustments_are_exact() {
        let image = UIImage::new(2, 1, vec![100, 150, 200, 255, 250, 10, 0, 128]).unwrap();

        let brighter = ImageAdjust3::brightness(&image, 10);
        assert_eq!(brighter.pixel(0, 0), Some([110, 160, 210, 255]));
        // 250 + 10 clamps to 255; alpha is untouched.
        assert_eq!(brighter.pixel(1, 0), Some([255, 20, 10, 128]));

        let darker = ImageAdjust3::brightness(&image, -30);
        assert_eq!(darker.pixel(0, 0), Some([70, 120, 170, 255]));
        assert_eq!(darker.pixel(1, 0), Some([220, 0, 0, 128]));

        // Contrast 2.0 around 128: (100-128)*2+128 = 72.
        let contrasted = ImageAdjust3::contrast(&image, 2.0);
        assert_eq!(contrasted.pixel(0, 0), Some([72, 172, 255, 255]));

        // Luminance of (100,150,200) is 140.75, rounding to 141.
        let gray = ImageAdjust3::grayscale(&image);
        assert_eq!(gray.pixel(0, 0), Some([141, 141, 141, 255]));
        let mean = ImageAdjust3::mean_luminance(&image);
        assert!((mean - (140.75 + 80.6) / 2.0).abs() < 0.1, "got {mean}");
    }

    #[test]
    fn album_organizer_groups_by_type_and_favorites() {
        let mut library = library();
        let image_a = library.save_image(patterned(2, 2)).unwrap();
        library.save_image(patterned(2, 2)).unwrap();
        library.save_video(320, 240).unwrap();
        PHAssetChangeRequest::new(image_a)
            .set_favorite(true)
            .perform(&mut library)
            .unwrap();

        let mut organizer = AlbumOrganizer3::new();
        let report = organizer.organize_by_type(&mut library).unwrap();
        assert_eq!(report.count_for("Images"), 2);
        assert_eq!(report.count_for("Videos"), 1);
        // Organizing again reuses the albums and adds nothing.
        let report = organizer.organize_by_type(&mut library).unwrap();
        assert_eq!(report.count_for("Images"), 2);
        assert_eq!(library.collection_titles().unwrap().len(), 2);

        let report = organizer.organize_favorites(&mut library).unwrap();
        assert_eq!(report.count_for("Favorites"), 1);
        let titles = library.collection_titles().unwrap();
        assert!(titles.iter().any(|t| t == "Favorites"));
    }

    #[test]
    fn batch_change_reports_per_request_results() {
        let mut library = library();
        let first = library.save_image(patterned(2, 2)).unwrap();
        let second = library.save_image(patterned(2, 2)).unwrap();

        let mut batch = BatchChange3::new();
        batch.add(PHAssetChangeRequest::new(first).set_favorite(true));
        batch.add(PHAssetChangeRequest::new(999).set_favorite(true));
        batch.add(PHAssetChangeRequest::new(second).set_hidden(true));
        assert_eq!(batch.request_count(), 3);

        let report = batch.perform(&mut library);
        assert_eq!(report.succeeded, 2);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].0, 999);
        assert!(library.asset(first).unwrap().is_favorite);
        assert!(library.asset(second).unwrap().is_hidden);
    }

    #[test]
    fn export_queue_exports_pngs_and_records_failures() {
        let mut library = library();
        let image = library.save_image(patterned(4, 4)).unwrap();
        let video = library.save_video(320, 240).unwrap();

        let mut queue = ExportQueue3::new();
        queue.enqueue(image);
        queue.enqueue(video);
        queue.enqueue(999);
        assert_eq!(queue.queued_count(), 3);

        let report = queue.process(&library);
        assert_eq!(report.exported.len(), 1);
        assert_eq!(report.exported[0].0, image);
        assert!(report.exported[0].1 > 8);
        assert_eq!(report.total_bytes, report.exported[0].1);
        assert_eq!(report.failures.len(), 2);
        assert_eq!(report.failures[0].0, video);
        assert!(report.failures[0].1.contains("no image data"));
        assert_eq!(report.failures[1].0, 999);
        // The queue drains.
        assert_eq!(queue.queued_count(), 0);
    }
}
