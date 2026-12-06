//! WebKit round 16 (Milestone 124):
//! `CspPolicy16`, Content Security Policy
//! evaluation (directive parsing, source-list
//! matching over `self`, wildcard, scheme,
//! host, and subdomain sources, nonce and hash
//! sources for inline content, the directive
//! fallback chains, report-only versus enforced
//! verdicts); `FetchScheduler16`, fetch
//! priority hints (destination defaults, hint
//! overrides, bandwidth sharing across priority
//! bands, in-flight caps); `Autofill16`, form
//! autofill (autocomplete token parsing with
//! section and address-type prefixes, field
//! classification, fill planning with
//! credential-field rules); `AutoplayPolicy16`,
//! media autoplay (muted allowance, media
//! engagement index thresholds, user-activation
//! windows, iframe delegation).

// ---------------------------------------------------------------------
// Content Security Policy
// ---------------------------------------------------------------------

/// The kind of load being checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CspDirective16 {
    DefaultSrc,
    ScriptSrc,
    ScriptSrcElem,
    ScriptSrcAttr,
    StyleSrc,
    StyleSrcElem,
    StyleSrcAttr,
    ImgSrc,
    ConnectSrc,
    FontSrc,
    MediaSrc,
    FrameSrc,
    WorkerSrc,
    ObjectSrc,
    BaseUri,
    FormAction,
}

impl CspDirective16 {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "default-src" => CspDirective16::DefaultSrc,
            "script-src" => CspDirective16::ScriptSrc,
            "script-src-elem" => CspDirective16::ScriptSrcElem,
            "script-src-attr" => CspDirective16::ScriptSrcAttr,
            "style-src" => CspDirective16::StyleSrc,
            "style-src-elem" => CspDirective16::StyleSrcElem,
            "style-src-attr" => CspDirective16::StyleSrcAttr,
            "img-src" => CspDirective16::ImgSrc,
            "connect-src" => CspDirective16::ConnectSrc,
            "font-src" => CspDirective16::FontSrc,
            "media-src" => CspDirective16::MediaSrc,
            "frame-src" => CspDirective16::FrameSrc,
            "worker-src" => CspDirective16::WorkerSrc,
            "object-src" => CspDirective16::ObjectSrc,
            "base-uri" => CspDirective16::BaseUri,
            "form-action" => CspDirective16::FormAction,
            _ => return None,
        })
    }

    /// The fallback chain: directives consulted in order
    /// until one is present in the policy.
    fn fallback_chain(self) -> &'static [CspDirective16] {
        use CspDirective16::*;
        match self {
            ScriptSrcElem => &[ScriptSrcElem, ScriptSrc, DefaultSrc],
            ScriptSrcAttr => &[ScriptSrcAttr, ScriptSrc, DefaultSrc],
            StyleSrcElem => &[StyleSrcElem, StyleSrc, DefaultSrc],
            StyleSrcAttr => &[StyleSrcAttr, StyleSrc, DefaultSrc],
            WorkerSrc => &[WorkerSrc, ChildOrScript, DefaultSrc],
            FrameSrc => &[FrameSrc, DefaultSrc],
            BaseUri => &[BaseUri],
            FormAction => &[FormAction],
            DefaultSrc => &[DefaultSrc],
            other => match other {
                ScriptSrc => &[ScriptSrc, DefaultSrc],
                StyleSrc => &[StyleSrc, DefaultSrc],
                ImgSrc => &[ImgSrc, DefaultSrc],
                ConnectSrc => &[ConnectSrc, DefaultSrc],
                FontSrc => &[FontSrc, DefaultSrc],
                MediaSrc => &[MediaSrc, DefaultSrc],
                ObjectSrc => &[ObjectSrc, DefaultSrc],
                _ => &[DefaultSrc],
            },
        }
    }
}

// Worker fallback passes through child-src then script-src;
// modeled with a sentinel that never appears in a policy.
#[allow(non_upper_case_globals)]
const ChildOrScript: CspDirective16 = CspDirective16::ScriptSrc;

/// One source expression in a source list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CspSource16 {
    None,
    Any,
    SelfOrigin,
    UnsafeInline,
    UnsafeEval,
    StrictDynamic,
    Nonce(String),
    Hash(String),
    Scheme(String),
    Host {
        scheme: Option<String>,
        host: String,
        wildcard_subdomain: bool,
        port: Option<u16>,
    },
}

/// A parsed CSP policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CspPolicy16 {
    directives: Vec<(CspDirective16, Vec<CspSource16>)>,
    pub report_only: bool,
    /// Directives that appeared more than once; the first
    /// occurrence wins and later ones are ignored.
    pub ignored_duplicates: Vec<String>,
    /// Directive names the parser does not know.
    pub unknown_directives: Vec<String>,
}

/// The verdict for one load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CspVerdict16 {
    Allowed,
    /// Blocked by an enforced policy; names the directive
    /// whose source list refused the load.
    Blocked(CspDirective16),
    /// Would be blocked, but the policy is report-only.
    Reported(CspDirective16),
}

