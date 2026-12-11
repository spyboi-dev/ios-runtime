//! Probe gate for shadow-attachment framebuffer fetch
//! (`verify/framebuffer-fetch`): the round-23 rounded-card
//! case — a translucent rounded card fetches the seeded
//! background, returns it unchanged at zero coverage, and
//! composites by coverage at the curved boundary, every
//! pixel checked against the CPU reference in BGRA8Unorm
//! and RGBA16Float. Semantics follow iDroid #85/#321
//! (GPL-3.0, oracle only; `docs/reference/idroid.md`
//! rounds 18 and 23): prefer the attachment shadow when
//! the target can be sampled, refuse typed what the
//! shadow cannot serve.
//!
//! The CPU-reference half runs anywhere. The GPU half
//! runs on lavapipe where a Vulkan device exists and
//! skips (with a printed reason) where none does; on a
//! VM without mesa-vulkan-drivers the GPU half is
//! CI-gated.

use metal_compat::framebuffer_fetch::{
    composite_card_pixel, framebuffer_fetch_capabilities, plan_fetch, render_card_cpu,
    rounded_card_coverage, rounded_card_push_constants, rounded_card_shaders, solid_color_shaders,
    FetchError, FetchPlan, FetchRequest, FetchTargetFormat, InPlaceAttachmentReadGate, RoundedCard,
};
use metal_compat::msl::{MslError, MslProgram, Uniforms};
use metal_compat::spirv::{compile_msl_to_spirv, validate_spirv};

const W: u32 = 64;
const H: u32 = 64;

fn card() -> RoundedCard {
    RoundedCard {
        center: [32.0, 32.0],
        half_extents: [18.0, 13.0],
        corner_radius: 7.0,
        color: [0.85, 0.25, 0.35, 0.62],
    }
}

/// Seeded background: a two-axis gradient so a fetch of
/// the wrong texel (or a stale shadow) shows up as a
/// wrong pixel somewhere.
fn background() -> Vec<f32> {
    let mut bg = vec![0.0f32; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            bg[i] = x as f32 / (W - 1) as f32;
            bg[i + 1] = y as f32 / (H - 1) as f32;
            bg[i + 2] = 0.35;
            bg[i + 3] = 1.0;
        }
    }
    bg
}

fn pixel_f32(bg: &[f32], x: u32, y: u32) -> [f32; 4] {
    let i = ((y * W + x) * 4) as usize;
    [bg[i], bg[i + 1], bg[i + 2], bg[i + 3]]
}

// ---------------------------------------------------------------
// CPU reference half
// ---------------------------------------------------------------

#[test]
fn cpu_reference_zero_coverage_equals_background_exactly() {
    let bg = background();
    let card = card();
    for format in [
        FetchTargetFormat::Bgra8Unorm,
        FetchTargetFormat::Rgba16Float,
    ] {
        let out = render_card_cpu(W, H, &bg, &card, format);
        let bpp = format.bytes_per_texel();
        let mut zero = 0usize;
        let mut partial = 0usize;
        let mut full = 0usize;
        for y in 0..H {
            for x in 0..W {
                let coverage = rounded_card_coverage(&card, [x as f32 + 0.5, y as f32 + 0.5]);
                let idx = (y * W + x) as usize;
                let got = &out[idx * bpp..idx * bpp + bpp];
                let fetched = format.fetched_value(pixel_f32(&bg, x, y));
                let want = composite_card_pixel(fetched, &card, coverage);
                assert_eq!(
                    got,
                    &format.encode_pixel(want)[..bpp],
                    "{format:?} pixel ({x},{y}) coverage {coverage}"
                );
                if coverage == 0.0 {
                    zero += 1;
                    // Zero coverage returns the fetched
                    // background bit-exact.
                    assert_eq!(got, &format.encode_pixel(fetched)[..bpp]);
                } else if coverage == 1.0 {
                    full += 1;
                } else {
                    partial += 1;
                }
            }
        }
        // The card shape must actually exercise all three
        // regimes, curved boundary included.
        assert!(
            zero > 0 && partial > 0 && full > 0,
            "{format:?}: {zero}/{partial}/{full}"
        );
    }
}

