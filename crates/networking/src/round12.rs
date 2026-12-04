//! Networking round 12 (Milestone 108):
//! `HpackSizeGate12`, the HPACK dynamic-table size
//! update protocol (RFC 7541 sections 4.2 and 6.3:
//! a size update is legal only at the start of a
//! header block, never above the SETTINGS maximum,
//! and a pending SETTINGS change obliges the encoder
//! to signal in the next block); `ExtPriority12`,
//! RFC 9218 extensible priorities (urgency levels
//! with incremental round-robin sharing inside a
//! level, non-incremental streams served in order);
//! `parse_doh_response12`, DNS-over-HTTPS JSON
//! responses with bailiwick checks on answer names,
//! CNAME chain following, and negative TTLs from
//! the authority SOA; and `Multipath12`, multipath
//! connection migration with make-before-break
//! handover to validated standby paths.

use std::collections::VecDeque;

// ---------------------------------------------------------------------
// HPACK dynamic table size updates
// ---------------------------------------------------------------------

/// Why a size update or insertion was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SizeGateError12 {
    /// A size update arrived after a field line in
    /// the same header block.
    NotAtBlockStart,
    /// The update exceeds the SETTINGS maximum the
    /// decoder advertised.
    ExceedsSettings { requested: usize, settings_max: usize },
    /// The encoder started a block after a SETTINGS
    /// change without signalling a size update.
    MissingUpdateAfterSettings,
}

/// What applying a size update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeUpdateReport12 {
    /// Entries evicted by the shrink, oldest first.
    pub evicted: Vec<(String, String)>,
    /// The new current maximum.
    pub current_max: usize,
}

/// The decoder side of the HPACK table-size
/// protocol. Round 6 built the compression codec;
/// this round models the size-update state machine
/// around the table: when updates are legal, what
/// they evict, and what a SETTINGS change obliges.
#[derive(Debug)]
pub struct HpackSizeGate12 {
    settings_max: usize,
    current_max: usize,
    entries: VecDeque<(String, String)>,
    used: usize,
    field_seen: bool,
    pending_settings: Option<usize>,
    updates_applied: u64,
    evicted_total: u64,
}

fn entry_size12(name: &str, value: &str) -> usize {
    name.len() + value.len() + 32
}

impl HpackSizeGate12 {
    pub fn new12(settings_max: usize) -> Self {
        HpackSizeGate12 {
            settings_max,
            current_max: settings_max,
            entries: VecDeque::new(),
            used: 0,
            field_seen: false,
            pending_settings: None,
            updates_applied: 0,
            evicted_total: 0,
        }
    }

    pub fn current_max12(&self) -> usize {
        self.current_max
    }

    pub fn settings_max12(&self) -> usize {
        self.settings_max
    }

    pub fn used12(&self) -> usize {
        self.used
    }

    pub fn len12(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty12(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn updates_applied12(&self) -> u64 {
        self.updates_applied
    }

    pub fn evicted_total12(&self) -> u64 {
        self.evicted_total
    }

    /// Starts a header block. Size updates are
    /// legal until the first field line.
    pub fn begin_block12(&mut self) {
        self.field_seen = false;
    }

    /// Marks a field line in the current block;
    /// after this, a size update is a compression
    /// error.
    pub fn mark_field12(&mut self) {
        self.field_seen = true;
    }

    fn evict_to12(&mut self, limit: usize) -> Vec<(String, String)> {
        let mut evicted = Vec::new();
        while self.used > limit {
            match self.entries.pop_front() {
                Some((name, value)) => {
                    self.used -= entry_size12(&name, &value);
                    self.evicted_total += 1;
                    evicted.push((name, value));
                }
                None => break,
            }
        }
        evicted
    }

    /// Applies a dynamic table size update from the
    /// encoder. Legal only at the start of a block
    /// and never above the SETTINGS maximum.
    pub fn apply_size_update12(
        &mut self,
        new_max: usize,
    ) -> Result<SizeUpdateReport12, SizeGateError12> {
        if self.field_seen {
            return Err(SizeGateError12::NotAtBlockStart);
        }
        if new_max > self.settings_max {
            return Err(SizeGateError12::ExceedsSettings {
                requested: new_max,
                settings_max: self.settings_max,
            });
        }
        self.current_max = new_max;
        let evicted = self.evict_to12(new_max);
        self.updates_applied += 1;
        // A signalled update discharges any pending
        // SETTINGS obligation.
        self.pending_settings = None;
        Ok(SizeUpdateReport12 {
            evicted,
            current_max: self.current_max,
        })
    }

    /// Records a SETTINGS_HEADER_TABLE_SIZE change
    /// from the decoder. The encoder must signal a
    /// size update in the next header block; the
    /// signalled size may be smaller than the new
    /// maximum.
    pub fn note_settings_change12(&mut self, new_settings_max: usize) {
        self.settings_max = new_settings_max;
        self.pending_settings = Some(new_settings_max);
    }

    pub fn update_pending12(&self) -> bool {
        self.pending_settings.is_some()
    }

    /// Encoder side: opens a block, optionally
    /// signalling a chosen table size. When a
    /// SETTINGS change is pending, signalling is
    /// mandatory.
    pub fn encoder_block_start12(
        &mut self,
        chosen: Option<usize>,
    ) -> Result<Option<SizeUpdateReport12>, SizeGateError12> {
        self.begin_block12();
        match chosen {
            Some(size) => Ok(Some(self.apply_size_update12(size)?)),
            None => {
                if self.pending_settings.is_some() {
                    Err(SizeGateError12::MissingUpdateAfterSettings)
                } else {
                    Ok(None)
                }
            }
        }
    }

    /// Inserts an entry, evicting oldest entries
    /// until it fits. An entry larger than the
    /// current maximum empties the table and is not
    /// inserted (RFC 7541 section 4.4).
    pub fn insert12(&mut self, name: &str, value: &str) -> Vec<(String, String)> {
        let size = entry_size12(name, value);
        if size > self.current_max {
            return self.evict_to12(0);
        }
        let evicted = self.evict_to12(self.current_max - size);
        self.entries.push_back((name.to_string(), value.to_string()));
        self.used += size;
        evicted
    }

    /// Entries oldest first.
    pub fn entries12(&self) -> Vec<(&str, &str)> {
        self.entries
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect()
    }
}

// ---------------------------------------------------------------------
// RFC 9218 extensible priorities
// ---------------------------------------------------------------------

/// One stream's priority signal: urgency 0 (most
/// urgent) to 7, and whether the stream can be
/// processed incrementally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrioritySignal12 {
    pub urgency: u8,
    pub incremental: bool,
}

impl Default for PrioritySignal12 {
    fn default() -> Self {
        PrioritySignal12 {
            urgency: 3,
            incremental: false,
        }
    }
}

/// Parses a `priority` field value ("u=1, i",
/// "u=5", "i=?0"). Invalid parameters are ignored
/// and counted; the defaults (urgency 3,
/// non-incremental) stand where nothing valid
/// overrides them.
pub fn parse_priority12(field: &str) -> (PrioritySignal12, usize) {
    let mut signal = PrioritySignal12::default();
    let mut ignored = 0usize;
    for raw in field.split(',') {
        let param = raw.trim();
        if param.is_empty() {
            continue;
        }
        let (key, value) = match param.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (param, None),
        };
        match key {
            "u" => match value.and_then(|v| v.parse::<u8>().ok()) {
                Some(u) if u <= 7 => signal.urgency = u,
                _ => ignored += 1,
            },
            "i" => match value {
                None | Some("?1") => signal.incremental = true,
                Some("?0") => signal.incremental = false,
                _ => ignored += 1,
            },
            _ => ignored += 1,
        }
    }
    (signal, ignored)
}

