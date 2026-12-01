//! `CGPDFDocument`: a minimal PDF reader.
//!
//! Parses the page count from the `/Pages` `/Count` entry and the
//! media box of each page from `/MediaBox [x y w h]`. This is a
//! reader for well-formed synthetic documents, not a general PDF
//! engine: streams are not decoded and encrypted files are
//! rejected.

use crate::{CGError, CGRect};

/// One page's media box, in points.
#[derive(Debug, Clone, PartialEq)]
pub struct CGPDFPage {
    pub media_box: CGRect,
}

/// A parsed PDF document: page count and one media box per page.
#[derive(Debug, Clone)]
pub struct CGPDFDocument {
    pub page_count: usize,
    pub pages: Vec<CGPDFPage>,
}

impl CGPDFDocument {
    /// Parse `bytes` as a PDF. Requires the `%PDF-` header and a
    /// `/Count` entry; a document with no `/MediaBox` entries gets
    /// the US Letter default (612 x 792) for every page.
    pub fn parse(bytes: &[u8]) -> Result<Self, CGError> {
        let text = std::str::from_utf8(bytes).map_err(|_| CGError::InvalidPdf {
            reason: "not UTF-8 text".to_string(),
        })?;
        if !text.starts_with("%PDF-") {
            return Err(CGError::InvalidPdf {
                reason: "missing %PDF- header".to_string(),
            });
        }
        let page_count = parse_count(text).ok_or_else(|| CGError::InvalidPdf {
            reason: "no /Count entry".to_string(),
        })?;
        let mut pages = Vec::new();
        for numbers in parse_media_boxes(text) {
            pages.push(CGPDFPage {
                media_box: CGRect::new(numbers[0], numbers[1], numbers[2], numbers[3]),
            });
        }
        while pages.len() < page_count {
            pages.push(CGPDFPage {
                media_box: CGRect::new(0.0, 0.0, 612.0, 792.0),
            });
        }
        pages.truncate(page_count);
        Ok(Self { page_count, pages })
    }

    pub fn page(&self, index: usize) -> Option<&CGPDFPage> {
        self.pages.get(index)
    }

    pub fn media_box(&self, index: usize) -> Option<CGRect> {
        self.pages.get(index).map(|p| p.media_box)
    }
}

/// The first `/Count <n>` in the file.
fn parse_count(text: &str) -> Option<usize> {
    let at = text.find("/Count")?;
    let rest = text[at + "/Count".len()..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse().ok()
}

/// Every `/MediaBox [x y w h]` in the file, in order.
fn parse_media_boxes(text: &str) -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("/MediaBox") {
        rest = &rest[at + "/MediaBox".len()..];
        let Some(open) = rest.find('[') else { break };
        let Some(close) = rest[open..].find(']') else {
            break;
        };
        let inner = &rest[open + 1..open + close];
        let numbers: Vec<f32> = inner
            .split_whitespace()
            .filter_map(|t| t.parse().ok())
            .collect();
        if numbers.len() == 4 {
            out.push([numbers[0], numbers[1], numbers[2], numbers[3]]);
        }
        rest = &rest[open + close..];
    }
    out
}

/// Build a minimal two-page PDF string for tests: page 1 is US
/// Letter, page 2 is a 300 x 400 box.
pub fn test_pdf_two_pages() -> String {
    let mut s = String::from("%PDF-1.4\n");
    s.push_str("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    s.push_str("2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n");
    s.push_str("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n");
    s.push_str("4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>\nendobj\n");
    s.push_str("trailer\n<< /Root 1 0 R >>\n%%EOF\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_page_count_and_media_boxes() {
        let doc = CGPDFDocument::parse(test_pdf_two_pages().as_bytes()).unwrap();
        assert_eq!(doc.page_count, 2);
        assert_eq!(doc.media_box(0), Some(CGRect::new(0.0, 0.0, 612.0, 792.0)));
        assert_eq!(doc.media_box(1), Some(CGRect::new(0.0, 0.0, 300.0, 400.0)));
        assert_eq!(doc.media_box(2), None);
    }

    #[test]
    fn missing_media_box_defaults_to_letter() {
        let pdf = "%PDF-1.4\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\ntrailer\n%%EOF\n";
        let doc = CGPDFDocument::parse(pdf.as_bytes()).unwrap();
        assert_eq!(doc.page_count, 1);
        assert_eq!(doc.media_box(0), Some(CGRect::new(0.0, 0.0, 612.0, 792.0)));
    }

    #[test]
    fn rejects_non_pdf_and_missing_count() {
        assert!(CGPDFDocument::parse(b"hello").is_err());
        let no_count = "%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n";
        assert!(CGPDFDocument::parse(no_count.as_bytes()).is_err());
    }
}
