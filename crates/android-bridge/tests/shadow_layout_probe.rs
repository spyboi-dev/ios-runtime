//! Gate probe for shadow layout semantics and the
//! buttonless-move drag rule (SwiftOpenUI #395 / PR #397,
//! semantics only; notes in docs/reference/swiftopenui.md
//! round 20):
//!
//! - a shadow never changes layout: shadowed bounds equal
//!   unshadowed bounds and a row neighbor does not move;
//! - damage includes the shadow overflow (3-sigma room
//!   plus offset), layout does not;
//! - a clipped ancestor cuts shadow pixels at its bounds,
//!   an unclipped ancestor lets the halo overflow;
//! - a buttonless move produces zero drag steps and the
//!   next move with an active touch still steps.
//!
//! Host-side probe: no guest fixture, 0 unknown dispatches
//! by construction.

use android_bridge::touch::{TouchInjector, TouchPhase};
use coreanimation::{
    damage_rect, layout_bounds, layout_layers_row, render_layer_shadow, shadow_rect,
    tree_damage_rect, AncestorClip, CALayer, DragTracker, LayerId,
};
use coregraphics::{CGColor, CGContext, CGPoint, CGRect, CGSize};
use uikit::UIKitRuntime;

fn card(id: u32, x: f32, shadow: bool) -> CALayer {
    let mut layer = CALayer::new(LayerId(id), "card", CGRect::new(x, 20.0, 40.0, 30.0));
    layer.background_color = Some(CGColor::white());
    if shadow {
        layer.set_shadow(0.5, 4.0, CGSize::new(3.0, 5.0), Some(CGColor::black()));
    }
    layer
}

