//! Health round 10: source revision filtering and
//! provenance dedupe.
//!
//! Round 5 stamps samples with a source name and
//! filters by exclusion. Real HealthKit samples carry
//! an `HKSourceRevision`: the `HKSource` (bundle
//! identifier and name) plus the version of that
//! source that wrote the sample. Apps filter on
//! revisions, not just sources — "only samples from
//! the watch app at version 2.0 or later" — and they
//! dedupe provenance: the same walk recorded by the
//! watch and the phone must not double-count. HealthKit
//! resolves overlapping cumulative samples by source
//! priority; discrete readings (heart rate) are
//! distinct measurements unless they are exact
//! duplicates.
//!
//! `SourceVersion10` compares versions numerically,
//! component by component, so 1.10 is newer than 1.2
//! and 2 equals 2.0.0. `SourceFilter10` selects
//! revisions by bundle include/exclude lists and
//! per-bundle version bounds. `RevisionStore10` wraps
//! the round 5 `AnchoredStore5`, recording each
//! sample's revision beside its sequence, so anchored
//! queries can filter by revision while the anchor
//! still advances past filtered-out samples, the
//! round 5 rule.
//!
//! `dedupe_samples10` groups samples that report the
//! same underlying measurement. For cumulative types
//! (the round 4 aggregation style) overlapping
//! intervals from different sources are one
//! measurement reported twice; for discrete types only
//! exact duplicates (same kind, interval, and value)
//! collapse. Each group keeps one winner, chosen by
//! source priority first, then the newer revision,
//! then the later sequence, and reports every dropped
//! sample with the sequence that superseded it.
//! `statistics10` runs the whole pipeline — range,
//! filter, dedupe, checked unit conversion — so a
//! steps total counts each walk once.

use crate::round4::{aggregation_style4, convert_sample4, AggregationStyle4};
use crate::round5::{AnchoredQuery5, AnchoredStore5, DeletedObject5};
use crate::types::HKUnit;
use crate::{HKQuantitySample, HKQuantityType, HealthError};
use std::cmp::Ordering;
use std::collections::HashMap;

/// A source version: dot-separated numeric components,
/// compared numerically with missing components read
/// as zero.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceVersion10 {
    components: Vec<u32>,
}

impl SourceVersion10 {
    pub fn new10(components: &[u32]) -> Result<Self, HealthError> {
        if components.is_empty() {
            return Err(HealthError::InvalidSample(
                "source version needs at least one component".to_string(),
            ));
        }
        Ok(Self {
            components: components.to_vec(),
        })
    }

    /// Parse `major.minor.patch` style text. Every
    /// component must be non-empty decimal digits.
    pub fn parse10(text: &str) -> Result<Self, HealthError> {
        if text.is_empty() {
            return Err(HealthError::InvalidSample(
                "source version is empty".to_string(),
            ));
        }
        let mut components = Vec::new();
        for part in text.split('.') {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HealthError::InvalidSample(format!(
                    "source version component '{part}' is not numeric"
                )));
            }
            components.push(part.parse::<u32>().map_err(|_| {
                HealthError::InvalidSample(format!(
                    "source version component '{part}' is too large"
                ))
            })?);
        }
        Ok(Self { components })
    }

    pub fn components10(&self) -> &[u32] {
        &self.components
    }

    pub fn to_string10(&self) -> String {
        self.components
            .iter()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(".")
    }

    fn component(&self, index: usize) -> u32 {
        self.components.get(index).copied().unwrap_or(0)
    }

    /// Numeric component-wise comparison: 1.10 > 1.2,
    /// and 2 == 2.0.0.
    pub fn compare10(&self, other: &SourceVersion10) -> Ordering {
        let len = self.components.len().max(other.components.len());
        for index in 0..len {
            match self.component(index).cmp(&other.component(index)) {
                Ordering::Equal => continue,
                ordering => return ordering,
            }
        }
        Ordering::Equal
    }

    pub fn is_newer_than10(&self, other: &SourceVersion10) -> bool {
        self.compare10(other) == Ordering::Greater
    }

    pub fn is_at_least10(&self, other: &SourceVersion10) -> bool {
        self.compare10(other) != Ordering::Less
    }
}

impl PartialOrd for SourceVersion10 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.compare10(other))
    }
}

impl Ord for SourceVersion10 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare10(other)
    }
}

impl std::fmt::Display for SourceVersion10 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_string10())
    }
}

/// `HKSourceRevision`: which source wrote a sample,
/// and that source's version at write time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRevision10 {
    pub bundle_id: String,
    pub name: String,
    pub version: SourceVersion10,
}

