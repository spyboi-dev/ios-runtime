//! Diagnostics round 13 (Milestone 116):
//! `Symbolicator13`, crash-report symbolication
//! (addresses resolved to binary images by load
//! range, nearest-symbol lookup with offsets,
//! inline frame expansion from inline records,
//! unsymbolicated frames reported with image
//! and offset); and `EnergyEstimator13`, energy
//! impact estimation (per-subsystem power draw
//! integrated over time, impact bands from
//! average power, top-contributor ranking,
//! battery-drain projection).

// ---------------------------------------------------------------------
// Crash report symbolication
// ---------------------------------------------------------------------

/// One loaded binary image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryImage13 {
    pub name: String,
    pub base: u64,
    pub size: u64,
    pub uuid: String,
}

/// One symbol in an image's symbol table
/// (offset from the image base).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol13 {
    pub offset: u64,
    pub name: String,
}

/// An inline record: the function inlined at a
/// call-site offset inside another symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineRecord13 {
    /// Offset of the call site within the image.
    pub call_offset: u64,
    /// The inlined function's name.
    pub inlinee: String,
    /// The symbol the call site sits in.
    pub container: String,
}

/// A symbolicated frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolicFrame13 {
    pub address: u64,
    pub image: Option<String>,
    /// Offset from the image base.
    pub image_offset: Option<u64>,
    /// Nearest symbol at or below the address.
    pub symbol: Option<String>,
    /// Bytes past the symbol start.
    pub symbol_offset: Option<u64>,
    /// Inlined functions at this address,
    /// innermost last.
    pub inlines: Vec<String>,
}

/// The symbolicator: images sorted by base,
/// symbols sorted by offset per image. Address
/// resolution binary-searches the image list,
/// then the image's symbols.
#[derive(Debug, Clone, Default)]
pub struct Symbolicator13 {
    images: Vec<BinaryImage13>,
    symbols: Vec<(String, Vec<Symbol13>)>,
    inlines: Vec<(String, Vec<InlineRecord13>)>,
}

impl Symbolicator13 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_image(&mut self, image: BinaryImage13) {
        self.images.push(image);
        self.images.sort_by_key(|i| i.base);
    }

    pub fn add_symbols(&mut self, image_uuid: &str, mut symbols: Vec<Symbol13>) {
        symbols.sort_by_key(|s| s.offset);
        self.symbols.push((image_uuid.to_string(), symbols));
    }

    pub fn add_inlines(&mut self, image_uuid: &str, records: Vec<InlineRecord13>) {
        self.inlines.push((image_uuid.to_string(), records));
    }

    fn image_for(&self, address: u64) -> Option<&BinaryImage13> {
        self.images
            .iter()
            .rev()
            .find(|i| address >= i.base && address < i.base + i.size)
    }

    /// Symbolicate one address. Addresses in no
    /// image come back with all fields None.
    pub fn symbolicate(&self, address: u64) -> SymbolicFrame13 {
        let image = match self.image_for(address) {
            Some(i) => i,
            None => {
                return SymbolicFrame13 {
                    address,
                    image: None,
                    image_offset: None,
                    symbol: None,
                    symbol_offset: None,
                    inlines: Vec::new(),
                }
            }
        };
        let offset = address - image.base;
        let mut symbol = None;
        let mut symbol_offset = None;
        if let Some((_, symbols)) = self.symbols.iter().find(|(uuid, _)| *uuid == image.uuid) {
            // Nearest symbol at or below the offset.
            let idx = symbols.partition_point(|s| s.offset <= offset);
            if idx > 0 {
                let s = &symbols[idx - 1];
                symbol = Some(s.name.clone());
                symbol_offset = Some(offset - s.offset);
            }
        }
        let mut inlines = Vec::new();
        if let Some((_, records)) = self.inlines.iter().find(|(uuid, _)| *uuid == image.uuid) {
            // Inline records whose call site is the
            // nearest at or below the offset within
            // the containing symbol.
            if let Some(sym_name) = &symbol {
                let mut applicable: Vec<&InlineRecord13> = records
                    .iter()
                    .filter(|r| r.container == *sym_name && r.call_offset <= offset)
                    .collect();
                applicable.sort_by_key(|r| r.call_offset);
                if let Some(last) = applicable.last() {
                    let call = last.call_offset;
                    inlines = applicable
                        .iter()
                        .filter(|r| r.call_offset == call)
                        .map(|r| r.inlinee.clone())
                        .collect();
                }
            }
        }
        SymbolicFrame13 {
            address,
            image: Some(image.name.clone()),
            image_offset: Some(offset),
            symbol,
            symbol_offset,
            inlines,
        }
    }

    /// Symbolicate a whole backtrace (return
    /// addresses; the first frame is the crash
    /// site as-is, later frames are return
    /// addresses and resolve one byte back so
    /// they land in the calling instruction).
    pub fn symbolicate_backtrace(&self, addresses: &[u64]) -> Vec<SymbolicFrame13> {
        addresses
            .iter()
            .enumerate()
            .map(|(i, addr)| {
                if i == 0 {
                    self.symbolicate(*addr)
                } else {
                    self.symbolicate(addr.saturating_sub(1))
                }
            })
            .collect()
    }
}

