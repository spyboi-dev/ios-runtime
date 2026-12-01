//! SpriteKit: SKScene, SKSpriteNode, SKAction, physics.
//!
//! Actions run on a caller-driven clock: `ActionRunner::update`
//! advances one action by `dt` seconds, so tests are
//! deterministic. Interpolation is linear. Physics is a simple
//! Euler step: gravity changes velocity, velocity moves position.

/// A 2D sprite node.
#[derive(Debug, Clone, PartialEq)]
pub struct SKSpriteNode {
    pub name: Option<String>,
    pub position: (f64, f64),
    pub size: (f64, f64),
    /// RGBA, 0-255.
    pub color: (u8, u8, u8, u8),
    pub alpha: f64,
    pub z_position: f64,
    pub rotation: f64,
    pub physics_body: Option<SKPhysicsBody>,
}

impl SKSpriteNode {
    pub fn new(color: (u8, u8, u8, u8), size: (f64, f64)) -> Self {
        Self {
            name: None,
            position: (0.0, 0.0),
            size,
            color,
            alpha: 1.0,
            z_position: 0.0,
            rotation: 0.0,
            physics_body: None,
        }
    }

    pub fn with_name(mut self, name: &str) -> Self {
        self.name = Some(name.to_string());
        self
    }
}

/// A simple physics body: mass, velocity, gravity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SKPhysicsBody {
    pub mass: f64,
    pub velocity: (f64, f64),
    pub affected_by_gravity: bool,
    pub is_dynamic: bool,
}

impl SKPhysicsBody {
    pub fn new(mass: f64) -> Self {
        Self {
            mass,
            velocity: (0.0, 0.0),
            affected_by_gravity: true,
            is_dynamic: true,
        }
    }

    pub fn apply_impulse(&mut self, dx: f64, dy: f64) {
        self.velocity.0 += dx / self.mass;
        self.velocity.1 += dy / self.mass;
    }
}

