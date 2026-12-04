//! Round 12: PDF optional content group visibility, TrueType
//! glyf composite point matching, JPEG restart marker
//! resynchronization, and ICC profile tag parsing.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round12Error {
    InvalidOptionalContent(String),
    InvalidComposite(String),
    InvalidRestartScan(String),
    InvalidIccProfile(String),
}

impl fmt::Display for Round12Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round12Error::InvalidOptionalContent(m) => {
                write!(f, "invalid optional content: {m}")
            }
            Round12Error::InvalidComposite(m) => {
                write!(f, "invalid composite glyph: {m}")
            }
            Round12Error::InvalidRestartScan(m) => {
                write!(f, "invalid restart scan: {m}")
            }
            Round12Error::InvalidIccProfile(m) => {
                write!(f, "invalid ICC profile: {m}")
            }
        }
    }
}

impl std::error::Error for Round12Error {}

pub type Round12Result<T> = Result<T, Round12Error>;

fn err_oc(msg: &str) -> Round12Error {
    Round12Error::InvalidOptionalContent(msg.to_string())
}

fn err_comp(msg: &str) -> Round12Error {
    Round12Error::InvalidComposite(msg.to_string())
}

fn err_rst(msg: &str) -> Round12Error {
    Round12Error::InvalidRestartScan(msg.to_string())
}

fn err_icc(msg: &str) -> Round12Error {
    Round12Error::InvalidIccProfile(msg.to_string())
}

// ---------------------------------------------------------------------
// PDF optional content groups (ISO 32000 section 8.11)
// ---------------------------------------------------------------------

/// An optional content group (OCG). `default_on` is the state the
/// group starts in before the default configuration applies.
#[derive(Debug, Clone, PartialEq)]
pub struct OcGroup12 {
    pub name: String,
    pub default_on: bool,
    /// Intents the group participates in, e.g. "View", "Design".
    pub intents: Vec<String>,
}

impl OcGroup12 {
    pub fn new12(name: &str, default_on: bool) -> OcGroup12 {
        OcGroup12 {
            name: name.to_string(),
            default_on,
            intents: vec!["View".to_string()],
        }
    }
}

/// Base state of a default configuration: groups not named in the
/// ON or OFF lists keep, gain, or lose visibility accordingly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcBaseState12 {
    On,
    Off,
    Unchanged,
}

/// A visibility expression over group names, as in an optional
/// content membership dictionary's /VE entry.
#[derive(Debug, Clone, PartialEq)]
pub enum OcExpr12 {
    Group(String),
    And(Vec<OcExpr12>),
    Or(Vec<OcExpr12>),
    Not(Box<OcExpr12>),
}

/// The document's optional content configuration: the group list
/// plus the default configuration that seeds initial states.
#[derive(Debug, Clone, PartialEq)]
pub struct OcConfig12 {
    pub groups: Vec<OcGroup12>,
    pub base_state: OcBaseState12,
    pub on_list: Vec<String>,
    pub off_list: Vec<String>,
}

impl OcConfig12 {
    /// Validate the configuration: group names must be unique and
    /// non-empty, and every name in the ON/OFF lists must name a
    /// declared group. A group in both lists is refused.
    pub fn validate12(&self) -> Round12Result<()> {
        let mut seen: HashSet<&str> = HashSet::new();
        for group in &self.groups {
            if group.name.is_empty() {
                return Err(err_oc("group name is empty"));
            }
            if !seen.insert(group.name.as_str()) {
                return Err(err_oc(&format!(
                    "duplicate group name {}",
                    group.name
                )));
            }
        }
        let mut on: HashSet<&str> = HashSet::new();
        for name in &self.on_list {
            if !seen.contains(name.as_str()) {
                return Err(err_oc(&format!(
                    "ON list names undeclared group {name}"
                )));
            }
            on.insert(name.as_str());
        }
        for name in &self.off_list {
            if !seen.contains(name.as_str()) {
                return Err(err_oc(&format!(
                    "OFF list names undeclared group {name}"
                )));
            }
            if on.contains(name.as_str()) {
                return Err(err_oc(&format!(
                    "group {name} is in both ON and OFF lists"
                )));
            }
        }
        Ok(())
    }

