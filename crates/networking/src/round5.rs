//! Networking round 5 (Milestone 80): the HTTP/2 stream
//! priority dependency tree (RFC 7540 section 5.3) with
//! bandwidth allocation down the tree, multipart/form-data
//! encoding with boundary validation and a round-trip
//! parser, the RFC 6265 cookie storage model (default-path
//! computation, creation-time-preserving replacement,
//! last-access tracking, capacity eviction), and URLSession
//! task metrics with per-transaction phase timing. Round 4
//! covered flow-control windows, flat weighted scheduling,
//! and cookie accept policy; this round is the layer under
//! and beside those. Clocks are caller-driven so tests are
//! deterministic.

use crate::round4::SameSite4;
use crate::{domain_matches, parse_http_date, path_matches, NetworkError, Url};

// ---------------------------------------------------------------------
// HTTP/2 priority dependency tree (RFC 7540 section 5.3)
// ---------------------------------------------------------------------

/// One stream in the priority tree. Stream 0 is the root
/// and never carries data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityNode5 {
    pub id: u32,
    pub parent: u32,
    pub weight: u32,
    /// Bytes waiting to send on this stream.
    pub pending: usize,
}

/// The RFC 7540 priority tree. A stream's share of the
/// connection bandwidth first serves its own pending data;
/// what it cannot use flows to its children, split among
/// siblings in proportion to their weights. Reprioritizing
/// with the exclusive flag makes a stream the only child
/// of its new parent, moving the displaced siblings under
/// it. Closing a stream moves its children up to its
/// parent with weights rescaled to the closed stream's
/// weight.
#[derive(Debug, Clone, Default)]
pub struct PriorityTree5 {
    nodes: Vec<PriorityNode5>,
}

impl PriorityTree5 {
    pub fn new() -> Self {
        Self {
            nodes: vec![PriorityNode5 {
                id: 0,
                parent: 0,
                weight: 16,
                pending: 0,
            }],
        }
    }

    fn node(&self, id: u32) -> Option<&PriorityNode5> {
        self.nodes.iter().find(|n| n.id == id)
    }

    fn node_mut(&mut self, id: u32) -> Option<&mut PriorityNode5> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn contains(&self, id: u32) -> bool {
        self.node(id).is_some()
    }

    pub fn parent_of(&self, id: u32) -> Option<u32> {
        self.node(id).map(|n| n.parent)
    }

    pub fn weight_of(&self, id: u32) -> Option<u32> {
        self.node(id).map(|n| n.weight)
    }

    pub fn children_of(&self, id: u32) -> Vec<u32> {
        self.nodes
            .iter()
            .filter(|n| n.id != 0 && n.parent == id)
            .map(|n| n.id)
            .collect()
    }

    /// True when `ancestor` is `id` itself or sits above
    /// it in the tree.
    fn is_ancestor_or_self(&self, ancestor: u32, id: u32) -> bool {
        let mut cursor = id;
        loop {
            if cursor == ancestor {
                return true;
            }
            if cursor == 0 {
                return false;
            }
            match self.node(cursor) {
                Some(n) => cursor = n.parent,
                None => return false,
            }
        }
    }

    /// Add a stream under `parent`. With `exclusive`, the
    /// new stream becomes the parent's only child and the
    /// previous children move under it.
    pub fn add_stream(
        &mut self,
        id: u32,
        parent: u32,
        weight: u32,
        exclusive: bool,
    ) -> Result<(), NetworkError> {
        if id == 0 {
            return Err(NetworkError::Http2(
                "stream 0 is the root and cannot be added".into(),
            ));
        }
        if self.contains(id) {
            return Err(NetworkError::Http2(format!("stream {id} already exists")));
        }
        if !self.contains(parent) {
            return Err(NetworkError::Http2(format!(
                "parent stream {parent} does not exist"
            )));
        }
        if exclusive {
            for child in self.children_of(parent) {
                if let Some(n) = self.node_mut(child) {
                    n.parent = id;
                }
            }
        }
        self.nodes.push(PriorityNode5 {
            id,
            parent,
            weight: weight.clamp(1, 256),
            pending: 0,
        });
        Ok(())
    }

    /// Move a stream to a new parent and weight. The new
    /// parent must not be the stream itself or one of its
    /// descendants; that would form a cycle.
    pub fn reprioritize(
        &mut self,
        id: u32,
        parent: u32,
        weight: u32,
        exclusive: bool,
    ) -> Result<(), NetworkError> {
        if id == 0 {
            return Err(NetworkError::Http2("stream 0 cannot be reprioritized".into()));
        }
        if !self.contains(id) {
            return Err(NetworkError::Http2(format!("stream {id} does not exist")));
        }
        if !self.contains(parent) {
            return Err(NetworkError::Http2(format!(
                "parent stream {parent} does not exist"
            )));
        }
        if self.is_ancestor_or_self(id, parent) {
            return Err(NetworkError::Http2(format!(
                "reprioritizing {id} under {parent} would form a cycle"
            )));
        }
        if exclusive {
            for child in self.children_of(parent) {
                if child != id {
                    if let Some(n) = self.node_mut(child) {
                        n.parent = id;
                    }
                }
            }
        }
        let node = self.node_mut(id).expect("checked above");
        node.parent = parent;
        node.weight = weight.clamp(1, 256);
        Ok(())
    }

