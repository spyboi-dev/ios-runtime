//! `WKHTTPCookieStore`: the cookie jar a web view exposes to
//! guest code. It wraps the networking `HttpCookieStorage` with
//! the WebKit API shape: set, delete, fetch all, fetch for a
//! URL, and a log of what changed. Expiry uses the same
//! caller-controlled clock as the storage, so tests are
//! deterministic.

use networking::{HttpCookie, HttpCookieStorage, Url};

/// What a cookie-store call did, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieStoreEvent {
    Set { name: String, domain: String },
    Deleted { name: String, domain: String },
    ExpiredRemoved { count: usize },
}

/// `WKHTTPCookieStore`.
pub struct WKHTTPCookieStore {
    storage: HttpCookieStorage,
    events: Vec<CookieStoreEvent>,
}

impl WKHTTPCookieStore {
    pub fn new() -> Self {
        Self {
            storage: HttpCookieStorage::new(),
            events: Vec::new(),
        }
    }

    /// Move the store's clock, in seconds since epoch.
    pub fn set_now(&mut self, now: u64) {
        self.storage.set_now(now);
    }

    /// Store a cookie, replacing one with the same name, domain,
    /// and path.
    pub fn set_cookie(&mut self, cookie: HttpCookie) {
        self.events.push(CookieStoreEvent::Set {
            name: cookie.name.clone(),
            domain: cookie.domain.clone(),
        });
        self.storage.set_cookie(cookie);
    }

    /// Delete a cookie by name, domain, and path. True when one
    /// was removed.
    pub fn delete_cookie(&mut self, name: &str, domain: &str, path: &str) -> bool {
        let removed = self.storage.delete_cookie(name, domain, path);
        if removed {
            self.events.push(CookieStoreEvent::Deleted {
                name: name.to_string(),
                domain: domain.to_string(),
            });
        }
        removed
    }

    /// Drop expired cookies. Returns how many were removed.
    pub fn delete_expired(&mut self) -> usize {
        let count = self.storage.delete_expired();
        if count > 0 {
            self.events
                .push(CookieStoreEvent::ExpiredRemoved { count });
        }
        count
    }

    /// All cookies in the store, in insertion order.
    pub fn get_all_cookies(&self) -> Vec<HttpCookie> {
        self.storage.all_cookies().to_vec()
    }

    /// Cookies that go out with a request to `url`.
    pub fn get_cookies_for_url(&self, url: &Url) -> Vec<HttpCookie> {
        self.storage.cookies_for_url(url)
    }

    pub fn count(&self) -> usize {
        self.storage.all_cookies().len()
    }

    pub fn events(&self) -> &[CookieStoreEvent] {
        &self.events
    }
}

impl Default for WKHTTPCookieStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_set_get_delete_cookies() {
        let mut store = WKHTTPCookieStore::new();
        for i in 0..21 {
            store.set_cookie(HttpCookie::new(
                &format!("session-{i}"),
                "value",
                "example.com",
            ));
        }
        assert_eq!(store.count(), 21);
        let url = Url::parse("https://example.com/page").unwrap();
        assert_eq!(store.get_cookies_for_url(&url).len(), 21);
        assert!(store.delete_cookie("session-0", "example.com", "/"));
        assert_eq!(store.count(), 20);
        assert!(!store.delete_cookie("session-0", "example.com", "/"));
        assert_eq!(store.count(), 20);
        assert_eq!(store.events().len(), 22);
    }

    #[test]
    fn expired_cookies_are_removed() {
        let mut store = WKHTTPCookieStore::new();
        store.set_now(1_000_000);
        let mut cookie = HttpCookie::new("short", "v", "example.com");
        cookie.expires = Some(1_000_100);
        store.set_cookie(cookie);
        store.set_cookie(HttpCookie::new("long", "v", "example.com"));
        store.set_now(1_000_200);
        assert_eq!(store.delete_expired(), 1);
        assert_eq!(store.count(), 1);
        assert_eq!(store.get_all_cookies()[0].name, "long");
    }

    #[test]
    fn cookies_do_not_leak_across_domains() {
        let mut store = WKHTTPCookieStore::new();
        store.set_cookie(HttpCookie::new("a", "1", "example.com"));
        store.set_cookie(HttpCookie::new("b", "2", "other.com"));
        let url = Url::parse("https://example.com/").unwrap();
        let cookies = store.get_cookies_for_url(&url);
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "a");
    }
}
