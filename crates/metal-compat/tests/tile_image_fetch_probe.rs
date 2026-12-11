//! Probe gate for tile-image coherent color reads
//! (`verify/tile-image-fetch`, round 35 adoption;
//! metal2vulkan GPL/LGPL, oracle only, semantics in
//! `docs/reference/metal2vulkan.md`).
//!
//! The gate, stated exactly: lavapipe exposes no
//! `VK_EXT_shader_tile_image`, so on this venue the
//! tile path itself cannot execute. What is proven
//! here is (1) capability detection and plan
//! selection are correct for every caps combination,
//! (2) the shadow fallback renders the
//! overlapping-fragments scene bit-exact against its
//! CPU reference on lavapipe, (3) the tile SPIR-V is
//! instruction-selected as specified (opcode 4160,
//! capability 4166, storage class 4172, dim 4173, no
//! `OpImageFetch`, no non-coherent execution mode)
//! and parses through rspirv, and (4) `spirv-val`
//! validates the tile modules when spirv-tools is
//! installed (CI installs it; a local run without it
//! prints a skip). On a device whose caps hold
//! (PowerVR-class feedback-loop hardware), the same
//! overlap scene runs through the tile path and is
//! checked bit-exact against the coherent CPU
//! reference, with zero shadow refreshes and zero
//! barriers asserted.

use metal_compat::framebuffer_fetch::{
    framebuffer_fetch_capabilities, overlap_a_end, overlap_b_start, overlap_fetch_shaders,
    overlap_vertex_bytes, plan_fetch, precision_notes, render_overlap_cpu,
    rounded_card_shaders_with_lowering, FetchError, FetchLowering, FetchPlan, FetchRequest,
    FetchTargetFormat, PrecisionNote, TileImageCaps,
};
use metal_compat::msl::MslProgram;
use rspirv::binary::Disassemble;
use metal_compat::spirv::{
    compile_msl_to_spirv_with_lowering, summarize_spirv, validate_spirv,
    CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT, DIM_TILE_IMAGE_DATA_EXT,
    EXEC_MODE_NON_COHERENT_COLOR_ATTACHMENT_READ_EXT, OP_COLOR_ATTACHMENT_READ_EXT,
    OP_IMAGE_FETCH, STORAGE_CLASS_TILE_IMAGE_EXT,
};

const W: u32 = 64;
const H: u32 = 64;

fn tile_caps() -> TileImageCaps {
    TileImageCaps {
        extension_present: true,
        color_read_access: true,
        coherent_read_accelerated: true,
        read_from_helper_invocation: false,
    }
}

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

// ---------------------------------------------------------------
// Plan selection and precision notes
// ---------------------------------------------------------------