    /// Close a stream: its children move to its parent
    /// with weights rescaled so they sum to the closed
    /// stream's weight (each keeps at least weight 1).
    pub fn close_stream(&mut self, id: u32) -> Result<(), NetworkError> {
        if id == 0 {
            return Err(NetworkError::Http2("stream 0 cannot be closed".into()));
        }
        let node = self
            .node(id)
            .ok_or_else(|| NetworkError::Http2(format!("stream {id} does not exist")))?
            .clone();
        let children = self.children_of(id);
        if !children.is_empty() {
            let total: u32 = children
                .iter()
                .map(|c| self.weight_of(*c).unwrap_or(16))
                .sum();
            let scaled = scale_weights(&children, self, total, node.weight);
            for (child, weight) in scaled {
                if let Some(n) = self.node_mut(child) {
                    n.parent = node.parent;
                    n.weight = weight;
                }
            }
        }
        self.nodes.retain(|n| n.id != id);
        Ok(())
    }

    pub fn set_pending(&mut self, id: u32, bytes: usize) -> Result<(), NetworkError> {
        let node = self
            .node_mut(id)
            .ok_or_else(|| NetworkError::Http2(format!("stream {id} does not exist")))?;
        node.pending = bytes;
        Ok(())
    }

    pub fn pending_of(&self, id: u32) -> Option<usize> {
        self.node(id).map(|n| n.pending)
    }

    /// Distribute `total` bytes of connection bandwidth
    /// over the tree. Each node's share first serves its
    /// own pending data; the remainder is split among its
    /// children by weight (largest remainder, ties to the
    /// lower stream id), recursively. Returns the
    /// allocation per stream with pending data, sorted by
    /// stream id. The sum never exceeds `total` and never
    /// exceeds any stream's pending bytes.
    pub fn allocate(&self, total: usize) -> Vec<(u32, usize)> {
        let mut out: Vec<(u32, usize)> = Vec::new();
        self.allocate_node(0, total, &mut out);
        out.sort_by_key(|(id, _)| *id);
        out
    }

    fn allocate_node(&self, id: u32, share: usize, out: &mut Vec<(u32, usize)>) {
        let Some(node) = self.node(id) else { return };
        let own = share.min(node.pending);
        if id != 0 && own > 0 {
            out.push((id, own));
        }
        let mut rest = share - own;
        let children = self.children_of(id);
        if children.is_empty() || rest == 0 {
            return;
        }
        // Split `rest` among children by weight, but a
        // child subtree can only absorb its total pending;
        // redistribute what a saturated child cannot take.
        // Shares accumulate per child first, so each child
        // is recursed into exactly once with its final
        // share.
        let mut totals: Vec<(u32, usize)> = children
            .into_iter()
            .filter(|c| self.subtree_pending(*c) > 0)
            .map(|c| (c, 0usize))
            .collect();
        while rest > 0 {
            let active: Vec<u32> = totals
                .iter()
                .filter(|(c, given)| *given < self.subtree_pending(*c))
                .map(|(c, _)| *c)
                .collect();
            if active.is_empty() {
                break;
            }
            let total_weight: u64 = active
                .iter()
                .map(|c| self.weight_of(*c).unwrap_or(16) as u64)
                .sum();
            let mut shares: Vec<(u32, usize)> = Vec::new();
            let mut assigned = 0usize;
            let mut remainders: Vec<(u32, u64)> = Vec::new();
            for child in &active {
                let exact = rest as u64 * self.weight_of(*child).unwrap_or(16) as u64;
                let base = (exact / total_weight) as usize;
                shares.push((*child, base));
                assigned += base;
                remainders.push((*child, exact % total_weight));
            }
            let mut leftover = rest - assigned;
            remainders.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            for (child, _) in &remainders {
                if leftover == 0 {
                    break;
                }
                if let Some(entry) = shares.iter_mut().find(|(id, _)| id == child) {
                    entry.1 += 1;
                    leftover -= 1;
                }
            }
            let mut consumed = 0usize;
            for (child, share) in shares {
                let entry = totals
                    .iter_mut()
                    .find(|(id, _)| *id == child)
                    .expect("child is tracked");
                let room = self.subtree_pending(child) - entry.1;
                let take = share.min(room);
                entry.1 += take;
                consumed += take;
            }
            rest -= consumed;
            if consumed == 0 {
                break;
            }
        }
        for (child, share) in totals {
            if share > 0 {
                self.allocate_node(child, share, out);
            }
        }
    }

    fn subtree_pending(&self, id: u32) -> usize {
        let own = self.pending_of(id).unwrap_or(0);
        own + self
            .children_of(id)
            .iter()
            .map(|c| self.subtree_pending(*c))
            .sum::<usize>()
    }
}

/// Rescale child weights so they sum to `target`, keeping
/// proportions by largest remainder with a floor of 1.
fn scale_weights(
    children: &[u32],
    tree: &PriorityTree5,
    total: u32,
    target: u32,
) -> Vec<(u32, u32)> {
    if total == 0 {
        return children.iter().map(|c| (*c, 1)).collect();
    }
    let mut scaled: Vec<(u32, u32, u64)> = children
        .iter()
        .map(|c| {
            let exact = tree.weight_of(*c).unwrap_or(16) as u64 * target as u64;
            (*c, (exact / total as u64) as u32, exact % total as u64)
        })
        .collect();
    let mut sum: u32 = scaled.iter().map(|(_, w, _)| *w).sum();
    let mut order: Vec<usize> = (0..scaled.len()).collect();
    order.sort_by(|a, b| scaled[*b].2.cmp(&scaled[*a].2).then(scaled[*a].0.cmp(&scaled[*b].0)));
    for idx in order {
        if sum >= target {
            break;
        }
        scaled[idx].1 += 1;
        sum += 1;
    }
    scaled
        .into_iter()
        .map(|(id, w, _)| (id, w.max(1).min(256)))
        .collect()
}

// ---------------------------------------------------------------------
// multipart/form-data (RFC 7578)
// ---------------------------------------------------------------------

