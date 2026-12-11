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
    diff_geometry, extract_geometry, scenarios, GeometryNode, PinnedNode, PARITY_TOLERANCE,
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
    Fixture {
        tolerance: doc["tolerance"].as_f64().unwrap_or(PARITY_TOLERANCE as f64) as f32,
        expected: parse_node(&doc["root"]),
        pins,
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
