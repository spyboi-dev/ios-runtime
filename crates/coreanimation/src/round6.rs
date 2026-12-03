
//! Round 6 additions (Milestone 85): a deterministic
//! CAEmitterLayer simulation (seeded xorshift RNG, fractional
//! birth accumulation, emission shapes and velocity cones,
//! sub-emitters that spawn while the parent lives and burst
//! on death, color and scale ramps over particle age, and a
//! particle cap with dropped accounting; the same seed and
//! step sequence replay to identical particles),
//! CAShapeLayer stroke trimming and dashing (arc-length
//! parameterization of lines and cubic curves, de Casteljau
//! splits at trim boundaries, dash intervals honoring
//! lineDashPhase with odd patterns doubled), a render-tree
//! flattening of the layer hierarchy (paint order, accumulated
//! opacity and frame offsets, masksToBounds clip
//! intersection, hidden subtrees skipped) with hit-testing
//! against presentation frames, and CATiledLayer tile
//! planning (level-of-detail selection by scale, visible tile
//! sets ordered by distance from the viewport center, fade-in
//! alpha over the fade duration).

use crate::{CALayer, LayerId};
use coregraphics::path::{CGPath, CGPathElement};
use coregraphics::{CGColor, CGPoint, CGRect, CGSize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Round6Error {
    InvalidEmitter(String),
    InvalidPath(String),
    InvalidTiles(String),
}

pub type Round6Result<T> = Result<T, Round6Error>;

// ---------- deterministic emitter simulation ----------

/// A xorshift64* generator: tiny, fast, and fully
/// deterministic for a given seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rng6 {
    state: u64,
}

impl Rng6 {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A uniform value in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A uniform value in [-range, range].
    pub fn jitter(&mut self, range: f64) -> f64 {
        (self.next_f64() * 2.0 - 1.0) * range
    }
}

/// Where new particles appear, relative to the emitter
/// position (CAEmitterLayer's emitterShape).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EmitterShape6 {
    Point,
    Line { length: f64 },
    Rectangle { width: f64, height: f64 },
    CircleOutline { radius: f64 },
    SphereOutline { radius: f64 },
}

/// One emitter cell (CAEmitterCell): birth rate, lifetime,
/// velocity cone, acceleration, spin, scale, color ramp, and
/// an optional sub-cell whose particles spawn from this
/// cell's particles.
#[derive(Debug, Clone, PartialEq)]
pub struct EmitterCell6 {
    pub name: String,
    pub birth_rate: f64,
    pub lifetime: f64,
    pub lifetime_range: f64,
    pub velocity: f64,
    pub velocity_range: f64,
    pub emission_longitude: f64,
    pub emission_range: f64,
    pub x_acceleration: f64,
    pub y_acceleration: f64,
    pub spin: f64,
    pub spin_range: f64,
    pub scale: f64,
    pub scale_speed: f64,
    pub color_start: [f32; 4],
    pub color_end: [f32; 4],
    pub sub_cell: Option<Box<EmitterCell6>>,
    /// Sub-particles spawned when a particle of this cell
    /// dies.
    pub burst_on_death: usize,
}

impl EmitterCell6 {
    pub fn new(name: &str, birth_rate: f64, lifetime: f64, velocity: f64) -> Self {
        Self {
            name: name.to_string(),
            birth_rate,
            lifetime,
            lifetime_range: 0.0,
            velocity,
            velocity_range: 0.0,
            emission_longitude: 0.0,
            emission_range: 0.0,
            x_acceleration: 0.0,
            y_acceleration: 0.0,
            spin: 0.0,
            spin_range: 0.0,
            scale: 1.0,
            scale_speed: 0.0,
            color_start: [1.0, 1.0, 1.0, 1.0],
            color_end: [1.0, 1.0, 1.0, 1.0],
            sub_cell: None,
            burst_on_death: 0,
        }
    }