/// One part of a multipart body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part5 {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub data: Vec<u8>,
}

/// Validate a multipart boundary: 1 to 70 characters from
/// the RFC 2046 bchars set, not ending in a space.
pub fn validate_boundary5(boundary: &str) -> Result<(), NetworkError> {
    if boundary.is_empty() || boundary.len() > 70 {
        return Err(NetworkError::Transport(format!(
            "boundary length {} is outside 1..=70",
            boundary.len()
        )));
    }
    if boundary.ends_with(' ') {
        return Err(NetworkError::Transport(
            "boundary must not end in a space".into(),
        ));
    }
    for ch in boundary.chars() {
        let ok = ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '\'' | '(' | ')' | '+' | '_' | ',' | '-' | '.' | '/' | ':' | '=' | '?' | ' '
            );
        if !ok {
            return Err(NetworkError::Transport(format!(
                "boundary character {ch:?} is not a bchar"
            )));
        }
    }
    Ok(())
}

fn validate_disposition_value5(kind: &str, value: &str) -> Result<(), NetworkError> {
    if value.contains('"') || value.contains('\r') || value.contains('\n') {
        return Err(NetworkError::Transport(format!(
            "{kind} {value:?} contains a quote or line break"
        )));
    }
    Ok(())
}

/// A multipart/form-data body under construction.
#[derive(Debug, Clone)]
pub struct MultipartBody5 {
    boundary: String,
    parts: Vec<Part5>,
}

impl MultipartBody5 {
    pub fn new(boundary: &str) -> Result<Self, NetworkError> {
        validate_boundary5(boundary)?;
        Ok(Self {
            boundary: boundary.to_string(),
            parts: Vec::new(),
        })
    }

    pub fn boundary(&self) -> &str {
        &self.boundary
    }

    pub fn parts(&self) -> &[Part5] {
        &self.parts
    }

    pub fn add_field(&mut self, name: &str, value: &str) -> Result<(), NetworkError> {
        validate_disposition_value5("field name", name)?;
        self.parts.push(Part5 {
            name: name.to_string(),
            filename: None,
            content_type: None,
            data: value.as_bytes().to_vec(),
        });
        Ok(())
    }