/// An action a node can run. Durations are seconds.
#[derive(Debug, Clone, PartialEq)]
pub enum SKAction {
    MoveTo {
        x: f64,
        y: f64,
        duration: f64,
    },
    MoveBy {
        dx: f64,
        dy: f64,
        duration: f64,
    },
    FadeAlphaTo {
        alpha: f64,
        duration: f64,
    },
    Wait {
        duration: f64,
    },
    Sequence(Vec<SKAction>),
    Group(Vec<SKAction>),
    Repeat {
        action: Box<SKAction>,
        count: u32,
    },
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn fraction(elapsed: f64, duration: f64) -> f64 {
    if duration <= 0.0 {
        1.0
    } else {
        (elapsed / duration).min(1.0)
    }
}

/// Runs one action against a node, one `update` call per frame.
/// A zero or negative duration finishes on the first update.
#[derive(Debug)]
pub struct ActionRunner {
    action: SKAction,
    elapsed: f64,
    start_position: (f64, f64),
    start_alpha: f64,
    seq_index: usize,
    seq_child: Option<Box<ActionRunner>>,
    group_children: Vec<ActionRunner>,
    repeat_remaining: u32,
    repeat_child: Option<Box<ActionRunner>>,
    done: bool,
}

impl ActionRunner {
    pub fn new(action: SKAction, node: &SKSpriteNode) -> Self {
        let mut runner = Self {
            action: action.clone(),
            elapsed: 0.0,
            start_position: node.position,
            start_alpha: node.alpha,
            seq_index: 0,
            seq_child: None,
            group_children: Vec::new(),
            repeat_remaining: 0,
            repeat_child: None,
            done: false,
        };
        match &action {
            SKAction::Group(children) => {
                runner.group_children = children
                    .iter()
                    .map(|c| ActionRunner::new(c.clone(), node))
                    .collect();
            }
            SKAction::Repeat { action, count } => {
                runner.repeat_remaining = *count;
                runner.repeat_child =
                    Some(Box::new(ActionRunner::new((**action).clone(), node)));
            }
            _ => {}
        }
        runner
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn elapsed(&self) -> f64 {
        self.elapsed
    }

    /// Advance the action by `dt` seconds. Returns true when the
    /// action finished on this update.
    pub fn update(&mut self, node: &mut SKSpriteNode, dt: f64) -> bool {
        if self.done {
            return true;
        }
        match &self.action {
            SKAction::MoveTo { x, y, duration } => {
                self.elapsed += dt;
                let t = fraction(self.elapsed, *duration);
                node.position = (
                    lerp(self.start_position.0, *x, t),
                    lerp(self.start_position.1, *y, t),
                );
                if self.elapsed >= *duration {
                    self.done = true;
                }
            }
            SKAction::MoveBy { dx, dy, duration } => {
                self.elapsed += dt;
                let t = fraction(self.elapsed, *duration);
                node.position = (
                    lerp(self.start_position.0, self.start_position.0 + dx, t),
                    lerp(self.start_position.1, self.start_position.1 + dy, t),
                );
                if self.elapsed >= *duration {
                    self.done = true;
                }
            }
            SKAction::FadeAlphaTo { alpha, duration } => {
                self.elapsed += dt;
                let t = fraction(self.elapsed, *duration);
                node.alpha = lerp(self.start_alpha, *alpha, t);
                if self.elapsed >= *duration {
                    self.done = true;
                }
            }
            SKAction::Wait { duration } => {
                self.elapsed += dt;
                if self.elapsed >= *duration {
                    self.done = true;
                }
            }
            SKAction::Sequence(children) => {
                if self.seq_index >= children.len() {
                    self.done = true;
                    return true;
                }
                if self.seq_child.is_none() {
                    self.seq_child = Some(Box::new(ActionRunner::new(
                        children[self.seq_index].clone(),
                        node,
                    )));
                }
                let child_done = self.seq_child.as_mut().unwrap().update(node, dt);
                if child_done {
                    self.seq_index += 1;
                    self.seq_child = None;
                    if self.seq_index >= children.len() {
                        self.done = true;
                    }
                }
            }
            SKAction::Group(_) => {
                let mut all_done = true;
                for child in &mut self.group_children {
                    if !child.update(node, dt) {
                        all_done = false;
                    }
                }
                self.done = all_done;
            }
            SKAction::Repeat { action, .. } => {
                if self.repeat_remaining == 0 {
                    self.done = true;
                    return true;
                }
                if self.repeat_child.is_none() {
                    self.repeat_child =
                        Some(Box::new(ActionRunner::new((**action).clone(), node)));
                }
                let child_done = self.repeat_child.as_mut().unwrap().update(node, dt);
                if child_done {
                    self.repeat_remaining -= 1;
                    self.repeat_child = None;
                    if self.repeat_remaining == 0 {
                        self.done = true;
                    }
                }
            }
        }
        self.done
    }
}

/// `SKScene`: a node tree with a gravity vector. `update` steps
/// physics: gravity changes velocity, velocity moves position.
#[derive(Debug)]
pub struct SKScene {
    pub size: (f64, f64),
    pub background_color: (u8, u8, u8, u8),
    pub children: Vec<SKSpriteNode>,
    pub gravity: (f64, f64),
}

impl SKScene {
    pub fn new(size: (f64, f64)) -> Self {
        Self {
            size,
            background_color: (0, 0, 0, 255),
            children: Vec::new(),
            gravity: (0.0, -9.8),
        }
    }

    pub fn add_child(&mut self, node: SKSpriteNode) {
        self.children.push(node);
    }

    pub fn child_with_name(&self, name: &str) -> Option<&SKSpriteNode> {
        self.children.iter().find(|n| n.name.as_deref() == Some(name))
    }

    pub fn child_with_name_mut(&mut self, name: &str) -> Option<&mut SKSpriteNode> {
        self.children
            .iter_mut()
            .find(|n| n.name.as_deref() == Some(name))
    }