impl SourceRevision10 {
    pub fn new10(
        bundle_id: &str,
        name: &str,
        version: &str,
    ) -> Result<Self, HealthError> {
        if bundle_id.is_empty() || bundle_id.chars().any(|c| c.is_whitespace()) {
            return Err(HealthError::InvalidSample(format!(
                "source bundle id '{bundle_id}' is not usable"
            )));
        }
        Ok(Self {
            bundle_id: bundle_id.to_string(),
            name: name.to_string(),
            version: SourceVersion10::parse10(version)?,
        })
    }

    /// Revision ordering exists only within one
    /// source: versions of different bundles do not
    /// compare.
    pub fn compare10(&self, other: &SourceRevision10) -> Option<Ordering> {
        if self.bundle_id != other.bundle_id {
            return None;
        }
        Some(self.version.compare10(&other.version))
    }

    pub fn is_newer_than10(&self, other: &SourceRevision10) -> bool {
        self.compare10(other) == Some(Ordering::Greater)
    }
}

/// One sample with its sync sequence and the source
/// revision that wrote it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProvenancedSample10 {
    pub sequence: u64,
    pub revision: SourceRevision10,
    pub sample: HKQuantitySample,
}

impl ProvenancedSample10 {
    pub fn bundle10(&self) -> &str {
        &self.revision.bundle_id
    }

    pub fn version10(&self) -> &SourceVersion10 {
        &self.revision.version
    }
}

/// A revision filter: bundle include/exclude lists
/// plus per-bundle version bounds. An empty include
/// list admits every bundle; version bounds apply
/// only to their own bundle.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceFilter10 {
    pub include_bundles: Vec<String>,
    pub exclude_bundles: Vec<String>,
    /// (bundle, minimum version, inclusive).
    pub min_versions: Vec<(String, SourceVersion10)>,
    /// (bundle, maximum version, exclusive).
    pub before_versions: Vec<(String, SourceVersion10)>,
}

impl SourceFilter10 {
    pub fn new10() -> Self {
        Self::default()
    }

    /// Admit only this bundle (repeatable).
    pub fn only10(mut self, bundle_id: &str) -> Self {
        self.include_bundles.push(bundle_id.to_string());
        self
    }

    pub fn excluding10(mut self, bundle_id: &str) -> Self {
        self.exclude_bundles.push(bundle_id.to_string());
        self
    }

    /// Require `bundle_id` samples to come from
    /// `version` or later.
    pub fn at_least10(
        mut self,
        bundle_id: &str,
        version: &str,
    ) -> Result<Self, HealthError> {
        self.min_versions.push((
            bundle_id.to_string(),
            SourceVersion10::parse10(version)?,
        ));
        Ok(self)
    }

    /// Require `bundle_id` samples to come from
    /// before `version`.
    pub fn before10(mut self, bundle_id: &str, version: &str) -> Result<Self, HealthError> {
        self.before_versions.push((
            bundle_id.to_string(),
            SourceVersion10::parse10(version)?,
        ));
        Ok(self)
    }

    pub fn matches10(&self, revision: &SourceRevision10) -> bool {
        if !self.include_bundles.is_empty()
            && !self.include_bundles.contains(&revision.bundle_id)
        {
            return false;
        }
        if self.exclude_bundles.contains(&revision.bundle_id) {
            return false;
        }
        for (bundle, minimum) in &self.min_versions {
            if *bundle == revision.bundle_id && !revision.version.is_at_least10(minimum) {
                return false;
            }
        }
        for (bundle, bound) in &self.before_versions {
            if *bundle == revision.bundle_id
                && revision.version.compare10(bound) != Ordering::Less
            {
                return false;
            }
        }
        true
    }
}

/// Keep the samples whose revisions pass `filter`,
/// in input order.
pub fn filter_samples10(
    samples: &[ProvenancedSample10],
    filter: &SourceFilter10,
) -> Vec<ProvenancedSample10> {
    samples
        .iter()
        .filter(|s| filter.matches10(&s.revision))
        .cloned()
        .collect()
}

/// The newest revision of `bundle_id` among samples,
/// if the bundle appears at all.
pub fn latest_revision10(
    samples: &[ProvenancedSample10],
    bundle_id: &str,
) -> Option<SourceRevision10> {
    samples
        .iter()
        .filter(|s| s.bundle10() == bundle_id)
        .max_by(|a, b| a.version10().compare10(b.version10()))
        .map(|s| s.revision.clone())
}

/// How dedupe decides two samples report the same
/// measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DedupeMode10 {
    /// Cumulative types group overlapping intervals;
    /// discrete types collapse exact duplicates only.
    #[default]
    ByAggregationStyle,
    /// Only exact duplicates (same kind, interval,
    /// and value) collapse, whatever the type.
    ExactOnly,
    /// Overlapping intervals group for every type.
    OverlapGroups,
}