/// A stream asking for bandwidth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityStream12 {
    pub id: u32,
    pub signal: PrioritySignal12,
    /// Bytes the stream can use this round.
    pub demand: u64,
}

/// Allocates `budget` bytes across streams by
/// urgency level, most urgent first. Within a
/// level, incremental streams share the level's
/// budget round-robin (equal shares, capped by
/// demand, leftovers redistributed), then
/// non-incremental streams are served in input
/// order up to their demand. Budget a level cannot
/// use flows to the next level. Returns
/// (stream id, bytes) in input order.
pub fn allocate_priority12(streams: &[PriorityStream12], budget: u64) -> Vec<(u32, u64)> {
    let mut granted: Vec<u64> = vec![0; streams.len()];
    let mut remaining = budget;
    for urgency in 0..=7u8 {
        if remaining == 0 {
            break;
        }
        // Incremental streams in this level share.
        let mut level_budget = remaining;
        let incremental: Vec<usize> = streams
            .iter()
            .enumerate()
            .filter(|(_, s)| s.signal.urgency == urgency && s.signal.incremental)
            .map(|(i, _)| i)
            .collect();
        if !incremental.is_empty() {
            // Water-fill: equal shares with demand
            // caps, redistributing what capped
            // streams cannot take.
            let mut open: Vec<usize> = incremental.clone();
            while level_budget > 0 && !open.is_empty() {
                let share = level_budget / open.len() as u64;
                let extra = level_budget % open.len() as u64;
                let mut progressed = false;
                let mut next_open = Vec::new();
                for (position, &idx) in open.iter().enumerate() {
                    let want = streams[idx].demand - granted[idx];
                    let offer = share + if (position as u64) < extra { 1 } else { 0 };
                    let give = want.min(offer);
                    if give > 0 {
                        granted[idx] += give;
                        level_budget -= give;
                        progressed = true;
                    }
                    if granted[idx] < streams[idx].demand {
                        next_open.push(idx);
                    }
                }
                open = next_open;
                if !progressed {
                    break;
                }
            }
        }
        // Non-incremental streams in input order.
        for (idx, stream) in streams.iter().enumerate() {
            if level_budget == 0 {
                break;
            }
            if stream.signal.urgency == urgency && !stream.signal.incremental {
                let give = stream.demand.min(level_budget);
                granted[idx] += give;
                level_budget -= give;
            }
        }
        remaining = level_budget;
    }
    streams
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id, granted[i]))
        .collect()
}

// ---------------------------------------------------------------------
// DNS over HTTPS JSON
// ---------------------------------------------------------------------

/// A parsed JSON value, enough for DoH responses.
#[derive(Debug, Clone, PartialEq)]
pub enum Json12 {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json12>),
    Obj(Vec<(String, Json12)>),
}

