//! EXIF metadata from a JPEG file.
//!
//! Finds the APP1 `Exif` segment, then parses the TIFF header
//! and IFD0: byte order II (little-endian) or MM (big-endian),
//! SHORT/LONG/ASCII values. Only IFD0 is read; GPS and EXIF
//! sub-IFDs are not followed. A file with no EXIF segment
//! parses to an empty `ExifData`, not an error.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExifError {
    NotJpeg,
    BadTiff { reason: String },
}

impl fmt::Display for ExifError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotJpeg => write!(f, "not a JPEG file"),
            Self::BadTiff { reason } => write!(f, "bad TIFF header: {reason}"),
        }
    }
}

impl std::error::Error for ExifError {}

/// The IFD0 fields this parser reads. All optional: a field
/// the file does not carry is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExifData {
    /// 1 is upright, 3 is 180 degrees, 6 is 90 clockwise,
    /// 8 is 90 counter-clockwise.
    pub orientation: Option<u16>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub datetime: Option<String>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
}

impl ExifData {
    /// Parse the EXIF segment of a JPEG. Missing EXIF is an
    /// empty result, not an error.
    pub fn parse_jpeg(bytes: &[u8]) -> Result<Self, ExifError> {
        if bytes.len() < 2 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
            return Err(ExifError::NotJpeg);
        }
        let Some(tiff) = find_exif_segment(bytes) else {
            return Ok(Self::default());
        };
        Self::parse_tiff(tiff)
    }

    fn parse_tiff(tiff: &[u8]) -> Result<Self, ExifError> {
        if tiff.len() < 8 {
            return Err(ExifError::BadTiff {
                reason: "TIFF header is shorter than 8 bytes".to_string(),
            });
        }
        let little = match &tiff[0..2] {
            b"II" => true,
            b"MM" => false,
            _ => {
                return Err(ExifError::BadTiff {
                    reason: "bad byte-order mark".to_string(),
                })
            }
        };
        let r = Reader { data: tiff, little };
        if r.u16(2) != 42 {
            return Err(ExifError::BadTiff {
                reason: "bad TIFF magic 42".to_string(),
            });
        }
        let ifd0 = r.u32(4) as usize;
        let count = r.u16(ifd0) as usize;
        let mut out = Self::default();
        for i in 0..count {
            let e = ifd0 + 2 + i * 12;
            if e + 12 > tiff.len() {
                break;
            }
            let tag = r.u16(e);
            let ty = r.u16(e + 2);
            let n = r.u32(e + 4) as usize;
            let value_at = |r: &Reader| -> usize {
                let size = type_size(ty) * n;
                if size <= 4 {
                    e + 8
                } else {
                    r.u32(e + 8) as usize
                }
            };
            let at = value_at(&r);
            match tag {
                0x0112 => out.orientation = Some(r.u16(at)),
                0x010F => out.make = Some(r.ascii(at, n)),
                0x0110 => out.model = Some(r.ascii(at, n)),
                0x0132 => out.datetime = Some(r.ascii(at, n)),
                0x0100 => out.image_width = Some(r.u32_value(ty, at)),
                0x0101 => out.image_height = Some(r.u32_value(ty, at)),
                _ => {}
            }
        }
        Ok(out)
    }
}

fn type_size(ty: u16) -> usize {
    match ty {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

/// Find the APP1 segment whose payload starts with
/// `Exif\0\0` and return the TIFF bytes after it.
fn find_exif_segment(bytes: &[u8]) -> Option<&[u8]> {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        if marker == 0xDA {
            return None;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            i += 2;
            continue;
        }
        if i + 4 > bytes.len() {
            return None;
        }
        let len = ((bytes[i + 2] as usize) << 8) | bytes[i + 3] as usize;
        if len < 2 || i + 2 + len > bytes.len() {
            return None;
        }
        let payload = &bytes[i + 4..i + 2 + len];
        if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
            return Some(&payload[6..]);
        }
        i += 2 + len;
    }
    None
}

struct Reader<'a> {
    data: &'a [u8],
    little: bool,
}

