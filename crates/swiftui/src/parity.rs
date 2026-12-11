//! Layout parity: geometry trees diffed against recorded
//! expectations.
//!
//! A parity scenario is a view tree plus an expected
//! geometry tree (JSON in `tests/parity_fixtures/`, one file
//! per scenario). The harness renders the scenario, extracts
//! the geometry tree from the rendered views (absolute
//! frames, accumulated down the hierarchy), and diffs it
//! against the fixture node by node with a tolerance. The
//! method is geometry diffing, not screenshots: a failure
//! names the node, the component, and the delta in points.
//!
//! The fixture shape is deliberately renderer-neutral — a
//! node tree of `name`/`x`/`y`/`width`/`height` plus the
//! scenario name — so the guest SwiftUI path can reuse the
//! same fixtures and differ when it renders frames.
//!
//! Tolerance is 0.5pt per component. Expected values are
//! hand-derived from documented SwiftUI semantics and the
//! recorded text/button constants in `layout`; text widths
//! are recorded rounded to 0.01pt, so 0.5pt absorbs float
//! and rounding noise while still catching real drift
//! (spacing, alignment, and distribution errors are all
//! multiple points).

use crate::{FrameAlignment, StackAlignment, SwiftUIRuntime, ViewNode};
use coregraphics::CGColor;
use std::collections::HashMap;
use uikit::ViewId;

/// Per-component tolerance for parity diffs, in points.
pub const PARITY_TOLERANCE: f32 = 0.5;

/// One node of a geometry tree: absolute frame plus children
/// in render order.
#[derive(Debug, Clone, PartialEq)]
pub struct GeometryNode {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub children: Vec<GeometryNode>,
}

/// One component of one node outside tolerance.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeDelta {
    pub path: String,
    pub name: String,
    pub field: &'static str,
    pub expected: f32,
    pub actual: f32,
}

impl NodeDelta {
    pub fn delta(&self) -> f32 {
        self.actual - self.expected
    }
}

/// The result of diffing an actual geometry tree against an
/// expected one.
#[derive(Debug, Default)]
pub struct DiffReport {
    /// Components outside tolerance.
    pub deltas: Vec<NodeDelta>,
    /// Structural mismatches (missing/extra nodes, name
    /// changes), as readable lines.
    pub structural: Vec<String>,
    /// Nodes pinned to a recorded actual geometry (known
    /// deltas): reported, not failures.
    pub known: Vec<String>,
    /// Largest absolute component delta seen, including
    /// pinned nodes' drift from expectation.
    pub max_delta: f32,
}

impl DiffReport {
    pub fn passed(&self) -> bool {
        self.deltas.is_empty() && self.structural.is_empty()
    }

    /// A one-line summary: pass/fail, worst delta, and the
    /// first few problems.
    pub fn summary(&self, scenario: &str) -> String {
        if self.passed() {
            format!(
                "{scenario}: PASS (max delta {:.3}pt, {} known delta(s))",
                self.max_delta,
                self.known.len()
            )
        } else {
            let mut line = format!(
                "{scenario}: FAIL ({} delta(s), {} structural, max delta {:.3}pt)",
                self.deltas.len(),
                self.structural.len(),
                self.max_delta
            );
            for delta in self.deltas.iter().take(5) {
                line.push_str(&format!(
                    "\n  {} {} {}: expected {:.2}, actual {:.2} (delta {:+.2})",
                    delta.path, delta.name, delta.field, delta.expected, delta.actual,
                    delta.delta()
                ));
            }
            for problem in self.structural.iter().take(5) {
                line.push_str(&format!("\n  {problem}"));
            }
            line
        }
    }
}

/// A recorded actual geometry for one node path, pinning a
/// known delta: the differ asserts the actual geometry still
/// equals the pin, and reports the drift from expectation as
/// known instead of failing.
#[derive(Debug, Clone, PartialEq)]
pub struct PinnedNode {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub note: String,
}

