//! Round 45 probe: per-copy used-range sync and
//! texture-over-Shared copy-in counts.
//!
//! Oracle semantics: docs/reference/idroid.md round 45.
//! Counts synced bytes and copy-ins; no GPU is involved.

use metal_compat::{
    BiplanarFormat, CopySyncTracker, CopyUseKind, MTLBiplanarSurface, MTLBuffer, MTLDevice,
    MTLRegion, MTLStorageMode, SharedBlockSync, MAX_SYNC_RANGES,
};

#[test]
fn probe_small_buffer_in_large_copy_syncs_only_its_bytes() {
    let buffer = MTLBuffer::new(1, 256).unwrap();
    let mut tracker = CopySyncTracker::new(1 << 20).unwrap();
    tracker
        .add_buffer_use(CopyUseKind::ShaderSlot, 512 * 1024, &buffer)
        .unwrap();
    assert_eq!(tracker.synced_bytes(), 256);
    assert_eq!(tracker.plan().ranges.len(), 1);
    assert!(!tracker.plan().whole_copy);
}

#[test]
fn probe_over_64_ranges_stay_bounded() {
    let copy_length = 512 * 1024;
    let mut tracker = CopySyncTracker::new(copy_length).unwrap();
    for i in 0..200 {
        tracker
            .add_use(CopyUseKind::IndexBuffer, i * 2048, 32)
            .unwrap();
    }
    let plan = tracker.plan();
    assert_eq!(plan.ranges.len(), MAX_SYNC_RANGES);
    assert!(!plan.whole_copy);
    assert_eq!(plan.total_bytes, 200 * 32 + 136 * 2016);
    assert!(plan.total_bytes < copy_length);
}

#[test]
fn probe_two_plane_surface_syncs_whole_copy() {
    let surface = MTLBiplanarSurface::new(
        1,
        BiplanarFormat::Video420v,
        64,
        64,
        MTLStorageMode::Shared,
        true,
    )
    .unwrap();
    let copy_length = 256 * 1024;
    let mut tracker = CopySyncTracker::new(copy_length).unwrap();
    tracker.add_two_plane_surface_use(4096, &surface).unwrap();
    let plan = tracker.plan();
    assert!(plan.whole_copy);
    assert_eq!(plan.total_bytes, copy_length);
}

#[test]
fn probe_announced_copy_ins_are_1_1_1_0() {
    let mut block = SharedBlockSync::new_announced();
    let mut counts = Vec::new();
    block.announce_host_write(true);
    counts.push(block.texture_read().copy_in as u64);
    block.announce_host_write(true);
    counts.push(block.texture_read().copy_in as u64);
    block.note_gpu_fill();
    counts.push(block.texture_read().copy_in as u64);
    counts.push(block.texture_read().copy_in as u64);
    assert_eq!(counts, vec![1, 1, 1, 0]);
}

#[test]
fn probe_unannounced_copy_ins_are_4_of_4() {
    let mut block = SharedBlockSync::new();
    let copies = (0..4).filter(|_| block.texture_read().copy_in).count();
    assert_eq!(copies, 4);
    assert_eq!(block.copy_ins(), 4);
}

#[test]
fn probe_texture_wiring_announced_write_copies_once() {
    let device = MTLDevice::default_device();
    let mut texture = device.new_texture(1, 4, 4, "RGBA8Unorm").unwrap();
    assert_eq!(texture.storage_mode, MTLStorageMode::Shared);

    // Unannounced: every read copies in.
    assert!(texture.texture_over_shared_read().copy_in);
    assert!(texture.texture_over_shared_read().copy_in);

    // Announced bracket around a real replace_region write:
    // one copy-in, then unchanged reads copy nothing.
    texture.announce_host_writes();
    texture
        .replace_region(MTLRegion::new(0, 0, 1, 1), &[255, 0, 0, 255], 4)
        .unwrap();
    texture.host_writes_done();
    assert!(texture.texture_over_shared_read().copy_in);
    assert!(!texture.texture_over_shared_read().copy_in);

    // Announced bracket with no change: no copy-in.
    texture.announce_host_writes();
    texture
        .replace_region(MTLRegion::new(0, 0, 1, 1), &[255, 0, 0, 255], 4)
        .unwrap();
    texture.host_writes_done();
    assert!(!texture.texture_over_shared_read().copy_in);

    // GPU fill: one copy-in, then nothing.
    texture.note_gpu_fill();
    assert!(texture.texture_over_shared_read().copy_in);
    assert!(!texture.texture_over_shared_read().copy_in);
}
