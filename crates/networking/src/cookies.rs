//! `NSHTTPCookie` and `NSHTTPCookieStorage`.
//!
//! Milestone 25. Cookies carry name, value, domain, path, expiry,
//! secure and HttpOnly flags. Domain matching follows RFC 6265: a
//! cookie domain matches the request host exactly, or a subdomain
//! when the cookie domain starts with a dot. Path matching is a
//! prefix match on path segments. Expiry is checked against a
//! caller-controlled clock (seconds since epoch), so tests are
//! deterministic. Secure cookies only go to `https` URLs.

use crate::{Url, UrlResponse};

/// One HTTP cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Seconds since epoch, or None for a session cookie.
    pub expires: Option<u64>,
    pub secure: bool,
    pub http_only: bool,
}

impl HttpCookie {
    pub fn new(name: &str, value: &str, domain: &str) -> Self {
        Self {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
            path: "/".to_string(),
            expires: None,
            secure: false,
            http_only: false,
        }
    }

    /// Does this cookie go out with a request to `url` at `now`?
    pub fn matches_url(&self, url: &Url, now: u64) -> bool {
        if let Some(expires) = self.expires {
            if now >= expires {
                return false;
            }
        }
        if self.secure && url.scheme != "https" {
            return false;
        }
        if !domain_matches(&self.domain, &url.host) {
            return false;
        }
        if !path_matches(&self.path, &url.path) {
            return false;
        }
        true
    }

    /// Parse one `Set-Cookie` header value, defaulting the domain
    /// and path from the request URL. Returns None for a header
    /// with no `name=value` pair.
    pub fn parse_set_cookie(header: &str, url: &Url, now: u64) -> Option<HttpCookie> {
        let mut parts = header.split(';');
        let first = parts.next()?.trim();
        let (name, value) = first.split_once('=')?;
        if name.trim().is_empty() {
            return None;
        }
        let mut cookie = HttpCookie::new(name.trim(), value.trim(), &url.host);
        // Default path is the request path up to its last slash.
        cookie.path = match url.path.rfind('/') {
            Some(0) | None => "/".to_string(),
            Some(i) => url.path[..i].to_string(),
        };
        for part in parts {
            let part = part.trim();
            let (key, val) = match part.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_lowercase(), Some(v.trim())),
                None => (part.to_ascii_lowercase(), None),
            };
            match (key.as_str(), val) {
                ("domain", Some(d)) => cookie.domain = d.to_string(),
                ("path", Some(p)) => cookie.path = p.to_string(),
                ("max-age", Some(n)) => {
                    if let Ok(secs) = n.parse::<u64>() {
                        cookie.expires = Some(now + secs);
                    }
                }
                ("expires", Some(date)) => {
                    if let Some(epoch) = parse_http_date(date) {
                        cookie.expires = Some(epoch);
                    }
                }
                ("secure", _) => cookie.secure = true,
                ("httponly", _) => cookie.http_only = true,
                _ => {}
            }
        }
        Some(cookie)
    }
}

/// RFC 6265 domain match: exact, or a subdomain when the cookie
/// domain starts with a dot. Matching is case-insensitive.
pub fn domain_matches(cookie_domain: &str, host: &str) -> bool {
    let domain = cookie_domain
        .strip_prefix('.')
        .unwrap_or(cookie_domain)
        .to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// RFC 6265 path match: equal, or a prefix that ends on a `/`
/// boundary (the cookie path is `/`, or the next request-path
/// character after the prefix is `/`).
pub fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if let Some(rest) = request_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// Parse an RFC 1123 date ("Wed, 21 Oct 2026 07:28:00 GMT") into
/// seconds since epoch. Returns None for anything else.
pub fn parse_http_date(date: &str) -> Option<u64> {
    let date = date.trim();
    let after_comma = date.split_once(',')?.1.trim();
    let mut fields = after_comma.split_whitespace();
    let day: u64 = fields.next()?.parse().ok()?;
    let month = match fields.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = fields.next()?.parse().ok()?;
    let time = fields.next()?;
    let mut time_parts = time.split(':');
    let hour: u64 = time_parts.next()?.parse().ok()?;
    let minute: u64 = time_parts.next()?.parse().ok()?;
    let second: u64 = time_parts.next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 || day == 0 || day > 31 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days from civil date to epoch, Howard Hinnant's algorithm.
fn days_from_civil(year: i64, month: u64, day: u64) -> u64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) as u64
}

/// The shared cookie jar.
#[derive(Debug, Default)]
pub struct HttpCookieStorage {
    cookies: Vec<HttpCookie>,
    now: u64,
}