// ---------------------------------------------------------------------
// Energy impact estimation
// ---------------------------------------------------------------------

/// Power-consuming subsystems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subsystem13 {
    Cpu,
    Gpu,
    Network,
    Location,
    Display,
    Audio,
}

/// One power sample: instantaneous draw in
/// milliwatts per subsystem at a timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerSample13 {
    pub at_ms: u64,
    pub draws: Vec<(Subsystem13, u64)>,
}

/// Impact bands by average total power.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactBand13 {
    Low,
    Moderate,
    High,
    VeryHigh,
}

/// Per-subsystem energy totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnergyReport13 {
    /// Milliwatt-seconds per subsystem.
    pub per_subsystem_mws: Vec<(Subsystem13, u64)>,
    pub total_mws: u64,
    pub average_mw: u64,
    pub band: ImpactBand13,
    /// Subsystems ranked by energy, descending.
    pub ranking: Vec<Subsystem13>,
}

/// Energy estimation by trapezoidal integration
/// of power samples: between two samples the
/// draw is the mean of the endpoints. Bands:
/// under 200 mW Low, under 600 Moderate, under
/// 1200 High, else VeryHigh.
#[derive(Debug, Clone, Default)]
pub struct EnergyEstimator13 {
    samples: Vec<PowerSample13>,
}