fn parse_source16(token: &str) -> CspSource16 {
    match token {
        "'none'" => return CspSource16::None,
        "'self'" => return CspSource16::SelfOrigin,
        "'unsafe-inline'" => return CspSource16::UnsafeInline,
        "'unsafe-eval'" => return CspSource16::UnsafeEval,
        "'strict-dynamic'" => return CspSource16::StrictDynamic,
        "*" => return CspSource16::Any,
        _ => {}
    }
    if let Some(nonce) = token.strip_prefix("'nonce-").and_then(|t| t.strip_suffix('\'')) {
        return CspSource16::Nonce(nonce.to_string());
    }
    if token.starts_with("'sha") && token.ends_with('\'') {
        return CspSource16::Hash(token[1..token.len() - 1].to_string());
    }
    if let Some(scheme) = token.strip_suffix(':') {
        if !scheme.contains('/') {
            return CspSource16::Scheme(scheme.to_ascii_lowercase());
        }
    }
    // Host source: [scheme://]host[:port][/path]
    let (scheme, rest) = match token.split_once("://") {
        Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
        None => (None, token),
    };
    let hostport = rest.split('/').next().unwrap_or(rest);
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()),
        None => (hostport, None),
    };
    let (wildcard, host) = match host.strip_prefix("*.") {
        Some(h) => (true, h.to_string()),
        None => (false, host.to_string()),
    };
    CspSource16::Host {
        scheme,
        host: host.to_ascii_lowercase(),
        wildcard_subdomain: wildcard,
        port,
    }
}

/// Parse a CSP header value. `report_only` marks the
/// Content-Security-Policy-Report-Only variant.
pub fn parse_csp16(header: &str, report_only: bool) -> CspPolicy16 {
    let mut directives: Vec<(CspDirective16, Vec<CspSource16>)> = Vec::new();
    let mut ignored_duplicates = Vec::new();
    let mut unknown_directives = Vec::new();
    for part in header.split(';') {
        let mut tokens = part.split_whitespace();
        let name = match tokens.next() {
            Some(n) => n.to_ascii_lowercase(),
            None => continue,
        };
        let directive = match CspDirective16::from_name(&name) {
            Some(d) => d,
            None => {
                unknown_directives.push(name);
                continue;
            }
        };
        if directives.iter().any(|(d, _)| *d == directive) {
            ignored_duplicates.push(name);
            continue;
        }
        let sources: Vec<CspSource16> = tokens.map(parse_source16).collect();
        directives.push((directive, sources));
    }
    CspPolicy16 {
        directives,
        report_only,
        ignored_duplicates,
        unknown_directives,
    }
}

/// Split a URL into (scheme, host, port).
fn url_parts16(url: &str) -> (String, String, Option<u16>) {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => match url.split_once(':') {
            Some((s, r)) => (s.to_ascii_lowercase(), r),
            None => (String::new(), url),
        },
    };
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_ascii_lowercase(), p.parse::<u16>().ok()),
        None => (hostport.to_ascii_lowercase(), None),
    };
    (scheme, host, port)
}

fn default_port16(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

/// One load to evaluate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CspLoad16 {
    pub directive: CspDirective16,
    /// The resource URL; empty for inline content.
    pub url: String,
    /// Nonce on the element, if any.
    pub nonce: Option<String>,
    /// Hash of inline content (e.g. "sha256-..."), if any.
    pub hash: Option<String>,
    pub is_inline: bool,
    pub is_eval: bool,
}

impl CspLoad16 {
    pub fn url16(directive: CspDirective16, url: &str) -> Self {
        CspLoad16 {
            directive,
            url: url.to_string(),
            nonce: None,
            hash: None,
            is_inline: false,
            is_eval: false,
        }
    }

    pub fn inline16(directive: CspDirective16, nonce: Option<&str>, hash: Option<&str>) -> Self {
        CspLoad16 {
            directive,
            url: String::new(),
            nonce: nonce.map(str::to_string),
            hash: hash.map(str::to_string),
            is_inline: true,
            is_eval: false,
        }
    }
}

impl CspPolicy16 {
    fn sources_for(&self, directive: CspDirective16) -> Option<(CspDirective16, &[CspSource16])> {
        for candidate in directive.fallback_chain() {
            if let Some((_, sources)) = self.directives.iter().find(|(d, _)| d == candidate) {
                return Some((*candidate, sources));
            }
        }
        None
    }

    /// Evaluate one load against the policy for a document
    /// at `document_url`.
    pub fn evaluate16(&self, document_url: &str, load: &CspLoad16) -> CspVerdict16 {
        let (governing, sources) = match self.sources_for(load.directive) {
            Some(pair) => pair,
            None => return CspVerdict16::Allowed,
        };
        let allowed = self.source_list_allows(document_url, load, sources);
        if allowed {
            CspVerdict16::Allowed
        } else if self.report_only {
            CspVerdict16::Reported(governing)
        } else {
            CspVerdict16::Blocked(governing)
        }
    }

