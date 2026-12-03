//! Round 7 additions (Milestone 85): a full PDF writer over
//! recorded drawing operations (graphics-state stack, path
//! construction and painting, clipping, TJ text with kerning
//! adjustments, image XObjects, an Info dictionary, and a
//! cross-reference table whose offsets a validator re-checks
//! against the emitted bytes), TrueType font parsing and
//! subsetting (table directory checksums, cmap format 4,
//! simple and composite glyph outlines with implied on-curve
//! points, and a subset rebuild with a correct
//! checkSumAdjustment), antialiased mask coverage (exact rect
//! coverage and supersampled shape coverage composited with
//! coverage-weighted source-over), and CIE Lab color work
//! (sRGB through XYZ to Lab, gamut mapping by chroma
//! reduction toward the lightness axis, CIE76 and CIEDE2000
//! color differences).

use crate::path::CGPath;
use crate::{CGAffineTransform, CGColor, CGImage, CGPoint, CGRect};

#[derive(Debug, Clone, PartialEq)]
pub enum Round7Error {
    InvalidPdf(String),
    InvalidFont(String),
    InvalidMask(String),
    InvalidColor(String),
}

pub type Round7Result<T> = Result<T, Round7Error>;

// ---------- PDF writer ----------

/// How a recorded path is painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfPaint7 {
    Fill,
    Stroke,
    FillStroke,
    FillEvenOdd,
    FillStrokeEvenOdd,
    Clip,
    ClipEvenOdd,
    EndPath,
}

