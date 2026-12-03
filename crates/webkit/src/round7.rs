//! WebKit round 7 (Milestone 88): structured-clone
//! serialization for script-message payloads (the
//! HTML structured clone algorithm: cycles and shared
//! references preserved through back-references,
//! functions and symbols refused); cookie
//! partitioning by top-level site (CHIPS: a
//! partitioned cookie is visible only under the site
//! it was set under, and must be Secure); the
//! back-forward cache with its eligibility rules and
//! LRU eviction; and media autoplay policy with a
//! media-engagement score. Round 5 built navigation
//! policy and cookie sync; this round is the payload,
//! partitioning, cache, and playback-policy layer
//! over them.

use std::collections::HashMap;

use networking::HttpCookie;

use crate::round5::BFItem5;
use crate::WebError;

fn clone_err(msg: &str) -> WebError {
    WebError::JavaScriptError(format!("DataCloneError: {msg}"))
}

// ---------------------------------------------------------------------
// Structured clone
// ---------------------------------------------------------------------

/// One node of a clone graph. Containers reference
/// child nodes by id, so cycles and shared references
/// are representable.
#[derive(Debug, Clone, PartialEq)]
pub enum CloneNode7 {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(String),
    Str(String),
    Bytes(Vec<u8>),
    Date(i64),
    RegExp { source: String, flags: String },
    Array(Vec<u32>),
    Object(Vec<(String, u32)>),
    Map(Vec<(u32, u32)>),
    Set(Vec<u32>),
    /// A function value: structured clone refuses it.
    Function(String),
    /// A symbol value: structured clone refuses it.
    Symbol(String),
}

/// A structured-clone value graph: nodes by id, one
/// root.
#[derive(Debug, Clone, PartialEq)]
pub struct CloneGraph7 {
    pub nodes: Vec<CloneNode7>,
    pub root: u32,
}

/// Builds a clone graph node by node.
#[derive(Debug, Default)]
pub struct CloneBuilder7 {
    nodes: Vec<CloneNode7>,
}

impl CloneBuilder7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, node: CloneNode7) -> u32 {
        self.nodes.push(node);
        (self.nodes.len() - 1) as u32
    }

    /// Patch a node's children after the fact, which
    /// is how cycles are built.
    pub fn set(&mut self, id: u32, node: CloneNode7) {
        self.nodes[id as usize] = node;
    }

    pub fn build(self, root: u32) -> CloneGraph7 {
        CloneGraph7 {
            nodes: self.nodes,
            root,
        }
    }
}

const TAG_UNDEFINED: u8 = 0;
const TAG_NULL: u8 = 1;
const TAG_FALSE: u8 = 2;
const TAG_TRUE: u8 = 3;
const TAG_NUMBER: u8 = 4;
const TAG_BIGINT: u8 = 5;
const TAG_STRING: u8 = 6;
const TAG_BYTES: u8 = 7;
const TAG_DATE: u8 = 8;
const TAG_REGEXP: u8 = 9;
const TAG_ARRAY: u8 = 10;
const TAG_OBJECT: u8 = 11;
const TAG_MAP: u8 = 12;
const TAG_SET: u8 = 13;
const TAG_REF: u8 = 14;