    fn source_list_allows(&self, document_url: &str, load: &CspLoad16, sources: &[CspSource16]) -> bool {
        // 'none' alone blocks everything; combined with
        // other sources it is ignored.
        let effective: Vec<&CspSource16> = if sources.len() > 1 {
            sources.iter().filter(|s| **s != CspSource16::None).collect()
        } else {
            sources.iter().collect()
        };
        if effective.contains(&&CspSource16::None) {
            return false;
        }
        let has_nonce_or_hash = effective
            .iter()
            .any(|s| matches!(s, CspSource16::Nonce(_) | CspSource16::Hash(_)));
        let strict_dynamic = effective.contains(&&CspSource16::StrictDynamic);

        if load.is_eval {
            return effective.contains(&&CspSource16::UnsafeEval);
        }
        if load.is_inline {
            for source in &effective {
                match source {
                    CspSource16::Nonce(n) if load.nonce.as_deref() == Some(n.as_str()) => {
                        return true;
                    }
                    CspSource16::Hash(h) if load.hash.as_deref() == Some(h.as_str()) => {
                        return true;
                    }
                    // 'unsafe-inline' is ignored when a nonce
                    // or hash source is present.
                    CspSource16::UnsafeInline if !has_nonce_or_hash => return true,
                    _ => {}
                }
            }
            return false;
        }

        let (doc_scheme, doc_host, doc_port) = url_parts16(document_url);
        let (scheme, host, port) = url_parts16(&load.url);
        let effective_port = port.or_else(|| default_port16(&scheme));
        let doc_effective_port = doc_port.or_else(|| default_port16(&doc_scheme));

        for source in &effective {
            match source {
                CspSource16::Any => {
                    // '*' matches network schemes only.
                    if matches!(scheme.as_str(), "http" | "https" | "ws" | "wss") {
                        return true;
                    }
                }
                CspSource16::SelfOrigin => {
                    if scheme == doc_scheme && host == doc_host && effective_port == doc_effective_port {
                        return true;
                    }
                    // Scheme upgrade: http document, https
                    // resource on the same host counts as self.
                    if doc_scheme == "http" && scheme == "https" && host == doc_host {
                        return true;
                    }
                }
                CspSource16::Scheme(s) => {
                    if &scheme == s {
                        return true;
                    }
                    // A scheme source also matches its secure
                    // upgrade (http: allows https:).
                    if s == "http" && scheme == "https" {
                        return true;
                    }
                }
                CspSource16::Host {
                    scheme: want_scheme,
                    host: want_host,
                    wildcard_subdomain,
                    port: want_port,
                } => {
                    if strict_dynamic
                        && matches!(
                            load.directive,
                            CspDirective16::ScriptSrc | CspDirective16::ScriptSrcElem
                        )
                    {
                        // With 'strict-dynamic', host sources
                        // no longer allow parser-inserted
                        // scripts; only nonce/hash-trusted
                        // scripts may load more.
                        continue;
                    }
                    let scheme_ok = match want_scheme {
                        Some(s) => &scheme == s || (s == "http" && scheme == "https"),
                        None => {
                            scheme == doc_scheme
                                || (doc_scheme == "http" && scheme == "https")
                        }
                    };
                    let host_ok = if *wildcard_subdomain {
                        host.ends_with(want_host.as_str())
                            && host.len() > want_host.len()
                            && host.as_bytes()[host.len() - want_host.len() - 1] == b'.'
                    } else {
                        &host == want_host
                    };
                    let port_ok = match want_port {
                        Some(p) => effective_port == Some(*p),
                        None => effective_port == default_port16(&scheme),
                    };
                    if scheme_ok && host_ok && port_ok {
                        return true;
                    }
                }
                CspSource16::Nonce(n) => {
                    if load.nonce.as_deref() == Some(n.as_str()) {
                        return true;
                    }
                }
                CspSource16::Hash(h) => {
                    if load.hash.as_deref() == Some(h.as_str()) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    pub fn directive_count16(&self) -> usize {
        self.directives.len()
    }
}

// ---------------------------------------------------------------------
// Fetch priority scheduling
// ---------------------------------------------------------------------

/// A fetch priority band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FetchPriority16 {
    Low,
    Auto,
    High,
}

/// The `fetchpriority` hint value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchHint16 {
    High,
    Low,
    Auto,
}

/// Request destinations with distinct default priorities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchDestination16 {
    Document,
    Style,
    Script,
    Font,
    Image,
    Media,
    Fetch,
    Worker,
    Other,
}

/// Default priority by destination, before hints.
pub fn default_priority16(destination: FetchDestination16) -> FetchPriority16 {
    use FetchDestination16::*;
    match destination {
        Document | Style | Font => FetchPriority16::High,
        Script | Fetch | Worker => FetchPriority16::Auto,
        Image | Media | Other => FetchPriority16::Low,
    }
}

/// Apply a hint to the destination default: hints move
/// the priority one band, clamped at the ends.
pub fn effective_priority16(destination: FetchDestination16, hint: FetchHint16) -> FetchPriority16 {
    let base = default_priority16(destination);
    match hint {
        FetchHint16::Auto => base,
        FetchHint16::High => match base {
            FetchPriority16::Low => FetchPriority16::Auto,
            _ => FetchPriority16::High,
        },
        FetchHint16::Low => match base {
            FetchPriority16::High => FetchPriority16::Auto,
            _ => FetchPriority16::Low,
        },
    }
}

/// One queued fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest16 {
    pub id: u64,
    pub destination: FetchDestination16,
    pub hint: FetchHint16,
    pub bytes: u64,
    pub submitted_at: u64,
}

/// A fetch scheduler: at most `max_in_flight` requests
/// run at once; free slots go to the highest priority
/// band first, oldest first inside a band. Bandwidth is
/// shared by band weights (High 4, Auto 2, Low 1).
#[derive(Debug, Clone)]
pub struct FetchScheduler16 {
    max_in_flight: usize,
    queue: Vec<FetchRequest16>,
    in_flight: Vec<FetchRequest16>,
    completed: Vec<u64>,
}

impl FetchScheduler16 {
    pub fn new(max_in_flight: usize) -> Self {
        FetchScheduler16 {
            max_in_flight: max_in_flight.max(1),
            queue: Vec::new(),
            in_flight: Vec::new(),
            completed: Vec::new(),
        }
    }

    pub fn submit16(&mut self, request: FetchRequest16) {
        self.queue.push(request);
        self.pump();
    }

    fn pump(&mut self) {
        while self.in_flight.len() < self.max_in_flight && !self.queue.is_empty() {
            let mut best = 0usize;
            for i in 1..self.queue.len() {
                let candidate = effective_priority16(self.queue[i].destination, self.queue[i].hint);
                let current = effective_priority16(self.queue[best].destination, self.queue[best].hint);
                if candidate > current
                    || (candidate == current
                        && self.queue[i].submitted_at < self.queue[best].submitted_at)
                {
                    best = i;
                }
            }
            let request = self.queue.remove(best);
            self.in_flight.push(request);
        }
    }