impl Json12 {
    pub fn get12(&self, key: &str) -> Option<&Json12> {
        match self {
            Json12::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str12(&self) -> Option<&str> {
        match self {
            Json12::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64_12(&self) -> Option<u64> {
        match self {
            Json12::Num(n) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as u64),
            _ => None,
        }
    }

    pub fn as_bool12(&self) -> Option<bool> {
        match self {
            Json12::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_arr12(&self) -> Option<&[Json12]> {
        match self {
            Json12::Arr(items) => Some(items),
            _ => None,
        }
    }
}

/// Parses JSON text. Errors name the byte offset.
pub fn parse_json12(text: &str) -> Result<Json12, String> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let value = parse_value12(bytes, &mut pos)?;
    skip_ws12(bytes, &mut pos);
    if pos != bytes.len() {
        return Err(format!("trailing data at byte {pos}"));
    }
    Ok(value)
}

fn skip_ws12(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\n' | b'\r') {
        *pos += 1;
    }
}

fn parse_value12(bytes: &[u8], pos: &mut usize) -> Result<Json12, String> {
    skip_ws12(bytes, pos);
    match bytes.get(*pos) {
        Some(b'{') => parse_object12(bytes, pos),
        Some(b'[') => parse_array12(bytes, pos),
        Some(b'"') => Ok(Json12::Str(parse_string12(bytes, pos)?)),
        Some(b't') => parse_literal12(bytes, pos, "true", Json12::Bool(true)),
        Some(b'f') => parse_literal12(bytes, pos, "false", Json12::Bool(false)),
        Some(b'n') => parse_literal12(bytes, pos, "null", Json12::Null),
        Some(b'-' | b'0'..=b'9') => parse_number12(bytes, pos),
        _ => Err(format!("unexpected byte at {pos}")),
    }
}

fn parse_literal12(
    bytes: &[u8],
    pos: &mut usize,
    literal: &str,
    value: Json12,
) -> Result<Json12, String> {
    if bytes[*pos..].starts_with(literal.as_bytes()) {
        *pos += literal.len();
        Ok(value)
    } else {
        Err(format!("bad literal at byte {pos}"))
    }
}

fn parse_number12(bytes: &[u8], pos: &mut usize) -> Result<Json12, String> {
    let start = *pos;
    while *pos < bytes.len()
        && matches!(bytes[*pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
    {
        *pos += 1;
    }
    let text = std::str::from_utf8(&bytes[start..*pos])
        .map_err(|_| format!("bad number at byte {start}"))?;
    text.parse::<f64>()
        .map(Json12::Num)
        .map_err(|_| format!("bad number at byte {start}"))
}

fn parse_string12(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    // Caller checked the opening quote.
    *pos += 1;
    let mut out = String::new();
    loop {
        match bytes.get(*pos) {
            None => return Err(format!("unterminated string at byte {pos}")),
            Some(b'"') => {
                *pos += 1;
                return Ok(out);
            }
            Some(b'\\') => {
                *pos += 1;
                match bytes.get(*pos) {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000C}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let hex = bytes
                            .get(*pos + 1..*pos + 5)
                            .ok_or_else(|| format!("bad \\u escape at byte {pos}"))?;
                        let hex = std::str::from_utf8(hex)
                            .map_err(|_| format!("bad \\u escape at byte {pos}"))?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| format!("bad \\u escape at byte {pos}"))?;
                        out.push(
                            char::from_u32(code)
                                .ok_or_else(|| format!("bad \\u escape at byte {pos}"))?,
                        );
                        *pos += 4;
                    }
                    _ => return Err(format!("bad escape at byte {pos}")),
                }
                *pos += 1;
            }
            Some(_) => {
                let rest = std::str::from_utf8(&bytes[*pos..])
                    .map_err(|_| format!("bad utf-8 at byte {pos}"))?;
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                *pos += ch.len_utf8();
            }
        }
    }
}

fn parse_array12(bytes: &[u8], pos: &mut usize) -> Result<Json12, String> {
    *pos += 1;
    let mut items = Vec::new();
    skip_ws12(bytes, pos);
    if bytes.get(*pos) == Some(&b']') {
        *pos += 1;
        return Ok(Json12::Arr(items));
    }
    loop {
        items.push(parse_value12(bytes, pos)?);
        skip_ws12(bytes, pos);
        match bytes.get(*pos) {
            Some(b',') => *pos += 1,
            Some(b']') => {
                *pos += 1;
                return Ok(Json12::Arr(items));
            }
            _ => return Err(format!("expected , or ] at byte {pos}")),
        }
    }
}

fn parse_object12(bytes: &[u8], pos: &mut usize) -> Result<Json12, String> {
    *pos += 1;
    let mut pairs = Vec::new();
    skip_ws12(bytes, pos);
    if bytes.get(*pos) == Some(&b'}') {
        *pos += 1;
        return Ok(Json12::Obj(pairs));
    }
    loop {
        skip_ws12(bytes, pos);
        if bytes.get(*pos) != Some(&b'"') {
            return Err(format!("expected object key at byte {pos}"));
        }
        let key = parse_string12(bytes, pos)?;
        skip_ws12(bytes, pos);
        if bytes.get(*pos) != Some(&b':') {
            return Err(format!("expected : at byte {pos}"));
        }
        *pos += 1;
        let value = parse_value12(bytes, pos)?;
        pairs.push((key, value));
        skip_ws12(bytes, pos);
        match bytes.get(*pos) {
            Some(b',') => *pos += 1,
            Some(b'}') => {
                *pos += 1;
                return Ok(Json12::Obj(pairs));
            }
            _ => return Err(format!("expected , or }} at byte {pos}")),
        }
    }
}

/// DNS record types this round names.
pub const DNS_TYPE_A12: u64 = 1;
pub const DNS_TYPE_CNAME12: u64 = 5;
pub const DNS_TYPE_SOA12: u64 = 6;
pub const DNS_TYPE_AAAA12: u64 = 28;

/// One resource record from a DoH response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DohRecord12 {
    pub name: String,
    pub record_type: u64,
    pub ttl: u64,
    pub data: String,
}

impl DohRecord12 {
    /// TTL 0 records must not be cached.
    pub fn cacheable12(&self) -> bool {
        self.ttl > 0
    }
}

/// A validated DoH response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DohAnswer12 {
    pub status: u64,
    pub truncated: bool,
    pub recursion_available: bool,
    pub authenticated_data: bool,
    pub checking_disabled: bool,
    pub answers: Vec<DohRecord12>,
    pub authority: Vec<DohRecord12>,
    /// Answer records dropped because their names
    /// fell outside the CNAME chain from the
    /// question name.
    pub dropped_out_of_bailiwick: usize,
}

