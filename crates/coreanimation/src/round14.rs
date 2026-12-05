//! Round 14: spring retargeting, contents geometry, animation
//! group synchronization, and shape-layer stroke animation.

use std::collections::HashSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round14Error {
    Spring(String),
    Contents(String),
    Group(String),
    Stroke(String),
}

impl fmt::Display for Round14Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round14Error::Spring(m) => write!(f, "spring: {m}"),
            Round14Error::Contents(m) => write!(f, "contents: {m}"),
            Round14Error::Group(m) => write!(f, "group: {m}"),
            Round14Error::Stroke(m) => write!(f, "stroke: {m}"),
        }
    }
}

impl std::error::Error for Round14Error {}

pub type Round14Result<T> = Result<T, Round14Error>;

fn err_spring(msg: &str) -> Round14Error {
    Round14Error::Spring(msg.to_string())
}
fn err_contents(msg: &str) -> Round14Error {
    Round14Error::Contents(msg.to_string())
}
fn err_group(msg: &str) -> Round14Error {
    Round14Error::Group(msg.to_string())
}
fn err_stroke(msg: &str) -> Round14Error {
    Round14Error::Stroke(msg.to_string())
}

fn finite(v: f64) -> bool {
    v.is_finite()
}

// ---------------------------------------------------------------------
// Springs with velocity-preserving retargeting

#[derive(Debug, Clone, PartialEq)]
pub struct Spring14 {
    pub mass: f64,
    pub stiffness: f64,
    pub damping: f64,
    pub position: f64,
    pub velocity: f64,
    pub target: f64,
    pub rest_delta: f64,
    pub rest_speed: f64,
}

impl Spring14 {
    pub fn new(
        mass: f64,
        stiffness: f64,
        damping: f64,
        position: f64,
        velocity: f64,
        target: f64,
    ) -> Round14Result<Self> {
        if !finite(mass) || mass <= 0.0 {
            return Err(err_spring("mass must be positive and finite"));
        }
        if !finite(stiffness) || stiffness <= 0.0 {
            return Err(err_spring("stiffness must be positive and finite"));
        }
        if !finite(damping) || damping < 0.0 {
            return Err(err_spring("damping must be finite and non-negative"));
        }
        if !finite(position) || !finite(velocity) || !finite(target) {
            return Err(err_spring("spring state must be finite"));
        }
        Ok(Spring14 {
            mass,
            stiffness,
            damping,
            position,
            velocity,
            target,
            rest_delta: 0.001,
            rest_speed: 0.001,
        })
    }

    pub fn omega14(&self) -> f64 {
        (self.stiffness / self.mass).sqrt()
    }

    pub fn damping_ratio14(&self) -> f64 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }

    pub fn is_settled14(&self) -> bool {
        (self.position - self.target).abs() <= self.rest_delta
            && self.velocity.abs() <= self.rest_speed
    }

    /// Exact damped-oscillator state after `dt`, without mutating
    /// the spring. Handles underdamped, critically damped, and
    /// overdamped regimes.
    pub fn sample_at14(&self, dt: f64) -> Round14Result<(f64, f64)> {
        if !finite(dt) || dt < 0.0 {
            return Err(err_spring("sample time must be finite and non-negative"));
        }
        if dt == 0.0 {
            return Ok((self.position, self.velocity));
        }
        let w = self.omega14();
        let z = self.damping_ratio14();
        let x0 = self.position - self.target;
        let v0 = self.velocity;
        let (x, v) = if z < 1.0 - 1e-12 {
            let wd = w * (1.0 - z * z).sqrt();
            let a = x0;
            let b = (v0 + z * w * x0) / wd;
            let decay = (-z * w * dt).exp();
            let cos = (wd * dt).cos();
            let sin = (wd * dt).sin();
            let x = decay * (a * cos + b * sin);
            let v = decay * ((b * wd - z * w * a) * cos + (-a * wd - z * w * b) * sin);
            (x, v)
        } else if z > 1.0 + 1e-12 {
            let root = (z * z - 1.0).sqrt();
            let r1 = -w * (z - root);
            let r2 = -w * (z + root);
            let c2 = (v0 - r1 * x0) / (r2 - r1);
            let c1 = x0 - c2;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        } else {
            let decay = (-w * dt).exp();
            let x = decay * (x0 + (v0 + w * x0) * dt);
            let v = decay * (v0 - w * (v0 + w * x0) * dt);
            (x, v)
        };
        Ok((self.target + x, v))
    }

    pub fn advance14(&mut self, dt: f64) -> Round14Result<bool> {
        let (position, velocity) = self.sample_at14(dt)?;
        self.position = position;
        self.velocity = velocity;
        if self.is_settled14() {
            self.position = self.target;
            self.velocity = 0.0;
            return Ok(true);
        }
        Ok(false)
    }

    /// Retarget while preserving position and velocity, as an
    /// interactive spring does when its destination changes.
    pub fn retarget14(&mut self, target: f64) -> Round14Result<f64> {
        if !finite(target) {
            return Err(err_spring("spring target must be finite"));
        }
        let velocity = self.velocity;
        self.target = target;
        Ok(velocity)
    }

    pub fn impulse14(&mut self, delta_velocity: f64) -> Round14Result<()> {
        if !finite(delta_velocity) {
            return Err(err_spring("impulse must be finite"));
        }
        self.velocity += delta_velocity;
        Ok(())
    }

    pub fn energy14(&self) -> f64 {
        let displacement = self.position - self.target;
        0.5 * self.mass * self.velocity * self.velocity
            + 0.5 * self.stiffness * displacement * displacement
    }

    pub fn settling_time14(&self, max_duration: f64, step: f64) -> Round14Result<Option<f64>> {
        if !finite(max_duration) || max_duration < 0.0 || !finite(step) || step <= 0.0 {
            return Err(err_spring("settling search bounds are invalid"));
        }
        let mut probe = self.clone();
        if probe.is_settled14() {
            return Ok(Some(0.0));
        }
        let mut t = 0.0;
        while t < max_duration {
            let dt = step.min(max_duration - t);
            if probe.advance14(dt)? {
                return Ok(Some(t + dt));
            }
            t += dt;
        }
        Ok(None)
    }
}