    pub fn add_file(
        &mut self,
        name: &str,
        filename: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> Result<(), NetworkError> {
        validate_disposition_value5("field name", name)?;
        validate_disposition_value5("filename", filename)?;
        if content_type.contains('\r') || content_type.contains('\n') {
            return Err(NetworkError::Transport(
                "content type contains a line break".into(),
            ));
        }
        self.parts.push(Part5 {
            name: name.to_string(),
            filename: Some(filename.to_string()),
            content_type: Some(content_type.to_string()),
            data,
        });
        Ok(())
    }

    pub fn content_type_header(&self) -> String {
        format!("multipart/form-data; boundary={}", self.boundary)
    }

    /// Encode the body. Fails when the boundary byte
    /// sequence occurs inside a part's data, since the
    /// receiver would read it as a delimiter.
    pub fn encode(&self) -> Result<Vec<u8>, NetworkError> {
        let needle = format!("--{}", self.boundary);
        for part in &self.parts {
            if part
                .data
                .windows(needle.len())
                .any(|w| w == needle.as_bytes())
            {
                return Err(NetworkError::Transport(format!(
                    "boundary occurs in the data of part {:?}",
                    part.name
                )));
            }
        }
        let mut out = Vec::new();
        for part in &self.parts {
            out.extend_from_slice(format!("--{}\r\n", self.boundary).as_bytes());
            let mut disposition = format!("Content-Disposition: form-data; name=\"{}\"", part.name);
            if let Some(filename) = &part.filename {
                disposition.push_str(&format!("; filename=\"{filename}\""));
            }
            out.extend_from_slice(disposition.as_bytes());
            out.extend_from_slice(b"\r\n");
            if let Some(content_type) = &part.content_type {
                out.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
            }
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(&part.data);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        Ok(out)
    }
}

/// Parse a multipart/form-data body back into parts. The
/// preamble before the first boundary and the epilogue
/// after the closing boundary are ignored, as RFC 7578
/// requires. Header names are case-insensitive.
pub fn parse_multipart5(body: &[u8], boundary: &str) -> Result<Vec<Part5>, NetworkError> {
    validate_boundary5(boundary)?;
    let delimiter = format!("--{boundary}");
    let closing = format!("{delimiter}--");
    // Split into CRLF-terminated lines over raw bytes so
    // binary part data survives untouched.
    let mut lines: Vec<&[u8]> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i + 1 < body.len() {
        if body[i] == b'\r' && body[i + 1] == b'\n' {
            lines.push(&body[start..i]);
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < body.len() {
        lines.push(&body[start..]);
    }
    let mut parts = Vec::new();
    let mut current: Option<(Vec<(String, String)>, Vec<u8>)> = None;
    let mut in_headers = false;
    let mut first_data_line = true;
    let mut closed = false;
    for line in lines {
        if line == delimiter.as_bytes() || line == closing.as_bytes() {
            if let Some((headers, data)) = current.take() {
                parts.push(part_from_headers5(&headers, data)?);
            }
            if line == closing.as_bytes() {
                closed = true;
                break;
            }
            current = Some((Vec::new(), Vec::new()));
            in_headers = true;
            first_data_line = true;
            continue;
        }
        if let Some((headers, data)) = current.as_mut() {
            if in_headers {
                if line.is_empty() {
                    in_headers = false;
                } else {
                    let text = String::from_utf8_lossy(line);
                    if let Some((name, value)) = text.split_once(':') {
                        headers.push((
                            name.trim().to_ascii_lowercase(),
                            value.trim().to_string(),
                        ));
                    } else {
                        return Err(NetworkError::Transport(format!(
                            "malformed part header line {text:?}"
                        )));
                    }
                }
            } else {
                // Data lines rejoin with the CRLF that
                // separated them; the CRLF before the next
                // delimiter is the delimiter's, so the
                // first data line carries no prefix and the
                // last carries no suffix.
                if !first_data_line {
                    data.extend_from_slice(b"\r\n");
                }
                first_data_line = false;
                data.extend_from_slice(line);
            }
        }
    }
    if !closed {
        return Err(NetworkError::Transport(
            "multipart body has no closing boundary".into(),
        ));
    }
    Ok(parts)
}

fn part_from_headers5(headers: &[(String, String)], data: Vec<u8>) -> Result<Part5, NetworkError> {
    let disposition = headers
        .iter()
        .find(|(name, _)| name == "content-disposition")
        .map(|(_, value)| value.clone())
        .ok_or_else(|| NetworkError::Transport("part has no Content-Disposition".into()))?;
    let mut name = None;
    let mut filename = None;
    for piece in disposition.split(';') {
        let piece = piece.trim();
        if let Some(value) = piece.strip_prefix("name=") {
            name = Some(unquote5(value));
        } else if let Some(value) = piece.strip_prefix("filename=") {
            filename = Some(unquote5(value));
        }
    }
    let name = name
        .ok_or_else(|| NetworkError::Transport("part disposition has no name".into()))?;
    let content_type = headers
        .iter()
        .find(|(h, _)| h == "content-type")
        .map(|(_, value)| value.clone());
    Ok(Part5 {
        name,
        filename,
        content_type,
        data,
    })
}

fn unquote5(value: &str) -> String {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
        .to_string()
}

// ---------------------------------------------------------------------
// RFC 6265 cookie storage model
// ---------------------------------------------------------------------

/// One cookie in the storage model, with the bookkeeping
/// RFC 6265 section 5.3 keeps beside the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCookie5 {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub host_only: bool,
    pub secure: bool,
    pub http_only: bool,
    pub persistent: bool,
    pub expires: Option<u64>,
    pub same_site: SameSite4,
    pub created: u64,
    pub last_access: u64,
}

/// What `set_cookie` did with a Set-Cookie header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetOutcome5 {
    Stored,
    /// A cookie with the same name, domain, and path was
    /// replaced; the replacement keeps the original
    /// creation time.
    Replaced,
    /// The cookie was already expired: any stored cookie
    /// with the same name, domain, and path was deleted.
    Deleted,
    Rejected(&'static str),
}

/// The request context SameSite filtering needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteContext5 {
    SameSite,
    CrossSiteTopLevelGet,
    CrossSiteSubresource,
}

/// The RFC 6265 storage model: default-path computation,
/// creation-time-preserving replacement, last-access
/// updates when cookies are sent, and capacity eviction
/// (expired cookies first, then least-recently-accessed).
/// Round 4's policy jar sits on accept policies and
/// prefixes; this jar is the storage layer under it.
#[derive(Debug, Clone)]
pub struct CookieJar5 {
    cookies: Vec<StoredCookie5>,
    max_total: usize,
    max_per_domain: usize,
}

impl Default for CookieJar5 {
    fn default() -> Self {
        Self::new()
    }
}

impl CookieJar5 {
    pub fn new() -> Self {
        Self::with_capacity(3000, 50)
    }

    pub fn with_capacity(max_total: usize, max_per_domain: usize) -> Self {
        Self {
            cookies: Vec::new(),
            max_total,
            max_per_domain,
        }
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn all(&self) -> &[StoredCookie5] {
        &self.cookies
    }

    /// The RFC 6265 section 5.1.4 default path for a
    /// request URI path: empty or non-slash paths give
    /// "/", a path with one slash gives "/", otherwise
    /// the path up to but not including the last slash.
    pub fn default_path5(request_path: &str) -> String {
        if request_path.is_empty() || !request_path.starts_with('/') {
            return "/".to_string();
        }
        let slashes = request_path.matches('/').count();
        if slashes <= 1 {
            return "/".to_string();
        }
        let last = request_path.rfind('/').unwrap_or(0);
        request_path[..last].to_string()
    }

    /// Store one Set-Cookie header received from `url` at
    /// `now` (seconds since epoch).
    pub fn set_cookie(&mut self, header: &str, url: &Url, now: u64) -> SetOutcome5 {
        let mut pieces = header.split(';');
        let Some(first) = pieces.next() else {
            return SetOutcome5::Rejected("empty Set-Cookie header");
        };
        let Some((name, value)) = first.split_once('=') else {
            return SetOutcome5::Rejected("Set-Cookie has no name=value pair");
        };
        let name = name.trim();
        if name.is_empty() {
            return SetOutcome5::Rejected("cookie name is empty");
        }
        let value = value.trim().trim_matches('"').to_string();

        let mut domain_attr: Option<String> = None;
        let mut path_attr: Option<String> = None;
        let mut expires_attr: Option<u64> = None;
        let mut max_age: Option<i64> = None;
        let mut secure = false;
        let mut http_only = false;
        let mut same_site = SameSite4::Lax;
        for piece in pieces {
            let piece = piece.trim();
            let (attr, attr_value) = match piece.split_once('=') {
                Some((a, v)) => (a.trim().to_ascii_lowercase(), Some(v.trim().to_string())),
                None => (piece.to_ascii_lowercase(), None),
            };
            match attr.as_str() {
                "domain" => {
                    if let Some(v) = attr_value {
                        domain_attr = Some(v.trim_start_matches('.').to_ascii_lowercase());
                    }
                }
                "path" => path_attr = attr_value,
                "expires" => {
                    if let Some(v) = attr_value {
                        expires_attr = parse_http_date(&v);
                    }
                }
                "max-age" => {
                    if let Some(v) = attr_value {
                        max_age = v.parse::<i64>().ok();
                    }
                }
                "secure" => secure = true,
                "httponly" => http_only = true,
                "samesite" => {
                    same_site = match attr_value.as_deref() {
                        Some(v) if v.eq_ignore_ascii_case("strict") => SameSite4::Strict,
                        Some(v) if v.eq_ignore_ascii_case("none") => SameSite4::None,
                        _ => SameSite4::Lax,
                    };
                }
                _ => {}
            }
        }

        let host = url.host.to_ascii_lowercase();
        let (domain, host_only) = match &domain_attr {
            Some(domain) => {
                if !domain_matches(domain, &host) {
                    return SetOutcome5::Rejected(
                        "Domain attribute does not match the request host",
                    );
                }
                (domain.clone(), false)
            }
            None => (host.clone(), true),
        };
        if secure && url.scheme != "https" && url.scheme != "wss" {
            return SetOutcome5::Rejected("Secure cookie set from an insecure origin");
        }
        if same_site == SameSite4::None && !secure {
            return SetOutcome5::Rejected("SameSite=None requires Secure");
        }
        let path = match &path_attr {
            Some(p) if p.starts_with('/') => p.clone(),
            _ => Self::default_path5(&url.path),
        };
        // Max-Age wins over Expires (RFC 6265 section 5.3).
        let (persistent, expires) = match max_age {
            Some(age) if age <= 0 => (true, Some(now)),
            Some(age) => (true, Some(now.saturating_add(age as u64))),
            None => match expires_attr {
                Some(e) => (true, Some(e)),
                None => (false, None),
            },
        };

        let existing = self
            .cookies
            .iter()
            .position(|c| c.name == name && c.domain == domain && c.path == path);
        let created = existing.map(|i| self.cookies[i].created).unwrap_or(now);
        if let Some(i) = existing {
            self.cookies.remove(i);
        }
        if expires.map(|e| now >= e).unwrap_or(false) {
            return SetOutcome5::Deleted;
        }
        self.cookies.push(StoredCookie5 {
            name: name.to_string(),
            value,
            domain,
            path,
            host_only,
            secure,
            http_only,
            persistent,
            expires,
            same_site,
            created,
            last_access: now,
        });
        self.evict(now);
        if existing.is_some() {
            SetOutcome5::Replaced
        } else {
            SetOutcome5::Stored
        }
    }

    /// Evict until both capacity caps hold: expired
    /// cookies go first, then the least-recently-accessed
    /// (ties to the earliest creation).
    fn evict(&mut self, now: u64) {
        self.purge_expired(now);
        loop {
            let over_total = self.cookies.len() > self.max_total;
            let mut domains: Vec<String> = self.cookies.iter().map(|c| c.domain.clone()).collect();
            domains.sort();
            domains.dedup();
            let over_domain = domains.iter().find(|d| {
                self.cookies.iter().filter(|c| &c.domain == *d).count() > self.max_per_domain
            });
            if !over_total && over_domain.is_none() {
                return;
            }
            let victim = self
                .cookies
                .iter()
                .enumerate()
                .filter(|(_, c)| match &over_domain {
                    Some(d) => &c.domain == *d,
                    None => true,
                })
                .min_by(|(_, a), (_, b)| {
                    a.last_access
                        .cmp(&b.last_access)
                        .then(a.created.cmp(&b.created))
                        .then(a.name.cmp(&b.name))
                })
                .map(|(i, _)| i);
            match victim {
                Some(i) => {
                    self.cookies.remove(i);
                }
                None => return,
            }
        }
    }

    pub fn purge_expired(&mut self, now: u64) -> usize {
        let before = self.cookies.len();
        self.cookies
            .retain(|c| c.expires.map(|e| now < e).unwrap_or(true));
        before - self.cookies.len()
    }

    /// End the session: session cookies (not persistent)
    /// are dropped.
    pub fn end_session(&mut self) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| c.persistent);
        before - self.cookies.len()
    }

    /// Cookies for a request to `url`, in RFC 6265
    /// section 5.4 order (longer paths first, earlier
    /// creation first). Sending updates each cookie's
    /// last-access time.
    pub fn cookies_for(&mut self, url: &Url, context: SiteContext5, now: u64) -> Vec<StoredCookie5> {
        self.purge_expired(now);
        let host = url.host.to_ascii_lowercase();
        let request_path = if url.path.is_empty() { "/" } else { &url.path };
        let mut matched: Vec<StoredCookie5> = Vec::new();
        for cookie in self.cookies.iter_mut() {
            let domain_ok = if cookie.host_only {
                cookie.domain == host
            } else {
                domain_matches(&cookie.domain, &host)
            };
            if !domain_ok || !path_matches(&cookie.path, request_path) {
                continue;
            }
            if cookie.secure && url.scheme != "https" && url.scheme != "wss" {
                continue;
            }
            let site_ok = match cookie.same_site {
                SameSite4::Strict => context == SiteContext5::SameSite,
                SameSite4::Lax => context != SiteContext5::CrossSiteSubresource,
                SameSite4::None => true,
            };
            if !site_ok {
                continue;
            }
            cookie.last_access = now;
            matched.push(cookie.clone());
        }
        matched.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then(a.created.cmp(&b.created))
                .then(a.name.cmp(&b.name))
        });
        matched
    }

    pub fn cookie_header(
        &mut self,
        url: &Url,
        context: SiteContext5,
        now: u64,
    ) -> Option<String> {
        let cookies = self.cookies_for(url, context, now);
        if cookies.is_empty() {
            return None;
        }
        Some(
            cookies
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

// ---------------------------------------------------------------------
// URLSession task metrics
// ---------------------------------------------------------------------

/// One request/response transaction's phase timestamps,
/// in caller-clock milliseconds. Phases that did not
/// happen (a reused connection skips DNS, connect, and
/// TLS) stay None.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionMetrics5 {
    pub url: String,
    pub fetch_start: u64,
    pub domain_lookup_start: Option<u64>,
    pub domain_lookup_end: Option<u64>,
    pub connect_start: Option<u64>,
    pub connect_end: Option<u64>,
    pub secure_connection_start: Option<u64>,
    pub secure_connection_end: Option<u64>,
    pub request_start: u64,
    pub request_end: u64,
    pub response_start: u64,
    pub response_end: u64,
    pub response_bytes: usize,
    pub reused_connection: bool,
    pub negotiated_protocol: Option<String>,
}

impl TransactionMetrics5 {
    fn span(start: Option<u64>, end: Option<u64>) -> u64 {
        match (start, end) {
            (Some(s), Some(e)) => e.saturating_sub(s),
            _ => 0,
        }
    }

    pub fn dns_ms(&self) -> u64 {
        Self::span(self.domain_lookup_start, self.domain_lookup_end)
    }

    pub fn connect_ms(&self) -> u64 {
        Self::span(self.connect_start, self.connect_end)
    }

    pub fn tls_ms(&self) -> u64 {
        Self::span(self.secure_connection_start, self.secure_connection_end)
    }

    pub fn request_ms(&self) -> u64 {
        self.request_end.saturating_sub(self.request_start)
    }

    /// Time from request start to the first response byte.
    pub fn ttfb_ms(&self) -> u64 {
        self.response_start.saturating_sub(self.request_start)
    }

    pub fn response_ms(&self) -> u64 {
        self.response_end.saturating_sub(self.response_start)
    }

    pub fn total_ms(&self) -> u64 {
        self.response_end.saturating_sub(self.fetch_start)
    }

    /// Phase ordering must be monotonic: fetch, DNS,
    /// connect, TLS, request, response. A reused
    /// connection must carry no DNS/connect/TLS phases,
    /// and TLS phases require an https URL.
    pub fn validate(&self) -> Result<(), NetworkError> {
        let phases: [(&str, Option<u64>); 11] = [
            ("fetch_start", Some(self.fetch_start)),
            ("domain_lookup_start", self.domain_lookup_start),
            ("domain_lookup_end", self.domain_lookup_end),
            ("connect_start", self.connect_start),
            ("connect_end", self.connect_end),
            ("secure_connection_start", self.secure_connection_start),
            ("secure_connection_end", self.secure_connection_end),
            ("request_start", Some(self.request_start)),
            ("request_end", Some(self.request_end)),
            ("response_start", Some(self.response_start)),
            ("response_end", Some(self.response_end)),
        ];
        let mut previous: Option<(&str, u64)> = None;
        for (name, at) in phases {
            if let Some(at) = at {
                if let Some((prev_name, prev_at)) = previous {
                    if at < prev_at {
                        return Err(NetworkError::Transport(format!(
                            "metrics phase {name} at {at} precedes {prev_name} at {prev_at}"
                        )));
                    }
                }
                previous = Some((name, at));
            }
        }
        if self.reused_connection
            && (self.domain_lookup_start.is_some()
                || self.connect_start.is_some()
                || self.secure_connection_start.is_some())
        {
            return Err(NetworkError::Transport(
                "reused connection carries connection-setup phases".into(),
            ));
        }
        if self.secure_connection_start.is_some() && !self.url.starts_with("https://") {
            return Err(NetworkError::Transport(
                "TLS phases on a non-https transaction".into(),
            ));
        }
        Ok(())
    }
}

/// Aggregated phase totals over a task's transactions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricsSummary5 {
    pub transactions: usize,
    pub redirects: usize,
    pub dns_ms: u64,
    pub connect_ms: u64,
    pub tls_ms: u64,
    pub request_ms: u64,
    pub response_ms: u64,
    pub total_ms: u64,
    pub response_bytes: usize,
}