    /// Mark a request complete; the next queued request
    /// starts. Returns false for an unknown id.
    pub fn complete16(&mut self, id: u64) -> bool {
        match self.in_flight.iter().position(|r| r.id == id) {
            Some(pos) => {
                self.in_flight.remove(pos);
                self.completed.push(id);
                self.pump();
                true
            }
            None => false,
        }
    }

    pub fn in_flight_ids16(&self) -> Vec<u64> {
        self.in_flight.iter().map(|r| r.id).collect()
    }

    pub fn queued_ids16(&self) -> Vec<u64> {
        self.queue.iter().map(|r| r.id).collect()
    }

    pub fn completed_ids16(&self) -> &[u64] {
        &self.completed
    }

    /// Bandwidth share per in-flight request, in percent,
    /// by band weight.
    pub fn bandwidth_shares16(&self) -> Vec<(u64, u32)> {
        let weight = |r: &FetchRequest16| -> u32 {
            match effective_priority16(r.destination, r.hint) {
                FetchPriority16::High => 4,
                FetchPriority16::Auto => 2,
                FetchPriority16::Low => 1,
            }
        };
        let total: u32 = self.in_flight.iter().map(weight).sum();
        if total == 0 {
            return Vec::new();
        }
        self.in_flight
            .iter()
            .map(|r| (r.id, weight(r) * 100 / total))
            .collect()
    }
}

// ---------------------------------------------------------------------
// Form autofill
// ---------------------------------------------------------------------

/// Address type prefix in an autocomplete token list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressType16 {
    Shipping,
    Billing,
    None,
}

/// The autofill field a token names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutofillField16 {
    Name,
    GivenName,
    FamilyName,
    Email,
    Username,
    CurrentPassword,
    NewPassword,
    OneTimeCode,
    StreetAddress,
    AddressLine1,
    AddressLine2,
    City,
    State,
    PostalCode,
    Country,
    Tel,
    CcNumber,
    CcExp,
    CcCsc,
    CcName,
    Organization,
    Birthday,
    Unknown,
}

/// A parsed autocomplete attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Autocomplete16 {
    pub section: Option<String>,
    pub address_type: AddressType16,
    pub field: AutofillField16,
    /// True for `autocomplete="off"`.
    pub off: bool,
    /// True for `autocomplete="on"` (no field named).
    pub generic_on: bool,
}

fn field_from_token16(token: &str) -> AutofillField16 {
    use AutofillField16::*;
    match token {
        "name" => Name,
        "given-name" => GivenName,
        "family-name" => FamilyName,
        "email" => Email,
        "username" => Username,
        "current-password" => CurrentPassword,
        "new-password" => NewPassword,
        "one-time-code" => OneTimeCode,
        "street-address" => StreetAddress,
        "address-line1" => AddressLine1,
        "address-line2" => AddressLine2,
        "address-level2" => City,
        "address-level1" => State,
        "postal-code" => PostalCode,
        "country" | "country-name" => Country,
        "tel" => Tel,
        "cc-number" => CcNumber,
        "cc-exp" => CcExp,
        "cc-csc" => CcCsc,
        "cc-name" => CcName,
        "organization" => Organization,
        "bday" => Birthday,
        _ => Unknown,
    }
}

/// Parse an `autocomplete` attribute value: optional
/// `section-*`, optional `shipping`/`billing`, then the
/// field token; `on`/`off` stand alone.
pub fn parse_autocomplete16(value: &str) -> Autocomplete16 {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let mut parsed = Autocomplete16 {
        section: None,
        address_type: AddressType16::None,
        field: AutofillField16::Unknown,
        off: false,
        generic_on: false,
    };
    if tokens.len() == 1 {
        match tokens[0] {
            "off" => {
                parsed.off = true;
                return parsed;
            }
            "on" => {
                parsed.generic_on = true;
                return parsed;
            }
            _ => {}
        }
    }
    let mut i = 0;
    if i < tokens.len() {
        if let Some(section) = tokens[i].strip_prefix("section-") {
            parsed.section = Some(section.to_string());
            i += 1;
        }
    }
    if i < tokens.len() {
        match tokens[i] {
            "shipping" => {
                parsed.address_type = AddressType16::Shipping;
                i += 1;
            }
            "billing" => {
                parsed.address_type = AddressType16::Billing;
                i += 1;
            }
            _ => {}
        }
    }
    if i < tokens.len() {
        parsed.field = field_from_token16(tokens[i]);
    }
    parsed
}

/// One form field as the autofill engine sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormField16 {
    pub id: String,
    pub input_type: String,
    pub autocomplete: Option<String>,
    pub label: String,
    pub value: String,
    pub read_only: bool,
    pub disabled: bool,
}