impl PdfPaint7 {
    fn operator(self) -> &'static str {
        match self {
            Self::Fill => "f",
            Self::Stroke => "S",
            Self::FillStroke => "B",
            Self::FillEvenOdd => "f*",
            Self::FillStrokeEvenOdd => "B*",
            Self::Clip => "W n",
            Self::ClipEvenOdd => "W* n",
            Self::EndPath => "n",
        }
    }

    fn needs_path(self) -> bool {
        !matches!(self, Self::EndPath)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PdfOp7 {
    SaveState,
    RestoreState,
    Concat(CGAffineTransform),
    SetFillColor(CGColor),
    SetStrokeColor(CGColor),
    SetLineWidth(f32),
    SetLineCap(u8),
    SetLineJoin(u8),
    SetMiterLimit(f32),
    SetDash(Vec<f32>, f32),
    Path(CGPath),
    Paint(PdfPaint7),
    Text {
        runs: Vec<(String, f32)>,
        x: f32,
        y: f32,
        size: f32,
    },
    Image {
        index: usize,
        rect: CGRect,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct PdfPage7 {
    media_box: CGRect,
    ops: Vec<PdfOp7>,
}

/// A PDF writer recording drawing operations page by page and
/// emitting a complete PDF 1.5 file: catalog, page tree,
/// content streams, image XObjects, a Type1 font, an Info
/// dictionary, and a cross-reference table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PdfWriter7 {
    pages: Vec<PdfPage7>,
    current: Option<PdfPage7>,
    state_depth: usize,
    images: Vec<CGImage>,
    title: String,
    author: String,
    creator: String,
}

impl PdfWriter7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_info(&mut self, title: &str, author: &str, creator: &str) {
        self.title = title.to_string();
        self.author = author.to_string();
        self.creator = creator.to_string();
    }

    pub fn begin_page(&mut self, media_box: CGRect) -> Round7Result<()> {
        if self.current.is_some() {
            return Err(Round7Error::InvalidPdf(
                "begin_page while a page is open".to_string(),
            ));
        }
        if media_box.width() <= 0.0 || media_box.height() <= 0.0 {
            return Err(Round7Error::InvalidPdf(
                "media box must have positive size".to_string(),
            ));
        }
        self.current = Some(PdfPage7 {
            media_box,
            ops: Vec::new(),
        });
        self.state_depth = 0;
        Ok(())
    }

    fn page_mut(&mut self) -> Round7Result<&mut PdfPage7> {
        self.current
            .as_mut()
            .ok_or_else(|| Round7Error::InvalidPdf("no page is open".to_string()))
    }

    pub fn save_state(&mut self) -> Round7Result<()> {
        self.page_mut()?.ops.push(PdfOp7::SaveState);
        self.state_depth += 1;
        Ok(())
    }

    pub fn restore_state(&mut self) -> Round7Result<()> {
        if self.state_depth == 0 {
            return Err(Round7Error::InvalidPdf(
                "restore_state without a matching save_state".to_string(),
            ));
        }
        self.page_mut()?.ops.push(PdfOp7::RestoreState);
        self.state_depth -= 1;
        Ok(())
    }

    pub fn concat_transform(&mut self, t: CGAffineTransform) -> Round7Result<()> {
        self.page_mut()?.ops.push(PdfOp7::Concat(t));
        Ok(())
    }

    pub fn set_fill_color(&mut self, color: CGColor) -> Round7Result<()> {
        self.page_mut()?.ops.push(PdfOp7::SetFillColor(color));
        Ok(())
    }

    pub fn set_stroke_color(&mut self, color: CGColor) -> Round7Result<()> {
        self.page_mut()?.ops.push(PdfOp7::SetStrokeColor(color));
        Ok(())
    }

    pub fn set_line_width(&mut self, width: f32) -> Round7Result<()> {
        if width < 0.0 {
            return Err(Round7Error::InvalidPdf(
                "line width must not be negative".to_string(),
            ));
        }
        self.page_mut()?.ops.push(PdfOp7::SetLineWidth(width));
        Ok(())
    }

    pub fn set_line_cap(&mut self, cap: u8) -> Round7Result<()> {
        if cap > 2 {
            return Err(Round7Error::InvalidPdf(
                "line cap must be 0, 1, or 2".to_string(),
            ));
        }
        self.page_mut()?.ops.push(PdfOp7::SetLineCap(cap));
        Ok(())
    }

    pub fn set_line_join(&mut self, join: u8) -> Round7Result<()> {
        if join > 2 {
            return Err(Round7Error::InvalidPdf(
                "line join must be 0, 1, or 2".to_string(),
            ));
        }
        self.page_mut()?.ops.push(PdfOp7::SetLineJoin(join));
        Ok(())
    }

    pub fn set_miter_limit(&mut self, limit: f32) -> Round7Result<()> {
        if limit < 1.0 {
            return Err(Round7Error::InvalidPdf(
                "miter limit must be at least 1".to_string(),
            ));
        }
        self.page_mut()?.ops.push(PdfOp7::SetMiterLimit(limit));
        Ok(())
    }

    pub fn set_dash(&mut self, pattern: &[f32], phase: f32) -> Round7Result<()> {
        if pattern.iter().any(|v| *v < 0.0) {
            return Err(Round7Error::InvalidPdf(
                "dash pattern values must not be negative".to_string(),
            ));
        }
        if !pattern.is_empty() && pattern.iter().all(|v| *v == 0.0) {
            return Err(Round7Error::InvalidPdf(
                "dash pattern must not be all zeros".to_string(),
            ));
        }
        self.page_mut()?
            .ops
            .push(PdfOp7::SetDash(pattern.to_vec(), phase));
        Ok(())
    }

    /// Record a path and paint it. Painting an empty path is
    /// an error except for `EndPath`.
    pub fn paint_path(&mut self, path: &CGPath, paint: PdfPaint7) -> Round7Result<()> {
        if paint.needs_path() && path.is_empty() {
            return Err(Round7Error::InvalidPdf(
                "painting an empty path".to_string(),
            ));
        }
        let page = self.page_mut()?;
        page.ops.push(PdfOp7::Path(path.clone()));
        page.ops.push(PdfOp7::Paint(paint));
        Ok(())
    }

    /// Record text as a TJ array: each run is followed by a
    /// kerning adjustment in thousandths of an em (positive
    /// moves the next glyph left, per the PDF convention).
    pub fn draw_text_runs(
        &mut self,
        runs: &[(String, f32)],
        x: f32,
        y: f32,
        size: f32,
    ) -> Round7Result<()> {
        if runs.is_empty() {
            return Err(Round7Error::InvalidPdf(
                "text needs at least one run".to_string(),
            ));
        }
        if size <= 0.0 {
            return Err(Round7Error::InvalidPdf(
                "font size must be positive".to_string(),
            ));
        }
        self.page_mut()?.ops.push(PdfOp7::Text {
            runs: runs.to_vec(),
            x,
            y,
            size,
        });
        Ok(())
    }

    /// Register an image XObject and return its index. The
    /// image is stored once no matter how often it is drawn.
    pub fn add_image(&mut self, image: CGImage) -> usize {
        self.images.push(image);
        self.images.len() - 1
    }

    pub fn draw_image(&mut self, index: usize, rect: CGRect) -> Round7Result<()> {
        if index >= self.images.len() {
            return Err(Round7Error::InvalidPdf(format!(
                "image index {index} out of range"
            )));
        }
        self.page_mut()?.ops.push(PdfOp7::Image { index, rect });
        Ok(())
    }

    pub fn end_page(&mut self) -> Round7Result<()> {
        if self.state_depth != 0 {
            return Err(Round7Error::InvalidPdf(format!(
                "page ends with {} unclosed graphics states",
                self.state_depth
            )));
        }
        let page = self
            .current
            .take()
            .ok_or_else(|| Round7Error::InvalidPdf("no page is open".to_string()))?;
        self.pages.push(page);
        Ok(())
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Objects the finished file will hold: catalog, page
    /// tree, font, and Info, plus a page and a content object
    /// per page and one XObject per image.
    pub fn object_count(&self) -> usize {
        4 + self.pages.len() * 2 + self.images.len()
    }

    pub fn finish(&self) -> Round7Result<Vec<u8>> {
        if self.current.is_some() {
            return Err(Round7Error::InvalidPdf(
                "finish while a page is open".to_string(),
            ));
        }
        if self.pages.is_empty() {
            return Err(Round7Error::InvalidPdf(
                "a PDF needs at least one page".to_string(),
            ));
        }
        // Object numbering: 1 catalog, 2 page tree, then page
        // and content pairs, then images, then font, then Info.
        let page_obj = |i: usize| 3 + i * 2;
        let image_obj = |i: usize| 3 + self.pages.len() * 2 + i;
        let font_obj = 3 + self.pages.len() * 2 + self.images.len();
        let info_obj = font_obj + 1;
        let total = info_obj + 1;

        let mut out: Vec<u8> = Vec::new();
        let mut offsets: Vec<usize> = vec![0; total];
        out.extend_from_slice(b"%PDF-1.5\n");

        offsets[1] = out.len();
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        offsets[2] = out.len();
        let kids: Vec<String> = (0..self.pages.len())
            .map(|i| format!("{} 0 R", page_obj(i)))
            .collect();
        out.extend_from_slice(
            format!(
                "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
                kids.join(" "),
                self.pages.len()
            )
            .as_bytes(),
        );

        for (i, page) in self.pages.iter().enumerate() {
            let pobj = page_obj(i);
            let cobj = pobj + 1;
            let mut resources = format!("/Font << /F1 {font_obj} 0 R >>");
            if !self.images.is_empty() {
                let xobjects: Vec<String> = (0..self.images.len())
                    .map(|j| format!("/Im{j} {} 0 R", image_obj(j)))
                    .collect();
                resources.push_str(&format!(" /XObject << {} >>", xobjects.join(" ")));
            }
            offsets[pobj] = out.len();
            out.extend_from_slice(
                format!(
                    "{pobj} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [{} {} {} {}] /Contents {cobj} 0 R /Resources << {resources} >> >>\nendobj\n",
                    fmt7(page.media_box.x()),
                    fmt7(page.media_box.y()),
                    fmt7(page.media_box.max_x()),
                    fmt7(page.media_box.max_y()),
                )
                .as_bytes(),
            );
            let stream = render_ops7(&page.ops);
            offsets[cobj] = out.len();
            out.extend_from_slice(
                format!("{cobj} 0 obj\n<< /Length {} >>\nstream\n", stream.len()).as_bytes(),
            );
            out.extend_from_slice(stream.as_bytes());
            out.extend_from_slice(b"\nendstream\nendobj\n");
        }

        for (j, image) in self.images.iter().enumerate() {
            let iobj = image_obj(j);
            let mut rgb: Vec<u8> = Vec::with_capacity(image.width * image.height * 3);
            for px in image.pixels().chunks_exact(4) {
                rgb.extend_from_slice(&px[..3]);
            }
            offsets[iobj] = out.len();
            out.extend_from_slice(
                format!(
                    "{iobj} 0 obj\n<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
                    image.width,
                    image.height,
                    rgb.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&rgb);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        }

        offsets[font_obj] = out.len();
        out.extend_from_slice(
            format!(
                "{font_obj} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\nendobj\n"
            )
            .as_bytes(),
        );

        offsets[info_obj] = out.len();
        out.extend_from_slice(
            format!(
                "{info_obj} 0 obj\n<< /Title ({}) /Author ({}) /Creator ({}) /Producer (ios-runtime coregraphics) >>\nendobj\n",
                escape7(&self.title),
                escape7(&self.author),
                escape7(&self.creator),
            )
            .as_bytes(),
        );

        let xref_pos = out.len();
        out.extend_from_slice(format!("xref\n0 {total}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in offsets.iter().skip(1) {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        let id = fnv1a7(&out);
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {total} /Root 1 0 R /Info {info_obj} 0 R /ID [<{id:032x}><{id:032x}>] >>\nstartxref\n{xref_pos}\n%%EOF\n"
            )
            .as_bytes(),
        );
        Ok(out)
    }
}

fn fnv1a7(bytes: &[u8]) -> u128 {
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in bytes {
        hash ^= *b as u128;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn fmt7(v: f32) -> String {
    if v == v.trunc() && v.abs() < 1e9 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn escape7(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn render_ops7(ops: &[PdfOp7]) -> String {
    use crate::path::CGPathElement;
    let mut s = String::new();
    for op in ops {
        match op {
            PdfOp7::SaveState => s.push_str("q\n"),
            PdfOp7::RestoreState => s.push_str("Q\n"),
            PdfOp7::Concat(t) => {
                s.push_str(&format!(
                    "{} {} {} {} {} {} cm\n",
                    fmt7(t.a),
                    fmt7(t.b),
                    fmt7(t.c),
                    fmt7(t.d),
                    fmt7(t.tx),
                    fmt7(t.ty)
                ));
            }
            PdfOp7::SetFillColor(c) => {
                s.push_str(&format!("{} {} {} rg\n", fmt7(c.r), fmt7(c.g), fmt7(c.b)));
            }
            PdfOp7::SetStrokeColor(c) => {
                s.push_str(&format!("{} {} {} RG\n", fmt7(c.r), fmt7(c.g), fmt7(c.b)));
            }
            PdfOp7::SetLineWidth(w) => s.push_str(&format!("{} w\n", fmt7(*w))),
            PdfOp7::SetLineCap(cap) => s.push_str(&format!("{cap} J\n")),
            PdfOp7::SetLineJoin(join) => s.push_str(&format!("{join} j\n")),
            PdfOp7::SetMiterLimit(limit) => s.push_str(&format!("{} M\n", fmt7(*limit))),
            PdfOp7::SetDash(pattern, phase) => {
                let items: Vec<String> = pattern.iter().map(|v| fmt7(*v)).collect();
                s.push_str(&format!("[{}] {} d\n", items.join(" "), fmt7(*phase)));
            }
            PdfOp7::Path(path) => {
                let mut current = CGPoint::new(0.0, 0.0);
                let mut subpath_start = CGPoint::new(0.0, 0.0);
                for element in path.elements() {
                    match element {
                        CGPathElement::MoveTo(p) => {
                            s.push_str(&format!("{} {} m\n", fmt7(p.x), fmt7(p.y)));
                            current = *p;
                            subpath_start = *p;
                        }
                        CGPathElement::LineTo(p) => {
                            s.push_str(&format!("{} {} l\n", fmt7(p.x), fmt7(p.y)));
                            current = *p;
                        }
                        CGPathElement::QuadCurveTo(c, e) => {
                            // PDF has no quadratic operator; elevate
                            // to a cubic exactly with the 2/3 rule:
                            // C1 = P0 + 2/3 (C - P0),
                            // C2 = E + 2/3 (C - E).
                            let c1 = CGPoint::new(
                                current.x + 2.0 / 3.0 * (c.x - current.x),
                                current.y + 2.0 / 3.0 * (c.y - current.y),
                            );
                            let c2 = CGPoint::new(
                                e.x + 2.0 / 3.0 * (c.x - e.x),
                                e.y + 2.0 / 3.0 * (c.y - e.y),
                            );
                            s.push_str(&format!(
                                "{} {} {} {} {} {} c\n",
                                fmt7(c1.x),
                                fmt7(c1.y),
                                fmt7(c2.x),
                                fmt7(c2.y),
                                fmt7(e.x),
                                fmt7(e.y)
                            ));
                            current = *e;
                        }
                        CGPathElement::CurveTo(c1, c2, e) => {
                            s.push_str(&format!(
                                "{} {} {} {} {} {} c\n",
                                fmt7(c1.x),
                                fmt7(c1.y),
                                fmt7(c2.x),
                                fmt7(c2.y),
                                fmt7(e.x),
                                fmt7(e.y)
                            ));
                            current = *e;
                        }
                        CGPathElement::ClosePath => {
                            s.push_str("h\n");
                            current = subpath_start;
                        }
                    }
                }
            }
            PdfOp7::Paint(paint) => {
                s.push_str(paint.operator());
                s.push('\n');
            }
            PdfOp7::Text { runs, x, y, size } => {
                s.push_str(&format!(
                    "BT /F1 {} Tf {} {} Td [",
                    fmt7(*size),
                    fmt7(*x),
                    fmt7(*y)
                ));
                let groups: Vec<String> = runs
                    .iter()
                    .map(|(text, kern)| format!("({}) {}", escape7(text), fmt7(*kern)))
                    .collect();
                s.push_str(&groups.join(" "));
                s.push_str("] TJ ET\n");
            }
            PdfOp7::Image { index, rect } => {
                s.push_str(&format!(
                    "q {} 0 0 {} {} {} cm /Im{index} Do Q\n",
                    fmt7(rect.width()),
                    fmt7(rect.height()),
                    fmt7(rect.x()),
                    fmt7(rect.y())
                ));
            }
        }
    }
    s
}

/// What `validate_pdf7` found in a PDF file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfReport7 {
    pub objects: usize,
    pub pages: usize,
    pub streams_checked: usize,
    pub xref_entries_verified: usize,
}

/// Validate a PDF's structure: header, startxref pointing at
/// the xref table, every in-use xref offset landing exactly
/// on its `N 0 obj` header, every stream's declared /Length
/// matching the bytes between `stream` and `endstream`, and
/// the page count from the page tree.
fn find_bytes7(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= haystack.len() || needle.is_empty() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| from + rel)
}

fn rfind_bytes7(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|w| w == needle)
}

fn parse_usize7(bytes: &[u8], at: usize) -> Option<usize> {
    parse_usize_end7(bytes, at).map(|(value, _)| value)
}

fn parse_usize_end7(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut end = at;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == at {
        return None;
    }
    let value = std::str::from_utf8(&bytes[at..end]).ok()?.parse().ok()?;
    Some((value, end))
}

fn skip_ws7(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() && matches!(bytes[at], b' ' | b'\n' | b'\r' | b'\t') {
        at += 1;
    }
    at
}

pub fn validate_pdf7(bytes: &[u8]) -> Round7Result<PdfReport7> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(Round7Error::InvalidPdf("missing %PDF- header".to_string()));
    }
    let sx = rfind_bytes7(bytes, b"startxref")
        .ok_or_else(|| Round7Error::InvalidPdf("missing startxref".to_string()))?;
    let xref_pos = parse_usize7(bytes, skip_ws7(bytes, sx + "startxref".len()))
        .ok_or_else(|| Round7Error::InvalidPdf("unparsable startxref".to_string()))?;
    if xref_pos >= bytes.len() || !bytes[xref_pos..].starts_with(b"xref") {
        return Err(Round7Error::InvalidPdf(
            "startxref does not point at the xref table".to_string(),
        ));
    }
    let mut at = skip_ws7(bytes, xref_pos + "xref".len());
    let (first, end) = parse_usize_end7(bytes, at)
        .ok_or_else(|| Round7Error::InvalidPdf("bad xref range".to_string()))?;
    let (count, end) = parse_usize_end7(bytes, skip_ws7(bytes, end))
        .ok_or_else(|| Round7Error::InvalidPdf("bad xref range".to_string()))?;
    at = skip_ws7(bytes, end);
    if first != 0 {
        return Err(Round7Error::InvalidPdf(
            "xref must start at object 0".to_string(),
        ));
    }
    let mut verified = 0usize;
    let mut objects = 0usize;
    for n in 0..count {
        let (offset, end) = parse_usize_end7(bytes, at)
            .ok_or_else(|| Round7Error::InvalidPdf("bad xref entry".to_string()))?;
        let (_gen, end) = parse_usize_end7(bytes, skip_ws7(bytes, end))
            .ok_or_else(|| Round7Error::InvalidPdf("bad xref entry".to_string()))?;
        at = skip_ws7(bytes, end);
        let kind = bytes.get(at).copied().unwrap_or(b'?');
        at = skip_ws7(bytes, at + 1);
        if kind == b'n' {
            objects += 1;
            let header = format!("{n} 0 obj");
            if offset >= bytes.len() || !bytes[offset..].starts_with(header.as_bytes()) {
                return Err(Round7Error::InvalidPdf(format!(
                    "xref offset for object {n} does not land on its header"
                )));
            }
            verified += 1;
        }
    }
    // Stream lengths.
    let mut streams_checked = 0usize;
    let mut search_from = 0usize;
    while let Some(found) = find_bytes7(bytes, b"/Length ", search_from) {
        let at = found + "/Length ".len();
        let declared = parse_usize7(bytes, at)
            .ok_or_else(|| Round7Error::InvalidPdf("bad /Length".to_string()))?;
        let stream_at = find_bytes7(bytes, b"stream\n", at)
            .map(|r| r + "stream\n".len())
            .ok_or_else(|| Round7Error::InvalidPdf("stream keyword missing".to_string()))?;
        let end_at = find_bytes7(bytes, b"\nendstream", stream_at)
            .ok_or_else(|| Round7Error::InvalidPdf("endstream missing".to_string()))?;
        if end_at - stream_at != declared {
            return Err(Round7Error::InvalidPdf(format!(
                "stream length {} does not match declared {declared}",
                end_at - stream_at
            )));
        }
        streams_checked += 1;
        search_from = end_at;
    }
    // Page count from the page tree /Count.
    let pages_at = find_bytes7(bytes, b"/Type /Pages", 0)
        .ok_or_else(|| Round7Error::InvalidPdf("page tree missing".to_string()))?;
    let count_at = find_bytes7(bytes, b"/Count ", pages_at)
        .map(|r| r + "/Count ".len())
        .ok_or_else(|| Round7Error::InvalidPdf("page tree /Count missing".to_string()))?;
    let pages = parse_usize7(bytes, count_at)
        .ok_or_else(|| Round7Error::InvalidPdf("page tree /Count missing".to_string()))?;
    Ok(PdfReport7 {
        objects,
        pages,
        streams_checked,
        xref_entries_verified: verified,
    })
}

// ---------- TrueType parsing and subsetting ----------

fn be_u16(bytes: &[u8], at: usize) -> Round7Result<u16> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| Round7Error::InvalidFont("unexpected end of font data".to_string()))
}

