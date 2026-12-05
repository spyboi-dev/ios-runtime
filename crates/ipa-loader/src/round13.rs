//! IPA loader round 13: on-demand resource pack
//! validation and app clip invocation matching.
//!
//! Two bundle features decide what the installer fetches
//! and what the system launches. On-demand resources split
//! content into tagged asset packs: initial-install tags
//! ship inside the app, prefetched tags download with it,
//! and the rest wait for a runtime request; a pack whose
//! tag is never declared, an initial-install pack over
//! the size budget, or a manifest entry with no files
//! breaks install or strands content. App clips launch
//! from invocation URLs matched against the clip's
//! associated domains: the URL host must be an applinks
//! domain, the path must match a clip pattern, and the
//! invocation source (NFC tag, QR code, Safari banner,
//! Messages, Maps, App Library) decides which payload
//! the clip receives. This round validates both surfaces
//! from bundle facts alone.

use std::collections::BTreeSet;

/// One on-demand resource asset pack in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetPack13 {
    pub tag: String,
    pub bytes: u64,
    pub file_count: usize,
    /// Pack is inside the app bundle at install time.
    pub initial_install: bool,
    /// Pack downloads alongside the install.
    pub prefetched: bool,
}

/// The bundle's on-demand resource declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrManifest13 {
    pub declared_tags: BTreeSet<String>,
    pub packs: Vec<AssetPack13>,
    /// Total bytes allowed for initial-install packs.
    pub initial_budget_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OdrIssue13 {
    /// A pack carries a tag the bundle never declared.
    UndeclaredTag { tag: String },
    /// A declared tag has no pack.
    TagWithoutPack { tag: String },
    /// Two packs share one tag.
    DuplicateTag { tag: String },
    /// A pack with no files.
    EmptyPack { tag: String },
    /// Initial-install packs exceed the budget.
    InitialOverBudget { bytes: u64, budget: u64 },
    /// A pack marked both initial-install and prefetched:
    /// prefetched packs download, initial ones ship, and
    /// the combination is meaningless.
    InitialAndPrefetched { tag: String },
}

/// Validate an on-demand resource manifest, collecting
/// every issue rather than stopping at the first.
pub fn validate_odr13(manifest: &OdrManifest13) -> Vec<OdrIssue13> {
    let mut issues = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut initial_bytes: u64 = 0;
    for pack in &manifest.packs {
        if !seen.insert(pack.tag.as_str()) {
            issues.push(OdrIssue13::DuplicateTag { tag: pack.tag.clone() });
        }
        if !manifest.declared_tags.contains(&pack.tag) {
            issues.push(OdrIssue13::UndeclaredTag { tag: pack.tag.clone() });
        }
        if pack.file_count == 0 {
            issues.push(OdrIssue13::EmptyPack { tag: pack.tag.clone() });
        }
        if pack.initial_install && pack.prefetched {
            issues.push(OdrIssue13::InitialAndPrefetched { tag: pack.tag.clone() });
        }
        if pack.initial_install {
            initial_bytes += pack.bytes;
        }
    }
    for tag in &manifest.declared_tags {
        if !seen.contains(tag.as_str()) {
            issues.push(OdrIssue13::TagWithoutPack { tag: tag.clone() });
        }
    }
    if initial_bytes > manifest.initial_budget_bytes {
        issues.push(OdrIssue13::InitialOverBudget {
            bytes: initial_bytes,
            budget: manifest.initial_budget_bytes,
        });
    }
    issues
}

/// What the installer fetches before first launch: the
/// initial-install packs ship in the bundle, prefetched
/// packs download with it. Returns (shipped bytes,
/// downloaded bytes, deferred pack count).
pub fn install_fetch_plan13(manifest: &OdrManifest13) -> (u64, u64, usize) {
    let mut shipped = 0u64;
    let mut downloaded = 0u64;
    let mut deferred = 0usize;
    for pack in &manifest.packs {
        if pack.initial_install {
            shipped += pack.bytes;
        } else if pack.prefetched {
            downloaded += pack.bytes;
        } else {
            deferred += 1;
        }
    }
    (shipped, downloaded, deferred)
}

/// Where an app clip invocation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipSource13 {
    NfcTag,
    QrCode,
    SafariBanner,
    Messages,
    Maps,
    AppLibrary,
    Notification,
}

/// A clip's invocation configuration: associated applinks
/// domains and the path patterns that launch the clip.
/// Patterns are path prefixes; `*` matches one segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipConfig13 {
    pub domains: Vec<String>,
    pub path_patterns: Vec<String>,
    /// Sources the clip accepts; empty accepts all.
    pub accepted_sources: Vec<ClipSource13>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipVerdict13 {
    Launch { pattern: String },
    /// Host is not an associated domain.
    ForeignDomain,
    /// No path pattern matched.
    NoPatternMatch,
    /// The clip does not accept this invocation source.
    SourceRefused,
    /// The URL is not https, which clips require.
    NotHttps,
}

fn path_matches13(pattern: &str, path: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let a: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if p.len() > a.len() {
        return false;
    }
    p.iter().zip(a.iter()).all(|(want, got)| *want == "*" || want == got)
}