#[test]
fn shadow_layout_probe() {
    // Layout: shadowed size == unshadowed size.
    let plain = card(2, 20.0, false);
    let shadowed = card(2, 20.0, true);
    assert_eq!(layout_bounds(&plain), layout_bounds(&shadowed));
    assert_eq!(layout_bounds(&shadowed), CGRect::new(20.0, 20.0, 40.0, 30.0));

    // Row: the neighbor sits at the same x whether or not
    // the first card casts a shadow.
    let mut with_shadow = vec![card(2, 0.0, true), card(3, 0.0, false)];
    let frames = layout_layers_row(&mut with_shadow, CGPoint::new(0.0, 0.0), 8.0);
    let mut without_shadow = vec![card(2, 0.0, false), card(3, 0.0, false)];
    let plain_frames = layout_layers_row(&mut without_shadow, CGPoint::new(0.0, 0.0), 8.0);
    assert_eq!(frames, plain_frames);
    assert_eq!(frames[1].x(), 48.0);
    assert_eq!(with_shadow[1].frame.x(), 48.0);

    // Damage: shadow footprint is frame + offset expanded
    // by 3 sigma (12 pt) per side; damage covers it while
    // layout does not.
    let shadow = shadow_rect(&shadowed).unwrap();
    assert_eq!(shadow, CGRect::new(11.0, 13.0, 64.0, 54.0));
    let damage = damage_rect(&shadowed);
    assert_eq!(damage, shadow);
    assert!(damage.x() < layout_bounds(&shadowed).x());
    assert!(damage.max_x() > layout_bounds(&shadowed).max_x());
    assert_eq!(damage_rect(&plain), plain.frame);

    // Tree damage unions the halo in root space: a card
    // at x=70 throws its shadow footprint to 125, past
    // the root's right edge; a clipping root cuts it
    // back to 100.
    let mut root = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 100.0, 100.0));
    root.sublayers.push(card(2, 70.0, true));
    let tree = tree_damage_rect(&root);
    assert_eq!(tree.x(), 0.0);
    assert_eq!(tree.max_x(), 125.0);
    root.masks_to_bounds = true;
    assert_eq!(tree_damage_rect(&root).max_x(), 100.0);

    // Pixels, unclipped ancestor: halo shows past bounds.
    let render = |ancestors: &[AncestorClip]| -> CGContext {
        let mut ctx = CGContext::new(120, 90).unwrap();
        ctx.clear(CGColor::white());
        let layer = card(2, 20.0, true);
        render_layer_shadow(&mut ctx, &layer, ancestors).unwrap();
        ctx
    };
    let open = render(&[AncestorClip::open(CGRect::new(0.0, 0.0, 30.0, 90.0))]);
    // Right of the card frame (max_x 60), inside the halo.
    let halo = open.pixel(66, 35).unwrap();
    assert!(halo[0] < 255, "unclipped halo pixel {halo:?}");
    // At 3 sigma past the shadow rect the canvas is clean.
    assert_eq!(open.pixel(90, 35).unwrap()[0], 255);

    // Pixels, clipped ancestor at x=50: the shadow is cut
    // at the ancestor bounds, halo survives inside it.
    let clipped = render(&[AncestorClip::clipping(CGRect::new(0.0, 0.0, 50.0, 90.0))]);
    assert_eq!(clipped.pixel(66, 35).unwrap()[0], 255);
    assert_eq!(clipped.pixel(55, 35).unwrap()[0], 255);
    // Inside the clip, left halo past the frame still shows.
    assert!(clipped.pixel(16, 35).unwrap()[0] < 255);
    // Scroll viewport clips the same way.
    let scrolled = render(&[AncestorClip::scroll_viewport(CGRect::new(
        0.0, 0.0, 50.0, 90.0,
    ))]);
    assert_eq!(scrolled.pixel(66, 35).unwrap()[0], 255);

    // Drag rule at the state-machine level: a buttonless
    // move mid-drag steps nothing and poisons nothing; the
    // next active move steps from the drag start.
    let mut drag = DragTracker::new();
    drag.on_down(CGPoint::new(10.0, 10.0));
    assert!(drag.on_move(CGPoint::new(300.0, 200.0), false).is_none());
    assert_eq!(drag.steps(), 0);
    let step = drag.on_move(CGPoint::new(25.0, 18.0), true).unwrap();
    assert_eq!(step.translation, CGPoint::new(15.0, 8.0));
    assert_eq!(drag.steps(), 1);

    // Drag rule through the touch injector: a move with no
    // touch down delivers no touchesMoved and no drag
    // step; a move after a down delivers both.
    let mut ui = UIKitRuntime::new();
    let root_view = ui
        .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
        .unwrap();
    ui.view_mut(root_view).unwrap().background_color = Some(CGColor::white());
    let button = ui
        .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
        .unwrap();
    ui.add_subview(root_view, button).unwrap();
    let vc = ui.create_controller("MainViewController");
    ui.controllers.get_mut(&vc).unwrap().load_view(root_view);
    let window = ui.create_window();
    ui.make_key_and_visible(window, vc).unwrap();

    let mut touch = TouchInjector::new();
    touch
        .inject(&mut ui, window, TouchPhase::Move, 300.0, 200.0)
        .unwrap();
    assert_eq!(touch.drag_steps(), 0);
    assert!(ui.touch_log.is_empty(), "buttonless move logged {:?}", ui.touch_log);
    touch
        .inject(&mut ui, window, TouchPhase::Down, 50.0, 65.0)
        .unwrap();
    touch
        .inject(&mut ui, window, TouchPhase::Move, 60.0, 70.0)
        .unwrap();
    assert_eq!(touch.drag_steps(), 1);
    assert_eq!(
        touch.last_drag_step().unwrap().translation,
        CGPoint::new(10.0, 5.0)
    );
    assert_eq!(
        ui.touch_log,
        vec![
            format!("touchesBegan:view {}", button.0),
            format!("touchesMoved:view {}", button.0),
        ]
    );
    // After the up, moves step nothing again.
    touch
        .inject(&mut ui, window, TouchPhase::Up, 60.0, 70.0)
        .unwrap();
    touch
        .inject(&mut ui, window, TouchPhase::Move, 70.0, 70.0)
        .unwrap();
    assert_eq!(touch.drag_steps(), 1);
    assert_eq!(ui.touch_log.len(), 3);

    println!(
        "shadow_layout_probe: layout {:?} neighbor_x={} damage={:?} halo={} clipped_clean=255 drag_steps=1 unknown=[]",
        layout_bounds(&shadowed),
        frames[1].x(),
        damage,
        halo[0]
    );
}