/// Diff `actual` against `expected` with `tolerance` per
/// component. `pins` maps node paths (`root`, `root/0`,
/// `root/0/1`, ...) to recorded actual geometry for known
/// deltas.
pub fn diff_geometry(
    expected: &GeometryNode,
    actual: &GeometryNode,
    tolerance: f32,
    pins: &HashMap<String, PinnedNode>,
) -> DiffReport {
    let mut report = DiffReport::default();
    diff_node(expected, actual, "root", tolerance, pins, &mut report);
    report
}

fn diff_node(
    expected: &GeometryNode,
    actual: &GeometryNode,
    path: &str,
    tolerance: f32,
    pins: &HashMap<String, PinnedNode>,
    report: &mut DiffReport,
) {
    if expected.name != actual.name {
        report.structural.push(format!(
            "{path}: expected node {}, actual {}",
            expected.name, actual.name
        ));
    }
    if let Some(pin) = pins.get(path) {
        // Known delta: the actual geometry must still equal
        // the recorded pin; drift from expectation is
        // reported, not failed.
        let fields = [
            ("x", pin.x, actual.x, expected.x),
            ("y", pin.y, actual.y, expected.y),
            ("width", pin.width, actual.width, expected.width),
            ("height", pin.height, actual.height, expected.height),
        ];
        let mut drift = 0.0f32;
        for (field, pinned, actual_value, expected_value) in fields {
            drift = drift.max((actual_value - expected_value).abs());
            report.max_delta = report.max_delta.max((actual_value - expected_value).abs());
            if (actual_value - pinned).abs() > tolerance {
                report.deltas.push(NodeDelta {
                    path: path.to_string(),
                    name: actual.name.clone(),
                    field,
                    expected: pinned,
                    actual: actual_value,
                });
            }
        }
        report.known.push(format!(
            "{path} {}: known delta {:.2}pt ({})",
            actual.name, drift, pin.note
        ));
    } else {
        let fields = [
            ("x", expected.x, actual.x),
            ("y", expected.y, actual.y),
            ("width", expected.width, actual.width),
            ("height", expected.height, actual.height),
        ];
        for (field, expected_value, actual_value) in fields {
            let delta = (actual_value - expected_value).abs();
            report.max_delta = report.max_delta.max(delta);
            if delta > tolerance {
                report.deltas.push(NodeDelta {
                    path: path.to_string(),
                    name: actual.name.clone(),
                    field,
                    expected: expected_value,
                    actual: actual_value,
                });
            }
        }
    }
    if expected.children.len() != actual.children.len() {
        report.structural.push(format!(
            "{path} {}: expected {} children, actual {}",
            actual.name,
            expected.children.len(),
            actual.children.len()
        ));
    }
    for (index, (expected_child, actual_child)) in expected
        .children
        .iter()
        .zip(actual.children.iter())
        .enumerate()
    {
        diff_node(
            expected_child,
            actual_child,
            &format!("{path}/{index}"),
            tolerance,
            pins,
            report,
        );
    }
}

/// Extract the geometry tree of a rendered runtime: absolute
/// frames accumulated from the root view down.
pub fn extract_geometry(rt: &SwiftUIRuntime) -> Option<GeometryNode> {
    let root = rt.root_view()?;
    Some(extract_node(rt, root, 0.0, 0.0))
}

fn extract_node(rt: &SwiftUIRuntime, id: ViewId, origin_x: f32, origin_y: f32) -> GeometryNode {
    let view = rt.ui.view(id).expect("extracted view exists");
    let x = origin_x + view.frame.x();
    let y = origin_y + view.frame.y();
    let children = view
        .subviews
        .iter()
        .map(|child| extract_node(rt, *child, x, y))
        .collect();
    GeometryNode {
        name: node_name(rt, id),
        x,
        y,
        width: view.frame.width(),
        height: view.frame.height(),
        children,
    }
}