#[test]
fn cpu_reference_boundary_is_the_coverage_composite() {
    // A boundary pixel's value sits strictly between the
    // background and the full-coverage composite.
    let card = card();
    let bg = [0.1f32, 0.2, 0.3, 1.0];
    // Walk the top edge of the card to find a partial
    // coverage pixel.
    let mut found = false;
    for x in 0..W {
        let coverage = rounded_card_coverage(&card, [x as f32 + 0.5, 19.5]);
        if coverage > 0.0 && coverage < 1.0 {
            let out = composite_card_pixel(bg, &card, coverage);
            let full = composite_card_pixel(bg, &card, 1.0);
            for c in 0..3 {
                let (lo, hi) = if bg[c] < full[c] {
                    (bg[c], full[c])
                } else {
                    (full[c], bg[c])
                };
                assert!(out[c] > lo && out[c] < hi, "channel {c}");
            }
            found = true;
        }
    }
    assert!(found, "top edge must cross partial coverage");
}

#[test]
fn plan_prefers_shadow_and_refuses_typed() {
    let base = FetchRequest {
        attachment: 0,
        depth_stencil: false,
        split: false,
        target_can_be_sampled: true,
        format: FetchTargetFormat::Rgba16Float,
        planes: 1,
        tile: metal_compat::framebuffer_fetch::TileImageCaps::default(),
        ordinary_texture_read: false,
    };
    assert_eq!(plan_fetch(&base), Ok(FetchPlan::Shadow));
    assert_eq!(
        plan_fetch(&FetchRequest {
            target_can_be_sampled: false,
            ..base
        }),
        Err(FetchError::TargetNotSampleable {
            format: FetchTargetFormat::Rgba16Float
        })
    );
    assert_eq!(
        plan_fetch(&FetchRequest {
            split: true,
            ..base
        }),
        Err(FetchError::SplitFetchUnsupported)
    );
    assert_eq!(
        plan_fetch(&FetchRequest {
            depth_stencil: true,
            ..base
        }),
        Err(FetchError::DepthStencilFetchUnsupported)
    );
    assert_eq!(
        plan_fetch(&FetchRequest {
            attachment: 2,
            ..base
        }),
        Err(FetchError::AttachmentIndexUnsupported { index: 2 })
    );
}

#[test]
fn gate_emits_first_barrier_and_skips_later_under_rasterization_order() {
    let mut gate = InPlaceAttachmentReadGate::new(true);
    gate.begin_pass();
    assert!(gate.should_emit_barrier());
    assert!(!gate.should_emit_barrier());
    gate.interrupt();
    assert!(gate.should_emit_barrier());
    let mut plain = InPlaceAttachmentReadGate::new(false);
    plain.begin_pass();
    assert!(plain.should_emit_barrier());
    assert!(plain.should_emit_barrier());
}

#[test]
fn capabilities_claim_only_the_implemented_path() {
    let caps = framebuffer_fetch_capabilities();
    assert!(caps.shadow_fetch_single_attachment);
    assert_eq!(caps.formats, vec!["BGRA8Unorm", "RGBA16Float"]);
    assert!(!caps.depth_stencil_fetch);
    assert!(!caps.split_fetch);
    // The tile-image path is the in-place fetch; its
    // gate is tests/tile_image_fetch_probe.rs.
    assert!(caps.tile_image_coherent_color_read);
    assert!(caps.in_place_fetch);
    assert!(!caps.multi_plane_fetch);
}

// ---------------------------------------------------------------
// MSL / SPIR-V fetch surface
// ---------------------------------------------------------------

const FETCH_PROGRAM: &str = r#"
    vertex float4 vmain(float2 position [[position]]) {
        return float4(position.x, position.y, 0.0, 1.0);
    }
    fragment float4 fmain(float4 in [[stage_in]], float4 bg [[color(0)]], constant float4 *color [[buffer(0)]]) {
        return bg * 0.5 + color * 0.5;
    }
"#;