/// Provenance dedupe policy: which source wins a
/// group, and what counts as the same measurement.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DedupePolicy10 {
    /// Bundles in winning order; unlisted bundles
    /// rank after listed ones.
    pub bundle_priority: Vec<String>,
    pub mode: DedupeMode10,
}

impl DedupePolicy10 {
    pub fn new10() -> Self {
        Self::default()
    }

    /// Rank `bundle_id` ahead of bundles added later
    /// (and ahead of unlisted bundles).
    pub fn prioritizing10(mut self, bundle_id: &str) -> Self {
        self.bundle_priority.push(bundle_id.to_string());
        self
    }

    pub fn with_mode10(mut self, mode: DedupeMode10) -> Self {
        self.mode = mode;
        self
    }

    fn priority_rank(&self, bundle_id: &str) -> usize {
        self.bundle_priority
            .iter()
            .position(|b| b == bundle_id)
            .unwrap_or(self.bundle_priority.len())
    }

    fn groups_by_overlap(&self, kind: HKQuantityType) -> bool {
        match self.mode {
            DedupeMode10::ExactOnly => false,
            DedupeMode10::OverlapGroups => true,
            DedupeMode10::ByAggregationStyle => {
                aggregation_style4(kind) == AggregationStyle4::Cumulative
            }
        }
    }
}

/// Why a sample lost its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason10 {
    /// Same kind, interval, and value as the winner.
    ExactDuplicate,
    /// Its interval overlapped the winner's group and
    /// the winner's source/revision outranked it.
    OverlapSuperseded,
}

/// One dropped sample and the kept sample that
/// superseded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DroppedSample10 {
    pub sequence: u64,
    pub kept_sequence: u64,
    pub reason: DropReason10,
}

/// The dedupe outcome: winners in sequence order,
/// and every loser with its winner.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DedupeResult10 {
    pub kept: Vec<ProvenancedSample10>,
    pub dropped: Vec<DroppedSample10>,
}

impl DedupeResult10 {
    pub fn kept_count10(&self) -> usize {
        self.kept.len()
    }

    pub fn dropped_count10(&self) -> usize {
        self.dropped.len()
    }

    pub fn kept_sequences10(&self) -> Vec<u64> {
        self.kept.iter().map(|s| s.sequence).collect()
    }
}

fn intervals_overlap10(a: &HKQuantitySample, b: &HKQuantitySample) -> bool {
    (a.start_unix < b.end_unix && b.start_unix < a.end_unix)
        || (a.start_unix == a.end_unix && b.start_unix == b.end_unix && a.start_unix == b.start_unix)
}

fn exact_duplicate10(a: &HKQuantitySample, b: &HKQuantitySample) -> bool {
    a.kind == b.kind
        && a.start_unix == b.start_unix
        && a.end_unix == b.end_unix
        && a.value.to_bits() == b.value.to_bits()
}

/// Whether `candidate` outranks `incumbent` as a
/// group winner: source priority first, then the
/// newer revision, then the later sequence.
fn outranks10(
    policy: &DedupePolicy10,
    candidate: &ProvenancedSample10,
    incumbent: &ProvenancedSample10,
) -> bool {
    let candidate_rank = policy.priority_rank(candidate.bundle10());
    let incumbent_rank = policy.priority_rank(incumbent.bundle10());
    if candidate_rank != incumbent_rank {
        return candidate_rank < incumbent_rank;
    }
    match candidate.version10().compare10(incumbent.version10()) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => candidate.sequence > incumbent.sequence,
    }
}