impl<'a> Reader<'a> {
    fn u16(&self, at: usize) -> u16 {
        let b = self.data.get(at..at + 2).unwrap_or(&[0, 0]);
        if self.little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        }
    }

    fn u32(&self, at: usize) -> u32 {
        let b = self.data.get(at..at + 4).unwrap_or(&[0, 0, 0, 0]);
        if self.little {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        }
    }

    fn u32_value(&self, ty: u16, at: usize) -> u32 {
        if ty == 3 {
            self.u16(at) as u32
        } else {
            self.u32(at)
        }
    }

    fn ascii(&self, at: usize, n: usize) -> String {
        let end = (at + n).min(self.data.len());
        let raw = self.data.get(at..end).unwrap_or(&[]);
        let raw: Vec<u8> = raw.iter().cloned().take_while(|b| *b != 0).collect();
        String::from_utf8_lossy(&raw).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal JPEG with an EXIF APP1 segment. `little`
    /// picks the TIFF byte order; the IFD carries orientation,
    /// make, model, datetime, width, and height.
    fn synthetic_jpeg(little: bool) -> Vec<u8> {
        let mut tiff: Vec<u8> = Vec::new();
        let bo = |v: u16| -> [u8; 2] {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let wo = |v: u32| -> [u8; 4] {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        tiff.extend_from_slice(if little { b"II" } else { b"MM" });
        tiff.extend_from_slice(&bo(42));
        tiff.extend_from_slice(&wo(8));
        // IFD0: 6 entries.
        tiff.extend_from_slice(&bo(6));
        // Value area starts after the IFD: 8 + 2 + 6*12 + 4 = 86.
        let mut value_at = 86usize;
        let ascii_entry = |tag: u16, text: &str, tiff: &mut Vec<u8>, value_at: &mut usize| {
            let bytes = text.as_bytes();
            let mut val = [0u8; 4];
            val[..bytes.len().min(4)].copy_from_slice(&bytes[..bytes.len().min(4)]);
            tiff.extend_from_slice(&bo(tag));
            tiff.extend_from_slice(&bo(2));
            tiff.extend_from_slice(&wo(bytes.len() as u32 + 1));
            if bytes.len() + 1 <= 4 {
                tiff.extend_from_slice(&val);
            } else {
                tiff.extend_from_slice(&wo(*value_at as u32));
                *value_at += bytes.len() + 1;
            }
        };
        let short_entry = |tag: u16, v: u16, tiff: &mut Vec<u8>| {
            tiff.extend_from_slice(&bo(tag));
            tiff.extend_from_slice(&bo(3));
            tiff.extend_from_slice(&wo(1));
            // TIFF stores a SHORT left-justified in the value
            // field, in both byte orders.
            let mut val = [0u8; 4];
            if little {
                val[..2].copy_from_slice(&v.to_le_bytes());
            } else {
                val[..2].copy_from_slice(&v.to_be_bytes());
            }
            tiff.extend_from_slice(&val);
        };
        let long_entry = |tag: u16, v: u32, tiff: &mut Vec<u8>| {
            tiff.extend_from_slice(&bo(tag));
            tiff.extend_from_slice(&bo(4));
            tiff.extend_from_slice(&wo(1));
            tiff.extend_from_slice(&wo(v));
        };
        short_entry(0x0112, 6, &mut tiff);
        ascii_entry(0x010F, "Spyboy", &mut tiff, &mut value_at);
        ascii_entry(0x0110, "TestCam", &mut tiff, &mut value_at);
        ascii_entry(0x0132, "2026:11:30 12:00:00", &mut tiff, &mut value_at);
        long_entry(0x0100, 390, &mut tiff);
        long_entry(0x0101, 844, &mut tiff);
        tiff.extend_from_slice(&wo(0)); // next IFD offset
        // ASCII values live after the IFD.
        tiff.extend_from_slice(b"Spyboy\0TestCam\02026:11:30 12:00:00\0");
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        let seg_len = (tiff.len() + 8) as u16;
        jpeg.extend_from_slice(&seg_len.to_be_bytes());
        jpeg.extend_from_slice(b"Exif\0\0");
        jpeg.extend_from_slice(&tiff);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn exif_reads_little_endian_fields() {
        let data = ExifData::parse_jpeg(&synthetic_jpeg(true)).unwrap();
        assert_eq!(data.orientation, Some(6));
        assert_eq!(data.make.as_deref(), Some("Spyboy"));
        assert_eq!(data.model.as_deref(), Some("TestCam"));
        assert_eq!(data.datetime.as_deref(), Some("2026:11:30 12:00:00"));
        assert_eq!(data.image_width, Some(390));
        assert_eq!(data.image_height, Some(844));
    }

    #[test]
    fn exif_reads_big_endian_fields() {
        let data = ExifData::parse_jpeg(&synthetic_jpeg(false)).unwrap();
        assert_eq!(data.orientation, Some(6));
        assert_eq!(data.make.as_deref(), Some("Spyboy"));
        assert_eq!(data.image_width, Some(390));
        assert_eq!(data.image_height, Some(844));
    }

    #[test]
    fn jpeg_without_exif_is_empty() {
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
        assert_eq!(
            ExifData::parse_jpeg(&jpeg).unwrap(),
            ExifData::default()
        );
    }

    #[test]
    fn non_jpeg_is_an_error() {
        assert_eq!(
            ExifData::parse_jpeg(b"not a jpeg").unwrap_err(),
            ExifError::NotJpeg
        );
        assert_eq!(
            ExifData::parse_jpeg(&[0x89, b'P', b'N', b'G']).unwrap_err(),
            ExifError::NotJpeg
        );
    }
}
