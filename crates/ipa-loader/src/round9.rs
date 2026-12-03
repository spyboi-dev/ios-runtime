//! IPA loader round 9: on-demand resource access sessions
//! and provisioning-profile entitlement grants.
//!
//! The ODR layer so far (`odr::OnDemandResourceManager`)
//! downloads named tags flatly. This round models the
//! request side the way `NSBundleResourceRequest` behaves:
//! tags form a dependency graph, a request downloads the
//! dependency closure in dependency-first order, a
//! conditional request only succeeds when the closure is
//! already local, begun accesses hold refcounts that
//! protect their tags from storage-pressure purges, and
//! purges reclaim low-preservation, least-recently-used
//! tags first. Dependencies and preservation are
//! caller-supplied metadata (`OdrTagMeta9`); nothing here
//! invents `OnDemandResources.plist` keys. The manifest
//! parser is stricter than `read_odr_tags`: a missing,
//! mistyped, or negative size and a missing or mistyped
//! file list are issues that skip the tag, not silent
//! zero defaults.
//!
//! The profile half builds on round 5's
//! `ProvisioningProfile5` and round 6's CMS validation:
//! the profile's entitlements are normalized into typed
//! grants (application identifier against the profile's
//! `TeamIdentifier`, app groups, keychain groups with
//! `$(AppIdentifierPrefix)` expanded, associated domains
//! parsed by service and host, push environment, iCloud
//! containers and services) with every other boolean,
//! string, and array entitlement preserved in typed
//! buckets. Query helpers answer whether the profile
//! allows an app group, a keychain group, or an
//! associated domain, wildcards included.
//! `embedded_profile_report9` ties it together over an
//! archive's `embedded.mobileprovision`.

use crate::odr::OdrTag;
use crate::round4::app_group_id_is_valid;
use crate::round5::{parse_provisioning5, ProvisioningProfile5};
use crate::round6::{validate_profile_cms6, CmsVerdict6};
use crate::{IpaArchive, IpaError};
use app_environment::plist::{parse_plist_dict, PlistValue};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// On-demand resources: catalog metadata and audit
// ---------------------------------------------------------------------

/// How strongly the system should keep a downloaded tag
/// under storage pressure. Caller-supplied; the manifest
/// format carries no such field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Preservation9 {
    Low,
    Normal,
    /// Never selected for purge.
    High,
}

impl Default for Preservation9 {
    fn default() -> Self {
        Self::Normal
    }
}

/// One catalog entry: a tag plus the request metadata the
/// manifest does not carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrTagMeta9 {
    pub name: String,
    pub size_bytes: u64,
    pub files: Vec<String>,
    /// Tags that must be local before this tag is usable.
    pub dependencies: Vec<String>,
    pub preservation: Preservation9,
}

impl OdrTagMeta9 {
    pub fn new9(name: &str, size_bytes: u64, files: Vec<String>) -> Self {
        Self {
            name: name.to_string(),
            size_bytes,
            files,
            dependencies: Vec::new(),
            preservation: Preservation9::Normal,
        }
    }

    /// Lift a manifest tag into a catalog entry with no
    /// dependencies and normal preservation.
    pub fn from_tag9(tag: &OdrTag) -> Self {
        Self::new9(&tag.name, tag.size_bytes, tag.files.clone())
    }

    pub fn with_dependencies9(mut self, dependencies: Vec<String>) -> Self {
        self.dependencies = dependencies;
        self
    }

    pub fn with_preservation9(mut self, preservation: Preservation9) -> Self {
        self.preservation = preservation;
        self
    }

    pub fn to_tag9(&self) -> OdrTag {
        OdrTag::new(&self.name, self.size_bytes, self.files.clone())
    }
}

/// Whether one manifest file path is safe to resolve
/// inside the app bundle: relative, no parent escapes, no
/// empty components, no backslash separators.
pub fn odr_path_is_safe9(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return false;
    }
    path.split('/')
        .all(|component| !component.is_empty() && component != "..")
}

/// One problem found in an ODR catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OdrCatalogIssue9 {
    /// The same tag name appears more than once.
    DuplicateTag { tag: String },
    /// A tag name is empty or all whitespace.
    EmptyTagName { index: usize },
    /// A file is claimed by two tags (or twice by one).
    DuplicateFile {
        file: String,
        first_tag: String,
        second_tag: String,
    },
    /// A tag lists no files.
    NoFiles { tag: String },
    /// A file path is absolute, escapes the bundle, or is
    /// otherwise unsafe to resolve.
    UnsafeFilePath { tag: String, file: String },
    /// A dependency names no catalog tag.
    UnknownDependency { tag: String, dependency: String },
    /// A tag depends on itself.
    SelfDependency { tag: String },
    /// A dependency is listed twice for one tag.
    DuplicateDependency { tag: String, dependency: String },
    /// A file is absent from the archive sizes supplied.
    MissingFile { tag: String, file: String },
    /// The archive's file sizes for a tag do not add up to
    /// its declared size. Reported only when every file
    /// of the tag is present and safe, so the sum is
    /// sound.
    SizeMismatch {
        tag: String,
        declared_bytes: u64,
        actual_bytes: u64,
    },
}

/// The catalog audit verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrCatalogReport9 {
    pub tag_count: usize,
    pub unique_file_count: usize,
    /// Sum of declared sizes over all entries.
    pub total_bytes: u64,
    pub issues: Vec<OdrCatalogIssue9>,
}

impl OdrCatalogReport9 {
    pub fn is_clean9(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Audit a catalog. `archive_sizes`, when supplied, maps
/// bundle-relative file paths to byte sizes and enables
/// the missing-file and size-mismatch checks; without it
/// only structural checks run.
pub fn audit_odr_catalog9(
    entries: &[OdrTagMeta9],
    archive_sizes: Option<&HashMap<String, u64>>,
) -> OdrCatalogReport9 {
    let mut issues = Vec::new();
    let names: HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let mut seen_tags: HashSet<&str> = HashSet::new();
    let mut file_owner: HashMap<&str, &str> = HashMap::new();
    let mut total_bytes: u64 = 0;

    for (index, entry) in entries.iter().enumerate() {
        total_bytes = total_bytes.saturating_add(entry.size_bytes);
        if entry.name.trim().is_empty() {
            issues.push(OdrCatalogIssue9::EmptyTagName { index });
        }
        if !seen_tags.insert(entry.name.as_str()) {
            issues.push(OdrCatalogIssue9::DuplicateTag {
                tag: entry.name.clone(),
            });
        }
        if entry.files.is_empty() {
            issues.push(OdrCatalogIssue9::NoFiles {
                tag: entry.name.clone(),
            });
        }
        let mut size_checkable = archive_sizes.is_some();
        let mut actual_bytes: u64 = 0;
        for file in &entry.files {
            if let Some(first) = file_owner.get(file.as_str()) {
                issues.push(OdrCatalogIssue9::DuplicateFile {
                    file: file.clone(),
                    first_tag: (*first).to_string(),
                    second_tag: entry.name.clone(),
                });
            } else {
                file_owner.insert(file.as_str(), entry.name.as_str());
            }
            if !odr_path_is_safe9(file) {
                issues.push(OdrCatalogIssue9::UnsafeFilePath {
                    tag: entry.name.clone(),
                    file: file.clone(),
                });
                size_checkable = false;
                continue;
            }
            if let Some(sizes) = archive_sizes {
                match sizes.get(file.as_str()) {
                    Some(size) => actual_bytes = actual_bytes.saturating_add(*size),
                    None => {
                        issues.push(OdrCatalogIssue9::MissingFile {
                            tag: entry.name.clone(),
                            file: file.clone(),
                        });
                        size_checkable = false;
                    }
                }
            }
        }
        if size_checkable && actual_bytes != entry.size_bytes {
            issues.push(OdrCatalogIssue9::SizeMismatch {
                tag: entry.name.clone(),
                declared_bytes: entry.size_bytes,
                actual_bytes,
            });
        }
        let mut seen_deps: HashSet<&str> = HashSet::new();
        for dep in &entry.dependencies {
            if dep == &entry.name {
                issues.push(OdrCatalogIssue9::SelfDependency {
                    tag: entry.name.clone(),
                });
            } else if !names.contains(dep.as_str()) {
                issues.push(OdrCatalogIssue9::UnknownDependency {
                    tag: entry.name.clone(),
                    dependency: dep.clone(),
                });
            }
            if !seen_deps.insert(dep.as_str()) {
                issues.push(OdrCatalogIssue9::DuplicateDependency {
                    tag: entry.name.clone(),
                    dependency: dep.clone(),
                });
            }
        }
    }

    OdrCatalogReport9 {
        tag_count: entries.len(),
        unique_file_count: file_owner.len(),
        total_bytes,
        issues,
    }
}

/// Bundle-relative file sizes from an opened archive, for
/// `audit_odr_catalog9`. `app_dir` is the `.app` zip path
/// with or without a trailing slash; keys are paths
/// relative to it.
pub fn archive_file_sizes9(archive: &IpaArchive, app_dir: &str) -> HashMap<String, u64> {
    let prefix = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let mut sizes = HashMap::new();
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() || rest.ends_with('/') {
            continue;
        }
        if let Some(entry) = archive.entry(name) {
            sizes.insert(rest.to_string(), u64::from(entry.size));
        }
    }
    sizes
}

// ---------------------------------------------------------------------
// On-demand resources: strict manifest parsing
// ---------------------------------------------------------------------

/// One problem found in an `OnDemandResources.plist`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OdrManifestIssue9 {
    /// A tag key appears twice; the first wins.
    DuplicateTagKey { tag: String },
    /// The tag's value is not a dict.
    TagNotDict { tag: String },
    /// The tag dict has no `size`.
    MissingSize { tag: String },
    /// `size` is not an integer.
    SizeNotInteger { tag: String },
    /// `size` is negative.
    NegativeSize { tag: String, size: i64 },
    /// The tag dict has no `files`.
    MissingFiles { tag: String },
    /// `files` is not an array.
    FilesNotArray { tag: String },
    /// A `files` entry is not a string; it is skipped.
    FileNotString { tag: String, index: usize },
    /// A key other than `size`/`files` in a tag dict.
    UnknownKey { tag: String, key: String },
}

