//! Diagnostics round 15 (Milestone 124):
//! `SignpostLog15`, signpost interval tracking
//! (begin/end pairing by name and ID, nested
//! intervals, duration statistics, orphan ends
//! and unclosed intervals accounted);
//! `MetricPayload15`, metric payload
//! aggregation (histogram buckets with
//! percentiles, daily aggregation across
//! payloads, signpost interval metrics);
//! `Symbolicator15`, crash-report symbolication
//! (image slide application, nearest-symbol
//! lookup over sorted symbol tables, inline
//! frame chains, unsymbolicated fallback to
//! image plus offset); `EnergyLog15`, energy
//! log sampling (per-subsystem energy totals,
//! duty cycles, drain-rate estimation, top
//! consumer ranking).

use std::collections::BTreeMap;

// ---------------------------------------------------------------------
// Signpost intervals
// ---------------------------------------------------------------------

/// One closed signpost interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignpostInterval15 {
    pub name: String,
    pub id: u64,
    pub start: u64,
    pub end: u64,
    /// Nesting depth at open time (0 = outermost).
    pub depth: usize,
}

impl SignpostInterval15 {
    pub fn duration15(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
}

/// Aggregate statistics for one signpost name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignpostStats15 {
    pub count: u64,
    pub total_duration: u64,
    pub min_duration: u64,
    pub max_duration: u64,
}

impl SignpostStats15 {
    pub fn average15(&self) -> u64 {
        if self.count == 0 {
            0
        } else {
            self.total_duration / self.count
        }
    }
}

/// A signpost log: intervals open with `begin` and close
/// with a matching `end` (same name and ID). Ends with
/// no open interval are orphans; intervals still open at
/// snapshot time are reported unclosed.
#[derive(Debug, Clone, Default)]
pub struct SignpostLog15 {
    open: Vec<(String, u64, u64, usize)>, // name, id, start, depth
    closed: Vec<SignpostInterval15>,
    orphan_ends: u64,
    events: u64,
}

impl SignpostLog15 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open an interval. Depth is the number of intervals
    /// already open with the same name.
    pub fn begin15(&mut self, name: &str, id: u64, at: u64) {
        let depth = self.open.iter().filter(|(n, _, _, _)| n == name).count();
        self.open.push((name.to_string(), id, at, depth));
    }

    /// Close the matching interval (most recent open with
    /// this name and ID). Returns the closed interval, or
    /// `None` for an orphan end.
    pub fn end15(&mut self, name: &str, id: u64, at: u64) -> Option<SignpostInterval15> {
        match self
            .open
            .iter()
            .rposition(|(n, i, _, _)| n == name && *i == id)
        {
            Some(pos) => {
                let (name, id, start, depth) = self.open.remove(pos);
                let interval = SignpostInterval15 {
                    name,
                    id,
                    start,
                    end: at.max(start),
                    depth,
                };
                self.closed.push(interval.clone());
                Some(interval)
            }
            None => {
                self.orphan_ends += 1;
                None
            }
        }
    }

    /// Record a point event (no interval).
    pub fn event15(&mut self) {
        self.events += 1;
    }

    pub fn closed_intervals15(&self) -> &[SignpostInterval15] {
        &self.closed
    }

    pub fn open_count15(&self) -> usize {
        self.open.len()
    }

    pub fn orphan_ends15(&self) -> u64 {
        self.orphan_ends
    }

    pub fn event_count15(&self) -> u64 {
        self.events
    }

    /// Per-name statistics over closed intervals.
    pub fn stats15(&self, name: &str) -> SignpostStats15 {
        let mut stats = SignpostStats15 {
            count: 0,
            total_duration: 0,
            min_duration: u64::MAX,
            max_duration: 0,
        };
        for interval in self.closed.iter().filter(|i| i.name == name) {
            let duration = interval.duration15();
            stats.count += 1;
            stats.total_duration += duration;
            stats.min_duration = stats.min_duration.min(duration);
            stats.max_duration = stats.max_duration.max(duration);
        }
        if stats.count == 0 {
            stats.min_duration = 0;
        }
        stats
    }

    /// Total time inside intervals of a name, counting
    /// nested intervals once (union of spans).
    pub fn union_duration15(&self, name: &str) -> u64 {
        let mut spans: Vec<(u64, u64)> = self
            .closed
            .iter()
            .filter(|i| i.name == name)
            .map(|i| (i.start, i.end))
            .collect();
        spans.sort();
        let mut total = 0u64;
        let mut current: Option<(u64, u64)> = None;
        for (start, end) in spans {
            match current {
                Some((cs, ce)) if start <= ce => {
                    current = Some((cs, ce.max(end)));
                }
                Some((cs, ce)) => {
                    total += ce - cs;
                    current = Some((start, end));
                }
                None => current = Some((start, end)),
            }
        }
        if let Some((cs, ce)) = current {
            total += ce - cs;
        }
        total
    }
}