/// Match an invocation URL against a clip configuration.
/// `url` is (scheme, host, path) as parsed by the caller.
pub fn match_clip_invocation13(
    config: &ClipConfig13,
    scheme: &str,
    host: &str,
    path: &str,
    source: ClipSource13,
) -> ClipVerdict13 {
    if scheme != "https" {
        return ClipVerdict13::NotHttps;
    }
    let host_ok = config.domains.iter().any(|d| {
        host == d || host.strip_suffix(d).map(|pre| pre.ends_with('.')).unwrap_or(false)
    });
    if !host_ok {
        return ClipVerdict13::ForeignDomain;
    }
    if !config.accepted_sources.is_empty() && !config.accepted_sources.contains(&source) {
        return ClipVerdict13::SourceRefused;
    }
    for pattern in &config.path_patterns {
        if path_matches13(pattern, path) {
            return ClipVerdict13::Launch { pattern: pattern.clone() };
        }
    }
    ClipVerdict13::NoPatternMatch
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> OdrManifest13 {
        OdrManifest13 {
            declared_tags: ["level1".to_string(), "level2".to_string(), "music".to_string()]
                .into_iter()
                .collect(),
            packs: vec![
                AssetPack13 { tag: "level1".into(), bytes: 40_000_000, file_count: 12, initial_install: true, prefetched: false },
                AssetPack13 { tag: "level2".into(), bytes: 60_000_000, file_count: 9, initial_install: false, prefetched: true },
                AssetPack13 { tag: "music".into(), bytes: 20_000_000, file_count: 4, initial_install: false, prefetched: false },
            ],
            initial_budget_bytes: 200_000_000,
        }
    }

    #[test]
    fn clean_manifest_validates() {
        assert!(validate_odr13(&manifest()).is_empty());
    }

    #[test]
    fn fetch_plan_splits_shipped_downloaded_deferred() {
        assert_eq!(install_fetch_plan13(&manifest()), (40_000_000, 60_000_000, 1));
    }

    #[test]
    fn undeclared_and_missing_tags_are_both_reported() {
        let mut m = manifest();
        m.packs[0].tag = "level0".into();
        let issues = validate_odr13(&m);
        assert!(issues.contains(&OdrIssue13::UndeclaredTag { tag: "level0".into() }));
        assert!(issues.contains(&OdrIssue13::TagWithoutPack { tag: "level1".into() }));
    }

    #[test]
    fn duplicate_empty_and_double_marked_packs_are_reported() {
        let mut m = manifest();
        m.packs.push(AssetPack13 { tag: "music".into(), bytes: 1, file_count: 0, initial_install: true, prefetched: true });
        let issues = validate_odr13(&m);
        assert!(issues.contains(&OdrIssue13::DuplicateTag { tag: "music".into() }));
        assert!(issues.contains(&OdrIssue13::EmptyPack { tag: "music".into() }));
        assert!(issues.contains(&OdrIssue13::InitialAndPrefetched { tag: "music".into() }));
    }

    #[test]
    fn initial_packs_over_budget_are_reported_with_totals() {
        let mut m = manifest();
        m.initial_budget_bytes = 30_000_000;
        assert_eq!(
            validate_odr13(&m),
            vec![OdrIssue13::InitialOverBudget { bytes: 40_000_000, budget: 30_000_000 }]
        );
    }

    fn clip() -> ClipConfig13 {
        ClipConfig13 {
            domains: vec!["example.com".into()],
            path_patterns: vec!["/clip".into(), "/store/*/item".into()],
            accepted_sources: vec![ClipSource13::QrCode, ClipSource13::NfcTag],
        }
    }

    #[test]
    fn clip_launches_on_matching_domain_and_path() {
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "example.com", "/clip", ClipSource13::QrCode),
            ClipVerdict13::Launch { pattern: "/clip".into() }
        );
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "shop.example.com", "/store/42/item", ClipSource13::NfcTag),
            ClipVerdict13::Launch { pattern: "/store/*/item".into() }
        );
    }

    #[test]
    fn clip_refuses_foreign_domains_and_lookalikes() {
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "other.com", "/clip", ClipSource13::QrCode),
            ClipVerdict13::ForeignDomain
        );
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "notexample.com", "/clip", ClipSource13::QrCode),
            ClipVerdict13::ForeignDomain
        );
    }

    #[test]
    fn clip_refuses_http_and_unaccepted_sources() {
        assert_eq!(
            match_clip_invocation13(&clip(), "http", "example.com", "/clip", ClipSource13::QrCode),
            ClipVerdict13::NotHttps
        );
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "example.com", "/clip", ClipSource13::Maps),
            ClipVerdict13::SourceRefused
        );
    }

    #[test]
    fn clip_path_patterns_are_prefixes_with_single_segment_wildcards() {
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "example.com", "/clip/extra", ClipSource13::QrCode),
            ClipVerdict13::Launch { pattern: "/clip".into() }
        );
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "example.com", "/store/42/43/item", ClipSource13::QrCode),
            ClipVerdict13::NoPatternMatch
        );
        assert_eq!(
            match_clip_invocation13(&clip(), "https", "example.com", "/about", ClipSource13::QrCode),
            ClipVerdict13::NoPatternMatch
        );
    }

    #[test]
    fn empty_source_list_accepts_every_source() {
        let mut c = clip();
        c.accepted_sources.clear();
        assert_eq!(
            match_clip_invocation13(&c, "https", "example.com", "/clip", ClipSource13::Notification),
            ClipVerdict13::Launch { pattern: "/clip".into() }
        );
    }
}