#[test]
fn plan_selects_tile_only_for_coherent_single_plane_fetch() {
    let base = FetchRequest {
        attachment: 0,
        depth_stencil: false,
        split: false,
        target_can_be_sampled: true,
        format: FetchTargetFormat::Bgra8Unorm,
        planes: 1,
        tile: tile_caps(),
        ordinary_texture_read: false,
    };
    assert_eq!(plan_fetch(&base), Ok(FetchPlan::TileImage));
    // No sampled shadow is needed on the tile path.
    assert_eq!(
        plan_fetch(&FetchRequest {
            target_can_be_sampled: false,
            ..base
        }),
        Ok(FetchPlan::TileImage)
    );
    // Every missing cap falls back to the shadow.
    let full = tile_caps();
    for tile in [
        TileImageCaps {
            extension_present: false,
            ..full
        },
        TileImageCaps {
            color_read_access: false,
            ..full
        },
        TileImageCaps {
            coherent_read_accelerated: false,
            ..full
        },
        TileImageCaps::default(),
    ] {
        assert_eq!(
            plan_fetch(&FetchRequest { tile, ..base }),
            Ok(FetchPlan::Shadow),
            "{tile:?}"
        );
        assert!(!tile.coherent_color_read());
    }
    assert!(full.coherent_color_read());
    // Caps absent and target unsampleable: the shadow
    // refusal stands, unchanged.
    assert_eq!(
        plan_fetch(&FetchRequest {
            tile: TileImageCaps::default(),
            target_can_be_sampled: false,
            ..base
        }),
        Err(FetchError::TargetNotSampleable {
            format: FetchTargetFormat::Bgra8Unorm
        })
    );
    // Ordinary own-pixel texture reads stay off the
    // tile path even with full caps.
    assert_eq!(
        plan_fetch(&FetchRequest {
            ordinary_texture_read: true,
            ..base
        }),
        Ok(FetchPlan::NoFetch)
    );
    // Multi-plane attachments refuse typed; the tile
    // path never reads one plane of them.
    assert_eq!(
        plan_fetch(&FetchRequest { planes: 2, ..base }),
        Err(FetchError::MultiPlaneAttachmentUnsupported { planes: 2 })
    );
    assert_eq!(
        plan_fetch(&FetchRequest { planes: 3, ..base }),
        Err(FetchError::MultiPlaneAttachmentUnsupported { planes: 3 })
    );
    // The unordered-within-draw note is recorded for
    // the shadow path only.
    assert!(precision_notes(FetchPlan::TileImage).is_empty());
    assert_eq!(
        precision_notes(FetchPlan::Shadow),
        &[PrecisionNote::UnorderedFetchWithinDraw]
    );
    assert_eq!(
        PrecisionNote::UnorderedFetchWithinDraw.name(),
        "unordered-fetch-within-draw"
    );
}

#[test]
fn capabilities_claim_tile_and_refuse_multi_plane() {
    let caps = framebuffer_fetch_capabilities();
    assert!(caps.tile_image_coherent_color_read);
    assert!(caps.shadow_fetch_single_attachment);
    assert!(caps.in_place_fetch);
    assert!(!caps.multi_plane_fetch);
    assert!(!caps.depth_stencil_fetch);
    assert!(!caps.split_fetch);
}

// ---------------------------------------------------------------
// SPIR-V instruction selection
// ---------------------------------------------------------------

fn assert_tile_module(words: &[u32], label: &str) {
    validate_spirv(words).unwrap();
    let summary = summarize_spirv(words);
    assert!(
        summary.has_opcode(OP_COLOR_ATTACHMENT_READ_EXT),
        "{label}: no OpColorAttachmentReadEXT in {summary:?}"
    );
    assert!(
        !summary.has_opcode(OP_IMAGE_FETCH),
        "{label}: tile module must not OpImageFetch"
    );
    assert!(
        summary
            .capabilities
            .contains(&CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT),
        "{label}: missing TileImageColorReadAccessEXT capability"
    );
    assert!(
        summary
            .variable_storage_classes
            .contains(&STORAGE_CLASS_TILE_IMAGE_EXT),
        "{label}: missing TileImageEXT variable"
    );
    assert!(
        summary.image_dims.contains(&DIM_TILE_IMAGE_DATA_EXT),
        "{label}: missing TileImageDataEXT dim"
    );
    assert!(
        !summary
            .execution_modes
            .contains(&EXEC_MODE_NON_COHERENT_COLOR_ATTACHMENT_READ_EXT),
        "{label}: coherent reads must not declare the non-coherent mode"
    );
}

fn assert_shadow_module(words: &[u32], label: &str) {
    validate_spirv(words).unwrap();
    let summary = summarize_spirv(words);
    assert!(summary.has_opcode(OP_IMAGE_FETCH), "{label}");
    assert!(!summary.has_opcode(OP_COLOR_ATTACHMENT_READ_EXT), "{label}");
    assert!(
        !summary
            .capabilities
            .contains(&CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT),
        "{label}"
    );
    assert!(
        !summary
            .variable_storage_classes
            .contains(&STORAGE_CLASS_TILE_IMAGE_EXT),
        "{label}"
    );
}