/// A task's metrics: one transaction per request,
/// redirects included, in order.
#[derive(Debug, Clone, Default)]
pub struct TaskMetrics5 {
    pub transactions: Vec<TransactionMetrics5>,
}

impl TaskMetrics5 {
    pub fn new(transactions: Vec<TransactionMetrics5>) -> Result<Self, NetworkError> {
        for tx in &transactions {
            tx.validate()?;
        }
        Ok(Self { transactions })
    }

    pub fn redirect_count(&self) -> usize {
        self.transactions.len().saturating_sub(1)
    }

    /// First fetch start to last response end.
    pub fn total_ms(&self) -> u64 {
        match (self.transactions.first(), self.transactions.last()) {
            (Some(first), Some(last)) => last.response_end.saturating_sub(first.fetch_start),
            _ => 0,
        }
    }

    pub fn summary(&self) -> MetricsSummary5 {
        MetricsSummary5 {
            transactions: self.transactions.len(),
            redirects: self.redirect_count(),
            dns_ms: self.transactions.iter().map(|t| t.dns_ms()).sum(),
            connect_ms: self.transactions.iter().map(|t| t.connect_ms()).sum(),
            tls_ms: self.transactions.iter().map(|t| t.tls_ms()).sum(),
            request_ms: self.transactions.iter().map(|t| t.request_ms()).sum(),
            response_ms: self.transactions.iter().map(|t| t.response_ms()).sum(),
            total_ms: self.total_ms(),
            response_bytes: self.transactions.iter().map(|t| t.response_bytes).sum(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("test url parses")
    }

    #[test]
    fn priority_tree_splits_by_weight_and_serves_parents_first() {
        let mut tree = PriorityTree5::new();
        tree.add_stream(1, 0, 16, false).unwrap();
        tree.add_stream(3, 0, 16, false).unwrap();
        tree.add_stream(5, 1, 16, false).unwrap();
        tree.set_pending(1, 100).unwrap();
        tree.set_pending(3, 1000).unwrap();
        tree.set_pending(5, 1000).unwrap();
        // 300 bytes: streams 1 and 3 split evenly (150
        // each); stream 1 takes 100 for itself and passes
        // 50 to stream 5; stream 3 takes 150.
        let alloc = tree.allocate(300);
        assert_eq!(alloc, vec![(1, 100), (3, 150), (5, 50)]);
        // A saturated sibling's unused share redistributes:
        // stream 3 now wants only 10, so the rest flows
        // to stream 1's subtree.
        tree.set_pending(3, 10).unwrap();
        let alloc = tree.allocate(300);
        assert_eq!(alloc, vec![(1, 100), (3, 10), (5, 190)]);
    }

    #[test]
    fn priority_tree_exclusive_reprioritize_and_close() {
        let mut tree = PriorityTree5::new();
        tree.add_stream(1, 0, 16, false).unwrap();
        tree.add_stream(3, 0, 16, false).unwrap();
        tree.add_stream(5, 0, 32, true).unwrap();
        // Exclusive: 5 is the root's only child; 1 and 3
        // moved under it.
        assert_eq!(tree.children_of(0), vec![5]);
        assert_eq!(tree.parent_of(1), Some(5));
        assert_eq!(tree.parent_of(3), Some(5));
        // Reprioritizing 5 under its own descendant 1 is a
        // cycle.
        assert!(tree.reprioritize(5, 1, 16, false).is_err());
        // Closing 5 moves 1 and 3 to the root, weights
        // rescaled to sum to 32 (16 each).
        tree.close_stream(5).unwrap();
        assert_eq!(tree.parent_of(1), Some(0));
        assert_eq!(tree.weight_of(1), Some(16));
        assert_eq!(tree.weight_of(3), Some(16));
        assert!(!tree.contains(5));
    }

    #[test]
    fn multipart_round_trips_and_validates() {
        let mut body = MultipartBody5::new("AaB03x").unwrap();
        body.add_field("title", "hello").unwrap();
        body.add_file("upload", "a.bin", "application/octet-stream", vec![0, 1, 2, 255])
            .unwrap();
        assert_eq!(
            body.content_type_header(),
            "multipart/form-data; boundary=AaB03x"
        );
        let encoded = body.encode().unwrap();
        let text = String::from_utf8_lossy(&encoded);
        assert!(text.starts_with("--AaB03x\r\n"));
        assert!(text.ends_with("--AaB03x--\r\n"));
        let parsed = parse_multipart5(&encoded, "AaB03x").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "title");
        assert_eq!(parsed[0].data, b"hello");
        assert_eq!(parsed[1].filename.as_deref(), Some("a.bin"));
        assert_eq!(parsed[1].data, vec![0, 1, 2, 255]);
        // Boundary in the payload is refused.
        let mut bad = MultipartBody5::new("Bb").unwrap();
        bad.add_field("x", "has --Bb inside").unwrap();
        assert!(bad.encode().is_err());
        // Boundary validation.
        assert!(validate_boundary5("").is_err());
        assert!(validate_boundary5(&"a".repeat(71)).is_err());
        assert!(validate_boundary5("trailing ").is_err());
        assert!(validate_boundary5("bad*char").is_err());
        assert!(validate_boundary5("ok-boundary_1.2").is_ok());
        // Quotes in a field name are refused.
        assert!(body.add_field("a\"b", "v").is_err());
    }

    #[test]
    fn cookie_jar_default_path_and_host_only() {
        assert_eq!(CookieJar5::default_path5(""), "/");
        assert_eq!(CookieJar5::default_path5("noslash"), "/");
        assert_eq!(CookieJar5::default_path5("/"), "/");
        assert_eq!(CookieJar5::default_path5("/one"), "/");
        assert_eq!(CookieJar5::default_path5("/a/b/c"), "/a/b");
        assert_eq!(CookieJar5::default_path5("/a/b/"), "/a/b");

        let mut jar = CookieJar5::new();
        let from = url("https://example.com/a/b/page");
        assert_eq!(jar.set_cookie("sid=1", &from, 100), SetOutcome5::Stored);
        let stored = &jar.all()[0];
        assert_eq!(stored.path, "/a/b");
        assert!(stored.host_only);
        assert!(!stored.persistent);
        // Host-only: a subdomain does not get it.
        let sub = url("https://sub.example.com/a/b/other");
        assert!(jar
            .cookies_for(&sub, SiteContext5::SameSite, 101)
            .is_empty());
        // A Domain cookie does reach subdomains.
        assert_eq!(
            jar.set_cookie("wide=2; Domain=example.com; Path=/", &from, 100),
            SetOutcome5::Stored
        );
        let got = jar.cookies_for(&sub, SiteContext5::SameSite, 101);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "wide");
        // A Domain that does not match the host is refused.
        assert_eq!(
            jar.set_cookie("x=1; Domain=other.com", &from, 100),
            SetOutcome5::Rejected("Domain attribute does not match the request host")
        );
    }

