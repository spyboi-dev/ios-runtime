//! Gate probe for animation identity pairing across view
//! rebuilds (SwiftOpenUI PR #377 semantics, oracle):
//!
//! - identity keys are `role@<structural index path>`, so two
//!   same-role wrappers at one depth pair independently;
//! - old values snapshot only under an animation context;
//! - apply is two-phase: old values commit first, then
//!   interpolation runs toward the new values (never
//!   backwards);
//! - a rebuild that drops one wrapper keeps the other
//!   wrappers' animations;
//! - shadow blur is Gaussian with sigma = radius and 3-sigma
//!   support: the halo fades, neighbors show through, pixels
//!   at 3 sigma stay clean.
//!
//! Host-side probe: no guest fixture, 0 unknown dispatches by
//! construction.

use android_bridge::guest_quartzcore::pair_view_rebuild;
use coreanimation::{CALayer, IdentityKey, LayerId, ViewNode};
use coregraphics::{CGColor, CGContext, CGRect};

fn offsets(x0: f32, x1: f32) -> ViewNode {
    ViewNode::new("stack")
        .with_child(
            ViewNode::new("offset")
                .with_value("position.x", x0)
                .with_animation(0.3),
        )
        .with_child(
            ViewNode::new("offset")
                .with_value("position.x", x1)
                .with_animation(0.3),
        )
}

fn layer_tree() -> CALayer {
    let mut root = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 200.0, 100.0));
    root.sublayers.push(CALayer::new(
        LayerId(2),
        "a",
        CGRect::new(0.0, 0.0, 20.0, 20.0),
    ));
    root.sublayers.push(CALayer::new(
        LayerId(3),
        "b",
        CGRect::new(10.0, 0.0, 20.0, 20.0),
    ));
    root
}

#[test]
fn animation_identity_probe() {
    // Two `.offset` wrappers at one depth: role@depth keys
    // would collide; structural paths must not.
    let old = offsets(0.0, 10.0);
    let new = offsets(40.0, 90.0);
    let mut root = layer_tree();
    let (mut engine, pairing) = pair_view_rebuild(&old, &new, &mut root);

    assert_eq!(pairing.animations.len(), 2, "both wrappers pair");
    assert_eq!(pairing.duplicates_skipped, 0);
    assert_eq!(pairing.animations[0].key.render(), "offset@0");
    assert_eq!(pairing.animations[1].key.render(), "offset@1");
    assert_eq!(
        (pairing.animations[0].from, pairing.animations[0].to),
        (0.0, 40.0)
    );
    assert_eq!(
        (pairing.animations[1].from, pairing.animations[1].to),
        (10.0, 90.0)
    );

    // Phase one committed the old values into the layer tree.
    assert_eq!(root.sublayers[0].position.x, 0.0);
    assert_eq!(root.sublayers[1].position.x, 10.0);

    // Interpolation moves monotonically toward each target and
    // both wrappers reach theirs independently.
    let k0 = IdentityKey::new("offset", vec![0]);
    let k1 = IdentityKey::new("offset", vec![1]);
    let mut last0 = engine.current(&k0, "position.x").unwrap();
    let mut last1 = engine.current(&k1, "position.x").unwrap();
    let mut steps = 0;
    while engine.tick(0.05) {
        steps += 1;
        let now0 = engine.current(&k0, "position.x").unwrap();
        let now1 = engine.current(&k1, "position.x").unwrap();
        assert!(now0 >= last0, "wrapper 0 ran backwards: {last0} -> {now0}");
        assert!(now1 >= last1, "wrapper 1 ran backwards: {last1} -> {now1}");
        last0 = now0;
        last1 = now1;
    }
    engine.apply_to_layer_tree(&mut root);
    assert_eq!(root.sublayers[0].position.x, 40.0);
    assert_eq!(root.sublayers[1].position.x, 90.0);
    println!(
        "identity: animations={} duplicates_skipped={} ticks={} targets=40,90 reached",
        pairing.animations.len(),
        pairing.duplicates_skipped,
        steps
    );

    // A rebuild that drops the first wrapper keeps the
    // remaining wrapper's animation (structural identity
    // re-pairs by position; the rebuild's animations are not
    // dropped wholesale).
    let shrunk = ViewNode::new("stack").with_child(
        ViewNode::new("offset")
            .with_value("position.x", 70.0)
            .with_animation(0.3),
    );
    let (mut engine2, pairing2) = pair_view_rebuild(&new, &shrunk, &mut root);
    assert_eq!(pairing2.animations.len(), 1);
    assert_eq!(pairing2.animations[0].key.render(), "offset@0");
    assert_eq!(
        (pairing2.animations[0].from, pairing2.animations[0].to),
        (40.0, 70.0)
    );
    while engine2.tick(0.05) {}
    engine2.apply_to_layer_tree(&mut root);
    assert_eq!(root.sublayers[0].position.x, 70.0);
    println!(
        "rebuild: animations={} duplicates_skipped={} target=70 reached",
        pairing2.animations.len(),
        pairing2.duplicates_skipped
    );

    // Shadow halo: sigma = radius, 3-sigma support.
    let mut ctx = CGContext::new(16, 8).unwrap();
    ctx.clear(CGColor::white());
    ctx.set_fill_color(CGColor::red());
    let shadow = CGColor::new(0.0, 0.0, 0.0, 0.5);
    // Rect x=1..3, shadow at offset (2,0) covers x=3,4.
    ctx.fill_rect_with_shadow(CGRect::new(1.0, 1.0, 2.0, 2.0), (2.0, 0.0), 1.0, shadow);
    let core = ctx.pixel(3, 1).unwrap();
    let edge = ctx.pixel(5, 1).unwrap();
    let halo = ctx.pixel(6, 1).unwrap();
    let clean = ctx.pixel(7, 1).unwrap();
    assert_eq!(core, [202, 202, 202, 255]);
    assert_eq!(edge, [231, 231, 231, 255]);
    assert_eq!(halo, [250, 250, 250, 255]);
    assert_eq!(clean, [255, 255, 255, 255]);
    assert_eq!(ctx.pixel(1, 1), Some([255, 0, 0, 255]));
    println!("shadow: core={core:?} edge={edge:?} halo={halo:?} clean={clean:?} unknown: []");
}
