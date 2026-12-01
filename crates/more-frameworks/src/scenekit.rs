//! SceneKit: SCNScene, SCNNode, geometry, camera, light.
//!
//! Nodes form a tree. A node's world position is its local
//! position plus every ancestor's position, which `SCNScene`
//! computes by walking from the root.

/// A 3D vector in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SCNVector3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl SCNVector3 {
    pub fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }

    pub fn add(self, other: SCNVector3) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

/// Geometry attached to a node.
#[derive(Debug, Clone, PartialEq)]
pub enum SCNGeometry {
    Box {
        width: f32,
        height: f32,
        length: f32,
    },
    Sphere {
        radius: f32,
    },
    Plane {
        width: f32,
        height: f32,
    },
    Cylinder {
        radius: f32,
        height: f32,
    },
}

impl SCNGeometry {
    /// Axis-aligned bounding box (min, max) centered on the origin.
    pub fn bounding_box(&self) -> (SCNVector3, SCNVector3) {
        match self {
            SCNGeometry::Box {
                width,
                height,
                length,
            } => (
                SCNVector3::new(-width / 2.0, -height / 2.0, -length / 2.0),
                SCNVector3::new(width / 2.0, height / 2.0, length / 2.0),
            ),
            SCNGeometry::Sphere { radius } => (
                SCNVector3::new(-radius, -radius, -radius),
                SCNVector3::new(*radius, *radius, *radius),
            ),
            SCNGeometry::Plane { width, height } => (
                SCNVector3::new(-width / 2.0, -height / 2.0, 0.0),
                SCNVector3::new(width / 2.0, height / 2.0, 0.0),
            ),
            SCNGeometry::Cylinder { radius, height } => (
                SCNVector3::new(-radius, -height / 2.0, -radius),
                SCNVector3::new(*radius, height / 2.0, *radius),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SCNCamera {
    pub field_of_view: f32,
    pub z_near: f32,
    pub z_far: f32,
}

impl SCNCamera {
    pub fn new() -> Self {
        Self {
            field_of_view: 60.0,
            z_near: 0.1,
            z_far: 100.0,
        }
    }
}

impl Default for SCNCamera {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SCNLightType {
    Ambient,
    Directional,
    Point,
    Spot,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SCNLight {
    pub light_type: SCNLightType,
    pub intensity: f32,
    /// RGB, 0-255.
    pub color: (u8, u8, u8),
}

impl SCNLight {
    pub fn new(light_type: SCNLightType) -> Self {
        Self {
            light_type,
            intensity: 1000.0,
            color: (255, 255, 255),
        }
    }
}

/// A node in a scene graph.
#[derive(Debug, Clone, PartialEq)]
pub struct SCNNode {
    pub name: Option<String>,
    pub position: SCNVector3,
    pub rotation: SCNVector3,
    pub scale: SCNVector3,
    pub geometry: Option<SCNGeometry>,
    pub camera: Option<SCNCamera>,
    pub light: Option<SCNLight>,
    pub children: Vec<SCNNode>,
}

impl SCNNode {
    pub fn new() -> Self {
        Self {
            name: None,
            position: SCNVector3::zero(),
            rotation: SCNVector3::zero(),
            scale: SCNVector3::new(1.0, 1.0, 1.0),
            geometry: None,
            camera: None,
            light: None,
            children: Vec::new(),
        }
    }

    pub fn with_name(name: &str) -> Self {
        let mut node = Self::new();
        node.name = Some(name.to_string());
        node
    }

    pub fn add_child(&mut self, node: SCNNode) {
        self.children.push(node);
    }

    /// Find a child by name; `recursively` searches the subtree.
    pub fn child_node(&self, name: &str, recursively: bool) -> Option<&SCNNode> {
        for child in &self.children {
            if child.name.as_deref() == Some(name) {
                return Some(child);
            }
            if recursively {
                if let Some(found) = child.child_node(name, true) {
                    return Some(found);
                }
            }
        }
        None
    }

    pub fn child_count(&self) -> usize {
        self.children.len()
    }
}

/// `SCNScene`: a root node plus a background color.
#[derive(Debug)]
pub struct SCNScene {
    pub root_node: SCNNode,
    /// RGBA, 0-255.
    pub background_color: (u8, u8, u8, u8),
}

impl SCNScene {
    pub fn new() -> Self {
        Self {
            root_node: SCNNode::new(),
            background_color: (0, 0, 0, 255),
        }
    }

    pub fn find_node(&self, name: &str) -> Option<&SCNNode> {
        if self.root_node.name.as_deref() == Some(name) {
            return Some(&self.root_node);
        }
        self.root_node.child_node(name, true)
    }

    /// World position of the named node: its local position plus
    /// every ancestor's position, walking from the root.
    pub fn world_position(&self, name: &str) -> Option<SCNVector3> {
        fn walk(node: &SCNNode, name: &str, acc: SCNVector3) -> Option<SCNVector3> {
            let here = acc.add(node.position);
            if node.name.as_deref() == Some(name) {
                return Some(here);
            }
            for child in &node.children {
                if let Some(found) = walk(child, name, here) {
                    return Some(found);
                }
            }
            None
        }
        walk(&self.root_node, name, SCNVector3::zero())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_bounding_box_is_centered() {
        let geo = SCNGeometry::Box {
            width: 2.0,
            height: 4.0,
            length: 6.0,
        };
        let (min, max) = geo.bounding_box();
        assert_eq!(min, SCNVector3::new(-1.0, -2.0, -3.0));
        assert_eq!(max, SCNVector3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn sphere_bounding_box_uses_radius() {
        let (min, max) = SCNGeometry::Sphere { radius: 2.5 }.bounding_box();
        assert_eq!(min, SCNVector3::new(-2.5, -2.5, -2.5));
        assert_eq!(max, SCNVector3::new(2.5, 2.5, 2.5));
    }

    #[test]
    fn nested_node_world_position_adds_ancestors() {
        let mut scene = SCNScene::new();
        let mut parent = SCNNode::with_name("parent");
        parent.position = SCNVector3::new(1.0, 2.0, 3.0);
        parent.geometry = Some(SCNGeometry::Box {
            width: 1.0,
            height: 1.0,
            length: 1.0,
        });
        let mut child = SCNNode::with_name("child");
        child.position = SCNVector3::new(4.0, 5.0, 6.0);
        child.geometry = Some(SCNGeometry::Sphere { radius: 1.0 });
        parent.add_child(child);
        scene.root_node.add_child(parent);
        assert_eq!(
            scene.world_position("child"),
            Some(SCNVector3::new(5.0, 7.0, 9.0))
        );
        assert_eq!(
            scene.world_position("parent"),
            Some(SCNVector3::new(1.0, 2.0, 3.0))
        );
        assert_eq!(scene.world_position("nobody"), None);
    }

    #[test]
    fn find_node_searches_recursively() {
        let mut scene = SCNScene::new();
        let mut parent = SCNNode::with_name("parent");
        parent.add_child(SCNNode::with_name("deep"));
        scene.root_node.add_child(parent);
        assert!(scene.find_node("deep").is_some());
        assert!(scene.find_node("missing").is_none());
        assert!(!scene.root_node.child_node("deep", false).is_some());
        assert!(scene.root_node.child_node("deep", true).is_some());
    }

    #[test]
    fn camera_and_light_attach_to_nodes() {
        let mut node = SCNNode::with_name("camera-node");
        node.camera = Some(SCNCamera::new());
        node.light = Some(SCNLight::new(SCNLightType::Directional));
        assert_eq!(node.camera.unwrap().field_of_view, 60.0);
        assert_eq!(node.light.unwrap().light_type, SCNLightType::Directional);
    }
}
