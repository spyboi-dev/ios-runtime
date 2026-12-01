//! On-demand resources: tags of assets that ship outside the
//! .ipa and download when the app asks for them. This is the
//! bookkeeping side: which tags exist, which are downloaded, how
//! many bytes a download costs. The download itself is a mock:
//! requesting a tag marks it downloaded and adds its size to the
//! total, since there is no App Store to fetch from.

use std::collections::HashMap;

/// One on-demand resource tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrTag {
    /// Tag name, e.g. `level-1`.
    pub name: String,
    /// Bytes the tag's assets occupy.
    pub size_bytes: u64,
    /// Asset file names under the tag.
    pub files: Vec<String>,
}

impl OdrTag {
    pub fn new(name: &str, size_bytes: u64, files: Vec<String>) -> Self {
        Self {
            name: name.to_string(),
            size_bytes,
            files,
        }
    }
}

/// Errors from on-demand resource requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OdrError {
    /// No tag with this name is registered.
    UnknownTag(String),
}

impl std::fmt::Display for OdrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownTag(t) => write!(f, "unknown on-demand resource tag {t}"),
        }
    }
}

impl std::error::Error for OdrError {}

/// On-demand resource manager for one app.
#[derive(Debug, Default)]
pub struct OnDemandResourceManager {
    tags: HashMap<String, OdrTag>,
    downloaded: Vec<String>,
    downloaded_bytes: u64,
}

impl OnDemandResourceManager {
    pub fn new(tags: Vec<OdrTag>) -> Self {
        let mut map = HashMap::new();
        for tag in tags {
            map.insert(tag.name.clone(), tag);
        }
        Self {
            tags: map,
            downloaded: Vec::new(),
            downloaded_bytes: 0,
        }
    }

    pub fn tag(&self, name: &str) -> Option<&OdrTag> {
        self.tags.get(name)
    }

    pub fn tag_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.tags.keys().map(|s| s.as_str()).collect();
        names.sort_unstable();
        names
    }

    pub fn is_downloaded(&self, name: &str) -> bool {
        self.downloaded.iter().any(|t| t == name)
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.downloaded_bytes
    }

    pub fn downloaded_tags(&self) -> &[String] {
        &self.downloaded
    }

    /// Request tags. Unknown tags fail before anything is
    /// downloaded; already-downloaded tags are a no-op. Returns
    /// the tags newly downloaded.
    pub fn request_tags(&mut self, names: &[&str]) -> Result<Vec<String>, OdrError> {
        for name in names {
            if !self.tags.contains_key(*name) {
                return Err(OdrError::UnknownTag((*name).to_string()));
            }
        }
        let mut newly = Vec::new();
        for name in names {
            if !self.is_downloaded(name) {
                let tag = &self.tags[*name];
                self.downloaded_bytes += tag.size_bytes;
                self.downloaded.push((*name).to_string());
                newly.push((*name).to_string());
            }
        }
        Ok(newly)
    }

    /// Drop a downloaded tag, freeing its bytes.
    pub fn purge(&mut self, name: &str) -> bool {
        let Some(pos) = self.downloaded.iter().position(|t| t == name) else {
            return false;
        };
        self.downloaded.remove(pos);
        if let Some(tag) = self.tags.get(name) {
            self.downloaded_bytes = self.downloaded_bytes.saturating_sub(tag.size_bytes);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> OnDemandResourceManager {
        OnDemandResourceManager::new(vec![
            OdrTag::new("level-1", 1000, vec!["level1.dat".to_string()]),
            OdrTag::new("level-2", 2000, vec!["level2.dat".to_string()]),
            OdrTag::new("tutorial", 500, vec!["tutorial.mp4".to_string()]),
        ])
    }

    #[test]
    fn request_downloads_tags_once() {
        let mut m = manager();
        let newly = m.request_tags(&["level-1", "level-2"]).unwrap();
        assert_eq!(newly, vec!["level-1".to_string(), "level-2".to_string()]);
        assert_eq!(m.downloaded_bytes(), 3000);
        assert!(m.is_downloaded("level-1"));
        assert!(!m.is_downloaded("tutorial"));
        let again = m.request_tags(&["level-1"]).unwrap();
        assert!(again.is_empty());
        assert_eq!(m.downloaded_bytes(), 3000);
    }

    #[test]
    fn unknown_tag_fails_before_download() {
        let mut m = manager();
        let err = m.request_tags(&["level-1", "nope"]).unwrap_err();
        assert_eq!(err, OdrError::UnknownTag("nope".to_string()));
        assert_eq!(m.downloaded_bytes(), 0);
        assert!(!m.is_downloaded("level-1"));
    }

    #[test]
    fn purge_frees_bytes() {
        let mut m = manager();
        m.request_tags(&["level-1", "tutorial"]).unwrap();
        assert_eq!(m.downloaded_bytes(), 1500);
        assert!(m.purge("level-1"));
        assert_eq!(m.downloaded_bytes(), 500);
        assert!(!m.is_downloaded("level-1"));
        assert!(!m.purge("level-1"));
    }
}