#[test]
fn msl_fetch_program_parses_and_evaluates() {
    let program = MslProgram::parse(FETCH_PROGRAM).unwrap();
    assert_eq!(program.fragment_fetch_attachment(), Some(0));
    let uniforms = Uniforms {
        color: [1.0, 0.0, 0.0, 1.0],
        ..Uniforms::default()
    };
    let out = program
        .run_fragment_fetch([0.0; 4], &uniforms, None, [0.2, 0.4, 0.6, 1.0])
        .unwrap();
    assert_eq!(out, [0.6, 0.2, 0.3, 1.0]);
    // Without a fetched value the fetch is refused, not
    // zero-filled.
    let err = program.run_fragment([0.0; 4], &uniforms).unwrap_err();
    assert!(matches!(err, MslError::FramebufferFetch(_)), "{err}");
}

#[test]
fn msl_fetch_beyond_attachment_zero_is_refused() {
    let source = FETCH_PROGRAM.replace("color(0)", "color(1)");
    let program = MslProgram::parse(&source).unwrap();
    assert_eq!(program.fragment_fetch_attachment(), Some(1));
    let err = program
        .run_fragment_fetch([0.0; 4], &Uniforms::default(), None, [0.0; 4])
        .unwrap_err();
    assert!(matches!(err, MslError::FramebufferFetch(_)), "{err}");
    assert!(compile_msl_to_spirv(&program).is_err());
}

#[test]
fn spirv_fetch_program_compiles_with_shadow_binding() {
    let program = MslProgram::parse(FETCH_PROGRAM).unwrap();
    let compiled = compile_msl_to_spirv(&program).unwrap();
    assert_eq!(compiled.fetch_attachment, Some(0));
    validate_spirv(&compiled.fragment).unwrap();
    let module = rspirv::dr::load_words(&compiled.fragment).unwrap();
    let text = rspirv::binary::Disassemble::disassemble(&module);
    assert!(text.contains("OpImageFetch"), "{text}");
    assert!(text.contains("FragCoord"), "{text}");
}

// ---------------------------------------------------------------
// GPU half (lavapipe where present)
// ---------------------------------------------------------------

#[cfg(any(target_arch = "x86_64", target_os = "android"))]
mod gpu {
    use super::*;
    use metal_compat::vulkan::{FetchDraw, FetchScene, VulkanSoftwareDevice};

    fn device() -> Option<VulkanSoftwareDevice> {
        match VulkanSoftwareDevice::new() {
            Ok(dev) => Some(dev),
            Err(e) => {
                eprintln!("framebuffer-fetch GPU probe skipped: no Vulkan device ({e})");
                None
            }
        }
    }