/// Classify a field without an autocomplete attribute by
/// input type and label heuristics.
pub fn classify_field16(field: &FormField16) -> AutofillField16 {
    if let Some(value) = &field.autocomplete {
        let parsed = parse_autocomplete16(value);
        if parsed.off {
            return AutofillField16::Unknown;
        }
        if parsed.field != AutofillField16::Unknown {
            return parsed.field;
        }
    }
    match field.input_type.as_str() {
        "email" => return AutofillField16::Email,
        "tel" => return AutofillField16::Tel,
        "password" => return AutofillField16::CurrentPassword,
        _ => {}
    }
    let label = field.label.to_ascii_lowercase();
    let has = |needle: &str| label.contains(needle);
    if has("one-time") || has("verification code") || has("otp") {
        AutofillField16::OneTimeCode
    } else if has("card number") || has("cc number") {
        AutofillField16::CcNumber
    } else if has("expiry") || has("expiration") {
        AutofillField16::CcExp
    } else if has("cvc") || has("cvv") || has("security code") {
        AutofillField16::CcCsc
    } else if has("postal") || has("zip") {
        AutofillField16::PostalCode
    } else if has("street") || has("address line 1") {
        AutofillField16::AddressLine1
    } else if has("city") {
        AutofillField16::City
    } else if has("state") || has("province") {
        AutofillField16::State
    } else if has("country") {
        AutofillField16::Country
    } else if has("first name") || has("given name") {
        AutofillField16::GivenName
    } else if has("last name") || has("family name") {
        AutofillField16::FamilyName
    } else if has("username") || has("user name") {
        AutofillField16::Username
    } else if has("email") {
        AutofillField16::Email
    } else if has("phone") || has("mobile") {
        AutofillField16::Tel
    } else if has("name") {
        AutofillField16::Name
    } else {
        AutofillField16::Unknown
    }
}

/// A stored autofill profile.
#[derive(Debug, Clone, Default)]
pub struct AutofillProfile16 {
    pub values: Vec<(AutofillField16, String)>,
    pub shipping: Vec<(AutofillField16, String)>,
    pub billing: Vec<(AutofillField16, String)>,
}

impl AutofillProfile16 {
    fn lookup(&self, field: AutofillField16, address_type: AddressType16) -> Option<&str> {
        let scoped = match address_type {
            AddressType16::Shipping => &self.shipping,
            AddressType16::Billing => &self.billing,
            AddressType16::None => &self.values,
        };
        scoped
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, v)| v.as_str())
            .or_else(|| {
                self.values
                    .iter()
                    .find(|(f, _)| *f == field)
                    .map(|(_, v)| v.as_str())
            })
    }
}

/// One planned fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillAction16 {
    pub field_id: String,
    pub field: AutofillField16,
    pub value: String,
}

/// Why a field was left unfilled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FillSkip16 {
    AutocompleteOff,
    UnknownField,
    NoStoredValue,
    AlreadyFilled,
    NotEditable,
    /// Password fields fill only beside a username field
    /// in the same form, and never into a form whose
    /// action is insecure when the caller requires HTTPS.
    CredentialRule,
}

/// Plan fills for a form. `form_is_secure` gates
/// credential filling. Returns (fills, skips by field id).
pub fn plan_fill16(
    fields: &[FormField16],
    profile: &AutofillProfile16,
    form_is_secure: bool,
) -> (Vec<FillAction16>, Vec<(String, FillSkip16)>) {
    let has_username = fields
        .iter()
        .any(|f| classify_field16(f) == AutofillField16::Username);
    let mut fills = Vec::new();
    let mut skips = Vec::new();
    for field in fields {
        if field.read_only || field.disabled {
            skips.push((field.id.clone(), FillSkip16::NotEditable));
            continue;
        }
        if !field.value.is_empty() {
            skips.push((field.id.clone(), FillSkip16::AlreadyFilled));
            continue;
        }
        let parsed = field
            .autocomplete
            .as_deref()
            .map(parse_autocomplete16)
            .unwrap_or(Autocomplete16 {
                section: None,
                address_type: AddressType16::None,
                field: AutofillField16::Unknown,
                off: false,
                generic_on: false,
            });
        if parsed.off {
            skips.push((field.id.clone(), FillSkip16::AutocompleteOff));
            continue;
        }
        let kind = classify_field16(field);
        if kind == AutofillField16::Unknown {
            skips.push((field.id.clone(), FillSkip16::UnknownField));
            continue;
        }
        if matches!(
            kind,
            AutofillField16::CurrentPassword | AutofillField16::NewPassword
        ) && (!has_username || !form_is_secure)
        {
            skips.push((field.id.clone(), FillSkip16::CredentialRule));
            continue;
        }
        match profile.lookup(kind, parsed.address_type) {
            Some(value) => fills.push(FillAction16 {
                field_id: field.id.clone(),
                field: kind,
                value: value.to_string(),
            }),
            None => skips.push((field.id.clone(), FillSkip16::NoStoredValue)),
        }
    }
    (fills, skips)
}

// ---------------------------------------------------------------------
// Media autoplay policy
// ---------------------------------------------------------------------

/// The autoplay verdict for one media element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoplayVerdict16 {
    Allowed,
    /// Audible autoplay refused; playback may start muted.
    AllowedMutedOnly,
    /// Refused outright (no user activation path).
    Blocked,
}

/// Inputs to an autoplay decision.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoplayRequest16 {
    pub muted: bool,
    pub has_audio_track: bool,
    /// Media engagement index for the origin, 0.0 to 1.0.
    pub engagement: f64,
    /// Seconds since the last user activation on the page,
    /// if any.
    pub seconds_since_activation: Option<u64>,
    /// The element is inside an iframe whose parent
    /// delegated autoplay permission.
    pub iframe_delegated: bool,
    /// The user previously interacted with media on this
    /// origin (played with sound to completion).
    pub prior_media_interaction: bool,
}

/// Engagement threshold for audible autoplay.
pub const AUTOPLAY_ENGAGEMENT_THRESHOLD16: f64 = 0.7;
/// User-activation window for audible autoplay, seconds.
pub const AUTOPLAY_ACTIVATION_WINDOW16: u64 = 5;