    #[test]
    fn cookie_jar_replacement_keeps_creation_and_max_age_wins() {
        let mut jar = CookieJar5::new();
        let from = url("https://example.com/");
        jar.set_cookie("a=1; Path=/", &from, 100);
        assert_eq!(
            jar.set_cookie("a=2; Path=/", &from, 200),
            SetOutcome5::Replaced
        );
        let stored = &jar.all()[0];
        assert_eq!(stored.value, "2");
        assert_eq!(stored.created, 100);
        assert_eq!(stored.last_access, 200);
        // Max-Age beats a past Expires.
        let outcome = jar.set_cookie(
            "b=1; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=3600",
            &from,
            300,
        );
        assert_eq!(outcome, SetOutcome5::Stored);
        let b = jar.all().iter().find(|c| c.name == "b").unwrap();
        assert_eq!(b.expires, Some(3900));
        assert!(b.persistent);
        // Max-Age=0 deletes.
        assert_eq!(
            jar.set_cookie("b=gone; Path=/; Max-Age=0", &from, 400),
            SetOutcome5::Deleted
        );
        assert!(jar.all().iter().all(|c| c.name != "b"));
        // Secure from http is refused.
        let http = url("http://example.com/");
        assert_eq!(
            jar.set_cookie("s=1; Secure", &http, 400),
            SetOutcome5::Rejected("Secure cookie set from an insecure origin")
        );
    }

