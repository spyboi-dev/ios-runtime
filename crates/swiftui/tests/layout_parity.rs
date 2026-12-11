//! Layout parity probe gate.
//!
//! Renders every scenario in `swiftui::parity::scenarios`,
//! extracts the geometry tree, and diffs it against the
//! recorded expected geometry in `parity_fixtures/<name>.json`
//! with the fixture's tolerance. A scenario fails the gate
//! when any node component drifts beyond tolerance or the
//! tree structure changes. Known deltas are pinned in the
//! fixture (`known_deltas`): the gate asserts the pinned
//! actual geometry still holds and reports the drift from
//! expectation without failing.
//!
//! Run with `cargo test -p swiftui --test layout_parity`;
//! add `-- --nocapture` for the per-scenario summary.

use std::collections::HashMap;
use swiftui::parity::{
    diff_colors, diff_geometry, extract_backgrounds, extract_geometry, scenarios, ColorCheck,
    GeometryNode, PinnedNode, PARITY_TOLERANCE,
};
use swiftui::SwiftUIRuntime;

fn parse_node(value: &serde_json::Value) -> GeometryNode {
    let get = |key: &str| value[key].as_f64().unwrap_or(0.0) as f32;
    GeometryNode {
        name: value["name"].as_str().unwrap_or("").to_string(),
        x: get("x"),
        y: get("y"),
        width: get("width"),
        height: get("height"),
        children: value["children"]
            .as_array()
            .map(|children| children.iter().map(parse_node).collect())
            .unwrap_or_default(),
    }
}

struct Fixture {
    tolerance: f32,
    expected: GeometryNode,
    pins: HashMap<String, PinnedNode>,
    color_checks: Vec<ColorCheck>,
}

fn load_fixture(name: &str) -> Fixture {
    let path = format!(
        "{}/tests/parity_fixtures/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        doc["scenario"].as_str(),
        Some(name),
        "fixture {path} scenario name mismatch"
    );
    let mut pins = HashMap::new();
    if let Some(deltas) = doc["known_deltas"].as_array() {
        for delta in deltas {
            let pin = &delta["pin"];
            pins.insert(
                delta["path"].as_str().unwrap_or("").to_string(),
                PinnedNode {
                    x: pin["x"].as_f64().unwrap_or(0.0) as f32,
                    y: pin["y"].as_f64().unwrap_or(0.0) as f32,
                    width: pin["width"].as_f64().unwrap_or(0.0) as f32,
                    height: pin["height"].as_f64().unwrap_or(0.0) as f32,
                    note: delta["note"].as_str().unwrap_or("").to_string(),
                },
            );
        }
    }
    let mut color_checks = Vec::new();
    if let Some(checks) = doc["color_checks"].as_array() {
        for check in checks {
            let expected = check["expected"].as_array().expect("color check expected");
            let channel = |index: usize| expected[index].as_f64().unwrap_or(0.0) as f32;
            color_checks.push(ColorCheck {
                path: check["path"].as_str().unwrap_or("").to_string(),
                expected: [channel(0), channel(1), channel(2), channel(3)],
                tolerance: check["tolerance"].as_f64().unwrap_or(1.0) as f32,
            });
        }
    }
    Fixture {
        tolerance: doc["tolerance"].as_f64().unwrap_or(PARITY_TOLERANCE as f64) as f32,
        expected: parse_node(&doc["root"]),
        pins,
        color_checks,
    }
}