    /// The initial state of every group after the default
    /// configuration applies: base state first, then the ON and
    /// OFF lists override it.
    pub fn initial_states12(&self) -> Round12Result<HashMap<String, bool>> {
        self.validate12()?;
        let mut states: HashMap<String, bool> = HashMap::new();
        for group in &self.groups {
            let state = match self.base_state {
                OcBaseState12::On => true,
                OcBaseState12::Off => false,
                OcBaseState12::Unchanged => group.default_on,
            };
            states.insert(group.name.clone(), state);
        }
        for name in &self.on_list {
            states.insert(name.clone(), true);
        }
        for name in &self.off_list {
            states.insert(name.clone(), false);
        }
        Ok(states)
    }
}

/// Evaluate a visibility expression against a state map. A group
/// the map does not know is an error, not a silent false.
pub fn evaluate_visibility12(
    expr: &OcExpr12,
    states: &HashMap<String, bool>,
) -> Round12Result<bool> {
    match expr {
        OcExpr12::Group(name) => states
            .get(name)
            .copied()
            .ok_or_else(|| err_oc(&format!("unknown group {name}"))),
        OcExpr12::And(parts) => {
            if parts.is_empty() {
                return Err(err_oc("And expression has no operands"));
            }
            for part in parts {
                if !evaluate_visibility12(part, states)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        OcExpr12::Or(parts) => {
            if parts.is_empty() {
                return Err(err_oc("Or expression has no operands"));
            }
            for part in parts {
                if evaluate_visibility12(part, states)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        OcExpr12::Not(inner) => Ok(!evaluate_visibility12(inner, states)?),
    }
}

/// Names of the groups visible under the configuration's initial
/// states, in declaration order.
pub fn visible_groups12(config: &OcConfig12) -> Round12Result<Vec<String>> {
    let states = config.initial_states12()?;
    Ok(config
        .groups
        .iter()
        .filter(|g| states.get(&g.name).copied().unwrap_or(false))
        .map(|g| g.name.clone())
        .collect())
}

// ---------------------------------------------------------------------
// TrueType glyf composite point matching
// ---------------------------------------------------------------------

/// One component of a composite glyph. The placement is either an
/// (x, y) offset or a point match: component point
/// `component_point` lands on accumulated point `parent_point`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompositeComponent12 {
    pub glyph_index: u16,
    pub placement: ComponentPlacement12,
    /// 2x2 transform in F2DOT14 units, applied before placement.
    /// Identity is [16384, 0, 0, 16384] (x', y' = a*x + b*y,
    /// c*x + d*y).
    pub transform: [i16; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentPlacement12 {
    Offset { x: i16, y: i16 },
    PointMatch { parent_point: u16, component_point: u16 },
}

/// A simple glyph outline: contour end points and point
/// coordinates in font units.
#[derive(Debug, Clone, PartialEq)]
pub struct SimpleGlyph12 {
    pub points: Vec<(i32, i32)>,
}

/// A component after resolution: the glyph and the translation
/// that places its transformed points into the composite.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedComponent12 {
    pub glyph_index: u16,
    pub dx: i32,
    pub dy: i32,
    pub transform: [i16; 4],
}

fn transform_point12(transform: [i16; 4], x: i32, y: i32) -> (i32, i32) {
    let [a, b, c, d] = transform;
    let tx = (a as i32 * x + b as i32 * y) >> 14;
    let ty = (c as i32 * x + d as i32 * y) >> 14;
    (tx, ty)
}

/// Resolve a composite glyph's components against the glyph
/// table. Point-matched components are translated so the named
/// component point coincides with the named accumulated point;
/// the accumulated point list grows as components are placed, in
/// declaration order, matching the TrueType rule that point
/// numbers index the points accumulated so far (plus the four
/// phantom points are not modeled here).
///
/// Refusals: unknown glyph index, point index out of range for
/// either side, and a point match on the first component (no
/// accumulated points exist yet).
pub fn resolve_composite12(
    components: &[CompositeComponent12],
    glyphs: &HashMap<u16, SimpleGlyph12>,
) -> Round12Result<Vec<PlacedComponent12>> {
    if components.is_empty() {
        return Err(err_comp("composite glyph has no components"));
    }
    let mut accumulated: Vec<(i32, i32)> = Vec::new();
    let mut placed: Vec<PlacedComponent12> = Vec::new();
    for (i, component) in components.iter().enumerate() {
        let glyph = glyphs.get(&component.glyph_index).ok_or_else(|| {
            err_comp(&format!(
                "component {i} references unknown glyph {}",
                component.glyph_index
            ))
        })?;
        let transformed: Vec<(i32, i32)> = glyph
            .points
            .iter()
            .map(|&(x, y)| transform_point12(component.transform, x, y))
            .collect();
        let (dx, dy) = match component.placement {
            ComponentPlacement12::Offset { x, y } => (x as i32, y as i32),
            ComponentPlacement12::PointMatch {
                parent_point,
                component_point,
            } => {
                if accumulated.is_empty() {
                    return Err(err_comp(&format!(
                        "component {i} point-matches with no accumulated points"
                    )));
                }
                let parent = accumulated
                    .get(parent_point as usize)
                    .ok_or_else(|| {
                        err_comp(&format!(
                            "component {i} parent point {parent_point} out of range ({} accumulated)",
                            accumulated.len()
                        ))
                    })?;
                let own = transformed
                    .get(component_point as usize)
                    .ok_or_else(|| {
                        err_comp(&format!(
                            "component {i} point {component_point} out of range ({} points)",
                            transformed.len()
                        ))
                    })?;
                (parent.0 - own.0, parent.1 - own.1)
            }
        };
        for (x, y) in &transformed {
            accumulated.push((x + dx, y + dy));
        }
        placed.push(PlacedComponent12 {
            glyph_index: component.glyph_index,
            dx,
            dy,
            transform: component.transform,
        });
    }
    Ok(placed)
}

/// The full accumulated point list of a resolved composite: every
/// component's transformed points translated into place, in
/// component order.
pub fn accumulated_points12(
    placed: &[PlacedComponent12],
    glyphs: &HashMap<u16, SimpleGlyph12>,
) -> Round12Result<Vec<(i32, i32)>> {
    let mut out: Vec<(i32, i32)> = Vec::new();
    for component in placed {
        let glyph = glyphs.get(&component.glyph_index).ok_or_else(|| {
            err_comp(&format!(
                "placed component references unknown glyph {}",
                component.glyph_index
            ))
        })?;
        for &(x, y) in &glyph.points {
            let (tx, ty) = transform_point12(component.transform, x, y);
            out.push((tx + component.dx, ty + component.dy));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// JPEG restart marker resynchronization
// ---------------------------------------------------------------------

/// One restart interval found in entropy-coded data: the RSTn
/// index (0-7) and the byte offset of the 0xFF marker byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartMark12 {
    pub index: u8,
    pub offset: usize,
}

/// Walk entropy-coded scan data and collect restart markers.
/// Stuffed 0xFF00 pairs are data, not markers. Restart markers
/// must cycle RST0, RST1, ..., RST7, RST0, ...; a marker out of
/// sequence is refused with the expected and found indexes. Any
/// other marker (0xFF followed by a byte that is neither 0x00
/// nor 0xD0-0xD7) ends the scan walk and is refused, since the
/// caller handed us data past the end of the scan.
pub fn scan_restarts12(data: &[u8]) -> Round12Result<Vec<RestartMark12>> {
    let mut marks: Vec<RestartMark12> = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        if i + 1 >= data.len() {
            return Err(err_rst("truncated marker at end of scan data"));
        }
        let next = data[i + 1];
        match next {
            0x00 => {
                i += 2;
            }
            0xD0..=0xD7 => {
                let index = next - 0xD0;
                let expected = (marks.len() % 8) as u8;
                if index != expected {
                    return Err(err_rst(&format!(
                        "restart marker out of sequence at byte {i}: expected RST{expected}, found RST{index}"
                    )));
                }
                marks.push(RestartMark12 { index, offset: i });
                i += 2;
            }
            0xFF => {
                // Fill bytes before a marker are legal; step one
                // byte so the real marker byte is examined next.
                i += 1;
            }
            other => {
                return Err(err_rst(&format!(
                    "non-restart marker 0xFF{other:02X} at byte {i} ends the scan"
                )));
            }
        }
    }
    Ok(marks)
}

/// Resynchronize after corruption: starting the search at
/// `from`, find the next restart marker whose index is
/// `expected_index`, returning its offset and how many bytes
/// were skipped to reach it. Stuffed bytes and fill bytes are
/// stepped over; a marker with a different restart index is
/// also stepped over, since the decoder lost count anyway.
pub fn resync_scan12(
    data: &[u8],
    from: usize,
    expected_index: u8,
) -> Round12Result<(usize, usize)> {
    if expected_index > 7 {
        return Err(err_rst("restart index must be 0-7"));
    }
    let mut i = from;
    while i + 1 < data.len() {
        if data[i] == 0xFF && data[i + 1] == 0xD0 + expected_index {
            return Ok((i, i - from));
        }
        i += 1;
    }
    Err(err_rst(&format!(
        "no RST{expected_index} marker at or after byte {from}"
    )))
}

/// MCU counts per restart interval, given the restart interval
/// (MCUs between markers) and the total MCU count. The last
/// interval takes the remainder; a zero interval means the scan
/// has no restart markers and yields a single interval.
pub fn restart_intervals12(
    restart_interval: u32,
    total_mcus: u32,
) -> Round12Result<Vec<u32>> {
    if total_mcus == 0 {
        return Err(err_rst("scan has no MCUs"));
    }
    if restart_interval == 0 {
        return Ok(vec![total_mcus]);
    }
    let mut out: Vec<u32> = Vec::new();
    let mut remaining = total_mcus;
    while remaining > restart_interval {
        out.push(restart_interval);
        remaining -= restart_interval;
    }
    out.push(remaining);
    Ok(out)
}

// ---------------------------------------------------------------------
// ICC profile tag parsing
// ---------------------------------------------------------------------

/// One entry of an ICC profile's tag table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IccTag12 {
    pub signature: [u8; 4],
    pub offset: u32,
    pub size: u32,
}

/// A parsed ICC profile header and tag table.
#[derive(Debug, Clone, PartialEq)]
pub struct IccProfile12 {
    pub size: u32,
    pub version_major: u8,
    pub version_minor: u8,
    pub device_class: [u8; 4],
    pub color_space: [u8; 4],
    pub pcs: [u8; 4],
    pub tags: Vec<IccTag12>,
}

fn read_u32be(data: &[u8], at: usize) -> Round12Result<u32> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| err_icc(&format!("profile truncated at byte {at}")))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Parse an ICC profile: the 128-byte header (size, version,
/// device class, data color space, PCS, and the 'acsp'
/// signature at byte 36) and the tag table that follows. Tag
/// offsets and sizes must lie inside the profile and start on
/// 4-byte boundaries.
pub fn parse_icc12(data: &[u8]) -> Round12Result<IccProfile12> {
    if data.len() < 132 {
        return Err(err_icc("profile shorter than header plus tag count"));
    }
    let size = read_u32be(data, 0)?;
    if size as usize != data.len() {
        return Err(err_icc(&format!(
            "header size {size} does not match profile length {}",
            data.len()
        )));
    }
    if &data[36..40] != b"acsp" {
        return Err(err_icc("missing 'acsp' signature at byte 36"));
    }
    let version_major = data[8];
    let version_minor = data[9] >> 4;
    let device_class = [data[12], data[13], data[14], data[15]];
    let color_space = [data[16], data[17], data[18], data[19]];
    let pcs = [data[20], data[21], data[22], data[23]];
    let tag_count = read_u32be(data, 128)? as usize;
    let table_end = 132usize
        .checked_add(tag_count.checked_mul(12).ok_or_else(|| {
            err_icc("tag count overflows the profile")
        })?)
        .ok_or_else(|| err_icc("tag table overflows the profile"))?;
    if table_end > data.len() {
        return Err(err_icc("tag table runs past the end of the profile"));
    }
    let mut tags: Vec<IccTag12> = Vec::new();
    let mut signatures: HashSet<[u8; 4]> = HashSet::new();
    for i in 0..tag_count {
        let at = 132 + i * 12;
        let signature = [data[at], data[at + 1], data[at + 2], data[at + 3]];
        if !signatures.insert(signature) {
            return Err(err_icc(&format!(
                "duplicate tag signature {}",
                String::from_utf8_lossy(&signature)
            )));
        }
        let offset = read_u32be(data, at + 4)?;
        let tag_size = read_u32be(data, at + 8)?;
        if offset % 4 != 0 {
            return Err(err_icc(&format!(
                "tag {} offset {offset} is not 4-byte aligned",
                String::from_utf8_lossy(&signature)
            )));
        }
        if (offset as usize).saturating_add(tag_size as usize) > data.len() {
            return Err(err_icc(&format!(
                "tag {} runs past the end of the profile",
                String::from_utf8_lossy(&signature)
            )));
        }
        tags.push(IccTag12 {
            signature,
            offset,
            size: tag_size,
        });
    }
    Ok(IccProfile12 {
        size,
        version_major,
        version_minor,
        device_class,
        color_space,
        pcs,
        tags,
    })
}

impl IccProfile12 {
    pub fn tag12(&self, signature: &[u8; 4]) -> Option<&IccTag12> {
        self.tags.iter().find(|t| &t.signature == signature)
    }

    /// Tag signatures a display-class ('mntr') RGB profile must
    /// carry that this profile lacks.
    pub fn missing_display_tags12(&self) -> Vec<&'static str> {
        if &self.device_class != b"mntr" {
            return Vec::new();
        }
        let required: [(&[u8; 4], &'static str); 7] = [
            (b"desc", "desc"),
            (b"wtpt", "wtpt"),
            (b"rXYZ", "rXYZ"),
            (b"gXYZ", "gXYZ"),
            (b"bXYZ", "bXYZ"),
            (b"rTRC", "rTRC"),
            (b"gTRC", "gTRC"),
        ];
        required
            .iter()
            .filter(|(sig, _)| self.tag12(sig).is_none())
            .map(|(_, name)| *name)
            .collect()
    }
}

/// Read an XYZType tag payload: type signature 'XYZ ', reserved
/// word, then three s15Fixed16 values returned as floats.
pub fn xyz_tag12(payload: &[u8]) -> Round12Result<[f64; 3]> {
    if payload.len() < 20 {
        return Err(err_icc("XYZ tag payload shorter than 20 bytes"));
    }
    if &payload[0..4] != b"XYZ " {
        return Err(err_icc("tag payload is not XYZType"));
    }
    let mut out = [0.0f64; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        let raw = read_u32be(payload, 8 + i * 4)? as i32;
        *slot = raw as f64 / 65536.0;
    }
    Ok(out)
}

/// Read a curveType tag payload holding a single gamma value:
/// type signature 'curv', reserved word, count 1, then one
/// u8Fixed8 gamma.
pub fn gamma_tag12(payload: &[u8]) -> Round12Result<f64> {
    if payload.len() < 14 {
        return Err(err_icc("curve tag payload shorter than 14 bytes"));
    }
    if &payload[0..4] != b"curv" {
        return Err(err_icc("tag payload is not curveType"));
    }
    let count = read_u32be(payload, 8)?;
    if count != 1 {
        return Err(err_icc(&format!(
            "curve holds {count} entries, not a single gamma"
        )));
    }
    let raw = u16::from_be_bytes([payload[12], payload[13]]);
    Ok(raw as f64 / 256.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config12() -> OcConfig12 {
        OcConfig12 {
            groups: vec![
                OcGroup12::new12("Layers", true),
                OcGroup12::new12("Watermark", false),
                OcGroup12::new12("Annotations", true),
            ],
            base_state: OcBaseState12::Unchanged,
            on_list: vec!["Watermark".to_string()],
            off_list: vec!["Annotations".to_string()],
        }
    }

    #[test]
    fn oc_initial_states_apply_base_then_lists() {
        let states = config12().initial_states12().unwrap();
        assert_eq!(states["Layers"], true);
        assert_eq!(states["Watermark"], true);
        assert_eq!(states["Annotations"], false);
        assert_eq!(
            visible_groups12(&config12()).unwrap(),
            vec!["Layers".to_string(), "Watermark".to_string()]
        );
    }

    #[test]
    fn oc_base_off_turns_everything_off_except_on_list() {
        let mut config = config12();
        config.base_state = OcBaseState12::Off;
        config.off_list.clear();
        let states = config.initial_states12().unwrap();
        assert_eq!(states["Layers"], false);
        assert_eq!(states["Watermark"], true);
        assert_eq!(states["Annotations"], false);
    }

    #[test]
    fn oc_validation_refuses_bad_lists() {
        let mut config = config12();
        config.on_list.push("Ghost".to_string());
        assert!(config.validate12().is_err());
        let mut config = config12();
        config.off_list.push("Watermark".to_string());
        assert!(config.validate12().is_err());
        let mut config = config12();
        config.groups.push(OcGroup12::new12("Layers", false));
        assert!(config.validate12().is_err());
    }

    #[test]
    fn oc_visibility_expression_evaluates() {
        let states = config12().initial_states12().unwrap();
        let expr = OcExpr12::And(vec![
            OcExpr12::Group("Layers".to_string()),
            OcExpr12::Not(Box::new(OcExpr12::Group(
                "Annotations".to_string(),
            ))),
        ]);
        assert_eq!(evaluate_visibility12(&expr, &states).unwrap(), true);
        let expr = OcExpr12::Or(vec![
            OcExpr12::Group("Annotations".to_string()),
            OcExpr12::Group("Watermark".to_string()),
        ]);
        assert_eq!(evaluate_visibility12(&expr, &states).unwrap(), true);
        let expr = OcExpr12::Group("Nope".to_string());
        assert!(evaluate_visibility12(&expr, &states).is_err());
    }

    fn glyphs12() -> HashMap<u16, SimpleGlyph12> {
        let mut glyphs = HashMap::new();
        glyphs.insert(
            10,
            SimpleGlyph12 {
                points: vec![(0, 0), (100, 0), (100, 200), (0, 200)],
            },
        );
        glyphs.insert(
            11,
            SimpleGlyph12 {
                points: vec![(0, 0), (50, 0), (25, 40)],
            },
        );
        glyphs
    }

    #[test]
    fn composite_offset_and_point_match_place() {
        let components = vec![
            CompositeComponent12 {
                glyph_index: 10,
                placement: ComponentPlacement12::Offset { x: 0, y: 0 },
                transform: [16384, 0, 0, 16384],
            },
            CompositeComponent12 {
                glyph_index: 11,
                // Component point 0 lands on accumulated point 2
                // (100, 200), so the offset is (100, 200).
                placement: ComponentPlacement12::PointMatch {
                    parent_point: 2,
                    component_point: 0,
                },
                transform: [16384, 0, 0, 16384],
            },
        ];
        let placed = resolve_composite12(&components, &glyphs12()).unwrap();
        assert_eq!((placed[1].dx, placed[1].dy), (100, 200));
        let points = accumulated_points12(&placed, &glyphs12()).unwrap();
        assert_eq!(points.len(), 7);
        assert_eq!(points[4], (100, 200));
        assert_eq!(points[6], (125, 240));
    }

    #[test]
    fn composite_point_match_uses_transformed_points() {
        let components = vec![
            CompositeComponent12 {
                glyph_index: 10,
                placement: ComponentPlacement12::Offset { x: 0, y: 0 },
                transform: [16384, 0, 0, 16384],
            },
            CompositeComponent12 {
                glyph_index: 11,
                // Half scale: component point 1 (50, 0) becomes
                // (25, 0); matching it to parent point 1 (100, 0)
                // gives dx 75.
                placement: ComponentPlacement12::PointMatch {
                    parent_point: 1,
                    component_point: 1,
                },
                transform: [8192, 0, 0, 8192],
            },
        ];
        let placed = resolve_composite12(&components, &glyphs12()).unwrap();
        assert_eq!((placed[1].dx, placed[1].dy), (75, 0));
    }

    #[test]
    fn composite_refusals() {
        let glyphs = glyphs12();
        let first_match = vec![CompositeComponent12 {
            glyph_index: 11,
            placement: ComponentPlacement12::PointMatch {
                parent_point: 0,
                component_point: 0,
            },
            transform: [16384, 0, 0, 16384],
        }];
        assert!(resolve_composite12(&first_match, &glyphs).is_err());
        let unknown = vec![CompositeComponent12 {
            glyph_index: 99,
            placement: ComponentPlacement12::Offset { x: 0, y: 0 },
            transform: [16384, 0, 0, 16384],
        }];
        assert!(resolve_composite12(&unknown, &glyphs).is_err());
        let out_of_range = vec![
            CompositeComponent12 {
                glyph_index: 10,
                placement: ComponentPlacement12::Offset { x: 0, y: 0 },
                transform: [16384, 0, 0, 16384],
            },
            CompositeComponent12 {
                glyph_index: 11,
                placement: ComponentPlacement12::PointMatch {
                    parent_point: 9,
                    component_point: 0,
                },
                transform: [16384, 0, 0, 16384],
            },
        ];
        assert!(resolve_composite12(&out_of_range, &glyphs).is_err());
    }

    #[test]
    fn restart_scan_cycles_and_skips_stuffing() {
        let data: Vec<u8> = vec![
            0x11, 0xFF, 0x00, 0x22, // stuffed FF is data
            0xFF, 0xD0, 0x33, 0xFF, 0xFF, 0xD1, // fill byte then RST1
            0x44, 0xFF, 0xD2,
        ];
        let marks = scan_restarts12(&data).unwrap();
        assert_eq!(marks.len(), 3);
        assert_eq!(marks[0], RestartMark12 { index: 0, offset: 4 });
        assert_eq!(marks[1].index, 1);
        assert_eq!(marks[2].index, 2);
    }

    #[test]
    fn restart_scan_refuses_out_of_sequence() {
        let data: Vec<u8> = vec![0xFF, 0xD1];
        let err = scan_restarts12(&data).unwrap_err();
        assert!(err.to_string().contains("expected RST0"));
        let data: Vec<u8> = vec![0x11, 0xFF, 0xD9];
        assert!(scan_restarts12(&data).is_err());
    }

    #[test]
    fn restart_resync_and_intervals() {
        let data: Vec<u8> = vec![0x99, 0x88, 0xFF, 0xD3, 0x77, 0xFF, 0xD4];
        let (offset, skipped) = resync_scan12(&data, 0, 4).unwrap();
        assert_eq!(offset, 5);
        assert_eq!(skipped, 5);
        assert!(resync_scan12(&data, 0, 5).is_err());
        assert_eq!(
            restart_intervals12(4, 11).unwrap(),
            vec![4, 4, 3]
        );
        assert_eq!(restart_intervals12(0, 11).unwrap(), vec![11]);
        assert!(restart_intervals12(4, 0).is_err());
    }

    fn icc_fixture12() -> Vec<u8> {
        // Header (128) + tag count (4) + 2 tags (24) = 156,
        // padded to 160; payloads at 160 (XYZ, 20 bytes) and
        // 180 (curv, 14 bytes) -> total 196, padded to 196.
        let mut data = vec![0u8; 196];
        data[0..4].copy_from_slice(&196u32.to_be_bytes());
        data[8] = 4;
        data[9] = 0x30;
        data[12..16].copy_from_slice(b"mntr");
        data[16..20].copy_from_slice(b"RGB ");
        data[20..24].copy_from_slice(b"XYZ ");
        data[36..40].copy_from_slice(b"acsp");
        data[128..132].copy_from_slice(&2u32.to_be_bytes());
        data[132..136].copy_from_slice(b"wtpt");
        data[136..140].copy_from_slice(&160u32.to_be_bytes());
        data[140..144].copy_from_slice(&20u32.to_be_bytes());
        data[144..148].copy_from_slice(b"rTRC");
        data[148..152].copy_from_slice(&180u32.to_be_bytes());
        data[152..156].copy_from_slice(&14u32.to_be_bytes());
        data[160..164].copy_from_slice(b"XYZ ");
        // D65 white: X 0.9505, Y 1.0, Z 1.0890 in s15Fixed16.
        let xyz = [0.9505f64, 1.0, 1.0890];
        for (i, v) in xyz.iter().enumerate() {
            let raw = (v * 65536.0) as i32;
            data[168 + i * 4..172 + i * 4].copy_from_slice(&raw.to_be_bytes());
        }
        data[180..184].copy_from_slice(b"curv");
        data[188..192].copy_from_slice(&1u32.to_be_bytes());
        data[192..194].copy_from_slice(&0x0233u16.to_be_bytes()); // 2.2
        data
    }

    #[test]
    fn icc_parses_header_tags_and_payloads() {
        let data = icc_fixture12();
        let profile = parse_icc12(&data).unwrap();
        assert_eq!(profile.version_major, 4);
        assert_eq!(profile.version_minor, 3);
        assert_eq!(profile.tags.len(), 2);
        let wtpt = profile.tag12(b"wtpt").unwrap();
        let xyz = xyz_tag12(&data[wtpt.offset as usize..(wtpt.offset + wtpt.size) as usize])
            .unwrap();
        assert!((xyz[0] - 0.9505).abs() < 0.001);
        assert!((xyz[1] - 1.0).abs() < 0.001);
        assert!((xyz[2] - 1.0890).abs() < 0.001);
        let trc = profile.tag12(b"rTRC").unwrap();
        let gamma =
            gamma_tag12(&data[trc.offset as usize..(trc.offset + trc.size) as usize])
                .unwrap();
        assert!((gamma - 2.2).abs() < 0.01);
        assert_eq!(
            profile.missing_display_tags12(),
            vec!["desc", "rXYZ", "gXYZ", "bXYZ", "gTRC"]
        );
    }

    #[test]
    fn icc_refusals() {
        let mut data = icc_fixture12();
        data[36..40].copy_from_slice(b"XXXX");
        assert!(parse_icc12(&data).is_err());
        let mut data = icc_fixture12();
        data[136..140].copy_from_slice(&162u32.to_be_bytes());
        assert!(parse_icc12(&data).is_err());
        let mut data = icc_fixture12();
        data[0..4].copy_from_slice(&999u32.to_be_bytes());
        assert!(parse_icc12(&data).is_err());
        assert!(xyz_tag12(b"curv....").is_err());
    }
}