fn be_i16(bytes: &[u8], at: usize) -> Round7Result<i16> {
    be_u16(bytes, at).map(|v| v as i16)
}

fn be_u32(bytes: &[u8], at: usize) -> Round7Result<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| Round7Error::InvalidFont("unexpected end of font data".to_string()))
}

/// The TrueType table checksum: the sum of big-endian u32
/// words over the table padded to a multiple of four bytes.
fn table_checksum7(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i < data.len() {
        let mut word = [0u8; 4];
        let take = (data.len() - i).min(4);
        word[..take].copy_from_slice(&data[i..i + take]);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
        i += 4;
    }
    sum
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TableRecord7 {
    tag: [u8; 4],
    checksum: u32,
    offset: usize,
    length: usize,
}

/// One outline point in font units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutlinePoint7 {
    pub x: i32,
    pub y: i32,
    pub on_curve: bool,
}

/// A glyph outline: contours of points with implied on-curve
/// points inserted between consecutive off-curve points, the
/// way TrueType quadratic outlines are interpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlyphOutline7 {
    pub contours: Vec<Vec<OutlinePoint7>>,
    pub advance: u16,
    pub x_min: i16,
    pub y_min: i16,
    pub x_max: i16,
    pub y_max: i16,
    pub composite: bool,
}

/// A parsed TrueType font (sfnt with TrueType outlines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtfFont7 {
    bytes: Vec<u8>,
    tables: Vec<TableRecord7>,
    pub units_per_em: u16,
    pub num_glyphs: u16,
    index_to_loc_format: i16,
    num_h_metrics: u16,
}

impl TtfFont7 {
    pub fn parse(bytes: &[u8]) -> Round7Result<Self> {
        let version = be_u32(bytes, 0)?;
        if version != 0x0001_0000 && &bytes[0..4] != b"true" {
            return Err(Round7Error::InvalidFont(
                "not a TrueType-flavored sfnt font".to_string(),
            ));
        }
        let num_tables = be_u16(bytes, 4)? as usize;
        let mut tables = Vec::new();
        for i in 0..num_tables {
            let at = 12 + i * 16;
            let mut tag = [0u8; 4];
            tag.copy_from_slice(
                bytes
                    .get(at..at + 4)
                    .ok_or_else(|| Round7Error::InvalidFont("table directory truncated".into()))?,
            );
            let checksum = be_u32(bytes, at + 4)?;
            let offset = be_u32(bytes, at + 8)? as usize;
            let length = be_u32(bytes, at + 12)? as usize;
            if offset + length > bytes.len() {
                return Err(Round7Error::InvalidFont(format!(
                    "table {} extends past the font data",
                    String::from_utf8_lossy(&tag)
                )));
            }
            tables.push(TableRecord7 {
                tag,
                checksum,
                offset,
                length,
            });
        }
        let font = TtfFont7 {
            bytes: bytes.to_vec(),
            tables,
            units_per_em: 0,
            num_glyphs: 0,
            index_to_loc_format: 0,
            num_h_metrics: 0,
        };
        let head = font.table(b"head")?;
        let units_per_em = be_u16(head, 18)?;
        if units_per_em == 0 {
            return Err(Round7Error::InvalidFont("unitsPerEm is zero".to_string()));
        }
        let index_to_loc_format = be_i16(head, 50)?;
        let maxp = font.table(b"maxp")?;
        let num_glyphs = be_u16(maxp, 4)?;
        let hhea = font.table(b"hhea")?;
        let num_h_metrics = be_u16(hhea, 34)?;
        for required in [b"cmap", b"glyf", b"hmtx", b"loca"] {
            font.table(required)?;
        }
        Ok(TtfFont7 {
            units_per_em,
            num_glyphs,
            index_to_loc_format,
            num_h_metrics,
            ..font
        })
    }

    fn table(&self, tag: &[u8; 4]) -> Round7Result<&[u8]> {
        self.tables
            .iter()
            .find(|t| &t.tag == tag)
            .map(|t| &self.bytes[t.offset..t.offset + t.length])
            .ok_or_else(|| {
                Round7Error::InvalidFont(format!(
                    "missing {} table",
                    String::from_utf8_lossy(tag)
                ))
            })
    }

    /// Verify every table checksum in the directory. The head
    /// table's checksum is computed with checkSumAdjustment
    /// zeroed, per the spec.
    pub fn verify_checksums(&self) -> Round7Result<()> {
        for record in &self.tables {
            let mut data = self.bytes[record.offset..record.offset + record.length].to_vec();
            if &record.tag == b"head" && data.len() >= 12 {
                data[8..12].copy_from_slice(&[0, 0, 0, 0]);
            }
            if table_checksum7(&data) != record.checksum {
                return Err(Round7Error::InvalidFont(format!(
                    "checksum mismatch for table {}",
                    String::from_utf8_lossy(&record.tag)
                )));
            }
        }
        Ok(())
    }

    /// The whole-font checksum including checkSumAdjustment;
    /// a well-formed font sums to 0xB1B0AFBA.
    pub fn whole_font_checksum(&self) -> u32 {
        table_checksum7(&self.bytes)
    }

    fn cmap4(&self) -> Round7Result<&[u8]> {
        let cmap = self.table(b"cmap")?;
        let num = be_u16(cmap, 2)? as usize;
        let mut best: Option<&[u8]> = None;
        for i in 0..num {
            let at = 4 + i * 8;
            let platform = be_u16(cmap, at)?;
            let offset = be_u32(cmap, at + 4)? as usize;
            if offset + 2 > cmap.len() {
                continue;
            }
            if be_u16(cmap, offset)? == 4 && (platform == 3 || platform == 0) {
                let length = be_u16(cmap, offset + 2)? as usize;
                if offset + length <= cmap.len() {
                    best = Some(&cmap[offset..offset + length]);
                    if platform == 3 {
                        break;
                    }
                }
            }
        }
        best.ok_or_else(|| Round7Error::InvalidFont("no format 4 cmap subtable".to_string()))
    }