/// The strict manifest verdict: the tags that parsed
/// soundly, plus every issue. A tag with a missing,
/// mistyped, or negative size, or a missing or mistyped
/// file list, is skipped rather than defaulted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrManifestReport9 {
    pub tags: Vec<OdrTag>,
    pub issues: Vec<OdrManifestIssue9>,
}

impl OdrManifestReport9 {
    pub fn is_clean9(&self) -> bool {
        self.issues.is_empty()
    }

    /// The parsed tags as catalog entries (no
    /// dependencies, normal preservation).
    pub fn catalog9(&self) -> Vec<OdrTagMeta9> {
        self.tags.iter().map(OdrTagMeta9::from_tag9).collect()
    }
}

/// Parse `OnDemandResources.plist` text strictly: each
/// tag maps to a dict with an integer `size` and a string
/// array `files`.
pub fn parse_odr_manifest9(text: &str) -> Result<OdrManifestReport9, IpaError> {
    let dict = parse_plist_dict(text).map_err(|e| IpaError::InvalidPlist(e.to_string()))?;
    let mut tags = Vec::new();
    let mut issues = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for (tag, value) in &dict {
        if !seen.insert(tag.as_str()) {
            issues.push(OdrManifestIssue9::DuplicateTagKey { tag: tag.clone() });
            continue;
        }
        let PlistValue::Dict(fields) = value else {
            issues.push(OdrManifestIssue9::TagNotDict { tag: tag.clone() });
            continue;
        };
        for (key, _) in fields {
            if key != "size" && key != "files" {
                issues.push(OdrManifestIssue9::UnknownKey {
                    tag: tag.clone(),
                    key: key.clone(),
                });
            }
        }
        let size = match value.dict_get("size") {
            None => {
                issues.push(OdrManifestIssue9::MissingSize { tag: tag.clone() });
                continue;
            }
            Some(PlistValue::Integer(i)) if *i < 0 => {
                issues.push(OdrManifestIssue9::NegativeSize {
                    tag: tag.clone(),
                    size: *i,
                });
                continue;
            }
            Some(PlistValue::Integer(i)) => *i as u64,
            Some(_) => {
                issues.push(OdrManifestIssue9::SizeNotInteger { tag: tag.clone() });
                continue;
            }
        };
        let files = match value.dict_get("files") {
            None => {
                issues.push(OdrManifestIssue9::MissingFiles { tag: tag.clone() });
                continue;
            }
            Some(PlistValue::Array(items)) => {
                let mut files = Vec::new();
                for (index, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(s) => files.push(s.to_string()),
                        None => issues.push(OdrManifestIssue9::FileNotString {
                            tag: tag.clone(),
                            index,
                        }),
                    }
                }
                files
            }
            Some(_) => {
                issues.push(OdrManifestIssue9::FilesNotArray { tag: tag.clone() });
                continue;
            }
        };
        tags.push(OdrTag::new(tag, size, files));
    }
    Ok(OdrManifestReport9 { tags, issues })
}

/// Read and strictly parse `OnDemandResources.plist` from
/// an archive; `None` when the bundle carries none.
pub fn read_odr_manifest9(
    archive: &IpaArchive,
    app_dir: &str,
) -> Result<Option<OdrManifestReport9>, IpaError> {
    let prefix = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    match archive.read(&format!("{prefix}OnDemandResources.plist"))? {
        Some(bytes) => Ok(Some(parse_odr_manifest9(&String::from_utf8_lossy(&bytes))?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------
// On-demand resources: access planning and sessions
// ---------------------------------------------------------------------

/// Why an access request cannot be planned or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OdrAccessError9 {
    /// The catalog names one tag twice, so planning over
    /// it would be ambiguous.
    DuplicateTag { tag: String },
    /// A requested tag is not in the catalog.
    UnknownTag { tag: String },
    /// A dependency names no catalog tag.
    MissingDependency { tag: String, dependency: String },
    /// The dependency graph cycles; `path` is the cycle
    /// with its entry point repeated at the end.
    DependencyCycle { path: Vec<String> },
    /// `end_access9` for a tag no begun access holds.
    EndAccessWithoutBegin { tag: String },
}

impl std::fmt::Display for OdrAccessError9 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateTag { tag } => write!(f, "duplicate on-demand tag {tag}"),
            Self::UnknownTag { tag } => write!(f, "unknown on-demand tag {tag}"),
            Self::MissingDependency { tag, dependency } => {
                write!(f, "tag {tag} depends on unknown tag {dependency}")
            }
            Self::DependencyCycle { path } => {
                write!(f, "on-demand dependency cycle: {}", path.join(" -> "))
            }
            Self::EndAccessWithoutBegin { tag } => {
                write!(f, "end access for tag {tag} with no begun access")
            }
        }
    }
}

impl std::error::Error for OdrAccessError9 {}

/// Byte progress of one access plan before any download.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OdrProgress9 {
    pub total_bytes: u64,
    pub local_bytes: u64,
    pub download_bytes: u64,
    /// `local / total`, 1.0 for an empty plan.
    pub fraction_complete: f64,
}

/// One planned access: the dependency closure of the
/// requested tags in dependency-first order, split into
/// what is already local and what must download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrAccessPlan9 {
    /// The requested tags, deduplicated, in request order.
    pub requested: Vec<String>,
    /// The full closure, dependencies first.
    pub order: Vec<String>,
    /// Closure tags not yet downloaded, in closure order.
    pub to_download: Vec<String>,
    /// Closure tags already downloaded, in closure order.
    pub already_local: Vec<String>,
    pub total_bytes: u64,
    pub download_bytes: u64,
    pub local_bytes: u64,
}

impl OdrAccessPlan9 {
    pub fn is_fully_local9(&self) -> bool {
        self.to_download.is_empty()
    }

    pub fn progress9(&self) -> OdrProgress9 {
        OdrProgress9 {
            total_bytes: self.total_bytes,
            local_bytes: self.local_bytes,
            download_bytes: self.download_bytes,
            fraction_complete: if self.total_bytes == 0 {
                1.0
            } else {
                self.local_bytes as f64 / self.total_bytes as f64
            },
        }
    }
}

fn catalog_map9<'a>(
    entries: &'a [OdrTagMeta9],
) -> Result<HashMap<&'a str, &'a OdrTagMeta9>, OdrAccessError9> {
    let mut map = HashMap::new();
    for entry in entries {
        if map.insert(entry.name.as_str(), entry).is_some() {
            return Err(OdrAccessError9::DuplicateTag {
                tag: entry.name.clone(),
            });
        }
    }
    Ok(map)
}

fn visit_tag9(
    map: &HashMap<&str, &OdrTagMeta9>,
    name: &str,
    required_by: Option<&str>,
    done: &mut HashSet<String>,
    path: &mut Vec<String>,
    order: &mut Vec<String>,
) -> Result<(), OdrAccessError9> {
    if done.contains(name) {
        return Ok(());
    }
    if let Some(at) = path.iter().position(|p| p == name) {
        let mut cycle: Vec<String> = path[at..].to_vec();
        cycle.push(name.to_string());
        return Err(OdrAccessError9::DependencyCycle { path: cycle });
    }
    let entry = map.get(name).ok_or_else(|| match required_by {
        Some(parent) => OdrAccessError9::MissingDependency {
            tag: parent.to_string(),
            dependency: name.to_string(),
        },
        None => OdrAccessError9::UnknownTag {
            tag: name.to_string(),
        },
    })?;
    path.push(name.to_string());
    for dep in &entry.dependencies {
        visit_tag9(map, dep, Some(name), done, path, order)?;
    }
    path.pop();
    done.insert(name.to_string());
    order.push(name.to_string());
    Ok(())
}

/// Plan one access over a catalog: the requested tags'
/// dependency closure in dependency-first order, with
/// already-downloaded tags excluded from the download
/// list. Unknown tags, missing dependencies, and cycles
/// refuse the whole plan.
pub fn plan_odr_access9(
    entries: &[OdrTagMeta9],
    requested: &[&str],
    downloaded: &HashSet<String>,
) -> Result<OdrAccessPlan9, OdrAccessError9> {
    let map = catalog_map9(entries)?;
    let mut requested_dedup: Vec<String> = Vec::new();
    for name in requested {
        if !requested_dedup.iter().any(|r| r == name) {
            requested_dedup.push((*name).to_string());
        }
    }
    let mut done: HashSet<String> = HashSet::new();
    let mut path: Vec<String> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    for name in &requested_dedup {
        visit_tag9(&map, name, None, &mut done, &mut path, &mut order)?;
    }
    let mut to_download = Vec::new();
    let mut already_local = Vec::new();
    let (mut total_bytes, mut download_bytes, mut local_bytes) = (0u64, 0u64, 0u64);
    for name in &order {
        let size = map[name.as_str()].size_bytes;
        total_bytes = total_bytes.saturating_add(size);
        if downloaded.contains(name) {
            already_local.push(name.clone());
            local_bytes = local_bytes.saturating_add(size);
        } else {
            to_download.push(name.clone());
            download_bytes = download_bytes.saturating_add(size);
        }
    }
    Ok(OdrAccessPlan9 {
        requested: requested_dedup,
        order,
        to_download,
        already_local,
        total_bytes,
        download_bytes,
        local_bytes,
    })
}

/// One storage-pressure purge selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrPurgePlan9 {
    /// Tags to purge, in purge order (low preservation
    /// first, then least recently used, then largest).
    pub purge: Vec<String>,
    /// Bytes the selection frees.
    pub freed_bytes: u64,
    pub requested_bytes: u64,
    /// Bytes still short after purging every candidate.
    pub shortfall_bytes: u64,
    /// Downloaded tags protected from purge (in use or
    /// high preservation), sorted by name.
    pub protected: Vec<String>,
}

impl OdrPurgePlan9 {
    pub fn is_satisfied9(&self) -> bool {
        self.shortfall_bytes == 0
    }
}

/// A stateful ODR access session over one catalog.
/// Downloads complete instantly (there is no App Store to
/// fetch from), but ordering, refcounts, conditional
/// access, and purge protection behave as the real
/// request lifecycle does.
#[derive(Debug, Clone)]
pub struct OdrSession9 {
    entries: Vec<OdrTagMeta9>,
    downloaded: HashSet<String>,
    refcounts: HashMap<String, usize>,
    last_used: HashMap<String, u64>,
    clock: u64,
}

