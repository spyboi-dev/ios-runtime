//! CAEmitterLayer: a mock particle emitter.
//!
//! A real emitter layer spawns GPU particles from its cells. This
//! one spawns them on the CPU: each cell has a birth rate and a
//! lifetime, the layer rate multiplies the cell rate, and
//! `advance` ages every particle and removes the dead ones.
//! Directions are deterministic — the spawn index cycles through
//! eight directions — so the same advance always gives the same
//! particles.

/// One emitter cell.
#[derive(Debug, Clone)]
pub struct CAEmitterCell {
    pub name: String,
    /// Particles per second from this cell, before the layer rate.
    pub birth_rate: f64,
    /// Seconds a particle lives.
    pub lifetime: f64,
    /// Starting speed in points per second.
    pub velocity: f64,
    /// Spread around the cell direction, in radians.
    pub emission_range: f64,
    pub scale: f64,
}

impl CAEmitterCell {
    pub fn new(name: &str, birth_rate: f64, lifetime: f64, velocity: f64) -> Self {
        Self {
            name: name.to_string(),
            birth_rate,
            lifetime,
            velocity,
            emission_range: std::f64::consts::PI * 2.0,
            scale: 1.0,
        }
    }
}

/// One live particle.
#[derive(Debug, Clone)]
pub struct Particle {
    pub cell: usize,
    pub age: f64,
    pub lifetime: f64,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

impl Particle {
    pub fn alive(&self) -> bool {
        self.age < self.lifetime
    }
}

/// An emitter layer.
#[derive(Debug, Default)]
pub struct CAEmitterLayer {
    pub cells: Vec<CAEmitterCell>,
    /// Multiplies every cell's birth rate. 0 stops emission.
    pub birth_rate: f64,
    pub emitter_x: f64,
    pub emitter_y: f64,
    particles: Vec<Particle>,
    spawn_accumulator: Vec<f64>,
    spawn_index: u64,
    time: f64,
}

impl CAEmitterLayer {
    pub fn new() -> Self {
        Self {
            cells: Vec::new(),
            birth_rate: 1.0,
            emitter_x: 0.0,
            emitter_y: 0.0,
            particles: Vec::new(),
            spawn_accumulator: Vec::new(),
            spawn_index: 0,
            time: 0.0,
        }
    }

    pub fn add_cell(&mut self, cell: CAEmitterCell) {
        self.cells.push(cell);
        self.spawn_accumulator.push(0.0);
    }

    pub fn set_emitter_position(&mut self, x: f64, y: f64) {
        self.emitter_x = x;
        self.emitter_y = y;
    }

    /// Advance the emitter by `dt` seconds: spawn new particles,
    /// age the live ones, remove the dead.
    pub fn advance(&mut self, dt: f64) {
        if dt <= 0.0 {
            return;
        }
        self.time += dt;
        for (index, cell) in self.cells.iter().enumerate() {
            self.spawn_accumulator[index] += cell.birth_rate * self.birth_rate * dt;
            let count = self.spawn_accumulator[index].floor() as u64;
            self.spawn_accumulator[index] -= count as f64;
            for _ in 0..count {
                // Deterministic: the spawn index cycles evenly
                // across the cell's emission range, so the same
                // advance always gives the same particles.
                let angle = ((self.spawn_index % 8) as f64 / 8.0) * cell.emission_range
                    - cell.emission_range / 2.0;
                let vx = cell.velocity * angle.cos();
                let vy = cell.velocity * angle.sin();
                self.particles.push(Particle {
                    cell: index,
                    age: 0.0,
                    lifetime: cell.lifetime,
                    x: self.emitter_x,
                    y: self.emitter_y,
                    vx,
                    vy,
                });
                self.spawn_index += 1;
            }
        }
        for particle in self.particles.iter_mut() {
            particle.age += dt;
            particle.x += particle.vx * dt;
            particle.y += particle.vy * dt;
        }
        self.particles.retain(|p| p.alive());
    }

    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }

    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    pub fn particles_for_cell(&self, cell: usize) -> usize {
        self.particles.iter().filter(|p| p.cell == cell).count()
    }

    pub fn time(&self) -> f64 {
        self.time
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emitter_spawns_and_ages_particles() {
        let mut layer = CAEmitterLayer::new();
        layer.set_emitter_position(100.0, 100.0);
        layer.add_cell(CAEmitterCell::new("spark", 10.0, 1.0, 50.0));
        layer.advance(0.5);
        assert_eq!(layer.particle_count(), 5);
        assert_eq!(layer.particles_for_cell(0), 5);
        // Every particle starts at the emitter position and moves.
        assert!(layer.particles().iter().all(|p| (p.x - 100.0).abs() <= 25.0 + 1e-9));
        layer.advance(0.6);
        // The first five are older than their 1 s lifetime now.
        assert_eq!(layer.particle_count(), 6);
        assert!((layer.time() - 1.1).abs() < 1e-9);
    }

    #[test]
    fn birth_rate_zero_spawns_nothing() {
        let mut layer = CAEmitterLayer::new();
        layer.birth_rate = 0.0;
        layer.add_cell(CAEmitterCell::new("spark", 100.0, 1.0, 50.0));
        layer.advance(1.0);
        assert_eq!(layer.particle_count(), 0);
        layer.advance(0.0);
        assert_eq!(layer.particle_count(), 0);
    }

    #[test]
    fn two_cells_spawn_independently() {
        let mut layer = CAEmitterLayer::new();
        layer.add_cell(CAEmitterCell::new("slow", 2.0, 10.0, 10.0));
        layer.add_cell(CAEmitterCell::new("fast", 20.0, 10.0, 10.0));
        layer.advance(1.0);
        assert_eq!(layer.particles_for_cell(0), 2);
        assert_eq!(layer.particles_for_cell(1), 20);
        assert_eq!(layer.particle_count(), 22);
    }
}