impl HttpCookieStorage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Caller-controlled clock, seconds since epoch.
    pub fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    /// Store a cookie, replacing one with the same name, domain,
    /// and path.
    pub fn set_cookie(&mut self, cookie: HttpCookie) {
        self.cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        self.cookies.push(cookie);
    }

    /// Parse every `Set-Cookie` header of a response and store
    /// the cookies.
    pub fn set_cookies_from_response(&mut self, response: &UrlResponse, url: &Url) {
        for (name, value) in &response.headers {
            if name.eq_ignore_ascii_case("set-cookie") {
                if let Some(cookie) = HttpCookie::parse_set_cookie(value, url, self.now) {
                    self.set_cookie(cookie);
                }
            }
        }
    }

    /// Delete one cookie. Returns true when one was stored.
    pub fn delete_cookie(&mut self, name: &str, domain: &str, path: &str) -> bool {
        let before = self.cookies.len();
        self.cookies
            .retain(|c| !(c.name == name && c.domain == domain && c.path == path));
        before != self.cookies.len()
    }

    /// Drop expired cookies. Returns how many were dropped.
    pub fn delete_expired(&mut self) -> usize {
        let before = self.cookies.len();
        let now = self.now;
        self.cookies.retain(|c| match c.expires {
            Some(expires) => now < expires,
            None => true,
        });
        before - self.cookies.len()
    }

    /// Cookies that go out with a request to `url`, in store order.
    pub fn cookies_for_url(&self, url: &Url) -> Vec<HttpCookie> {
        self.cookies
            .iter()
            .filter(|c| c.matches_url(url, self.now))
            .cloned()
            .collect()
    }

    /// The `Cookie` header value for a URL, or None when no cookie
    /// applies.
    pub fn header_value_for_url(&self, url: &Url) -> Option<String> {
        let cookies = self.cookies_for_url(url);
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

    pub fn all_cookies(&self) -> &[HttpCookie] {
        &self.cookies
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn domain_matching_covers_subdomains_not_suffixes() {
        assert!(domain_matches("example.com", "example.com"));
        assert!(domain_matches("example.com", "api.example.com"));
        assert!(domain_matches(".example.com", "api.example.com"));
        assert!(!domain_matches("example.com", "badexample.com"));
        assert!(!domain_matches("example.com", "example.org"));
        assert!(domain_matches("EXAMPLE.com", "api.example.COM"));
    }

    #[test]
    fn path_matching_respects_segment_boundaries() {
        assert!(path_matches("/", "/anything"));
        assert!(path_matches("/api", "/api"));
        assert!(path_matches("/api", "/api/users"));
        assert!(!path_matches("/api", "/apiv2"));
        assert!(path_matches("/api/", "/api/users"));
        assert!(!path_matches("/api", "/other"));
    }

    #[test]
    fn set_cookie_parses_attributes() {
        let mut jar = HttpCookieStorage::new();
        jar.set_now(1_000_000);
        let response = UrlResponse {
            status: 200,
            headers: vec![(
                "Set-Cookie".to_string(),
                "session=abc123; Domain=example.com; Path=/api; Max-Age=3600; Secure; HttpOnly"
                    .to_string(),
            )],
            body: Vec::new(),
        };
        jar.set_cookies_from_response(&response, &url("http://example.com/api/login"));
        assert_eq!(jar.all_cookies().len(), 1);
        let cookie = &jar.all_cookies()[0];
        assert_eq!(cookie.name, "session");
        assert_eq!(cookie.value, "abc123");
        assert_eq!(cookie.domain, "example.com");
        assert_eq!(cookie.path, "/api");
        assert_eq!(cookie.expires, Some(1_003_600));
        assert!(cookie.secure);
        assert!(cookie.http_only);
        // Secure cookies stay home on plain http.
        assert!(jar.cookies_for_url(&url("http://example.com/api/x")).is_empty());
        assert_eq!(
            jar.header_value_for_url(&url("https://example.com/api/x")),
            Some("session=abc123".to_string())
        );
        // Wrong path or domain, no cookie.
        assert!(jar.cookies_for_url(&url("https://example.com/other")).is_empty());
        assert!(jar.cookies_for_url(&url("https://other.com/api/x")).is_empty());
    }

    #[test]
    fn expiry_and_replacement() {
        let mut jar = HttpCookieStorage::new();
        jar.set_now(100);
        let mut short = HttpCookie::new("a", "1", "example.com");
        short.expires = Some(150);
        jar.set_cookie(short);
        jar.set_cookie(HttpCookie::new("b", "2", "example.com"));
        assert_eq!(jar.cookies_for_url(&url("http://example.com/")).len(), 2);
        jar.set_now(200);
        assert_eq!(jar.cookies_for_url(&url("http://example.com/")).len(), 1);
        assert_eq!(jar.delete_expired(), 1);
        // Replacing a cookie keeps one entry.
        jar.set_cookie(HttpCookie::new("b", "3", "example.com"));
        assert_eq!(jar.all_cookies().len(), 1);
        assert_eq!(jar.all_cookies()[0].value, "3");
        assert!(jar.delete_cookie("b", "example.com", "/"));
        assert!(jar.all_cookies().is_empty());
    }

    #[test]
    fn http_date_parses() {
        assert_eq!(
            parse_http_date("Wed, 21 Oct 2026 07:28:00 GMT"),
            Some(1_792_567_680)
        );
        assert_eq!(parse_http_date("not a date"), None);
    }
}