impl OdrSession9 {
    /// Open a session over a catalog. Duplicate tag names
    /// refuse construction; unknown dependencies only
    /// refuse the requests that reach them.
    pub fn new9(entries: Vec<OdrTagMeta9>) -> Result<Self, OdrAccessError9> {
        catalog_map9(&entries)?;
        Ok(Self {
            entries,
            downloaded: HashSet::new(),
            refcounts: HashMap::new(),
            last_used: HashMap::new(),
            clock: 0,
        })
    }

    fn entry9(&self, name: &str) -> Option<&OdrTagMeta9> {
        self.entries.iter().find(|e| e.name == name)
    }

    fn touch9(&mut self, name: &str) {
        self.clock += 1;
        self.last_used.insert(name.to_string(), self.clock);
    }

    /// Mark tags downloaded without an access (for
    /// example, resources bundled at install). Returns
    /// the tags newly marked.
    pub fn mark_downloaded9(&mut self, tags: &[&str]) -> Result<Vec<String>, OdrAccessError9> {
        for name in tags {
            if self.entry9(name).is_none() {
                return Err(OdrAccessError9::UnknownTag {
                    tag: (*name).to_string(),
                });
            }
        }
        let mut newly = Vec::new();
        for name in tags {
            if self.downloaded.insert((*name).to_string()) {
                newly.push((*name).to_string());
            }
            self.touch9(name);
        }
        Ok(newly)
    }

    /// Begin accessing tags: plan the closure, download
    /// what is missing, and hold a refcount on every tag
    /// in the closure until `end_access9`. Returns the
    /// pre-download plan.
    pub fn begin_access9(&mut self, tags: &[&str]) -> Result<OdrAccessPlan9, OdrAccessError9> {
        let plan = plan_odr_access9(&self.entries, tags, &self.downloaded)?;
        for name in &plan.order {
            self.downloaded.insert(name.clone());
            *self.refcounts.entry(name.clone()).or_insert(0) += 1;
            self.touch9(name);
        }
        Ok(plan)
    }

    /// Conditional access, the `conditionallyBegin`
    /// shape: succeeds only when the whole closure is
    /// already local. When anything would need a
    /// download, returns `None` and changes nothing.
    pub fn conditional_begin_access9(
        &mut self,
        tags: &[&str],
    ) -> Result<Option<OdrAccessPlan9>, OdrAccessError9> {
        let plan = plan_odr_access9(&self.entries, tags, &self.downloaded)?;
        if !plan.is_fully_local9() {
            return Ok(None);
        }
        for name in &plan.order {
            *self.refcounts.entry(name.clone()).or_insert(0) += 1;
            self.touch9(name);
        }
        Ok(Some(plan))
    }

    /// End an access begun with the same tags: every tag
    /// in the closure must hold a refcount, or the whole
    /// end is refused and nothing changes.
    pub fn end_access9(&mut self, tags: &[&str]) -> Result<(), OdrAccessError9> {
        let plan = plan_odr_access9(&self.entries, tags, &self.downloaded)?;
        for name in &plan.order {
            if self.refcount9(name) == 0 {
                return Err(OdrAccessError9::EndAccessWithoutBegin {
                    tag: name.clone(),
                });
            }
        }
        for name in &plan.order {
            if let Some(count) = self.refcounts.get_mut(name) {
                *count -= 1;
            }
        }
        Ok(())
    }

    pub fn is_local9(&self, tag: &str) -> bool {
        self.downloaded.contains(tag)
    }

    pub fn refcount9(&self, tag: &str) -> usize {
        self.refcounts.get(tag).copied().unwrap_or(0)
    }

    pub fn in_use9(&self, tag: &str) -> bool {
        self.refcount9(tag) > 0
    }

    /// Downloaded tags, sorted by name.
    pub fn downloaded_tags9(&self) -> Vec<String> {
        let mut tags: Vec<String> = self.downloaded.iter().cloned().collect();
        tags.sort();
        tags
    }

    pub fn downloaded_bytes9(&self) -> u64 {
        self.downloaded
            .iter()
            .filter_map(|name| self.entry9(name))
            .fold(0u64, |acc, e| acc.saturating_add(e.size_bytes))
    }

    /// Current progress of a plan against this session's
    /// downloaded set.
    pub fn plan_progress9(&self, plan: &OdrAccessPlan9) -> OdrProgress9 {
        let local_bytes: u64 = plan
            .order
            .iter()
            .filter(|name| self.downloaded.contains(*name))
            .filter_map(|name| self.entry9(name))
            .fold(0u64, |acc, e| acc.saturating_add(e.size_bytes));
        OdrProgress9 {
            total_bytes: plan.total_bytes,
            local_bytes,
            download_bytes: plan.total_bytes.saturating_sub(local_bytes),
            fraction_complete: if plan.total_bytes == 0 {
                1.0
            } else {
                local_bytes as f64 / plan.total_bytes as f64
            },
        }
    }

    /// Select tags to purge to free `bytes_to_free`:
    /// downloaded tags that are not in use and not
    /// high-preservation, lowest preservation first, then
    /// least recently used, then largest, then name.
    pub fn plan_purge9(&self, bytes_to_free: u64) -> OdrPurgePlan9 {
        let mut candidates: Vec<&OdrTagMeta9> = Vec::new();
        let mut protected: Vec<String> = Vec::new();
        for name in &self.downloaded {
            let Some(entry) = self.entry9(name) else {
                continue;
            };
            if self.in_use9(name) || entry.preservation == Preservation9::High {
                protected.push(name.clone());
            } else {
                candidates.push(entry);
            }
        }
        protected.sort();
        candidates.sort_by(|a, b| {
            a.preservation
                .cmp(&b.preservation)
                .then_with(|| {
                    self.last_used
                        .get(&a.name)
                        .copied()
                        .unwrap_or(0)
                        .cmp(&self.last_used.get(&b.name).copied().unwrap_or(0))
                })
                .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                .then_with(|| a.name.cmp(&b.name))
        });
        let mut purge = Vec::new();
        let mut freed_bytes: u64 = 0;
        for entry in candidates {
            if freed_bytes >= bytes_to_free {
                break;
            }
            purge.push(entry.name.clone());
            freed_bytes = freed_bytes.saturating_add(entry.size_bytes);
        }
        OdrPurgePlan9 {
            purge,
            freed_bytes,
            requested_bytes: bytes_to_free,
            shortfall_bytes: bytes_to_free.saturating_sub(freed_bytes),
            protected,
        }
    }

    /// Apply a purge plan. Protection is re-checked at
    /// apply time, so a tag that entered use since the
    /// plan was made survives. Returns bytes freed.
    pub fn apply_purge9(&mut self, plan: &OdrPurgePlan9) -> u64 {
        let mut freed: u64 = 0;
        for name in &plan.purge {
            let Some(entry) = self.entry9(name).cloned() else {
                continue;
            };
            if self.in_use9(name) || entry.preservation == Preservation9::High {
                continue;
            }
            if self.downloaded.remove(name) {
                freed = freed.saturating_add(entry.size_bytes);
                self.last_used.remove(name);
            }
        }
        freed
    }

    /// Plan and apply a purge in one step.
    pub fn purge_for_pressure9(&mut self, bytes_to_free: u64) -> OdrPurgePlan9 {
        let plan = self.plan_purge9(bytes_to_free);
        self.apply_purge9(&plan);
        plan
    }
}

// ---------------------------------------------------------------------
// Provisioning-profile entitlements
// ---------------------------------------------------------------------

/// The `application-identifier` grant: a team prefix and
/// a bundle-id pattern, exact or trailing-wildcard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppIdGrant9 {
    pub raw: String,
    pub team_prefix: String,
    pub bundle_pattern: String,
    pub wildcard: bool,
}

impl AppIdGrant9 {
    /// Whether this grant covers `bundle_id`: `*` covers
    /// everything, `com.example.*` covers `com.example`
    /// and anything under it, anything else is exact.
    pub fn covers_bundle9(&self, bundle_id: &str) -> bool {
        if self.bundle_pattern == "*" {
            return true;
        }
        if let Some(prefix) = self.bundle_pattern.strip_suffix(".*") {
            return bundle_id == prefix || bundle_id.starts_with(&format!("{prefix}."));
        }
        self.bundle_pattern == bundle_id
    }
}

/// One keychain-access-group grant, with the
/// `$(AppIdentifierPrefix)` placeholder expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainGroup9 {
    pub raw: String,
    pub expanded: String,
    /// The expanded form ends in `*`.
    pub wildcard: bool,
}

impl KeychainGroup9 {
    /// Whether this grant covers an (already expanded)
    /// group: `*` covers everything, a trailing `*` is a
    /// prefix match, anything else is exact.
    pub fn covers9(&self, group: &str) -> bool {
        if self.expanded == "*" {
            return true;
        }
        if let Some(prefix) = self.expanded.strip_suffix(".*") {
            return group == prefix || group.starts_with(&format!("{prefix}."));
        }
        if let Some(prefix) = self.expanded.strip_suffix('*') {
            return group.starts_with(prefix);
        }
        self.expanded == group
    }
}

/// The service half of an associated-domain entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssocService9 {
    Applinks,
    WebCredentials,
    ActivityContinuation,
    AppClips,
    /// A service this validator does not name; the text
    /// is preserved and still matchable by name.
    Unknown(String),
}

impl AssocService9 {
    pub fn parse9(service: &str) -> Self {
        match service {
            "applinks" => Self::Applinks,
            "webcredentials" => Self::WebCredentials,
            "activitycontinuation" => Self::ActivityContinuation,
            "appclips" => Self::AppClips,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn name9(&self) -> &str {
        match self {
            Self::Applinks => "applinks",
            Self::WebCredentials => "webcredentials",
            Self::ActivityContinuation => "activitycontinuation",
            Self::AppClips => "appclips",
            Self::Unknown(s) => s,
        }
    }
}

/// One parsed associated-domain entry, `service:host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedDomain9 {
    pub service: AssocService9,
    /// The host pattern, lowercased; `*.example.com`
    /// keeps its wildcard prefix.
    pub host: String,
    pub wildcard_host: bool,
    pub raw: String,
}

impl AssociatedDomain9 {
    /// Whether this entry claims `host`: exact
    /// (case-insensitive), or a `*.` wildcard matching
    /// exactly one leading label.
    pub fn claims_host9(&self, host: &str) -> bool {
        if let Some(suffix) = self.host.strip_prefix("*.") {
            match host.split_once('.') {
                Some((label, rest)) => !label.is_empty() && rest.eq_ignore_ascii_case(suffix),
                None => false,
            }
        } else {
            self.host.eq_ignore_ascii_case(host)
        }
    }
}

/// The `aps-environment` grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApsEnvironment9 {
    Development,
    Production,
    /// Any other value; preserved, and reported as an
    /// issue during normalization.
    Other(String),
}