/// Dedupe provenance: group samples that report the
/// same measurement and keep one winner per group.
/// Groups never span kinds. Kept samples come back
/// in sequence order; dropped samples name their
/// winner.
pub fn dedupe_samples10(
    samples: &[ProvenancedSample10],
    policy: &DedupePolicy10,
) -> DedupeResult10 {
    // Group indexes per kind.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut by_kind: HashMap<HKQuantityType, Vec<usize>> = HashMap::new();
    for (index, sample) in samples.iter().enumerate() {
        by_kind.entry(sample.sample.kind).or_default().push(index);
    }
    for (kind, mut indexes) in by_kind {
        if policy.groups_by_overlap(kind) {
            // Connected components of overlapping
            // intervals, swept in start order.
            indexes.sort_by_key(|&i| (samples[i].sample.start_unix, samples[i].sequence));
            let mut current: Vec<usize> = Vec::new();
            for index in indexes {
                let sample = &samples[index].sample;
                let joins = !current.is_empty()
                    && current
                        .iter()
                        .any(|&i| intervals_overlap10(&samples[i].sample, sample));
                if joins {
                    current.push(index);
                } else {
                    if !current.is_empty() {
                        groups.push(std::mem::take(&mut current));
                    }
                    current.push(index);
                }
            }
            if !current.is_empty() {
                groups.push(current);
            }
        } else {
            // Exact-duplicate groups.
            let mut exact: Vec<Vec<usize>> = Vec::new();
            for index in indexes {
                match exact.iter_mut().find(|group| {
                    exact_duplicate10(&samples[group[0]].sample, &samples[index].sample)
                }) {
                    Some(group) => group.push(index),
                    None => exact.push(vec![index]),
                }
            }
            groups.extend(exact);
        }
    }

    let mut kept: Vec<ProvenancedSample10> = Vec::new();
    let mut dropped: Vec<DroppedSample10> = Vec::new();
    for group in groups {
        let mut winner = group[0];
        for &index in &group[1..] {
            if outranks10(policy, &samples[index], &samples[winner]) {
                winner = index;
            }
        }
        kept.push(samples[winner].clone());
        for &index in &group {
            if index == winner {
                continue;
            }
            let reason = if exact_duplicate10(&samples[index].sample, &samples[winner].sample) {
                DropReason10::ExactDuplicate
            } else {
                DropReason10::OverlapSuperseded
            };
            dropped.push(DroppedSample10 {
                sequence: samples[index].sequence,
                kept_sequence: samples[winner].sequence,
                reason,
            });
        }
    }
    kept.sort_by_key(|s| s.sequence);
    dropped.sort_by_key(|d| d.sequence);
    DedupeResult10 { kept, dropped }
}

/// What one revision-filtered anchored query
/// returned.
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionAnchoredResult10 {
    pub added: Vec<ProvenancedSample10>,
    pub deleted: Vec<DeletedObject5>,
    /// Resume from here; advances past filtered-out
    /// samples too.
    pub new_anchor: u64,
}

/// Aggregate statistics after filtering and dedupe,
/// in the requested unit.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceStatistics10 {
    pub kind: HKQuantityType,
    pub unit: HKUnit,
    pub count: usize,
    pub sum: f64,
    pub average: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Samples dedupe dropped before aggregating.
    pub dropped_duplicates: usize,
    /// Bundles that contributed kept samples, sorted.
    pub sources: Vec<String>,
}

impl SourceStatistics10 {
    /// Sum for cumulative types, average for discrete
    /// (`None` when a discrete aggregate is empty).
    pub fn headline10(&self) -> Option<f64> {
        match aggregation_style4(self.kind) {
            AggregationStyle4::Cumulative => Some(self.sum),
            AggregationStyle4::Discrete => self.average,
        }
    }
}

/// The round 5 anchored store plus a revision per
/// sequence.
#[derive(Debug, Default)]
pub struct RevisionStore10 {
    anchored: AnchoredStore5,
    revisions: HashMap<u64, SourceRevision10>,
}

impl RevisionStore10 {
    pub fn new10() -> Self {
        Self::default()
    }

    pub fn anchored10(&self) -> &AnchoredStore5 {
        &self.anchored
    }

    pub fn anchored_mut10(&mut self) -> &mut AnchoredStore5 {
        &mut self.anchored
    }

    pub fn current_anchor10(&self) -> u64 {
        self.anchored.current_anchor()
    }

    /// Save a sample with its source revision. The
    /// underlying store enforces write authorization;
    /// the revision records under the bundle id as
    /// the round 5 source.
    pub fn save10(
        &mut self,
        revision: SourceRevision10,
        sample: HKQuantitySample,
    ) -> Result<u64, HealthError> {
        let sequence = self.anchored.save(&revision.bundle_id, sample)?;
        self.revisions.insert(sequence, revision);
        Ok(sequence)
    }

    pub fn delete10(&mut self, sequence: u64) -> Result<(), HealthError> {
        self.anchored.delete(sequence)?;
        self.revisions.remove(&sequence);
        Ok(())
    }

    fn provenanced(&self, anchored: &crate::round5::AnchoredSample5) -> Option<ProvenancedSample10> {
        self.revisions.get(&anchored.sequence).map(|revision| ProvenancedSample10 {
            sequence: anchored.sequence,
            revision: revision.clone(),
            sample: anchored.sample.clone(),
        })
    }

    /// Live provenanced samples of one kind, oldest
    /// first. Like round 5's `live_samples`, this is
    /// the raw mirror; `query10` enforces read
    /// authorization.
    pub fn live10(&self, kind: HKQuantityType) -> Vec<ProvenancedSample10> {
        self.anchored
            .live_samples(kind)
            .into_iter()
            .filter_map(|s| self.provenanced(s))
            .collect()
    }

    fn require_read(&self, kind: HKQuantityType) -> Result<(), HealthError> {
        if !self.anchored.store().is_authorized(kind) {
            return Err(HealthError::NotAuthorized(
                kind.identifier().to_string(),
            ));
        }
        Ok(())
    }