fn write_u32_7(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn write_str7(out: &mut Vec<u8>, text: &str) {
    write_u32_7(out, text.len() as u32);
    out.extend_from_slice(text.as_bytes());
}

/// Serialize a clone graph. Container nodes (array,
/// object, map, set, bytes, date, regexp) are
/// assigned object indices in encounter order; a
/// node reached again emits a back-reference, so
/// sharing and cycles survive. Function and symbol
/// nodes fail the whole serialization, as the
/// structured clone algorithm requires.
pub fn serialize_clone7(graph: &CloneGraph7) -> Result<Vec<u8>, WebError> {
    fn is_container(node: &CloneNode7) -> bool {
        matches!(
            node,
            CloneNode7::Array(_)
                | CloneNode7::Object(_)
                | CloneNode7::Map(_)
                | CloneNode7::Set(_)
                | CloneNode7::Bytes(_)
                | CloneNode7::Date(_)
                | CloneNode7::RegExp { .. }
        )
    }
    fn write_node(
        graph: &CloneGraph7,
        id: u32,
        memo: &mut HashMap<u32, u32>,
        out: &mut Vec<u8>,
    ) -> Result<(), WebError> {
        let node = graph
            .nodes
            .get(id as usize)
            .ok_or_else(|| clone_err("graph references a missing node"))?;
        if is_container(node) {
            if let Some(index) = memo.get(&id) {
                out.push(TAG_REF);
                write_u32_7(out, *index);
                return Ok(());
            }
            let index = memo.len() as u32;
            memo.insert(id, index);
        }
        match node {
            CloneNode7::Undefined => out.push(TAG_UNDEFINED),
            CloneNode7::Null => out.push(TAG_NULL),
            CloneNode7::Bool(false) => out.push(TAG_FALSE),
            CloneNode7::Bool(true) => out.push(TAG_TRUE),
            CloneNode7::Number(n) => {
                out.push(TAG_NUMBER);
                out.extend_from_slice(&n.to_bits().to_be_bytes());
            }
            CloneNode7::BigInt(digits) => {
                out.push(TAG_BIGINT);
                write_str7(out, digits);
            }
            CloneNode7::Str(text) => {
                out.push(TAG_STRING);
                write_str7(out, text);
            }
            CloneNode7::Bytes(bytes) => {
                out.push(TAG_BYTES);
                write_u32_7(out, bytes.len() as u32);
                out.extend_from_slice(bytes);
            }
            CloneNode7::Date(ms) => {
                out.push(TAG_DATE);
                out.extend_from_slice(&ms.to_be_bytes());
            }
            CloneNode7::RegExp { source, flags } => {
                out.push(TAG_REGEXP);
                write_str7(out, source);
                write_str7(out, flags);
            }
            CloneNode7::Array(items) => {
                out.push(TAG_ARRAY);
                write_u32_7(out, items.len() as u32);
                for item in items {
                    write_node(graph, *item, memo, out)?;
                }
            }
            CloneNode7::Object(entries) => {
                out.push(TAG_OBJECT);
                write_u32_7(out, entries.len() as u32);
                for (key, value) in entries {
                    write_str7(out, key);
                    write_node(graph, *value, memo, out)?;
                }
            }
            CloneNode7::Map(entries) => {
                out.push(TAG_MAP);
                write_u32_7(out, entries.len() as u32);
                for (key, value) in entries {
                    write_node(graph, *key, memo, out)?;
                    write_node(graph, *value, memo, out)?;
                }
            }
            CloneNode7::Set(items) => {
                out.push(TAG_SET);
                write_u32_7(out, items.len() as u32);
                for item in items {
                    write_node(graph, *item, memo, out)?;
                }
            }
            CloneNode7::Function(name) => {
                return Err(clone_err(&format!("function {name} could not be cloned")));
            }
            CloneNode7::Symbol(name) => {
                return Err(clone_err(&format!("symbol {name} could not be cloned")));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    let mut memo = HashMap::new();
    write_node(graph, graph.root, &mut memo, &mut out)?;
    Ok(out)
}

struct CloneReader7<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl CloneReader7<'_> {
    fn byte(&mut self) -> Result<u8, WebError> {
        let byte = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| clone_err("serialized clone is truncated"))?;
        self.pos += 1;
        Ok(byte)
    }

    fn take(&mut self, len: usize) -> Result<&[u8], WebError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| clone_err("serialized clone is truncated"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| clone_err("serialized clone is truncated"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, WebError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn string(&mut self) -> Result<String, WebError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| clone_err("string in serialized clone is not UTF-8"))
    }
}

/// Deserialize a clone graph. Containers are
/// allocated before their children are read, so a
/// back-reference to an in-progress container
/// resolves and cycles rebuild. Trailing bytes and
/// unknown tags are errors.
pub fn deserialize_clone7(bytes: &[u8]) -> Result<CloneGraph7, WebError> {
    fn read_node(
        reader: &mut CloneReader7,
        nodes: &mut Vec<CloneNode7>,
        objects: &mut Vec<u32>,
    ) -> Result<u32, WebError> {
        let tag = reader.byte()?;
        match tag {
            TAG_UNDEFINED => Ok(push(nodes, CloneNode7::Undefined)),
            TAG_NULL => Ok(push(nodes, CloneNode7::Null)),
            TAG_FALSE => Ok(push(nodes, CloneNode7::Bool(false))),
            TAG_TRUE => Ok(push(nodes, CloneNode7::Bool(true))),
            TAG_NUMBER => {
                let raw = reader.take(8)?;
                let bits = u64::from_be_bytes(raw.try_into().unwrap());
                Ok(push(nodes, CloneNode7::Number(f64::from_bits(bits))))
            }
            TAG_BIGINT => {
                let digits = reader.string()?;
                Ok(push(nodes, CloneNode7::BigInt(digits)))
            }
            TAG_STRING => {
                let text = reader.string()?;
                Ok(push(nodes, CloneNode7::Str(text)))
            }
            TAG_BYTES => {
                let len = reader.u32()? as usize;
                let data = reader.take(len)?.to_vec();
                let id = push(nodes, CloneNode7::Bytes(data));
                objects.push(id);
                Ok(id)
            }
            TAG_DATE => {
                let raw = reader.take(8)?;
                let ms = i64::from_be_bytes(raw.try_into().unwrap());
                let id = push(nodes, CloneNode7::Date(ms));
                objects.push(id);
                Ok(id)
            }
            TAG_REGEXP => {
                let source = reader.string()?;
                let flags = reader.string()?;
                let id = push(nodes, CloneNode7::RegExp { source, flags });
                objects.push(id);
                Ok(id)
            }
            TAG_ARRAY => {
                let count = reader.u32()? as usize;
                let id = push(nodes, CloneNode7::Array(Vec::new()));
                objects.push(id);
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(read_node(reader, nodes, objects)?);
                }
                nodes[id as usize] = CloneNode7::Array(items);
                Ok(id)
            }
            TAG_OBJECT => {
                let count = reader.u32()? as usize;
                let id = push(nodes, CloneNode7::Object(Vec::new()));
                objects.push(id);
                let mut entries = Vec::new();
                for _ in 0..count {
                    let key = reader.string()?;
                    let value = read_node(reader, nodes, objects)?;
                    entries.push((key, value));
                }
                nodes[id as usize] = CloneNode7::Object(entries);
                Ok(id)
            }
            TAG_MAP => {
                let count = reader.u32()? as usize;
                let id = push(nodes, CloneNode7::Map(Vec::new()));
                objects.push(id);
                let mut entries = Vec::new();
                for _ in 0..count {
                    let key = read_node(reader, nodes, objects)?;
                    let value = read_node(reader, nodes, objects)?;
                    entries.push((key, value));
                }
                nodes[id as usize] = CloneNode7::Map(entries);
                Ok(id)
            }
            TAG_SET => {
                let count = reader.u32()? as usize;
                let id = push(nodes, CloneNode7::Set(Vec::new()));
                objects.push(id);
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(read_node(reader, nodes, objects)?);
                }
                nodes[id as usize] = CloneNode7::Set(items);
                Ok(id)
            }
            TAG_REF => {
                let index = reader.u32()? as usize;
                objects
                    .get(index)
                    .copied()
                    .ok_or_else(|| clone_err("back-reference to an unknown object"))
            }
            _ => Err(clone_err("unknown tag in serialized clone")),
        }
    }
    fn push(nodes: &mut Vec<CloneNode7>, node: CloneNode7) -> u32 {
        nodes.push(node);
        (nodes.len() - 1) as u32
    }
    let mut reader = CloneReader7 { bytes, pos: 0 };
    let mut nodes = Vec::new();
    let mut objects = Vec::new();
    let root = read_node(&mut reader, &mut nodes, &mut objects)?;
    if reader.pos != bytes.len() {
        return Err(clone_err("trailing bytes after serialized clone"));
    }
    Ok(CloneGraph7 { nodes, root })
}