impl ApsEnvironment9 {
    pub fn as_str9(&self) -> &str {
        match self {
            Self::Development => "development",
            Self::Production => "production",
            Self::Other(s) => s,
        }
    }
}

/// One problem found while normalizing entitlements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntitlementIssue9 {
    /// No `application-identifier` entitlement.
    MissingApplicationIdentifier,
    /// The application identifier does not parse as
    /// `TEAMID.bundle.pattern`.
    MalformedApplicationIdentifier { raw: String, reason: &'static str },
    /// The application identifier's team prefix is not
    /// the profile's `TeamIdentifier`.
    TeamIdentifierMismatch {
        app_id_team: String,
        profile_team: String,
    },
    /// `com.apple.developer.team-identifier` disagrees
    /// with the profile team (or the app-id team when no
    /// profile team is known).
    TeamEntitlementMismatch {
        entitlement_team: String,
        expected_team: String,
    },
    /// An entitlement has the wrong plist type.
    WrongEntitlementType { key: String, expected: &'static str },
    /// An array entitlement holds a non-string entry; it
    /// is skipped.
    NonStringArrayEntry { key: String, index: usize },
    /// An app group without the `group.` shape.
    InvalidAppGroup { group: String },
    /// A value repeats inside one array entitlement; it
    /// is kept once.
    DuplicateEntitlementValue { key: String, value: String },
    /// An associated-domain entry does not parse.
    MalformedAssociatedDomain { raw: String, reason: &'static str },
    /// `aps-environment` is neither `development` nor
    /// `production`.
    InvalidApsEnvironment { value: String },
    /// A keychain group carries `$(AppIdentifierPrefix)`
    /// but no team is known to expand it.
    UnresolvedAppIdentifierPrefix { group: String },
    /// A keychain group is empty, misplaces its
    /// placeholder, or misplaces its wildcard.
    MalformedKeychainGroup { raw: String, reason: &'static str },
    /// The same entitlement key appears twice; the first
    /// wins.
    DuplicateEntitlementKey { key: String },
}

/// Typed entitlement grants normalized from one
/// entitlements dict. The typed fields are views over
/// the same entries the preservation buckets keep whole:
/// every boolean, string, and string-array entitlement
/// lands in its bucket, and anything else (integers,
/// dicts, mixed arrays) lands in `other_entitlements`.
#[derive(Debug, Clone, PartialEq)]
pub struct EntitlementGrants9 {
    pub application_identifier: Option<AppIdGrant9>,
    /// The effective team: the profile `TeamIdentifier`
    /// when known, else the team-identifier entitlement,
    /// else the application identifier's prefix.
    pub team_identifier: Option<String>,
    pub app_groups: Vec<String>,
    pub keychain_groups: Vec<KeychainGroup9>,
    pub associated_domains: Vec<AssociatedDomain9>,
    pub aps_environment: Option<ApsEnvironment9>,
    pub get_task_allow: bool,
    pub icloud_containers: Vec<String>,
    pub icloud_services: Vec<String>,
    pub boolean_entitlements: Vec<(String, bool)>,
    pub string_entitlements: Vec<(String, String)>,
    pub array_entitlements: Vec<(String, Vec<String>)>,
    pub other_entitlements: Vec<(String, PlistValue)>,
    pub issues: Vec<EntitlementIssue9>,
}

impl EntitlementGrants9 {
    pub fn is_clean9(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn bool_entitlement9(&self, key: &str) -> Option<bool> {
        self.boolean_entitlements
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| *v)
    }

    pub fn string_entitlement9(&self, key: &str) -> Option<&str> {
        self.string_entitlements
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn array_entitlement9(&self, key: &str) -> Option<&[String]> {
        self.array_entitlements
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_slice())
    }

    /// Whether the application identifier covers this
    /// bundle id.
    pub fn covers_bundle9(&self, bundle_id: &str) -> bool {
        self.application_identifier
            .as_ref()
            .is_some_and(|grant| grant.covers_bundle9(bundle_id))
    }

    /// Whether an app group is granted: exact, or under
    /// a `group.example.*` style grant.
    pub fn allows_app_group9(&self, group: &str) -> bool {
        self.app_groups.iter().any(|grant| {
            grant == group
                || grant
                    .strip_suffix(".*")
                    .is_some_and(|prefix| group == prefix || group.starts_with(&format!("{prefix}.")))
        })
    }

    /// Whether a keychain group is granted. The query
    /// may itself carry `$(AppIdentifierPrefix)`, which
    /// is expanded with this profile's team first.
    pub fn allows_keychain_group9(&self, group: &str) -> bool {
        let expanded = expand_app_identifier_prefix9(group, self.team_identifier.as_deref());
        self.keychain_groups
            .iter()
            .any(|grant| grant.covers9(&expanded))
    }

    /// Whether `service` may claim `host` (service match
    /// is case-insensitive; host matching follows the
    /// exact / one-label-wildcard rule).
    pub fn allows_associated_domain9(&self, service: &str, host: &str) -> bool {
        self.associated_domains.iter().any(|domain| {
            domain.service.name9().eq_ignore_ascii_case(service) && domain.claims_host9(host)
        })
    }

    pub fn allows_applinks_host9(&self, host: &str) -> bool {
        self.allows_associated_domain9("applinks", host)
    }
}

const APP_IDENTIFIER_PREFIX9: &str = "$(AppIdentifierPrefix)";
const TEAM_IDENTIFIER_PREFIX9: &str = "$(TeamIdentifierPrefix)";

/// Expand the keychain-group placeholders with `team`:
/// both name the team prefix (`TEAMID.`). Without a
/// team the text is returned unchanged.
pub fn expand_app_identifier_prefix9(group: &str, team: Option<&str>) -> String {
    match team {
        Some(team) => group
            .replace(APP_IDENTIFIER_PREFIX9, &format!("{team}."))
            .replace(TEAM_IDENTIFIER_PREFIX9, &format!("{team}.")),
        None => group.to_string(),
    }
}

fn dedupe_values9(
    key: &str,
    values: Vec<String>,
    issues: &mut Vec<EntitlementIssue9>,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        if seen.insert(value.clone()) {
            out.push(value);
        } else {
            issues.push(EntitlementIssue9::DuplicateEntitlementValue {
                key: key.to_string(),
                value,
            });
        }
    }
    out
}

/// Read one string-array entitlement: a non-array value
/// and non-string entries are issues; missing means an
/// empty list with no issue (absence is normal).
fn string_array_entitlement9(
    entries: &[(String, PlistValue)],
    key: &str,
    issues: &mut Vec<EntitlementIssue9>,
) -> Vec<String> {
    let Some(value) = entries.iter().find(|(k, _)| k == key).map(|(_, v)| v) else {
        return Vec::new();
    };
    let PlistValue::Array(items) = value else {
        issues.push(EntitlementIssue9::WrongEntitlementType {
            key: key.to_string(),
            expected: "array of strings",
        });
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item.as_str() {
            Some(s) => out.push(s.to_string()),
            None => issues.push(EntitlementIssue9::NonStringArrayEntry {
                key: key.to_string(),
                index,
            }),
        }
    }
    dedupe_values9(key, out, issues)
}

fn valid_bundle_pattern9(pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    let labels: Vec<&str> = pattern.split('.').collect();
    for (i, label) in labels.iter().enumerate() {
        if label.is_empty() {
            return false;
        }
        if *label == "*" {
            if i != labels.len() - 1 {
                return false;
            }
            continue;
        }
        if !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return false;
        }
    }
    true
}

fn parse_app_id9(
    raw: &str,
    issues: &mut Vec<EntitlementIssue9>,
) -> Option<AppIdGrant9> {
    let malformed = |reason: &'static str, issues: &mut Vec<EntitlementIssue9>| {
        issues.push(EntitlementIssue9::MalformedApplicationIdentifier {
            raw: raw.to_string(),
            reason,
        });
        None
    };
    if raw.is_empty() {
        return malformed("empty", issues);
    }
    let Some((team, pattern)) = raw.split_once('.') else {
        return malformed("no team prefix", issues);
    };
    if team.is_empty() || !team.chars().all(|c| c.is_ascii_alphanumeric()) {
        return malformed("team prefix not alphanumeric", issues);
    }
    if pattern.is_empty() {
        return malformed("empty bundle pattern", issues);
    }
    if !valid_bundle_pattern9(pattern) {
        return malformed("invalid bundle pattern", issues);
    }
    Some(AppIdGrant9 {
        raw: raw.to_string(),
        team_prefix: team.to_string(),
        bundle_pattern: pattern.to_string(),
        wildcard: pattern == "*" || pattern.ends_with(".*"),
    })
}

fn valid_assoc_host9(host: &str) -> bool {
    let bare = host.strip_prefix("*.").unwrap_or(host);
    if bare.is_empty() || !bare.contains('.') {
        return false;
    }
    bare.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn parse_associated_domain9(
    raw: &str,
    issues: &mut Vec<EntitlementIssue9>,
) -> Option<AssociatedDomain9> {
    let malformed = |reason: &'static str, issues: &mut Vec<EntitlementIssue9>| {
        issues.push(EntitlementIssue9::MalformedAssociatedDomain {
            raw: raw.to_string(),
            reason,
        });
        None
    };
    let Some((service, host)) = raw.split_once(':') else {
        return malformed("missing service separator", issues);
    };
    if service.is_empty()
        || !service
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return malformed("invalid service", issues);
    }
    if host.is_empty() {
        return malformed("empty host", issues);
    }
    if !valid_assoc_host9(host) {
        return malformed("invalid host", issues);
    }
    Some(AssociatedDomain9 {
        service: AssocService9::parse9(service),
        host: host.to_ascii_lowercase(),
        wildcard_host: host.starts_with("*."),
        raw: raw.to_string(),
    })
}