    pub fn update(&mut self, dt: f64) {
        for node in &mut self.children {
            if let Some(body) = &mut node.physics_body {
                if body.is_dynamic {
                    if body.affected_by_gravity {
                        body.velocity.0 += self.gravity.0 * dt;
                        body.velocity.1 += self.gravity.1 * dt;
                    }
                    node.position.0 += body.velocity.0 * dt;
                    node.position.1 += body.velocity.1 * dt;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> SKSpriteNode {
        SKSpriteNode::new((255, 0, 0, 255), (10.0, 10.0))
    }

    fn run_to_end(runner: &mut ActionRunner, node: &mut SKSpriteNode, dt: f64) {
        while !runner.is_done() {
            runner.update(node, dt);
        }
    }

    #[test]
    fn move_to_reaches_target() {
        let mut n = node();
        let mut runner = ActionRunner::new(
            SKAction::MoveTo {
                x: 10.0,
                y: 20.0,
                duration: 1.0,
            },
            &n,
        );
        runner.update(&mut n, 0.5);
        assert_eq!(n.position, (5.0, 10.0));
        assert!(!runner.is_done());
        runner.update(&mut n, 0.5);
        assert_eq!(n.position, (10.0, 20.0));
        assert!(runner.is_done());
    }

    #[test]
    fn fade_alpha_interpolates() {
        let mut n = node();
        let mut runner = ActionRunner::new(
            SKAction::FadeAlphaTo {
                alpha: 0.0,
                duration: 0.5,
            },
            &n,
        );
        runner.update(&mut n, 0.25);
        assert!((n.alpha - 0.5).abs() < 1e-9);
        runner.update(&mut n, 0.25);
        assert_eq!(n.alpha, 0.0);
        assert!(runner.is_done());
    }

    #[test]
    fn sequence_runs_children_in_order() {
        let mut n = node();
        let mut runner = ActionRunner::new(
            SKAction::Sequence(vec![
                SKAction::MoveBy {
                    dx: 5.0,
                    dy: 0.0,
                    duration: 1.0,
                },
                SKAction::FadeAlphaTo {
                    alpha: 0.0,
                    duration: 1.0,
                },
            ]),
            &n,
        );
        runner.update(&mut n, 1.0);
        assert_eq!(n.position, (5.0, 0.0));
        assert_eq!(n.alpha, 1.0);
        assert!(!runner.is_done());
        runner.update(&mut n, 1.0);
        assert_eq!(n.alpha, 0.0);
        assert!(runner.is_done());
    }

    #[test]
    fn group_runs_children_together() {
        let mut n = node();
        let mut runner = ActionRunner::new(
            SKAction::Group(vec![
                SKAction::MoveBy {
                    dx: 4.0,
                    dy: 0.0,
                    duration: 1.0,
                },
                SKAction::FadeAlphaTo {
                    alpha: 0.5,
                    duration: 1.0,
                },
            ]),
            &n,
        );
        runner.update(&mut n, 0.5);
        assert_eq!(n.position, (2.0, 0.0));
        assert!((n.alpha - 0.75).abs() < 1e-9);
        runner.update(&mut n, 0.5);
        assert_eq!(n.position, (4.0, 0.0));
        assert_eq!(n.alpha, 0.5);
        assert!(runner.is_done());
    }

    #[test]
    fn repeat_runs_action_twice() {
        let mut n = node();
        let mut runner = ActionRunner::new(
            SKAction::Repeat {
                action: Box::new(SKAction::MoveBy {
                    dx: 3.0,
                    dy: 0.0,
                    duration: 1.0,
                }),
                count: 2,
            },
            &n,
        );
        run_to_end(&mut runner, &mut n, 1.0);
        assert_eq!(n.position, (6.0, 0.0));
    }

    #[test]
    fn wait_finishes_after_duration() {
        let mut n = node();
        let mut runner = ActionRunner::new(SKAction::Wait { duration: 0.5 }, &n);
        assert!(!runner.update(&mut n, 0.25));
        assert!(runner.update(&mut n, 0.25));
    }

    #[test]
    fn physics_gravity_pulls_node_down() {
        let mut scene = SKScene::new((100.0, 100.0));
        let mut n = node().with_name("ball");
        n.position = (0.0, 100.0);
        let mut body = SKPhysicsBody::new(1.0);
        body.velocity = (0.0, 0.0);
        n.physics_body = Some(body);
        scene.add_child(n);
        scene.update(1.0);
        let ball = scene.child_with_name("ball").unwrap();
        assert!((ball.physics_body.unwrap().velocity.1 - -9.8).abs() < 1e-9);
        assert!((ball.position.1 - 90.2).abs() < 1e-9);
    }

    #[test]
    fn physics_impulse_changes_velocity() {
        let mut body = SKPhysicsBody::new(2.0);
        body.apply_impulse(4.0, 0.0);
        assert_eq!(body.velocity.0, 2.0);
    }
}
