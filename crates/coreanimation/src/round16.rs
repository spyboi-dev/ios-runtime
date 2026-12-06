//! Round 16: emitter layer particles, replicator layer
//! transforms, shape layer path animation, and gradient
//! layer color stops.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round16Error {
    Emitter(String),
    Replicator(String),
    Shape(String),
    Gradient(String),
}

impl fmt::Display for Round16Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round16Error::Emitter(m) => write!(f, "emitter: {m}"),
            Round16Error::Replicator(m) => write!(f, "replicator: {m}"),
            Round16Error::Shape(m) => write!(f, "shape layer: {m}"),
            Round16Error::Gradient(m) => write!(f, "gradient layer: {m}"),
        }
    }
}

impl std::error::Error for Round16Error {}

pub type Round16Result<T> = Result<T, Round16Error>;

fn err_emitter(msg: &str) -> Round16Error {
    Round16Error::Emitter(msg.to_string())
}
fn err_replicator(msg: &str) -> Round16Error {
    Round16Error::Replicator(msg.to_string())
}
fn err_shape(msg: &str) -> Round16Error {
    Round16Error::Shape(msg.to_string())
}
fn err_gradient(msg: &str) -> Round16Error {
    Round16Error::Gradient(msg.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point16 {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba16 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------
// Emitter layer particles (CAEmitterLayer / CAEmitterCell)

#[derive(Debug, Clone, PartialEq)]
pub struct EmitterCell16 {
    pub birth_rate: f64,
    pub lifetime: f64,
    pub lifetime_range: f64,
    pub velocity: f64,
    pub velocity_range: f64,
    pub emission_longitude: f64,
    pub emission_range: f64,
    pub spin: f64,
    pub scale: f64,
    pub scale_speed: f64,
    pub alpha_speed: f64,
    pub color: Rgba16,
}

impl EmitterCell16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.birth_rate < 0.0 {
            return Err(err_emitter("birth rate must not be negative"));
        }
        if self.lifetime <= 0.0 {
            return Err(err_emitter("lifetime must be positive"));
        }
        if self.lifetime_range < 0.0 || self.velocity_range < 0.0 || self.emission_range < 0.0 {
            return Err(err_emitter("ranges must not be negative"));
        }
        if self.scale <= 0.0 {
            return Err(err_emitter("scale must be positive"));
        }
        Ok(())
    }

    pub fn steady_state_count16(&self) -> f64 {
        self.birth_rate * self.lifetime
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Particle16 {
    pub position: Point16,
    pub velocity: Point16,
    pub age: f64,
    pub lifetime: f64,
    pub spin: f64,
    pub scale: f64,
    pub alpha: f64,
}

#[derive(Debug, Clone)]
pub struct EmitterSim16 {
    cell: EmitterCell16,
    origin: Point16,
    particles: Vec<Particle16>,
    carry: f64,
    total_born: u64,
    state: u64,
}

impl EmitterSim16 {
    pub fn new(cell: EmitterCell16, origin: Point16, seed: u64) -> Round16Result<Self> {
        cell.validate16()?;
        Ok(Self {
            cell,
            origin,
            particles: Vec::new(),
            carry: 0.0,
            total_born: 0,
            state: seed.max(1),
        })
    }

    fn next_rand16(&mut self) -> f64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn step16(&mut self, dt: f64) -> Round16Result<()> {
        if dt < 0.0 {
            return Err(err_emitter("time step must not be negative"));
        }
        for particle in &mut self.particles {
            particle.age += dt;
            particle.position.x += particle.velocity.x * dt;
            particle.position.y += particle.velocity.y * dt;
            particle.scale = (self.cell.scale + self.cell.scale_speed * particle.age).max(0.0);
            particle.alpha = clamp01(self.cell.color.a + self.cell.alpha_speed * particle.age);
        }
        self.particles.retain(|p| p.age < p.lifetime);
        self.carry += self.cell.birth_rate * dt;
        let births = self.carry.floor() as u64;
        self.carry -= births as f64;
        for _ in 0..births {
            let angle = self.cell.emission_longitude
                + (self.next_rand16() - 0.5) * self.cell.emission_range;
            let speed = self.cell.velocity
                + (self.next_rand16() - 0.5) * self.cell.velocity_range;
            let lifetime = (self.cell.lifetime
                + (self.next_rand16() - 0.5) * self.cell.lifetime_range)
                .max(0.01);
            self.particles.push(Particle16 {
                position: self.origin,
                velocity: Point16 {
                    x: angle.cos() * speed,
                    y: angle.sin() * speed,
                },
                age: 0.0,
                lifetime,
                spin: self.cell.spin,
                scale: self.cell.scale,
                alpha: self.cell.color.a,
            });
            self.total_born += 1;
        }
        Ok(())
    }

    pub fn live_count16(&self) -> usize {
        self.particles.len()
    }

    pub fn total_born16(&self) -> u64 {
        self.total_born
    }

    pub fn particles16(&self) -> &[Particle16] {
        &self.particles
    }

    pub fn mean_alpha16(&self) -> f64 {
        if self.particles.is_empty() {
            return 0.0;
        }
        self.particles.iter().map(|p| p.alpha).sum::<f64>() / self.particles.len() as f64
    }
}

// ---------------------------------------------------------------------
// Replicator layer (CAReplicatorLayer)

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine16 {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Affine16 {
    pub fn identity16() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn translation16(tx: f64, ty: f64) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx,
            ty,
        }
    }

    pub fn rotation16(angle: f64) -> Self {
        Self {
            a: angle.cos(),
            b: angle.sin(),
            c: -angle.sin(),
            d: angle.cos(),
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn concat16(self, other: Affine16) -> Affine16 {
        Affine16 {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
            tx: self.tx * other.a + self.ty * other.c + other.tx,
            ty: self.tx * other.b + self.ty * other.d + other.ty,
        }
    }

    pub fn apply16(&self, p: Point16) -> Point16 {
        Point16 {
            x: p.x * self.a + p.y * self.c + self.tx,
            y: p.x * self.b + p.y * self.d + self.ty,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Replicator16 {
    pub instance_count: usize,
    pub instance_transform: Affine16,
    pub instance_delay: f64,
    pub instance_color: Rgba16,
    pub instance_red_offset: f64,
    pub instance_green_offset: f64,
    pub instance_blue_offset: f64,
    pub instance_alpha_offset: f64,
    pub preserves_depth: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReplicaInstance16 {
    pub index: usize,
    pub transform: Affine16,
    pub time_offset: f64,
    pub color: Rgba16,
}

impl Replicator16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.instance_count == 0 {
            return Err(err_replicator("instance count must be positive"));
        }
        if self.instance_delay < 0.0 {
            return Err(err_replicator("instance delay must not be negative"));
        }
        Ok(())
    }

    pub fn instances16(&self) -> Round16Result<Vec<ReplicaInstance16>> {
        self.validate16()?;
        let mut transform = Affine16::identity16();
        let mut instances = Vec::with_capacity(self.instance_count);
        for index in 0..self.instance_count {
            let color = Rgba16 {
                r: clamp01(self.instance_color.r + self.instance_red_offset * index as f64),
                g: clamp01(self.instance_color.g + self.instance_green_offset * index as f64),
                b: clamp01(self.instance_color.b + self.instance_blue_offset * index as f64),
                a: clamp01(self.instance_color.a + self.instance_alpha_offset * index as f64),
            };
            instances.push(ReplicaInstance16 {
                index,
                transform,
                time_offset: self.instance_delay * index as f64,
                color,
            });
            transform = transform.concat16(self.instance_transform);
        }
        Ok(instances)
    }

    pub fn instance_point16(&self, index: usize, point: Point16) -> Round16Result<Point16> {
        let instances = self.instances16()?;
        let instance = instances
            .get(index)
            .ok_or_else(|| err_replicator("instance index out of range"))?;
        Ok(instance.transform.apply16(point))
    }

    pub fn animation_time16(&self, index: usize, layer_time: f64) -> Round16Result<f64> {
        self.validate16()?;
        if index >= self.instance_count {
            return Err(err_replicator("instance index out of range"));
        }
        Ok(layer_time - self.instance_delay * index as f64)
    }
}

// ---------------------------------------------------------------------
// Shape layer path animation (CAShapeLayer)

#[derive(Debug, Clone, PartialEq)]
pub struct ShapePath16 {
    pub points: Vec<Point16>,
    pub closed: bool,
}

impl ShapePath16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.points.len() < 2 {
            return Err(err_shape("path needs at least two points"));
        }
        for p in &self.points {
            if !p.x.is_finite() || !p.y.is_finite() {
                return Err(err_shape("path point is not finite"));
            }
        }
        Ok(())
    }

    pub fn length16(&self) -> f64 {
        let mut total = 0.0;
        for pair in self.points.windows(2) {
            total += segment_len16(pair[0], pair[1]);
        }
        if self.closed && self.points.len() > 2 {
            total += segment_len16(*self.points.last().unwrap(), self.points[0]);
        }
        total
    }

    pub fn point_at16(&self, distance: f64) -> Round16Result<Point16> {
        self.validate16()?;
        let total = self.length16();
        if total <= 0.0 {
            return Err(err_shape("path has zero length"));
        }
        let mut remaining = distance.clamp(0.0, total);
        let count = self.points.len();
        let segments = if self.closed { count } else { count - 1 };
        for i in 0..segments {
            let a = self.points[i];
            let b = self.points[(i + 1) % count];
            let len = segment_len16(a, b);
            if remaining <= len {
                let t = if len == 0.0 { 0.0 } else { remaining / len };
                return Ok(Point16 {
                    x: a.x + (b.x - a.x) * t,
                    y: a.y + (b.y - a.y) * t,
                });
            }
            remaining -= len;
        }
        Ok(*self.points.last().unwrap())
    }

    pub fn resample16(&self, count: usize) -> Round16Result<Vec<Point16>> {
        if count < 2 {
            return Err(err_shape("resample count must be at least two"));
        }
        let total = self.length16();
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let d = if self.closed {
                total * i as f64 / count as f64
            } else {
                total * i as f64 / (count - 1) as f64
            };
            out.push(self.point_at16(d)?);
        }
        Ok(out)
    }

    pub fn trim16(&self, start: f64, end: f64) -> Round16Result<Vec<Point16>> {
        if !(0.0..=1.0).contains(&start) || !(0.0..=1.0).contains(&end) || end < start {
            return Err(err_shape("trim range must satisfy 0 <= start <= end <= 1"));
        }
        let total = self.length16();
        let from = start * total;
        let to = end * total;
        let mut out = vec![self.point_at16(from)?];
        let mut walked = 0.0;
        let count = self.points.len();
        let segments = if self.closed { count } else { count - 1 };
        for i in 0..segments {
            let a = self.points[i];
            let b = self.points[(i + 1) % count];
            let len = segment_len16(a, b);
            let seg_end = walked + len;
            if seg_end > from && seg_end < to {
                out.push(b);
            }
            walked = seg_end;
        }
        out.push(self.point_at16(to)?);
        Ok(out)
    }
}

fn segment_len16(a: Point16, b: Point16) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

pub fn morph_paths16(
    from: &ShapePath16,
    to: &ShapePath16,
    t: f64,
    samples: usize,
) -> Round16Result<Vec<Point16>> {
    if !(0.0..=1.0).contains(&t) {
        return Err(err_shape("morph parameter outside 0..=1"));
    }
    if from.closed != to.closed {
        return Err(err_shape("cannot morph open path to closed path"));
    }
    let a = from.resample16(samples)?;
    let b = to.resample16(samples)?;
    Ok(a.iter()
        .zip(b.iter())
        .map(|(p, q)| Point16 {
            x: p.x + (q.x - p.x) * t,
            y: p.y + (q.y - p.y) * t,
        })
        .collect())
}

// ---------------------------------------------------------------------
// Gradient layer (CAGradientLayer)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientType16 {
    Axial,
    Radial,
    Conic,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradientStop16 {
    pub color: Rgba16,
    pub location: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradientLayer16 {
    pub stops: Vec<GradientStop16>,
    pub start_point: Point16,
    pub end_point: Point16,
    pub gradient_type: GradientType16,
}

impl GradientLayer16 {
    pub fn validate16(&self) -> Round16Result<()> {
        if self.stops.len() < 2 {
            return Err(err_gradient("gradient needs at least two stops"));
        }
        let mut previous = f64::NEG_INFINITY;
        for stop in &self.stops {
            if !(0.0..=1.0).contains(&stop.location) {
                return Err(err_gradient("stop location outside 0..=1"));
            }
            if stop.location < previous {
                return Err(err_gradient("stop locations must be non-decreasing"));
            }
            previous = stop.location;
        }
        Ok(())
    }

    pub fn color_at16(&self, t: f64) -> Round16Result<Rgba16> {
        self.validate16()?;
        let t = clamp01(t);
        let first = &self.stops[0];
        let last = self.stops.last().unwrap();
        if t <= first.location {
            return Ok(first.color);
        }
        if t >= last.location {
            return Ok(last.color);
        }
        for pair in self.stops.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if t >= a.location && t <= b.location {
                let span = b.location - a.location;
                let local = if span == 0.0 {
                    0.0
                } else {
                    (t - a.location) / span
                };
                return Ok(lerp_rgba16(a.color, b.color, local));
            }
        }
        Ok(last.color)
    }

    pub fn parameter_at16(&self, point: Point16) -> Round16Result<f64> {
        self.validate16()?;
        match self.gradient_type {
            GradientType16::Axial => {
                let dx = self.end_point.x - self.start_point.x;
                let dy = self.end_point.y - self.start_point.y;
                let denom = dx * dx + dy * dy;
                if denom == 0.0 {
                    return Err(err_gradient("axial gradient has zero-length axis"));
                }
                let t = ((point.x - self.start_point.x) * dx
                    + (point.y - self.start_point.y) * dy)
                    / denom;
                Ok(clamp01(t))
            }
            GradientType16::Radial => {
                let radius = segment_len16(self.start_point, self.end_point);
                if radius == 0.0 {
                    return Err(err_gradient("radial gradient has zero radius"));
                }
                Ok(clamp01(segment_len16(self.start_point, point) / radius))
            }
            GradientType16::Conic => {
                let dx = point.x - self.start_point.x;
                let dy = point.y - self.start_point.y;
                if dx == 0.0 && dy == 0.0 {
                    return Ok(0.0);
                }
                let mut angle = dy.atan2(dx);
                if angle < 0.0 {
                    angle += std::f64::consts::TAU;
                }
                Ok(angle / std::f64::consts::TAU)
            }
        }
    }

    pub fn sample16(&self, point: Point16) -> Round16Result<Rgba16> {
        let t = self.parameter_at16(point)?;
        self.color_at16(t)
    }

    pub fn rasterize16(
        &self,
        width: usize,
        height: usize,
    ) -> Round16Result<Vec<Rgba16>> {
        if width == 0 || height == 0 {
            return Err(err_gradient("raster size must be nonzero"));
        }
        self.validate16()?;
        let mut pixels = Vec::with_capacity(width * height);
        for row in 0..height {
            for col in 0..width {
                let point = Point16 {
                    x: (col as f64 + 0.5) / width as f64,
                    y: (row as f64 + 0.5) / height as f64,
                };
                pixels.push(self.sample16(point)?);
            }
        }
        Ok(pixels)
    }
}

fn lerp_rgba16(a: Rgba16, b: Rgba16, t: f64) -> Rgba16 {
    Rgba16 {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell() -> EmitterCell16 {
        EmitterCell16 {
            birth_rate: 10.0,
            lifetime: 2.0,
            lifetime_range: 0.0,
            velocity: 5.0,
            velocity_range: 0.0,
            emission_longitude: 0.0,
            emission_range: 0.0,
            spin: 1.0,
            scale: 1.0,
            scale_speed: 0.5,
            alpha_speed: -0.25,
            color: Rgba16 {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
        }
    }

    #[test]
    fn emitter_births_and_steady_state() {
        let mut sim = EmitterSim16::new(cell(), Point16 { x: 0.0, y: 0.0 }, 42).unwrap();
        assert_eq!(cell().steady_state_count16(), 20.0);
        sim.step16(1.0).unwrap();
        assert_eq!(sim.total_born16(), 10);
        assert_eq!(sim.live_count16(), 10);
        sim.step16(1.0).unwrap();
        assert_eq!(sim.live_count16(), 20);
        sim.step16(1.0).unwrap();
        assert_eq!(sim.live_count16(), 20);
        assert_eq!(sim.total_born16(), 30);
    }

    #[test]
    fn emitter_particle_motion_and_fade() {
        let mut sim = EmitterSim16::new(cell(), Point16 { x: 0.0, y: 0.0 }, 7).unwrap();
        sim.step16(0.5).unwrap();
        assert_eq!(sim.particles16()[0].position, Point16 { x: 0.0, y: 0.0 });
        sim.step16(0.5).unwrap();
        let particle = &sim.particles16()[0];
        assert!((particle.position.x - 2.5).abs() < 1e-9);
        assert!((particle.position.y).abs() < 1e-9);
        assert!((particle.alpha - 0.875).abs() < 1e-9);
        assert!((particle.scale - 1.25).abs() < 1e-9);
        assert!(sim.mean_alpha16() > 0.0);
        assert!(sim.step16(-1.0).is_err());
    }

    #[test]
    fn emitter_deterministic_with_seed() {
        let mut ranged = cell();
        ranged.emission_range = 1.0;
        ranged.velocity_range = 2.0;
        ranged.lifetime_range = 0.5;
        let mut a = EmitterSim16::new(ranged.clone(), Point16 { x: 0.0, y: 0.0 }, 99).unwrap();
        let mut b = EmitterSim16::new(ranged, Point16 { x: 0.0, y: 0.0 }, 99).unwrap();
        a.step16(0.3).unwrap();
        b.step16(0.3).unwrap();
        assert_eq!(a.particles16(), b.particles16());
        assert!(EmitterSim16::new(
            EmitterCell16 {
                lifetime: 0.0,
                ..cell()
            },
            Point16 { x: 0.0, y: 0.0 },
            1
        )
        .is_err());
    }

    fn replicator() -> Replicator16 {
        Replicator16 {
            instance_count: 4,
            instance_transform: Affine16::translation16(10.0, 0.0),
            instance_delay: 0.25,
            instance_color: Rgba16 {
                r: 1.0,
                g: 0.5,
                b: 0.0,
                a: 1.0,
            },
            instance_red_offset: -0.2,
            instance_green_offset: 0.1,
            instance_blue_offset: 0.0,
            instance_alpha_offset: -0.1,
            preserves_depth: false,
        }
    }

    #[test]
    fn replicator_instances_accumulate() {
        let instances = replicator().instances16().unwrap();
        assert_eq!(instances.len(), 4);
        assert_eq!(instances[0].transform, Affine16::identity16());
        assert_eq!(instances[2].transform.tx, 20.0);
        assert_eq!(instances[3].time_offset, 0.75);
        assert!((instances[3].color.r - 0.4).abs() < 1e-9);
        assert!((instances[3].color.a - 0.7).abs() < 1e-9);
        assert_eq!(
            replicator()
                .instance_point16(1, Point16 { x: 1.0, y: 2.0 })
                .unwrap(),
            Point16 { x: 11.0, y: 2.0 }
        );
        assert_eq!(replicator().animation_time16(2, 5.0).unwrap(), 4.5);
        assert!(replicator().animation_time16(4, 5.0).is_err());
    }

    #[test]
    fn replicator_rotation_composes() {
        let mut rep = replicator();
        rep.instance_transform = Affine16::rotation16(std::f64::consts::FRAC_PI_2);
        let p = rep.instance_point16(1, Point16 { x: 1.0, y: 0.0 }).unwrap();
        assert!(p.x.abs() < 1e-9);
        assert!((p.y - 1.0).abs() < 1e-9);
        let mut bad = replicator();
        bad.instance_count = 0;
        assert!(bad.instances16().is_err());
    }

    fn square() -> ShapePath16 {
        ShapePath16 {
            points: vec![
                Point16 { x: 0.0, y: 0.0 },
                Point16 { x: 10.0, y: 0.0 },
                Point16 { x: 10.0, y: 10.0 },
                Point16 { x: 0.0, y: 10.0 },
            ],
            closed: true,
        }
    }

    #[test]
    fn shape_length_and_point_at() {
        let path = square();
        assert_eq!(path.length16(), 40.0);
        assert_eq!(
            path.point_at16(15.0).unwrap(),
            Point16 { x: 10.0, y: 5.0 }
        );
        assert_eq!(
            path.point_at16(35.0).unwrap(),
            Point16 { x: 0.0, y: 5.0 }
        );
        let samples = path.resample16(4).unwrap();
        assert_eq!(samples[1], Point16 { x: 10.0, y: 0.0 });
    }

    #[test]
    fn shape_trim_and_morph() {
        let path = square();
        let trimmed = path.trim16(0.0, 0.5).unwrap();
        assert_eq!(trimmed.first().unwrap(), &Point16 { x: 0.0, y: 0.0 });
        assert_eq!(trimmed.last().unwrap(), &Point16 { x: 10.0, y: 10.0 });
        assert!(path.trim16(0.6, 0.5).is_err());
        let bigger = ShapePath16 {
            points: square()
                .points
                .iter()
                .map(|p| Point16 {
                    x: p.x * 2.0,
                    y: p.y * 2.0,
                })
                .collect(),
            closed: true,
        };
        let mid = morph_paths16(&path, &bigger, 0.5, 4).unwrap();
        assert_eq!(mid[1], Point16 { x: 15.0, y: 0.0 });
        let open = ShapePath16 {
            points: vec![Point16 { x: 0.0, y: 0.0 }, Point16 { x: 1.0, y: 1.0 }],
            closed: false,
        };
        assert!(morph_paths16(&path, &open, 0.5, 4).is_err());
    }

    fn gradient(kind: GradientType16) -> GradientLayer16 {
        GradientLayer16 {
            stops: vec![
                GradientStop16 {
                    color: Rgba16 {
                        r: 1.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                    location: 0.0,
                },
                GradientStop16 {
                    color: Rgba16 {
                        r: 0.0,
                        g: 0.0,
                        b: 1.0,
                        a: 1.0,
                    },
                    location: 1.0,
                },
            ],
            start_point: Point16 { x: 0.0, y: 0.5 },
            end_point: Point16 { x: 1.0, y: 0.5 },
            gradient_type: kind,
        }
    }

    #[test]
    fn gradient_stop_interpolation() {
        let layer = gradient(GradientType16::Axial);
        let mid = layer.color_at16(0.5).unwrap();
        assert!((mid.r - 0.5).abs() < 1e-9);
        assert!((mid.b - 0.5).abs() < 1e-9);
        assert_eq!(layer.color_at16(-1.0).unwrap().r, 1.0);
        let sampled = layer.sample16(Point16 { x: 0.25, y: 0.9 }).unwrap();
        assert!((sampled.r - 0.75).abs() < 1e-9);
    }

    #[test]
    fn gradient_radial_and_conic() {
        let radial = gradient(GradientType16::Radial);
        assert_eq!(
            radial.parameter_at16(Point16 { x: 0.0, y: 0.5 }).unwrap(),
            0.0
        );
        assert_eq!(
            radial.parameter_at16(Point16 { x: 1.0, y: 0.5 }).unwrap(),
            1.0
        );
        let mut conic = gradient(GradientType16::Conic);
        conic.start_point = Point16 { x: 0.5, y: 0.5 };
        let quarter = conic.parameter_at16(Point16 { x: 0.5, y: 1.0 }).unwrap();
        assert!((quarter - 0.25).abs() < 1e-9);
        assert_eq!(
            conic.parameter_at16(Point16 { x: 0.5, y: 0.5 }).unwrap(),
            0.0
        );
    }

    #[test]
    fn gradient_validation_and_raster() {
        let mut bad = gradient(GradientType16::Axial);
        bad.stops[1].location = -0.5;
        assert!(bad.validate16().is_err());
        let pixels = gradient(GradientType16::Axial).rasterize16(2, 1).unwrap();
        assert_eq!(pixels.len(), 2);
        assert!(pixels[0].r > pixels[1].r);
        assert!(gradient(GradientType16::Axial).rasterize16(0, 1).is_err());
    }
}