    /// Map a codepoint to a glyph id through the format 4
    /// cmap. Unmapped codepoints return 0 (.notdef).
    pub fn glyph_id(&self, codepoint: u32) -> Round7Result<u16> {
        if codepoint > 0xFFFF {
            return Ok(0);
        }
        let cmap = self.cmap4()?;
        let seg_count = (be_u16(cmap, 6)? / 2) as usize;
        let end_codes = 14;
        let start_codes = end_codes + 2 * seg_count + 2;
        let id_deltas = start_codes + 2 * seg_count;
        let id_range_offsets = id_deltas + 2 * seg_count;
        let cp = codepoint as u16;
        for seg in 0..seg_count {
            let end = be_u16(cmap, end_codes + seg * 2)?;
            if cp > end {
                continue;
            }
            let start = be_u16(cmap, start_codes + seg * 2)?;
            if cp < start {
                return Ok(0);
            }
            let delta = be_i16(cmap, id_deltas + seg * 2)?;
            let range_offset = be_u16(cmap, id_range_offsets + seg * 2)?;
            if range_offset == 0 {
                return Ok(cp.wrapping_add(delta as u16));
            }
            let glyph_at = id_range_offsets + seg * 2 + range_offset as usize
                + (cp - start) as usize * 2;
            let gid = be_u16(cmap, glyph_at)?;
            if gid == 0 {
                return Ok(0);
            }
            return Ok(gid.wrapping_add(delta as u16));
        }
        Ok(0)
    }

    /// The advance width of a glyph from hmtx; glyphs past
    /// numberOfHMetrics reuse the last advance.
    pub fn advance(&self, gid: u16) -> Round7Result<u16> {
        if gid >= self.num_glyphs {
            return Err(Round7Error::InvalidFont(format!(
                "glyph {gid} out of range"
            )));
        }
        let hmtx = self.table(b"hmtx")?;
        let metric = (gid as usize).min(self.num_h_metrics.saturating_sub(1) as usize);
        be_u16(hmtx, metric * 4)
    }

    fn glyph_range(&self, gid: u16) -> Round7Result<(usize, usize)> {
        let loca = self.table(b"loca")?;
        let read = |index: usize| -> Round7Result<usize> {
            if self.index_to_loc_format == 0 {
                Ok(be_u16(loca, index * 2)? as usize * 2)
            } else {
                Ok(be_u32(loca, index * 4)? as usize)
            }
        };
        let start = read(gid as usize)?;
        let end = read(gid as usize + 1)?;
        if end < start {
            return Err(Round7Error::InvalidFont("loca offsets decrease".to_string()));
        }
        Ok((start, end))
    }

    fn glyph_bytes(&self, gid: u16) -> Round7Result<&[u8]> {
        let glyf = self.table(b"glyf")?;
        let (start, end) = self.glyph_range(gid)?;
        glyf.get(start..end)
            .ok_or_else(|| Round7Error::InvalidFont("glyph extends past glyf table".into()))
    }

    /// The components of a composite glyph: (glyph id, dx, dy).
    /// Empty for simple or empty glyphs.
    pub fn glyph_components(&self, gid: u16) -> Round7Result<Vec<(u16, i32, i32)>> {
        let data = self.glyph_bytes(gid)?;
        if data.len() < 10 || be_i16(data, 0)? >= 0 {
            return Ok(Vec::new());
        }
        let mut components = Vec::new();
        let mut at = 10;
        loop {
            let flags = be_u16(data, at)?;
            let component = be_u16(data, at + 2)?;
            at += 4;
            let (dx, dy) = if flags & 0x0001 != 0 {
                let dx = be_i16(data, at)? as i32;
                let dy = be_i16(data, at + 2)? as i32;
                at += 4;
                (dx, dy)
            } else {
                let dx = *data.get(at).ok_or_else(|| {
                    Round7Error::InvalidFont("composite glyph truncated".to_string())
                })? as i8 as i32;
                let dy = *data.get(at + 1).ok_or_else(|| {
                    Round7Error::InvalidFont("composite glyph truncated".to_string())
                })? as i8 as i32;
                at += 2;
                (dx, dy)
            };
            if flags & 0x0002 == 0 {
                return Err(Round7Error::InvalidFont(
                    "composite glyph uses point matching, not XY offsets".to_string(),
                ));
            }
            components.push((component, dx, dy));
            if flags & 0x0008 != 0 {
                at += 2; // uniform scale
            } else if flags & 0x0040 != 0 {
                at += 4; // x/y scales
            } else if flags & 0x0080 != 0 {
                at += 8; // 2x2 matrix
            }
            if flags & 0x0020 == 0 {
                break;
            }
        }
        Ok(components)
    }

    /// Extract a glyph outline. Composite glyphs resolve
    /// their components recursively with XY offsets applied.
    pub fn glyph_outline(&self, gid: u16) -> Round7Result<GlyphOutline7> {
        self.outline_depth(gid, 0)
    }

    fn outline_depth(&self, gid: u16, depth: usize) -> Round7Result<GlyphOutline7> {
        if depth > 8 {
            return Err(Round7Error::InvalidFont(
                "composite glyph nesting too deep".to_string(),
            ));
        }
        let advance = self.advance(gid)?;
        let data = self.glyph_bytes(gid)?;
        if data.is_empty() {
            return Ok(GlyphOutline7 {
                contours: Vec::new(),
                advance,
                x_min: 0,
                y_min: 0,
                x_max: 0,
                y_max: 0,
                composite: false,
            });
        }
        let contours_count = be_i16(data, 0)?;
        let x_min = be_i16(data, 2)?;
        let y_min = be_i16(data, 4)?;
        let x_max = be_i16(data, 6)?;
        let y_max = be_i16(data, 8)?;
        if contours_count < 0 {
            let mut contours = Vec::new();
            for (component, dx, dy) in self.glyph_components(gid)? {
                let sub = self.outline_depth(component, depth + 1)?;
                for contour in sub.contours {
                    contours.push(
                        contour
                            .iter()
                            .map(|p| OutlinePoint7 {
                                x: p.x + dx,
                                y: p.y + dy,
                                on_curve: p.on_curve,
                            })
                            .collect(),
                    );
                }
            }
            return Ok(GlyphOutline7 {
                contours,
                advance,
                x_min,
                y_min,
                x_max,
                y_max,
                composite: true,
            });
        }
        let n_contours = contours_count as usize;
        let mut end_pts = Vec::new();
        for i in 0..n_contours {
            end_pts.push(be_u16(data, 10 + i * 2)? as usize);
        }
        let point_count = end_pts.last().map(|v| v + 1).unwrap_or(0);
        let mut at = 10 + n_contours * 2;
        let instruction_len = be_u16(data, at)? as usize;
        at += 2 + instruction_len;
        let mut flags: Vec<u8> = Vec::new();
        while flags.len() < point_count {
            let flag = *data
                .get(at)
                .ok_or_else(|| Round7Error::InvalidFont("glyph flags truncated".into()))?;
            at += 1;
            flags.push(flag);
            if flag & 0x08 != 0 {
                let repeat = *data
                    .get(at)
                    .ok_or_else(|| Round7Error::InvalidFont("glyph flags truncated".into()))?;
                at += 1;
                for _ in 0..repeat {
                    flags.push(flag);
                }
            }
        }
        flags.truncate(point_count);
        let mut xs: Vec<i32> = Vec::new();
        let mut x: i32 = 0;
        for flag in &flags {
            if flag & 0x02 != 0 {
                let v = *data
                    .get(at)
                    .ok_or_else(|| Round7Error::InvalidFont("glyph x data truncated".into()))?;
                at += 1;
                x += if flag & 0x10 != 0 { v as i32 } else { -(v as i32) };
            } else if flag & 0x10 == 0 {
                x += be_i16(data, at)? as i32;
                at += 2;
            }
            xs.push(x);
        }
        let mut ys: Vec<i32> = Vec::new();
        let mut y: i32 = 0;
        for flag in &flags {
            if flag & 0x04 != 0 {
                let v = *data
                    .get(at)
                    .ok_or_else(|| Round7Error::InvalidFont("glyph y data truncated".into()))?;
                at += 1;
                y += if flag & 0x20 != 0 { v as i32 } else { -(v as i32) };
            } else if flag & 0x20 == 0 {
                y += be_i16(data, at)? as i32;
                at += 2;
            }
            ys.push(y);
        }
        let mut contours = Vec::new();
        let mut start = 0usize;
        for end in &end_pts {
            let raw: Vec<OutlinePoint7> = (start..=*end)
                .map(|i| OutlinePoint7 {
                    x: xs[i],
                    y: ys[i],
                    on_curve: flags[i] & 0x01 != 0,
                })
                .collect();
            contours.push(implied_points7(&raw));
            start = end + 1;
        }
        Ok(GlyphOutline7 {
            contours,
            advance,
            x_min,
            y_min,
            x_max,
            y_max,
            composite: false,
        })
    }