fn node_name(rt: &SwiftUIRuntime, id: ViewId) -> String {
    let view = rt.ui.view(id).expect("named view exists");
    match view.tag {
        crate::TAG_SPACER => return "Spacer".to_string(),
        crate::TAG_PADDING => return "Padding".to_string(),
        crate::TAG_FRAME => return "Frame".to_string(),
        crate::TAG_ZSTACK => return "ZStack".to_string(),
        crate::TAG_GRID => return "Grid".to_string(),
        crate::TAG_COLOR => return "Color".to_string(),
        crate::TAG_POSITION => return "Position".to_string(),
        crate::TAG_DIVIDER => return "Divider".to_string(),
        _ => {}
    }
    if let Some(label) = rt.ui.labels.get(&id) {
        return format!("Text({})", label.text);
    }
    if let Some(button) = rt.ui.buttons.get(&id) {
        return format!("Button({})", button.title);
    }
    if let Some(stack) = rt.ui.stacks.get(&id) {
        return match stack.axis {
            uikit::StackAxis::Vertical => "VStack".to_string(),
            uikit::StackAxis::Horizontal => "HStack".to_string(),
        };
    }
    if rt.ui.scroll_views.contains_key(&id) {
        return "ScrollView".to_string();
    }
    view.class_name.clone()
}

/// Extract the rendered background color of every node,
/// keyed by the same node paths the geometry differ uses
/// (`root`, `root/0`, ...). A node whose view paints no
/// background maps to `None`.
pub fn extract_backgrounds(rt: &SwiftUIRuntime) -> HashMap<String, Option<CGColor>> {
    let mut backgrounds = HashMap::new();
    if let Some(root) = rt.root_view() {
        extract_background_node(rt, root, "root", &mut backgrounds);
    }
    backgrounds
}

fn extract_background_node(
    rt: &SwiftUIRuntime,
    id: ViewId,
    path: &str,
    backgrounds: &mut HashMap<String, Option<CGColor>>,
) {
    let view = rt.ui.view(id).expect("extracted view exists");
    backgrounds.insert(path.to_string(), view.background_color);
    for (index, child) in view.subviews.iter().enumerate() {
        extract_background_node(rt, *child, &format!("{path}/{index}"), backgrounds);
    }
}

/// One expected rendered color: the background of the node
/// at `path` must equal `expected` (channels in 0-255)
/// within `tolerance` per channel. Color expectations live
/// in the fixture's `color_checks` list; geometry alone
/// cannot express separator or label-background parity.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorCheck {
    pub path: String,
    pub expected: [f32; 4],
    pub tolerance: f32,
}

/// Check `checks` against extracted `backgrounds`. Returns
/// one readable line per failure; empty means every check
/// held.
pub fn diff_colors(
    checks: &[ColorCheck],
    backgrounds: &HashMap<String, Option<CGColor>>,
) -> Vec<String> {
    let mut failures = Vec::new();
    for check in checks {
        let actual = match backgrounds.get(&check.path) {
            Some(Some(color)) => [color.r * 255.0, color.g * 255.0, color.b * 255.0, color.a * 255.0],
            Some(None) => {
                failures.push(format!(
                    "{}: expected background {:?}, node paints none",
                    check.path, check.expected
                ));
                continue;
            }
            None => {
                failures.push(format!("{}: no such node path", check.path));
                continue;
            }
        };
        let channels = ["r", "g", "b", "a"];
        for (index, channel) in channels.iter().enumerate() {
            let delta = (actual[index] - check.expected[index]).abs();
            if delta > check.tolerance {
                failures.push(format!(
                    "{}: background {channel} expected {:.1}, actual {:.1} (delta {:.1})",
                    check.path, check.expected[index], actual[index], delta
                ));
            }
        }
    }
    failures
}

/// One parity scenario: a name (its fixture file is
/// `<name>.json`) and the view tree to render.
pub struct Scenario {
    pub name: &'static str,
    pub build: fn() -> ViewNode,
}

