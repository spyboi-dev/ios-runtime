//! App Clips: the light part of an app that opens from a URL
//! without a full install. An invocation URL names the clip
//! experience; the manager checks the URL against the app's
//! associated domains, then hands back the registered experience
//! for that URL. No download happens here: experiences are
//! registered up front, the way a built clip would be bundled.

use crate::EnvError;

/// One clip experience: what the clip shows for its URLs.
#[derive(Debug, Clone)]
pub struct AppClipExperience {
    /// Experience identifier from the clip's configuration.
    pub id: String,
    pub title: String,
    pub subtitle: String,
    /// Items the clip offers, e.g. menu entries or actions.
    pub items: Vec<String>,
}

impl AppClipExperience {
    pub fn new(id: &str, title: &str, subtitle: &str, items: Vec<String>) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            items,
        }
    }
}

/// A recorded invocation: the URL that opened the clip and the
/// experience it resolved to.
#[derive(Debug, Clone)]
pub struct AppClipInvocation {
    pub url: String,
    pub experience_id: String,
}

/// Manager for one app's clip experiences.
#[derive(Debug, Default)]
pub struct AppClipManager {
    /// Associated domains the clip may open from, e.g.
    /// `example.com`. An invocation URL whose host is not in
    /// this list is refused.
    associated_domains: Vec<String>,
    experiences: Vec<AppClipExperience>,
    /// URL prefixes each experience answers for, in the same
    /// order as `experiences`.
    prefixes: Vec<String>,
    invocations: Vec<AppClipInvocation>,
}

impl AppClipManager {
    pub fn new(associated_domains: Vec<String>) -> Self {
        Self {
            associated_domains,
            experiences: Vec::new(),
            prefixes: Vec::new(),
            invocations: Vec::new(),
        }
    }

    /// Register an experience for URLs starting with `prefix`.
    pub fn register(&mut self, prefix: &str, experience: AppClipExperience) {
        self.prefixes.push(prefix.to_string());
        self.experiences.push(experience);
    }

    pub fn invocations(&self) -> &[AppClipInvocation] {
        &self.invocations
    }

    /// Invoke the clip from a URL. The URL must be https, its
    /// host must be an associated domain, and a registered
    /// experience must match its prefix. Returns the experience.
    pub fn invoke(&mut self, url: &str) -> Result<&AppClipExperience, EnvError> {
        let rest = url
            .strip_prefix("https://")
            .ok_or_else(|| EnvError::BadUrl(url.to_string()))?;
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !self.associated_domains.iter().any(|d| d == host) {
            return Err(EnvError::InvalidState(format!(
                "host {host} is not an associated domain"
            )));
        }
        let Some(index) = self
            .prefixes
            .iter()
            .position(|p| url.starts_with(p.as_str()))
        else {
            return Err(EnvError::InvalidState(format!(
                "no clip experience for {url}"
            )));
        };
        let experience_id = self.experiences[index].id.clone();
        self.invocations.push(AppClipInvocation {
            url: url.to_string(),
            experience_id,
        });
        Ok(&self.experiences[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> AppClipManager {
        let mut m = AppClipManager::new(vec!["example.com".to_string()]);
        m.register(
            "https://example.com/clip/menu",
            AppClipExperience::new(
                "menu-clip",
                "Order ahead",
                "Skip the line",
                (0..21).map(|i| format!("item-{i}")).collect(),
            ),
        );
        m
    }

    #[test]
    fn invoke_returns_registered_experience() {
        let mut m = manager();
        let exp = m.invoke("https://example.com/clip/menu?table=4").unwrap();
        assert_eq!(exp.id, "menu-clip");
        assert_eq!(exp.items.len(), 21);
        assert_eq!(m.invocations().len(), 1);
        assert_eq!(m.invocations()[0].experience_id, "menu-clip");
    }

    #[test]
    fn invoke_refuses_other_hosts() {
        let mut m = manager();
        assert!(m.invoke("https://other.com/clip/menu").is_err());
        assert!(m.invocations().is_empty());
    }

    #[test]
    fn invoke_refuses_http_and_unmatched_prefix() {
        let mut m = manager();
        assert!(m.invoke("http://example.com/clip/menu").is_err());
        assert!(m.invoke("https://example.com/clip/other").is_err());
        assert!(m.invocations().is_empty());
    }
}