/// Whether two clone graphs serialize identically.
/// The encoding is deterministic, so byte equality
/// is graph equality up to node numbering.
pub fn clone_graphs_equal7(a: &CloneGraph7, b: &CloneGraph7) -> bool {
    match (serialize_clone7(a), serialize_clone7(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

// ---------------------------------------------------------------------
// Cookie partitioning (CHIPS)
// ---------------------------------------------------------------------

/// Multi-label public suffixes this round knows. The
/// real public suffix list is far larger; these are
/// the common two-label ones.
const TWO_LABEL_SUFFIXES7: [&str; 12] = [
    "co.uk", "org.uk", "com.au", "net.au", "co.jp", "co.nz", "com.br", "com.cn", "co.in",
    "com.mx", "co.kr", "com.tw",
];

/// The host of a URL, lowercased, without port or
/// userinfo.
pub fn url_host7(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://")?.1;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// The site (registrable domain) of a URL: the
/// public suffix plus one label. IP addresses and
/// single-label hosts are their own site.
pub fn site_of7(url: &str) -> Option<String> {
    let host = url_host7(url)?;
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Some(host);
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return Some(host);
    }
    let last_two = format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    if TWO_LABEL_SUFFIXES7.contains(&last_two.as_str()) {
        Some(format!(
            "{}.{}.{}",
            labels[labels.len() - 3],
            labels[labels.len() - 2],
            labels[labels.len() - 1]
        ))
    } else {
        Some(last_two)
    }
}

/// Whether two URLs are same-site.
pub fn same_site7(a: &str, b: &str) -> bool {
    match (site_of7(a), site_of7(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Why a cookie was not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieRefusal7 {
    /// Partitioned cookies must be Secure.
    PartitionedNotSecure,
    /// A third-party cookie without the Partitioned
    /// attribute under a blocking policy.
    ThirdPartyBlocked,
    /// The cookie domain does not match the setting
    /// URL's host.
    DomainMismatch,
}

/// One stored cookie with its partition key: the
/// top-level site it was set under, or `None` for an
/// unpartitioned cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionedCookie7 {
    pub cookie: HttpCookie,
    pub partition: Option<String>,
}

/// A cookie jar with CHIPS partitioning. Cookies set
/// with the Partitioned attribute are keyed by the
/// top-level site and sent only in that site's
/// context; unpartitioned cookies behave as before,
/// subject to the third-party policy. Replacing a
/// cookie matches on (name, domain, path, partition).
pub struct PartitionedJar7 {
    cookies: Vec<PartitionedCookie7>,
    block_third_party: bool,
    now: u64,
}

impl PartitionedJar7 {
    pub fn new(block_third_party: bool) -> Self {
        Self {
            cookies: Vec::new(),
            block_third_party,
            now: 0,
        }
    }

    pub fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    fn domain_matches7(host: &str, domain: &str) -> bool {
        let domain = domain.trim_start_matches('.').to_ascii_lowercase();
        host == domain || host.ends_with(&format!(".{domain}"))
    }

    /// Store a cookie set by `set_url` in the context
    /// of `top_level_url`. `partitioned` is the
    /// Partitioned attribute.
    pub fn set_cookie7(
        &mut self,
        cookie: HttpCookie,
        set_url: &str,
        top_level_url: &str,
        partitioned: bool,
    ) -> Result<(), CookieRefusal7> {
        let host = url_host7(set_url).ok_or(CookieRefusal7::DomainMismatch)?;
        if !Self::domain_matches7(&host, &cookie.domain) {
            return Err(CookieRefusal7::DomainMismatch);
        }
        let top_site = site_of7(top_level_url).unwrap_or_default();
        let cookie_site = site_of7(&format!("https://{}", cookie.domain))
            .unwrap_or_else(|| cookie.domain.clone());
        let third_party = cookie_site != top_site;
        let partition = if partitioned {
            if !cookie.secure {
                return Err(CookieRefusal7::PartitionedNotSecure);
            }
            Some(top_site)
        } else {
            if third_party && self.block_third_party {
                return Err(CookieRefusal7::ThirdPartyBlocked);
            }
            None
        };
        self.cookies.retain(|stored| {
            !(stored.cookie.name == cookie.name
                && stored.cookie.domain == cookie.domain
                && stored.cookie.path == cookie.path
                && stored.partition == partition)
        });
        // An expired cookie deletes instead of storing.
        if cookie.expires.map(|e| e <= self.now).unwrap_or(false) {
            return Ok(());
        }
        self.cookies.push(PartitionedCookie7 { cookie, partition });
        Ok(())
    }

    /// Cookies to send with a request to `request_url`
    /// in the context of `top_level_url`: domain and
    /// path must match, Secure cookies need https,
    /// expired cookies are skipped, unpartitioned
    /// cookies go everywhere their domain matches, and
    /// partitioned cookies go only when the top-level
    /// site is their partition.
    pub fn cookies_for7(&self, request_url: &str, top_level_url: &str) -> Vec<HttpCookie> {
        let Some(host) = url_host7(request_url) else {
            return Vec::new();
        };
        let https = request_url.starts_with("https://");
        let path = request_url
            .split_once("://")
            .map(|(_, rest)| {
                let after_host = rest.split_once('/').map(|(_, p)| p).unwrap_or("");
                format!("/{after_host}")
            })
            .unwrap_or_else(|| "/".to_string());
        let top_site = site_of7(top_level_url).unwrap_or_default();
        self.cookies
            .iter()
            .filter(|stored| {
                let cookie = &stored.cookie;
                if cookie.expires.map(|e| e <= self.now).unwrap_or(false) {
                    return false;
                }
                if cookie.secure && !https {
                    return false;
                }
                if !Self::domain_matches7(&host, &cookie.domain) {
                    return false;
                }
                if !path.starts_with(&cookie.path) {
                    return false;
                }
                match &stored.partition {
                    None => true,
                    Some(site) => *site == top_site,
                }
            })
            .map(|stored| stored.cookie.clone())
            .collect()
    }

    /// The Cookie header value for a request.
    pub fn cookie_header7(&self, request_url: &str, top_level_url: &str) -> String {
        self.cookies_for7(request_url, top_level_url)
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

// ---------------------------------------------------------------------
// Back-forward cache
// ---------------------------------------------------------------------

/// Why a page cannot enter the back-forward cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BfBlockReason7 {
    UnloadHandler,
    CacheControlNoStore,
    ErrorPage,
    OpenWebSocket,
    OpenerReference,
}

/// The eligibility facts of a page being left.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BfEligibility7 {
    pub has_unload_handler: bool,
    pub cache_control_no_store: bool,
    pub is_error_page: bool,
    pub has_open_websocket: bool,
    pub has_opener: bool,
}

impl BfEligibility7 {
    /// The first blocking reason, in the order
    /// browsers check them, or None when eligible.
    pub fn blocking_reason(&self) -> Option<BfBlockReason7> {
        if self.has_unload_handler {
            Some(BfBlockReason7::UnloadHandler)
        } else if self.cache_control_no_store {
            Some(BfBlockReason7::CacheControlNoStore)
        } else if self.is_error_page {
            Some(BfBlockReason7::ErrorPage)
        } else if self.has_open_websocket {
            Some(BfBlockReason7::OpenWebSocket)
        } else if self.has_opener {
            Some(BfBlockReason7::OpenerReference)
        } else {
            None
        }
    }

    pub fn is_eligible(&self) -> bool {
        self.blocking_reason().is_none()
    }
}

/// A frozen page kept in the back-forward cache.
#[derive(Debug, Clone, PartialEq)]
pub struct PageSnapshot7 {
    pub url: String,
    pub title: String,
    pub scroll_y: f64,
    pub form_state: Vec<(String, String)>,
    /// The frozen DOM/JS state, opaque here.
    pub state: Vec<u8>,
}

impl PageSnapshot7 {
    pub fn from_item7(item: &BFItem5, state: Vec<u8>) -> Self {
        Self {
            url: item.url.clone(),
            title: item.title.clone(),
            scroll_y: item.scroll_y,
            form_state: item.form_state.clone(),
            state,
        }
    }

    pub fn size_bytes(&self) -> usize {
        self.url.len()
            + self.title.len()
            + self.state.len()
            + self
                .form_state
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>()
    }
}

/// What a store attempt did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BfStoreOutcome7 {
    Stored,
    Rejected(BfBlockReason7),
}

/// The back-forward cache: frozen pages keyed by
/// history item id, least-recently-stored evicted
/// first past capacity. Restoring consumes the entry
/// (the page becomes live again). Memory pressure
/// drops all but the most recent entries.
pub struct BfCache7 {
    capacity: usize,
    entries: Vec<(u64, PageSnapshot7)>,
    evicted: u64,
    restored: u64,
}

impl BfCache7 {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Vec::new(),
            evicted: 0,
            restored: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, item_id: u64) -> bool {
        self.entries.iter().any(|(id, _)| *id == item_id)
    }

    pub fn evicted_count(&self) -> u64 {
        self.evicted
    }

    pub fn restored_count(&self) -> u64 {
        self.restored
    }

    pub fn total_bytes(&self) -> usize {
        self.entries.iter().map(|(_, s)| s.size_bytes()).sum()
    }

    /// Freeze a page into the cache. An ineligible
    /// page is rejected with its reason and nothing
    /// is stored. Storing an id already present
    /// replaces it and makes it most recent.
    pub fn store7(
        &mut self,
        item_id: u64,
        snapshot: PageSnapshot7,
        eligibility: BfEligibility7,
    ) -> BfStoreOutcome7 {
        if let Some(reason) = eligibility.blocking_reason() {
            return BfStoreOutcome7::Rejected(reason);
        }
        self.entries.retain(|(id, _)| *id != item_id);
        self.entries.push((item_id, snapshot));
        while self.entries.len() > self.capacity {
            self.entries.remove(0);
            self.evicted += 1;
        }
        BfStoreOutcome7::Stored
    }

    /// Restore a frozen page, consuming its entry.
    pub fn restore7(&mut self, item_id: u64) -> Option<PageSnapshot7> {
        let index = self.entries.iter().position(|(id, _)| *id == item_id)?;
        let (_, snapshot) = self.entries.remove(index);
        self.restored += 1;
        Some(snapshot)
    }

    /// Drop an entry without restoring (the history
    /// item was truncated away).
    pub fn discard7(&mut self, item_id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(id, _)| *id != item_id);
        self.entries.len() != before
    }

    /// Memory pressure: keep only the `keep` most
    /// recent entries. Returns how many were dropped.
    pub fn apply_pressure7(&mut self, keep: usize) -> usize {
        let drop = self.entries.len().saturating_sub(keep);
        self.entries.drain(..drop);
        self.evicted += drop as u64;
        drop
    }
}

// ---------------------------------------------------------------------
// Autoplay policy
// ---------------------------------------------------------------------

/// The facts an autoplay decision is made from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoplayContext7 {
    /// The media would start muted.
    pub muted: bool,
    /// A user gesture is active on the page.
    pub has_user_gesture: bool,
    /// The origin's media engagement score, 0..=1.
    pub engagement: f64,
    /// The origin is on the user's allow list.
    pub allow_listed: bool,
    /// The media has an audio track.
    pub has_audio: bool,
}

/// An autoplay decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoplayDecision7 {
    /// Playback may start as requested.
    Allow,
    /// Playback may start only muted (the caller
    /// mutes and retries).
    AllowMutedOnly,
    /// Playback is blocked until a gesture.
    Block,
}

