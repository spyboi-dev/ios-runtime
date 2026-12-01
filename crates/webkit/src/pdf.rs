//! PDF output: `WKPDFConfiguration`.
//!
//! Milestone 35. `WKPDFConfiguration` carries the page rect for
//! a printed web page, and `create_pdf` writes a minimal PDF
//! with one page per requested page: a catalog, a pages tree,
//! page objects with the configured MediaBox, and a content
//! stream per page carrying the title as text. The writer tracks
//! byte offsets and emits a real xref table, so the file parses
//! as a PDF. It is a synthetic writer for tests, not a renderer:
//! the pages hold text, not a layout of the HTML.

/// Page rect in points: x, y, width, height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PdfRect {
    /// US Letter, 612 by 792 points.
    pub fn letter() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 612.0,
            height: 792.0,
        }
    }

    /// A4, 595 by 842 points.
    pub fn a4() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 595.0,
            height: 842.0,
        }
    }

    pub fn is_landscape(&self) -> bool {
        self.width > self.height
    }
}

impl Default for PdfRect {
    fn default() -> Self {
        Self::letter()
    }
}

/// Configuration for printing a web page to PDF: the page rect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WKPDFConfiguration {
    pub rect: PdfRect,
}

impl Default for WKPDFConfiguration {
    fn default() -> Self {
        Self {
            rect: PdfRect::letter(),
        }
    }
}

impl WKPDFConfiguration {
    pub fn new(rect: PdfRect) -> Self {
        Self { rect }
    }

    pub fn is_landscape(&self) -> bool {
        self.rect.is_landscape()
    }

    /// Page size in points as (width, height).
    pub fn page_size_points(&self) -> (f64, f64) {
        (self.rect.width, self.rect.height)
    }

    /// Write a PDF with one page per title, each page showing
    /// its own title. An empty list writes an empty pages tree.
    pub fn create_pdf_with_titles(&self, titles: &[&str]) -> Vec<u8> {
        if titles.is_empty() {
            return self.create_pdf("", 0);
        }
        let mut out: Vec<u8> = Vec::new();
        let mut offsets: Vec<usize> = Vec::new();
        let pages = titles.len();
        out.extend_from_slice(b"%PDF-1.4\n");
        offsets.push(out.len());
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets.push(out.len());
        let kids: Vec<String> = (0..pages)
            .map(|i| format!("{} 0 R", 3 + i * 2))
            .collect();
        out.extend_from_slice(
            format!(
                "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
                kids.join(" "),
                pages
            )
            .as_bytes(),
        );
        let font_obj = 3 + pages * 2;
        for (i, title) in titles.iter().enumerate() {
            let page_obj = 3 + i * 2;
            let content_obj = page_obj + 1;
            offsets.push(out.len());
            out.extend_from_slice(
                format!(
                    "{page_obj} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{} {} {} {}] /Contents {content_obj} 0 R /Resources << /Font << /F1 {font_obj} 0 R >> >> >>\nendobj\n",
                    fmt_num(self.rect.x),
                    fmt_num(self.rect.y),
                    fmt_num(self.rect.width),
                    fmt_num(self.rect.height),
                )
                .as_bytes(),
            );
            let stream = format!(
                "BT /F1 24 Tf 72 720 Td ({}) Tj ET",
                escape_pdf_string(title)
            );
            offsets.push(out.len());
            out.extend_from_slice(
                format!(
                    "{content_obj} 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
                    stream.len()
                )
                .as_bytes(),
            );
        }
        offsets.push(out.len());
        out.extend_from_slice(
            format!("{font_obj} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n")
                .as_bytes(),
        );
        let xref_pos = out.len();
        let total = font_obj + 1;
        out.extend_from_slice(format!("xref\n0 {total}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {total} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n")
                .as_bytes(),
        );
        out
    }

    /// Write a PDF with `pages` pages, each showing `title`.
    /// Returns the file bytes. Zero pages is an empty pages tree
    /// with a count of 0.
    pub fn create_pdf(&self, title: &str, pages: usize) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut offsets: Vec<usize> = Vec::new();