impl DohAnswer12 {
    pub fn is_nxdomain12(&self) -> bool {
        self.status == 3
    }

    /// Negative-cache lifetime for NXDOMAIN or
    /// NODATA: the lesser of the SOA record's TTL
    /// and the SOA MINIMUM field.
    pub fn negative_ttl12(&self) -> Option<u64> {
        let soa = self
            .authority
            .iter()
            .find(|r| r.record_type == DNS_TYPE_SOA12)?;
        let minimum = soa
            .data
            .split_whitespace()
            .last()
            .and_then(|last| last.parse::<u64>().ok())?;
        Some(soa.ttl.min(minimum))
    }

    /// Answers of the requested type, following the
    /// CNAME chain from the question name.
    pub fn records_of_type12(&self, record_type: u64) -> Vec<&DohRecord12> {
        self.answers
            .iter()
            .filter(|r| r.record_type == record_type)
            .collect()
    }
}

fn normalize_name12(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn read_records12(value: Option<&Json12>) -> Vec<DohRecord12> {
    let mut out = Vec::new();
    if let Some(items) = value.and_then(|v| v.as_arr12()) {
        for item in items {
            let name = item.get12("name").and_then(|v| v.as_str12());
            let record_type = item.get12("type").and_then(|v| v.as_u64_12());
            let ttl = item.get12("TTL").and_then(|v| v.as_u64_12());
            let data = item.get12("data").and_then(|v| v.as_str12());
            if let (Some(name), Some(record_type), Some(ttl), Some(data)) =
                (name, record_type, ttl, data)
            {
                out.push(DohRecord12 {
                    name: name.to_string(),
                    record_type,
                    ttl,
                    data: data.to_string(),
                });
            }
        }
    }
    out
}

/// Parses and validates a DoH JSON response for
/// `expected_name`/`expected_type`. The question
/// must match; answer records whose names are not
/// reachable through the CNAME chain from the
/// question name are dropped and counted.
pub fn parse_doh_response12(
    text: &str,
    expected_name: &str,
    expected_type: u64,
) -> Result<DohAnswer12, String> {
    let root = parse_json12(text)?;
    let status = root
        .get12("Status")
        .and_then(|v| v.as_u64_12())
        .ok_or_else(|| "missing Status".to_string())?;
    let question = root
        .get12("Question")
        .and_then(|v| v.as_arr12())
        .and_then(|items| items.first())
        .ok_or_else(|| "missing Question".to_string())?;
    let qname = question
        .get12("name")
        .and_then(|v| v.as_str12())
        .ok_or_else(|| "missing question name".to_string())?;
    let qtype = question
        .get12("type")
        .and_then(|v| v.as_u64_12())
        .ok_or_else(|| "missing question type".to_string())?;
    if normalize_name12(qname) != normalize_name12(expected_name) || qtype != expected_type {
        return Err(format!(
            "question mismatch: got {qname} type {qtype}"
        ));
    }
    let flag = |key: &str| root.get12(key).and_then(|v| v.as_bool12()).unwrap_or(false);
    let raw_answers = read_records12(root.get12("Answer"));
    let authority = read_records12(root.get12("Authority"));
    // Bailiwick: walk the CNAME chain from the
    // question name; only names on the chain may
    // carry answer records.
    let mut chain: Vec<String> = vec![normalize_name12(qname)];
    let mut answers = Vec::new();
    let mut dropped = 0usize;
    for record in raw_answers {
        let owner = normalize_name12(&record.name);
        if chain.contains(&owner) {
            if record.record_type == DNS_TYPE_CNAME12 {
                chain.push(normalize_name12(&record.data));
            }
            answers.push(record);
        } else {
            dropped += 1;
        }
    }
    Ok(DohAnswer12 {
        status,
        truncated: flag("TC"),
        recursion_available: flag("RA"),
        authenticated_data: flag("AD"),
        checking_disabled: flag("CD"),
        answers,
        authority,
        dropped_out_of_bailiwick: dropped,
    })
}

// ---------------------------------------------------------------------
// Multipath migration
// ---------------------------------------------------------------------

/// Validation state of one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathState12 {
    Unvalidated,
    Validated,
    Failed,
}