    /// Subset the font to the given codepoints: glyph 0 plus
    /// the glyphs those codepoints map to and their composite
    /// dependencies, renumbered. glyf, loca, cmap, hmtx, and
    /// maxp are rebuilt; the result is a valid font whose
    /// whole-font checksum is 0xB1B0AFBA.
    pub fn subset(&self, codepoints: &[u32]) -> Round7Result<Vec<u8>> {
        // Collect the glyph closure.
        let mut keep: Vec<u16> = vec![0];
        let mut mapped: Vec<(u32, u16)> = Vec::new();
        for cp in codepoints {
            let gid = self.glyph_id(*cp)?;
            if gid != 0 {
                mapped.push((*cp, gid));
            }
        }
        let mut queue: Vec<u16> = mapped.iter().map(|(_, gid)| *gid).collect();
        while let Some(gid) = queue.pop() {
            if !keep.contains(&gid) {
                keep.push(gid);
                for (component, _, _) in self.glyph_components(gid)? {
                    queue.push(component);
                }
            }
        }
        keep.sort_unstable();
        let new_id = |old: u16| -> u16 {
            keep.iter().position(|g| *g == old).unwrap_or(0) as u16
        };
        let num_new = keep.len() as u16;

        // Rebuild glyf + loca (long format).
        let mut glyf: Vec<u8> = Vec::new();
        let mut loca: Vec<u8> = Vec::new();
        for gid in &keep {
            loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
            let raw = self.glyph_bytes(*gid)?;
            let mut data = raw.to_vec();
            if data.len() >= 10 && be_i16(&data, 0)? < 0 {
                // Patch composite component glyph indices.
                let mut at = 10;
                loop {
                    let flags = be_u16(&data, at)?;
                    let component = be_u16(&data, at + 2)?;
                    data[at + 2..at + 4].copy_from_slice(&new_id(component).to_be_bytes());
                    at += 4;
                    at += if flags & 0x0001 != 0 { 4 } else { 2 };
                    if flags & 0x0008 != 0 {
                        at += 2;
                    } else if flags & 0x0040 != 0 {
                        at += 4;
                    } else if flags & 0x0080 != 0 {
                        at += 8;
                    }
                    if flags & 0x0020 == 0 {
                        break;
                    }
                }
            }
            glyf.extend_from_slice(&data);
            while glyf.len() % 4 != 0 {
                glyf.push(0);
            }
        }
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());

        // Rebuild cmap format 4 with one segment per codepoint
        // plus the 0xFFFF terminator segment.
        let mut entries: Vec<(u16, u16)> = mapped
            .iter()
            .filter(|(cp, _)| *cp <= 0xFFFF)
            .map(|(cp, gid)| (*cp as u16, new_id(*gid)))
            .collect();
        entries.sort_unstable();
        entries.dedup_by(|a, b| a.0 == b.0);
        let seg_count = entries.len() + 1;
        let seg_count_x2 = (seg_count * 2) as u16;
        let (search_range, entry_selector, range_shift) = cmap_search7(seg_count);
        let mut subtable: Vec<u8> = Vec::new();
        subtable.extend_from_slice(&4u16.to_be_bytes());
        let sub_len = 16 + 8 * seg_count + 2 * entries.len();
        subtable.extend_from_slice(&(sub_len as u16).to_be_bytes());
        subtable.extend_from_slice(&0u16.to_be_bytes()); // language
        subtable.extend_from_slice(&seg_count_x2.to_be_bytes());
        subtable.extend_from_slice(&search_range.to_be_bytes());
        subtable.extend_from_slice(&entry_selector.to_be_bytes());
        subtable.extend_from_slice(&range_shift.to_be_bytes());
        for (cp, _) in &entries {
            subtable.extend_from_slice(&cp.to_be_bytes()); // endCode
        }
        subtable.extend_from_slice(&0xFFFFu16.to_be_bytes());
        subtable.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
        for (cp, _) in &entries {
            subtable.extend_from_slice(&cp.to_be_bytes()); // startCode
        }
        subtable.extend_from_slice(&0xFFFFu16.to_be_bytes());
        for _ in &entries {
            subtable.extend_from_slice(&0i16.to_be_bytes()); // idDelta
        }
        subtable.extend_from_slice(&1i16.to_be_bytes()); // terminator delta
        for i in 0..entries.len() {
            // idRangeOffset: from this word to the glyph entry.
            let offset = 2 * (seg_count - i) + 2 * i;
            subtable.extend_from_slice(&(offset as u16).to_be_bytes());
        }
        subtable.extend_from_slice(&0u16.to_be_bytes());
        for (_, gid) in &entries {
            subtable.extend_from_slice(&gid.to_be_bytes());
        }
        let mut cmap: Vec<u8> = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&3u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&12u32.to_be_bytes());
        cmap.extend_from_slice(&subtable);

        // hmtx: one long metric per kept glyph.
        let mut hmtx: Vec<u8> = Vec::new();
        for gid in &keep {
            hmtx.extend_from_slice(&self.advance(*gid)?.to_be_bytes());
            hmtx.extend_from_slice(&0i16.to_be_bytes());
        }
        // head: copy, set long loca format, zero the adjustment
        // for now (patched after assembly).
        let mut head = self.table(b"head")?.to_vec();
        head[50..52].copy_from_slice(&1i16.to_be_bytes());
        head[8..12].copy_from_slice(&[0, 0, 0, 0]);
        // maxp: copy, set numGlyphs.
        let mut maxp = self.table(b"maxp")?.to_vec();
        maxp[4..6].copy_from_slice(&num_new.to_be_bytes());
        // hhea: copy, set numberOfHMetrics.
        let mut hhea = self.table(b"hhea")?.to_vec();
        hhea[34..36].copy_from_slice(&num_new.to_be_bytes());

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
        ];
        tables.sort_by(|a, b| a.0.cmp(&b.0));
        let num_tables = tables.len();
        let (sr, es, rs) = cmap_search7(num_tables);
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&(num_tables as u16).to_be_bytes());
        out.extend_from_slice(&sr.to_be_bytes());
        out.extend_from_slice(&es.to_be_bytes());
        out.extend_from_slice(&rs.to_be_bytes());
        let directory_at = out.len();
        out.resize(directory_at + num_tables * 16, 0);
        let mut head_offset = 0usize;
        for (i, (tag, data)) in tables.iter().enumerate() {
            let offset = out.len();
            if tag == b"head" {
                head_offset = offset;
            }
            let record = directory_at + i * 16;
            out[record..record + 4].copy_from_slice(tag);
            out[record + 4..record + 8].copy_from_slice(&table_checksum7(data).to_be_bytes());
            out[record + 8..record + 12].copy_from_slice(&(offset as u32).to_be_bytes());
            out[record + 12..record + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(data);
            while out.len() % 4 != 0 {
                out.push(0);
            }
        }
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(table_checksum7(&out));
        out[head_offset + 8..head_offset + 12].copy_from_slice(&adjustment.to_be_bytes());
        Ok(out)
    }
}

/// Insert implied on-curve points between consecutive
/// off-curve points (and handle a contour starting off-curve).
fn implied_points7(raw: &[OutlinePoint7]) -> Vec<OutlinePoint7> {
    if raw.is_empty() {
        return Vec::new();
    }
    let midpoint = |a: OutlinePoint7, b: OutlinePoint7| OutlinePoint7 {
        x: (a.x + b.x) / 2,
        y: (a.y + b.y) / 2,
        on_curve: true,
    };
    let n = raw.len();
    // Build a sequence starting at an on-curve point: rotate
    // to the first on-curve point, or, when every point is
    // off-curve, start at the implied midpoint of the last
    // and first points.
    let mut seq: Vec<OutlinePoint7> = Vec::new();
    if let Some(start) = raw.iter().position(|p| p.on_curve) {
        for i in 0..n {
            seq.push(raw[(start + i) % n]);
        }
    } else {
        seq.push(midpoint(raw[n - 1], raw[0]));
        seq.extend_from_slice(raw);
    }
    // seq[0] is on-curve, so the wrap segment back to it
    // never needs an implied point.
    let mut out: Vec<OutlinePoint7> = vec![seq[0]];
    for i in 1..seq.len() {
        let prev = seq[i - 1];
        let cur = seq[i];
        if !prev.on_curve && !cur.on_curve {
            out.push(midpoint(prev, cur));
        }
        out.push(cur);
    }
    out
}

/// searchRange, entrySelector, rangeShift for a count, per
/// the sfnt directory and cmap format 4 rules.
fn cmap_search7(count: usize) -> (u16, u16, u16) {
    let mut power = 1usize;
    let mut selector = 0u16;
    while power * 2 <= count {
        power *= 2;
        selector += 1;
    }
    let search_range = (power * 2) as u16;
    let range_shift = (count * 2 - power * 2) as u16;
    (search_range, selector, range_shift)
}

// ---------- antialiased mask coverage ----------

/// A shape whose per-pixel coverage can be measured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoverageShape7 {
    Rect(CGRect),
    Ellipse(CGRect),
    RoundedRect { rect: CGRect, radius: f32 },
}

impl CoverageShape7 {
    fn contains(&self, p: CGPoint) -> bool {
        match self {
            Self::Rect(rect) => rect.contains(p),
            Self::Ellipse(rect) => {
                let c = rect.center();
                let rx = rect.width() / 2.0;
                let ry = rect.height() / 2.0;
                if rx <= 0.0 || ry <= 0.0 {
                    return false;
                }
                let dx = (p.x - c.x) / rx;
                let dy = (p.y - c.y) / ry;
                dx * dx + dy * dy <= 1.0
            }
            Self::RoundedRect { rect, radius } => {
                if !rect.contains(p) {
                    return false;
                }
                let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
                let cx = p.x.clamp(rect.x() + r, rect.max_x() - r);
                let cy = p.y.clamp(rect.y() + r, rect.max_y() - r);
                let dx = p.x - cx;
                let dy = p.y - cy;
                dx * dx + dy * dy <= r * r
            }
        }
    }

    fn bounds(&self) -> CGRect {
        match self {
            Self::Rect(rect) | Self::Ellipse(rect) => *rect,
            Self::RoundedRect { rect, .. } => *rect,
        }
    }
}

/// Exact coverage of a unit pixel square by an axis-aligned
/// rect: the overlap area.
pub fn rect_coverage7(rect: CGRect, pixel_x: usize, pixel_y: usize) -> f32 {
    let px0 = pixel_x as f32;
    let py0 = pixel_y as f32;
    let ox = (rect.max_x().min(px0 + 1.0) - rect.x().max(px0)).max(0.0);
    let oy = (rect.max_y().min(py0 + 1.0) - rect.y().max(py0)).max(0.0);
    ox * oy
}