    fn fullscreen() -> Vec<u8> {
        let verts: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];
        verts
            .iter()
            .flat_map(|v| [v[0].to_le_bytes(), v[1].to_le_bytes()].concat())
            .collect()
    }

    fn card_draw<'a>(
        vert: &'a [u32],
        frag: &'a [u32],
        verts: &'a [u8],
        pc: &'a [u8],
    ) -> FetchDraw<'a> {
        FetchDraw {
            vert_spv: vert,
            frag_spv: frag,
            vertex_bytes: verts,
            vertex_count: 3,
            pos_components: 2,
            has_attr: false,
            push_constants: pc,
            fetches_attachment: true,
            scissor: None,
        }
    }

    /// Push constants with the card center flipped into
    /// Vulkan framebuffer space (y measured from the
    /// bottom there; the renderer flips rows on upload
    /// and readback, so the shader's FragCoord sees the
    /// flipped center).
    fn gpu_push_constants(card: &RoundedCard) -> [u8; 48] {
        let mut flipped = *card;
        flipped.center[1] = H as f32 - card.center[1];
        rounded_card_push_constants(&flipped, W, H)
    }

    fn check_against_cpu(
        format: FetchTargetFormat,
        gpu_encoded: &[u8],
        cpu_encoded: &[u8],
        bg: &[f32],
        card: &RoundedCard,
    ) {
        let bpp = format.bytes_per_texel();
        let mut max_diff = 0.0f32;
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) as usize;
                let got = format.decode_pixel(&gpu_encoded[idx * bpp..idx * bpp + bpp]);
                let want = format.decode_pixel(&cpu_encoded[idx * bpp..idx * bpp + bpp]);
                let coverage = rounded_card_coverage(card, [x as f32 + 0.5, y as f32 + 0.5]);
                if coverage == 0.0 {
                    // Zero coverage: the fetched
                    // background, bit-exact in both
                    // formats.
                    assert_eq!(got, want, "{format:?} zero-coverage pixel ({x},{y})");
                    assert_eq!(got, format.fetched_value(pixel_f32(bg, x, y)));
                }
                for c in 0..4 {
                    let d = (got[c] - want[c]).abs();
                    max_diff = max_diff.max(d);
                    // One quantization step of slack for
                    // f32 SDF rounding at the boundary:
                    // 1/255 for BGRA8, ~2^-10 for half.
                    let tol = match format {
                        FetchTargetFormat::Bgra8Unorm => 1.5 / 255.0,
                        FetchTargetFormat::Rgba16Float => 0.002,
                    };
                    assert!(
                        d <= tol,
                        "{format:?} pixel ({x},{y}) channel {c}: gpu {} cpu {}",
                        got[c],
                        want[c]
                    );
                }
            }
        }
        eprintln!("{format:?} max channel diff vs CPU reference: {max_diff}");
    }

    #[test]
    fn gpu_rounded_card_matches_cpu_reference_both_formats() {
        let Some(dev) = device() else { return };
        let bg = background();
        let card = card();
        let (vert, frag) = rounded_card_shaders();
        let verts = fullscreen();
        let pc = gpu_push_constants(&card);
        for format in [
            FetchTargetFormat::Bgra8Unorm,
            FetchTargetFormat::Rgba16Float,
        ] {
            if !dev.fetch_support().format_sampled(format) {
                eprintln!("{format:?} not sampleable on this device; skipping format");
                continue;
            }
            let scene = FetchScene {
                width: W,
                height: H,
                format,
                initial_rgba_f32: &bg,
                clear: None,
                draws: &[card_draw(&vert, &frag, &verts, &pc)],
                split_fetch: false,
                attachment_planes: 1,
            };
            let out = dev.render_fetch_scene(&scene).unwrap();
            assert_eq!(out.shadow_refreshes, 1);
            assert_eq!(out.barriers_emitted, 1);
            let cpu = render_card_cpu(W, H, &bg, &card, format);
            check_against_cpu(format, &out.encoded, &cpu, &bg, &card);
        }
    }

    #[test]
    fn gpu_fetch_sees_earlier_draws_and_refreshes_per_fetch() {
        let Some(dev) = device() else { return };
        let format = FetchTargetFormat::Bgra8Unorm;
        if !dev.fetch_support().format_sampled(format) {
            eprintln!("BGRA8 not sampleable on this device; skipping");
            return;
        }
        let bg = background();
        let card_a = card();
        let mut card_b = card();
        card_b.center = [40.0, 38.0];
        card_b.color = [0.2, 0.7, 0.9, 0.55];
        let (vert, frag) = rounded_card_shaders();
        let (svert, sfrag) = solid_color_shaders();
        let verts = fullscreen();
        let pc_a = gpu_push_constants(&card_a);
        let pc_b = gpu_push_constants(&card_b);
        let seed_color = [0.95f32, 0.85, 0.1, 1.0];
        let seed_pc: Vec<u8> = seed_color.iter().flat_map(|v| v.to_le_bytes()).collect();
        let seed = FetchDraw {
            vert_spv: &svert,
            frag_spv: &sfrag,
            vertex_bytes: &verts,
            vertex_count: 3,
            pos_components: 2,
            has_attr: false,
            push_constants: &seed_pc,
            fetches_attachment: false,
            // Left band, full height (y-flip invariant).
            scissor: Some((0, 0, 16, H)),
        };
        let scene = FetchScene {
            width: W,
            height: H,
            format,
            initial_rgba_f32: &bg,
            clear: None,
            draws: &[
                seed,
                card_draw(&vert, &frag, &verts, &pc_a),
                card_draw(&vert, &frag, &verts, &pc_b),
            ],
            split_fetch: false,
            attachment_planes: 1,
        };
        let out = dev.render_fetch_scene(&scene).unwrap();
        // Two fetching draws, each after a write: two
        // refreshes. The gate emits the first barrier;
        // the second is skipped only under
        // rasterization-order access.
        assert_eq!(out.shadow_refreshes, 2);
        assert_eq!(out.barriers_emitted + out.barriers_skipped, 2);
        if dev.fetch_support().rasterization_order_color {
            // First read emits, second skips.
            assert_eq!(out.barriers_emitted, 1);
            assert_eq!(out.barriers_skipped, 1);
        } else {
            assert_eq!(out.barriers_emitted, 2);
            assert_eq!(out.barriers_skipped, 0);
        }
        // CPU reference: seed the band, then card A over
        // it, then card B over A's result (B's fetch must
        // see A, proving the per-draw refresh).
        let mut seeded = bg.clone();
        for y in 0..H {
            for x in 0..16u32 {
                let i = ((y * W + x) * 4) as usize;
                seeded[i..i + 4].copy_from_slice(&seed_color);
            }
        }
        let after_a = render_card_cpu(W, H, &seeded, &card_a, format);
        let mut after_a_f32 = vec![0.0f32; (W * H * 4) as usize];
        for i in 0..(W * H) as usize {
            let px = format.decode_pixel(&after_a[i * 4..i * 4 + 4]);
            after_a_f32[i * 4..i * 4 + 4].copy_from_slice(&px);
        }
        let cpu = render_card_cpu(W, H, &after_a_f32, &card_b, format);
        // Zero-coverage check for B is against A's
        // result, not the original background; compare
        // with tolerance everywhere and exactness where
        // B's coverage is zero.
        let bpp = format.bytes_per_texel();
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) as usize;
                let got = format.decode_pixel(&out.encoded[idx * bpp..idx * bpp + bpp]);
                let want = format.decode_pixel(&cpu[idx * bpp..idx * bpp + bpp]);
                let coverage = rounded_card_coverage(&card_b, [x as f32 + 0.5, y as f32 + 0.5]);
                if coverage == 0.0 {
                    assert_eq!(got, want, "pixel ({x},{y}) outside card B");
                }
                for c in 0..4 {
                    assert!(
                        (got[c] - want[c]).abs() <= 1.5 / 255.0,
                        "pixel ({x},{y}) channel {c}: gpu {} cpu {}",
                        got[c],
                        want[c]
                    );
                }
            }
        }
        // The seeded band outside both cards keeps the
        // seed color: the first fetch saw the seed draw.
        let band = format.decode_pixel(&out.encoded[((4 * W + 4) * 4) as usize..][..4]);
        assert_eq!(band, format.fetched_value(seed_color));
    }

    #[test]
    fn gpu_split_fetch_is_refused_typed() {
        let Some(dev) = device() else { return };
        let bg = background();
        let card = card();
        let (vert, frag) = rounded_card_shaders();
        let verts = fullscreen();
        let pc = gpu_push_constants(&card);
        let scene = FetchScene {
            width: W,
            height: H,
            format: FetchTargetFormat::Bgra8Unorm,
            initial_rgba_f32: &bg,
            clear: None,
            draws: &[card_draw(&vert, &frag, &verts, &pc)],
            split_fetch: true,
            attachment_planes: 1,
        };
        assert_eq!(
            dev.render_fetch_scene(&scene).unwrap_err(),
            FetchError::SplitFetchUnsupported
        );
    }

    #[test]
    fn gpu_capability_line_reports_shadow_fetch() {
        let Some(dev) = device() else { return };
        let report = dev.capability_report();
        let line = report.compact();
        assert!(line.contains("fetch="), "{line}");
        assert!(line.contains("roa="), "{line}");
        assert!(line.contains("tile="), "{line}");
        if report.fetch.tile.coherent_color_read() {
            assert!(line.contains("tile=1"), "{line}");
            assert!(line.contains("fetch=tile"), "{line}");
        } else if report.fetch.bgra8_sampled && report.fetch.rgba16f_sampled {
            assert!(line.contains("fetch=shadow"), "{line}");
            assert!(line.contains("tile=0"), "{line}");
        }
    }
}