/// One network path a multipath connection can
/// use.
#[derive(Debug, Clone, PartialEq)]
pub struct Path12 {
    pub id: u32,
    pub rtt_ms: f64,
    pub bandwidth_kbps: f64,
    pub state: PathState12,
}

/// How traffic spreads across paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipathMode12 {
    /// One primary path; standbys only take over
    /// on failure or explicit migration.
    Handover,
    /// All validated paths carry traffic in
    /// proportion to bandwidth.
    Aggregate,
}

/// Connection-level state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState12 {
    Connected,
    /// A migration is in flight; the old path
    /// still carries traffic until the new path
    /// acknowledges data.
    Migrating,
    /// No validated path exists; the connection
    /// waits instead of failing.
    WaitingForPath,
}

/// What a path event caused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathEventOutcome12 {
    Migrated { from: u32, to: u32 },
    MigrationStarted { from: u32, to: u32 },
    MigrationCompleted { to: u32 },
    WaitingForPath,
    Recovered { to: u32 },
    NoChange,
}

/// A multipath connection with make-before-break
/// migration: traffic moves to a new path only
/// after that path validates, and the old path
/// stays primary until the new path acknowledges.
#[derive(Debug)]
pub struct Multipath12 {
    mode: MultipathMode12,
    paths: Vec<Path12>,
    primary: Option<u32>,
    migrating_to: Option<u32>,
    migrations: u64,
}

impl Multipath12 {
    pub fn new12(mode: MultipathMode12) -> Self {
        Multipath12 {
            mode,
            paths: Vec::new(),
            primary: None,
            migrating_to: None,
            migrations: 0,
        }
    }

    pub fn state12(&self) -> ConnState12 {
        if self.migrating_to.is_some() {
            ConnState12::Migrating
        } else if self.primary.is_some() {
            ConnState12::Connected
        } else {
            ConnState12::WaitingForPath
        }
    }

    pub fn primary12(&self) -> Option<u32> {
        self.primary
    }

    pub fn migrations12(&self) -> u64 {
        self.migrations
    }

    fn path_mut12(&mut self, id: u32) -> Option<&mut Path12> {
        self.paths.iter_mut().find(|p| p.id == id)
    }

    fn best_validated12(&self, exclude: Option<u32>) -> Option<u32> {
        self.paths
            .iter()
            .filter(|p| p.state == PathState12::Validated && Some(p.id) != exclude)
            .min_by(|a, b| a.rtt_ms.total_cmp(&b.rtt_ms))
            .map(|p| p.id)
    }

    /// Adds a path in the unvalidated state. The
    /// first path to validate becomes primary.
    pub fn add_path12(&mut self, id: u32, rtt_ms: f64, bandwidth_kbps: f64) {
        if self.path_mut12(id).is_none() {
            self.paths.push(Path12 {
                id,
                rtt_ms,
                bandwidth_kbps,
                state: PathState12::Unvalidated,
            });
        }
    }

    /// Records a validation result. A path that
    /// validates while the connection waits becomes
    /// primary at once.
    pub fn validate_path12(&mut self, id: u32, ok: bool) -> PathEventOutcome12 {
        let Some(path) = self.path_mut12(id) else {
            return PathEventOutcome12::NoChange;
        };
        path.state = if ok {
            PathState12::Validated
        } else {
            PathState12::Failed
        };
        if ok && self.primary.is_none() {
            self.primary = Some(id);
            return PathEventOutcome12::Recovered { to: id };
        }
        PathEventOutcome12::NoChange
    }

    /// Starts a make-before-break migration to a
    /// validated path. The old primary keeps
    /// carrying traffic until `ack_on12`.
    pub fn migrate12(&mut self, to: u32) -> Result<PathEventOutcome12, String> {
        let Some(path) = self.paths.iter().find(|p| p.id == to) else {
            return Err(format!("unknown path {to}"));
        };
        if path.state != PathState12::Validated {
            return Err(format!("path {to} is not validated"));
        }
        let Some(from) = self.primary else {
            return Err("no primary path to migrate from".to_string());
        };
        if from == to {
            return Err(format!("path {to} is already primary"));
        }
        if self.migrating_to.is_some() {
            return Err("a migration is already in flight".to_string());
        }
        self.migrating_to = Some(to);
        Ok(PathEventOutcome12::MigrationStarted { from, to })
    }

    /// Data acknowledged on a path: completes an
    /// in-flight migration to it.
    pub fn ack_on12(&mut self, id: u32) -> PathEventOutcome12 {
        if self.migrating_to == Some(id) {
            self.migrating_to = None;
            self.primary = Some(id);
            self.migrations += 1;
            return PathEventOutcome12::MigrationCompleted { to: id };
        }
        PathEventOutcome12::NoChange
    }

    /// Marks a path failed. If it was primary (or
    /// the migration target), the connection moves
    /// to the best validated standby, or waits for
    /// a path to validate.
    pub fn fail_path12(&mut self, id: u32) -> PathEventOutcome12 {
        let Some(path) = self.path_mut12(id) else {
            return PathEventOutcome12::NoChange;
        };
        path.state = PathState12::Failed;
        if self.migrating_to == Some(id) {
            self.migrating_to = None;
        }
        if self.primary == Some(id) {
            self.primary = None;
            match self.best_validated12(Some(id)) {
                Some(to) => {
                    self.primary = Some(to);
                    self.migrations += 1;
                    return PathEventOutcome12::Migrated { from: id, to };
                }
                None => return PathEventOutcome12::WaitingForPath,
            }
        }
        PathEventOutcome12::NoChange
    }