const FETCH_PROGRAM: &str = r#"
    vertex float4 vmain(float2 position [[position]]) {
        return float4(position.x, position.y, 0.0, 1.0);
    }
    fragment float4 fmain(float4 in [[stage_in]], float4 bg [[color(0)]], constant float4 *color [[buffer(0)]]) {
        return bg * 0.5 + color * 0.5;
    }
"#;

const TEXTURE_PROGRAM: &str = r#"
    vertex float4 vmain(float2 position [[position]], float4 uv [[attribute(0)]]) {
        return float4(position.x, position.y, 0.0, 1.0);
    }
    fragment float4 fmain(float4 in [[stage_in]], texture2d<float> tex [[texture(0)]], sampler s [[sampler(0)]]) {
        return tex.sample(s, in.xy);
    }
"#;

#[test]
fn msl_fetch_lowers_to_tile_or_shadow_by_selection() {
    let program = MslProgram::parse(FETCH_PROGRAM).unwrap();
    let tile = compile_msl_to_spirv_with_lowering(&program, FetchLowering::TileImage).unwrap();
    assert_eq!(tile.fetch_lowering, FetchLowering::TileImage);
    assert_tile_module(&tile.fragment, "msl tile");
    let text = rspirv::dr::load_words(&tile.fragment)
        .unwrap()
        .disassemble();
    assert!(text.contains("OpColorAttachmentReadEXT"), "{text}");
    assert!(!text.contains("FragCoord"), "{text}");
    assert!(!text.contains("DescriptorSet"), "{text}");

    let shadow = compile_msl_to_spirv_with_lowering(&program, FetchLowering::Shadow).unwrap();
    assert_eq!(shadow.fetch_lowering, FetchLowering::Shadow);
    assert_shadow_module(&shadow.fragment, "msl shadow");
}

#[test]
fn ordinary_texture_program_emits_no_tile_instructions() {
    let program = MslProgram::parse(TEXTURE_PROGRAM).unwrap();
    let compiled =
        compile_msl_to_spirv_with_lowering(&program, FetchLowering::TileImage).unwrap();
    assert_eq!(compiled.fetch_attachment, None);
    let summary = summarize_spirv(&compiled.fragment);
    assert!(!summary.has_opcode(OP_COLOR_ATTACHMENT_READ_EXT));
    assert!(!summary
        .capabilities
        .contains(&CAP_TILE_IMAGE_COLOR_READ_ACCESS_EXT));
    let text = rspirv::dr::load_words(&compiled.fragment)
        .unwrap()
        .disassemble();
    assert!(text.contains("OpImageSampleImplicitLod"), "{text}");
}

#[test]
fn probe_shaders_select_their_fetch_instruction() {
    let (_, tile_frag) = rounded_card_shaders_with_lowering(FetchLowering::TileImage);
    assert_tile_module(&tile_frag, "rounded-card tile");
    let (_, shadow_frag) = rounded_card_shaders_with_lowering(FetchLowering::Shadow);
    assert_shadow_module(&shadow_frag, "rounded-card shadow");
    let (_, tile_frag) = overlap_fetch_shaders(FetchLowering::TileImage);
    assert_tile_module(&tile_frag, "overlap tile");
    let (_, shadow_frag) = overlap_fetch_shaders(FetchLowering::Shadow);
    assert_shadow_module(&shadow_frag, "overlap shadow");
}

