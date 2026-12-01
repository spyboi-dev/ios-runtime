//! SFSafariViewController: present a web page in an in-app Safari
//! view. The view loads no page here; it records the present and
//! dismiss transitions and the URL it was opened with.

use crate::SmallFrameworkError;

pub struct SafariViewController {
    url: String,
    enters_reader_if_available: bool,
    presented: bool,
    events: Vec<String>,
    loaded_urls: Vec<String>,
}

impl SafariViewController {
    /// The URL must be non-empty and carry a scheme. Anything else
    /// is not a URL the view can open.
    pub fn new(url: &str) -> Result<Self, SmallFrameworkError> {
        Self::with_reader(url, false)
    }

    pub fn with_reader(url: &str, enters_reader_if_available: bool) -> Result<Self, SmallFrameworkError> {
        if url.is_empty() || !url.contains("://") {
            return Err(SmallFrameworkError::InvalidUrl(url.to_string()));
        }
        Ok(Self {
            url: url.to_string(),
            enters_reader_if_available,
            presented: false,
            events: Vec::new(),
            loaded_urls: Vec::new(),
        })
    }

    /// Load a URL in the view. The page is not fetched; the URL
    /// is recorded and the load counts. Loading requires the
    /// view to be presented.
    pub fn load_url(&mut self, url: &str) -> Result<(), SmallFrameworkError> {
        if !self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "safari view not presented".to_string(),
            });
        }
        if url.is_empty() || !url.contains("://") {
            return Err(SmallFrameworkError::InvalidUrl(url.to_string()));
        }
        self.loaded_urls.push(url.to_string());
        Ok(())
    }

    pub fn loaded_urls(&self) -> &[String] {
        &self.loaded_urls
    }

    pub fn load_count(&self) -> usize {
        self.loaded_urls.len()
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn enters_reader_if_available(&self) -> bool {
        self.enters_reader_if_available
    }

    pub fn is_presented(&self) -> bool {
        self.presented
    }

    pub fn events(&self) -> &[String] {
        &self.events
    }

    pub fn present(&mut self) -> Result<(), SmallFrameworkError> {
        if self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "safari view already presented".to_string(),
            });
        }
        self.presented = true;
        self.events.push("presented".to_string());
        Ok(())
    }

    pub fn dismiss(&mut self) -> Result<(), SmallFrameworkError> {
        if !self.presented {
            return Err(SmallFrameworkError::InvalidState {
                what: "safari view not presented".to_string(),
            });
        }
        self.presented = false;
        self.events.push("dismissed".to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_dismiss_records_events_in_order() {
        let mut vc = SafariViewController::new("https://example.com").unwrap();
        assert!(!vc.is_presented());
        vc.present().unwrap();
        assert!(vc.is_presented());
        vc.dismiss().unwrap();
        assert!(!vc.is_presented());
        assert_eq!(vc.events(), &["presented", "dismissed"]);
    }

    #[test]
    fn double_present_and_dismiss_when_hidden_are_errors() {
        let mut vc = SafariViewController::new("https://example.com").unwrap();
        assert!(vc.dismiss().is_err());
        vc.present().unwrap();
        assert!(vc.present().is_err());
    }

    #[test]
    fn url_without_scheme_is_rejected() {
        assert!(SafariViewController::new("").is_err());
        assert!(SafariViewController::new("example.com").is_err());
        let vc = SafariViewController::with_reader("https://example.com", true).unwrap();
        assert!(vc.enters_reader_if_available());
        assert_eq!(vc.url(), "https://example.com");
    }
}