    #[test]
    fn cookie_jar_ordering_eviction_and_session() {
        let mut jar = CookieJar5::with_capacity(3, 3);
        let from = url("https://example.com/a/b/");
        jar.set_cookie("root=1; Path=/", &from, 100);
        jar.set_cookie("deep=2; Path=/a/b", &from, 101);
        jar.set_cookie("mid=3; Path=/a", &from, 102);
        let header = jar
            .cookie_header(&from, SiteContext5::SameSite, 103)
            .unwrap();
        // Longer paths first.
        assert_eq!(header, "deep=2; mid=3; root=1");
        // A fourth cookie evicts the least-recently
        // accessed: all were accessed at 103, so the
        // earliest created (root) goes.
        jar.set_cookie("new=4; Path=/", &from, 104);
        assert_eq!(jar.len(), 3);
        assert!(jar.all().iter().all(|c| c.name != "root"));
        // Session end drops the non-persistent cookies.
        jar.set_cookie("keep=5; Path=/; Max-Age=1000", &from, 105);
        let dropped = jar.end_session();
        assert_eq!(dropped, 2);
        assert_eq!(jar.len(), 1);
        assert_eq!(jar.all()[0].name, "keep");
    }

    #[test]
    fn cookie_jar_samesite_filtering() {
        let mut jar = CookieJar5::new();
        let from = url("https://example.com/");
        jar.set_cookie("strict=1; Path=/; SameSite=Strict", &from, 100);
        jar.set_cookie("lax=2; Path=/", &from, 100);
        jar.set_cookie("none=3; Path=/; SameSite=None; Secure", &from, 100);
        let names = |jar: &mut CookieJar5, ctx| {
            let mut got: Vec<String> = jar
                .cookies_for(&from, ctx, 101)
                .into_iter()
                .map(|c| c.name)
                .collect();
            got.sort();
            got
        };
        assert_eq!(
            names(&mut jar, SiteContext5::SameSite),
            vec!["lax", "none", "strict"]
        );
        assert_eq!(
            names(&mut jar, SiteContext5::CrossSiteTopLevelGet),
            vec!["lax", "none"]
        );
        assert_eq!(
            names(&mut jar, SiteContext5::CrossSiteSubresource),
            vec!["none"]
        );
    }

