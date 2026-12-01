//! `CGPDFContext`: draw into a PDF file.
//!
//! Records fill rects, stroke rects, and text draws per page,
//! then writes a minimal PDF: one page object and one content
//! stream per page, a Helvetica font object, and a real xref
//! table with byte offsets, so the output parses as a PDF. It
//! renders the recorded ops as PDF operators, not as raster
//! pixels: a fill rect becomes `re f`, text becomes `Tj`.

use crate::{CGColor, CGError, CGRect};

#[derive(Debug, Clone)]
enum PdfOp {
    FillRect { rect: CGRect, color: CGColor },
    StrokeRect { rect: CGRect, color: CGColor },
    Text { text: String, x: f32, y: f32, size: f32 },
}

/// A PDF drawing context: pages of recorded ops, written out
/// with `finish`.
#[derive(Debug, Default)]
pub struct CGPDFContext {
    pages: Vec<(CGRect, Vec<PdfOp>)>,
    current: Option<(CGRect, Vec<PdfOp>)>,
}

impl CGPDFContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a page with this media box. Ending the previous
    /// page first is an error.
    pub fn begin_page(&mut self, media_box: CGRect) -> Result<(), CGError> {
        if self.current.is_some() {
            return Err(CGError::InvalidPdf {
                reason: "a page is already open".to_string(),
            });
        }
        self.current = Some((media_box, Vec::new()));
        Ok(())
    }

    pub fn fill_rect(&mut self, rect: CGRect, color: CGColor) {
        if let Some((_, ops)) = &mut self.current {
            ops.push(PdfOp::FillRect { rect, color });
        }
    }

    pub fn stroke_rect(&mut self, rect: CGRect, color: CGColor) {
        if let Some((_, ops)) = &mut self.current {
            ops.push(PdfOp::StrokeRect { rect, color });
        }
    }

    pub fn draw_text(&mut self, text: &str, x: f32, y: f32, size: f32) {
        if let Some((_, ops)) = &mut self.current {
            ops.push(PdfOp::Text {
                text: text.to_string(),
                x,
                y,
                size,
            });
        }
    }

    /// Close the open page. A page with no ops is still a page.
    pub fn end_page(&mut self) -> Result<(), CGError> {
        match self.current.take() {
            Some(page) => {
                self.pages.push(page);
                Ok(())
            }
            None => Err(CGError::InvalidPdf {
                reason: "no page is open".to_string(),
            }),
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Write the PDF bytes. An open page is an error; call
    /// `end_page` first.
    pub fn finish(&self) -> Result<Vec<u8>, CGError> {
        if self.current.is_some() {
            return Err(CGError::InvalidPdf {
                reason: "a page is still open".to_string(),
            });
        }
        let pages = self.pages.len();
        let mut out: Vec<u8> = Vec::new();
        let mut offsets: Vec<usize> = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n");
        offsets.push(out.len());
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets.push(out.len());
        let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + i * 2)).collect();
        out.extend_from_slice(
            format!(
                "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
                kids.join(" "),
                pages
            )
            .as_bytes(),
        );
        let font_obj = 3 + pages * 2;
        for (i, (media_box, ops)) in self.pages.iter().enumerate() {
            let page_obj = 3 + i * 2;
            let content_obj = page_obj + 1;
            offsets.push(out.len());
            out.extend_from_slice(
                format!(
                    "{page_obj} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{} {} {} {}] /Contents {content_obj} 0 R /Resources << /Font << /F1 {font_obj} 0 R >> >> >>\nendobj\n",
                    fmt_num(media_box.x()),
                    fmt_num(media_box.y()),
                    fmt_num(media_box.width()),
                    fmt_num(media_box.height()),
                )
                .as_bytes(),
            );
            let stream = render_ops(ops);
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
        Ok(out)
    }
}

fn render_ops(ops: &[PdfOp]) -> String {
    let mut s = String::new();
    for op in ops {
        match op {
            PdfOp::FillRect { rect, color } => {
                s.push_str(&format!(
                    "{} {} {} rg {} {} {} {} re f\n",
                    fmt_num(color.r),
                    fmt_num(color.g),
                    fmt_num(color.b),
                    fmt_num(rect.x()),
                    fmt_num(rect.y()),
                    fmt_num(rect.width()),
                    fmt_num(rect.height()),
                ));
            }
            PdfOp::StrokeRect { rect, color } => {
                s.push_str(&format!(
                    "{} {} {} RG {} {} {} {} re S\n",
                    fmt_num(color.r),
                    fmt_num(color.g),
                    fmt_num(color.b),
                    fmt_num(rect.x()),
                    fmt_num(rect.y()),
                    fmt_num(rect.width()),
                    fmt_num(rect.height()),
                ));
            }
            PdfOp::Text { text, x, y, size } => {
                s.push_str(&format!(
                    "BT /F1 {} Tf {} {} Td ({}) Tj ET\n",
                    fmt_num(*size),
                    fmt_num(*x),
                    fmt_num(*y),
                    escape_pdf_string(text),
                ));
            }
        }
    }
    s
}

fn fmt_num(v: f32) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CGPDFDocument;

    #[test]
    fn pdf_context_writes_parseable_pdf() {
        let mut ctx = CGPDFContext::new();
        ctx.begin_page(CGRect::new(0.0, 0.0, 612.0, 792.0)).unwrap();
        ctx.fill_rect(CGRect::new(10.0, 10.0, 100.0, 50.0), CGColor::red());
        ctx.draw_text("42", 72.0, 720.0, 24.0);
        ctx.end_page().unwrap();
        ctx.begin_page(CGRect::new(0.0, 0.0, 612.0, 792.0)).unwrap();
        ctx.stroke_rect(CGRect::new(20.0, 20.0, 40.0, 40.0), CGColor::blue());
        ctx.end_page().unwrap();
        assert_eq!(ctx.page_count(), 2);
        let bytes = ctx.finish().unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("1 0 0 rg 10 10 100 50 re f"));
        assert!(text.contains("(42) Tj"));
        assert!(text.contains("0 0 1 RG 20 20 40 40 re S"));
        assert!(text.contains("startxref"));
        // The output parses back through the PDF reader.
        let doc = CGPDFDocument::parse(text.as_bytes()).unwrap();
        assert_eq!(doc.page_count, 2);
        assert_eq!(
            doc.media_box(0),
            Some(CGRect::new(0.0, 0.0, 612.0, 792.0))
        );
    }

    #[test]
    fn pdf_context_errors_on_bad_page_state() {
        let mut ctx = CGPDFContext::new();
        assert!(ctx.end_page().is_err());
        ctx.begin_page(CGRect::new(0.0, 0.0, 100.0, 100.0)).unwrap();
        assert!(ctx.begin_page(CGRect::new(0.0, 0.0, 100.0, 100.0)).is_err());
        assert!(ctx.finish().is_err());
        ctx.end_page().unwrap();
        assert!(ctx.finish().is_ok());
    }

    #[test]
    fn pdf_context_empty_document() {
        let ctx = CGPDFContext::new();
        let bytes = ctx.finish().unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("/Count 0"));
        let doc = CGPDFDocument::parse(text.as_bytes()).unwrap();
        assert_eq!(doc.page_count, 0);
    }
}