/// Normalize one entitlements dict into typed grants.
/// `profile_team` is the profile's `TeamIdentifier` when
/// the dict came from a profile; pass `None` for a bare
/// entitlements dict.
pub fn normalize_entitlements9(
    entitlements: &[(String, PlistValue)],
    profile_team: Option<&str>,
) -> EntitlementGrants9 {
    let mut issues = Vec::new();
    // First occurrence of each key wins.
    let mut entries: Vec<(String, PlistValue)> = Vec::new();
    for (key, value) in entitlements {
        if entries.iter().any(|(k, _)| k == key) {
            issues.push(EntitlementIssue9::DuplicateEntitlementKey {
                key: key.clone(),
            });
        } else {
            entries.push((key.clone(), value.clone()));
        }
    }
    let get = |key: &str| entries.iter().find(|(k, _)| k == key).map(|(_, v)| v);

    // Application identifier.
    let application_identifier = match get("application-identifier") {
        None => {
            issues.push(EntitlementIssue9::MissingApplicationIdentifier);
            None
        }
        Some(PlistValue::String(s)) => parse_app_id9(s, &mut issues),
        Some(_) => {
            issues.push(EntitlementIssue9::WrongEntitlementType {
                key: "application-identifier".to_string(),
                expected: "string",
            });
            None
        }
    };
    if let (Some(grant), Some(team)) = (&application_identifier, profile_team) {
        if grant.team_prefix != team {
            issues.push(EntitlementIssue9::TeamIdentifierMismatch {
                app_id_team: grant.team_prefix.clone(),
                profile_team: team.to_string(),
            });
        }
    }

    // Team-identifier entitlement.
    let entitlement_team = match get("com.apple.developer.team-identifier") {
        Some(PlistValue::String(s)) => Some(s.clone()),
        Some(_) => {
            issues.push(EntitlementIssue9::WrongEntitlementType {
                key: "com.apple.developer.team-identifier".to_string(),
                expected: "string",
            });
            None
        }
        None => None,
    };
    if let Some(ent_team) = &entitlement_team {
        let expected = profile_team
            .map(str::to_string)
            .or_else(|| application_identifier.as_ref().map(|g| g.team_prefix.clone()));
        if let Some(expected) = expected {
            if *ent_team != expected {
                issues.push(EntitlementIssue9::TeamEntitlementMismatch {
                    entitlement_team: ent_team.clone(),
                    expected_team: expected,
                });
            }
        }
    }
    let team_identifier = profile_team
        .map(str::to_string)
        .or_else(|| entitlement_team.clone())
        .or_else(|| application_identifier.as_ref().map(|g| g.team_prefix.clone()));

    // App groups.
    let app_groups = string_array_entitlement9(
        &entries,
        "com.apple.security.application-groups",
        &mut issues,
    );
    for group in &app_groups {
        if !app_group_id_is_valid(group) {
            issues.push(EntitlementIssue9::InvalidAppGroup {
                group: group.clone(),
            });
        }
    }

    // Keychain groups, with placeholder expansion.
    let raw_keychain = string_array_entitlement9(&entries, "keychain-access-groups", &mut issues);
    let mut keychain_groups: Vec<KeychainGroup9> = Vec::new();
    for raw in raw_keychain {
        if raw.is_empty() {
            issues.push(EntitlementIssue9::MalformedKeychainGroup {
                raw,
                reason: "empty",
            });
            continue;
        }
        let has_placeholder =
            raw.contains(APP_IDENTIFIER_PREFIX9) || raw.contains(TEAM_IDENTIFIER_PREFIX9);
        if has_placeholder
            && !raw.starts_with(APP_IDENTIFIER_PREFIX9)
            && !raw.starts_with(TEAM_IDENTIFIER_PREFIX9)
        {
            issues.push(EntitlementIssue9::MalformedKeychainGroup {
                raw: raw.clone(),
                reason: "placeholder not at start",
            });
        }
        if has_placeholder && team_identifier.is_none() {
            issues.push(EntitlementIssue9::UnresolvedAppIdentifierPrefix {
                group: raw.clone(),
            });
        }
        let expanded = expand_app_identifier_prefix9(&raw, team_identifier.as_deref());
        if expanded.is_empty() {
            issues.push(EntitlementIssue9::MalformedKeychainGroup {
                raw,
                reason: "empty after expansion",
            });
            continue;
        }
        let wildcard = expanded.ends_with('*');
        if expanded.contains('*') && !wildcard {
            issues.push(EntitlementIssue9::MalformedKeychainGroup {
                raw: raw.clone(),
                reason: "wildcard not trailing",
            });
        }
        if keychain_groups.iter().any(|g| g.expanded == expanded) {
            issues.push(EntitlementIssue9::DuplicateEntitlementValue {
                key: "keychain-access-groups".to_string(),
                value: expanded,
            });
            continue;
        }
        keychain_groups.push(KeychainGroup9 {
            raw,
            expanded,
            wildcard,
        });
    }

    // Associated domains.
    let raw_domains = string_array_entitlement9(
        &entries,
        "com.apple.developer.associated-domains",
        &mut issues,
    );
    let associated_domains: Vec<AssociatedDomain9> = raw_domains
        .iter()
        .filter_map(|raw| parse_associated_domain9(raw, &mut issues))
        .collect();

    // Push environment.
    let aps_environment = match get("aps-environment") {
        Some(PlistValue::String(s)) => Some(match s.as_str() {
            "development" => ApsEnvironment9::Development,
            "production" => ApsEnvironment9::Production,
            other => {
                issues.push(EntitlementIssue9::InvalidApsEnvironment {
                    value: other.to_string(),
                });
                ApsEnvironment9::Other(other.to_string())
            }
        }),
        Some(_) => {
            issues.push(EntitlementIssue9::WrongEntitlementType {
                key: "aps-environment".to_string(),
                expected: "string",
            });
            None
        }
        None => None,
    };

    // get-task-allow.
    let get_task_allow = match get("get-task-allow") {
        Some(PlistValue::Bool(b)) => *b,
        Some(_) => {
            issues.push(EntitlementIssue9::WrongEntitlementType {
                key: "get-task-allow".to_string(),
                expected: "boolean",
            });
            false
        }
        None => false,
    };

    let icloud_containers = string_array_entitlement9(
        &entries,
        "com.apple.developer.icloud-container-identifiers",
        &mut issues,
    );
    let icloud_services =
        string_array_entitlement9(&entries, "com.apple.developer.icloud-services", &mut issues);

    // Preservation buckets over every entry.
    let mut boolean_entitlements = Vec::new();
    let mut string_entitlements = Vec::new();
    let mut array_entitlements = Vec::new();
    let mut other_entitlements = Vec::new();
    for (key, value) in &entries {
        match value {
            PlistValue::Bool(b) => boolean_entitlements.push((key.clone(), *b)),
            PlistValue::String(s) => string_entitlements.push((key.clone(), s.clone())),
            PlistValue::Array(items)
                if items.iter().all(|i| matches!(i, PlistValue::String(_))) =>
            {
                array_entitlements.push((
                    key.clone(),
                    items
                        .iter()
                        .filter_map(|i| i.as_str().map(str::to_string))
                        .collect(),
                ));
            }
            _ => other_entitlements.push((key.clone(), value.clone())),
        }
    }

    EntitlementGrants9 {
        application_identifier,
        team_identifier,
        app_groups,
        keychain_groups,
        associated_domains,
        aps_environment,
        get_task_allow,
        icloud_containers,
        icloud_services,
        boolean_entitlements,
        string_entitlements,
        array_entitlements,
        other_entitlements,
        issues,
    }
}

/// Normalize a provisioning profile's entitlements
/// against its own `TeamIdentifier`.
pub fn normalize_profile_entitlements9(profile: &ProvisioningProfile5) -> EntitlementGrants9 {
    normalize_entitlements9(&profile.entitlements, profile.team_id.as_deref())
}

// ---------------------------------------------------------------------
// Embedded provisioning profile report
// ---------------------------------------------------------------------

/// One problem with an archive's embedded profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddedProfileIssue9 {
    /// No `embedded.mobileprovision` in the bundle.
    MissingProfile,
    /// The profile bytes do not parse as a profile.
    UnparseableProfile { message: String },
    /// The wrapper is not CMS SignedData.
    CmsNotSignedData,
    /// The SignedData carries no encapsulated content.
    CmsNoEncapsulatedContent,
    /// Signers whose messageDigest does not match the
    /// encapsulated plist, by index.
    CmsBadSigners { signers: Vec<usize> },
}

/// The embedded-profile verdict for one archive.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedProfileReport9 {
    pub present: bool,
    pub profile: Option<ProvisioningProfile5>,
    pub grants: Option<EntitlementGrants9>,
    pub cms: Option<CmsVerdict6>,
    pub issues: Vec<EmbeddedProfileIssue9>,
}

impl EmbeddedProfileReport9 {
    /// Clean means: present, parseable, CMS digests all
    /// match, and the entitlement grants carry no issues.
    pub fn is_clean9(&self) -> bool {
        self.present
            && self.issues.is_empty()
            && self.grants.as_ref().is_some_and(|g| g.is_clean9())
    }
}

