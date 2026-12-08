//! Guest Metal proof: a Metal triangle app rendering
//! for real through the guest Metal dylib.
//!
//! The metal fixture
//! (tests/fixtures/guest-metal-app.ipa, built by
//! tools/guest-dylib/build-guest-metal.sh) creates a
//! device, compiles an MSL library from source, builds
//! a render pipeline and a vertex buffer, and draws a
//! red triangle on a blue clear color into a
//! CAMetalLayer drawable, presenting each frame. The
//! Move button rewrites the vertex buffer contents
//! (triangle shifted right) and redraws. Pixel checks
//! read the 780x1688 frame: the metal view occupies
//! (35,120,320,320)pt, so its center is pixel
//! (390,560) and a point right of center is (566,560).
//!
//! A second session with IOS_RUNTIME_METAL_GPU=off
//! proves the clean ENODEV fallback: the device is
//! nil, the app shows "No Metal device", and nothing
//! faults.
//!
//! Host asserts cover system-image discovery, binding
//! into the guest Metal dylib, and guest-class
//! registration. Execution asserts run under
//! qemu-aarch64.

use std::path::PathBuf;

fn metal_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_METAL_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-metal-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
}

fn tap_button(session: &mut android_bridge::hle_dispatch::RealAppSession, title: &str) {
    let buttons = session.button_rects();
    let (bx, by, bw, bh, _) = buttons
        .iter()
        .find(|(.., t)| t == title)
        .unwrap_or_else(|| panic!("button {title} present; buttons: {buttons:?}"))
        .clone();
    tap(session, bx + bw / 2.0, by + bh / 2.0);
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

fn frame_pixel(
    session: &mut android_bridge::hle_dispatch::RealAppSession,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let (width, _height, rgba) = session.render_frame(780, 1688).expect("frame");
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn route_count(
    routes: &[(String, String, u64)],
    class: &str,
    selector: &str,
) -> u64 {
    routes
        .iter()
        .filter(|(c, s, _)| c == class && s == selector)
        .map(|(_, _, n)| *n)
        .sum()
}

const COVERED: &[(&str, &str)] = &[
    ("MTLDevice", "newCommandQueue"),
    ("MTLDevice", "newLibraryWithSource:options:error:"),
    ("MTLDevice", "newRenderPipelineStateWithDescriptor:error:"),
    ("MTLDevice", "newBufferWithBytes:length:options:"),
    ("MTLDevice", "newTextureWithDescriptor:"),
    ("MTLDevice", "newComputePipelineStateWithFunction:error:"),
    ("MTLDevice", "newDepthStencilStateWithDescriptor:"),
    ("MTLLibrary", "newFunctionWithName:"),
    ("MTLCommandQueue", "commandBuffer"),
    ("MTLCommandBuffer", "renderCommandEncoderWithDescriptor:"),
    ("MTLCommandBuffer", "computeCommandEncoder"),
    ("MTLCommandBuffer", "presentDrawable:"),
    ("MTLCommandBuffer", "commit"),
    ("MTLCommandBuffer", "waitUntilCompleted"),
    ("MTLRenderCommandEncoder", "setRenderPipelineState:"),
    ("MTLRenderCommandEncoder", "setVertexBuffer:offset:atIndex:"),
    ("MTLRenderCommandEncoder", "setFragmentBytes:length:atIndex:"),
    ("MTLRenderCommandEncoder", "setFragmentTexture:atIndex:"),
    ("MTLRenderCommandEncoder", "setDepthStencilState:"),
    ("MTLRenderCommandEncoder", "drawPrimitives:vertexStart:vertexCount:"),
    (
        "MTLRenderCommandEncoder",
        "drawIndexedPrimitives:indexCount:indexType:indexBuffer:indexBufferOffset:",
    ),
    ("MTLRenderCommandEncoder", "endEncoding"),
    ("MTLComputeCommandEncoder", "setComputePipelineState:"),
    ("MTLComputeCommandEncoder", "setBuffer:offset:atIndex:"),
    (
        "MTLComputeCommandEncoder",
        "dispatchThreadgroups:threadsPerThreadgroup:",
    ),
    ("MTLComputeCommandEncoder", "endEncoding"),
    ("MTLTexture", "replaceRegion:mipmapLevel:withBytes:bytesPerRow:"),
    ("MTLBuffer", "contents"),
    ("MTLBuffer", "didModifyRange:"),
    ("CAMetalLayer", "nextDrawable"),
    ("CAMetalDrawable", "texture"),
    ("MTLRenderPassDescriptor", "renderPassDescriptor"),
];

fn assert_split(
    session: &android_bridge::hle_dispatch::RealAppSession,
    covered: &[(&str, &str)],
) {
    let guest_routes = session.guest_imp_dispatches();
    let host_routes = session.host_dispatches();
    let mut covered_total = 0u64;
    for (class, selector) in covered {
        let guest = route_count(&guest_routes, class, selector);
        let host = route_count(&host_routes, class, selector);
        assert_eq!(
            host, 0,
            "{class} {selector} must not be host-routed (guest {guest})"
        );
        assert!(
            guest > 0,
            "{class} {selector} must be guest-served in the fixture run"
        );
        covered_total += guest;
        eprintln!("split {class} {selector}: guest {guest}, host {host}");
    }
    eprintln!("covered guest-served dispatches: {covered_total}");
    eprintln!("guest routes: {:?}", guest_routes);
    eprintln!("host routes: {:?}", host_routes);
}

#[test]
fn metal_fixture_on_guest_metal() {
    let _guard = session_lock();
    let path = metal_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("metal fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    for image in [
        "/System/Library/Frameworks/UIKit.framework/UIKit",
        "/System/Library/Frameworks/QuartzCore.framework/QuartzCore",
        "/System/Library/Frameworks/Metal.framework/Metal",
    ] {
        assert!(
            report.system_images.iter().any(|name| name == image),
            "guest image {image} loaded"
        );
    }
    for symbol in [
        "_MTLCreateSystemDefaultDevice",
        "_OBJC_CLASS_$_MTLRenderPipelineDescriptor",
        "_OBJC_CLASS_$_MTLRenderPassDescriptor",
        "_OBJC_CLASS_$_CAMetalLayer",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest image"
        );
    }
    for class in [
        "MTLDevice",
        "MTLCommandQueue",
        "MTLCommandBuffer",
        "MTLRenderCommandEncoder",
        "MTLRenderPipelineState",
        "MTLComputeCommandEncoder",
        "MTLComputePipelineState",
        "MTLLibrary",
        "MTLFunction",
        "MTLBuffer",
        "MTLTexture",
        "MTLSamplerState",
        "CAMetalDrawable",
    ] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "guest class {class} registered"
        );
    }
    assert!(report.unresolved_symbols.is_empty(), "every import binds");
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[cfg(target_arch = "aarch64")]
    {
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        eprintln!("window size: {:?}", session.window_size());
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        eprintln!("dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        assert!(has_label(&session, "Guest Metal"), "title label");
        assert!(has_label(&session, "Metal OK"), "device created");
        assert!(has_label(&session, "Status: 4"), "command buffer completed");

        // Frame 1: red triangle center, blue clear corner.
        let center = frame_pixel(&mut session, 390, 560);
        eprintln!("center pixel: {center:?}");
        let corner = frame_pixel(&mut session, 100, 280);
        eprintln!("corner pixel: {corner:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-initial.png")
            .expect("initial PNG");
        assert!(
            center[0] > 200 && center[1] < 60 && center[2] < 60,
            "center red (triangle), got {center:?}"
        );
        assert!(
            corner[2] > 200 && corner[0] < 60 && corner[1] < 60,
            "corner blue (clear color), got {corner:?}"
        );

        // Move: vertex buffer rewritten, triangle shifts
        // right; center becomes clear, right point red.
        tap_button(&mut session, "Move");
        let center2 = frame_pixel(&mut session, 390, 560);
        eprintln!("moved center pixel: {center2:?}");
        let right = frame_pixel(&mut session, 566, 560);
        eprintln!("moved right pixel: {right:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-moved.png")
            .expect("moved PNG");
        assert!(
            center2[2] > 200 && center2[0] < 60,
            "moved center blue (triangle left), got {center2:?}"
        );
        assert!(
            right[0] > 200 && right[1] < 60 && right[2] < 60,
            "moved right red (triangle arrived), got {right:?}"
        );
        assert!(has_label(&session, "Status: 4"), "second commit completed");

        // Indexed: float3 positions + per-vertex colors,
        // uint16 indexed quad. Near the top-left vertex
        // the color is red-dominant; the center sits on
        // the green-blue diagonal.
        tap_button(&mut session, "Indexed");
        let tl = frame_pixel(&mut session, 166, 336);
        eprintln!("indexed tl pixel: {tl:?}");
        let icenter = frame_pixel(&mut session, 390, 560);
        eprintln!("indexed center pixel: {icenter:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-indexed.png")
            .expect("indexed PNG");
        assert!(
            tl[0] > 200 && tl[1] < 40 && tl[2] < 40,
            "indexed top-left red-dominant, got {tl:?}"
        );
        assert!(
            icenter[0] < 60 && icenter[1] > 90 && icenter[2] > 90,
            "indexed center green-blue mix, got {icenter:?}"
        );
        assert!(has_label(&session, "Status: 4"), "indexed commit completed");

        // Texture: 2x2 sampled quad, uint32 indices.
        tap_button(&mut session, "Texture");
        let q_tl = frame_pixel(&mut session, 262, 432);
        let q_tr = frame_pixel(&mut session, 518, 432);
        let q_bl = frame_pixel(&mut session, 262, 688);
        let q_br = frame_pixel(&mut session, 518, 688);
        eprintln!("texture pixels: tl {q_tl:?} tr {q_tr:?} bl {q_bl:?} br {q_br:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-texture.png")
            .expect("texture PNG");
        assert_eq!(q_tl, [255, 0, 0, 255], "texture top-left red");
        assert_eq!(q_tr, [0, 255, 0, 255], "texture top-right green");
        assert_eq!(q_bl, [0, 0, 255, 255], "texture bottom-left blue");
        assert_eq!(q_br, [255, 255, 255, 255], "texture bottom-right white");
        assert!(has_label(&session, "Status: 4"), "texture commit completed");

        // Compute: kernel add writes 11 22 33 44.
        tap_button(&mut session, "Compute");
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        assert!(
            has_label(&session, "Compute: 11 22 33 44"),
            "compute output label"
        );
        assert!(has_label(&session, "Status: 4"), "compute commit completed");

        // Blend: half-alpha red over blue clear.
        tap_button(&mut session, "Blend");
        let blended = frame_pixel(&mut session, 390, 560);
        eprintln!("blend center pixel: {blended:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-blend.png")
            .expect("blend PNG");
        assert!(
            (120..=136).contains(&blended[0])
                && blended[1] < 12
                && (120..=136).contains(&blended[2]),
            "blend center half red half blue, got {blended:?}"
        );
        assert!(has_label(&session, "Status: 4"), "blend commit completed");

        // Depth: near red drawn first, far green second;
        // green loses at the center, wins below.
        tap_button(&mut session, "Depth");
        let dcenter = frame_pixel(&mut session, 390, 560);
        let dgreen = frame_pixel(&mut session, 390, 752);
        eprintln!("depth center pixel: {dcenter:?} green pixel: {dgreen:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-depth.png")
            .expect("depth PNG");
        assert!(
            dcenter[0] > 200 && dcenter[1] < 60 && dcenter[2] < 60,
            "depth center red (near wins), got {dcenter:?}"
        );
        assert!(
            dgreen[1] > 200 && dgreen[0] < 60 && dgreen[2] < 60,
            "depth lower green (far visible), got {dgreen:?}"
        );
        assert!(has_label(&session, "Status: 4"), "depth commit completed");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED);
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );

        // ENODEV fallback: with the GPU bridge off, the
        // device is nil and the app falls back cleanly.
        // The first session's guest memory must be released
        // before a second session materializes its images.
        drop(session);
        std::env::set_var("IOS_RUNTIME_METAL_GPU", "off");
        let mut fallback = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("fallback session");
        eprintln!("fallback labels: {:?}", fallback.ui_stats().label_texts);
        eprintln!("fallback unknown: {:?}", fallback.unknown_dispatches());
        assert!(
            has_label(&fallback, "No Metal device"),
            "nil-device fallback label"
        );
        assert!(
            fallback.unknown_dispatches().is_empty(),
            "fallback 0 unknown: {:?}",
            fallback.unknown_dispatches()
        );
        fallback
            .render_png(780, 1688, "/home/hatch/workspace/guest-metal-nodevice.png")
            .expect("fallback PNG");
        std::env::remove_var("IOS_RUNTIME_METAL_GPU");
    }
}