#[test]
fn spirv_val_accepts_tile_modules_when_available() {
    let modules: Vec<(&str, Vec<u32>)> = vec![
        (
            "rounded-card-tile",
            rounded_card_shaders_with_lowering(FetchLowering::TileImage).1,
        ),
        (
            "overlap-tile",
            overlap_fetch_shaders(FetchLowering::TileImage).1,
        ),
        (
            "msl-tile",
            compile_msl_to_spirv_with_lowering(
                &MslProgram::parse(FETCH_PROGRAM).unwrap(),
                FetchLowering::TileImage,
            )
            .unwrap()
            .fragment,
        ),
    ];
    let dir = std::env::temp_dir().join("tile-image-fetch-probe");
    std::fs::create_dir_all(&dir).unwrap();
    for (label, words) in &modules {
        let path = dir.join(format!("{label}.spv"));
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        std::fs::write(&path, &bytes).unwrap();
        match std::process::Command::new("spirv-val")
            .arg("--target-env")
            .arg("vulkan1.3")
            .arg(&path)
            .output()
        {
            Ok(out) => {
                assert!(
                    out.status.success(),
                    "spirv-val rejected {label}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                eprintln!("spirv-val accepted {label}");
            }
            Err(e) => {
                eprintln!("spirv-val unavailable ({e}); {label} gate is instruction selection + rspirv parse");
                return;
            }
        }
    }
}

// ---------------------------------------------------------------
// Overlapping-fragments CPU references
// ---------------------------------------------------------------

#[test]
fn overlap_references_discriminate_coherent_from_shadow() {
    let bg = background();
    for format in [
        FetchTargetFormat::Bgra8Unorm,
        FetchTargetFormat::Rgba16Float,
    ] {
        let coherent = render_overlap_cpu(W, H, &bg, format, true);
        let shadow = render_overlap_cpu(W, H, &bg, format, false);
        let bpp = format.bytes_per_texel();
        let (mut differ, mut agree) = (0usize, 0usize);
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) as usize;
                let same =
                    coherent[idx * bpp..idx * bpp + bpp] == shadow[idx * bpp..idx * bpp + bpp];
                if x >= overlap_b_start(W) && x < overlap_a_end(W) {
                    assert!(!same, "{format:?} overlap pixel ({x},{y})");
                    differ += 1;
                } else {
                    assert!(same, "{format:?} pixel ({x},{y})");
                    agree += 1;
                }
            }
        }
        assert_eq!(differ, 32 * H as usize, "{format:?}");
        assert_eq!(agree, 32 * H as usize, "{format:?}");
    }
}

// ---------------------------------------------------------------
// GPU half (lavapipe shadow; tile where caps hold)
// ---------------------------------------------------------------

#[cfg(any(target_arch = "x86_64", target_os = "android"))]
mod gpu {
    use super::*;
    use metal_compat::vulkan::{FetchDraw, FetchScene, VulkanSoftwareDevice};

    fn device() -> Option<VulkanSoftwareDevice> {
        match VulkanSoftwareDevice::new() {
            Ok(dev) => Some(dev),
            Err(e) => {
                eprintln!("tile-image GPU probe skipped: no Vulkan device ({e})");
                None
            }
        }
    }