    /// Splits `bytes` across paths. Handover mode
    /// sends everything on the primary; aggregate
    /// mode splits across validated paths in
    /// proportion to bandwidth, largest remainder
    /// first. While migrating, the old primary
    /// still carries handover traffic.
    pub fn schedule12(&self, bytes: u64) -> Vec<(u32, u64)> {
        match self.mode {
            MultipathMode12::Handover => match self.primary {
                Some(id) => vec![(id, bytes)],
                None => Vec::new(),
            },
            MultipathMode12::Aggregate => {
                let validated: Vec<&Path12> = self
                    .paths
                    .iter()
                    .filter(|p| p.state == PathState12::Validated)
                    .collect();
                if validated.is_empty() {
                    return Vec::new();
                }
                let total_bw: f64 = validated.iter().map(|p| p.bandwidth_kbps).sum();
                let mut shares: Vec<(u32, u64, f64)> = validated
                    .iter()
                    .map(|p| {
                        let exact = bytes as f64 * p.bandwidth_kbps / total_bw;
                        (p.id, exact.floor() as u64, exact.fract())
                    })
                    .collect();
                let assigned: u64 = shares.iter().map(|(_, n, _)| *n).sum();
                let mut leftover = bytes - assigned;
                shares.sort_by(|a, b| b.2.total_cmp(&a.2));
                for share in shares.iter_mut() {
                    if leftover == 0 {
                        break;
                    }
                    share.1 += 1;
                    leftover -= 1;
                }
                shares.sort_by_key(|(id, _, _)| *id);
                shares.into_iter().map(|(id, n, _)| (id, n)).collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- HPACK size gate --

    #[test]
    fn size_update_at_block_start_applies() {
        let mut gate = HpackSizeGate12::new12(4096);
        gate.begin_block12();
        let report = gate.apply_size_update12(2048).unwrap();
        assert_eq!(report.current_max, 2048);
        assert!(report.evicted.is_empty());
        assert_eq!(gate.updates_applied12(), 1);
    }

    #[test]
    fn size_update_after_field_refused() {
        let mut gate = HpackSizeGate12::new12(4096);
        gate.begin_block12();
        gate.mark_field12();
        assert_eq!(
            gate.apply_size_update12(2048),
            Err(SizeGateError12::NotAtBlockStart)
        );
        assert_eq!(gate.current_max12(), 4096);
    }

    #[test]
    fn size_update_above_settings_refused() {
        let mut gate = HpackSizeGate12::new12(1024);
        gate.begin_block12();
        assert_eq!(
            gate.apply_size_update12(2048),
            Err(SizeGateError12::ExceedsSettings {
                requested: 2048,
                settings_max: 1024
            })
        );
    }

    #[test]
    fn shrink_evicts_oldest_first() {
        let mut gate = HpackSizeGate12::new12(4096);
        gate.insert12("a", "1"); // 34 bytes
        gate.insert12("b", "2");
        gate.insert12("c", "3");
        assert_eq!(gate.used12(), 102);
        gate.begin_block12();
        let report = gate.apply_size_update12(40).unwrap();
        assert_eq!(report.evicted.len(), 2);
        assert_eq!(report.evicted[0].0, "a");
        assert_eq!(report.evicted[1].0, "b");
        assert_eq!(gate.entries12(), vec![("c", "3")]);
        assert_eq!(gate.evicted_total12(), 2);
    }

    #[test]
    fn multiple_updates_in_one_block() {
        let mut gate = HpackSizeGate12::new12(4096);
        gate.insert12("a", "1");
        gate.begin_block12();
        gate.apply_size_update12(2048).unwrap();
        let report = gate.apply_size_update12(0).unwrap();
        assert_eq!(report.evicted.len(), 1);
        assert_eq!(gate.current_max12(), 0);
        assert_eq!(gate.updates_applied12(), 2);
        // Growing again in the same block is legal.
        gate.apply_size_update12(4096).unwrap();
        assert_eq!(gate.current_max12(), 4096);
    }

    #[test]
    fn settings_change_obliges_encoder_update() {
        let mut gate = HpackSizeGate12::new12(4096);
        gate.note_settings_change12(1024);
        assert!(gate.update_pending12());
        assert_eq!(
            gate.encoder_block_start12(None),
            Err(SizeGateError12::MissingUpdateAfterSettings)
        );
        // Choosing smaller than the new maximum is
        // allowed and discharges the obligation.
        let report = gate.encoder_block_start12(Some(512)).unwrap().unwrap();
        assert_eq!(report.current_max, 512);
        assert!(!gate.update_pending12());
        // No obligation now: a bare block is fine.
        assert_eq!(gate.encoder_block_start12(None), Ok(None));
    }

    #[test]
    fn oversized_insert_empties_table() {
        let mut gate = HpackSizeGate12::new12(64);
        gate.insert12("a", "1");
        let evicted = gate.insert12("big", &"x".repeat(100));
        assert_eq!(evicted.len(), 1);
        assert!(gate.is_empty12());
        assert_eq!(gate.used12(), 0);
    }

    #[test]
    fn insert_evicts_to_fit() {
        let mut gate = HpackSizeGate12::new12(100);
        gate.insert12("a", "1"); // 34
        gate.insert12("b", "2"); // 34, used 68
        let evicted = gate.insert12("c", "3"); // needs 34, frees a
        assert_eq!(evicted.len(), 1);
        assert_eq!(gate.entries12(), vec![("b", "2"), ("c", "3")]);
    }

    // -- RFC 9218 priorities --

    #[test]
    fn priority_parse_defaults_and_values() {
        let (signal, ignored) = parse_priority12("u=1, i");
        assert_eq!(signal.urgency, 1);
        assert!(signal.incremental);
        assert_eq!(ignored, 0);
        let (signal, _) = parse_priority12("u=5");
        assert_eq!(signal.urgency, 5);
        assert!(!signal.incremental);
        let (signal, _) = parse_priority12("");
        assert_eq!(signal, PrioritySignal12::default());
    }

    #[test]
    fn priority_parse_invalid_ignored() {
        let (signal, ignored) = parse_priority12("u=9, x=1, i=?0");
        assert_eq!(signal.urgency, 3); // invalid urgency falls back
        assert!(!signal.incremental);
        assert_eq!(ignored, 2);
        let (signal, ignored) = parse_priority12("u=abc");
        assert_eq!(signal.urgency, 3);
        assert_eq!(ignored, 1);
    }

    fn stream12(id: u32, urgency: u8, incremental: bool, demand: u64) -> PriorityStream12 {
        PriorityStream12 {
            id,
            signal: PrioritySignal12 {
                urgency,
                incremental,
            },
            demand,
        }
    }

    #[test]
    fn allocation_respects_urgency_order() {
        let streams = vec![stream12(1, 3, false, 100), stream12(2, 0, false, 60)];
        let granted = allocate_priority12(&streams, 100);
        assert_eq!(granted, vec![(1, 40), (2, 60)]);
    }

    #[test]
    fn incremental_streams_share_level() {
        let streams = vec![
            stream12(1, 2, true, 100),
            stream12(2, 2, true, 100),
            stream12(3, 2, true, 10),
        ];
        let granted = allocate_priority12(&streams, 90);
        // Equal shares of 30; stream 3 caps at 10,
        // the freed 20 splits 10/10.
        assert_eq!(granted, vec![(1, 40), (2, 40), (3, 10)]);
    }

    #[test]
    fn non_incremental_served_in_order() {
        let streams = vec![stream12(1, 1, false, 50), stream12(2, 1, false, 50)];
        let granted = allocate_priority12(&streams, 70);
        assert_eq!(granted, vec![(1, 50), (2, 20)]);
    }

    #[test]
    fn unused_level_budget_flows_down() {
        let streams = vec![stream12(1, 0, true, 10), stream12(2, 7, false, 100)];
        let granted = allocate_priority12(&streams, 60);
        assert_eq!(granted, vec![(1, 10), (2, 50)]);
    }

    #[test]
    fn incremental_before_non_incremental_in_level() {
        let streams = vec![stream12(1, 2, false, 100), stream12(2, 2, true, 100)];
        let granted = allocate_priority12(&streams, 60);
        assert_eq!(granted, vec![(1, 0), (2, 60)]);
    }

    // -- DoH JSON --

    #[test]
    fn doh_parses_a_answer() {
        let text = r#"{"Status":0,"TC":false,"RD":true,"RA":true,"AD":false,"CD":false,
            "Question":[{"name":"example.com.","type":1}],
            "Answer":[{"name":"example.com.","type":1,"TTL":300,"data":"93.184.216.34"}]}"#;
        let answer = parse_doh_response12(text, "example.com", DNS_TYPE_A12).unwrap();
        assert_eq!(answer.answers.len(), 1);
        assert_eq!(answer.answers[0].data, "93.184.216.34");
        assert!(answer.answers[0].cacheable12());
        assert!(answer.recursion_available);
        assert_eq!(answer.dropped_out_of_bailiwick, 0);
    }

    #[test]
    fn doh_question_mismatch_refused() {
        let text = r#"{"Status":0,"Question":[{"name":"other.example.","type":1}],"Answer":[]}"#;
        assert!(parse_doh_response12(text, "example.com", 1).is_err());
    }

    #[test]
    fn doh_nxdomain_negative_ttl() {
        let text = r#"{"Status":3,"Question":[{"name":"nope.example.","type":1}],
            "Authority":[{"name":"example.","type":6,"TTL":3600,
            "data":"ns1.example. hostmaster.example. 2024010101 7200 3600 1209600 300"}]}"#;
        let answer = parse_doh_response12(text, "nope.example", 1).unwrap();
        assert!(answer.is_nxdomain12());
        assert_eq!(answer.negative_ttl12(), Some(300));
    }

    #[test]
    fn doh_bailiwick_and_cname_chain() {
        let text = r#"{"Status":0,"Question":[{"name":"www.example.com.","type":1}],
            "Answer":[
              {"name":"www.example.com.","type":5,"TTL":60,"data":"example.com."},
              {"name":"example.com.","type":1,"TTL":60,"data":"192.0.2.1"},
              {"name":"evil.example.","type":1,"TTL":60,"data":"203.0.113.9"}
            ]}"#;
        let answer = parse_doh_response12(text, "www.example.com", 1).unwrap();
        assert_eq!(answer.answers.len(), 2);
        assert_eq!(answer.dropped_out_of_bailiwick, 1);
        let a_records = answer.records_of_type12(DNS_TYPE_A12);
        assert_eq!(a_records.len(), 1);
        assert_eq!(a_records[0].data, "192.0.2.1");
    }