        out.extend_from_slice(b"%PDF-1.4\n");
        // Object 1: catalog.
        offsets.push(out.len());
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        // Object 2: pages tree.
        offsets.push(out.len());
        let kids: Vec<String> = (0..pages)
            .map(|i| format!("{} 0 R", 3 + i * 2))
            .collect();
        out.extend_from_slice(
            format!(
                "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
                kids.join(" "),
                pages
            )
            .as_bytes(),
        );
        // Objects 3, 5, 7, ...: pages; 4, 6, 8, ...: content.
        // The font object comes after the last content object.
        let font_obj = 3 + pages * 2;
        for i in 0..pages {
            let page_obj = 3 + i * 2;
            let content_obj = page_obj + 1;
            offsets.push(out.len());
            out.extend_from_slice(
                format!(
                    "{page_obj} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{} {} {} {}] /Contents {content_obj} 0 R /Resources << /Font << /F1 {font_obj} 0 R >> >> >>\nendobj\n",
                    fmt_num(self.rect.x),
                    fmt_num(self.rect.y),
                    fmt_num(self.rect.width),
                    fmt_num(self.rect.height),
                )
                .as_bytes(),
            );
            let stream = format!(
                "BT /F1 24 Tf 72 720 Td ({}) Tj ET",
                escape_pdf_string(&format!("{title} - page {}", i + 1))
            );
            offsets.push(out.len());
            out.extend_from_slice(
                format!(
                    "{content_obj} 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
                    stream.len()
                )
                .as_bytes(),
            );
        }
        // Helvetica font object.
        offsets.push(out.len());
        out.extend_from_slice(
            format!("{font_obj} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n")
                .as_bytes(),
        );
        // Xref table. Object numbers run 1..=font_obj; the free
        // object 0 heads the table.
        let xref_pos = out.len();
        let total = font_obj + 1;
        out.extend_from_slice(format!("xref\n0 {total}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {total} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n")
                .as_bytes(),
        );
        out
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn escape_pdf_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

/// One printed page: its title and page count, as `WKWebView`
/// reports a print job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintJob {
    pub title: String,
    pub page_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_header_and_page_count() {
        let config = WKPDFConfiguration::default();
        let bytes = config.create_pdf("Answer", 2);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/MediaBox [0 0 612 792]"));
        assert!(text.contains("(Answer - page 1)"));
        assert!(text.contains("(Answer - page 2)"));
        assert!(text.contains("startxref"));
        assert!(text.ends_with("%%EOF\n"));
    }

    #[test]
    fn pdf_with_custom_rect_and_zero_pages() {
        let config = WKPDFConfiguration::new(PdfRect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 400.0,
        });
        let bytes = config.create_pdf("T", 1);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("/MediaBox [0 0 300 400]"));
        assert!(text.contains("/Count 1"));
        let empty = config.create_pdf("T", 0);
        let empty_text = String::from_utf8(empty).unwrap();
        assert!(empty_text.contains("/Count 0"));
        assert!(empty_text.contains("/Kids []"));
    }

    #[test]
    fn pdf_configuration_rects_and_titles() {
        let config = WKPDFConfiguration::default();
        assert_eq!(config.page_size_points(), (612.0, 792.0));
        assert!(!config.is_landscape());
        let wide = WKPDFConfiguration::new(PdfRect {
            x: 0.0,
            y: 0.0,
            width: 792.0,
            height: 612.0,
        });
        assert!(wide.is_landscape());
        assert_eq!(PdfRect::a4().width, 595.0);
        assert_eq!(PdfRect::a4().height, 842.0);
        let bytes = config.create_pdf_with_titles(&["One", "Two"]);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("/Count 2"));
        assert!(text.contains("(One)"));
        assert!(text.contains("(Two)"));
        let empty = config.create_pdf_with_titles(&[]);
        assert!(String::from_utf8(empty).unwrap().contains("/Count 0"));
    }

    #[test]
    fn pdf_xref_offsets_point_at_objects() {
        let config = WKPDFConfiguration::default();
        let bytes = config.create_pdf("X", 1);
        let text = String::from_utf8(bytes).unwrap();
        // The xref entries are 10-digit offsets; object 1 starts
        // right after the header line.
        let header_len = "%PDF-1.4\n".len();
        assert!(text.contains(&format!("{header_len:010} 00000 n")));
        // Every in-use offset in the table points at "<n> 0 obj".
        for line in text.lines() {
            let is_entry = line.len() >= 18
                && line[..10].chars().all(|c| c.is_ascii_digit())
                && line[10..].starts_with(' ')
                && line.contains(" n ");
            if is_entry {
                let offset: usize = line[..10].parse().unwrap();
                let rest = &text[offset..];
                assert!(rest.contains(" 0 obj"));
            }
        }
    }
}