/// Read `embedded.mobileprovision` from an archive and
/// report its CMS verdict (round 6) and normalized
/// entitlement grants. `app_dir` is the `.app` zip path
/// with or without a trailing slash.
pub fn embedded_profile_report9(
    archive: &IpaArchive,
    app_dir: &str,
) -> Result<EmbeddedProfileReport9, IpaError> {
    let prefix = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    let Some(bytes) = archive.read(&format!("{prefix}embedded.mobileprovision"))? else {
        return Ok(EmbeddedProfileReport9 {
            present: false,
            profile: None,
            grants: None,
            cms: None,
            issues: vec![EmbeddedProfileIssue9::MissingProfile],
        });
    };
    let mut issues = Vec::new();
    let cms = validate_profile_cms6(&bytes);
    if !cms.is_signed_data {
        issues.push(EmbeddedProfileIssue9::CmsNotSignedData);
    } else {
        if !cms.has_content {
            issues.push(EmbeddedProfileIssue9::CmsNoEncapsulatedContent);
        }
        if !cms.bad_signers.is_empty() {
            issues.push(EmbeddedProfileIssue9::CmsBadSigners {
                signers: cms.bad_signers.clone(),
            });
        }
    }
    let (profile, grants) = match parse_provisioning5(&bytes) {
        Ok(profile) => {
            let grants = normalize_profile_entitlements9(&profile);
            (Some(profile), Some(grants))
        }
        Err(e) => {
            issues.push(EmbeddedProfileIssue9::UnparseableProfile {
                message: e.to_string(),
            });
            (None, None)
        }
    };
    Ok(EmbeddedProfileReport9 {
        present: true,
        profile,
        grants,
        cms: Some(cms),
        issues,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round5::parse_provisioning5;

    // ------------------------- ODR fixtures -------------------------

    fn catalog9() -> Vec<OdrTagMeta9> {
        vec![
            OdrTagMeta9::new9("base", 100, vec!["base.dat".to_string()]),
            OdrTagMeta9::new9("level-1", 200, vec!["level1.dat".to_string()])
                .with_dependencies9(vec!["base".to_string()]),
            OdrTagMeta9::new9("level-2", 400, vec!["level2.dat".to_string()])
                .with_dependencies9(vec!["level-1".to_string()]),
            OdrTagMeta9::new9("tutorial", 50, vec!["tutorial.mp4".to_string()]),
        ]
    }

    #[test]
    fn closure_is_dependency_first_and_excludes_downloaded() {
        let entries = catalog9();
        let downloaded: HashSet<String> = ["base".to_string()].into_iter().collect();
        let plan = plan_odr_access9(&entries, &["level-2", "tutorial"], &downloaded)
            .expect("plan works");
        assert_eq!(plan.order, vec!["base", "level-1", "level-2", "tutorial"]);
        assert_eq!(plan.to_download, vec!["level-1", "level-2", "tutorial"]);
        assert_eq!(plan.already_local, vec!["base"]);
        assert_eq!(plan.total_bytes, 750);
        assert_eq!(plan.download_bytes, 650);
        assert_eq!(plan.local_bytes, 100);
        assert!(!plan.is_fully_local9());
        let progress = plan.progress9();
        assert_eq!(progress.download_bytes, 650);
        assert!((progress.fraction_complete - 100.0 / 750.0).abs() < 1e-9);

        // Requested tags deduplicate, closure order holds.
        let plan = plan_odr_access9(&entries, &["level-1", "level-2", "level-1"], &HashSet::new())
            .expect("plan works");
        assert_eq!(plan.requested, vec!["level-1", "level-2"]);
        assert_eq!(plan.order, vec!["base", "level-1", "level-2"]);
    }

    #[test]
    fn cycle_missing_and_unknown_refuse_plans() {
        let cyclic = vec![
            OdrTagMeta9::new9("a", 1, vec!["a.dat".to_string()])
                .with_dependencies9(vec!["b".to_string()]),
            OdrTagMeta9::new9("b", 1, vec!["b.dat".to_string()])
                .with_dependencies9(vec!["a".to_string()]),
        ];
        match plan_odr_access9(&cyclic, &["a"], &HashSet::new()) {
            Err(OdrAccessError9::DependencyCycle { path }) => {
                assert_eq!(path, vec!["a", "b", "a"]);
            }
            other => panic!("expected cycle, got {other:?}"),
        }

        let missing = vec![OdrTagMeta9::new9("a", 1, vec!["a.dat".to_string()])
            .with_dependencies9(vec!["ghost".to_string()])];
        assert_eq!(
            plan_odr_access9(&missing, &["a"], &HashSet::new()).unwrap_err(),
            OdrAccessError9::MissingDependency {
                tag: "a".to_string(),
                dependency: "ghost".to_string()
            }
        );
        assert_eq!(
            plan_odr_access9(&catalog9(), &["nope"], &HashSet::new()).unwrap_err(),
            OdrAccessError9::UnknownTag {
                tag: "nope".to_string()
            }
        );
        let dup = vec![
            OdrTagMeta9::new9("a", 1, vec!["a.dat".to_string()]),
            OdrTagMeta9::new9("a", 2, vec!["a2.dat".to_string()]),
        ];
        assert!(matches!(
            OdrSession9::new9(dup),
            Err(OdrAccessError9::DuplicateTag { .. })
        ));
    }

    #[test]
    fn session_conditional_access_and_refcounts() {
        let mut session = OdrSession9::new9(catalog9()).expect("session");
        session.mark_downloaded9(&["base"]).unwrap();

        // Conditional access refuses while downloads are
        // needed, and changes nothing.
        assert!(session
            .conditional_begin_access9(&["level-2"])
            .unwrap()
            .is_none());
        assert_eq!(session.refcount9("base"), 0);
        assert!(!session.is_local9("level-1"));

        // Unconditional access downloads the closure.
        let plan = session.begin_access9(&["level-2"]).unwrap();
        assert_eq!(plan.to_download, vec!["level-1", "level-2"]);
        assert!(session.is_local9("level-2"));
        assert_eq!(session.downloaded_bytes9(), 700);
        assert_eq!(session.plan_progress9(&plan).fraction_complete, 1.0);
        assert_eq!(session.refcount9("base"), 1);

        // A second overlapping access stacks refcounts.
        session.begin_access9(&["level-1"]).unwrap();
        assert_eq!(session.refcount9("level-1"), 2);
        session.end_access9(&["level-2"]).unwrap();
        assert_eq!(session.refcount9("level-1"), 1);
        assert_eq!(session.refcount9("level-2"), 0);
        assert!(session.in_use9("base"));

        // Now conditional access succeeds (all local).
        let conditional = session.conditional_begin_access9(&["level-2"]).unwrap();
        assert!(conditional.is_some());
        assert_eq!(session.refcount9("level-2"), 1);

        session.end_access9(&["level-1"]).unwrap();
        session.end_access9(&["level-2"]).unwrap();
        assert_eq!(session.refcount9("base"), 0);
        // One end too many is refused atomically.
        assert_eq!(
            session.end_access9(&["level-2"]).unwrap_err(),
            OdrAccessError9::EndAccessWithoutBegin {
                tag: "base".to_string()
            }
        );
    }

    #[test]
    fn purge_protects_in_use_and_high_preservation() {
        let entries = vec![
            OdrTagMeta9::new9("low", 100, vec!["low.dat".to_string()])
                .with_preservation9(Preservation9::Low),
            OdrTagMeta9::new9("mid", 200, vec!["mid.dat".to_string()]),
            OdrTagMeta9::new9("keep", 300, vec!["keep.dat".to_string()])
                .with_preservation9(Preservation9::High),
            OdrTagMeta9::new9("busy", 400, vec!["busy.dat".to_string()]),
        ];
        let mut session = OdrSession9::new9(entries).expect("session");
        session.mark_downloaded9(&["low", "mid", "keep"]).unwrap();
        session.begin_access9(&["busy"]).unwrap();

        let plan = session.plan_purge9(250);
        assert_eq!(plan.purge, vec!["low", "mid"]);
        assert_eq!(plan.freed_bytes, 300);
        assert!(plan.is_satisfied9());
        assert_eq!(plan.protected, vec!["busy", "keep"]);

        let freed = session.apply_purge9(&plan);
        assert_eq!(freed, 300);
        assert!(!session.is_local9("low"));
        assert!(session.is_local9("keep"));
        assert!(session.is_local9("busy"));

        // Nothing purgeable remains: shortfall is honest.
        let plan = session.purge_for_pressure9(10_000);
        assert!(plan.purge.is_empty());
        assert_eq!(plan.shortfall_bytes, 10_000);
        assert!(!plan.is_satisfied9());

        // Ending the access unprotects busy.
        session.end_access9(&["busy"]).unwrap();
        let plan = session.purge_for_pressure9(400);
        assert_eq!(plan.purge, vec!["busy"]);
        assert_eq!(session.downloaded_bytes9(), 300);
    }

    #[test]
    fn purge_orders_least_recently_used_first() {
        let entries = vec![
            OdrTagMeta9::new9("old", 100, vec!["old.dat".to_string()])
                .with_preservation9(Preservation9::Low),
            OdrTagMeta9::new9("new", 100, vec!["new.dat".to_string()])
                .with_preservation9(Preservation9::Low),
        ];
        let mut session = OdrSession9::new9(entries).expect("session");
        session.mark_downloaded9(&["old", "new"]).unwrap();
        // Touch "old" so "new" becomes least recently used.
        session.begin_access9(&["old"]).unwrap();
        session.end_access9(&["old"]).unwrap();
        let plan = session.plan_purge9(100);
        assert_eq!(plan.purge, vec!["new"]);
    }

    #[test]
    fn catalog_audit_finds_structural_defects() {
        let entries = vec![
            OdrTagMeta9::new9("a", 10, vec!["shared.dat".to_string(), "/abs.dat".to_string()]),
            OdrTagMeta9::new9("a", 10, vec!["shared.dat".to_string()]),
            OdrTagMeta9::new9("", 0, vec![]),
            OdrTagMeta9::new9("b", 5, vec!["../escape.dat".to_string(), "dir/../../x.dat".to_string()])
                .with_dependencies9(vec!["b".to_string(), "ghost".to_string(), "ghost".to_string()]),
        ];
        let report = audit_odr_catalog9(&entries, None);
        assert_eq!(report.tag_count, 4);
        let has = |pred: &dyn Fn(&OdrCatalogIssue9) -> bool| report.issues.iter().any(pred);
        assert!(has(&|i| matches!(i, OdrCatalogIssue9::DuplicateTag { tag } if tag == "a")));
        assert!(has(&|i| matches!(i, OdrCatalogIssue9::EmptyTagName { index: 2 })));
        assert!(has(&|i| matches!(
            i,
            OdrCatalogIssue9::DuplicateFile { file, .. } if file == "shared.dat"
        )));
        assert!(has(&|i| matches!(i, OdrCatalogIssue9::NoFiles { tag } if tag.is_empty())));
        assert!(has(&|i| matches!(
            i,
            OdrCatalogIssue9::UnsafeFilePath { file, .. } if file == "/abs.dat"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrCatalogIssue9::UnsafeFilePath { file, .. } if file == "../escape.dat"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrCatalogIssue9::UnsafeFilePath { file, .. } if file == "dir/../../x.dat"
        )));
        assert!(has(&|i| matches!(i, OdrCatalogIssue9::SelfDependency { tag } if tag == "b")));
        assert!(has(&|i| matches!(
            i,
            OdrCatalogIssue9::UnknownDependency { dependency, .. } if dependency == "ghost"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrCatalogIssue9::DuplicateDependency { dependency, .. } if dependency == "ghost"
        )));
        assert!(odr_path_is_safe9("levels/one.dat"));
        assert!(!odr_path_is_safe9("a//b.dat"));
        assert!(!odr_path_is_safe9("a\\b.dat"));
    }

    #[test]
    fn catalog_audit_checks_archive_sizes() {
        let entries = vec![
            OdrTagMeta9::new9("good", 30, vec!["g1.dat".to_string(), "g2.dat".to_string()]),
            OdrTagMeta9::new9("bad-size", 999, vec!["b1.dat".to_string()]),
            OdrTagMeta9::new9("missing", 10, vec!["gone.dat".to_string()]),
        ];
        let sizes: HashMap<String, u64> = [
            ("g1.dat".to_string(), 10),
            ("g2.dat".to_string(), 20),
            ("b1.dat".to_string(), 5),
        ]
        .into_iter()
        .collect();
        let report = audit_odr_catalog9(&entries, Some(&sizes));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            OdrCatalogIssue9::SizeMismatch { tag, declared_bytes: 999, actual_bytes: 5 } if tag == "bad-size"
        )));
        assert!(report.issues.iter().any(|i| matches!(
            i,
            OdrCatalogIssue9::MissingFile { tag, file } if tag == "missing" && file == "gone.dat"
        )));
        // The sound tag and the missing-file tag raise no
        // size mismatch (the missing sum is unsound).
        assert!(!report.issues.iter().any(|i| matches!(
            i,
            OdrCatalogIssue9::SizeMismatch { tag, .. } if tag == "good" || tag == "missing"
        )));
    }

    #[test]
    fn manifest_parser_is_strict_about_types() {
        let text = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>good</key>
<dict><key>size</key><integer>100</integer><key>files</key><array><string>a.dat</string></array></dict>
<key>negative</key>
<dict><key>size</key><integer>-5</integer><key>files</key><array><string>b.dat</string></array></dict>
<key>string-size</key>
<dict><key>size</key><string>100</string><key>files</key><array><string>c.dat</string></array></dict>
<key>no-files</key>
<dict><key>size</key><integer>10</integer></dict>
<key>files-not-array</key>
<dict><key>size</key><integer>10</integer><key>files</key><string>d.dat</string></dict>
<key>mixed-files</key>
<dict><key>size</key><integer>10</integer><key>files</key><array><string>e.dat</string><integer>7</integer></array><key>extra</key><string>x</string></dict>
<key>not-a-dict</key>
<string>nope</string>
</dict>
</plist>"#;
        let report = parse_odr_manifest9(text).expect("manifest parses");
        let names: Vec<&str> = report.tags.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["good", "mixed-files"]);
        assert_eq!(report.tags[1].files, vec!["e.dat".to_string()]);
        let has = |pred: &dyn Fn(&OdrManifestIssue9) -> bool| report.issues.iter().any(pred);
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::NegativeSize { tag, size: -5 } if tag == "negative"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::SizeNotInteger { tag } if tag == "string-size"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::MissingFiles { tag } if tag == "no-files"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::FilesNotArray { tag } if tag == "files-not-array"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::FileNotString { tag, index: 1 } if tag == "mixed-files"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::UnknownKey { key, .. } if key == "extra"
        )));
        assert!(has(&|i| matches!(
            i,
            OdrManifestIssue9::TagNotDict { tag } if tag == "not-a-dict"
        )));
        // Catalog lift keeps the parsed sizes.
        let catalog = report.catalog9();
        assert_eq!(catalog[0].size_bytes, 100);
        assert_eq!(catalog[0].to_tag9().name, "good");
    }

    // ------------------------- profile fixtures -------------------------

    fn profile_plist9(entitlements_xml: &str, team: &str) -> Vec<u8> {
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>Name</key><string>Round 9 Dev</string>
<key>TeamIdentifier</key><array><string>{team}</string></array>
<key>ExpirationDate</key><string>2027-01-01T00:00:00Z</string>
<key>Entitlements</key>
<dict>
{entitlements_xml}
</dict>
</dict>
</plist>"#
        );
        // CMS wrapper junk; round 5 locates the payload.
        let mut bytes = vec![0x30, 0x82, 0x10, 0x00];
        bytes.extend_from_slice(plist.as_bytes());
        bytes.extend_from_slice(&[0x31, 0x82]);
        bytes
    }

    const RICH_ENTITLEMENTS9: &str = r#"