    fn tx(url: &str, fetch: u64) -> TransactionMetrics5 {
        TransactionMetrics5 {
            url: url.to_string(),
            fetch_start: fetch,
            domain_lookup_start: Some(fetch + 5),
            domain_lookup_end: Some(fetch + 25),
            connect_start: Some(fetch + 25),
            connect_end: Some(fetch + 65),
            secure_connection_start: Some(fetch + 65),
            secure_connection_end: Some(fetch + 115),
            request_start: fetch + 115,
            request_end: fetch + 120,
            response_start: fetch + 220,
            response_end: fetch + 320,
            response_bytes: 1000,
            reused_connection: false,
            negotiated_protocol: Some("h2".into()),
        }
    }

    #[test]
    fn task_metrics_phases_and_summary() {
        let first = tx("https://example.com/old", 0);
        assert_eq!(first.dns_ms(), 20);
        assert_eq!(first.connect_ms(), 40);
        assert_eq!(first.tls_ms(), 50);
        assert_eq!(first.ttfb_ms(), 105);
        assert_eq!(first.total_ms(), 320);
        let mut second = tx("https://example.com/new", 320);
        second.domain_lookup_start = None;
        second.domain_lookup_end = None;
        second.connect_start = None;
        second.connect_end = None;
        second.secure_connection_start = None;
        second.secure_connection_end = None;
        second.reused_connection = true;
        second.request_start = 320;
        second.request_end = 325;
        second.response_start = 400;
        second.response_end = 500;
        let metrics = TaskMetrics5::new(vec![first, second]).unwrap();
        assert_eq!(metrics.redirect_count(), 1);
        assert_eq!(metrics.total_ms(), 500);
        let summary = metrics.summary();
        assert_eq!(summary.dns_ms, 20);
        assert_eq!(summary.tls_ms, 50);
        assert_eq!(summary.response_bytes, 2000);
        assert_eq!(summary.transactions, 2);
        // Out-of-order phases fail validation.
        let mut bad = tx("https://example.com/", 0);
        bad.response_start = 50;
        assert!(TaskMetrics5::new(vec![bad]).is_err());
        // TLS phases on http fail validation.
        let bad = tx("http://example.com/", 0);
        assert!(TaskMetrics5::new(vec![bad]).is_err());
    }
}