// ---------------------------------------------------------------------
// Contents gravity, contentsRect, and contentsCenter geometry

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect14 {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect14 {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Round14Result<Self> {
        if ![x, y, width, height].iter().all(|v| finite(*v)) || width < 0.0 || height < 0.0 {
            return Err(err_contents("rectangle values must be finite with non-negative size"));
        }
        Ok(Rect14 { x, y, width, height })
    }

    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }

    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentsGravity14 {
    Resize,
    ResizeAspect,
    ResizeAspectFill,
    Center,
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentsFilter14 {
    Nearest,
    Linear,
    Trilinear,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContentsSlice14 {
    pub source: Rect14,
    pub destination: Rect14,
    pub stretches_x: bool,
    pub stretches_y: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContentsGeometry14 {
    pub bounds: Rect14,
    pub contents_width: f64,
    pub contents_height: f64,
    /// Unit-space source crop.
    pub contents_rect: Rect14,
    /// Unit-space stretchable center inside `contents_rect`.
    pub contents_center: Rect14,
    pub contents_scale: f64,
}

impl ContentsGeometry14 {
    pub fn new(
        bounds: Rect14,
        contents_width: f64,
        contents_height: f64,
        contents_rect: Rect14,
        contents_center: Rect14,
        contents_scale: f64,
    ) -> Round14Result<Self> {
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return Err(err_contents("bounds must have positive size"));
        }
        if !finite(contents_width) || !finite(contents_height) || contents_width <= 0.0 || contents_height <= 0.0 {
            return Err(err_contents("contents size must be positive and finite"));
        }
        if contents_rect.x < 0.0
            || contents_rect.y < 0.0
            || contents_rect.width <= 0.0
            || contents_rect.height <= 0.0
            || contents_rect.max_x() > 1.0 + 1e-9
            || contents_rect.max_y() > 1.0 + 1e-9
        {
            return Err(err_contents("contentsRect must lie inside unit space"));
        }
        if contents_center.x < 0.0
            || contents_center.y < 0.0
            || contents_center.width < 0.0
            || contents_center.height < 0.0
            || contents_center.max_x() > 1.0 + 1e-9
            || contents_center.max_y() > 1.0 + 1e-9
        {
            return Err(err_contents("contentsCenter must lie inside unit space"));
        }
        if !finite(contents_scale) || contents_scale <= 0.0 {
            return Err(err_contents("contents scale must be positive and finite"));
        }
        Ok(ContentsGeometry14 {
            bounds,
            contents_width,
            contents_height,
            contents_rect,
            contents_center,
            contents_scale,
        })
    }

    pub fn source_rect14(&self) -> Rect14 {
        Rect14 {
            x: self.contents_rect.x * self.contents_width,
            y: self.contents_rect.y * self.contents_height,
            width: self.contents_rect.width * self.contents_width,
            height: self.contents_rect.height * self.contents_height,
        }
    }

    pub fn draw_rect14(&self, gravity: ContentsGravity14) -> Rect14 {
        let source = self.source_rect14();
        let bounds = self.bounds;
        let (width, height) = match gravity {
            ContentsGravity14::Resize => (bounds.width, bounds.height),
            ContentsGravity14::ResizeAspect => {
                let scale = (bounds.width / source.width).min(bounds.height / source.height);
                (source.width * scale, source.height * scale)
            }
            ContentsGravity14::ResizeAspectFill => {
                let scale = (bounds.width / source.width).max(bounds.height / source.height);
                (source.width * scale, source.height * scale)
            }
            _ => (source.width / self.contents_scale, source.height / self.contents_scale),
        };
        let x = match gravity {
            ContentsGravity14::Left | ContentsGravity14::TopLeft | ContentsGravity14::BottomLeft => bounds.x,
            ContentsGravity14::Right | ContentsGravity14::TopRight | ContentsGravity14::BottomRight => {
                bounds.max_x() - width
            }
            _ => bounds.x + (bounds.width - width) / 2.0,
        };
        let y = match gravity {
            ContentsGravity14::Top | ContentsGravity14::TopLeft | ContentsGravity14::TopRight => bounds.y,
            ContentsGravity14::Bottom | ContentsGravity14::BottomLeft | ContentsGravity14::BottomRight => {
                bounds.max_y() - height
            }
            _ => bounds.y + (bounds.height - height) / 2.0,
        };
        Rect14 { x, y, width, height }
    }

    /// Nine-part contentsCenter slices. Fixed edges keep their
    /// source size in points, capped so opposite edges cannot
    /// overlap; the center absorbs the remaining bounds.
    pub fn nine_slices14(&self) -> Vec<ContentsSlice14> {
        let source = self.source_rect14();
        let center = self.contents_center;
        let sx = [
            source.x,
            source.x + center.x * source.width,
            source.x + center.max_x() * source.width,
            source.max_x(),
        ];
        let sy = [
            source.y,
            source.y + center.y * source.height,
            source.y + center.max_y() * source.height,
            source.max_y(),
        ];
        let left = ((sx[1] - sx[0]) / self.contents_scale).min(self.bounds.width / 2.0);
        let right = ((sx[3] - sx[2]) / self.contents_scale).min(self.bounds.width / 2.0);
        let top = ((sy[1] - sy[0]) / self.contents_scale).min(self.bounds.height / 2.0);
        let bottom = ((sy[3] - sy[2]) / self.contents_scale).min(self.bounds.height / 2.0);
        let dx = [
            self.bounds.x,
            self.bounds.x + left,
            self.bounds.max_x() - right,
            self.bounds.max_x(),
        ];
        let dy = [
            self.bounds.y,
            self.bounds.y + top,
            self.bounds.max_y() - bottom,
            self.bounds.max_y(),
        ];
        let mut slices = Vec::with_capacity(9);
        for row in 0..3 {
            for col in 0..3 {
                slices.push(ContentsSlice14 {
                    source: Rect14 {
                        x: sx[col],
                        y: sy[row],
                        width: sx[col + 1] - sx[col],
                        height: sy[row + 1] - sy[row],
                    },
                    destination: Rect14 {
                        x: dx[col],
                        y: dy[row],
                        width: dx[col + 1] - dx[col],
                        height: dy[row + 1] - dy[row],
                    },
                    stretches_x: col == 1,
                    stretches_y: row == 1,
                });
            }
        }
        slices
    }

    pub fn snapped_rect14(&self, rect: Rect14, display_scale: f64) -> Round14Result<Rect14> {
        if !finite(display_scale) || display_scale <= 0.0 {
            return Err(err_contents("display scale must be positive and finite"));
        }
        let snap = |v: f64| (v * display_scale).round() / display_scale;
        let x = snap(rect.x);
        let y = snap(rect.y);
        Ok(Rect14 {
            x,
            y,
            width: snap(rect.max_x()) - x,
            height: snap(rect.max_y()) - y,
        })
    }

    pub fn recommended_filter14(&self, gravity: ContentsGravity14) -> ContentsFilter14 {
        let draw = self.draw_rect14(gravity);
        let source = self.source_rect14();
        let scale = (draw.width * self.contents_scale / source.width)
            .min(draw.height * self.contents_scale / source.height);
        if scale < 0.5 {
            ContentsFilter14::Trilinear
        } else if scale < 1.0 {
            ContentsFilter14::Linear
        } else if scale >= 2.0 {
            ContentsFilter14::Nearest
        } else {
            ContentsFilter14::Linear
        }
    }
}

// ---------------------------------------------------------------------
// Animation group synchronization

#[derive(Debug, Clone, PartialEq)]
pub struct GroupMember14 {
    pub id: String,
    pub begin: f64,
    pub duration: f64,
    /// None repeats forever.
    pub repeat_count: Option<f64>,
    pub autoreverse: bool,
    pub speed: f64,
    pub fill_before: bool,
    pub fill_after: bool,
}

impl GroupMember14 {
    pub fn new(id: &str, begin: f64, duration: f64) -> Self {
        GroupMember14 {
            id: id.to_string(),
            begin,
            duration,
            repeat_count: Some(1.0),
            autoreverse: false,
            speed: 1.0,
            fill_before: false,
            fill_after: false,
        }
    }

    pub fn repeats(mut self, count: f64, autoreverse: bool) -> Self {
        self.repeat_count = Some(count);
        self.autoreverse = autoreverse;
        self
    }

    pub fn fills(mut self, before: bool, after: bool) -> Self {
        self.fill_before = before;
        self.fill_after = after;
        self
    }

    fn total_duration(&self) -> Option<f64> {
        self.repeat_count.map(|count| self.duration * count / self.speed)
    }

    fn end_time(&self) -> Option<f64> {
        self.total_duration().map(|total| self.begin + total)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemberSample14 {
    pub id: String,
    pub active: bool,
    pub phase: Option<f64>,
    pub cycle: u64,
    pub finished: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimationGroup14 {
    pub members: Vec<GroupMember14>,
    pub speed: f64,
    pub duration: Option<f64>,
}

impl AnimationGroup14 {
    pub fn new(members: Vec<GroupMember14>) -> Round14Result<Self> {
        let mut seen = HashSet::new();
        for member in &members {
            if member.id.trim().is_empty() || !seen.insert(member.id.clone()) {
                return Err(err_group("group member ids must be unique and non-empty"));
            }
            if !finite(member.begin) || member.begin < 0.0 {
                return Err(err_group("member begin time is invalid"));
            }
            if !finite(member.duration) || member.duration <= 0.0 {
                return Err(err_group("member duration must be positive"));
            }
            if !finite(member.speed) || member.speed <= 0.0 {
                return Err(err_group("member speed must be positive"));
            }
            if let Some(count) = member.repeat_count {
                if !finite(count) || count <= 0.0 {
                    return Err(err_group("member repeat count must be positive"));
                }
            }
        }
        Ok(AnimationGroup14 {
            members,
            speed: 1.0,
            duration: None,
        })
    }

    pub fn end_time14(&self) -> Option<f64> {
        if let Some(duration) = self.duration {
            return Some(duration / self.speed);
        }
        let mut end = 0.0f64;
        for member in &self.members {
            end = end.max(member.end_time()?);
        }
        Some(end / self.speed)
    }

    fn sample_member(&self, member: &GroupMember14, group_time: f64) -> MemberSample14 {
        let local = group_time * self.speed;
        if local < member.begin {
            return MemberSample14 {
                id: member.id.clone(),
                active: member.fill_before,
                phase: member.fill_before.then_some(0.0),
                cycle: 0,
                finished: false,
            };
        }
        let elapsed = (local - member.begin) * member.speed;
        if let Some(count) = member.repeat_count {
            let total = member.duration * count;
            if elapsed >= total {
                let whole_cycles = count.floor() as u64;
                let fractional = count.fract();
                let end_phase = if fractional == 0.0 {
                    if member.autoreverse && whole_cycles % 2 == 1 {
                        0.0
                    } else {
                        1.0
                    }
                } else {
                    let phase = fractional;
                    if member.autoreverse && whole_cycles % 2 == 1 {
                        1.0 - phase
                    } else {
                        phase
                    }
                };
                return MemberSample14 {
                    id: member.id.clone(),
                    active: member.fill_after,
                    phase: member.fill_after.then_some(end_phase),
                    cycle: whole_cycles,
                    finished: true,
                };
            }
        }
        let cycle = (elapsed / member.duration).floor() as u64;
        let mut phase = (elapsed % member.duration) / member.duration;
        if member.autoreverse && cycle % 2 == 1 {
            phase = 1.0 - phase;
        }
        MemberSample14 {
            id: member.id.clone(),
            active: true,
            phase: Some(phase),
            cycle,
            finished: false,
        }
    }

    pub fn sample14(&self, group_time: f64) -> Round14Result<Vec<MemberSample14>> {
        if !finite(group_time) || group_time < 0.0 {
            return Err(err_group("group time must be finite and non-negative"));
        }
        if let Some(duration) = self.duration {
            if group_time * self.speed > duration {
                return Ok(self
                    .members
                    .iter()
                    .map(|m| {
                        let mut sample = self.sample_member(m, duration / self.speed);
                        sample.finished = true;
                        sample
                    })
                    .collect());
            }
        }
        Ok(self.members.iter().map(|m| self.sample_member(m, group_time)).collect())
    }

    pub fn completion_events14(&self, until: f64) -> Vec<(f64, String)> {
        let mut events: Vec<(f64, String)> = self
            .members
            .iter()
            .filter_map(|m| m.end_time().map(|t| (t / self.speed, m.id.clone())))
            .filter(|(t, _)| *t <= until)
            .collect();
        events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
        events
    }

    pub fn synchronized14(&self, group_time: f64) -> Round14Result<bool> {
        Ok(self.sample14(group_time)?.iter().all(|s| s.active))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupClock14 {
    pub group: AnimationGroup14,
    accumulated: f64,
    resumed_at: Option<f64>,
}

impl GroupClock14 {
    pub fn new(group: AnimationGroup14) -> Self {
        GroupClock14 {
            group,
            accumulated: 0.0,
            resumed_at: None,
        }
    }

    pub fn resume14(&mut self, wall_time: f64) -> Round14Result<()> {
        if !finite(wall_time) {
            return Err(err_group("wall time must be finite"));
        }
        if self.resumed_at.is_none() {
            self.resumed_at = Some(wall_time);
        }
        Ok(())
    }

    pub fn pause14(&mut self, wall_time: f64) -> Round14Result<f64> {
        let now = self.group_time14(wall_time)?;
        self.accumulated = now;
        self.resumed_at = None;
        Ok(now)
    }

    pub fn group_time14(&self, wall_time: f64) -> Round14Result<f64> {
        if !finite(wall_time) {
            return Err(err_group("wall time must be finite"));
        }
        match self.resumed_at {
            Some(start) => {
                if wall_time < start {
                    return Err(err_group("wall time moved backwards"));
                }
                Ok(self.accumulated + wall_time - start)
            }
            None => Ok(self.accumulated),
        }
    }

    pub fn sample_at_wall14(&self, wall_time: f64) -> Round14Result<Vec<MemberSample14>> {
        self.group.sample14(self.group_time14(wall_time)?)
    }
}

// ---------------------------------------------------------------------
// Shape-layer stroke windows and dash animation

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt14 {
    pub x: f64,
    pub y: f64,
}

impl Pt14 {
    pub fn new(x: f64, y: f64) -> Self {
        Pt14 { x, y }
    }

    fn lerp(&self, other: &Pt14, t: f64) -> Pt14 {
        Pt14::new(self.x + (other.x - self.x) * t, self.y + (other.y - self.y) * t)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokePath14 {
    points: Vec<Pt14>,
    closed: bool,
    segments: Vec<f64>,
    total: f64,
}

impl StrokePath14 {
    pub fn new(points: Vec<Pt14>, closed: bool) -> Round14Result<Self> {
        if points.len() < 2 {
            return Err(err_stroke("stroke path needs at least two points"));
        }
        if points.iter().any(|p| !finite(p.x) || !finite(p.y)) {
            return Err(err_stroke("stroke path points must be finite"));
        }
        let count = if closed { points.len() } else { points.len() - 1 };
        let mut segments = Vec::with_capacity(count);
        for i in 0..count {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            segments.push((a.x - b.x).hypot(a.y - b.y));
        }
        let total: f64 = segments.iter().sum();
        if total <= 0.0 {
            return Err(err_stroke("stroke path has zero length"));
        }
        Ok(StrokePath14 {
            points,
            closed,
            segments,
            total,
        })
    }

    pub fn length14(&self) -> f64 {
        self.total
    }

    pub fn point_at14(&self, distance: f64) -> Round14Result<(Pt14, f64, usize)> {
        if !finite(distance) || distance < 0.0 || distance > self.total {
            return Err(err_stroke("stroke distance is outside the path"));
        }
        let mut remaining = distance;
        for (i, length) in self.segments.iter().enumerate() {
            if remaining <= *length || i + 1 == self.segments.len() {
                let a = self.points[i];
                let b = self.points[(i + 1) % self.points.len()];
                let t = if *length == 0.0 { 0.0 } else { remaining / length };
                return Ok((a.lerp(&b, t.clamp(0.0, 1.0)), (b.y - a.y).atan2(b.x - a.x), i));
            }
            remaining -= length;
        }
        unreachable!()
    }

    pub fn subpath14(&self, start_fraction: f64, end_fraction: f64) -> Round14Result<Vec<Pt14>> {
        if !finite(start_fraction)
            || !finite(end_fraction)
            || start_fraction < 0.0
            || end_fraction > 1.0
            || start_fraction > end_fraction
        {
            return Err(err_stroke("stroke fractions must satisfy 0 <= start <= end <= 1"));
        }
        let start = start_fraction * self.total;
        let end = end_fraction * self.total;
        let mut out = vec![self.point_at14(start)?.0];
        let mut cursor = 0.0;
        for (i, length) in self.segments.iter().enumerate() {
            let vertex_distance = cursor + length;
            if vertex_distance > start && vertex_distance < end {
                out.push(self.points[(i + 1) % self.points.len()]);
            }
            cursor = vertex_distance;
        }
        if end > start {
            out.push(self.point_at14(end)?.0);
        }
        if self.closed && start_fraction == 0.0 && end_fraction == 1.0 {
            out.push(self.points[0]);
        }
        Ok(out)
    }

    pub fn dash_intervals14(
        &self,
        pattern: &[f64],
        phase: f64,
        start_fraction: f64,
        end_fraction: f64,
    ) -> Round14Result<Vec<(f64, f64)>> {
        if pattern.is_empty() || pattern.iter().any(|v| !finite(*v) || *v <= 0.0) {
            return Err(err_stroke("dash pattern values must be positive and finite"));
        }
        if !finite(phase) {
            return Err(err_stroke("dash phase must be finite"));
        }
        if start_fraction < 0.0 || end_fraction > 1.0 || start_fraction > end_fraction {
            return Err(err_stroke("dash stroke fractions are invalid"));
        }
        let mut pattern = pattern.to_vec();
        if pattern.len() % 2 == 1 {
            let copy = pattern.clone();
            pattern.extend(copy);
        }
        let cycle: f64 = pattern.iter().sum();
        let window_start = start_fraction * self.total;
        let window_end = end_fraction * self.total;
        let mut intervals = Vec::new();
        let mut pattern_index = 0usize;
        let mut distance = -phase.rem_euclid(cycle);
        while distance < window_end {
            let length = pattern[pattern_index % pattern.len()];
            let seg_start = distance;
            let seg_end = distance + length;
            if pattern_index % 2 == 0 {
                let clipped_start = seg_start.max(window_start);
                let clipped_end = seg_end.min(window_end);
                if clipped_end > clipped_start {
                    intervals.push((clipped_start, clipped_end));
                }
            }
            distance = seg_end;
            pattern_index += 1;
        }
        Ok(intervals)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokeFrame14 {
    pub points: Vec<Pt14>,
    pub dash_intervals: Vec<(f64, f64)>,
    pub drawn_length: f64,
    pub start_fraction: f64,
    pub end_fraction: f64,
    pub phase: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokeAnimator14 {
    pub path: StrokePath14,
    pub start_from: f64,
    pub start_to: f64,
    pub end_from: f64,
    pub end_to: f64,
    pub dash_pattern: Vec<f64>,
    pub phase_from: f64,
    pub phase_to: f64,
}

impl StrokeAnimator14 {
    pub fn sample14(&self, progress: f64) -> Round14Result<StrokeFrame14> {
        if !finite(progress) || !(0.0..=1.0).contains(&progress) {
            return Err(err_stroke("stroke animation progress is outside 0..=1"));
        }
        let lerp = |a: f64, b: f64| a + (b - a) * progress;
        let start = lerp(self.start_from, self.start_to);
        let end = lerp(self.end_from, self.end_to);
        let phase = lerp(self.phase_from, self.phase_to);
        let points = self.path.subpath14(start, end)?;
        let dash_intervals = if self.dash_pattern.is_empty() {
            vec![(start * self.path.length14(), end * self.path.length14())]
        } else {
            self.path.dash_intervals14(&self.dash_pattern, phase, start, end)?
        };
        let drawn_length = dash_intervals.iter().map(|(a, b)| b - a).sum();
        Ok(StrokeFrame14 {
            points,
            dash_intervals,
            drawn_length,
            start_fraction: start,
            end_fraction: end,
            phase,
        })
    }
}

// ---------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_critical_sample_matches_closed_form() {
        let spring = Spring14::new(1.0, 100.0, 20.0, 0.0, 0.0, 10.0).unwrap();
        let (position, velocity) = spring.sample_at14(0.1).unwrap();
        let expected_x = -10.0 * (1.0 + 10.0 * 0.1) * (-1.0f64).exp();
        assert!((position - (10.0 + expected_x)).abs() < 1e-9);
        assert!(velocity > 0.0);
        assert_eq!(spring.damping_ratio14(), 1.0);
    }

    #[test]
    fn spring_retarget_preserves_velocity_and_impulse_adds_energy() {
        let mut spring = Spring14::new(2.0, 50.0, 4.0, 0.0, 3.0, 10.0).unwrap();
        spring.advance14(0.05).unwrap();
        let velocity = spring.velocity;
        assert_eq!(spring.retarget14(-5.0).unwrap(), velocity);
        assert_eq!(spring.velocity, velocity);
        let before = spring.energy14();
        spring.impulse14(2.0).unwrap();
        assert!(spring.energy14() > before);
        assert!(spring.settling_time14(10.0, 0.01).unwrap().is_some());
    }

    #[test]
    fn spring_overdamped_does_not_overshoot() {
        let mut spring = Spring14::new(1.0, 25.0, 20.0, 0.0, 0.0, 1.0).unwrap();
        for _ in 0..40 {
            spring.advance14(0.05).unwrap();
            assert!(spring.position <= 1.0 + 1e-9);
        }
        assert!(spring.position > 0.9);
        assert!(Spring14::new(0.0, 1.0, 1.0, 0.0, 0.0, 0.0).is_err());
    }

    fn contents() -> ContentsGeometry14 {
        ContentsGeometry14::new(
            Rect14::new(0.0, 0.0, 100.0, 50.0).unwrap(),
            200.0,
            200.0,
            Rect14::new(0.25, 0.0, 0.5, 1.0).unwrap(),
            Rect14::new(0.25, 0.25, 0.5, 0.5).unwrap(),
            2.0,
        )
        .unwrap()
    }

    #[test]
    fn contents_draw_rects_follow_gravity() {
        let geometry = contents();
        assert_eq!(geometry.source_rect14().width, 100.0);
        let aspect = geometry.draw_rect14(ContentsGravity14::ResizeAspect);
        assert_eq!((aspect.width, aspect.height), (25.0, 50.0));
        let fill = geometry.draw_rect14(ContentsGravity14::ResizeAspectFill);
        assert_eq!((fill.width, fill.height), (100.0, 200.0));
        let top_left = geometry.draw_rect14(ContentsGravity14::TopLeft);
        assert_eq!((top_left.x, top_left.y, top_left.width), (0.0, 0.0, 50.0));
    }

    #[test]
    fn contents_nine_slices_stretch_only_center() {
        let slices = contents().nine_slices14();
        assert_eq!(slices.len(), 9);
        assert_eq!(slices[0].destination.width, 12.5);
        assert_eq!(slices[4].destination.width, 75.0);
        assert!(slices[4].stretches_x && slices[4].stretches_y);
        assert!(!slices[0].stretches_x && !slices[0].stretches_y);
        let total: f64 = slices.iter().map(|s| s.destination.width * s.destination.height).sum();
        assert_eq!(total, 5000.0);
    }

    #[test]
    fn contents_snapping_and_filter_selection() {
        let geometry = contents();
        let snapped = geometry
            .snapped_rect14(Rect14::new(0.26, 0.24, 10.2, 9.8).unwrap(), 2.0)
            .unwrap();
        assert_eq!(snapped.x, 0.5);
        assert_eq!(snapped.y, 0.0);
        assert_eq!(
            geometry.recommended_filter14(ContentsGravity14::ResizeAspectFill),
            ContentsFilter14::Nearest
        );
        let linear = ContentsGeometry14::new(
            Rect14::new(0.0, 0.0, 75.0, 150.0).unwrap(),
            200.0,
            200.0,
            Rect14::new(0.25, 0.0, 0.5, 1.0).unwrap(),
            Rect14::new(0.25, 0.25, 0.5, 0.5).unwrap(),
            2.0,
        )
        .unwrap();
        assert_eq!(
            linear.recommended_filter14(ContentsGravity14::ResizeAspectFill),
            ContentsFilter14::Linear
        );
        assert!(ContentsGeometry14::new(
            Rect14::new(0.0, 0.0, 10.0, 10.0).unwrap(),
            10.0,
            10.0,
            Rect14::new(0.5, 0.0, 0.6, 1.0).unwrap(),
            Rect14::new(0.0, 0.0, 1.0, 1.0).unwrap(),
            1.0,
        )
        .is_err());
    }

    fn group() -> AnimationGroup14 {
        AnimationGroup14::new(vec![
            GroupMember14::new("fade", 0.0, 2.0),
            GroupMember14::new("slide", 1.0, 1.0).repeats(2.5, true).fills(true, true),
            GroupMember14::new("late", 3.0, 1.0),
        ])
        .unwrap()
    }

    #[test]
    fn group_samples_repeats_autoreverse_and_fills() {
        let group = group();
        let before = group.sample14(0.5).unwrap();
        assert_eq!(before[1].phase, Some(0.0));
        let reverse = group.sample14(2.25).unwrap();
        assert_eq!(reverse[1].cycle, 1);
        assert!((reverse[1].phase.unwrap() - 0.75).abs() < 1e-9);
        let after = group.sample14(4.0).unwrap();
        assert!(after[1].finished);
        assert_eq!(after[1].phase, Some(0.5));
        assert!(!group.synchronized14(1.5).unwrap());
        assert!(!group.synchronized14(3.25).unwrap());
        let synced = AnimationGroup14::new(vec![
            GroupMember14::new("a", 0.0, 2.0),
            GroupMember14::new("b", 0.5, 2.0),
        ])
        .unwrap();
        assert!(synced.synchronized14(1.0).unwrap());
    }

    #[test]
    fn group_end_and_completion_events_are_ordered() {
        let group = group();
        assert_eq!(group.end_time14(), Some(4.0));
        assert_eq!(
            group.completion_events14(4.0),
            vec![
                (2.0, "fade".to_string()),
                (3.5, "slide".to_string()),
                (4.0, "late".to_string())
            ]
        );
        assert!(AnimationGroup14::new(vec![GroupMember14::new("x", 0.0, 0.0)]).is_err());
    }

    #[test]
    fn group_clock_pause_freezes_group_time() {
        let mut clock = GroupClock14::new(group());
        clock.resume14(10.0).unwrap();
        assert_eq!(clock.pause14(11.5).unwrap(), 1.5);
        assert_eq!(clock.group_time14(20.0).unwrap(), 1.5);
        clock.resume14(20.0).unwrap();
        assert_eq!(clock.group_time14(20.5).unwrap(), 2.0);
        assert!(clock.group_time14(19.0).is_err());
    }

    fn stroke_path() -> StrokePath14 {
        StrokePath14::new(
            vec![Pt14::new(0.0, 0.0), Pt14::new(3.0, 0.0), Pt14::new(3.0, 4.0)],
            false,
        )
        .unwrap()
    }

    #[test]
    fn stroke_subpath_includes_vertices_and_endpoints() {
        let path = stroke_path();
        assert_eq!(path.length14(), 7.0);
        let sub = path.subpath14(1.0 / 7.0, 5.0 / 7.0).unwrap();
        assert_eq!(sub, vec![Pt14::new(1.0, 0.0), Pt14::new(3.0, 0.0), Pt14::new(3.0, 2.0)]);
        let (point, angle, segment) = path.point_at14(5.0).unwrap();
        assert_eq!(point, Pt14::new(3.0, 2.0));
        assert!((angle - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        assert_eq!(segment, 1);
    }

    #[test]
    fn stroke_dashes_wrap_phase_and_double_odd_patterns() {
        let path = stroke_path();
        let intervals = path.dash_intervals14(&[2.0, 1.0], 1.0, 0.0, 1.0).unwrap();
        assert_eq!(intervals[0], (0.0, 1.0));
        assert_eq!(intervals[1], (2.0, 4.0));
        let odd = path.dash_intervals14(&[2.0], 0.0, 0.0, 1.0).unwrap();
        assert_eq!(odd, vec![(0.0, 2.0), (4.0, 6.0)]);
    }

    #[test]
    fn stroke_animator_interpolates_window_and_phase() {
        let animator = StrokeAnimator14 {
            path: stroke_path(),
            start_from: 0.0,
            start_to: 0.25,
            end_from: 0.5,
            end_to: 1.0,
            dash_pattern: vec![2.0, 1.0],
            phase_from: 0.0,
            phase_to: 3.0,
        };
        let frame = animator.sample14(0.5).unwrap();
        assert_eq!(frame.start_fraction, 0.125);
        assert_eq!(frame.end_fraction, 0.75);
        assert_eq!(frame.phase, 1.5);
        assert!(frame.drawn_length > 0.0);
        assert!(animator.sample14(1.1).is_err());
    }
}