// ---------------------------------------------------------------------
// Metric payload aggregation
// ---------------------------------------------------------------------

/// A histogram over fixed bucket edges. Bucket i counts
/// values in [edges[i-1], edges[i]); the last bucket is
/// the overflow bucket.
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram15 {
    edges: Vec<f64>,
    counts: Vec<u64>,
    sum: f64,
    total: u64,
}

impl Histogram15 {
    pub fn new(edges: Vec<f64>) -> Self {
        let buckets = edges.len() + 1;
        Histogram15 {
            edges,
            counts: vec![0; buckets],
            sum: 0.0,
            total: 0,
        }
    }

    pub fn record15(&mut self, value: f64) {
        let bucket = self
            .edges
            .iter()
            .position(|edge| value < *edge)
            .unwrap_or(self.edges.len());
        self.counts[bucket] += 1;
        self.sum += value;
        self.total += 1;
    }

    pub fn total15(&self) -> u64 {
        self.total
    }

    pub fn counts15(&self) -> &[u64] {
        &self.counts
    }

    pub fn average15(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.sum / self.total as f64
        }
    }

    /// Percentile estimate: the lower edge of the bucket
    /// where the cumulative count crosses the percentile
    /// (the first bucket reports its own lower bound 0
    /// shifted to the first edge when empty below).
    pub fn percentile15(&self, percentile: f64) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        let target = (percentile.clamp(0.0, 100.0) / 100.0) * self.total as f64;
        let mut cumulative = 0u64;
        for (bucket, &count) in self.counts.iter().enumerate() {
            cumulative += count;
            if (cumulative as f64) >= target {
                return if bucket == 0 {
                    self.edges.first().copied().unwrap_or(0.0) / 2.0
                } else if bucket <= self.edges.len() {
                    self.edges[bucket - 1]
                } else {
                    self.edges.last().copied().unwrap_or(0.0)
                };
            }
        }
        self.edges.last().copied().unwrap_or(0.0)
    }

    /// Merge another histogram with the same edges.
    /// Returns false on an edge mismatch.
    pub fn merge15(&mut self, other: &Histogram15) -> bool {
        if self.edges != other.edges {
            return false;
        }
        for (mine, theirs) in self.counts.iter_mut().zip(&other.counts) {
            *mine += theirs;
        }
        self.sum += other.sum;
        self.total += other.total;
        true
    }
}

/// One day's metric payload: named histograms plus
/// signpost interval totals.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricPayload15 {
    pub day: u32,
    pub histograms: Vec<(String, Histogram15)>,
    pub signpost_totals: Vec<(String, u64, u64)>, // name, count, total duration
}

/// The aggregated view across payloads.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregatedMetrics15 {
    pub days: u32,
    pub histograms: Vec<(String, Histogram15)>,
    pub signpost_totals: Vec<(String, u64, u64)>,
}