/// Decide autoplay for one media element.
pub fn autoplay_verdict16(request: &AutoplayRequest16) -> AutoplayVerdict16 {
    // Muted or silent media may always autoplay.
    if request.muted || !request.has_audio_track {
        return AutoplayVerdict16::Allowed;
    }
    if let Some(elapsed) = request.seconds_since_activation {
        if elapsed <= AUTOPLAY_ACTIVATION_WINDOW16 {
            return AutoplayVerdict16::Allowed;
        }
    }
    if request.iframe_delegated {
        return AutoplayVerdict16::Allowed;
    }
    if request.prior_media_interaction {
        return AutoplayVerdict16::Allowed;
    }
    if request.engagement >= AUTOPLAY_ENGAGEMENT_THRESHOLD16 {
        return AutoplayVerdict16::Allowed;
    }
    AutoplayVerdict16::AllowedMutedOnly
}

/// A per-origin media engagement tracker: the index is
/// the share of visits where media played audibly for at
/// least seven seconds.
#[derive(Debug, Clone, Default)]
pub struct EngagementTracker16 {
    visits: u64,
    engaged_visits: u64,
    audible_seconds_this_visit: u64,
    counted_this_visit: bool,
}

impl EngagementTracker16 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_visit16(&mut self) {
        self.visits += 1;
        self.audible_seconds_this_visit = 0;
        self.counted_this_visit = false;
    }

    /// Record audible playback seconds in the current
    /// visit; seven seconds marks the visit engaged.
    pub fn record_audible16(&mut self, seconds: u64) {
        self.audible_seconds_this_visit += seconds;
        if self.audible_seconds_this_visit >= 7 && !self.counted_this_visit {
            self.counted_this_visit = true;
            self.engaged_visits += 1;
        }
    }

    pub fn engagement16(&self) -> f64 {
        if self.visits == 0 {
            0.0
        } else {
            self.engaged_visits as f64 / self.visits as f64
        }
    }

    pub fn visits16(&self) -> u64 {
        self.visits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(header: &str) -> CspPolicy16 {
        parse_csp16(header, false)
    }

    #[test]
    fn csp_self_and_host_sources() {
        let p = policy("default-src 'self'; img-src 'self' https://cdn.example.com *.static.example.net data:");
        let doc = "https://shop.example.com/checkout";
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "https://cdn.example.com/a.png")),
            CspVerdict16::Allowed
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "https://img.static.example.net/a.png")),
            CspVerdict16::Allowed
        );
        // The bare domain does not match a wildcard source.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "https://static.example.net/a.png")),
            CspVerdict16::Blocked(CspDirective16::ImgSrc)
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "data:image/png;base64,xx")),
            CspVerdict16::Allowed
        );
        // Scripts fall back to default-src 'self'.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ScriptSrc, "https://shop.example.com/app.js")),
            CspVerdict16::Allowed
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ScriptSrc, "https://evil.example/app.js")),
            CspVerdict16::Blocked(CspDirective16::DefaultSrc)
        );
    }

    #[test]
    fn csp_none_and_fallback_chains() {
        let p = policy("default-src 'none'; script-src 'self'; script-src-elem https://cdn.example.com");
        let doc = "https://example.com/";
        // script-src-elem governs element scripts.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ScriptSrcElem, "https://cdn.example.com/x.js")),
            CspVerdict16::Allowed
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ScriptSrcElem, "https://example.com/x.js")),
            CspVerdict16::Blocked(CspDirective16::ScriptSrcElem)
        );
        // Attributes fall back through script-src.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::inline16(CspDirective16::ScriptSrcAttr, None, None)),
            CspVerdict16::Blocked(CspDirective16::ScriptSrc)
        );
        // Objects hit default-src 'none'.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ObjectSrc, "https://example.com/x.swf")),
            CspVerdict16::Blocked(CspDirective16::DefaultSrc)
        );
        // base-uri has no fallback: unrestricted.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::BaseUri, "https://anywhere.example/")),
            CspVerdict16::Allowed
        );
    }

    #[test]
    fn csp_inline_nonce_hash_and_unsafe_inline() {
        let doc = "https://example.com/";
        let p = policy("script-src 'unsafe-inline'");
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::inline16(CspDirective16::ScriptSrc, None, None)),
            CspVerdict16::Allowed
        );
        // A nonce source disables 'unsafe-inline'.
        let p = policy("script-src 'unsafe-inline' 'nonce-abc123'");
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::inline16(CspDirective16::ScriptSrc, None, None)),
            CspVerdict16::Blocked(CspDirective16::ScriptSrc)
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::inline16(CspDirective16::ScriptSrc, Some("abc123"), None)),
            CspVerdict16::Allowed
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::inline16(CspDirective16::ScriptSrc, Some("wrong"), None)),
            CspVerdict16::Blocked(CspDirective16::ScriptSrc)
        );
        let p = policy("script-src 'sha256-deadbeef'");
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::inline16(CspDirective16::ScriptSrc, None, Some("sha256-deadbeef"))),
            CspVerdict16::Allowed
        );
        // eval needs 'unsafe-eval'.
        let mut eval_load = CspLoad16::inline16(CspDirective16::ScriptSrc, None, None);
        eval_load.is_eval = true;
        assert_eq!(p.evaluate16(doc, &eval_load), CspVerdict16::Blocked(CspDirective16::ScriptSrc));
        let p = policy("script-src 'unsafe-eval'");
        assert_eq!(p.evaluate16(doc, &eval_load), CspVerdict16::Allowed);
    }

    #[test]
    fn csp_strict_dynamic_and_report_only() {
        let doc = "https://example.com/";
        let p = policy("script-src 'nonce-n1' 'strict-dynamic' https://cdn.example.com");
        // Host sources stop allowing parser-inserted scripts.
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ScriptSrc, "https://cdn.example.com/x.js")),
            CspVerdict16::Blocked(CspDirective16::ScriptSrc)
        );
        let mut trusted = CspLoad16::url16(CspDirective16::ScriptSrc, "https://cdn.example.com/x.js");
        trusted.nonce = Some("n1".into());
        assert_eq!(p.evaluate16(doc, &trusted), CspVerdict16::Allowed);
        // Report-only reports instead of blocking.
        let p = parse_csp16("default-src 'none'", true);
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "https://example.com/a.png")),
            CspVerdict16::Reported(CspDirective16::DefaultSrc)
        );
    }

    #[test]
    fn csp_parse_duplicates_and_unknowns() {
        let p = policy("default-src 'self'; default-src 'none'; made-up-src *; img-src *");
        assert_eq!(p.directive_count16(), 2);
        assert_eq!(p.ignored_duplicates, vec!["default-src".to_string()]);
        assert_eq!(p.unknown_directives, vec!["made-up-src".to_string()]);
        // First default-src wins.
        assert_eq!(
            p.evaluate16("https://example.com/", &CspLoad16::url16(CspDirective16::ScriptSrc, "https://example.com/x.js")),
            CspVerdict16::Allowed
        );
        // '*' does not match data: URLs.
        assert_eq!(
            p.evaluate16("https://example.com/", &CspLoad16::url16(CspDirective16::ImgSrc, "data:image/png;base64,xx")),
            CspVerdict16::Blocked(CspDirective16::ImgSrc)
        );
    }

    #[test]
    fn csp_scheme_upgrade_and_ports() {
        let p = policy("img-src http://images.example.com:8080");
        let doc = "http://example.com/";
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "https://images.example.com:8080/a.png")),
            CspVerdict16::Allowed
        );
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "http://images.example.com/a.png")),
            CspVerdict16::Blocked(CspDirective16::ImgSrc)
        );
        // 'self' accepts the https upgrade of an http page.
        let p = policy("default-src 'self'");
        assert_eq!(
            p.evaluate16(doc, &CspLoad16::url16(CspDirective16::ImgSrc, "https://example.com/a.png")),
            CspVerdict16::Allowed
        );
    }

    #[test]
    fn fetch_priority_hints_and_defaults() {
        assert_eq!(default_priority16(FetchDestination16::Style), FetchPriority16::High);
        assert_eq!(default_priority16(FetchDestination16::Image), FetchPriority16::Low);
        assert_eq!(
            effective_priority16(FetchDestination16::Image, FetchHint16::High),
            FetchPriority16::Auto
        );
        assert_eq!(
            effective_priority16(FetchDestination16::Style, FetchHint16::Low),
            FetchPriority16::Auto
        );
        assert_eq!(
            effective_priority16(FetchDestination16::Document, FetchHint16::High),
            FetchPriority16::High
        );
    }

    #[test]
    fn fetch_scheduler_orders_by_priority() {
        let mut scheduler = FetchScheduler16::new(2);
        let req = |id: u64, destination: FetchDestination16, hint: FetchHint16, at: u64| FetchRequest16 {
            id,
            destination,
            hint,
            bytes: 1000,
            submitted_at: at,
        };
        scheduler.submit16(req(1, FetchDestination16::Image, FetchHint16::Auto, 0));
        scheduler.submit16(req(2, FetchDestination16::Image, FetchHint16::Auto, 1));
        scheduler.submit16(req(3, FetchDestination16::Style, FetchHint16::Auto, 2));
        scheduler.submit16(req(4, FetchDestination16::Script, FetchHint16::Auto, 3));
        assert_eq!(scheduler.in_flight_ids16(), vec![1, 2]);
        // Completing one starts the style (High) ahead of
        // the script (Auto).
        assert!(scheduler.complete16(1));
        assert_eq!(scheduler.in_flight_ids16(), vec![2, 3]);
        assert!(scheduler.complete16(2));
        assert_eq!(scheduler.in_flight_ids16(), vec![3, 4]);
        assert!(!scheduler.complete16(99));
        assert_eq!(scheduler.completed_ids16(), &[1, 2]);
    }

    #[test]
    fn fetch_scheduler_bandwidth_shares() {
        let mut scheduler = FetchScheduler16::new(3);
        let req = |id: u64, destination: FetchDestination16| FetchRequest16 {
            id,
            destination,
            hint: FetchHint16::Auto,
            bytes: 0,
            submitted_at: id,
        };
        scheduler.submit16(req(1, FetchDestination16::Style));
        scheduler.submit16(req(2, FetchDestination16::Script));
        scheduler.submit16(req(3, FetchDestination16::Image));
        let shares = scheduler.bandwidth_shares16();
        // Weights 4:2:1 over 7.
        assert_eq!(shares, vec![(1, 57), (2, 28), (3, 14)]);
    }

    #[test]
    fn autocomplete_token_parsing() {
        let parsed = parse_autocomplete16("section-blue shipping address-line1");
        assert_eq!(parsed.section.as_deref(), Some("blue"));
        assert_eq!(parsed.address_type, AddressType16::Shipping);
        assert_eq!(parsed.field, AutofillField16::AddressLine1);
        let parsed = parse_autocomplete16("billing cc-number");
        assert_eq!(parsed.address_type, AddressType16::Billing);
        assert_eq!(parsed.field, AutofillField16::CcNumber);
        assert!(parse_autocomplete16("off").off);
        assert!(parse_autocomplete16("on").generic_on);
        assert_eq!(parse_autocomplete16("current-password").field, AutofillField16::CurrentPassword);
        assert_eq!(parse_autocomplete16("nonsense-token").field, AutofillField16::Unknown);
    }

    #[test]
    fn field_classification_heuristics() {
        let field = |input_type: &str, label: &str| FormField16 {
            id: "f".into(),
            input_type: input_type.into(),
            autocomplete: None,
            label: label.into(),
            value: String::new(),
            read_only: false,
            disabled: false,
        };
        assert_eq!(classify_field16(&field("email", "")), AutofillField16::Email);
        assert_eq!(classify_field16(&field("text", "Card Number")), AutofillField16::CcNumber);
        assert_eq!(classify_field16(&field("text", "ZIP code")), AutofillField16::PostalCode);
        assert_eq!(classify_field16(&field("text", "First name")), AutofillField16::GivenName);
        assert_eq!(classify_field16(&field("text", "Verification code")), AutofillField16::OneTimeCode);
        assert_eq!(classify_field16(&field("text", "Favorite color")), AutofillField16::Unknown);
        // An explicit token beats the label.
        let mut explicit = field("text", "Card Number");
        explicit.autocomplete = Some("email".into());
        assert_eq!(classify_field16(&explicit), AutofillField16::Email);
    }

    #[test]
    fn fill_planning_rules() {
        let field = |id: &str, input_type: &str, autocomplete: Option<&str>, label: &str| FormField16 {
            id: id.into(),
            input_type: input_type.into(),
            autocomplete: autocomplete.map(str::to_string),
            label: label.into(),
            value: String::new(),
            read_only: false,
            disabled: false,
        };
        let fields = vec![
            field("user", "text", Some("username"), "Username"),
            field("pass", "password", Some("current-password"), "Password"),
            field("mail", "email", Some("email"), "Email"),
            field("ship-city", "text", Some("shipping address-level2"), "City"),
            field("bill-city", "text", Some("billing address-level2"), "City"),
            field("off-field", "text", Some("off"), "Email"),
            field("mystery", "text", None, "Favorite color"),
        ];
        let profile = AutofillProfile16 {
            values: vec![
                (AutofillField16::Username, "spyboy".into()),
                (AutofillField16::CurrentPassword, "secret".into()),
                (AutofillField16::Email, "a@example.com".into()),
                (AutofillField16::City, "Home City".into()),
            ],
            shipping: vec![(AutofillField16::City, "Ship City".into())],
            billing: vec![],
        };
        let (fills, skips) = plan_fill16(&fields, &profile, true);
        let filled: Vec<&str> = fills.iter().map(|f| f.field_id.as_str()).collect();
        assert_eq!(filled, vec!["user", "pass", "mail", "ship-city", "bill-city"]);
        assert_eq!(fills[3].value, "Ship City");
        assert_eq!(fills[4].value, "Home City", "billing falls back to the base profile");
        assert!(skips.contains(&("off-field".to_string(), FillSkip16::AutocompleteOff)));
        assert!(skips.contains(&("mystery".to_string(), FillSkip16::UnknownField)));
        // Insecure form: the password stays unfilled.
        let (fills, skips) = plan_fill16(&fields, &profile, false);
        assert!(!fills.iter().any(|f| f.field_id == "pass"));
        assert!(skips.contains(&("pass".to_string(), FillSkip16::CredentialRule)));
    }

    #[test]
    fn autoplay_verdicts() {
        let base = AutoplayRequest16 {
            muted: false,
            has_audio_track: true,
            engagement: 0.0,
            seconds_since_activation: None,
            iframe_delegated: false,
            prior_media_interaction: false,
        };
        assert_eq!(autoplay_verdict16(&base), AutoplayVerdict16::AllowedMutedOnly);
        let muted = AutoplayRequest16 { muted: true, ..base.clone() };
        assert_eq!(autoplay_verdict16(&muted), AutoplayVerdict16::Allowed);
        let silent = AutoplayRequest16 { has_audio_track: false, ..base.clone() };
        assert_eq!(autoplay_verdict16(&silent), AutoplayVerdict16::Allowed);
        let fresh_click = AutoplayRequest16 { seconds_since_activation: Some(2), ..base.clone() };
        assert_eq!(autoplay_verdict16(&fresh_click), AutoplayVerdict16::Allowed);
        let stale_click = AutoplayRequest16 { seconds_since_activation: Some(30), ..base.clone() };
        assert_eq!(autoplay_verdict16(&stale_click), AutoplayVerdict16::AllowedMutedOnly);
        let engaged = AutoplayRequest16 { engagement: 0.85, ..base.clone() };
        assert_eq!(autoplay_verdict16(&engaged), AutoplayVerdict16::Allowed);
        let delegated = AutoplayRequest16 { iframe_delegated: true, ..base.clone() };
        assert_eq!(autoplay_verdict16(&delegated), AutoplayVerdict16::Allowed);
        let prior = AutoplayRequest16 { prior_media_interaction: true, ..base };
        assert_eq!(autoplay_verdict16(&prior), AutoplayVerdict16::Allowed);
    }

    #[test]
    fn engagement_tracker_index() {
        let mut tracker = EngagementTracker16::new();
        assert_eq!(tracker.engagement16(), 0.0);
        tracker.begin_visit16();
        tracker.record_audible16(3);
        tracker.record_audible16(4);
        assert_eq!(tracker.engagement16(), 1.0);
        tracker.begin_visit16();
        tracker.record_audible16(2);
        assert_eq!(tracker.engagement16(), 0.5);
        tracker.begin_visit16();
        tracker.record_audible16(20);
        tracker.record_audible16(20);
        assert_eq!(tracker.visits16(), 3);
        assert!((tracker.engagement16() - 2.0 / 3.0).abs() < 1e-9);
    }
}