/// Coverage of one pixel by a shape, measured on a
/// `samples` by `samples` subpixel grid. Rects use the exact
/// area formula instead.
pub fn shape_coverage7(
    shape: &CoverageShape7,
    pixel_x: usize,
    pixel_y: usize,
    samples: usize,
) -> Round7Result<f32> {
    if samples == 0 {
        return Err(Round7Error::InvalidMask(
            "coverage needs at least one sample per axis".to_string(),
        ));
    }
    if let CoverageShape7::Rect(rect) = shape {
        return Ok(rect_coverage7(*rect, pixel_x, pixel_y));
    }
    let mut hits = 0usize;
    for sy in 0..samples {
        for sx in 0..samples {
            let p = CGPoint::new(
                pixel_x as f32 + (sx as f32 + 0.5) / samples as f32,
                pixel_y as f32 + (sy as f32 + 0.5) / samples as f32,
            );
            if shape.contains(p) {
                hits += 1;
            }
        }
    }
    Ok(hits as f32 / (samples * samples) as f32)
}

/// Statistics from painting a mask.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskPaintStats7 {
    pub full_pixels: usize,
    pub partial_pixels: usize,
    pub untouched_pixels: usize,
    pub total_coverage: f32,
}

/// Paint `color` through a shape mask into an RGBA buffer
/// with coverage-weighted source-over: each pixel's
/// effective source alpha is the color alpha times the
/// pixel coverage. Pixels outside the shape bounds are
/// untouched.
pub fn paint_mask7(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    shape: &CoverageShape7,
    color: CGColor,
    samples: usize,
) -> Round7Result<MaskPaintStats7> {
    if pixels.len() != width * height * 4 {
        return Err(Round7Error::InvalidMask(format!(
            "pixel buffer is {} bytes, expected {}",
            pixels.len(),
            width * height * 4
        )));
    }
    let bounds = shape.bounds();
    let x0 = (bounds.x().floor().max(0.0) as usize).min(width);
    let y0 = (bounds.y().floor().max(0.0) as usize).min(height);
    let x1 = (bounds.max_x().ceil().max(0.0) as usize).min(width);
    let y1 = (bounds.max_y().ceil().max(0.0) as usize).min(height);
    let mut stats = MaskPaintStats7 {
        full_pixels: 0,
        partial_pixels: 0,
        untouched_pixels: width * height,
        total_coverage: 0.0,
    };
    for y in y0..y1 {
        for x in x0..x1 {
            let coverage = shape_coverage7(shape, x, y, samples)?;
            if coverage <= 0.0 {
                continue;
            }
            stats.untouched_pixels -= 1;
            if coverage >= 1.0 {
                stats.full_pixels += 1;
            } else {
                stats.partial_pixels += 1;
            }
            stats.total_coverage += coverage;
            let sa = (color.a * coverage).clamp(0.0, 1.0);
            let at = (y * width + x) * 4;
            let da = pixels[at + 3] as f32 / 255.0;
            let out_a = sa + da * (1.0 - sa);
            if out_a <= 0.0 {
                continue;
            }
            let src = [color.r, color.g, color.b];
            for c in 0..3 {
                let d = pixels[at + c] as f32 / 255.0;
                let out = (src[c] * sa + d * da * (1.0 - sa)) / out_a;
                pixels[at + c] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            pixels[at + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok(stats)
}

// ---------- CIE Lab color ----------

/// A CIE L*a*b* color (D65).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab7 {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

fn srgb_to_linear7(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb7(c: f64) -> f64 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn lab_f7(t: f64) -> f64 {
    const DELTA: f64 = 6.0 / 29.0;
    if t > DELTA * DELTA * DELTA {
        t.cbrt()
    } else {
        t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
    }
}

fn lab_f_inv7(t: f64) -> f64 {
    const DELTA: f64 = 6.0 / 29.0;
    if t > DELTA {
        t * t * t
    } else {
        3.0 * DELTA * DELTA * (t - 4.0 / 29.0)
    }
}

/// Convert an sRGB color to CIE Lab (D65 white point).
pub fn srgb_to_lab7(color: CGColor) -> Lab7 {
    let r = srgb_to_linear7(color.r as f64);
    let g = srgb_to_linear7(color.g as f64);
    let b = srgb_to_linear7(color.b as f64);
    // Linear sRGB to XYZ (D65).
    let x = r * 0.4124564 + g * 0.3575761 + b * 0.1804375;
    let y = r * 0.2126729 + g * 0.7151522 + b * 0.0721750;
    let z = r * 0.0193339 + g * 0.1191920 + b * 0.9503041;
    let fx = lab_f7(x / 0.95047);
    let fy = lab_f7(y / 1.0);
    let fz = lab_f7(z / 1.08883);
    Lab7 {
        l: 116.0 * fy - 16.0,
        a: 500.0 * (fx - fy),
        b: 200.0 * (fy - fz),
    }
}

fn lab_to_linear_srgb7(lab: Lab7) -> (f64, f64, f64) {
    let fy = (lab.l + 16.0) / 116.0;
    let fx = fy + lab.a / 500.0;
    let fz = fy - lab.b / 200.0;
    let x = lab_f_inv7(fx) * 0.95047;
    let y = lab_f_inv7(fy);
    let z = lab_f_inv7(fz) * 1.08883;
    let r = x * 3.2404542 + y * -1.5371385 + z * -0.4985314;
    let g = x * -0.9692660 + y * 1.8760108 + z * 0.0415560;
    let b = x * 0.0556434 + y * -0.2040259 + z * 1.0572252;
    (r, g, b)
}

fn in_gamut7(lab: Lab7) -> bool {
    let (r, g, b) = lab_to_linear_srgb7(lab);
    [r, g, b].iter().all(|c| *c >= -1e-9 && *c <= 1.0 + 1e-9)
}

/// The result of converting Lab to sRGB with gamut mapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GamutMap7 {
    pub color: CGColor,
    pub mapped: bool,
    pub chroma_scale: f64,
}

/// Convert Lab to sRGB. Out-of-gamut colors are mapped by
/// reducing chroma toward the lightness axis (lightness and
/// hue preserved) with a bisection search for the largest
/// in-gamut chroma scale.
pub fn lab_to_srgb7(lab: Lab7) -> GamutMap7 {
    let mut scale = 1.0;
    let mut mapped = false;
    if !in_gamut7(lab) {
        mapped = true;
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            let candidate = Lab7 {
                l: lab.l,
                a: lab.a * mid,
                b: lab.b * mid,
            };
            if in_gamut7(candidate) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        scale = lo;
    }
    let mapped_lab = Lab7 {
        l: lab.l,
        a: lab.a * scale,
        b: lab.b * scale,
    };
    let (r, g, b) = lab_to_linear_srgb7(mapped_lab);
    GamutMap7 {
        color: CGColor::new(
            linear_to_srgb7(r.clamp(0.0, 1.0)) as f32,
            linear_to_srgb7(g.clamp(0.0, 1.0)) as f32,
            linear_to_srgb7(b.clamp(0.0, 1.0)) as f32,
            1.0,
        ),
        mapped,
        chroma_scale: scale,
    }
}

/// CIE76 color difference: Euclidean distance in Lab.
pub fn delta_e76_7(a: Lab7, b: Lab7) -> f64 {
    let dl = a.l - b.l;
    let da = a.a - b.a;
    let db = a.b - b.b;
    (dl * dl + da * da + db * db).sqrt()
}

/// CIEDE2000 color difference.
pub fn delta_e2000_7(lab1: Lab7, lab2: Lab7) -> f64 {
    let c1 = (lab1.a * lab1.a + lab1.b * lab1.b).sqrt();
    let c2 = (lab2.a * lab2.a + lab2.b * lab2.b).sqrt();
    let c_bar = (c1 + c2) / 2.0;
    let c_bar7 = c_bar.powi(7);
    let g = 0.5 * (1.0 - (c_bar7 / (c_bar7 + 25f64.powi(7))).sqrt());
    let a1p = lab1.a * (1.0 + g);
    let a2p = lab2.a * (1.0 + g);
    let c1p = (a1p * a1p + lab1.b * lab1.b).sqrt();
    let c2p = (a2p * a2p + lab2.b * lab2.b).sqrt();
    let hue = |ap: f64, b: f64| -> f64 {
        if ap == 0.0 && b == 0.0 {
            0.0
        } else {
            let h = b.atan2(ap).to_degrees();
            if h < 0.0 {
                h + 360.0
            } else {
                h
            }
        }
    };
    let h1p = hue(a1p, lab1.b);
    let h2p = hue(a2p, lab2.b);
    let dlp = lab2.l - lab1.l;
    let dcp = c2p - c1p;
    let dhp = if c1p * c2p == 0.0 {
        0.0
    } else {
        let mut d = h2p - h1p;
        if d > 180.0 {
            d -= 360.0;
        } else if d < -180.0 {
            d += 360.0;
        }
        d
    };
    let dhp_big = 2.0 * (c1p * c2p).sqrt() * (dhp / 2.0).to_radians().sin();
    let l_bar = (lab1.l + lab2.l) / 2.0;
    let cp_bar = (c1p + c2p) / 2.0;
    let hp_bar = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * (hp_bar - 30.0).to_radians().cos()
        + 0.24 * (2.0 * hp_bar).to_radians().cos()
        + 0.32 * (3.0 * hp_bar + 6.0).to_radians().cos()
        - 0.20 * (4.0 * hp_bar - 63.0).to_radians().cos();
    let d_theta = 30.0 * (-(((hp_bar - 275.0) / 25.0).powi(2))).exp();
    let cp_bar7 = cp_bar.powi(7);
    let rc = 2.0 * (cp_bar7 / (cp_bar7 + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (l_bar - 50.0).powi(2) / (20.0 + (l_bar - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cp_bar;
    let sh = 1.0 + 0.015 * cp_bar * t;
    let rt = -(2.0 * d_theta).to_radians().sin() * rc;
    let dl = dlp / sl;
    let dc = dcp / sc;
    let dh = dhp_big / sh;
    (dl * dl + dc * dc + dh * dh + rt * dc * dh).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::CGPDFDocument;

    fn sample_writer() -> PdfWriter7 {
        let mut writer = PdfWriter7::new();
        writer.set_info("Round 7 (test)", "ios-runtime", "coregraphics round7");
        let image = CGImage::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ],
        )
        .unwrap();
        let image_index = writer.add_image(image);
        writer
            .begin_page(CGRect::new(0.0, 0.0, 612.0, 792.0))
            .unwrap();
        writer.save_state().unwrap();
        writer.set_fill_color(CGColor::red()).unwrap();
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(10.0, 10.0));
        path.add_line_to(CGPoint::new(100.0, 10.0));
        path.add_quad_curve_to(CGPoint::new(100.0, 100.0), CGPoint::new(10.0, 100.0));
        path.close();
        writer.paint_path(&path, PdfPaint7::Fill).unwrap();
        writer.restore_state().unwrap();
        writer.set_line_width(2.5).unwrap();
        writer.set_dash(&[6.0, 3.0], 1.0).unwrap();
        let rect_path = CGPath::from_rect(CGRect::new(50.0, 50.0, 80.0, 40.0));
        writer.paint_path(&rect_path, PdfPaint7::Stroke).unwrap();
        writer
            .draw_text_runs(
                &[("Hel".to_string(), -20.0), ("lo (world)".to_string(), 0.0)],
                72.0,
                700.0,
                24.0,
            )
            .unwrap();
        writer
            .draw_image(image_index, CGRect::new(200.0, 200.0, 40.0, 40.0))
            .unwrap();
        writer.end_page().unwrap();
        writer
            .begin_page(CGRect::new(0.0, 0.0, 300.0, 400.0))
            .unwrap();
        writer
            .paint_path(&rect_path, PdfPaint7::Clip)
            .unwrap();
        writer.end_page().unwrap();
        writer
    }

    #[test]
    fn pdf_writer_round_trip_validates() {
        let writer = sample_writer();
        assert_eq!(writer.object_count(), 4 + 2 * 2 + 1);
        let bytes = writer.finish().unwrap();
        let report = validate_pdf7(&bytes).unwrap();
        assert_eq!(report.objects, writer.object_count());
        assert_eq!(report.pages, 2);
        assert_eq!(report.streams_checked, 3);
        assert_eq!(report.xref_entries_verified, writer.object_count());
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Title (Round 7 \\(test\\))"));
        assert!(text.contains("[6 3] 1 d"));
        assert!(text.contains("(Hel) -20 (lo \\(world\\)) 0] TJ"));
        assert!(text.contains("W n"));
    }

    #[test]
    fn pdf_writer_output_parses_with_document_reader() {
        let mut writer = PdfWriter7::new();
        writer
            .begin_page(CGRect::new(0.0, 0.0, 612.0, 792.0))
            .unwrap();
        writer
            .paint_path(
                &CGPath::from_rect(CGRect::new(1.0, 2.0, 3.0, 4.0)),
                PdfPaint7::Fill,
            )
            .unwrap();
        writer.end_page().unwrap();
        writer
            .begin_page(CGRect::new(0.0, 0.0, 200.0, 100.0))
            .unwrap();
        writer.end_page().unwrap();
        let bytes = writer.finish().unwrap();
        let document = CGPDFDocument::parse(&bytes).unwrap();
        assert_eq!(document.page_count, 2);
        let first = document.media_box(0).unwrap();
        assert_eq!((first.width(), first.height()), (612.0, 792.0));
        let second = document.media_box(1).unwrap();
        assert_eq!((second.width(), second.height()), (200.0, 100.0));
    }

    #[test]
    fn pdf_writer_elevates_quadratic_curves_exactly() {
        let mut writer = PdfWriter7::new();
        writer
            .begin_page(CGRect::new(0.0, 0.0, 100.0, 100.0))
            .unwrap();
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(0.0, 0.0));
        path.add_quad_curve_to(CGPoint::new(30.0, 60.0), CGPoint::new(90.0, 0.0));
        writer.paint_path(&path, PdfPaint7::Stroke).unwrap();
        writer.end_page().unwrap();
        let bytes = writer.finish().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        // C1 = (0,0) + 2/3 (30,60) = (20,40);
        // C2 = (90,0) + 2/3 ((30,60)-(90,0)) = (50,40).
        assert!(text.contains("20 40 50 40 90 0 c"), "{text}");
    }

    #[test]
    fn pdf_writer_rejects_invalid_sequences() {
        let mut writer = PdfWriter7::new();
        assert!(writer.finish().is_err());
        writer
            .begin_page(CGRect::new(0.0, 0.0, 100.0, 100.0))
            .unwrap();
        assert!(writer.restore_state().is_err());
        assert!(writer.paint_path(&CGPath::new(), PdfPaint7::Fill).is_err());
        assert!(writer.set_dash(&[0.0, 0.0], 0.0).is_err());
        assert!(writer.set_line_cap(3).is_err());
        writer.save_state().unwrap();
        assert!(writer.end_page().is_err());
        writer.restore_state().unwrap();
        writer.end_page().unwrap();
        assert!(writer.finish().is_ok());
        // A corrupted xref offset must fail validation.
        let mut bytes = writer.finish().unwrap();
        let xref_at = String::from_utf8_lossy(&bytes).find("xref").unwrap();
        bytes[xref_at + 30] = b'9';
        assert!(validate_pdf7(&bytes).is_err());
    }

    // ----- synthetic TrueType fixture -----

    fn simple_glyph7(points: &[(i16, i16, bool)], contours: &[usize]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&(contours.len() as i16).to_be_bytes());
        let x_min = points.iter().map(|p| p.0).min().unwrap_or(0);
        let y_min = points.iter().map(|p| p.1).min().unwrap_or(0);
        let x_max = points.iter().map(|p| p.0).max().unwrap_or(0);
        let y_max = points.iter().map(|p| p.1).max().unwrap_or(0);
        for v in [x_min, y_min, x_max, y_max] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        for end in contours {
            out.extend_from_slice(&(*end as u16).to_be_bytes());
        }
        out.extend_from_slice(&0u16.to_be_bytes()); // no instructions
        for (_, _, on_curve) in points {
            out.push(if *on_curve { 0x01 } else { 0x00 });
        }
        let mut prev = 0i16;
        for (x, _, _) in points {
            out.extend_from_slice(&(x - prev).to_be_bytes());
            prev = *x;
        }
        let mut prev = 0i16;
        for (_, y, _) in points {
            out.extend_from_slice(&(y - prev).to_be_bytes());
            prev = *y;
        }
        out
    }

    fn composite_glyph7(components: &[(u16, i16, i16)]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&(-1i16).to_be_bytes());
        for v in [0i16, 0, 1100, 700] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        for (i, (gid, dx, dy)) in components.iter().enumerate() {
            let mut flags: u16 = 0x0001 | 0x0002; // words, XY offsets
            if i + 1 < components.len() {
                flags |= 0x0020; // more components
            }
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&gid.to_be_bytes());
            out.extend_from_slice(&dx.to_be_bytes());
            out.extend_from_slice(&dy.to_be_bytes());
        }
        out
    }

    fn build_test_font7() -> Vec<u8> {
        // Glyph 0: empty. Glyph 1 'A': triangle. Glyph 2 'B':
        // composite of A twice. Glyph 3 'C': off-curve pair.
        let glyph_a = simple_glyph7(
            &[(0, 0, true), (250, 700, true), (500, 0, true)],
            &[2],
        );
        let glyph_b = composite_glyph7(&[(1, 0, 0), (1, 600, 0)]);
        let glyph_c = simple_glyph7(
            &[
                (0, 0, true),
                (100, 200, false),
                (300, 200, false),
                (400, 0, true),
            ],
            &[3],
        );
        let glyphs: Vec<Vec<u8>> = vec![Vec::new(), glyph_a, glyph_b, glyph_c];
        let mut glyf: Vec<u8> = Vec::new();
        let mut loca: Vec<u8> = Vec::new();
        for glyph in &glyphs {
            loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
            glyf.extend_from_slice(glyph);
            while glyf.len() % 4 != 0 {
                glyf.push(0);
            }
        }
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());

        // cmap format 4: segment 0x41..0x43 -> glyphs 1,2,3
        // via glyphIdArray, plus the 0xFFFF terminator.
        let seg_count = 2usize;
        let mut sub: Vec<u8> = Vec::new();
        sub.extend_from_slice(&4u16.to_be_bytes());
        sub.extend_from_slice(&((16 + 8 * seg_count + 6) as u16).to_be_bytes());
        sub.extend_from_slice(&0u16.to_be_bytes());
        sub.extend_from_slice(&((seg_count * 2) as u16).to_be_bytes());
        sub.extend_from_slice(&4u16.to_be_bytes()); // searchRange
        sub.extend_from_slice(&1u16.to_be_bytes()); // entrySelector
        sub.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
        sub.extend_from_slice(&0x43u16.to_be_bytes());
        sub.extend_from_slice(&0xFFFFu16.to_be_bytes());
        sub.extend_from_slice(&0u16.to_be_bytes());
        sub.extend_from_slice(&0x41u16.to_be_bytes());
        sub.extend_from_slice(&0xFFFFu16.to_be_bytes());
        sub.extend_from_slice(&0i16.to_be_bytes());
        sub.extend_from_slice(&1i16.to_be_bytes());
        sub.extend_from_slice(&4u16.to_be_bytes()); // idRangeOffset[0]
        sub.extend_from_slice(&0u16.to_be_bytes());
        for gid in [1u16, 2, 3] {
            sub.extend_from_slice(&gid.to_be_bytes());
        }
        let mut cmap: Vec<u8> = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&3u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&12u32.to_be_bytes());
        cmap.extend_from_slice(&sub);

        let mut head = vec![0u8; 54];
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[50..52].copy_from_slice(&1i16.to_be_bytes());
        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&4u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&4u16.to_be_bytes());
        let mut hmtx: Vec<u8> = Vec::new();
        for advance in [500u16, 600, 1200, 450] {
            hmtx.extend_from_slice(&advance.to_be_bytes());
            hmtx.extend_from_slice(&0i16.to_be_bytes());
        }

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
        ];
        tables.sort_by(|a, b| a.0.cmp(&b.0));
        let num_tables = tables.len();
        let (sr, es, rs) = cmap_search7(num_tables);
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&(num_tables as u16).to_be_bytes());
        out.extend_from_slice(&sr.to_be_bytes());
        out.extend_from_slice(&es.to_be_bytes());
        out.extend_from_slice(&rs.to_be_bytes());
        let directory_at = out.len();
        out.resize(directory_at + num_tables * 16, 0);
        let mut head_offset = 0usize;
        for (i, (tag, data)) in tables.iter().enumerate() {
            let offset = out.len();
            if tag == b"head" {
                head_offset = offset;
            }
            let record = directory_at + i * 16;
            out[record..record + 4].copy_from_slice(tag);
            out[record + 4..record + 8].copy_from_slice(&table_checksum7(data).to_be_bytes());
            out[record + 8..record + 12].copy_from_slice(&(offset as u32).to_be_bytes());
            out[record + 12..record + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(data);
            while out.len() % 4 != 0 {
                out.push(0);
            }
        }
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(table_checksum7(&out));
        out[head_offset + 8..head_offset + 12].copy_from_slice(&adjustment.to_be_bytes());
        out
    }

    #[test]
    fn ttf_parses_outlines_and_cmap() {
        let font = TtfFont7::parse(&build_test_font7()).unwrap();
        assert_eq!(font.units_per_em, 1000);
        assert_eq!(font.num_glyphs, 4);
        assert_eq!(font.glyph_id('A' as u32).unwrap(), 1);
        assert_eq!(font.glyph_id('B' as u32).unwrap(), 2);
        assert_eq!(font.glyph_id('C' as u32).unwrap(), 3);
        assert_eq!(font.glyph_id('Z' as u32).unwrap(), 0);
        assert_eq!(font.advance(2).unwrap(), 1200);

        let a = font.glyph_outline(1).unwrap();
        assert_eq!(a.contours.len(), 1);
        assert_eq!(a.contours[0].len(), 3);
        assert_eq!(a.contours[0][1], OutlinePoint7 { x: 250, y: 700, on_curve: true });

        // C has two consecutive off-curve points; an implied
        // on-curve point appears at their midpoint (200, 200).
        let c = font.glyph_outline(3).unwrap();
        assert_eq!(c.contours[0].len(), 5);
        assert_eq!(c.contours[0][2], OutlinePoint7 { x: 200, y: 200, on_curve: true });

        // B is a composite of A at x offsets 0 and 600.
        let b = font.glyph_outline(2).unwrap();
        assert!(b.composite);
        assert_eq!(b.contours.len(), 2);
        assert_eq!(b.contours[1][1].x, 850);
        assert_eq!(font.glyph_components(2).unwrap(), vec![(1, 0, 0), (1, 600, 0)]);
    }

    #[test]
    fn ttf_checksums_verify() {
        let bytes = build_test_font7();
        let font = TtfFont7::parse(&bytes).unwrap();
        font.verify_checksums().unwrap();
        assert_eq!(font.whole_font_checksum(), 0xB1B0_AFBA);
        let mut corrupted = bytes.clone();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xFF;
        let bad = TtfFont7::parse(&corrupted).unwrap();
        assert!(bad.verify_checksums().is_err());
    }

    #[test]
    fn ttf_subset_keeps_dependencies_and_renumbers() {
        let font = TtfFont7::parse(&build_test_font7()).unwrap();
        // Keep only 'B'; glyph A must survive as a composite
        // dependency, C must go.
        let subset = font.subset(&['B' as u32]).unwrap();
        let sub = TtfFont7::parse(&subset).unwrap();
        assert_eq!(sub.num_glyphs, 3);
        // Kept glyphs renumber in sorted order: .notdef 0,
        // A (dependency) 1, B 2.
        assert_eq!(sub.glyph_id('B' as u32).unwrap(), 2);
        assert_eq!(sub.glyph_id('A' as u32).unwrap(), 0);
        assert_eq!(sub.glyph_id('C' as u32).unwrap(), 0);
        sub.verify_checksums().unwrap();
        assert_eq!(sub.whole_font_checksum(), 0xB1B0_AFBA);
        let b = sub.glyph_outline(2).unwrap();
        assert_eq!(b.contours.len(), 2);
        assert_eq!(b.contours[1][1].x, 850);
        assert_eq!(b.advance, 1200);
        assert!(subset.len() < build_test_font7().len());
    }

    #[test]
    fn coverage_rect_exact_and_ellipse_converges() {
        let rect = CGRect::new(0.25, 0.5, 2.5, 1.0);
        assert_eq!(rect_coverage7(rect, 0, 0), 0.375);
        assert_eq!(rect_coverage7(rect, 1, 1), 0.5);
        assert_eq!(rect_coverage7(rect, 5, 5), 0.0);

        let ellipse = CoverageShape7::Ellipse(CGRect::new(0.0, 0.0, 40.0, 20.0));
        let mut total = 0.0f32;
        for y in 0..20 {
            for x in 0..40 {
                total += shape_coverage7(&ellipse, x, y, 16).unwrap();
            }
        }
        let expected = std::f32::consts::PI * 20.0 * 10.0;
        assert!(
            (total - expected).abs() < expected * 0.02,
            "ellipse coverage {total} vs analytic {expected}"
        );
        assert!(shape_coverage7(&ellipse, 0, 0, 0).is_err());
    }

    #[test]
    fn paint_mask_blends_by_coverage() {
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for px in pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 0, 0, 255]);
        }
        // Half-covered left column via a rect starting at x=0.5.
        let shape = CoverageShape7::Rect(CGRect::new(0.5, 0.0, 2.0, 4.0));
        let stats = paint_mask7(&mut pixels, 4, 4, &shape, CGColor::white(), 4).unwrap();
        assert_eq!(stats.partial_pixels, 8);
        assert_eq!(stats.full_pixels, 4);
        assert_eq!(stats.untouched_pixels, 4);
        assert_eq!(stats.total_coverage, 8.0);
        // Pixel (0,0) is half covered: white at alpha 0.5 over
        // opaque black gives mid gray.
        assert_eq!(&pixels[0..4], &[128, 128, 128, 255]);
        // Pixel (1,0) fully covered.
        assert_eq!(&pixels[4..8], &[255, 255, 255, 255]);
        // Pixel (3,0) untouched.
        assert_eq!(&pixels[12..16], &[0, 0, 0, 255]);
        assert!(paint_mask7(&mut pixels[..8], 4, 4, &shape, CGColor::white(), 4).is_err());
    }

    #[test]
    fn lab_conversion_and_delta_e() {
        let red = srgb_to_lab7(CGColor::red());
        assert!((red.l - 53.2408).abs() < 0.01, "{red:?}");
        assert!((red.a - 80.0925).abs() < 0.01, "{red:?}");
        assert!((red.b - 67.2032).abs() < 0.01, "{red:?}");

        // Round trip through Lab returns the same color.
        let original = CGColor::new(0.2, 0.45, 0.7, 1.0);
        let back = lab_to_srgb7(srgb_to_lab7(original));
        assert!(!back.mapped);
        assert!((back.color.r - 0.2).abs() < 0.01);
        assert!((back.color.g - 0.45).abs() < 0.01);
        assert!((back.color.b - 0.7).abs() < 0.01);

        // CIEDE2000 reference pair (Sharma et al., pair 1).
        let d = delta_e2000_7(
            Lab7 { l: 50.0, a: 2.6772, b: -79.7751 },
            Lab7 { l: 50.0, a: 0.0, b: -82.7485 },
        );
        assert!((d - 2.0425).abs() < 0.001, "{d}");
        let d76 = delta_e76_7(
            Lab7 { l: 50.0, a: 0.0, b: 0.0 },
            Lab7 { l: 53.0, a: 4.0, b: 0.0 },
        );
        assert!((d76 - 5.0).abs() < 1e-9);
    }

    #[test]
    fn lab_gamut_mapping_reduces_chroma() {
        // A saturated Lab color far outside the sRGB gamut.
        let wild = Lab7 { l: 50.0, a: 110.0, b: -110.0 };
        let mapped = lab_to_srgb7(wild);
        assert!(mapped.mapped);
        assert!(mapped.chroma_scale < 1.0);
        assert!(mapped.chroma_scale > 0.0);
        // The mapped color is in gamut and keeps lightness and
        // hue: converting back gives the scaled chroma.
        let back = srgb_to_lab7(mapped.color);
        assert!((back.l - 50.0).abs() < 0.5, "{back:?}");
        let hue_wild = wild.b.atan2(wild.a);
        let hue_back = back.b.atan2(back.a);
        assert!((hue_wild - hue_back).abs() < 0.02);
        let chroma_wild = (wild.a * wild.a + wild.b * wild.b).sqrt();
        let chroma_back = (back.a * back.a + back.b * back.b).sqrt();
        assert!(chroma_back < chroma_wild);
        // Gray is never mapped.
        let gray = lab_to_srgb7(Lab7 { l: 50.0, a: 0.0, b: 0.0 });
        assert!(!gray.mapped);
        assert!((gray.color.r - gray.color.g).abs() < 0.01);
    }
}