/// Aggregate payloads: histograms merge by name (edge
/// mismatches keep the first-seen histogram and count
/// the skip), signpost totals sum. Returns the
/// aggregate and the number of skipped histogram merges.
pub fn aggregate_payloads15(payloads: &[MetricPayload15]) -> (AggregatedMetrics15, u64) {
    let mut histograms: Vec<(String, Histogram15)> = Vec::new();
    let mut signposts: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut skipped = 0u64;
    for payload in payloads {
        for (name, histogram) in &payload.histograms {
            match histograms.iter_mut().find(|(n, _)| n == name) {
                Some((_, existing)) => {
                    if !existing.merge15(histogram) {
                        skipped += 1;
                    }
                }
                None => histograms.push((name.clone(), histogram.clone())),
            }
        }
        for (name, count, total) in &payload.signpost_totals {
            let entry = signposts.entry(name.clone()).or_insert((0, 0));
            entry.0 += count;
            entry.1 += total;
        }
    }
    (
        AggregatedMetrics15 {
            days: payloads.len() as u32,
            histograms,
            signpost_totals: signposts
                .into_iter()
                .map(|(name, (count, total))| (name, count, total))
                .collect(),
        },
        skipped,
    )
}

// ---------------------------------------------------------------------
// Symbolication
// ---------------------------------------------------------------------

/// One symbol in an image's symbol table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol15 {
    pub address: u64,
    pub name: String,
    /// Inline frames at this address, innermost first.
    pub inline_frames: Vec<String>,
}

/// One loaded image with its slide and symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSymbols15 {
    pub name: String,
    pub base: u64,
    pub size: u64,
    /// Preferred load address before the slide.
    pub preferred_base: u64,
    pub symbols: Vec<Symbol15>,
}

/// The result of symbolicating one address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbolication15 {
    pub image: String,
    /// Offset from the image base.
    pub offset: u64,
    /// Symbol name, when one covers the address.
    pub symbol: Option<String>,
    /// Offset from the symbol start.
    pub symbol_offset: u64,
    /// Inline frames, innermost first.
    pub inline_frames: Vec<String>,
}

/// Why symbolication failed outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolicationError15 {
    /// The address is in no loaded image.
    NoImage(u64),
}

/// A crash-report symbolicator over loaded images.
#[derive(Debug, Clone, Default)]
pub struct Symbolicator15 {
    images: Vec<ImageSymbols15>,
}

impl Symbolicator15 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an image; its symbols are sorted by address.
    pub fn add_image15(&mut self, mut image: ImageSymbols15) {
        image.symbols.sort_by_key(|s| s.address);
        self.images.push(image);
        self.images.sort_by_key(|i| i.base);
    }

    /// Symbolicate one runtime address: find the image,
    /// unslide to the preferred address space, and take
    /// the nearest symbol at or below it.
    pub fn symbolicate15(&self, address: u64) -> Result<Symbolication15, SymbolicationError15> {
        let image = self
            .images
            .iter()
            .find(|i| address >= i.base && address < i.base + i.size)
            .ok_or(SymbolicationError15::NoImage(address))?;
        let offset = address - image.base;
        let preferred = image.preferred_base + offset;
        let symbol = image
            .symbols
            .iter()
            .rev()
            .find(|s| s.address <= preferred);
        Ok(match symbol {
            Some(symbol) => Symbolication15 {
                image: image.name.clone(),
                offset,
                symbol: Some(symbol.name.clone()),
                symbol_offset: preferred - symbol.address,
                inline_frames: symbol.inline_frames.clone(),
            },
            None => Symbolication15 {
                image: image.name.clone(),
                offset,
                symbol: None,
                symbol_offset: 0,
                inline_frames: Vec::new(),
            },
        })
    }

    /// Symbolicate a backtrace, keeping failures as
    /// `Err` entries in place.
    pub fn symbolicate_backtrace15(
        &self,
        addresses: &[u64],
    ) -> Vec<Result<Symbolication15, SymbolicationError15>> {
        addresses.iter().map(|a| self.symbolicate15(*a)).collect()
    }

    pub fn image_count15(&self) -> usize {
        self.images.len()
    }
}

// ---------------------------------------------------------------------
// Energy log
// ---------------------------------------------------------------------

/// Subsystems an energy sample can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subsystem15 {
    Cpu,
    Gpu,
    Display,
    Network,
    Audio,
    Location,
    Other,
}

