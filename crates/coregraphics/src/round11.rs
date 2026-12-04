//! Round 11: PDF structure trees and marked content, CFF
//! Type 2 charstring subroutine flattening, JPEG progressive
//! scan spectral selection, and gradient mesh shading.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round11Error {
    InvalidStructure(String),
    InvalidMarkedContent(String),
    InvalidCharstring(String),
    InvalidScan(String),
    InvalidMesh(String),
}

impl fmt::Display for Round11Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round11Error::InvalidStructure(m) => write!(f, "invalid structure: {m}"),
            Round11Error::InvalidMarkedContent(m) => {
                write!(f, "invalid marked content: {m}")
            }
            Round11Error::InvalidCharstring(m) => write!(f, "invalid charstring: {m}"),
            Round11Error::InvalidScan(m) => write!(f, "invalid scan: {m}"),
            Round11Error::InvalidMesh(m) => write!(f, "invalid mesh: {m}"),
        }
    }
}

impl std::error::Error for Round11Error {}

pub type Round11Result<T> = Result<T, Round11Error>;

fn err_structure(msg: &str) -> Round11Error {
    Round11Error::InvalidStructure(msg.to_string())
}

fn err_mc(msg: &str) -> Round11Error {
    Round11Error::InvalidMarkedContent(msg.to_string())
}

fn err_cs(msg: &str) -> Round11Error {
    Round11Error::InvalidCharstring(msg.to_string())
}

fn err_scan(msg: &str) -> Round11Error {
    Round11Error::InvalidScan(msg.to_string())
}

fn err_mesh(msg: &str) -> Round11Error {
    Round11Error::InvalidMesh(msg.to_string())
}

// ---------------------------------------------------------------------
// PDF structure tree and marked content
// ---------------------------------------------------------------------

/// Standard structure types from ISO 32000 Table 333 (grouping,
/// block-level, inline-level, and illustration elements).
pub const STANDARD_STRUCT_TYPES11: &[&str] = &[
    "Document", "DocumentFragment", "Part", "Art", "Sect", "Div", "BlockQuote",
    "Caption", "TOC", "TOCI", "Index", "NonStruct", "Private", "P", "H", "H1",
    "H2", "H3", "H4", "H5", "H6", "L", "LI", "Lbl", "LBody", "Table", "TR",
    "TH", "TD", "THead", "TBody", "TFoot", "Span", "Quote", "Note", "Reference",
    "BibEntry", "Code", "Link", "Annot", "Ruby", "RB", "RT", "RP", "Warichu",
    "WT", "WP", "Figure", "Formula", "Form",
];

