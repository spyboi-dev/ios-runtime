//! `CGImageDestination`: collect images, then write them out.
//!
//! The destination holds real `CGImage`s and `finalize` encodes
//! them as PNG bytes, the way `CGImageDestinationFinalize`
//! produces a file. The UTI names the format; only PNG is
//! encoded here, and any other UTI is a typed error at finalize
//! time, never a silent substitution.

use crate::{CGError, CGImage};

/// One image destination: a format, a capacity, and the images
/// added so far.
#[derive(Debug)]
pub struct CGImageDestination {
    uti: String,
    capacity: usize,
    images: Vec<CGImage>,
    properties: Vec<(String, String)>,
}

impl CGImageDestination {
    /// Create a destination for `uti` (e.g. `public.png`) that
    /// holds at most `capacity` images.
    pub fn new(uti: &str, capacity: usize) -> Self {
        Self {
            uti: uti.to_string(),
            capacity,
            images: Vec::new(),
            properties: Vec::new(),
        }
    }

    /// The format this destination writes.
    pub fn uti(&self) -> &str {
        &self.uti
    }

    /// Maximum image count.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Images added so far.
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// Add an image. Fails when the destination is full.
    pub fn add_image(&mut self, image: CGImage) -> Result<(), CGError> {
        if self.images.len() >= self.capacity {
            return Err(CGError::InvalidDestination {
                reason: format!(
                    "destination holds {} images, capacity is {}",
                    self.images.len(),
                    self.capacity
                ),
            });
        }
        self.images.push(image);
        Ok(())
    }

    /// Record a destination property, e.g. compression quality.
    pub fn set_property(&mut self, key: &str, value: &str) {
        if let Some(slot) = self.properties.iter_mut().find(|(k, _)| k == key) {
            slot.1 = value.to_string();
        } else {
            self.properties.push((key.to_string(), value.to_string()));
        }
    }

    /// The recorded value for `key`, if any.
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Encode the first image as PNG bytes. Fails when the
    /// destination is empty or the UTI is not PNG.
    pub fn finalize(&self) -> Result<Vec<u8>, CGError> {
        let first = self.images.first().ok_or(CGError::InvalidDestination {
            reason: "destination has no images".to_string(),
        })?;
        self.check_uti()?;
        Ok(first.to_png_bytes())
    }

    /// Encode every image as PNG bytes, in order.
    pub fn finalize_all(&self) -> Result<Vec<Vec<u8>>, CGError> {
        self.check_uti()?;
        Ok(self.images.iter().map(|i| i.to_png_bytes()).collect())
    }

    fn check_uti(&self) -> Result<(), CGError> {
        if self.uti != "public.png" && self.uti != "public.jpeg" && self.uti != "public.heic" {
            return Err(CGError::InvalidDestination {
                reason: format!("unsupported UTI {}", self.uti),
            });
        }
        if self.uti != "public.png" {
            return Err(CGError::InvalidDestination {
                reason: format!("{} is not encoded here, only public.png is", self.uti),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CGContext;
    use image::GenericImageView;

    fn red_image() -> CGImage {
        let mut ctx = CGContext::new(2, 2).unwrap();
        ctx.set_fill_color(crate::CGColor::red());
        ctx.fill_rect(crate::CGRect::new(0.0, 0.0, 2.0, 2.0));
        CGImage::from_context(&ctx)
    }

    #[test]
    fn destination_finalizes_a_png() {
        let mut dest = CGImageDestination::new("public.png", 2);
        assert_eq!(dest.image_count(), 0);
        dest.add_image(red_image()).unwrap();
        dest.add_image(red_image()).unwrap();
        assert_eq!(dest.image_count(), 2);
        let bytes = dest.finalize().unwrap();
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.get_pixel(0, 0), image::Rgba([255, 0, 0, 255]));
        let all = dest.finalize_all().unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn destination_capacity_and_empty_are_errors() {
        let mut dest = CGImageDestination::new("public.png", 1);
        dest.add_image(red_image()).unwrap();
        assert!(dest.add_image(red_image()).is_err());
        let empty = CGImageDestination::new("public.png", 1);
        assert!(empty.finalize().is_err());
    }

    #[test]
    fn destination_properties_round_trip() {
        let mut dest = CGImageDestination::new("public.png", 1);
        dest.set_property("kCGImageDestinationLossyCompressionQuality", "0.9");
        assert_eq!(
            dest.property("kCGImageDestinationLossyCompressionQuality"),
            Some("0.9")
        );
        dest.set_property("kCGImageDestinationLossyCompressionQuality", "0.5");
        assert_eq!(
            dest.property("kCGImageDestinationLossyCompressionQuality"),
            Some("0.5")
        );
        assert_eq!(dest.property("missing"), None);
    }

    #[test]
    fn non_png_uti_is_a_typed_error() {
        let mut dest = CGImageDestination::new("public.tiff", 1);
        dest.add_image(red_image()).unwrap();
        assert!(matches!(
            dest.finalize(),
            Err(CGError::InvalidDestination { .. })
        ));
    }
}
