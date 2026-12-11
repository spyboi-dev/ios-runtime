//! SwiftUI flexible-controls parity probe (round 22).
//!
//! Asserts the three adopted behaviors with concrete
//! numbers, rendering the same parity scenarios the host
//! gate diffs against fixtures:
//!
//! - Slider is flexible: in `HStack { Slider;
//!   Text.frame(width: 32) }` inside a 600-wide row the
//!   rendered slider takes the remaining width (560, >500);
//!   200 only where nothing offers a width.
//! - Divider renders as black at 10% over the inherited
//!   background: 213.3 on a 237 background, within a step
//!   of the measured 214, not a fixed gray.
//! - Stepper's label inherits the surrounding background:
//!   on a red surface the stepper view's background is red,
//!   with no dialog-gray box of its own.
//!
//! Pure host logic compiled for aarch64; runs under
//! qemu-aarch64 in the Verify matrix like the other probes.

use swiftui::layout::{divider_color, measure, Proposal, SLIDER_INTRINSIC_WIDTH};
use swiftui::parity::{extract_backgrounds, extract_geometry, scenarios};
use swiftui::SwiftUIRuntime;

fn render_scenario(name: &str) -> SwiftUIRuntime {
    let scenario = scenarios()
        .into_iter()
        .find(|scenario| scenario.name == name)
        .unwrap_or_else(|| panic!("scenario {name} exists"));
    let mut rt = SwiftUIRuntime::new();
    rt.render(&(scenario.build)())
        .unwrap_or_else(|e| panic!("{name}: render failed: {e}"));
    rt
}

fn background_255(rt: &SwiftUIRuntime, path: &str) -> [f32; 4] {
    let backgrounds = extract_backgrounds(rt);
    let color = backgrounds
        .get(path)
        .unwrap_or_else(|| panic!("no node at {path}"))
        .unwrap_or_else(|| panic!("node {path} paints no background"));
    [
        color.r * 255.0,
        color.g * 255.0,
        color.b * 255.0,
        color.a * 255.0,
    ]
}

#[test]
fn slider_takes_remaining_width_in_600_row() {
    let rt = render_scenario("slider_flexible_row");
    let geometry = extract_geometry(&rt).expect("root geometry");
    let row = &geometry.children[0];
    let slider = &row.children[0];
    let text_frame = &row.children[1];
    eprintln!(
        "slider width in 600 row: {} (text frame {})",
        slider.width, text_frame.width
    );
    assert_eq!(slider.name, "UISlider");
    assert!(
        slider.width > 500.0,
        "slider width {} not >500 in a 600 row",
        slider.width
    );
    assert_eq!(slider.width, 560.0);
    assert_eq!(text_frame.width, 32.0);

    // 200 only where nothing offers a width.
    let unconstrained = measure(
        &swiftui::ViewNode::slider(0.0, 1.0, 0.5),
        Proposal::unbounded(),
    );
    eprintln!("slider unconstrained width: {}", unconstrained.width);
    assert_eq!(unconstrained.width, 200.0);
    assert_eq!(SLIDER_INTRINSIC_WIDTH, 200.0);
}

#[test]
fn divider_is_black_10_percent_over_inherited_background() {
    let rt = render_scenario("divider_separator_color");
    let pixel = background_255(&rt, "root/0");
    eprintln!("divider pixel on 237 background: {pixel:?}");
    for channel in &pixel[..3] {
        assert!(
            (channel - 214.0).abs() <= 1.0,
            "divider channel {channel} not within a step of 214"
        );
    }
    assert_eq!(pixel[3], 255.0);

    // The separator tracks the surface: a fixed gray would
    // read the same on white and on red.
    let on_white = divider_color(coregraphics::CGColor::white());
    let on_red = divider_color(coregraphics::CGColor::red());
    eprintln!(
        "divider on white: {:.1}, on red: r={:.3} g={} b={}",
        on_white.r * 255.0,
        on_red.r,
        on_red.g,
        on_red.b
    );
    assert!((on_white.r * 255.0 - 229.5).abs() < 0.01);
    assert!((on_red.r - 0.9).abs() < 0.001);
    assert_eq!(on_red.g, 0.0);
    assert_eq!(on_red.b, 0.0);
}

#[test]
fn stepper_label_inherits_surrounding_background() {
    let rt = render_scenario("stepper_label_background");
    let pixel = background_255(&rt, "root/0");
    eprintln!("stepper label background pixel on red surface: {pixel:?}");
    assert_eq!(pixel, [255.0, 0.0, 0.0, 255.0]);
}