/// One energy sample: millijoules consumed by a
/// subsystem over a sampling interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnergySample15 {
    pub subsystem: Subsystem15,
    pub millijoules: u64,
    pub at: u64,
    pub interval_secs: u64,
}

/// An energy log: per-subsystem totals, duty cycles
/// (active seconds over the log span), and drain-rate
/// estimation.
#[derive(Debug, Clone, Default)]
pub struct EnergyLog15 {
    samples: Vec<EnergySample15>,
    totals: BTreeMap<Subsystem15, u64>,
    active_secs: BTreeMap<Subsystem15, u64>,
}

impl EnergyLog15 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record15(&mut self, sample: EnergySample15) {
        *self.totals.entry(sample.subsystem).or_insert(0) += sample.millijoules;
        if sample.millijoules > 0 {
            *self.active_secs.entry(sample.subsystem).or_insert(0) += sample.interval_secs;
        }
        self.samples.push(sample);
    }

    pub fn total_millijoules15(&self, subsystem: Subsystem15) -> u64 {
        self.totals.get(&subsystem).copied().unwrap_or(0)
    }

    pub fn grand_total15(&self) -> u64 {
        self.totals.values().sum()
    }

    /// Log span in seconds: last sample end minus first
    /// sample start.
    pub fn span_secs15(&self) -> u64 {
        if self.samples.is_empty() {
            return 0;
        }
        let start = self.samples.iter().map(|s| s.at).min().unwrap_or(0);
        let end = self
            .samples
            .iter()
            .map(|s| s.at + s.interval_secs)
            .max()
            .unwrap_or(0);
        end.saturating_sub(start)
    }

    /// Duty cycle: active seconds over the log span.
    pub fn duty_cycle15(&self, subsystem: Subsystem15) -> f64 {
        let span = self.span_secs15();
        if span == 0 {
            return 0.0;
        }
        self.active_secs.get(&subsystem).copied().unwrap_or(0) as f64 / span as f64
    }

    /// Drain rate in milliwatts (millijoules per second)
    /// over the log span.
    pub fn drain_rate_mw15(&self) -> f64 {
        let span = self.span_secs15();
        if span == 0 {
            return 0.0;
        }
        self.grand_total15() as f64 / span as f64
    }

    /// Estimated minutes to drain `battery_millijoules`
    /// at the measured rate; `None` when the rate is 0.
    pub fn minutes_to_empty15(&self, battery_millijoules: u64) -> Option<f64> {
        let rate = self.drain_rate_mw15();
        if rate <= 0.0 {
            None
        } else {
            Some(battery_millijoules as f64 / rate / 60.0)
        }
    }

    /// Subsystems ranked by total energy, largest first.
    pub fn top_consumers15(&self) -> Vec<(Subsystem15, u64)> {
        let mut ranked: Vec<(Subsystem15, u64)> =
            self.totals.iter().map(|(s, t)| (*s, *t)).collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signpost_interval_pairing_and_nesting() {
        let mut log = SignpostLog15::new();
        log.begin15("render", 1, 100);
        log.begin15("render", 1, 120);
        log.begin15("layout", 7, 130);
        let inner = log.end15("render", 1, 180).unwrap();
        assert_eq!(inner.depth, 1);
        assert_eq!(inner.duration15(), 60);
        let outer = log.end15("render", 1, 200).unwrap();
        assert_eq!(outer.depth, 0);
        assert_eq!(outer.duration15(), 100);
        assert_eq!(log.open_count15(), 1);
        // Orphan end.
        assert_eq!(log.end15("render", 99, 210), None);
        assert_eq!(log.orphan_ends15(), 1);
        log.event15();
        assert_eq!(log.event_count15(), 1);
    }

    #[test]
    fn signpost_stats_and_union() {
        let mut log = SignpostLog15::new();
        log.begin15("load", 1, 0);
        log.end15("load", 1, 50);
        log.begin15("load", 2, 100);
        log.begin15("load", 3, 120);
        log.end15("load", 3, 160);
        log.end15("load", 2, 200);
        let stats = log.stats15("load");
        assert_eq!(stats.count, 3);
        assert_eq!(stats.total_duration, 50 + 40 + 100);
        assert_eq!(stats.min_duration, 40);
        assert_eq!(stats.max_duration, 100);
        assert_eq!(stats.average15(), 63);
        // Union counts the nested span once: 50 + 100.
        assert_eq!(log.union_duration15("load"), 150);
        let empty = log.stats15("never");
        assert_eq!(empty.count, 0);
        assert_eq!(empty.average15(), 0);
    }

    #[test]
    fn histogram_buckets_and_percentiles() {
        let mut hist = Histogram15::new(vec![10.0, 20.0, 40.0]);
        for value in [5.0, 12.0, 18.0, 25.0, 25.0, 90.0] {
            hist.record15(value);
        }
        assert_eq!(hist.counts15(), &[1, 2, 2, 1]);
        assert_eq!(hist.total15(), 6);
        assert!((hist.average15() - 175.0 / 6.0).abs() < 1e-9);
        // p50: cumulative reaches 3 in bucket 1 -> edge 10.
        assert_eq!(hist.percentile15(50.0), 10.0);
        // p90: cumulative reaches 5.4 in bucket 3 -> edge 40.
        assert_eq!(hist.percentile15(90.0), 40.0);
        assert_eq!(hist.percentile15(0.0), 5.0);
    }

    #[test]
    fn histogram_merge_and_payload_aggregation() {
        let mut day1_hist = Histogram15::new(vec![10.0, 20.0]);
        day1_hist.record15(5.0);
        day1_hist.record15(15.0);
        let mut day2_hist = Histogram15::new(vec![10.0, 20.0]);
        day2_hist.record15(25.0);
        let mut bad_hist = Histogram15::new(vec![1.0]);
        bad_hist.record15(0.5);
        let payloads = vec![
            MetricPayload15 {
                day: 1,
                histograms: vec![("launch".into(), day1_hist)],
                signpost_totals: vec![("render".into(), 10, 500)],
            },
            MetricPayload15 {
                day: 2,
                histograms: vec![("launch".into(), day2_hist), ("other".into(), bad_hist.clone())],
                signpost_totals: vec![("render".into(), 5, 200)],
            },
            MetricPayload15 {
                day: 3,
                histograms: vec![("other".into(), Histogram15::new(vec![2.0]))],
                signpost_totals: vec![],
            },
        ];
        let (aggregate, skipped) = aggregate_payloads15(&payloads);
        assert_eq!(aggregate.days, 3);
        assert_eq!(skipped, 1, "the mismatched 'other' histogram is skipped");
        let launch = &aggregate.histograms.iter().find(|(n, _)| n == "launch").unwrap().1;
        assert_eq!(launch.counts15(), &[1, 1, 1]);
        assert_eq!(aggregate.signpost_totals, vec![("render".to_string(), 15, 700)]);
    }

    fn symbolicator() -> Symbolicator15 {
        let mut sym = Symbolicator15::new();
        sym.add_image15(ImageSymbols15 {
            name: "MyApp".into(),
            base: 0x1_0000_0000,
            size: 0x1_0000,
            preferred_base: 0x1_0000_0000,
            symbols: vec![
                Symbol15 {
                    address: 0x1_0000_1000,
                    name: "main".into(),
                    inline_frames: vec![],
                },
                Symbol15 {
                    address: 0x1_0000_2000,
                    name: "renderFrame".into(),
                    inline_frames: vec!["drawQuad".into(), "encode".into()],
                },
            ],
        });
        sym.add_image15(ImageSymbols15 {
            name: "UIKit".into(),
            base: 0x1_8000_0000,
            size: 0x10_0000,
            preferred_base: 0x1_8000_0000,
            symbols: vec![Symbol15 {
                address: 0x1_8000_5000,
                name: "-[UIView layoutSubviews]".into(),
                inline_frames: vec![],
            }],
        });
        sym
    }

    #[test]
    fn symbolication_nearest_symbol_and_slide() {
        let sym = symbolicator();
        let result = sym.symbolicate15(0x1_0000_2040).unwrap();
        assert_eq!(result.image, "MyApp");
        assert_eq!(result.symbol.as_deref(), Some("renderFrame"));
        assert_eq!(result.symbol_offset, 0x40);
        assert_eq!(result.inline_frames, vec!["drawQuad".to_string(), "encode".to_string()]);
        // Before the first symbol: image plus offset only.
        let result = sym.symbolicate15(0x1_0000_0800).unwrap();
        assert_eq!(result.symbol, None);
        assert_eq!(result.offset, 0x800);
        // Outside every image.
        assert_eq!(
            sym.symbolicate15(0xdead_0000),
            Err(SymbolicationError15::NoImage(0xdead_0000))
        );
    }

    #[test]
    fn symbolication_applies_slide() {
        let mut sym = Symbolicator15::new();
        // Loaded 0x4000 above its preferred base.
        sym.add_image15(ImageSymbols15 {
            name: "Lib".into(),
            base: 0x1_0000_4000,
            size: 0x1_0000,
            preferred_base: 0x1_0000_0000,
            symbols: vec![Symbol15 {
                address: 0x1_0000_1000,
                name: "work".into(),
                inline_frames: vec![],
            }],
        });
        let result = sym.symbolicate15(0x1_0000_5010).unwrap();
        assert_eq!(result.symbol.as_deref(), Some("work"));
        assert_eq!(result.symbol_offset, 0x10);
        assert_eq!(result.offset, 0x1010);
    }

    #[test]
    fn symbolication_backtrace_keeps_failures() {
        let sym = symbolicator();
        let frames = sym.symbolicate_backtrace15(&[0x1_8000_5000, 0x1234, 0x1_0000_1000]);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].as_ref().unwrap().symbol.as_deref(), Some("-[UIView layoutSubviews]"));
        assert!(frames[1].is_err());
        assert_eq!(frames[2].as_ref().unwrap().symbol.as_deref(), Some("main"));
    }

    #[test]
    fn energy_log_totals_and_drain() {
        let mut log = EnergyLog15::new();
        // 100 seconds of samples.
        for i in 0..10u64 {
            log.record15(EnergySample15 {
                subsystem: Subsystem15::Cpu,
                millijoules: 100,
                at: i * 10,
                interval_secs: 10,
            });
            log.record15(EnergySample15 {
                subsystem: Subsystem15::Display,
                millijoules: 50,
                at: i * 10,
                interval_secs: 10,
            });
        }
        assert_eq!(log.total_millijoules15(Subsystem15::Cpu), 1000);
        assert_eq!(log.grand_total15(), 1500);
        assert_eq!(log.span_secs15(), 100);
        assert_eq!(log.drain_rate_mw15(), 15.0);
        assert_eq!(log.minutes_to_empty15(54_000), Some(60.0));
        assert_eq!(log.duty_cycle15(Subsystem15::Cpu), 1.0);
        assert_eq!(log.duty_cycle15(Subsystem15::Gpu), 0.0);
        assert_eq!(
            log.top_consumers15(),
            vec![(Subsystem15::Cpu, 1000), (Subsystem15::Display, 500)]
        );
    }

    #[test]
    fn energy_log_partial_duty_cycle() {
        let mut log = EnergyLog15::new();
        log.record15(EnergySample15 {
            subsystem: Subsystem15::Network,
            millijoules: 10,
            at: 0,
            interval_secs: 10,
        });
        log.record15(EnergySample15 {
            subsystem: Subsystem15::Network,
            millijoules: 0,
            at: 10,
            interval_secs: 10,
        });
        log.record15(EnergySample15 {
            subsystem: Subsystem15::Network,
            millijoules: 10,
            at: 20,
            interval_secs: 10,
        });
        log.record15(EnergySample15 {
            subsystem: Subsystem15::Network,
            millijoules: 0,
            at: 30,
            interval_secs: 10,
        });
        assert_eq!(log.duty_cycle15(Subsystem15::Network), 0.5);
        let empty = EnergyLog15::new();
        assert_eq!(empty.minutes_to_empty15(1000), None);
        assert_eq!(empty.drain_rate_mw15(), 0.0);
    }
}