    #[test]
    fn doh_truncated_and_zero_ttl() {
        let text = r#"{"Status":0,"TC":true,"Question":[{"name":"example.com.","type":28}],
            "Answer":[{"name":"example.com.","type":28,"TTL":0,"data":"::1"}]}"#;
        let answer = parse_doh_response12(text, "example.com", DNS_TYPE_AAAA12).unwrap();
        assert!(answer.truncated);
        assert!(!answer.answers[0].cacheable12());
    }

    #[test]
    fn json_parser_handles_escapes_and_nesting() {
        let value = parse_json12(r#"{"a":[1,2.5,"x\nyé",true,null],"b":{"c":"d"}}"#).unwrap();
        let arr = value.get12("a").unwrap().as_arr12().unwrap();
        assert_eq!(arr.len(), 5);
        assert_eq!(arr[2].as_str12(), Some("x\nyé"));
        assert_eq!(value.get12("b").unwrap().get12("c").unwrap().as_str12(), Some("d"));
        assert!(parse_json12("{bad").is_err());
        assert!(parse_json12("[1,]").is_err());
        assert!(parse_json12("1 2").is_err());
    }

    // -- Multipath --

    fn multipath12(mode: MultipathMode12) -> Multipath12 {
        let mut conn = Multipath12::new12(mode);
        conn.add_path12(1, 40.0, 10_000.0);
        conn.add_path12(2, 15.0, 50_000.0);
        conn.add_path12(3, 80.0, 5_000.0);
        conn
    }

    #[test]
    fn first_validated_path_becomes_primary() {
        let mut conn = multipath12(MultipathMode12::Handover);
        assert_eq!(conn.state12(), ConnState12::WaitingForPath);
        assert_eq!(conn.validate_path12(1, true), PathEventOutcome12::Recovered { to: 1 });
        assert_eq!(conn.primary12(), Some(1));
        assert_eq!(conn.state12(), ConnState12::Connected);
    }

    #[test]
    fn migrate_to_unvalidated_refused() {
        let mut conn = multipath12(MultipathMode12::Handover);
        conn.validate_path12(1, true);
        assert!(conn.migrate12(2).is_err());
        assert_eq!(conn.state12(), ConnState12::Connected);
    }

    #[test]
    fn make_before_break_completes_on_ack() {
        let mut conn = multipath12(MultipathMode12::Handover);
        conn.validate_path12(1, true);
        conn.validate_path12(2, true);
        let outcome = conn.migrate12(2).unwrap();
        assert_eq!(outcome, PathEventOutcome12::MigrationStarted { from: 1, to: 2 });
        // Old primary still carries traffic.
        assert_eq!(conn.schedule12(100), vec![(1, 100)]);
        assert_eq!(conn.state12(), ConnState12::Migrating);
        assert_eq!(conn.ack_on12(2), PathEventOutcome12::MigrationCompleted { to: 2 });
        assert_eq!(conn.primary12(), Some(2));
        assert_eq!(conn.schedule12(100), vec![(2, 100)]);
        assert_eq!(conn.migrations12(), 1);
    }

    #[test]
    fn primary_failure_migrates_to_best_standby() {
        let mut conn = multipath12(MultipathMode12::Handover);
        conn.validate_path12(1, true);
        conn.validate_path12(2, true);
        conn.validate_path12(3, true);
        // Path 2 has the lowest RTT.
        assert_eq!(conn.fail_path12(1), PathEventOutcome12::Migrated { from: 1, to: 2 });
        assert_eq!(conn.primary12(), Some(2));
    }

    #[test]
    fn failure_without_standby_waits_then_recovers() {
        let mut conn = multipath12(MultipathMode12::Handover);
        conn.validate_path12(1, true);
        assert_eq!(conn.fail_path12(1), PathEventOutcome12::WaitingForPath);
        assert_eq!(conn.schedule12(100), Vec::<(u32, u64)>::new());
        // The failed path must revalidate before it
        // can carry traffic again.
        assert_eq!(conn.validate_path12(1, true), PathEventOutcome12::Recovered { to: 1 });
        assert_eq!(conn.primary12(), Some(1));
    }

    #[test]
    fn aggregate_schedule_splits_by_bandwidth() {
        let mut conn = multipath12(MultipathMode12::Aggregate);
        conn.validate_path12(1, true);
        conn.validate_path12(2, true);
        // 10k vs 50k of 600 bytes: 100 / 500.
        assert_eq!(conn.schedule12(600), vec![(1, 100), (2, 500)]);
        // Unvalidated path 3 gets nothing.
        conn.validate_path12(3, true);
        let shares = conn.schedule12(650);
        let total: u64 = shares.iter().map(|(_, n)| *n).sum();
        assert_eq!(total, 650);
        assert_eq!(shares.len(), 3);
    }

    #[test]
    fn second_migration_during_first_refused() {
        let mut conn = multipath12(MultipathMode12::Handover);
        conn.validate_path12(1, true);
        conn.validate_path12(2, true);
        conn.validate_path12(3, true);
        conn.migrate12(2).unwrap();
        assert!(conn.migrate12(3).is_err());
        // Migration target failing cancels the
        // migration; the old primary stands.
        conn.fail_path12(2);
        assert_eq!(conn.state12(), ConnState12::Connected);
        assert_eq!(conn.primary12(), Some(1));
    }
}