/// The engagement score at or above which audible
/// autoplay is allowed.
pub const AUTOPLAY_ENGAGEMENT_THRESHOLD7: f64 = 0.7;

/// Decide autoplay: media without audio and muted
/// media always play; a user gesture, an allow-listed
/// origin, or a high engagement score allows audible
/// playback; otherwise playback may start muted only.
pub fn decide_autoplay7(context: &AutoplayContext7) -> AutoplayDecision7 {
    if !context.has_audio || context.muted {
        return AutoplayDecision7::Allow;
    }
    if context.has_user_gesture
        || context.allow_listed
        || context.engagement >= AUTOPLAY_ENGAGEMENT_THRESHOLD7
    {
        return AutoplayDecision7::Allow;
    }
    AutoplayDecision7::AllowMutedOnly
}

/// Media engagement per origin: the share of visits
/// with a significant playback (audible playback of
/// at least 7 seconds, the MEI definition), capped
/// at 1. An origin with no visits scores 0.
#[derive(Debug, Default)]
pub struct EngagementTracker7 {
    visits: HashMap<String, u64>,
    significant: HashMap<String, u64>,
}

impl EngagementTracker7 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_visit7(&mut self, origin: &str) {
        *self.visits.entry(origin.to_string()).or_insert(0) += 1;
    }

    /// Record a playback; it is significant when it
    /// was audible and ran at least 7 seconds.
    pub fn record_playback7(&mut self, origin: &str, audible_secs: f64) -> bool {
        if audible_secs >= 7.0 {
            *self.significant.entry(origin.to_string()).or_insert(0) += 1;
            true
        } else {
            false
        }
    }

    pub fn score7(&self, origin: &str) -> f64 {
        let visits = self.visits.get(origin).copied().unwrap_or(0);
        if visits == 0 {
            return 0.0;
        }
        let significant = self.significant.get(origin).copied().unwrap_or(0);
        (significant as f64 / visits as f64).min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- structured clone -----

    #[test]
    fn clone_round_trip_scalars_and_containers() {
        let mut b = CloneBuilder7::new();
        let n = b.add(CloneNode7::Number(42.5));
        let s = b.add(CloneNode7::Str("hello".to_string()));
        let t = b.add(CloneNode7::Bool(true));
        let nil = b.add(CloneNode7::Null);
        let undef = b.add(CloneNode7::Undefined);
        let date = b.add(CloneNode7::Date(1_700_000_000_000));
        let re = b.add(CloneNode7::RegExp {
            source: "^a+$".to_string(),
            flags: "gi".to_string(),
        });
        let bytes = b.add(CloneNode7::Bytes(vec![1, 2, 3, 250]));
        let big = b.add(CloneNode7::BigInt("123456789012345678901234567890".to_string()));
        let arr = b.add(CloneNode7::Array(vec![n, s, t, nil, undef, date, re, bytes, big]));
        let obj = b.add(CloneNode7::Object(vec![
            ("items".to_string(), arr),
            ("count".to_string(), n),
        ]));
        let graph = b.build(obj);
        let encoded = serialize_clone7(&graph).unwrap();
        let decoded = deserialize_clone7(&encoded).unwrap();
        assert!(clone_graphs_equal7(&graph, &decoded));
        // Number edge cases survive by bit pattern.
        let mut b = CloneBuilder7::new();
        let nan = b.add(CloneNode7::Number(f64::NAN));
        let neg_zero = b.add(CloneNode7::Number(-0.0));
        let inf = b.add(CloneNode7::Number(f64::INFINITY));
        let arr = b.add(CloneNode7::Array(vec![nan, neg_zero, inf]));
        let graph = b.build(arr);
        let decoded = deserialize_clone7(&serialize_clone7(&graph).unwrap()).unwrap();
        let CloneNode7::Array(items) = &decoded.nodes[decoded.root as usize] else {
            panic!("expected array root");
        };
        let CloneNode7::Number(v) = decoded.nodes[items[0] as usize] else {
            panic!("expected number");
        };
        assert!(v.is_nan());
        let CloneNode7::Number(v) = decoded.nodes[items[1] as usize] else {
            panic!("expected number");
        };
        assert_eq!(v.to_bits(), (-0.0f64).to_bits());
    }

    #[test]
    fn clone_preserves_cycles_and_sharing() {
        let mut b = CloneBuilder7::new();
        let shared = b.add(CloneNode7::Object(vec![]));
        let leaf = b.add(CloneNode7::Str("leaf".to_string()));
        b.set(shared, CloneNode7::Object(vec![("leaf".to_string(), leaf)]));
        // root = [shared, shared, root] — a cycle.
        let root = b.add(CloneNode7::Array(vec![shared, shared]));
        b.set(root, CloneNode7::Array(vec![shared, shared, root]));
        let graph = b.build(root);
        let encoded = serialize_clone7(&graph).unwrap();
        let decoded = deserialize_clone7(&encoded).unwrap();
        assert!(clone_graphs_equal7(&graph, &decoded));
        let CloneNode7::Array(items) = &decoded.nodes[decoded.root as usize] else {
            panic!("expected array root");
        };
        assert_eq!(items.len(), 3);
        // Sharing: both entries are the same node.
        assert_eq!(items[0], items[1]);
        // Cycle: the third entry is the root itself.
        assert_eq!(items[2], decoded.root);
    }

    #[test]
    fn clone_map_and_set() {
        let mut b = CloneBuilder7::new();
        let k = b.add(CloneNode7::Str("key".to_string()));
        let v = b.add(CloneNode7::Number(7.0));
        let map = b.add(CloneNode7::Map(vec![(k, v)]));
        let set = b.add(CloneNode7::Set(vec![k, v]));
        let root = b.add(CloneNode7::Array(vec![map, set]));
        let graph = b.build(root);
        let decoded = deserialize_clone7(&serialize_clone7(&graph).unwrap()).unwrap();
        assert!(clone_graphs_equal7(&graph, &decoded));
    }

    #[test]
    fn clone_refuses_functions_symbols_and_garbage() {
        let mut b = CloneBuilder7::new();
        let f = b.add(CloneNode7::Function("onClick".to_string()));
        let graph = b.build(f);
        let err = serialize_clone7(&graph).unwrap_err();
        assert!(format!("{err}").contains("DataCloneError"));
        let mut b = CloneBuilder7::new();
        let s = b.add(CloneNode7::Symbol("id".to_string()));
        let graph = b.build(s);
        assert!(serialize_clone7(&graph).is_err());
        // Truncated, trailing, unknown tag, bad ref.
        let mut b = CloneBuilder7::new();
        let s = b.add(CloneNode7::Str("x".to_string()));
        let graph = b.build(s);
        let encoded = serialize_clone7(&graph).unwrap();
        assert!(deserialize_clone7(&encoded[..encoded.len() - 1]).is_err());
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert!(deserialize_clone7(&trailing).is_err());
        assert!(deserialize_clone7(&[99]).is_err());
        assert!(deserialize_clone7(&[TAG_REF, 0, 0, 0, 5]).is_err());
        assert!(deserialize_clone7(&[]).is_err());
    }

    // ----- cookie partitioning -----

    #[test]
    fn site_computation() {
        assert_eq!(site_of7("https://www.example.com/path").unwrap(), "example.com");
        assert_eq!(site_of7("https://a.b.example.com/").unwrap(), "example.com");
        assert_eq!(site_of7("https://www.example.co.uk/").unwrap(), "example.co.uk");
        assert_eq!(site_of7("https://shop.example.com.au/").unwrap(), "example.com.au");
        assert_eq!(site_of7("http://localhost:8080/").unwrap(), "localhost");
        assert_eq!(site_of7("http://127.0.0.1:3000/").unwrap(), "127.0.0.1");
        assert_eq!(site_of7("https://user@sub.example.com:8443/x").unwrap(), "example.com");
        assert!(site_of7("not a url").is_none());
        assert!(same_site7("https://a.example.com", "https://b.example.com"));
        assert!(!same_site7("https://a.example.com", "https://a.example.org"));
    }

    fn cookie7(name: &str, value: &str, domain: &str, secure: bool) -> HttpCookie {
        let mut cookie = HttpCookie::new(name, value, domain);
        cookie.secure = secure;
        cookie
    }

    #[test]
    fn partitioned_cookies_are_isolated_by_top_level_site() {
        let mut jar = PartitionedJar7::new(true);
        // Tracker sets a partitioned cookie under
        // news.example.
        jar.set_cookie7(
            cookie7("id", "abc", "tracker.example", true),
            "https://tracker.example/pixel",
            "https://news.example/article",
            true,
        )
        .unwrap();
        // Visible under news.example...
        let sent = jar.cookies_for7(
            "https://tracker.example/pixel",
            "https://news.example/article",
        );
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].value, "abc");
        // ...but not under shop.example.
        let sent = jar.cookies_for7(
            "https://tracker.example/pixel",
            "https://shop.example/cart",
        );
        assert!(sent.is_empty());
        // A different partition under shop.example is a
        // separate cookie.
        jar.set_cookie7(
            cookie7("id", "xyz", "tracker.example", true),
            "https://tracker.example/pixel",
            "https://shop.example/cart",
            true,
        )
        .unwrap();
        assert_eq!(jar.len(), 2);
        let sent = jar.cookies_for7(
            "https://tracker.example/pixel",
            "https://shop.example/cart",
        );
        assert_eq!(sent[0].value, "xyz");
        let sent = jar.cookies_for7(
            "https://tracker.example/pixel",
            "https://news.example/article",
        );
        assert_eq!(sent[0].value, "abc");
    }

    #[test]
    fn partitioned_cookie_rules() {
        let mut jar = PartitionedJar7::new(true);
        // Partitioned without Secure is refused.
        assert_eq!(
            jar.set_cookie7(
                cookie7("id", "abc", "tracker.example", false),
                "https://tracker.example/",
                "https://news.example/",
                true,
            ),
            Err(CookieRefusal7::PartitionedNotSecure)
        );
        // Unpartitioned third-party cookie blocked by
        // policy.
        assert_eq!(
            jar.set_cookie7(
                cookie7("id", "abc", "tracker.example", true),
                "https://tracker.example/",
                "https://news.example/",
                false,
            ),
            Err(CookieRefusal7::ThirdPartyBlocked)
        );
        // First-party cookie fine.
        jar.set_cookie7(
            cookie7("session", "s1", "news.example", true),
            "https://news.example/",
            "https://news.example/",
            false,
        )
        .unwrap();
        // Domain mismatch refused.
        assert_eq!(
            jar.set_cookie7(
                cookie7("x", "y", "other.example", true),
                "https://news.example/",
                "https://news.example/",
                false,
            ),
            Err(CookieRefusal7::DomainMismatch)
        );
        // With the policy off, third-party unpartitioned
        // cookies store and send cross-site.
        let mut jar = PartitionedJar7::new(false);
        jar.set_cookie7(
            cookie7("id", "abc", "tracker.example", true),
            "https://tracker.example/",
            "https://news.example/",
            false,
        )
        .unwrap();
        assert_eq!(
            jar.cookie_header7("https://tracker.example/", "https://shop.example/"),
            "id=abc"
        );
        // Secure cookies do not go over http.
        assert!(jar
            .cookies_for7("http://tracker.example/", "https://shop.example/")
            .is_empty());
    }

    #[test]
    fn cookie_expiry_and_replacement() {
        let mut jar = PartitionedJar7::new(false);
        jar.set_now(1000);
        let mut cookie = cookie7("a", "1", "example.com", false);
        cookie.expires = Some(2000);
        jar.set_cookie7(cookie, "https://example.com/", "https://example.com/", false)
            .unwrap();
        assert_eq!(jar.len(), 1);
        jar.set_now(2000);
        assert!(jar
            .cookies_for7("https://example.com/", "https://example.com/")
            .is_empty());
        // Setting an expired cookie deletes the stored
        // one.
        let mut cookie = cookie7("a", "gone", "example.com", false);
        cookie.expires = Some(1500);
        jar.set_cookie7(cookie, "https://example.com/", "https://example.com/", false)
            .unwrap();
        assert_eq!(jar.len(), 0);
    }

    // ----- back-forward cache -----

    fn snapshot7(url: &str) -> PageSnapshot7 {
        PageSnapshot7 {
            url: url.to_string(),
            title: "t".to_string(),
            scroll_y: 120.0,
            form_state: vec![("q".to_string(), "rust".to_string())],
            state: vec![9, 9, 9],
        }
    }

    #[test]
    fn bfcache_store_restore_consumes() {
        let mut cache = BfCache7::new(3);
        let eligible = BfEligibility7::default();
        assert_eq!(
            cache.store7(1, snapshot7("https://a.example/"), eligible),
            BfStoreOutcome7::Stored
        );
        assert!(cache.contains(1));
        let restored = cache.restore7(1).unwrap();
        assert_eq!(restored.url, "https://a.example/");
        assert_eq!(restored.scroll_y, 120.0);
        assert!(!cache.contains(1));
        assert!(cache.restore7(1).is_none());
        assert_eq!(cache.restored_count(), 1);
    }

    #[test]
    fn bfcache_eligibility_rejections() {
        let mut cache = BfCache7::new(3);
        let cases = [
            (
                BfEligibility7 {
                    has_unload_handler: true,
                    ..Default::default()
                },
                BfBlockReason7::UnloadHandler,
            ),
            (
                BfEligibility7 {
                    cache_control_no_store: true,
                    ..Default::default()
                },
                BfBlockReason7::CacheControlNoStore,
            ),
            (
                BfEligibility7 {
                    is_error_page: true,
                    ..Default::default()
                },
                BfBlockReason7::ErrorPage,
            ),
            (
                BfEligibility7 {
                    has_open_websocket: true,
                    ..Default::default()
                },
                BfBlockReason7::OpenWebSocket,
            ),
            (
                BfEligibility7 {
                    has_opener: true,
                    ..Default::default()
                },
                BfBlockReason7::OpenerReference,
            ),
        ];
        for (eligibility, reason) in cases {
            assert_eq!(
                cache.store7(9, snapshot7("https://a.example/"), eligibility),
                BfStoreOutcome7::Rejected(reason)
            );
            assert!(cache.is_empty());
        }
        // Unload wins over no-store when both apply.
        let both = BfEligibility7 {
            has_unload_handler: true,
            cache_control_no_store: true,
            ..Default::default()
        };
        assert_eq!(both.blocking_reason(), Some(BfBlockReason7::UnloadHandler));
    }

    #[test]
    fn bfcache_lru_eviction_and_pressure() {
        let mut cache = BfCache7::new(2);
        let eligible = BfEligibility7::default();
        cache.store7(1, snapshot7("https://a.example/"), eligible);
        cache.store7(2, snapshot7("https://b.example/"), eligible);
        cache.store7(3, snapshot7("https://c.example/"), eligible);
        assert!(!cache.contains(1));
        assert!(cache.contains(2) && cache.contains(3));
        assert_eq!(cache.evicted_count(), 1);
        // Re-storing makes an entry most recent.
        cache.store7(2, snapshot7("https://b.example/"), eligible);
        cache.store7(4, snapshot7("https://d.example/"), eligible);
        assert!(cache.contains(2) && cache.contains(4));
        assert!(!cache.contains(3));
        // Pressure keeps only the newest.
        assert_eq!(cache.apply_pressure7(1), 1);
        assert!(cache.contains(4));
        assert_eq!(cache.len(), 1);
        // Discard removes without restoring.
        assert!(cache.discard7(4));
        assert!(!cache.discard7(4));
        assert!(cache.is_empty());
    }

    #[test]
    fn bfcache_snapshot_from_back_forward_item() {
        let mut item = BFItem5::new("https://a.example/", "A");
        item.scroll_y = 42.0;
        item.form_state = vec![("name".to_string(), "x".to_string())];
        let snapshot = PageSnapshot7::from_item7(&item, vec![1, 2]);
        assert_eq!(snapshot.url, "https://a.example/");
        assert_eq!(snapshot.scroll_y, 42.0);
        assert!(snapshot.size_bytes() > 0);
    }

    // ----- autoplay -----

    #[test]
    fn autoplay_decisions() {
        let base = AutoplayContext7 {
            muted: false,
            has_user_gesture: false,
            engagement: 0.0,
            allow_listed: false,
            has_audio: true,
        };
        assert_eq!(decide_autoplay7(&base), AutoplayDecision7::AllowMutedOnly);
        assert_eq!(
            decide_autoplay7(&AutoplayContext7 {
                muted: true,
                ..base
            }),
            AutoplayDecision7::Allow
        );
        assert_eq!(
            decide_autoplay7(&AutoplayContext7 {
                has_audio: false,
                ..base
            }),
            AutoplayDecision7::Allow
        );
        assert_eq!(
            decide_autoplay7(&AutoplayContext7 {
                has_user_gesture: true,
                ..base
            }),
            AutoplayDecision7::Allow
        );
        assert_eq!(
            decide_autoplay7(&AutoplayContext7 {
                allow_listed: true,
                ..base
            }),
            AutoplayDecision7::Allow
        );
        assert_eq!(
            decide_autoplay7(&AutoplayContext7 {
                engagement: 0.7,
                ..base
            }),
            AutoplayDecision7::Allow
        );
        assert_eq!(
            decide_autoplay7(&AutoplayContext7 {
                engagement: 0.69,
                ..base
            }),
            AutoplayDecision7::AllowMutedOnly
        );
    }

    #[test]
    fn engagement_tracker_scores() {
        let mut tracker = EngagementTracker7::new();
        assert_eq!(tracker.score7("https://video.example"), 0.0);
        for _ in 0..10 {
            tracker.record_visit7("https://video.example");
        }
        // Short and muted plays do not count.
        assert!(!tracker.record_playback7("https://video.example", 3.0));
        assert_eq!(tracker.score7("https://video.example"), 0.0);
        for _ in 0..7 {
            assert!(tracker.record_playback7("https://video.example", 30.0));
        }
        assert_eq!(tracker.score7("https://video.example"), 0.7);
        // The score feeds the autoplay decision.
        let context = AutoplayContext7 {
            muted: false,
            has_user_gesture: false,
            engagement: tracker.score7("https://video.example"),
            allow_listed: false,
            has_audio: true,
        };
        assert_eq!(decide_autoplay7(&context), AutoplayDecision7::Allow);
        // Other origins are unaffected.
        assert_eq!(tracker.score7("https://other.example"), 0.0);
    }
}