impl EnergyEstimator13 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_sample(&mut self, sample: PowerSample13) {
        self.samples.push(sample);
        self.samples.sort_by_key(|s| s.at_ms);
    }

    fn draw_of(sample: &PowerSample13, subsystem: Subsystem13) -> u64 {
        sample
            .draws
            .iter()
            .find(|(s, _)| *s == subsystem)
            .map(|(_, mw)| *mw)
            .unwrap_or(0)
    }

    const SUBSYSTEMS: [Subsystem13; 6] = [
        Subsystem13::Cpu,
        Subsystem13::Gpu,
        Subsystem13::Network,
        Subsystem13::Location,
        Subsystem13::Display,
        Subsystem13::Audio,
    ];

    pub fn report(&self) -> EnergyReport13 {
        let mut per: Vec<(Subsystem13, u64)> = Self::SUBSYSTEMS
            .iter()
            .map(|s| (*s, 0))
            .collect();
        let mut duration_ms = 0u64;
        for pair in self.samples.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let dt = b.at_ms.saturating_sub(a.at_ms);
            duration_ms += dt;
            for (subsystem, total) in per.iter_mut() {
                let mean_mw = (Self::draw_of(a, *subsystem) + Self::draw_of(b, *subsystem)) / 2;
                *total += mean_mw * dt / 1000;
            }
        }
        let total_mws: u64 = per.iter().map(|(_, v)| *v).sum();
        let average_mw = if duration_ms > 0 {
            total_mws * 1000 / duration_ms
        } else {
            0
        };
        let band = if average_mw < 200 {
            ImpactBand13::Low
        } else if average_mw < 600 {
            ImpactBand13::Moderate
        } else if average_mw < 1200 {
            ImpactBand13::High
        } else {
            ImpactBand13::VeryHigh
        };
        let mut ranking: Vec<(Subsystem13, u64)> = per.clone();
        ranking.sort_by(|a, b| b.1.cmp(&a.1));
        EnergyReport13 {
            per_subsystem_mws: per,
            total_mws,
            average_mw,
            band,
            ranking: ranking.iter().map(|(s, _)| *s).collect(),
        }
    }

    /// Projected battery drain: hours until a
    /// battery of `capacity_mwh` empties at the
    /// measured average draw. None when no draw
    /// was measured.
    pub fn hours_until_empty(&self, capacity_mwh: u64) -> Option<f64> {
        let report = self.report();
        if report.average_mw == 0 {
            return None;
        }
        Some(capacity_mwh as f64 / report.average_mw as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbolicator() -> Symbolicator13 {
        let mut s = Symbolicator13::new();
        s.add_image(BinaryImage13 {
            name: "MyApp".to_string(),
            base: 0x1_0000_0000,
            size: 0x10_0000,
            uuid: "uuid-app".to_string(),
        });
        s.add_image(BinaryImage13 {
            name: "libSystem".to_string(),
            base: 0x1_8000_0000,
            size: 0x8_0000,
            uuid: "uuid-sys".to_string(),
        });
        s.add_symbols(
            "uuid-app",
            vec![
                Symbol13 { offset: 0x100, name: "main".to_string() },
                Symbol13 { offset: 0x400, name: "run".to_string() },
                Symbol13 { offset: 0x800, name: "draw".to_string() },
            ],
        );
        s.add_inlines(
            "uuid-app",
            vec![InlineRecord13 {
                call_offset: 0x480,
                inlinee: "clamp".to_string(),
                container: "run".to_string(),
            }],
        );
        s
    }

    #[test]
    fn symbolicate_resolves_image_and_nearest_symbol() {
        let s = symbolicator();
        let frame = s.symbolicate(0x1_0000_0000 + 0x450);
        assert_eq!(frame.image.as_deref(), Some("MyApp"));
        assert_eq!(frame.image_offset, Some(0x450));
        assert_eq!(frame.symbol.as_deref(), Some("run"));
        assert_eq!(frame.symbol_offset, Some(0x50));
        // Before the first symbol: image only.
        let early = s.symbolicate(0x1_0000_0000 + 0x40);
        assert_eq!(early.symbol, None);
        assert_eq!(early.image_offset, Some(0x40));
    }

    #[test]
    fn symbolicate_outside_images_is_blank() {
        let s = symbolicator();
        let frame = s.symbolicate(0xDEAD_0000);
        assert_eq!(frame.image, None);
        assert_eq!(frame.symbol, None);
    }

    #[test]
    fn inline_frames_expand_at_call_sites() {
        let s = symbolicator();
        let frame = s.symbolicate(0x1_0000_0000 + 0x490);
        assert_eq!(frame.inlines, vec!["clamp".to_string()]);
        // Before the call site, no inline.
        let before = s.symbolicate(0x1_0000_0000 + 0x470);
        assert!(before.inlines.is_empty());
    }

    #[test]
    fn backtrace_steps_return_addresses_back() {
        let s = symbolicator();
        // Return address 0x800 is the first byte
        // of `draw`; stepped back it belongs to
        // `run`.
        let frames = s.symbolicate_backtrace(&[0x1_0000_0000 + 0x810, 0x1_0000_0000 + 0x800]);
        assert_eq!(frames[0].symbol.as_deref(), Some("draw"));
        assert_eq!(frames[1].symbol.as_deref(), Some("run"));
    }

    fn sample(at: u64, cpu: u64, display: u64) -> PowerSample13 {
        PowerSample13 {
            at_ms: at,
            draws: vec![(Subsystem13::Cpu, cpu), (Subsystem13::Display, display)],
        }
    }

    #[test]
    fn energy_integrates_trapezoidally() {
        let mut e = EnergyEstimator13::new();
        e.add_sample(sample(0, 100, 300));
        e.add_sample(sample(10_000, 300, 300));
        // CPU mean 200 mW over 10 s = 2000 mWs;
        // display 300 mW = 3000 mWs.
        let report = e.report();
        assert_eq!(report.total_mws, 5_000);
        assert_eq!(report.average_mw, 500);
        assert_eq!(report.band, ImpactBand13::Moderate);
        assert_eq!(report.ranking[0], Subsystem13::Display);
        assert_eq!(report.ranking[1], Subsystem13::Cpu);
    }

    #[test]
    fn energy_bands_and_projection() {
        let mut e = EnergyEstimator13::new();
        e.add_sample(sample(0, 2_000, 0));
        e.add_sample(sample(60_000, 2_000, 0));
        let report = e.report();
        assert_eq!(report.band, ImpactBand13::VeryHigh);
        // 3000 mWh at 2000 mW lasts 1.5 hours.
        assert_eq!(e.hours_until_empty(3_000), Some(1.5));
        let empty = EnergyEstimator13::new();
        assert_eq!(empty.hours_until_empty(3_000), None);
        assert_eq!(empty.report().band, ImpactBand13::Low);
    }

    #[test]
    fn energy_missing_subsystems_draw_zero() {
        let mut e = EnergyEstimator13::new();
        e.add_sample(sample(0, 100, 0));
        e.add_sample(PowerSample13 {
            at_ms: 1_000,
            draws: vec![(Subsystem13::Network, 50)],
        });
        let report = e.report();
        // CPU: mean(100, 0) = 50 mWs; network:
        // mean(0, 50) = 25 mWs.
        let cpu = report
            .per_subsystem_mws
            .iter()
            .find(|(s, _)| *s == Subsystem13::Cpu)
            .unwrap()
            .1;
        let net = report
            .per_subsystem_mws
            .iter()
            .find(|(s, _)| *s == Subsystem13::Network)
            .unwrap()
            .1;
        assert_eq!(cpu, 50);
        assert_eq!(net, 25);
    }
}