    fn overlap_draw<'a>(vert: &'a [u32], frag: &'a [u32], verts: &'a [u8]) -> FetchDraw<'a> {
        FetchDraw {
            vert_spv: vert,
            frag_spv: frag,
            vertex_bytes: verts,
            vertex_count: 12,
            pos_components: 2,
            has_attr: true,
            push_constants: &[],
            fetches_attachment: true,
            scissor: None,
        }
    }

    fn check_pixels(format: FetchTargetFormat, got: &[u8], want: &[u8]) {
        let bpp = format.bytes_per_texel();
        let mut max_diff = 0.0f32;
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) as usize;
                let g = format.decode_pixel(&got[idx * bpp..idx * bpp + bpp]);
                let w = format.decode_pixel(&want[idx * bpp..idx * bpp + bpp]);
                for c in 0..4 {
                    let d = (g[c] - w[c]).abs();
                    max_diff = max_diff.max(d);
                    match format {
                        // The mix arithmetic is exact in
                        // binary floating point; BGRA8
                        // must match bit-exactly.
                        FetchTargetFormat::Bgra8Unorm => assert_eq!(
                            g[c], w[c],
                            "BGRA8 pixel ({x},{y}) channel {c}: gpu {} cpu {}",
                            g[c], w[c]
                        ),
                        FetchTargetFormat::Rgba16Float => assert!(
                            d <= 0.002,
                            "RGBA16F pixel ({x},{y}) channel {c}: gpu {} cpu {}",
                            g[c], w[c]
                        ),
                    }
                }
            }
        }
        eprintln!("{format:?} overlap max channel diff vs CPU reference: {max_diff}");
    }

    #[test]
    fn gpu_capability_detection_is_consistent() {
        let Some(dev) = device() else { return };
        let caps = dev.fetch_support().tile_caps();
        eprintln!("tile caps on this device: {caps:?}");
        assert_eq!(
            caps.coherent_color_read(),
            caps.extension_present && caps.color_read_access && caps.coherent_read_accelerated
        );
        let line = dev.capability_report().compact();
        if caps.coherent_color_read() {
            assert!(line.contains("tile=1"), "{line}");
            assert!(line.contains("fetch=tile"), "{line}");
        } else {
            assert!(line.contains("tile=0"), "{line}");
        }
    }

    #[test]
    fn gpu_overlap_scene_matches_the_selected_plan_reference() {
        let Some(dev) = device() else { return };
        let bg = background();
        let verts = overlap_vertex_bytes(W, H);
        let coherent = dev.fetch_support().tile_caps().coherent_color_read();
        let lowering = if coherent {
            FetchLowering::TileImage
        } else {
            FetchLowering::Shadow
        };
        let (vert, frag) = overlap_fetch_shaders(lowering);
        for format in [
            FetchTargetFormat::Bgra8Unorm,
            FetchTargetFormat::Rgba16Float,
        ] {
            if !coherent && !dev.fetch_support().format_sampled(format) {
                eprintln!("{format:?} not sampleable; skipping shadow format");
                continue;
            }
            let scene = FetchScene {
                width: W,
                height: H,
                format,
                initial_rgba_f32: &bg,
                clear: None,
                draws: &[overlap_draw(&vert, &frag, &verts)],
                split_fetch: false,
                attachment_planes: 1,
            };
            let out = dev.render_fetch_scene(&scene).unwrap();
            if coherent {
                assert_eq!(out.plan, FetchPlan::TileImage);
                assert_eq!(out.tile_image_reads, 1);
                assert_eq!(out.shadow_refreshes, 0);
                assert_eq!(out.barriers_emitted, 0);
                assert_eq!(out.barriers_skipped, 0);
                assert!(out.precision_notes.is_empty());
            } else {
                assert_eq!(out.plan, FetchPlan::Shadow);
                assert_eq!(out.tile_image_reads, 0);
                assert_eq!(out.shadow_refreshes, 1);
                assert_eq!(
                    out.precision_notes,
                    vec![PrecisionNote::UnorderedFetchWithinDraw]
                );
            }
            let cpu = render_overlap_cpu(W, H, &bg, format, coherent);
            check_pixels(format, &out.encoded, &cpu);
        }
    }

    #[test]
    fn gpu_multi_plane_scene_is_refused_typed() {
        let Some(dev) = device() else { return };
        let bg = background();
        let verts = overlap_vertex_bytes(W, H);
        let (vert, frag) = overlap_fetch_shaders(FetchLowering::Shadow);
        let scene = FetchScene {
            width: W,
            height: H,
            format: FetchTargetFormat::Bgra8Unorm,
            initial_rgba_f32: &bg,
            clear: None,
            draws: &[overlap_draw(&vert, &frag, &verts)],
            split_fetch: false,
            attachment_planes: 2,
        };
        assert_eq!(
            dev.render_fetch_scene(&scene).unwrap_err(),
            FetchError::MultiPlaneAttachmentUnsupported { planes: 2 }
        );
    }
}