/// The parity scenario set. Expected geometry for each lives
/// in `tests/parity_fixtures/<name>.json`, hand-derived from
/// documented SwiftUI semantics and the recorded constants
/// in `layout` (screen 390x844, safe area y=47 height=763,
/// DejaVu text metrics at 17pt unless noted).
pub fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "vstack_spacing_center",
            build: || {
                ViewNode::vstack_aligned(
                    12.0,
                    StackAlignment::Center,
                    vec![ViewNode::image("a", 100.0, 40.0), ViewNode::image("b", 60.0, 30.0)],
                )
            },
        },
        Scenario {
            name: "vstack_leading_alignment",
            build: || {
                ViewNode::vstack_aligned(
                    8.0,
                    StackAlignment::Leading,
                    vec![ViewNode::image("a", 80.0, 20.0), ViewNode::image("b", 40.0, 20.0)],
                )
            },
        },
        Scenario {
            name: "vstack_default_spacing",
            build: || {
                ViewNode::vstack(vec![
                    ViewNode::image("a", 10.0, 10.0),
                    ViewNode::image("b", 10.0, 10.0),
                ])
            },
        },
        Scenario {
            name: "hstack_spacing_center",
            build: || {
                ViewNode::hstack_aligned(
                    10.0,
                    StackAlignment::Center,
                    vec![ViewNode::image("a", 50.0, 30.0), ViewNode::image("b", 50.0, 50.0)],
                )
            },
        },
        Scenario {
            name: "hstack_bottom_alignment",
            build: || {
                ViewNode::hstack_aligned(
                    8.0,
                    StackAlignment::Trailing,
                    vec![ViewNode::image("a", 40.0, 20.0), ViewNode::image("b", 40.0, 60.0)],
                )
            },
        },
        Scenario {
            name: "zstack_overlay",
            build: || {
                ViewNode::zstack(vec![
                    ViewNode::color_view(CGColor::red()),
                    ViewNode::text("Hi"),
                ])
            },
        },
        Scenario {
            name: "padding",
            build: || ViewNode::text("Pad").padding(16.0),
        },
        Scenario {
            name: "fixed_frame",
            build: || ViewNode::image("a", 30.0, 30.0).frame(Some(120.0), Some(80.0)),
        },
        Scenario {
            name: "frame_alignment_bottom_trailing",
            build: || {
                ViewNode::image("a", 20.0, 20.0)
                    .frame_aligned(Some(100.0), Some(100.0), FrameAlignment::BottomTrailing)
            },
        },
        Scenario {
            name: "frame_width_only",
            build: || ViewNode::text("Wide").frame(Some(200.0), None),
        },
        Scenario {
            name: "spacer_distribution",
            build: || {
                ViewNode::vstack_aligned(
                    0.0,
                    StackAlignment::Center,
                    vec![
                        ViewNode::image("a", 50.0, 20.0),
                        ViewNode::spacer(),
                        ViewNode::image("b", 50.0, 20.0),
                    ],
                )
            },
        },
        Scenario {
            name: "spacer_two_equal",
            build: || {
                ViewNode::hstack_aligned(
                    0.0,
                    StackAlignment::Center,
                    vec![
                        ViewNode::image("a", 30.0, 30.0),
                        ViewNode::spacer(),
                        ViewNode::image("b", 30.0, 30.0),
                        ViewNode::spacer(),
                        ViewNode::image("c", 30.0, 30.0),
                    ],
                )
            },
        },
        Scenario {
            name: "nested_stacks",
            build: || {
                ViewNode::vstack_aligned(
                    8.0,
                    StackAlignment::Center,
                    vec![
                        ViewNode::hstack_aligned(
                            6.0,
                            StackAlignment::Center,
                            vec![
                                ViewNode::image("a", 40.0, 20.0),
                                ViewNode::image("b", 40.0, 20.0),
                            ],
                        ),
                        ViewNode::text("Nested"),
                    ],
                )
            },
        },
        Scenario {
            name: "safe_area_inset",
            build: || ViewNode::text("Safe"),
        },
        Scenario {
            name: "ignores_safe_area_root",
            build: || ViewNode::color_view(CGColor::blue()).ignores_safe_area(),
        },
        Scenario {
            name: "scrollview_content_sizing",
            build: || {
                ViewNode::scroll_view(
                    ViewNode::vstack_aligned(
                        0.0,
                        StackAlignment::Center,
                        vec![
                            ViewNode::image("a", 390.0, 100.0),
                            ViewNode::image("b", 390.0, 100.0),
                            ViewNode::image("c", 390.0, 100.0),
                        ],
                    ),
                    390.0,
                    900.0,
                )
            },
        },
        Scenario {
            name: "grid_rows",
            build: || {
                ViewNode::grid(vec![
                    vec![ViewNode::image("a", 40.0, 20.0), ViewNode::image("b", 60.0, 30.0)],
                    vec![ViewNode::image("c", 50.0, 25.0), ViewNode::image("d", 30.0, 20.0)],
                ])
            },
        },
        Scenario {
            name: "text_metrics",
            build: || {
                ViewNode::vstack_aligned(
                    4.0,
                    StackAlignment::Center,
                    vec![ViewNode::text("Hello"), ViewNode::text("World!")],
                )
            },
        },
        Scenario {
            name: "text_font_size",
            build: || ViewNode::text("Size").font(24.0),
        },
        Scenario {
            name: "text_wrap_in_frame",
            build: || ViewNode::text("alpha beta gamma delta").frame(Some(80.0), None),
        },
        Scenario {
            name: "button_sizing",
            build: || {
                ViewNode::vstack_aligned(
                    8.0,
                    StackAlignment::Center,
                    vec![
                        ViewNode::button("OK", || {}),
                        ViewNode::button("Cancel", || {}),
                    ],
                )
            },
        },
        Scenario {
            name: "slider_flexible_row",
            build: || {
                // HStack { Slider; Text("50").frame(width: 32) }
                // in a 600-wide row: the slider is flexible
                // and takes the remaining width (560 with
                // spacing 8), the text keeps its 32.
                ViewNode::hstack_aligned(
                    8.0,
                    StackAlignment::Center,
                    vec![
                        ViewNode::slider(0.0, 1.0, 0.5),
                        ViewNode::text("50").frame(Some(32.0), None),
                    ],
                )
                .frame(Some(600.0), None)
            },
        },
        Scenario {
            name: "divider_separator_color",
            build: || {
                // A divider on a 237-gray surface renders as
                // black at 10% over that background (214),
                // not as a fixed gray.
                ViewNode::vstack(vec![ViewNode::divider()])
                    .background(CGColor::from_rgba_u8(237, 237, 237, 255))
            },
        },
        Scenario {
            name: "stepper_label_background",
            build: || {
                // A stepper inside a red background shows
                // that background behind its label; it paints
                // no dialog-gray box of its own.
                ViewNode::vstack(vec![ViewNode::stepper(0.0, 10.0, 1.0, 5.0)])
                    .background(CGColor::red())
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, x: f32, y: f32, w: f32, h: f32, children: Vec<GeometryNode>) -> GeometryNode {
        GeometryNode {
            name: name.to_string(),
            x,
            y,
            width: w,
            height: h,
            children,
        }
    }

    #[test]
    fn differ_accepts_identical_trees() {
        let tree = node(
            "VStack",
            10.0,
            20.0,
            100.0,
            50.0,
            vec![node("Text(Hi)", 10.0, 20.0, 30.0, 20.0, vec![])],
        );
        let report = diff_geometry(&tree, &tree, PARITY_TOLERANCE, &HashMap::new());
        assert!(report.passed(), "{}", report.summary("identical"));
        assert_eq!(report.max_delta, 0.0);
    }

    #[test]
    fn differ_catches_geometry_drift() {
        // Intentionally wrong expectation: the child's y is
        // 3pt off and its width 5pt off. The differ must
        // report exactly those two components.
        let expected = node(
            "VStack",
            10.0,
            20.0,
            100.0,
            50.0,
            vec![node("Text(Hi)", 10.0, 23.0, 35.0, 20.0, vec![])],
        );
        let actual = node(
            "VStack",
            10.0,
            20.0,
            100.0,
            50.0,
            vec![node("Text(Hi)", 10.0, 20.0, 30.0, 20.0, vec![])],
        );
        let report = diff_geometry(&expected, &actual, PARITY_TOLERANCE, &HashMap::new());
        assert!(!report.passed());
        assert_eq!(report.deltas.len(), 2, "{}", report.summary("drift"));
        let fields: Vec<&str> = report.deltas.iter().map(|d| d.field).collect();
        assert!(fields.contains(&"y") && fields.contains(&"width"));
        assert!(report.deltas.iter().all(|d| d.path == "root/0"));
        assert!((report.max_delta - 5.0).abs() < 0.001);
    }

    #[test]
    fn differ_tolerates_sub_tolerance_noise() {
        let expected = node("Text(Hi)", 10.0, 20.0, 30.0, 20.0, vec![]);
        let actual = node("Text(Hi)", 10.3, 19.8, 30.4, 20.1, vec![]);
        let report = diff_geometry(&expected, &actual, PARITY_TOLERANCE, &HashMap::new());
        assert!(report.passed(), "{}", report.summary("noise"));
    }

    #[test]
    fn differ_reports_structural_mismatch() {
        let expected = node(
            "VStack",
            0.0,
            0.0,
            100.0,
            50.0,
            vec![
                node("Text(A)", 0.0, 0.0, 10.0, 10.0, vec![]),
                node("Text(B)", 0.0, 10.0, 10.0, 10.0, vec![]),
            ],
        );
        let actual = node(
            "VStack",
            0.0,
            0.0,
            100.0,
            50.0,
            vec![node("Text(A)", 0.0, 0.0, 10.0, 10.0, vec![])],
        );
        let report = diff_geometry(&expected, &actual, PARITY_TOLERANCE, &HashMap::new());
        assert!(!report.passed());
        assert_eq!(report.structural.len(), 1);
    }

    #[test]
    fn differ_pins_known_delta_and_catches_pin_drift() {
        let expected = node("Text(Hi)", 10.0, 20.0, 30.0, 20.0, vec![]);
        let actual = node("Text(Hi)", 14.0, 20.0, 30.0, 20.0, vec![]);
        let mut pins = HashMap::new();
        pins.insert(
            "root".to_string(),
            PinnedNode {
                x: 14.0,
                y: 20.0,
                width: 30.0,
                height: 20.0,
                note: "test pin".to_string(),
            },
        );
        let report = diff_geometry(&expected, &actual, PARITY_TOLERANCE, &pins);
        assert!(report.passed(), "{}", report.summary("pinned"));
        assert_eq!(report.known.len(), 1);
        assert!((report.max_delta - 4.0).abs() < 0.001);

        // If the pinned geometry itself drifts, the gate
        // fails again.
        let drifted = node("Text(Hi)", 15.0, 20.0, 30.0, 20.0, vec![]);
        let report = diff_geometry(&expected, &drifted, PARITY_TOLERANCE, &pins);
        assert!(!report.passed());
        assert_eq!(report.deltas.len(), 1);
        assert_eq!(report.deltas[0].field, "x");
    }

    #[test]
    fn color_differ_accepts_matching_background() {
        let mut backgrounds = HashMap::new();
        backgrounds.insert(
            "root/0".to_string(),
            Some(CGColor::from_rgba_u8(214, 214, 214, 255)),
        );
        let checks = vec![ColorCheck {
            path: "root/0".to_string(),
            expected: [214.0, 214.0, 214.0, 255.0],
            tolerance: 1.0,
        }];
        assert!(diff_colors(&checks, &backgrounds).is_empty());
    }

    #[test]
    fn color_differ_catches_wrong_and_missing_backgrounds() {
        let mut backgrounds = HashMap::new();
        backgrounds.insert("root/0".to_string(), Some(CGColor::red()));
        backgrounds.insert("root/1".to_string(), None);
        let checks = vec![
            ColorCheck {
                path: "root/0".to_string(),
                expected: [214.0, 214.0, 214.0, 255.0],
                tolerance: 1.0,
            },
            ColorCheck {
                path: "root/1".to_string(),
                expected: [255.0, 0.0, 0.0, 255.0],
                tolerance: 1.0,
            },
            ColorCheck {
                path: "root/9".to_string(),
                expected: [0.0, 0.0, 0.0, 255.0],
                tolerance: 1.0,
            },
        ];
        let failures = diff_colors(&checks, &backgrounds);
        // Red vs 214-gray: r, g, b all drift. root/1 paints
        // none. root/9 does not exist.
        assert_eq!(failures.len(), 5, "{failures:?}");
    }
}