#[test]
fn layout_parity_gate() {
    let mut failures = Vec::new();
    let mut summaries = Vec::new();
    for scenario in scenarios() {
        let fixture = load_fixture(scenario.name);
        let mut rt = SwiftUIRuntime::new();
        rt.render(&(scenario.build)())
            .unwrap_or_else(|e| panic!("{}: render failed: {e}", scenario.name));
        let actual = extract_geometry(&rt)
            .unwrap_or_else(|| panic!("{}: no root view after render", scenario.name));
        let report = diff_geometry(
            &fixture.expected,
            &actual,
            fixture.tolerance,
            &fixture.pins,
        );
        summaries.push(report.summary(scenario.name));
        for known in &report.known {
            summaries.push(format!("  {known}"));
        }
        if !report.passed() {
            failures.push(report.summary(scenario.name));
        }
        if !fixture.color_checks.is_empty() {
            let backgrounds = extract_backgrounds(&rt);
            let color_failures = diff_colors(&fixture.color_checks, &backgrounds);
            if color_failures.is_empty() {
                summaries.push(format!(
                    "{}: colors PASS ({} check(s))",
                    scenario.name,
                    fixture.color_checks.len()
                ));
            } else {
                for failure in &color_failures {
                    summaries.push(format!("{}: color FAIL {failure}", scenario.name));
                }
                failures.push(format!(
                    "{}: color checks failed:\n{}",
                    scenario.name,
                    color_failures.join("\n")
                ));
            }
        }
    }
    for line in &summaries {
        println!("{line}");
    }
    assert!(
        failures.is_empty(),
        "layout parity gate failed:\n{}",
        failures.join("\n")
    );
}

#[test]
fn parity_gate_catches_a_wrong_expectation() {
    // Self-check on a real scenario: corrupt one expected
    // component by 5pt and prove the differ flags it.
    let scenario = &scenarios()[0];
    let fixture = load_fixture(scenario.name);
    let mut rt = SwiftUIRuntime::new();
    rt.render(&(scenario.build)()).unwrap();
    let actual = extract_geometry(&rt).unwrap();

    let clean = diff_geometry(&fixture.expected, &actual, fixture.tolerance, &fixture.pins);
    assert!(clean.passed(), "{}", clean.summary(scenario.name));

    let mut wrong = fixture.expected.clone();
    wrong.children[0].y += 5.0;
    let report = diff_geometry(&wrong, &actual, fixture.tolerance, &fixture.pins);
    assert!(!report.passed(), "differ accepted a 5pt-wrong expectation");
    assert_eq!(report.deltas.len(), 1);
    assert_eq!(report.deltas[0].path, "root/0");
    assert_eq!(report.deltas[0].field, "y");
    assert!((report.deltas[0].delta() + 5.0).abs() < 0.001);
}

#[test]
fn slider_intrinsic_width_when_nothing_offers_one() {
    // The geometry scenarios render at the root, which
    // always offers the safe-area width, so the
    // unconstrained case is asserted at the measure level:
    // a slider under an unbounded proposal chooses 200,
    // and keeps 200 in an unbounded row.
    use swiftui::layout::{layout_stack, measure, Proposal, SLIDER_INTRINSIC_WIDTH};
    use swiftui::{StackAlignment, ViewNode};

    let slider = ViewNode::slider(0.0, 1.0, 0.5);
    assert_eq!(measure(&slider, Proposal::unbounded()).width, 200.0);
    assert_eq!(SLIDER_INTRINSIC_WIDTH, 200.0);

    let children = vec![slider, ViewNode::text("50").frame(Some(32.0), None)];
    let layout = layout_stack(
        &children,
        false,
        Some(8.0),
        StackAlignment::Center,
        Proposal::unbounded(),
        None,
    );
    assert_eq!(layout.child_frames[0].width(), 200.0);
}

#[test]
fn slider_flexible_row_geometry_exceeds_500() {
    // Direct assertion behind the slider_flexible_row
    // fixture: in the 600-wide row the rendered slider
    // takes the remaining width (>500 beside the 32pt
    // text), it does not sit at a fixed width.
    let scenario = scenarios()
        .into_iter()
        .find(|scenario| scenario.name == "slider_flexible_row")
        .expect("slider scenario exists");
    let mut rt = SwiftUIRuntime::new();
    rt.render(&(scenario.build)()).unwrap();
    let geometry = extract_geometry(&rt).unwrap();
    let row = &geometry.children[0];
    let slider = &row.children[0];
    let text_frame = &row.children[1];
    assert_eq!(slider.name, "UISlider");
    assert!(
        slider.width > 500.0,
        "slider width {} not >500 in a 600 row",
        slider.width
    );
    assert_eq!(slider.width, 560.0);
    assert_eq!(text_frame.width, 32.0);
}
