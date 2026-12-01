//! WebKit round 5: frame info, content worlds, and the process
//! pool.
//!
//! A frame is one document in the page: the main frame plus any
//! subframes. A content world is the JavaScript execution
//! context a script runs in; the page world and the default
//! client world are the two built-in ones. A process pool groups
//! the web views that share one web process; here the pool is a
//! label plus a count of registered views, since there is no
//! real web process.
//!
//! `WKUserScript` already lives in `messages.rs` since
//! Milestone 26; round 5 adds the frame and world types around
//! it.

/// One frame in a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WKFrameInfo {
    pub main_frame: bool,
    pub url: String,
    pub security_origin: String,
    pub request_url: String,
}

impl WKFrameInfo {
    pub fn main_frame(url: &str) -> Self {
        Self {
            main_frame: true,
            url: url.to_string(),
            security_origin: security_origin_of(url),
            request_url: url.to_string(),
        }
    }

    pub fn subframe(url: &str, parent_url: &str) -> Self {
        Self {
            main_frame: false,
            url: url.to_string(),
            security_origin: security_origin_of(url),
            request_url: parent_url.to_string(),
        }
    }

    pub fn is_main_frame(&self) -> bool {
        self.main_frame
    }

    /// Whether the frame's origin uses https.
    pub fn is_secure(&self) -> bool {
        self.security_origin.starts_with("https://")
    }
}

fn security_origin_of(url: &str) -> String {
    let without_scheme = url.split("://").nth(1).unwrap_or(url);
    let host = without_scheme.split('/').next().unwrap_or(without_scheme);
    let scheme = url.split("://").next().unwrap_or("https");
    format!("{scheme}://{host}")
}

/// A JavaScript content world: the execution context a script
/// runs in. The page world is the page's own context; the
/// default client world is where injected scripts run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WKContentWorld {
    pub name: String,
}

impl WKContentWorld {
    pub fn page_world() -> Self {
        Self {
            name: "page".to_string(),
        }
    }

    pub fn default_client_world() -> Self {
        Self {
            name: "defaultClient".to_string(),
        }
    }

    pub fn world_with_name(name: &str) -> Self {
        Self {
            name: name.to_string(),
        }
    }

    pub fn is_page_world(&self) -> bool {
        self.name == "page"
    }

    pub fn is_default_client_world(&self) -> bool {
        self.name == "defaultClient"
    }
}

/// A process pool: web views sharing one web process. The pool
/// tracks how many views registered with it; 0 is the default
/// pool id, matching `WKWebViewConfiguration`. Round 2 adds
/// warm-up and termination: warming marks the pool ready before
/// any view registers, terminating clears the views and marks
/// the pool unusable for new registrations.
#[derive(Debug, Clone)]
pub struct WKProcessPool {
    pub id: u64,
    views: u64,
    warmed: bool,
    terminated: bool,
}

impl WKProcessPool {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            views: 0,
            warmed: false,
            terminated: false,
        }
    }

    pub fn default_pool() -> Self {
        Self::new(0)
    }

    pub fn register_view(&mut self) {
        if !self.terminated {
            self.views += 1;
        }
    }

    pub fn unregister_view(&mut self) {
        self.views = self.views.saturating_sub(1);
    }

    pub fn view_count(&self) -> u64 {
        self.views
    }

    /// Warm the pool up. Returns whether it was newly warmed.
    pub fn warm_up(&mut self) -> bool {
        if self.terminated || self.warmed {
            return false;
        }
        self.warmed = true;
        true
    }

    pub fn is_warmed(&self) -> bool {
        self.warmed
    }

    /// Terminate the pool: views drop to zero and new
    /// registrations are refused.
    pub fn terminate(&mut self) {
        self.terminated = true;
        self.views = 0;
    }

    pub fn is_terminated(&self) -> bool {
        self.terminated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_frame_info_carries_its_origin() {
        let frame = WKFrameInfo::main_frame("https://example.com/path/page.html");
        assert!(frame.is_main_frame());
        assert_eq!(frame.security_origin, "https://example.com");
        assert_eq!(frame.request_url, "https://example.com/path/page.html");
    }

    #[test]
    fn subframe_points_at_its_parent() {
        let frame = WKFrameInfo::subframe(
            "https://ads.example.com/frame.html",
            "https://example.com/index.html",
        );
        assert!(!frame.is_main_frame());
        assert_eq!(frame.security_origin, "https://ads.example.com");
        assert_eq!(frame.request_url, "https://example.com/index.html");
    }

    #[test]
    fn content_worlds_are_named() {
        assert!(WKContentWorld::page_world().is_page_world());
        assert!(!WKContentWorld::default_client_world().is_page_world());
        assert_eq!(
            WKContentWorld::world_with_name("extension").name,
            "extension"
        );
    }

    #[test]
    fn process_pool_counts_views() {
        let mut pool = WKProcessPool::default_pool();
        assert_eq!(pool.view_count(), 0);
        for _ in 0..21 {
            pool.register_view();
        }
        assert_eq!(pool.view_count(), 21);
        pool.unregister_view();
        assert_eq!(pool.view_count(), 20);
    }

    #[test]
    fn process_pool_warm_up_and_terminate() {
        let mut pool = WKProcessPool::default_pool();
        assert!(!pool.is_warmed());
        assert!(pool.warm_up());
        assert!(pool.is_warmed());
        assert!(!pool.warm_up());
        pool.register_view();
        assert_eq!(pool.view_count(), 1);
        pool.terminate();
        assert!(pool.is_terminated());
        assert_eq!(pool.view_count(), 0);
        pool.register_view();
        assert_eq!(pool.view_count(), 0);
        assert!(!pool.warm_up());
    }

    #[test]
    fn frame_security_and_world_kinds() {
        assert!(WKFrameInfo::main_frame("https://example.com/").is_secure());
        assert!(!WKFrameInfo::main_frame("http://example.com/").is_secure());
        assert!(WKContentWorld::default_client_world().is_default_client_world());
        assert!(!WKContentWorld::page_world().is_default_client_world());
    }
}