#[derive(Debug, Clone, PartialEq)]
pub enum StructKid11 {
    Elem(Box<StructElem11>),
    Mcid { page: u32, mcid: u32 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructElem11 {
    pub ty: String,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub alt: Option<String>,
    pub actual_text: Option<String>,
    pub kids: Vec<StructKid11>,
}

impl StructElem11 {
    pub fn new11(ty: &str) -> Self {
        StructElem11 {
            ty: ty.to_string(),
            title: None,
            lang: None,
            alt: None,
            actual_text: None,
            kids: Vec::new(),
        }
    }

    pub fn elem11(mut self, kid: StructElem11) -> Self {
        self.kids.push(StructKid11::Elem(Box::new(kid)));
        self
    }

    pub fn mcid11(mut self, page: u32, mcid: u32) -> Self {
        self.kids.push(StructKid11::Mcid { page, mcid });
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StructReport11 {
    pub elements: usize,
    pub mcids: usize,
    pub max_depth: usize,
    pub figures_without_alt: usize,
    pub pages: Vec<u32>,
    pub issues: Vec<String>,
}

fn is_standard11(ty: &str) -> bool {
    STANDARD_STRUCT_TYPES11.contains(&ty)
}

fn walk_struct11(
    elem: &StructElem11,
    depth: usize,
    role_map: &HashMap<String, String>,
    seen_mcids: &mut HashSet<(u32, u32)>,
    report: &mut StructReport11,
) {
    report.elements += 1;
    report.max_depth = report.max_depth.max(depth);
    if depth > 64 {
        report
            .issues
            .push(format!("structure depth past 64 at {}", elem.ty));
        return;
    }
    if elem.ty.is_empty() {
        report.issues.push("structure element with empty type".to_string());
    } else if !is_standard11(&elem.ty) {
        match role_map.get(&elem.ty) {
            Some(mapped) if is_standard11(mapped) => {}
            Some(mapped) => report.issues.push(format!(
                "role map sends {} to nonstandard type {}",
                elem.ty, mapped
            )),
            None => report
                .issues
                .push(format!("nonstandard structure type {} has no role map entry", elem.ty)),
        }
    }
    if elem.ty == "Figure" && elem.alt.as_deref().unwrap_or("").is_empty() {
        report.figures_without_alt += 1;
        report.issues.push("Figure element without alt text".to_string());
    }
    if elem.ty == "L" {
        for kid in &elem.kids {
            if let StructKid11::Elem(child) = kid {
                if child.ty != "LI" {
                    report
                        .issues
                        .push(format!("list child is {}, not LI", child.ty));
                }
            }
        }
    }
    if elem.ty == "Table" {
        for kid in &elem.kids {
            if let StructKid11::Elem(child) = kid {
                if !matches!(child.ty.as_str(), "TR" | "THead" | "TBody" | "TFoot" | "Caption") {
                    report
                        .issues
                        .push(format!("table child is {}, not a row or row group", child.ty));
                }
            }
        }
    }
    for kid in &elem.kids {
        match kid {
            StructKid11::Elem(child) => {
                walk_struct11(child, depth + 1, role_map, seen_mcids, report)
            }
            StructKid11::Mcid { page, mcid } => {
                report.mcids += 1;
                if !seen_mcids.insert((*page, *mcid)) {
                    report
                        .issues
                        .push(format!("duplicate MCID {mcid} on page {page}"));
                }
                if !report.pages.contains(page) {
                    report.pages.push(*page);
                }
            }
        }
    }
}

/// Validate a structure tree: standard types (or role-mapped
/// ones), list and table child shapes, MCID uniqueness per
/// page, Figure alt text, and a depth cap. Problems collect
/// into the report; an empty root type is the only hard error.
pub fn validate_struct_tree11(
    root: &StructElem11,
    role_map: &HashMap<String, String>,
) -> Round11Result<StructReport11> {
    if root.ty.is_empty() {
        return Err(err_structure("root element has no type"));
    }
    let mut report = StructReport11::default();
    let mut seen = HashSet::new();
    walk_struct11(root, 1, role_map, &mut seen, &mut report);
    report.pages.sort_unstable();
    Ok(report)
}

/// MCIDs for one page in tree (reading) order.
pub fn reading_order11(root: &StructElem11, page: u32) -> Vec<u32> {
    fn go(elem: &StructElem11, page: u32, out: &mut Vec<u32>) {
        for kid in &elem.kids {
            match kid {
                StructKid11::Elem(child) => go(child, page, out),
                StructKid11::Mcid { page: p, mcid } if *p == page => out.push(*mcid),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(root, page, &mut out);
    out
}

/// The chain of structure types from the root down to the
/// element owning an MCID, or None when the MCID is absent.
pub fn structure_path11(root: &StructElem11, page: u32, mcid: u32) -> Option<Vec<String>> {
    fn go(elem: &StructElem11, page: u32, mcid: u32, path: &mut Vec<String>) -> bool {
        path.push(elem.ty.clone());
        for kid in &elem.kids {
            match kid {
                StructKid11::Elem(child) => {
                    if go(child, page, mcid, path) {
                        return true;
                    }
                }
                StructKid11::Mcid { page: p, mcid: m } if *p == page && *m == mcid => {
                    return true;
                }
                _ => {}
            }
        }
        path.pop();
        false
    }
    let mut path = Vec::new();
    if go(root, page, mcid, &mut path) {
        Some(path)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MarkedOp11 {
    Begin { tag: String, mcid: Option<u32>, actual_text: Option<String>, lang: Option<String> },
    End,
    Point { tag: String, mcid: Option<u32> },
}

fn parse_props11(text: &str) -> (Option<u32>, Option<String>, Option<String>) {
    let mut mcid = None;
    let mut actual = None;
    let mut lang = None;
    if let Some(pos) = text.find("/MCID") {
        let rest = text[pos + 5..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        mcid = digits.parse::<u32>().ok();
    }
    for (key, slot) in [("/ActualText", &mut actual), ("/Lang", &mut lang)] {
        if let Some(pos) = text.find(key) {
            let rest = &text[pos + key.len()..];
            if let Some(open) = rest.find('(') {
                if let Some(close) = rest[open..].find(')') {
                    *slot = Some(rest[open + 1..open + close].to_string());
                }
            }
        }
    }
    (mcid, actual, lang)
}

/// Parse marked-content operators (BMC, BDC, EMC, MP, DP)
/// from a content stream. Nesting must balance: an EMC with
/// nothing open, or an unclosed begin at end of stream, is
/// an error naming the position.
pub fn parse_marked_content11(stream: &[u8]) -> Round11Result<Vec<MarkedOp11>> {
    let text = String::from_utf8_lossy(stream);
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut ops = Vec::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i] {
            "BMC" => {
                if i == 0 || !tokens[i - 1].starts_with('/') {
                    return Err(err_mc("BMC without a preceding tag"));
                }
                let tag = tokens[i - 1][1..].to_string();
                depth += 1;
                ops.push(MarkedOp11::Begin { tag, mcid: None, actual_text: None, lang: None });
            }
            "BDC" => {
                // Form: /Tag << /MCID n ... >> BDC. The dict may
                // span tokens; scan back to the tag.
                let mut j = i;
                let mut dict = String::new();
                let mut tag = None;
                while j > 0 {
                    j -= 1;
                    if tokens[j].starts_with('/') && tokens[j] != "<<" {
                        // A tag is a name not followed by a value
                        // inside the dict; the first name before
                        // "<<" wins.
                        if dict.contains("<<") || tokens[j + 1] == "<<" {
                            tag = Some(tokens[j][1..].to_string());
                            break;
                        }
                    }
                    dict = format!("{} {}", tokens[j], dict);
                }
                let tag = match tag {
                    Some(t) => t,
                    None => return Err(err_mc("BDC without a preceding tag")),
                };
                let (mcid, actual_text, lang) = parse_props11(&dict);
                depth += 1;
                ops.push(MarkedOp11::Begin { tag, mcid, actual_text, lang });
            }
            "EMC" => {
                if depth == 0 {
                    return Err(err_mc("EMC with no open marked-content sequence"));
                }
                depth -= 1;
                ops.push(MarkedOp11::End);
            }
            "MP" | "DP" => {
                if i == 0 || !tokens[i - 1].starts_with('/') {
                    return Err(err_mc("marked-content point without a tag"));
                }
                let tag = tokens[i - 1][1..].to_string();
                ops.push(MarkedOp11::Point { tag, mcid: None });
            }
            _ => {}
        }
        i += 1;
    }
    if depth != 0 {
        return Err(err_mc("unclosed marked-content sequence at end of stream"));
    }
    Ok(ops)
}

/// Cross-check marked content against a structure tree: every
/// MCID named by a BDC on the page must exist in the tree,
/// and every tree MCID for the page should be produced by
/// the stream. Returns the problems found.
pub fn cross_check_marked11(
    root: &StructElem11,
    page: u32,
    ops: &[MarkedOp11],
) -> Vec<String> {
    let tree_mcids: HashSet<u32> = reading_order11(root, page).into_iter().collect();
    let mut stream_mcids: HashSet<u32> = HashSet::new();
    let mut problems = Vec::new();
    for op in ops {
        if let MarkedOp11::Begin { mcid: Some(m), .. } = op {
            if !stream_mcids.insert(*m) {
                problems.push(format!("MCID {m} produced twice by the content stream"));
            }
            if !tree_mcids.contains(m) {
                problems.push(format!("MCID {m} in content stream but not in structure tree"));
            }
        }
    }
    for m in &tree_mcids {
        if !stream_mcids.contains(m) {
            problems.push(format!("MCID {m} in structure tree but never produced"));
        }
    }
    problems.sort();
    problems
}

// ---------------------------------------------------------------------
// CFF Type 2 charstring subroutine flattening
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum FlatOp11 {
    Number(f64),
    Op(u16),
}

/// Type 2 subroutine bias for a subroutine count.
pub fn subr_bias11(count: usize) -> i32 {
    if count < 1240 {
        107
    } else if count < 33900 {
        1131
    } else {
        32768
    }
}

fn tokenize_charstring11(bytes: &[u8]) -> Round11Result<Vec<FlatOp11>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            32..=246 => {
                out.push(FlatOp11::Number(b as f64 - 139.0));
                i += 1;
            }
            247..=250 => {
                if i + 1 >= bytes.len() {
                    return Err(err_cs("truncated two-byte number"));
                }
                out.push(FlatOp11::Number(
                    (b as f64 - 247.0) * 256.0 + bytes[i + 1] as f64 + 108.0,
                ));
                i += 2;
            }
            251..=254 => {
                if i + 1 >= bytes.len() {
                    return Err(err_cs("truncated two-byte number"));
                }
                out.push(FlatOp11::Number(
                    -(b as f64 - 251.0) * 256.0 - bytes[i + 1] as f64 - 108.0,
                ));
                i += 2;
            }
            28 => {
                if i + 2 >= bytes.len() {
                    return Err(err_cs("truncated shortint"));
                }
                out.push(FlatOp11::Number(
                    i16::from_be_bytes([bytes[i + 1], bytes[i + 2]]) as f64,
                ));
                i += 3;
            }
            255 => {
                if i + 4 >= bytes.len() {
                    return Err(err_cs("truncated fixed number"));
                }
                let raw = i32::from_be_bytes([bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4]]);
                out.push(FlatOp11::Number(raw as f64 / 65536.0));
                i += 5;
            }
            12 => {
                if i + 1 >= bytes.len() {
                    return Err(err_cs("truncated escaped operator"));
                }
                out.push(FlatOp11::Op(1200 + bytes[i + 1] as u16));
                i += 2;
            }
            0..=31 => {
                out.push(FlatOp11::Op(b as u16));
                i += 1;
            }
        }
    }
    Ok(out)
}

const OP_CALLSUBR: u16 = 10;
const OP_RETURN: u16 = 11;
const OP_ENDCHAR: u16 = 14;
const OP_CALLGSUBR: u16 = 29;
const MAX_SUBR_DEPTH11: usize = 10;

fn flatten_into11(
    tokens: &[FlatOp11],
    local_subrs: &[Vec<u8>],
    global_subrs: &[Vec<u8>],
    depth: usize,
    stack: &mut Vec<(bool, usize)>,
    out: &mut Vec<FlatOp11>,
    in_subr: bool,
) -> Round11Result<bool> {
    // Returns true when an endchar terminated the charstring.
    let mut pending: Vec<FlatOp11> = Vec::new();
    for tok in tokens {
        match tok {
            FlatOp11::Number(_) => pending.push(tok.clone()),
            FlatOp11::Op(OP_CALLSUBR) | FlatOp11::Op(OP_CALLGSUBR) => {
                let global = matches!(tok, FlatOp11::Op(OP_CALLGSUBR));
                let operand = match pending.pop() {
                    Some(FlatOp11::Number(n)) => n,
                    _ => return Err(err_cs("subroutine call without an operand")),
                };
                let table = if global { global_subrs } else { local_subrs };
                let index = operand as i32 + subr_bias11(table.len());
                if index < 0 || index as usize >= table.len() {
                    return Err(err_cs("subroutine index out of range"));
                }
                let index = index as usize;
                if depth + 1 > MAX_SUBR_DEPTH11 {
                    return Err(err_cs("subroutine nesting past depth 10"));
                }
                if stack.contains(&(global, index)) {
                    return Err(err_cs("recursive subroutine call"));
                }
                out.extend(pending.drain(..));
                let sub_tokens = tokenize_charstring11(&table[index])?;
                stack.push((global, index));
                let ended =
                    flatten_into11(&sub_tokens, local_subrs, global_subrs, depth + 1, stack, out, true)?;
                stack.pop();
                if ended {
                    return Ok(true);
                }
            }
            FlatOp11::Op(OP_RETURN) => {
                if !in_subr {
                    return Err(err_cs("return outside a subroutine"));
                }
                out.extend(pending.drain(..));
                return Ok(false);
            }
            FlatOp11::Op(OP_ENDCHAR) => {
                out.extend(pending.drain(..));
                out.push(FlatOp11::Op(OP_ENDCHAR));
                return Ok(true);
            }
            FlatOp11::Op(_) => {
                out.extend(pending.drain(..));
                out.push(tok.clone());
            }
        }
    }
    out.extend(pending);
    if in_subr {
        // A subroutine that falls off its end returns implicitly
        // in lenient readers; Type 2 requires an explicit
        // return, so treat the missing return as an error.
        return Err(err_cs("subroutine ends without return"));
    }
    Ok(false)
}

/// Inline every callsubr/callgsubr in a Type 2 charstring.
/// The result holds no call or return operators. Recursion
/// (direct or through a cycle) and nesting past the Type 2
/// depth limit of 10 are errors, as are out-of-range indexes
/// and a return at top level. The charstring must end with
/// endchar.
pub fn flatten_charstring11(
    bytes: &[u8],
    local_subrs: &[Vec<u8>],
    global_subrs: &[Vec<u8>],
) -> Round11Result<Vec<FlatOp11>> {
    let tokens = tokenize_charstring11(bytes)?;
    let mut out = Vec::new();
    let mut stack = Vec::new();
    let ended = flatten_into11(&tokens, local_subrs, global_subrs, 0, &mut stack, &mut out, false)?;
    if !ended {
        return Err(err_cs("charstring does not end with endchar"));
    }
    Ok(out)
}

/// Count operators of one kind in a flattened charstring.
pub fn count_ops11(flat: &[FlatOp11], op: u16) -> usize {
    flat.iter().filter(|t| **t == FlatOp11::Op(op)).count()
}

/// Subroutine indexes a charstring references, in call order
/// (local and global tracked separately). Useful for subset
/// planning: unreferenced subroutines can be dropped.
pub fn referenced_subrs11(
    bytes: &[u8],
    local_count: usize,
    global_count: usize,
) -> Round11Result<(Vec<usize>, Vec<usize>)> {
    let tokens = tokenize_charstring11(bytes)?;
    let mut local = Vec::new();
    let mut global = Vec::new();
    let mut pending: Option<f64> = None;
    for tok in &tokens {
        match tok {
            FlatOp11::Number(n) => pending = Some(*n),
            FlatOp11::Op(OP_CALLSUBR) => {
                let n = pending.take().ok_or_else(|| err_cs("callsubr without operand"))?;
                let idx = n as i32 + subr_bias11(local_count);
                if idx < 0 || idx as usize >= local_count {
                    return Err(err_cs("local subroutine index out of range"));
                }
                local.push(idx as usize);
            }
            FlatOp11::Op(OP_CALLGSUBR) => {
                let n = pending.take().ok_or_else(|| err_cs("callgsubr without operand"))?;
                let idx = n as i32 + subr_bias11(global_count);
                if idx < 0 || idx as usize >= global_count {
                    return Err(err_cs("global subroutine index out of range"));
                }
                global.push(idx as usize);
            }
            FlatOp11::Op(_) => pending = None,
        }
    }
    Ok((local, global))
}

// ---------------------------------------------------------------------
// JPEG progressive scan spectral selection
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanParams11 {
    pub ss: u8,
    pub se: u8,
    pub ah: u8,
    pub al: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompInfo11 {
    pub id: u8,
    pub h: u8,
    pub v: u8,
    pub tq: u8,
}

/// Validate one scan header against the JPEG rules: baseline
/// scans carry the full spectrum at full precision; a
/// progressive DC scan has Ss=Se=0; an AC scan names exactly
/// one component; successive approximation points stay in
/// 0..=13 with Ah>0 only on refinement scans.
pub fn validate_scan11(
    params: ScanParams11,
    progressive: bool,
    components: &[CompInfo11],
) -> Round11Result<()> {
    if components.is_empty() || components.len() > 4 {
        return Err(err_scan("scan names 0 or more than 4 components"));
    }
    for c in components {
        if c.h == 0 || c.h > 4 || c.v == 0 || c.v > 4 {
            return Err(err_scan("sampling factor outside 1..=4"));
        }
        if c.tq > 3 {
            return Err(err_scan("quantization table id past 3"));
        }
    }
    if !progressive {
        if params.ss != 0 || params.se != 63 || params.ah != 0 || params.al != 0 {
            return Err(err_scan("baseline scan must carry Ss=0, Se=63, Ah=Al=0"));
        }
        return Ok(());
    }
    if params.ss > params.se || params.se > 63 {
        return Err(err_scan("spectral selection outside 0..=63 or Ss past Se"));
    }
    if params.ah > 13 || params.al > 13 {
        return Err(err_scan("successive approximation point past 13"));
    }
    if params.ah > 0 && params.al != params.ah - 1 {
        return Err(err_scan("refinement scan must set Al = Ah - 1"));
    }
    if params.ss == 0 {
        if params.se != 0 {
            return Err(err_scan("DC scan must set Se = 0"));
        }
    } else if components.len() != 1 {
        return Err(err_scan("AC scan must name exactly one component"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoeffState11 {
    started: bool,
    next_ah: u8,
    done: bool,
}

/// Tracks a progressive scan sequence per component and
/// coefficient: initial scans start coefficients at some Al,
/// refinement scans must continue from the previous Al, and
/// coverage completes when every coefficient reaches Al=0.
#[derive(Debug, Clone)]
pub struct ScanSequence11 {
    progressive: bool,
    comps: Vec<CompInfo11>,
    state: HashMap<u8, [CoeffState11; 64]>,
    scans: usize,
}

impl ScanSequence11 {
    pub fn new11(progressive: bool, comps: Vec<CompInfo11>) -> Round11Result<Self> {
        if comps.is_empty() || comps.len() > 4 {
            return Err(err_scan("frame names 0 or more than 4 components"));
        }
        let mut state = HashMap::new();
        for c in &comps {
            state.insert(c.id, [CoeffState11 { started: false, next_ah: 0, done: false }; 64]);
        }
        Ok(ScanSequence11 { progressive, comps, state, scans: 0 })
    }

    pub fn add_scan11(
        &mut self,
        params: ScanParams11,
        comp_ids: &[u8],
    ) -> Round11Result<()> {
        let named: Vec<CompInfo11> = comp_ids
            .iter()
            .map(|id| {
                self.comps
                    .iter()
                    .find(|c| c.id == *id)
                    .copied()
                    .ok_or_else(|| err_scan("scan names an unknown component"))
            })
            .collect::<Round11Result<Vec<_>>>()?;
        validate_scan11(params, self.progressive, &named)?;
        if !self.progressive {
            if self.scans > 0 {
                return Err(err_scan("baseline frame carries exactly one scan"));
            }
            for id in comp_ids {
                let st = self.state.get_mut(id).unwrap();
                for cell in st.iter_mut() {
                    cell.started = true;
                    cell.done = true;
                }
            }
            self.scans += 1;
            return Ok(());
        }
        for id in comp_ids {
            let st = self.state.get_mut(id).unwrap();
            for k in params.ss..=params.se {
                let cell = &mut st[k as usize];
                if params.ah == 0 {
                    if cell.started {
                        return Err(err_scan("coefficient gets a second initial scan"));
                    }
                    cell.started = true;
                    cell.next_ah = params.al;
                    cell.done = params.al == 0;
                } else {
                    if !cell.started {
                        return Err(err_scan("refinement scan before any initial scan"));
                    }
                    if cell.done {
                        return Err(err_scan("refinement scan for a finished coefficient"));
                    }
                    if params.ah != cell.next_ah {
                        return Err(err_scan(
                            "refinement Ah does not continue the previous Al",
                        ));
                    }
                    cell.next_ah = params.al;
                    cell.done = params.al == 0;
                }
            }
        }
        self.scans += 1;
        Ok(())
    }

    /// Fraction of coefficients (over all components) fully
    /// decoded at Al=0, 0.0..=1.0.
    pub fn coverage11(&self) -> f64 {
        let total = self.state.len() * 64;
        if total == 0 {
            return 0.0;
        }
        let done: usize = self
            .state
            .values()
            .map(|st| st.iter().filter(|c| c.done).count())
            .sum();
        done as f64 / total as f64
    }

    pub fn is_complete11(&self) -> bool {
        self.coverage11() >= 1.0
    }

    pub fn scan_count11(&self) -> usize {
        self.scans
    }
}

// ---------------------------------------------------------------------
// Gradient mesh shading
// ---------------------------------------------------------------------

pub type Rgb11 = (f64, f64, f64);
pub type Point11 = (f64, f64);

/// A Coons patch: a 4x4 control grid (row-major, corners at
/// indexes 0, 3, 12, 15) with a color at each corner, in
/// corner order (0,0), (1,0), (0,1), (1,1).
#[derive(Debug, Clone, PartialEq)]
pub struct MeshPatch11 {
    pub points: [Point11; 16],
    pub colors: [Rgb11; 4],
}

fn lerp11(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn cubic11(p: [Point11; 4], t: f64) -> Point11 {
    let mt = 1.0 - t;
    let w0 = mt * mt * mt;
    let w1 = 3.0 * mt * mt * t;
    let w2 = 3.0 * mt * t * t;
    let w3 = t * t * t;
    (
        w0 * p[0].0 + w1 * p[1].0 + w2 * p[2].0 + w3 * p[3].0,
        w0 * p[0].1 + w1 * p[1].1 + w2 * p[2].1 + w3 * p[3].1,
    )
}

fn check_patch11(patch: &MeshPatch11) -> Round11Result<()> {
    for p in &patch.points {
        if !p.0.is_finite() || !p.1.is_finite() {
            return Err(err_mesh("patch point is not finite"));
        }
    }
    for c in &patch.colors {
        for v in [c.0, c.1, c.2] {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err(err_mesh("patch color outside 0..=1"));
            }
        }
    }
    Ok(())
}

/// Sample a Coons patch at (u, v): position from the four
/// boundary curves (ruled surfaces blended, bilinear corner
/// term subtracted), color bilinear over the corners.
pub fn sample_mesh11(patch: &MeshPatch11, u: f64, v: f64) -> Round11Result<(Point11, Rgb11)> {
    check_patch11(patch)?;
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return Err(err_mesh("sample position outside 0..=1"));
    }
    let p = &patch.points;
    let bottom = cubic11([p[0], p[1], p[2], p[3]], u);
    let top = cubic11([p[12], p[13], p[14], p[15]], u);
    let left = cubic11([p[0], p[4], p[8], p[12]], v);
    let right = cubic11([p[3], p[7], p[11], p[15]], v);
    let corner = (
        lerp11(lerp11(p[0].0, p[3].0, u), lerp11(p[12].0, p[15].0, u), v),
        lerp11(lerp11(p[0].1, p[3].1, u), lerp11(p[12].1, p[15].1, u), v),
    );
    let pos = (
        lerp11(bottom.0, top.0, v) + lerp11(left.0, right.0, u) - corner.0,
        lerp11(bottom.1, top.1, v) + lerp11(left.1, right.1, u) - corner.1,
    );
    let c = &patch.colors;
    let color = (
        lerp11(lerp11(c[0].0, c[1].0, u), lerp11(c[2].0, c[3].0, u), v),
        lerp11(lerp11(c[0].1, c[1].1, u), lerp11(c[2].1, c[3].1, u), v),
        lerp11(lerp11(c[0].2, c[1].2, u), lerp11(c[2].2, c[3].2, u), v),
    );
    Ok((pos, color))
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshVertex11 {
    pub pos: Point11,
    pub color: Rgb11,
}

/// Tessellate a patch into a (steps+1)^2 vertex grid with
/// triangle indices (two triangles per cell).
pub fn triangulate_mesh11(
    patch: &MeshPatch11,
    steps: usize,
) -> Round11Result<(Vec<MeshVertex11>, Vec<u32>)> {
    if steps == 0 || steps > 256 {
        return Err(err_mesh("tessellation steps outside 1..=256"));
    }
    check_patch11(patch)?;
    let mut verts = Vec::with_capacity((steps + 1) * (steps + 1));
    for j in 0..=steps {
        for i in 0..=steps {
            let (pos, color) =
                sample_mesh11(patch, i as f64 / steps as f64, j as f64 / steps as f64)?;
            verts.push(MeshVertex11 { pos, color });
        }
    }
    let mut idx = Vec::with_capacity(steps * steps * 6);
    let row = (steps + 1) as u32;
    for j in 0..steps as u32 {
        for i in 0..steps as u32 {
            let a = j * row + i;
            let b = a + 1;
            let c = a + row;
            let d = c + 1;
            idx.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    Ok((verts, idx))
}

/// Axis-aligned bounds over the control grid (a conservative
/// bound for the patch surface).
pub fn mesh_bounds11(patch: &MeshPatch11) -> Round11Result<(Point11, Point11)> {
    check_patch11(patch)?;
    let mut min = (f64::INFINITY, f64::INFINITY);
    let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in &patch.points {
        min.0 = min.0.min(p.0);
        min.1 = min.1.min(p.1);
        max.0 = max.0.max(p.0);
        max.1 = max.1.max(p.1);
    }
    Ok((min, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tree11() -> StructElem11 {
        StructElem11::new11("Document")
            .elem11(
                StructElem11::new11("H1").mcid11(0, 0),
            )
            .elem11(
                StructElem11::new11("P").mcid11(0, 1).mcid11(0, 2),
            )
            .elem11(StructElem11::new11("Figure").mcid11(0, 3))
            .elem11(
                StructElem11::new11("L")
                    .elem11(StructElem11::new11("LI").mcid11(1, 0))
                    .elem11(StructElem11::new11("LI").mcid11(1, 1)),
            )
    }

    #[test]
    fn struct_tree_validates_and_reports() {
        let report = validate_struct_tree11(&sample_tree11(), &HashMap::new()).unwrap();
        assert_eq!(report.elements, 7);
        assert_eq!(report.mcids, 6);
        assert_eq!(report.pages, vec![0, 1]);
        assert_eq!(report.figures_without_alt, 1);
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.max_depth, 3);
    }

    #[test]
    fn struct_tree_flags_duplicates_and_bad_children() {
        let tree = StructElem11::new11("Document")
            .elem11(StructElem11::new11("P").mcid11(0, 1).mcid11(0, 1))
            .elem11(StructElem11::new11("L").elem11(StructElem11::new11("P").mcid11(0, 2)))
            .elem11(StructElem11::new11("CustomThing").mcid11(0, 3));
        let report = validate_struct_tree11(&tree, &HashMap::new()).unwrap();
        assert!(report.issues.iter().any(|i| i.contains("duplicate MCID")));
        assert!(report.issues.iter().any(|i| i.contains("not LI")));
        assert!(report.issues.iter().any(|i| i.contains("no role map")));
        let mut roles = HashMap::new();
        roles.insert("CustomThing".to_string(), "Div".to_string());
        let mapped = validate_struct_tree11(&tree, &roles).unwrap();
        assert!(!mapped.issues.iter().any(|i| i.contains("role map")));
    }

    #[test]
    fn reading_order_and_structure_path() {
        let tree = sample_tree11();
        assert_eq!(reading_order11(&tree, 0), vec![0, 1, 2, 3]);
        assert_eq!(reading_order11(&tree, 1), vec![0, 1]);
        assert_eq!(
            structure_path11(&tree, 1, 1).unwrap(),
            vec!["Document".to_string(), "L".to_string(), "LI".to_string()]
        );
        assert!(structure_path11(&tree, 0, 99).is_none());
    }

    #[test]
    fn marked_content_parses_and_balances() {
        let stream = b"/P << /MCID 0 >> BDC BT (hi) Tj ET EMC /Figure << /MCID 1 /Alt (cat) >> BDC EMC";
        let ops = parse_marked_content11(stream).unwrap();
        assert_eq!(ops.len(), 4);
        match &ops[0] {
            MarkedOp11::Begin { tag, mcid, .. } => {
                assert_eq!(tag, "P");
                assert_eq!(*mcid, Some(0));
            }
            other => panic!("expected begin, got {other:?}"),
        }
        assert!(parse_marked_content11(b"EMC").is_err());
        assert!(parse_marked_content11(b"/P BMC").is_err());
        let nested = parse_marked_content11(b"/Span BMC /Span BMC EMC EMC").unwrap();
        assert_eq!(nested.len(), 4);
    }

    #[test]
    fn marked_content_cross_checks_tree() {
        let tree = StructElem11::new11("Document")
            .elem11(StructElem11::new11("P").mcid11(0, 0).mcid11(0, 1));
        let ops = parse_marked_content11(b"/P << /MCID 0 >> BDC EMC /P << /MCID 5 >> BDC EMC").unwrap();
        let problems = cross_check_marked11(&tree, 0, &ops);
        assert!(problems.iter().any(|p| p.contains("MCID 5")));
        assert!(problems.iter().any(|p| p.contains("MCID 1")));
        let good = parse_marked_content11(b"/P << /MCID 0 >> BDC EMC /P << /MCID 1 >> BDC EMC").unwrap();
        assert!(cross_check_marked11(&tree, 0, &good).is_empty());
    }

    fn num11(n: i32) -> u8 {
        (n + 139) as u8
    }

    #[test]
    fn charstring_flattens_subroutines() {
        // Local subr 0 (bias 107): "10 20 rmoveto(21) return".
        let subr = vec![num11(10), num11(20), 21, 11];
        // Main: call subr 0 (operand -107), then 5 hlineto(6), endchar.
        let main = vec![num11(-107), 10, num11(5), 6, 14];
        let flat = flatten_charstring11(&main, &[subr], &[]).unwrap();
        assert_eq!(count_ops11(&flat, 10), 0);
        assert_eq!(count_ops11(&flat, 11), 0);
        assert_eq!(count_ops11(&flat, 21), 1);
        assert_eq!(count_ops11(&flat, 6), 1);
        assert_eq!(flat.last(), Some(&FlatOp11::Op(14)));
        // Numbers survive in order.
        let nums: Vec<f64> = flat
            .iter()
            .filter_map(|t| match t {
                FlatOp11::Number(n) => Some(*n),
                _ => None,
            })
            .collect();
        assert_eq!(nums, vec![10.0, 20.0, 5.0]);
    }

    #[test]
    fn charstring_rejects_recursion_and_bad_indexes() {
        // Subr 0 calls itself.
        let recursive = vec![num11(-107), 10, 11];
        let main = vec![num11(-107), 10, 14];
        assert!(flatten_charstring11(&main, &[recursive], &[]).is_err());
        // Index past the table.
        let bad = vec![num11(-100), 10, 14];
        assert!(flatten_charstring11(&bad, &[vec![11]], &[]).is_err());
        // Return at top level.
        assert!(flatten_charstring11(&[11, 14], &[], &[]).is_err());
        // Missing endchar.
        assert!(flatten_charstring11(&[num11(1), 6], &[], &[]).is_err());
        // Subroutine without return.
        let no_return = vec![num11(3), 6];
        let call = vec![num11(-107), 10, 14];
        assert!(flatten_charstring11(&call, &[no_return], &[]).is_err());
    }

    #[test]
    fn charstring_bias_and_references() {
        assert_eq!(subr_bias11(10), 107);
        assert_eq!(subr_bias11(2000), 1131);
        assert_eq!(subr_bias11(40000), 32768);
        let main = vec![num11(-107), 10, num11(-106), 10, num11(-107), 29, 14];
        let (local, global) = referenced_subrs11(&main, 4, 2).unwrap();
        assert_eq!(local, vec![0, 1]);
        assert_eq!(global, vec![0]);
    }

    #[test]
    fn scan_validation_rules() {
        let comps = [CompInfo11 { id: 1, h: 2, v: 2, tq: 0 }, CompInfo11 { id: 2, h: 1, v: 1, tq: 1 }];
        let baseline = ScanParams11 { ss: 0, se: 63, ah: 0, al: 0 };
        assert!(validate_scan11(baseline, false, &comps).is_ok());
        let bad_baseline = ScanParams11 { ss: 0, se: 63, ah: 0, al: 1 };
        assert!(validate_scan11(bad_baseline, false, &comps).is_err());
        let dc = ScanParams11 { ss: 0, se: 0, ah: 0, al: 1 };
        assert!(validate_scan11(dc, true, &comps).is_ok());
        let dc_wide = ScanParams11 { ss: 0, se: 5, ah: 0, al: 0 };
        assert!(validate_scan11(dc_wide, true, &comps).is_err());
        let ac_two = ScanParams11 { ss: 1, se: 5, ah: 0, al: 0 };
        assert!(validate_scan11(ac_two, true, &comps).is_err());
        assert!(validate_scan11(ac_two, true, &comps[..1]).is_ok());
        let bad_refine = ScanParams11 { ss: 1, se: 5, ah: 2, al: 0 };
        assert!(validate_scan11(bad_refine, true, &comps[..1]).is_err());
    }

    #[test]
    fn scan_sequence_tracks_coverage() {
        let comps = vec![CompInfo11 { id: 1, h: 1, v: 1, tq: 0 }];
        let mut seq = ScanSequence11::new11(true, comps).unwrap();
        seq.add_scan11(ScanParams11 { ss: 0, se: 0, ah: 0, al: 1 }, &[1]).unwrap();
        seq.add_scan11(ScanParams11 { ss: 1, se: 63, ah: 0, al: 1 }, &[1]).unwrap();
        assert_eq!(seq.coverage11(), 0.0);
        // Refinement with the wrong Ah is refused.
        assert!(seq
            .add_scan11(ScanParams11 { ss: 0, se: 0, ah: 2, al: 1 }, &[1])
            .is_err());
        seq.add_scan11(ScanParams11 { ss: 0, se: 0, ah: 1, al: 0 }, &[1]).unwrap();
        seq.add_scan11(ScanParams11 { ss: 1, se: 63, ah: 1, al: 0 }, &[1]).unwrap();
        assert!(seq.is_complete11());
        assert_eq!(seq.scan_count11(), 4);
        // A second initial scan for a finished coefficient fails.
        assert!(seq
            .add_scan11(ScanParams11 { ss: 0, se: 0, ah: 0, al: 0 }, &[1])
            .is_err());
    }

    fn flat_patch11() -> MeshPatch11 {
        let mut points = [(0.0, 0.0); 16];
        for j in 0..4 {
            for i in 0..4 {
                points[j * 4 + i] = (i as f64 / 3.0, j as f64 / 3.0);
            }
        }
        MeshPatch11 {
            points,
            colors: [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (1.0, 1.0, 1.0)],
        }
    }

    #[test]
    fn mesh_samples_corners_and_center() {
        let patch = flat_patch11();
        let (pos, color) = sample_mesh11(&patch, 0.0, 0.0).unwrap();
        assert!((pos.0).abs() < 1e-9 && (pos.1).abs() < 1e-9);
        assert_eq!(color, (1.0, 0.0, 0.0));
        let (pos, color) = sample_mesh11(&patch, 0.5, 0.5).unwrap();
        assert!((pos.0 - 0.5).abs() < 1e-9 && (pos.1 - 0.5).abs() < 1e-9);
        assert!((color.0 - 0.5).abs() < 1e-9);
        assert!((color.1 - 0.5).abs() < 1e-9);
        assert!((color.2 - 0.5).abs() < 1e-9);
        assert!(sample_mesh11(&patch, 1.5, 0.5).is_err());
    }

    #[test]
    fn mesh_triangulation_and_bounds() {
        let patch = flat_patch11();
        let (verts, idx) = triangulate_mesh11(&patch, 4).unwrap();
        assert_eq!(verts.len(), 25);
        assert_eq!(idx.len(), 4 * 4 * 6);
        assert!(idx.iter().all(|i| (*i as usize) < verts.len()));
        let (min, max) = mesh_bounds11(&patch).unwrap();
        assert_eq!(min, (0.0, 0.0));
        assert_eq!(max, (1.0, 1.0));
        assert!(triangulate_mesh11(&patch, 0).is_err());
    }

    #[test]
    fn mesh_curved_patch_bows_outward() {
        let mut patch = flat_patch11();
        // Push the top edge control points up; the surface
        // center should rise above the flat 0.5.
        patch.points[13].1 = 1.5;
        patch.points[14].1 = 1.5;
        let (pos, _) = sample_mesh11(&patch, 0.5, 0.5).unwrap();
        assert!(pos.1 > 0.5, "center y {} should bow upward", pos.1);
    }
}