    /// Live samples of one kind passing `filter`.
    /// Read authorization is enforced.
    pub fn query10(
        &self,
        kind: HKQuantityType,
        filter: &SourceFilter10,
    ) -> Result<Vec<ProvenancedSample10>, HealthError> {
        self.require_read(kind)?;
        Ok(filter_samples10(&self.live10(kind), filter))
    }

    /// Anchored query with revision filtering: added
    /// samples pass `filter`, deletions pass through,
    /// and the anchor advances past filtered-out
    /// samples, the round 5 rule.
    pub fn query_anchored10(
        &self,
        kind: HKQuantityType,
        anchor: u64,
        filter: &SourceFilter10,
    ) -> Result<RevisionAnchoredResult10, HealthError> {
        self.require_read(kind)?;
        let result = self
            .anchored
            .query(&AnchoredQuery5::new(kind).from_anchor(anchor))?;
        let added = result
            .added
            .iter()
            .filter_map(|s| self.provenanced(s))
            .filter(|s| filter.matches10(&s.revision))
            .collect();
        Ok(RevisionAnchoredResult10 {
            added,
            deleted: result.deleted,
            new_anchor: result.new_anchor,
        })
    }

    /// Statistics over samples overlapping
    /// `[start_unix, end_unix]`, after revision
    /// filtering and provenance dedupe, converted
    /// through round 4's checked conversion.
    pub fn statistics10(
        &self,
        kind: HKQuantityType,
        unit: HKUnit,
        start_unix: i64,
        end_unix: i64,
        filter: &SourceFilter10,
        policy: &DedupePolicy10,
    ) -> Result<SourceStatistics10, HealthError> {
        self.require_read(kind)?;
        let in_range: Vec<ProvenancedSample10> = self
            .live10(kind)
            .into_iter()
            .filter(|s| s.sample.start_unix <= end_unix && s.sample.end_unix >= start_unix)
            .collect();
        let filtered = filter_samples10(&in_range, filter);
        let deduped = dedupe_samples10(&filtered, policy);
        let mut values = Vec::with_capacity(deduped.kept.len());
        for sample in &deduped.kept {
            values.push(convert_sample4(&sample.sample, unit)?);
        }
        let sum: f64 = values.iter().sum();
        let mut sources: Vec<String> = deduped
            .kept
            .iter()
            .map(|s| s.bundle10().to_string())
            .collect();
        sources.sort();
        sources.dedup();
        Ok(SourceStatistics10 {
            kind,
            unit,
            count: values.len(),
            sum,
            average: if values.is_empty() {
                None
            } else {
                Some(sum / values.len() as f64)
            },
            min: values.iter().copied().reduce(f64::min),
            max: values.iter().copied().reduce(f64::max),
            dropped_duplicates: deduped.dropped.len(),
            sources,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WATCH: &str = "com.example.watch";
    const PHONE: &str = "com.example.phone";
    const MYAPP: &str = "com.example.myapp";

    fn revision(bundle: &str, version: &str) -> SourceRevision10 {
        SourceRevision10::new10(bundle, bundle, version).unwrap()
    }

    fn store_with_auth() -> RevisionStore10 {
        let mut store = RevisionStore10::new10();
        store
            .anchored_mut10()
            .store_mut()
            .request_authorization(&[HKQuantityType::StepCount, HKQuantityType::HeartRate]);
        store
    }

    fn steps(value: f64, start: i64, end: i64) -> HKQuantitySample {
        HKQuantitySample::new(HKQuantityType::StepCount, value, "count", start, end).unwrap()
    }

    fn heart_rate(value: f64, start: i64, end: i64) -> HKQuantitySample {
        HKQuantitySample::new(HKQuantityType::HeartRate, value, "count/min", start, end).unwrap()
    }

    fn provenanced(
        sequence: u64,
        bundle: &str,
        version: &str,
        sample: HKQuantitySample,
    ) -> ProvenancedSample10 {
        ProvenancedSample10 {
            sequence,
            revision: revision(bundle, version),
            sample,
        }
    }

    #[test]
    fn versions_compare_numerically() {
        let v12 = SourceVersion10::parse10("1.2").unwrap();
        let v110 = SourceVersion10::parse10("1.10").unwrap();
        assert!(v110.is_newer_than10(&v12));
        assert_eq!(
            SourceVersion10::parse10("2").unwrap().compare10(
                &SourceVersion10::parse10("2.0.0").unwrap()
            ),
            Ordering::Equal
        );
        assert!(SourceVersion10::parse10("2.0.1")
            .unwrap()
            .is_at_least10(&SourceVersion10::parse10("2.0").unwrap()));
        assert_eq!(v110.to_string10(), "1.10");
        assert_eq!(v110.components10(), &[1, 10]);
        for bad in ["", "1..2", "a", "1.-1", "1.2 ", ".1"] {
            assert!(SourceVersion10::parse10(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn revisions_compare_only_within_a_bundle() {
        let watch1 = revision(WATCH, "1.0");
        let watch2 = revision(WATCH, "2.1");
        let phone9 = revision(PHONE, "9.0");
        assert!(watch2.is_newer_than10(&watch1));
        assert!(!watch1.is_newer_than10(&watch2));
        assert_eq!(watch2.compare10(&phone9), None);
        assert!(!phone9.is_newer_than10(&watch2));
        assert!(SourceRevision10::new10("", "x", "1.0").is_err());
        assert!(SourceRevision10::new10("has space", "x", "1.0").is_err());
        assert!(SourceRevision10::new10(WATCH, "x", "bad").is_err());
    }

    #[test]
    fn filter_selects_by_bundle_and_version_bounds() {
        let samples = vec![
            provenanced(1, WATCH, "1.0", steps(10.0, 0, 60)),
            provenanced(2, WATCH, "2.1", steps(20.0, 100, 160)),
            provenanced(3, PHONE, "3.0", steps(30.0, 200, 260)),
            provenanced(4, MYAPP, "1.0", steps(40.0, 300, 360)),
        ];
        let sequences = |filter: &SourceFilter10| -> Vec<u64> {
            filter_samples10(&samples, filter)
                .iter()
                .map(|s| s.sequence)
                .collect()
        };
        assert_eq!(sequences(&SourceFilter10::new10()), vec![1, 2, 3, 4]);
        assert_eq!(sequences(&SourceFilter10::new10().only10(WATCH)), vec![1, 2]);
        assert_eq!(
            sequences(&SourceFilter10::new10().excluding10(MYAPP)),
            vec![1, 2, 3]
        );
        // The version bound applies to the watch only;
        // other bundles pass on their own terms.
        let at_least = SourceFilter10::new10().at_least10(WATCH, "2.0").unwrap();
        assert_eq!(sequences(&at_least), vec![2, 3, 4]);
        let before = SourceFilter10::new10().before10(WATCH, "2.0").unwrap();
        assert_eq!(sequences(&before), vec![1, 3, 4]);
        let window = SourceFilter10::new10()
            .only10(WATCH)
            .at_least10(WATCH, "1.5")
            .unwrap()
            .before10(WATCH, "3.0")
            .unwrap();
        assert_eq!(sequences(&window), vec![2]);
        assert!(SourceFilter10::new10().at_least10(WATCH, "x").is_err());
    }

    #[test]
    fn store_saves_queries_and_deletes_with_revisions() {
        let mut store = store_with_auth();
        store.save10(revision(WATCH, "2.1"), steps(100.0, 0, 60)).unwrap();
        let phone_seq = store.save10(revision(PHONE, "1.0"), steps(50.0, 100, 160)).unwrap();
        let watch_only = SourceFilter10::new10().only10(WATCH);
        let found = store.query10(HKQuantityType::StepCount, &watch_only).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].version10().to_string10(), "2.1");
        assert_eq!(store.live10(HKQuantityType::StepCount).len(), 2);

        store.delete10(phone_seq).unwrap();
        assert_eq!(store.live10(HKQuantityType::StepCount).len(), 1);
        assert!(store.delete10(phone_seq).is_err());

        // Unauthorized kinds are refused, not empty.
        let bare = RevisionStore10::new10();
        assert!(bare
            .query10(HKQuantityType::StepCount, &SourceFilter10::new10())
            .is_err());
        assert!(bare
            .statistics10(
                HKQuantityType::StepCount,
                HKUnit::Count,
                0,
                100,
                &SourceFilter10::new10(),
                &DedupePolicy10::new10(),
            )
            .is_err());
    }

    #[test]
    fn anchored_query_advances_past_filtered_samples() {
        let mut store = store_with_auth();
        store.save10(revision(MYAPP, "1.0"), steps(10.0, 0, 60)).unwrap();
        store.save10(revision(WATCH, "1.0"), steps(20.0, 100, 160)).unwrap();
        let filter = SourceFilter10::new10().excluding10(MYAPP);
        let result = store
            .query_anchored10(HKQuantityType::StepCount, 0, &filter)
            .unwrap();
        assert_eq!(result.added.len(), 1);
        assert_eq!(result.added[0].bundle10(), WATCH);
        assert_eq!(result.new_anchor, store.current_anchor10());
        // Caught up: the filtered sample does not
        // reappear and the anchor holds.
        let next = store
            .query_anchored10(HKQuantityType::StepCount, result.new_anchor, &filter)
            .unwrap();
        assert!(next.added.is_empty());
        assert_eq!(next.new_anchor, result.new_anchor);
        // Deletions pass through the filter.
        let watch_seq = result.added[0].sequence;
        store.delete10(watch_seq).unwrap();
        let after_delete = store
            .query_anchored10(HKQuantityType::StepCount, result.new_anchor, &filter)
            .unwrap();
        assert_eq!(after_delete.deleted.len(), 1);
        assert!(store
            .query_anchored10(HKQuantityType::StepCount, 999, &filter)
            .is_err());
    }

    #[test]
    fn exact_duplicates_prefer_the_newer_revision() {
        let samples = vec![
            provenanced(1, WATCH, "1.0", heart_rate(60.0, 100, 130)),
            provenanced(2, WATCH, "2.0", heart_rate(60.0, 100, 130)),
            provenanced(3, WATCH, "2.0", heart_rate(62.0, 100, 130)),
        ];
        let result = dedupe_samples10(&samples, &DedupePolicy10::new10());
        // Sequence 2 supersedes 1 (newer revision);
        // sequence 3 is a different reading and stays.
        assert_eq!(result.kept_sequences10(), vec![2, 3]);
        assert_eq!(result.dropped_count10(), 1);
        assert_eq!(result.dropped[0].sequence, 1);
        assert_eq!(result.dropped[0].kept_sequence, 2);
        assert_eq!(result.dropped[0].reason, DropReason10::ExactDuplicate);
    }

    #[test]
    fn cumulative_overlap_dedupes_by_source_priority() {
        // One walk, reported by the watch and the
        // phone with overlapping intervals.
        let samples = vec![
            provenanced(1, PHONE, "3.0", steps(100.0, 0, 60)),
            provenanced(2, WATCH, "1.0", steps(100.0, 0, 60)),
            provenanced(3, PHONE, "3.0", steps(50.0, 30, 90)),
        ];
        let policy = DedupePolicy10::new10().prioritizing10(WATCH).prioritizing10(PHONE);
        let result = dedupe_samples10(&samples, &policy);
        assert_eq!(result.kept_sequences10(), vec![2]);
        assert_eq!(result.dropped_count10(), 2);
        assert!(result
            .dropped
            .iter()
            .all(|d| d.kept_sequence == 2));
        // The exact copy reads as a duplicate; the
        // shifted overlap as superseded.
        assert_eq!(result.dropped[0].reason, DropReason10::ExactDuplicate);
        assert_eq!(result.dropped[1].reason, DropReason10::OverlapSuperseded);

        // Without priority, the newer revision wins:
        // the phone's 3.0 outranks the watch's 1.0,
        // and between the phone samples the later
        // sequence wins the tie.
        let result = dedupe_samples10(&samples, &DedupePolicy10::new10());
        assert_eq!(result.kept_sequences10(), vec![3]);
    }

    #[test]
    fn touching_intervals_and_discrete_readings_survive() {
        // Cumulative samples that merely touch at an
        // endpoint do not overlap.
        let samples = vec![
            provenanced(1, WATCH, "1.0", steps(100.0, 0, 60)),
            provenanced(2, PHONE, "1.0", steps(100.0, 60, 120)),
        ];
        let result = dedupe_samples10(&samples, &DedupePolicy10::new10());
        assert_eq!(result.kept_count10(), 2);
        assert_eq!(result.dropped_count10(), 0);

        // Overlapping discrete readings with different
        // values are distinct measurements.
        let readings = vec![
            provenanced(1, WATCH, "1.0", heart_rate(60.0, 0, 60)),
            provenanced(2, PHONE, "1.0", heart_rate(61.0, 30, 90)),
        ];
        let result = dedupe_samples10(&readings, &DedupePolicy10::new10());
        assert_eq!(result.kept_count10(), 2);
        // OverlapGroups mode collapses them anyway.
        let forced = DedupePolicy10::new10().with_mode10(DedupeMode10::OverlapGroups);
        let result = dedupe_samples10(&readings, &forced);
        assert_eq!(result.kept_count10(), 1);
        // ExactOnly keeps overlapping cumulative samples.
        let exact = DedupePolicy10::new10().with_mode10(DedupeMode10::ExactOnly);
        let overlapping = vec![
            provenanced(1, WATCH, "1.0", steps(100.0, 0, 60)),
            provenanced(2, PHONE, "1.0", steps(50.0, 30, 90)),
        ];
        assert_eq!(dedupe_samples10(&overlapping, &exact).kept_count10(), 2);
    }

    #[test]
    fn statistics_count_each_walk_once() {
        let mut store = store_with_auth();
        store.save10(revision(WATCH, "2.0"), steps(100.0, 0, 60)).unwrap();
        store.save10(revision(PHONE, "2.0"), steps(100.0, 0, 60)).unwrap();
        store.save10(revision(WATCH, "2.0"), steps(50.0, 120, 180)).unwrap();
        let policy = DedupePolicy10::new10().prioritizing10(WATCH);
        let stats = store
            .statistics10(
                HKQuantityType::StepCount,
                HKUnit::Count,
                0,
                300,
                &SourceFilter10::new10(),
                &policy,
            )
            .unwrap();
        assert_eq!(stats.count, 2);
        assert_eq!(stats.sum, 150.0);
        assert_eq!(stats.headline10(), Some(150.0));
        assert_eq!(stats.dropped_duplicates, 1);
        assert_eq!(stats.sources, vec![WATCH.to_string()]);

        // Discrete headline is the average; an empty
        // discrete aggregate has none.
        store.save10(revision(WATCH, "2.0"), heart_rate(60.0, 0, 30)).unwrap();
        store.save10(revision(WATCH, "2.0"), heart_rate(90.0, 100, 130)).unwrap();
        let stats = store
            .statistics10(
                HKQuantityType::HeartRate,
                HKUnit::Count,
                0,
                300,
                &SourceFilter10::new10(),
                &DedupePolicy10::new10(),
            )
            .unwrap();
        assert_eq!(stats.average, Some(75.0));
        assert_eq!(stats.headline10(), Some(75.0));
        assert_eq!(stats.min, Some(60.0));
        assert_eq!(stats.max, Some(90.0));
        let empty = store
            .statistics10(
                HKQuantityType::HeartRate,
                HKUnit::Count,
                500,
                600,
                &SourceFilter10::new10(),
                &DedupePolicy10::new10(),
            )
            .unwrap();
        assert_eq!(empty.count, 0);
        assert_eq!(empty.headline10(), None);
    }

    #[test]
    fn statistics_respect_the_revision_filter() {
        let mut store = store_with_auth();
        store.save10(revision(WATCH, "1.0"), steps(100.0, 0, 60)).unwrap();
        store.save10(revision(WATCH, "2.0"), steps(50.0, 120, 180)).unwrap();
        let filter = SourceFilter10::new10().at_least10(WATCH, "2.0").unwrap();
        let stats = store
            .statistics10(
                HKQuantityType::StepCount,
                HKUnit::Count,
                0,
                300,
                &filter,
                &DedupePolicy10::new10(),
            )
            .unwrap();
        assert_eq!(stats.count, 1);
        assert_eq!(stats.sum, 50.0);
        // A unit the samples cannot convert to fails
        // the whole aggregate.
        assert!(store
            .statistics10(
                HKQuantityType::StepCount,
                HKUnit::Meter,
                0,
                300,
                &SourceFilter10::new10(),
                &DedupePolicy10::new10(),
            )
            .is_err());
    }

    #[test]
    fn dedupe_is_deterministic_and_reports_winners() {
        // Input order does not change the outcome.
        let samples = vec![
            provenanced(3, PHONE, "1.0", steps(50.0, 30, 90)),
            provenanced(1, WATCH, "1.0", steps(100.0, 0, 60)),
            provenanced(2, PHONE, "2.0", steps(100.0, 0, 60)),
            provenanced(4, WATCH, "1.0", steps(25.0, 200, 260)),
        ];
        let policy = DedupePolicy10::new10().prioritizing10(WATCH);
        let result = dedupe_samples10(&samples, &policy);
        assert_eq!(result.kept_sequences10(), vec![1, 4]);
        assert_eq!(result.dropped_count10(), 2);
        assert!(result.dropped.iter().all(|d| d.kept_sequence == 1));
        assert_eq!(result.dropped[0].sequence, 2);
        assert_eq!(result.dropped[1].sequence, 3);

        let empty = dedupe_samples10(&[], &policy);
        assert_eq!(empty.kept_count10(), 0);
        assert_eq!(empty.dropped_count10(), 0);

        // Kinds never group together.
        let mixed = vec![
            provenanced(1, WATCH, "1.0", steps(100.0, 0, 60)),
            provenanced(2, WATCH, "1.0", heart_rate(60.0, 0, 60)),
        ];
        assert_eq!(dedupe_samples10(&mixed, &policy).kept_count10(), 2);
    }

    #[test]
    fn latest_revision_picks_the_highest_version() {
        let samples = vec![
            provenanced(1, WATCH, "1.2", steps(10.0, 0, 60)),
            provenanced(2, WATCH, "1.10", steps(10.0, 100, 160)),
            provenanced(3, PHONE, "9.0", steps(10.0, 200, 260)),
        ];
        let latest = latest_revision10(&samples, WATCH).unwrap();
        assert_eq!(latest.version.to_string10(), "1.10");
        assert!(latest_revision10(&samples, MYAPP).is_none());
    }
}