    fn validate(&self) -> Round6Result<()> {
        if self.birth_rate < 0.0 {
            return Err(Round6Error::InvalidEmitter(format!(
                "cell {} has a negative birth rate",
                self.name
            )));
        }
        if self.lifetime <= 0.0 {
            return Err(Round6Error::InvalidEmitter(format!(
                "cell {} has a non-positive lifetime",
                self.name
            )));
        }
        if let Some(sub) = &self.sub_cell {
            sub.validate()?;
            if sub.sub_cell.is_some() {
                return Err(Round6Error::InvalidEmitter(
                    "sub-cells cannot themselves have sub-cells".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// One live particle.
#[derive(Debug, Clone, PartialEq)]
pub struct Particle6 {
    pub position: (f64, f64),
    pub velocity: (f64, f64),
    pub age: f64,
    pub lifetime: f64,
    pub angle: f64,
    pub spin: f64,
    pub scale: f64,
    pub color: [f32; 4],
    pub cell: usize,
    /// 0 for top-level particles, 1 for sub-emitter particles.
    pub generation: u8,
    sub_accumulator: f64,
}

impl Particle6 {
    /// Normalized age in [0, 1].
    pub fn progress(&self) -> f64 {
        if self.lifetime <= 0.0 {
            return 1.0;
        }
        (self.age / self.lifetime).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmitterStats6 {
    pub spawned: u64,
    pub died: u64,
    pub dropped_at_cap: u64,
    pub alive: usize,
}

/// A deterministic emitter simulation. Stepping with the
/// same seed and the same dt sequence always produces the
/// same particles.
#[derive(Debug, Clone, PartialEq)]
pub struct EmitterSim6 {
    rng: Rng6,
    position: (f64, f64),
    shape: EmitterShape6,
    cells: Vec<EmitterCell6>,
    accumulators: Vec<f64>,
    particles: Vec<Particle6>,
    max_particles: usize,
    spawned: u64,
    died: u64,
    dropped_at_cap: u64,
    time: f64,
}

impl EmitterSim6 {
    pub fn new(
        seed: u64,
        position: (f64, f64),
        shape: EmitterShape6,
        cells: Vec<EmitterCell6>,
        max_particles: usize,
    ) -> Round6Result<Self> {
        if cells.is_empty() {
            return Err(Round6Error::InvalidEmitter(
                "an emitter needs at least one cell".to_string(),
            ));
        }
        if max_particles == 0 {
            return Err(Round6Error::InvalidEmitter(
                "max_particles must be positive".to_string(),
            ));
        }
        for cell in &cells {
            cell.validate()?;
        }
        Ok(Self {
            rng: Rng6::new(seed),
            position,
            shape,
            accumulators: vec![0.0; cells.len()],
            cells,
            particles: Vec::new(),
            max_particles,
            spawned: 0,
            died: 0,
            dropped_at_cap: 0,
            time: 0.0,
        })
    }

    pub fn particles(&self) -> &[Particle6] {
        &self.particles
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    pub fn stats(&self) -> EmitterStats6 {
        EmitterStats6 {
            spawned: self.spawned,
            died: self.died,
            dropped_at_cap: self.dropped_at_cap,
            alive: self.particles.len(),
        }
    }

    fn spawn_position(&mut self) -> (f64, f64) {
        let (x, y) = self.position;
        match self.shape {
            EmitterShape6::Point => (x, y),
            EmitterShape6::Line { length } => {
                (x + self.rng.jitter(length / 2.0), y)
            }
            EmitterShape6::Rectangle { width, height } => (
                x + self.rng.jitter(width / 2.0),
                y + self.rng.jitter(height / 2.0),
            ),
            EmitterShape6::CircleOutline { radius }
            | EmitterShape6::SphereOutline { radius } => {
                let angle = self.rng.next_f64() * std::f64::consts::TAU;
                (x + angle.cos() * radius, y + angle.sin() * radius)
            }
        }
    }

    fn make_particle(
        &mut self,
        cell_index: usize,
        generation: u8,
        origin: (f64, f64),
    ) -> Particle6 {
        let cell = if generation == 0 {
            self.cells[cell_index].clone()
        } else {
            self.cells[cell_index]
                .sub_cell
                .as_ref()
                .expect("sub particle without a sub-cell")
                .as_ref()
                .clone()
        };
        let lifetime = (cell.lifetime + self.rng.jitter(cell.lifetime_range)).max(0.001);
        let speed = (cell.velocity + self.rng.jitter(cell.velocity_range)).max(0.0);
        let angle = cell.emission_longitude + self.rng.jitter(cell.emission_range);
        let spin = cell.spin + self.rng.jitter(cell.spin_range);
        Particle6 {
            position: origin,
            velocity: (angle.cos() * speed, angle.sin() * speed),
            age: 0.0,
            lifetime,
            angle: 0.0,
            spin,
            scale: cell.scale,
            color: cell.color_start,
            cell: cell_index,
            generation,
            sub_accumulator: 0.0,
        }
    }

    fn try_push(&mut self, particle: Particle6) {
        if self.particles.len() >= self.max_particles {
            self.dropped_at_cap += 1;
            return;
        }
        self.spawned += 1;
        self.particles.push(particle);
    }

    /// Advance the simulation by dt seconds: births (with
    /// fractional accumulation), integration, sub-emission,
    /// deaths, and death bursts.
    pub fn step(&mut self, dt: f64) -> Round6Result<()> {
        if dt < 0.0 {
            return Err(Round6Error::InvalidEmitter(
                "dt must not be negative".to_string(),
            ));
        }
        self.time += dt;
        // Births.
        for index in 0..self.cells.len() {
            self.accumulators[index] += self.cells[index].birth_rate * dt;
            let count = self.accumulators[index].floor() as usize;
            self.accumulators[index] -= count as f64;
            for _ in 0..count {
                let origin = self.spawn_position();
                let particle = self.make_particle(index, 0, origin);
                self.try_push(particle);
            }
        }
        // Sub-emission from living generation-0 particles.
        // Collect spawn requests first: making a particle
        // needs the RNG, which cannot borrow while the
        // particle list is borrowed.
        let mut requests: Vec<(usize, (f64, f64))> = Vec::new();
        for particle in self.particles.iter_mut() {
            if particle.generation != 0 {
                continue;
            }
            let Some(sub) = &self.cells[particle.cell].sub_cell else {
                continue;
            };
            particle.sub_accumulator += sub.birth_rate * dt;
            let count = particle.sub_accumulator.floor() as usize;
            particle.sub_accumulator -= count as f64;
            for _ in 0..count {
                requests.push((particle.cell, particle.position));
            }
        }
        for (cell_index, origin) in requests {
            let particle = self.make_particle(cell_index, 1, origin);
            self.try_push(particle);
        }
        // Integration and deaths.
        let mut bursts: Vec<Particle6> = Vec::new();
        let mut survivors: Vec<Particle6> = Vec::new();
        let particles = std::mem::take(&mut self.particles);
        for mut particle in particles {
            let cell = if particle.generation == 0 {
                &self.cells[particle.cell]
            } else {
                self.cells[particle.cell]
                    .sub_cell
                    .as_ref()
                    .expect("sub particle without a sub-cell")
            };
            particle.age += dt;
            particle.velocity.0 += cell.x_acceleration * dt;
            particle.velocity.1 += cell.y_acceleration * dt;
            particle.position.0 += particle.velocity.0 * dt;
            particle.position.1 += particle.velocity.1 * dt;
            particle.angle += particle.spin * dt;
            particle.scale = (particle.scale + cell.scale_speed * dt).max(0.0);
            let progress = particle.progress() as f32;
            for c in 0..4 {
                particle.color[c] =
                    cell.color_start[c] + (cell.color_end[c] - cell.color_start[c]) * progress;
            }
            if particle.age >= particle.lifetime {
                self.died += 1;
                if particle.generation == 0 && cell.burst_on_death > 0 && cell.sub_cell.is_some() {
                    let origin = particle.position;
                    let cell_index = particle.cell;
                    for _ in 0..cell.burst_on_death {
                        bursts.push(self.make_particle(cell_index, 1, origin));
                    }
                }
            } else {
                survivors.push(particle);
            }
        }
        self.particles = survivors;
        for particle in bursts {
            self.try_push(particle);
        }
        Ok(())
    }
}

// ---------- path arc length, trimming, and dashes ----------

/// One flattened segment with its arc-length span.
#[derive(Debug, Clone, PartialEq)]
enum Segment6 {
    Line { from: CGPoint, to: CGPoint },
    Cubic {
        from: CGPoint,
        c1: CGPoint,
        c2: CGPoint,
        to: CGPoint,
    },
}

impl Segment6 {
    fn start(&self) -> CGPoint {
        match self {
            Self::Line { from, .. } | Self::Cubic { from, .. } => *from,
        }
    }

    fn end(&self) -> CGPoint {
        match self {
            Self::Line { to, .. } | Self::Cubic { to, .. } => *to,
        }
    }

    fn point_at(&self, t: f64) -> CGPoint {
        match self {
            Self::Line { from, to } => CGPoint::new(
                (from.x as f64 + (to.x as f64 - from.x as f64) * t) as f32,
                (from.y as f64 + (to.y as f64 - from.y as f64) * t) as f32,
            ),
            Self::Cubic { from, c1, c2, to } => {
                let u = 1.0 - t;
                let x = u * u * u * from.x as f64
                    + 3.0 * u * u * t * c1.x as f64
                    + 3.0 * u * t * t * c2.x as f64
                    + t * t * t * to.x as f64;
                let y = u * u * u * from.y as f64
                    + 3.0 * u * u * t * c1.y as f64
                    + 3.0 * u * t * t * c2.y as f64
                    + t * t * t * to.y as f64;
                CGPoint::new(x as f32, y as f32)
            }
        }
    }

    fn length(&self) -> f64 {
        match self {
            Self::Line { from, to } => {
                let dx = to.x as f64 - from.x as f64;
                let dy = to.y as f64 - from.y as f64;
                (dx * dx + dy * dy).sqrt()
            }
            Self::Cubic { .. } => {
                // 64 chord subdivisions: deterministic and
                // accurate to well under a tenth of a percent
                // for the curve sizes layers use.
                let mut total = 0.0;
                let mut prev = self.point_at(0.0);
                for i in 1..=64 {
                    let p = self.point_at(i as f64 / 64.0);
                    let dx = p.x as f64 - prev.x as f64;
                    let dy = p.y as f64 - prev.y as f64;
                    total += (dx * dx + dy * dy).sqrt();
                    prev = p;
                }
                total
            }
        }
    }

    /// The parameter t at which the arc length from the
    /// segment start reaches `target` (bisection on the
    /// subdivided length).
    fn t_at_length(&self, target: f64) -> f64 {
        let total = self.length();
        if target <= 0.0 {
            return 0.0;
        }
        if target >= total {
            return 1.0;
        }
        match self {
            Self::Line { .. } => target / total,
            Self::Cubic { .. } => {
                let (mut lo, mut hi) = (0.0f64, 1.0f64);
                for _ in 0..40 {
                    let mid = (lo + hi) / 2.0;
                    if self.length_to(mid) < target {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                (lo + hi) / 2.0
            }
        }
    }

    fn length_to(&self, t: f64) -> f64 {
        let steps = 32;
        let mut total = 0.0;
        let mut prev = self.point_at(0.0);
        for i in 1..=steps {
            let p = self.point_at(t * i as f64 / steps as f64);
            let dx = p.x as f64 - prev.x as f64;
            let dy = p.y as f64 - prev.y as f64;
            total += (dx * dx + dy * dy).sqrt();
            prev = p;
        }
        total
    }

    /// Split at parameter t with de Casteljau: the first and
    /// second sub-segments.
    fn split(&self, t: f64) -> (Segment6, Segment6) {
        match self {
            Self::Line { from, to } => {
                let mid = self.point_at(t);
                (
                    Segment6::Line { from: *from, to: mid },
                    Segment6::Line { from: mid, to: *to },
                )
            }
            Self::Cubic { from, c1, c2, to } => {
                let lerp = |a: CGPoint, b: CGPoint| {
                    CGPoint::new(
                        (a.x as f64 + (b.x as f64 - a.x as f64) * t) as f32,
                        (a.y as f64 + (b.y as f64 - a.y as f64) * t) as f32,
                    )
                };
                let a = lerp(*from, *c1);
                let b = lerp(*c1, *c2);
                let c = lerp(*c2, *to);
                let d = lerp(a, b);
                let e = lerp(b, c);
                let f = lerp(d, e);
                (
                    Segment6::Cubic {
                        from: *from,
                        c1: a,
                        c2: d,
                        to: f,
                    },
                    Segment6::Cubic {
                        from: f,
                        c1: e,
                        c2: c,
                        to: *to,
                    },
                )
            }
        }
    }
}

/// Flatten a path into segments with subpath breaks marked.
/// ClosePath becomes a line back to the subpath start.
fn segments6(path: &CGPath) -> Vec<(Segment6, bool)> {
    let mut out: Vec<(Segment6, bool)> = Vec::new();
    let mut current: Option<CGPoint> = None;
    let mut subpath_start: Option<CGPoint> = None;
    let mut new_subpath = true;
    for element in path.elements() {
        match element {
            CGPathElement::MoveTo(p) => {
                current = Some(*p);
                subpath_start = Some(*p);
                new_subpath = true;
            }
            CGPathElement::LineTo(p) => {
                if let Some(from) = current {
                    out.push((Segment6::Line { from, to: *p }, new_subpath));
                    new_subpath = false;
                }
                current = Some(*p);
            }
            CGPathElement::QuadCurveTo(c, e) => {
                if let Some(from) = current {
                    // Elevate the quadratic to a cubic.
                    let c1 = CGPoint::new(
                        from.x + 2.0 / 3.0 * (c.x - from.x),
                        from.y + 2.0 / 3.0 * (c.y - from.y),
                    );
                    let c2 = CGPoint::new(
                        e.x + 2.0 / 3.0 * (c.x - e.x),
                        e.y + 2.0 / 3.0 * (c.y - e.y),
                    );
                    out.push((
                        Segment6::Cubic {
                            from,
                            c1,
                            c2,
                            to: *e,
                        },
                        new_subpath,
                    ));
                    new_subpath = false;
                }
                current = Some(*e);
            }
            CGPathElement::CurveTo(c1, c2, e) => {
                if let Some(from) = current {
                    out.push((
                        Segment6::Cubic {
                            from,
                            c1: *c1,
                            c2: *c2,
                            to: *e,
                        },
                        new_subpath,
                    ));
                    new_subpath = false;
                }
                current = Some(*e);
            }
            CGPathElement::ClosePath => {
                if let (Some(from), Some(start)) = (current, subpath_start) {
                    if from != start {
                        out.push((Segment6::Line { from, to: start }, new_subpath));
                        new_subpath = false;
                    }
                    current = Some(start);
                }
            }
        }
    }
    out
}

/// The total arc length of a path.
pub fn path_length6(path: &CGPath) -> f64 {
    segments6(path).iter().map(|(s, _)| s.length()).sum()
}

/// The point at an arc-length position along the path.
pub fn point_at_length6(path: &CGPath, position: f64) -> Option<CGPoint> {
    let mut remaining = position.max(0.0);
    let segments = segments6(path);
    for (segment, _) in &segments {
        let len = segment.length();
        if remaining <= len {
            return Some(segment.point_at(segment.t_at_length(remaining)));
        }
        remaining -= len;
    }
    segments.last().map(|(s, _)| s.end())
}

fn trim_absolute6(path: &CGPath, from: f64, to: f64) -> CGPath {
    let mut out = CGPath::new();
    let mut position = 0.0f64;
    let mut started = false;
    for (segment, _new_subpath) in segments6(path) {
        let len = segment.length();
        let seg_start = position;
        let seg_end = position + len;
        position = seg_end;
        if seg_end <= from || seg_start >= to || len == 0.0 {
            continue;
        }
        let local_from = (from - seg_start).max(0.0);
        let local_to = (to - seg_start).min(len);
        let t0 = segment.t_at_length(local_from);
        let t1 = segment.t_at_length(local_to);
        let (_, rest) = segment.split(t0);
        let (piece, _) = rest.split(if t0 >= 1.0 {
            0.0
        } else {
            (t1 - t0) / (1.0 - t0)
        });
        if !started || piece.start() != out.current_point().unwrap_or(piece.start()) {
            out.move_to(piece.start());
        }
        match piece {
            Segment6::Line { to, .. } => out.add_line_to(to),
            Segment6::Cubic { c1, c2, to, .. } => out.add_curve_to(c1, c2, to),
        }
        started = true;
    }
    out
}

/// Trim a path to the arc-length fraction range
/// [start, end], the way CAShapeLayer's strokeStart and
/// strokeEnd select the stroked portion. Fractions clamp to
/// [0, 1]; an empty range yields an empty path.
pub fn trim_path6(path: &CGPath, start: f64, end: f64) -> Round6Result<CGPath> {
    if !(0.0..=1.0).contains(&start) || !(0.0..=1.0).contains(&end) {
        return Err(Round6Error::InvalidPath(
            "trim fractions must lie in [0, 1]".to_string(),
        ));
    }
    if end < start {
        return Err(Round6Error::InvalidPath(
            "trim end precedes trim start".to_string(),
        ));
    }
    let total = path_length6(path);
    if total == 0.0 || start == end {
        return Ok(CGPath::new());
    }
    Ok(trim_absolute6(path, start * total, end * total))
}

/// The "on" intervals of a dash pattern along a path of the
/// given total length, in arc-length coordinates. The
/// pattern alternates on/off starting with on; an odd-length
/// pattern doubles (the CoreGraphics rule); `phase` shifts
/// the pattern so arc position 0 sits `phase` units into it.
pub fn dash_intervals6(
    total_length: f64,
    pattern: &[f64],
    phase: f64,
) -> Round6Result<Vec<(f64, f64)>> {
    if pattern.is_empty() {
        return Err(Round6Error::InvalidPath(
            "dash pattern must not be empty".to_string(),
        ));
    }
    if pattern.iter().any(|v| *v < 0.0) {
        return Err(Round6Error::InvalidPath(
            "dash pattern values must not be negative".to_string(),
        ));
    }
    let mut pattern: Vec<f64> = pattern.to_vec();
    if pattern.len() % 2 == 1 {
        let doubled = pattern.clone();
        pattern.extend(doubled);
    }
    let period: f64 = pattern.iter().sum();
    if period <= 0.0 {
        return Err(Round6Error::InvalidPath(
            "dash pattern period must be positive".to_string(),
        ));
    }
    if total_length <= 0.0 {
        return Ok(Vec::new());
    }
    // Position within the pattern at arc 0.
    let mut offset = phase % period;
    if offset < 0.0 {
        offset += period;
    }
    let mut intervals = Vec::new();
    let mut position = 0.0f64;
    let mut index = 0usize;
    // Advance to the pattern slot containing `offset`.
    let mut remaining_in_slot = pattern[0];
    while offset >= remaining_in_slot {
        offset -= remaining_in_slot;
        index = (index + 1) % pattern.len();
        remaining_in_slot = pattern[index];
    }
    remaining_in_slot -= offset;
    while position < total_length {
        let take = remaining_in_slot.min(total_length - position);
        if index % 2 == 0 && take > 0.0 {
            intervals.push((position, position + take));
        }
        position += take;
        index = (index + 1) % pattern.len();
        remaining_in_slot = pattern[index];
        if pattern[index] == 0.0 && take == 0.0 {
            // Zero-length slot: skip without stalling.
            continue;
        }
    }
    Ok(intervals)
}

/// The dash "on" portions of a path as separate subpaths.
pub fn dash_subpaths6(
    path: &CGPath,
    pattern: &[f64],
    phase: f64,
) -> Round6Result<Vec<CGPath>> {
    let total = path_length6(path);
    let intervals = dash_intervals6(total, pattern, phase)?;
    Ok(intervals
        .iter()
        .map(|(from, to)| trim_absolute6(path, *from, *to))
        .collect())
}

// ---------- render tree and hit testing ----------

/// One layer flattened into paint order with its accumulated
/// frame (in root coordinates), accumulated opacity, and the
/// clip rect imposed by masksToBounds ancestors.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderItem6 {
    pub layer_id: LayerId,
    pub frame: CGRect,
    pub opacity: f32,
    pub clip: Option<CGRect>,
    pub background_color: Option<CGColor>,
    pub corner_radius: f32,
    pub has_contents: bool,
    pub depth: usize,
}

fn intersect6(a: CGRect, b: CGRect) -> Option<CGRect> {
    let x0 = a.x().max(b.x());
    let y0 = a.y().max(b.y());
    let x1 = a.max_x().min(b.max_x());
    let y1 = a.max_y().min(b.max_y());
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some(CGRect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

/// Flatten a layer tree into paint order (a layer before its
/// sublayers, sublayers in order). Hidden subtrees are
/// skipped. Frames accumulate parent origins; opacity
/// accumulates by multiplication; a masksToBounds layer
/// clips its descendants to its frame.
pub fn flatten_render_tree6(root: &CALayer) -> Vec<RenderItem6> {
    fn walk(
        layer: &CALayer,
        origin: CGPoint,
        opacity: f32,
        clip: Option<CGRect>,
        depth: usize,
        out: &mut Vec<RenderItem6>,
    ) {
        if layer.hidden {
            return;
        }
        let frame = CGRect::new(
            origin.x + layer.frame.x(),
            origin.y + layer.frame.y(),
            layer.frame.width(),
            layer.frame.height(),
        );
        let effective_opacity = opacity * layer.opacity.clamp(0.0, 1.0);
        out.push(RenderItem6 {
            layer_id: layer.id,
            frame,
            opacity: effective_opacity,
            clip,
            background_color: layer.background_color,
            corner_radius: layer.corner_radius,
            has_contents: layer.contents.is_some(),
            depth,
        });
        let child_clip = if layer.masks_to_bounds {
            match clip {
                Some(existing) => intersect6(existing, frame),
                None => Some(frame),
            }
        } else {
            clip
        };
        if layer.masks_to_bounds && child_clip.is_none() {
            return;
        }
        for sublayer in &layer.sublayers {
            walk(
                sublayer,
                frame.origin,
                effective_opacity,
                child_clip,
                depth + 1,
                out,
            );
        }
    }
    let mut out = Vec::new();
    walk(root, CGPoint::new(0.0, 0.0), 1.0, None, 0, &mut out);
    out
}

/// Hit-test a point (in root coordinates) against the layer
/// tree, frontmost first. `presentation_frames` overrides
/// model frames with in-flight animated frames (in
/// superlayer coordinates, like CALayer.frame), the way
/// hit-testing a presentation layer sees animated positions.
/// A layer is hit when the point is inside its frame and
/// inside every clip imposed by masksToBounds ancestors.
pub fn hit_test6(
    root: &CALayer,
    point: CGPoint,
    presentation_frames: &HashMap<LayerId, CGRect>,
) -> Option<LayerId> {
    fn walk(
        layer: &CALayer,
        origin: CGPoint,
        clip: Option<CGRect>,
        point: CGPoint,
        presentation: &HashMap<LayerId, CGRect>,
    ) -> Option<LayerId> {
        if layer.hidden {
            return None;
        }
        let local_frame = presentation.get(&layer.id).copied().unwrap_or(layer.frame);
        let frame = CGRect::new(
            origin.x + local_frame.x(),
            origin.y + local_frame.y(),
            local_frame.width(),
            local_frame.height(),
        );
        let inside = frame.contains(point)
            && clip.map(|c| c.contains(point)).unwrap_or(true);
        let child_clip = if layer.masks_to_bounds {
            match clip {
                Some(existing) => intersect6(existing, frame),
                None => Some(frame),
            }
        } else {
            clip
        };
        // Frontmost sublayer first.
        for sublayer in layer.sublayers.iter().rev() {
            if let Some(hit) = walk(sublayer, frame.origin, child_clip, point, presentation) {
                return Some(hit);
            }
        }
        if inside {
            Some(layer.id)
        } else {
            None
        }
    }
    walk(root, CGPoint::new(0.0, 0.0), None, point, presentation_frames)
}

// ---------- tiled layer planning ----------

/// One tile of a tiled layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile6 {
    pub level: i32,
    pub col: u32,
    pub row: u32,
    /// The tile's rect in layer coordinates at level 0 scale.
    pub rect: CGRect,
    /// Distance from the viewport center; lower loads first.
    pub priority: f64,
}

/// Plans CATiledLayer tiles: level-of-detail selection from
/// a display scale, the visible tile set for a viewport, and
/// fade-in alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct TilePlanner6 {
    pub layer_size: CGSize,
    pub tile_size: f32,
    pub levels_of_detail: u32,
    pub levels_of_detail_bias: u32,
    pub fade_duration: f64,
}

impl TilePlanner6 {
    pub fn new(
        layer_size: CGSize,
        tile_size: f32,
        levels_of_detail: u32,
        levels_of_detail_bias: u32,
        fade_duration: f64,
    ) -> Round6Result<Self> {
        if tile_size <= 0.0 {
            return Err(Round6Error::InvalidTiles(
                "tile size must be positive".to_string(),
            ));
        }
        if layer_size.width <= 0.0 || layer_size.height <= 0.0 {
            return Err(Round6Error::InvalidTiles(
                "layer size must be positive".to_string(),
            ));
        }
        if levels_of_detail == 0 {
            return Err(Round6Error::InvalidTiles(
                "levels of detail must be at least 1".to_string(),
            ));
        }
        Ok(Self {
            layer_size,
            tile_size,
            levels_of_detail,
            levels_of_detail_bias,
            fade_duration: fade_duration.max(0.0),
        })
    }

    /// The level for a display scale: level L renders at
    /// 2^L. Levels range from -(levels_of_detail - 1) to
    /// +levels_of_detail_bias.
    pub fn level_for_scale(&self, scale: f32) -> i32 {
        if scale <= 0.0 {
            return 0;
        }
        let level = scale.log2().round() as i32;
        level.clamp(
            -(self.levels_of_detail as i32 - 1),
            self.levels_of_detail_bias as i32,
        )
    }

    fn scale_for_level(level: i32) -> f32 {
        2f32.powi(level)
    }

    /// Grid dimensions (columns, rows) at a level.
    pub fn grid(&self, level: i32) -> (u32, u32) {
        let scale = Self::scale_for_level(level);
        let tile_span = self.tile_size / scale;
        (
            (self.layer_size.width / tile_span).ceil() as u32,
            (self.layer_size.height / tile_span).ceil() as u32,
        )
    }

    /// The tiles intersecting a viewport (layer coordinates)
    /// at the level chosen for `scale`, ordered by distance
    /// from the viewport center so the most visible tiles
    /// load first.
    pub fn visible_tiles(&self, viewport: CGRect, scale: f32) -> Vec<Tile6> {
        let level = self.level_for_scale(scale);
        let level_scale = Self::scale_for_level(level);
        let tile_span = self.tile_size / level_scale;
        let (cols, rows) = self.grid(level);
        let center = viewport.center();
        let mut tiles = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                let rect = CGRect::new(
                    col as f32 * tile_span,
                    row as f32 * tile_span,
                    tile_span,
                    tile_span,
                );
                if !rect.intersects(&viewport) {
                    continue;
                }
                let tc = rect.center();
                let dx = tc.x as f64 - center.x as f64;
                let dy = tc.y as f64 - center.y as f64;
                tiles.push(Tile6 {
                    level,
                    col,
                    row,
                    rect,
                    priority: (dx * dx + dy * dy).sqrt(),
                });
            }
        }
        tiles.sort_by(|a, b| {
            a.priority
                .partial_cmp(&b.priority)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.row.cmp(&b.row))
                .then(a.col.cmp(&b.col))
        });
        tiles
    }

    /// Fade-in alpha for a tile loaded at `loaded_at`, seen
    /// at `now`.
    pub fn fade_alpha(&self, loaded_at: f64, now: f64) -> f32 {
        if self.fade_duration <= 0.0 {
            return 1.0;
        }
        ((now - loaded_at) / self.fade_duration).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(rate: f64, lifetime: f64, velocity: f64) -> EmitterCell6 {
        EmitterCell6::new("test", rate, lifetime, velocity)
    }

    #[test]
    fn emitter_is_deterministic_per_seed() {
        let build = |seed: u64| {
            let mut c = cell(30.0, 2.0, 50.0);
            c.velocity_range = 10.0;
            c.emission_range = 0.5;
            c.lifetime_range = 0.5;
            c.y_acceleration = -20.0;
            let mut sim = EmitterSim6::new(
                seed,
                (100.0, 100.0),
                EmitterShape6::Rectangle { width: 40.0, height: 10.0 },
                vec![c],
                500,
            )
            .unwrap();
            for _ in 0..20 {
                sim.step(0.05).unwrap();
            }
            sim
        };
        let a = build(42);
        let b = build(42);
        let c = build(43);
        assert_eq!(a.particles(), b.particles());
        assert_ne!(a.particles(), c.particles());
        let stats = a.stats();
        assert_eq!(stats.spawned - stats.died, stats.alive as u64);
        assert!(stats.alive > 0);
    }

    #[test]
    fn emitter_birth_accumulation_and_death() {
        // Rate 21/s, lifetime 10 s: one 1 s step spawns
        // exactly 21, none die.
        let mut sim = EmitterSim6::new(
            7,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![cell(21.0, 10.0, 0.0)],
            100,
        )
        .unwrap();
        sim.step(1.0).unwrap();
        assert_eq!(sim.stats().alive, 21);
        // Fractional accumulation: rate 10/s in 0.05 s steps
        // spawns 0,1,0,1... averaging 10/s.
        let mut sim = EmitterSim6::new(
            7,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![cell(10.0, 100.0, 0.0)],
            100,
        )
        .unwrap();
        sim.step(0.05).unwrap();
        assert_eq!(sim.stats().alive, 0);
        sim.step(0.05).unwrap();
        assert_eq!(sim.stats().alive, 1);
        for _ in 0..18 {
            sim.step(0.05).unwrap();
        }
        assert_eq!(sim.stats().alive, 10);
        // Death: lifetime 0.3 s, rate 100/s.
        let mut sim = EmitterSim6::new(
            7,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![cell(100.0, 0.3, 0.0)],
            1000,
        )
        .unwrap();
        for _ in 0..10 {
            sim.step(0.1).unwrap();
        }
        let stats = sim.stats();
        assert_eq!(stats.spawned, 100);
        assert!(stats.died >= 60, "{stats:?}");
        assert!(stats.alive <= 40, "{stats:?}");
    }

    #[test]
    fn emitter_cap_sub_emission_and_bursts() {
        // Cap: rate 1000/s, cap 10 -> most births dropped.
        let mut sim = EmitterSim6::new(
            1,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![cell(1000.0, 100.0, 0.0)],
            10,
        )
        .unwrap();
        sim.step(1.0).unwrap();
        assert_eq!(sim.stats().alive, 10);
        assert_eq!(sim.stats().dropped_at_cap, 990);

        // Sub-emission: parents emit children while alive and
        // burst 3 on death.
        let mut parent = cell(2.0, 0.5, 0.0);
        let mut sub = cell(10.0, 5.0, 5.0);
        sub.name = "sub".to_string();
        parent.sub_cell = Some(Box::new(sub));
        parent.burst_on_death = 3;
        let mut sim = EmitterSim6::new(
            3,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![parent],
            1000,
        )
        .unwrap();
        for _ in 0..20 {
            sim.step(0.1).unwrap();
        }
        let generations: Vec<u8> = sim.particles().iter().map(|p| p.generation).collect();
        assert!(generations.iter().any(|g| *g == 1), "no sub particles");
        let stats = sim.stats();
        assert_eq!(stats.spawned - stats.died, stats.alive as u64);

        // Validation.
        assert!(EmitterSim6::new(1, (0.0, 0.0), EmitterShape6::Point, vec![], 10).is_err());
        assert!(EmitterSim6::new(
            1,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![cell(-1.0, 1.0, 0.0)],
            10
        )
        .is_err());
        assert!(sim.step(-0.1).is_err());
    }

    #[test]
    fn emitter_integration_and_ramps() {
        let mut c = cell(1.0, 2.0, 10.0);
        c.emission_longitude = 0.0; // +x
        c.y_acceleration = -10.0;
        c.spin = 2.0;
        c.scale_speed = 0.5;
        c.color_start = [1.0, 0.0, 0.0, 1.0];
        c.color_end = [0.0, 0.0, 1.0, 0.0];
        let mut sim = EmitterSim6::new(
            5,
            (0.0, 0.0),
            EmitterShape6::Point,
            vec![c],
            10,
        )
        .unwrap();
        sim.step(1.0).unwrap();
        let p = &sim.particles()[0];
        // Spawned at step start, integrated for 1 s:
        // x = 10 * 1, y = -10 * 1 (semi-implicit: v updated
        // first, then position).
        assert!((p.position.0 - 10.0).abs() < 1e-9, "{p:?}");
        assert!((p.position.1 - -10.0).abs() < 1e-9, "{p:?}");
        assert!((p.angle - 2.0).abs() < 1e-9);
        assert!((p.scale - 1.5).abs() < 1e-9);
        // Halfway through life: color is the midpoint.
        assert!((p.color[0] - 0.5).abs() < 1e-6);
        assert!((p.color[2] - 0.5).abs() < 1e-6);
        assert!((p.color[3] - 0.5).abs() < 1e-6);
    }

    fn line_path() -> CGPath {
        let mut path = CGPath::new();
        path.move_to(CGPoint::new(0.0, 0.0));
        path.add_line_to(CGPoint::new(100.0, 0.0));
        path
    }

    #[test]
    fn path_length_and_trim() {
        let path = line_path();
        assert_eq!(path_length6(&path), 100.0);
        let trimmed = trim_path6(&path, 0.25, 0.75).unwrap();
        assert_eq!(path_length6(&trimmed), 50.0);
        assert_eq!(trimmed.current_point(), Some(CGPoint::new(75.0, 0.0)));
        let first = trimmed.elements()[0];
        assert_eq!(first, CGPathElement::MoveTo(CGPoint::new(25.0, 0.0)));

        // Cubic: symmetric curve, length near the chord sum;
        // the midpoint at half length is the curve midpoint.
        let mut curve = CGPath::new();
        curve.move_to(CGPoint::new(0.0, 0.0));
        curve.add_curve_to(
            CGPoint::new(0.0, 100.0),
            CGPoint::new(100.0, 100.0),
            CGPoint::new(100.0, 0.0),
        );
        let length = path_length6(&curve);
        // A half-ellipse with semi-axes 50 and 75 measures
        // about 200; the cubic arch matches closely.
        assert!(length > 190.0 && length < 210.0, "{length}");
        let mid = point_at_length6(&curve, length / 2.0).unwrap();
        // Cubic midpoint: (P0 + 3C1 + 3C2 + P3) / 8 = (50, 75).
        assert!((mid.x - 50.0).abs() < 0.5, "{mid:?}");
        assert!((mid.y - 75.0).abs() < 0.5, "{mid:?}");
        let half = trim_path6(&curve, 0.0, 0.5).unwrap();
        let half_end = half.current_point().unwrap();
        assert!((half_end.x - 50.0).abs() < 0.5, "{half_end:?}");
        assert!((half_end.y - 75.0).abs() < 0.5, "{half_end:?}");

        assert!(trim_path6(&path, 0.8, 0.2).is_err());
        assert!(trim_path6(&path, -0.1, 0.5).is_err());
        assert!(trim_path6(&path, 0.5, 0.5).unwrap().is_empty());
    }

    #[test]
    fn dash_intervals_and_subpaths() {
        // Pattern 10 on, 5 off over 100: 7 on-intervals.
        let intervals = dash_intervals6(100.0, &[10.0, 5.0], 0.0).unwrap();
        assert_eq!(intervals.len(), 7);
        assert_eq!(intervals[0], (0.0, 10.0));
        assert_eq!(intervals[1], (15.0, 25.0));
        assert_eq!(intervals[6], (90.0, 100.0));
        // Phase 5: arc 0 sits 5 into the on-slot, so the
        // first interval is 5 long.
        let phased = dash_intervals6(100.0, &[10.0, 5.0], 5.0).unwrap();
        assert_eq!(phased[0], (0.0, 5.0));
        assert_eq!(phased[1], (10.0, 20.0));
        // Phase into the off-slot: first interval starts at 3.
        let phased = dash_intervals6(100.0, &[10.0, 5.0], 12.0).unwrap();
        assert_eq!(phased[0], (3.0, 13.0));
        // Odd pattern doubles: [10] behaves as [10, 10].
        let odd = dash_intervals6(100.0, &[10.0], 0.0).unwrap();
        assert_eq!(odd.len(), 5);
        assert_eq!(odd[1], (20.0, 30.0));
        assert!(dash_intervals6(100.0, &[], 0.0).is_err());
        assert!(dash_intervals6(100.0, &[0.0, 0.0], 0.0).is_err());

        let path = line_path();
        let dashes = dash_subpaths6(&path, &[10.0, 5.0], 0.0).unwrap();
        assert_eq!(dashes.len(), 7);
        assert_eq!(path_length6(&dashes[0]), 10.0);
        assert_eq!(dashes[1].elements()[0], CGPathElement::MoveTo(CGPoint::new(15.0, 0.0)));
    }

    fn sample_tree() -> CALayer {
        let mut root = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 200.0, 200.0));
        let mut panel = CALayer::new(LayerId(2), "panel", CGRect::new(10.0, 10.0, 100.0, 100.0));
        panel.opacity = 0.5;
        panel.masks_to_bounds = true;
        let mut badge = CALayer::new(LayerId(3), "badge", CGRect::new(80.0, 80.0, 60.0, 60.0));
        badge.opacity = 0.5;
        let hidden = {
            let mut layer = CALayer::new(LayerId(4), "hidden", CGRect::new(0.0, 0.0, 50.0, 50.0));
            layer.hidden = true;
            layer
        };
        panel.add_sublayer(badge);
        panel.add_sublayer(hidden);
        root.add_sublayer(panel);
        root
    }

    #[test]
    fn render_tree_flattens_with_opacity_and_clips() {
        let root = sample_tree();
        let items = flatten_render_tree6(&root);
        assert_eq!(items.len(), 3); // hidden skipped
        assert_eq!(items[0].layer_id, LayerId(1));
        assert_eq!(items[1].layer_id, LayerId(2));
        assert_eq!(items[2].layer_id, LayerId(3));
        // Badge frame accumulates the panel origin.
        assert_eq!(items[2].frame, CGRect::new(90.0, 90.0, 60.0, 60.0));
        // Opacity accumulates: 0.5 * 0.5.
        assert_eq!(items[2].opacity, 0.25);
        // Panel masks to bounds: badge clip is the panel frame.
        assert_eq!(items[2].clip, Some(CGRect::new(10.0, 10.0, 100.0, 100.0)));
        assert_eq!(items[1].clip, None);
        assert_eq!(items[2].depth, 2);
    }

    #[test]
    fn hit_test_respects_clips_and_presentation_frames() {
        let root = sample_tree();
        let no_presentation = HashMap::new();
        // Inside the badge and inside the panel clip.
        assert_eq!(
            hit_test6(&root, CGPoint::new(100.0, 100.0), &no_presentation),
            Some(LayerId(3))
        );
        // Inside the badge frame but outside the panel clip:
        // the panel itself is not there either, so root wins.
        assert_eq!(
            hit_test6(&root, CGPoint::new(140.0, 140.0), &no_presentation),
            Some(LayerId(1))
        );
        // Panel area outside the badge.
        assert_eq!(
            hit_test6(&root, CGPoint::new(20.0, 20.0), &no_presentation),
            Some(LayerId(2))
        );
        // Outside everything.
        assert_eq!(
            hit_test6(&root, CGPoint::new(500.0, 500.0), &no_presentation),
            None
        );
        // Presentation frame: the badge is animating to
        // (10, 10) in panel coords, i.e. (20, 20) in root
        // coords, so (30, 30) now hits it and (100, 100)
        // falls back to the panel.
        let mut presentation = HashMap::new();
        presentation.insert(LayerId(3), CGRect::new(10.0, 10.0, 60.0, 60.0));
        assert_eq!(
            hit_test6(&root, CGPoint::new(30.0, 30.0), &presentation),
            Some(LayerId(3))
        );
        assert_eq!(
            hit_test6(&root, CGPoint::new(100.0, 100.0), &presentation),
            Some(LayerId(2))
        );
    }

    #[test]
    fn tile_planner_levels_and_visibility() {
        let planner = TilePlanner6::new(CGSize::new(1000.0, 800.0), 256.0, 3, 1, 0.25).unwrap();
        assert_eq!(planner.level_for_scale(1.0), 0);
        assert_eq!(planner.level_for_scale(2.0), 1);
        assert_eq!(planner.level_for_scale(0.5), -1);
        assert_eq!(planner.level_for_scale(0.1), -2); // clamped by levels_of_detail
        assert_eq!(planner.level_for_scale(8.0), 1); // clamped by bias
        assert_eq!(planner.grid(0), (4, 4));
        assert_eq!(planner.grid(-1), (2, 2));

        let viewport = CGRect::new(0.0, 0.0, 300.0, 300.0);
        let tiles = planner.visible_tiles(viewport, 1.0);
        // Tiles at (0,0),(1,0),(0,1),(1,1) intersect.
        assert_eq!(tiles.len(), 4);
        // Nearest to the viewport center (150,150) first:
        // tile (0,0) center (128,128) is closest.
        assert_eq!((tiles[0].col, tiles[0].row), (0, 0));
        assert!(tiles.windows(2).all(|w| w[0].priority <= w[1].priority));

        assert_eq!(planner.fade_alpha(10.0, 10.0), 0.0);
        assert_eq!(planner.fade_alpha(10.0, 10.125), 0.5);
        assert_eq!(planner.fade_alpha(10.0, 11.0), 1.0);
        assert!(TilePlanner6::new(CGSize::new(10.0, 10.0), 0.0, 1, 0, 0.0).is_err());
    }
}