<key>application-identifier</key><string>ABCDE12345.com.example.app</string>
<key>com.apple.developer.team-identifier</key><string>ABCDE12345</string>
<key>com.apple.security.application-groups</key><array><string>group.com.example.shared</string></array>
<key>keychain-access-groups</key><array><string>$(AppIdentifierPrefix)com.example.app</string><string>ABCDE12345.*</string></array>
<key>com.apple.developer.associated-domains</key><array><string>applinks:*.example.com</string><string>webcredentials:example.com</string></array>
<key>aps-environment</key><string>development</string>
<key>get-task-allow</key><true/>
<key>com.apple.developer.icloud-container-identifiers</key><array><string>iCloud.com.example.app</string></array>
<key>com.apple.developer.icloud-services</key><array><string>CloudKit</string></array>
<key>com.apple.developer.healthkit</key><true/>
<key>com.example.custom-string</key><string>kept</string>
<key>com.example.custom-count</key><integer>7</integer>
"#;

    fn rich_grants9() -> EntitlementGrants9 {
        let profile = parse_provisioning5(&profile_plist9(RICH_ENTITLEMENTS9, "ABCDE12345"))
            .expect("profile parses");
        normalize_profile_entitlements9(&profile)
    }

    #[test]
    fn profile_entitlements_normalize_into_grants() {
        let grants = rich_grants9();
        assert!(grants.is_clean9(), "{:?}", grants.issues);
        let app_id = grants.application_identifier.as_ref().expect("app id");
        assert_eq!(app_id.team_prefix, "ABCDE12345");
        assert_eq!(app_id.bundle_pattern, "com.example.app");
        assert!(!app_id.wildcard);
        assert_eq!(grants.team_identifier.as_deref(), Some("ABCDE12345"));
        assert!(grants.covers_bundle9("com.example.app"));
        assert!(!grants.covers_bundle9("com.example.other"));
        assert_eq!(grants.app_groups, vec!["group.com.example.shared"]);
        assert_eq!(grants.aps_environment, Some(ApsEnvironment9::Development));
        assert!(grants.get_task_allow);
        assert_eq!(grants.icloud_containers, vec!["iCloud.com.example.app"]);
        assert_eq!(grants.icloud_services, vec!["CloudKit"]);
        // Preservation buckets keep the untyped entries.
        assert_eq!(grants.bool_entitlement9("com.apple.developer.healthkit"), Some(true));
        assert_eq!(grants.string_entitlement9("com.example.custom-string"), Some("kept"));
        assert_eq!(
            grants.array_entitlement9("com.apple.developer.icloud-services"),
            Some(["CloudKit".to_string()].as_slice())
        );
        assert!(grants
            .other_entitlements
            .iter()
            .any(|(k, v)| k == "com.example.custom-count" && *v == PlistValue::Integer(7)));
    }

    #[test]
    fn keychain_prefix_expansion_and_wildcard_queries() {
        let grants = rich_grants9();
        assert_eq!(grants.keychain_groups.len(), 2);
        assert_eq!(grants.keychain_groups[0].raw, "$(AppIdentifierPrefix)com.example.app");
        assert_eq!(grants.keychain_groups[0].expanded, "ABCDE12345.com.example.app");
        assert!(!grants.keychain_groups[0].wildcard);
        assert!(grants.keychain_groups[1].wildcard);
        assert!(grants.allows_keychain_group9("ABCDE12345.com.example.app"));
        assert!(grants.allows_keychain_group9("$(AppIdentifierPrefix)com.example.app"));
        // The ABCDE12345.* grant covers any group of the team.
        assert!(grants.allows_keychain_group9("ABCDE12345.com.other.thing"));
        assert!(!grants.allows_keychain_group9("ZZZZZ99999.com.example.app"));
        assert_eq!(
            expand_app_identifier_prefix9("$(AppIdentifierPrefix)x", None),
            "$(AppIdentifierPrefix)x"
        );
    }

    #[test]
    fn associated_domain_queries_and_wildcards() {
        let grants = rich_grants9();
        assert_eq!(grants.associated_domains.len(), 2);
        let links = &grants.associated_domains[0];
        assert_eq!(links.service, AssocService9::Applinks);
        assert_eq!(links.host, "*.example.com");
        assert!(links.wildcard_host);
        assert!(grants.allows_applinks_host9("app.example.com"));
        assert!(!grants.allows_applinks_host9("example.com"));
        assert!(!grants.allows_applinks_host9("deep.app.example.com"));
        assert!(grants.allows_associated_domain9("webcredentials", "EXAMPLE.com"));
        assert!(!grants.allows_associated_domain9("applinks", "example.com"));
        assert!(grants.allows_app_group9("group.com.example.shared"));
        assert!(!grants.allows_app_group9("group.com.example.other"));
    }

    #[test]
    fn team_mismatches_are_reported() {
        let profile = parse_provisioning5(&profile_plist9(
            r#"
<key>application-identifier</key><string>OTHERTEAM1.com.example.app</string>
<key>com.apple.developer.team-identifier</key><string>THIRDTEAM2</string>
"#,
            "ABCDE12345",
        ))
        .expect("profile parses");
        let grants = normalize_profile_entitlements9(&profile);
        assert!(grants.issues.iter().any(|i| matches!(
            i,
            EntitlementIssue9::TeamIdentifierMismatch { app_id_team, profile_team }
                if app_id_team == "OTHERTEAM1" && profile_team == "ABCDE12345"
        )));
        assert!(grants.issues.iter().any(|i| matches!(
            i,
            EntitlementIssue9::TeamEntitlementMismatch { entitlement_team, expected_team }
                if entitlement_team == "THIRDTEAM2" && expected_team == "ABCDE12345"
        )));
        // The effective team is the profile's.
        assert_eq!(grants.team_identifier.as_deref(), Some("ABCDE12345"));
    }

    #[test]
    fn malformed_associated_domains_are_reported() {
        let profile = parse_provisioning5(&profile_plist9(
            r#"
<key>application-identifier</key><string>ABCDE12345.com.example.app</string>
<key>com.apple.developer.associated-domains</key><array><string>applinks</string><string>applinks:</string><string>applinks:bad_host!.com</string><string>applinks:https://x.example.com</string><string>applinks:ok.example.com</string><string>customsvc:host.example.com</string></array>
"#,
            "ABCDE12345",
        ))
        .expect("profile parses");
        let grants = normalize_profile_entitlements9(&profile);
        // The two well-formed entries survive; the custom
        // service is preserved as Unknown.
        assert_eq!(grants.associated_domains.len(), 2);
        assert_eq!(
            grants.associated_domains[1].service,
            AssocService9::Unknown("customsvc".to_string())
        );
        let malformed: Vec<&str> = grants
            .issues
            .iter()
            .filter_map(|i| match i {
                EntitlementIssue9::MalformedAssociatedDomain { raw, .. } => Some(raw.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            malformed,
            vec![
                "applinks",
                "applinks:",
                "applinks:bad_host!.com",
                "applinks:https://x.example.com"
            ]
        );
        assert!(grants.allows_applinks_host9("ok.example.com"));
    }

    #[test]
    fn wildcard_app_id_and_wrong_types() {
        let profile = parse_provisioning5(&profile_plist9(
            r#"
<key>application-identifier</key><string>ABCDE12345.com.example.*</string>
<key>get-task-allow</key><string>yes</string>
<key>aps-environment</key><string>sandbox</string>
<key>com.apple.security.application-groups</key><array><string>not-a-group</string><string>group.com.example.shared</string><string>group.com.example.shared</string></array>
"#,
            "ABCDE12345",
        ))
        .expect("profile parses");
        let grants = normalize_profile_entitlements9(&profile);
        let app_id = grants.application_identifier.as_ref().expect("app id");
        assert!(app_id.wildcard);
        assert!(grants.covers_bundle9("com.example.app"));
        assert!(grants.covers_bundle9("com.example"));
        assert!(!grants.covers_bundle9("com.examplex.app"));
        assert!(!grants.get_task_allow);
        assert!(grants.issues.iter().any(|i| matches!(
            i,
            EntitlementIssue9::WrongEntitlementType { key, .. } if key == "get-task-allow"
        )));
        assert_eq!(grants.aps_environment, Some(ApsEnvironment9::Other("sandbox".to_string())));
        assert!(grants.issues.iter().any(|i| matches!(
            i,
            EntitlementIssue9::InvalidApsEnvironment { value } if value == "sandbox"
        )));
        assert!(grants.issues.iter().any(|i| matches!(
            i,
            EntitlementIssue9::InvalidAppGroup { group } if group == "not-a-group"
        )));
        assert!(grants.issues.iter().any(|i| matches!(
            i,
            EntitlementIssue9::DuplicateEntitlementValue { value, .. } if value == "group.com.example.shared"
        )));
        assert_eq!(grants.app_groups.len(), 2);
    }

    #[test]
    fn missing_and_malformed_app_ids() {
        let profile = parse_provisioning5(&profile_plist9(
            "<key>get-task-allow</key><true/>",
            "ABCDE12345",
        ))
        .expect("profile parses");
        let grants = normalize_profile_entitlements9(&profile);
        assert!(grants.application_identifier.is_none());
        assert!(grants
            .issues
            .contains(&EntitlementIssue9::MissingApplicationIdentifier));
        assert!(!grants.covers_bundle9("com.example.app"));

        for (raw, reason) in [
            ("nodot", "no team prefix"),
            ("ABCDE12345.", "empty bundle pattern"),
            ("ABCDE12345.com.*.app", "invalid bundle pattern"),
            ("TEAM-1.com.example.app", "team prefix not alphanumeric"),
        ] {
            let xml = format!(
                "<key>application-identifier</key><string>{raw}</string>"
            );
            let profile = parse_provisioning5(&profile_plist9(&xml, "ABCDE12345"))
                .expect("profile parses");
            let grants = normalize_profile_entitlements9(&profile);
            assert!(grants.application_identifier.is_none(), "{raw}");
            assert!(
                grants.issues.iter().any(|i| matches!(
                    i,
                    EntitlementIssue9::MalformedApplicationIdentifier { reason: r, .. } if *r == reason
                )),
                "{raw}: {:?}",
                grants.issues
            );
        }
    }

    // ------------------------- archive report -------------------------

    fn crc32_9(data: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for i in 0..256u32 {
            let mut c = i;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
            }
            table[i as usize] = c;
        }
        let mut crc = 0xffff_ffffu32;
        for &b in data {
            crc = table[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
        }
        crc ^ 0xffff_ffff
    }

    fn build_zip9(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32_9(data);
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    // Minimal DER encoder for a real CMS fixture, the
    // shape round 6 validates.
    fn tlv9(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 128 {
            out.push(content.len() as u8);
        } else {
            let mut n = content.len();
            let mut bytes = Vec::new();
            while n > 0 {
                bytes.push((n & 0xff) as u8);
                n >>= 8;
            }
            bytes.reverse();
            out.push(0x80 | bytes.len() as u8);
            out.extend_from_slice(&bytes);
        }
        out.extend_from_slice(content);
        out
    }

    fn oid_tlv9(dotted: &str) -> Vec<u8> {
        let parts: Vec<u64> = dotted.split('.').map(|p| p.parse().unwrap()).collect();
        let mut content = vec![(parts[0] * 40 + parts[1]) as u8];
        for part in &parts[2..] {
            let mut stack = vec![(*part & 0x7f) as u8];
            let mut rest = part >> 7;
            while rest > 0 {
                stack.push(((rest & 0x7f) as u8) | 0x80);
                rest >>= 7;
            }
            stack.reverse();
            content.extend_from_slice(&stack);
        }
        tlv9(0x06, &content)
    }

    fn build_cms9(content: &[u8]) -> Vec<u8> {
        use macho_loader::round5::sha256_5;
        let digest = sha256_5(content);
        let alg_id = tlv9(0x30, &oid_tlv9("2.16.840.1.101.3.4.2.1"));
        let digest_algs = tlv9(0x31, &alg_id);
        let econtent = tlv9(0xa0, &tlv9(0x04, content));
        let mut encap_content = oid_tlv9("1.2.840.113549.1.7.1");
        encap_content.extend_from_slice(&econtent);
        let encap = tlv9(0x30, &encap_content);
        let ct_attr = {
            let mut c = oid_tlv9("1.2.840.113549.1.9.3");
            c.extend_from_slice(&tlv9(0x31, &oid_tlv9("1.2.840.113549.1.7.1")));
            tlv9(0x30, &c)
        };
        let md_attr = {
            let mut c = oid_tlv9("1.2.840.113549.1.9.4");
            c.extend_from_slice(&tlv9(0x31, &tlv9(0x04, &digest)));
            tlv9(0x30, &c)
        };
        let mut attrs = ct_attr;
        attrs.extend_from_slice(&md_attr);
        let signed_attrs = tlv9(0xa0, &attrs);
        let mut signer_content = tlv9(0x02, &[1]);
        signer_content.extend_from_slice(&tlv9(0x30, &[]));
        signer_content.extend_from_slice(&alg_id);
        signer_content.extend_from_slice(&signed_attrs);
        signer_content.extend_from_slice(&alg_id);
        signer_content.extend_from_slice(&tlv9(0x04, &[0xaa, 0xbb]));
        let signer = tlv9(0x30, &signer_content);
        let signers = tlv9(0x31, &signer);
        let mut sd_content = tlv9(0x02, &[1]);
        sd_content.extend_from_slice(&digest_algs);
        sd_content.extend_from_slice(&encap);
        sd_content.extend_from_slice(&signers);
        let signed_data = tlv9(0x30, &sd_content);
        let mut outer_content = oid_tlv9("1.2.840.113549.1.7.2");
        outer_content.extend_from_slice(&tlv9(0xa0, &signed_data));
        tlv9(0x30, &outer_content)
    }

    #[test]
    fn embedded_profile_report_over_archive() {
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>Name</key><string>Round 9 Dev</string>
<key>TeamIdentifier</key><array><string>ABCDE12345</string></array>
<key>Entitlements</key>
<dict>
{RICH_ENTITLEMENTS9}
</dict>
</dict>
</plist>"#
        );
        let cms = build_cms9(plist.as_bytes());
        let zip = build_zip9(&[
            ("Payload/TestApp.app/embedded.mobileprovision", &cms),
            ("Payload/TestApp.app/level1.dat", b"12345"),
        ]);
        let archive = IpaArchive::open(zip).expect("zip opens");
        let report = embedded_profile_report9(&archive, "Payload/TestApp.app")
            .expect("report runs");
        assert!(report.present);
        assert!(report.is_clean9(), "{:?}", report.issues);
        let cms = report.cms.as_ref().expect("cms verdict");
        assert!(cms.is_signed_data && cms.all_digests_match);
        let grants = report.grants.as_ref().expect("grants");
        assert!(grants.covers_bundle9("com.example.app"));
        assert!(grants.allows_applinks_host9("app.example.com"));

        // Archive sizes feed the catalog audit.
        let sizes = archive_file_sizes9(&archive, "Payload/TestApp.app/");
        assert_eq!(sizes.get("level1.dat"), Some(&5));
        let entries = vec![OdrTagMeta9::new9("level-1", 5, vec!["level1.dat".to_string()])];
        assert!(audit_odr_catalog9(&entries, Some(&sizes)).is_clean9());

        // Missing profile is a report, not an error.
        let zip = build_zip9(&[("Payload/TestApp.app/Info.plist", b"<plist/>")]);
        let archive = IpaArchive::open(zip).expect("zip opens");
        let report = embedded_profile_report9(&archive, "Payload/TestApp.app")
            .expect("report runs");
        assert!(!report.present);
        assert_eq!(report.issues, vec![EmbeddedProfileIssue9::MissingProfile]);
        assert!(read_odr_manifest9(&archive, "Payload/TestApp.app")
            .unwrap()
            .is_none());
    }
}
