//! Probe gate for written-range coherence
//! (`verify/shared-coherence-ranges`): command buffers track
//! Shared writes at explicit write sites, non-coherent sync
//! plans flush and invalidate only the ranges actually
//! touched, read-only sampled textures invalidate nothing,
//! and the queries answer conservatively while committed,
//! while an encoder is open, or after unbound writes.
//! Semantics follow the round 39 written-range coherence
//! notes in `docs/reference/metal2vulkan.md` (oracle only).

use metal_compat::{
    ArgumentResourceRef, BlockInfo, ByteRange, MTLDevice, MTLHeap, MTLRegion,
    MTLRenderPassDescriptor, MTLResourceUsage, MTLStorageMode, MTLTextureDescriptor,
    SharedRange, SyncStats,
};

const ATOM: u64 = 64;

fn noncoherent(size: u64) -> Option<BlockInfo> {
    Some(BlockInfo {
        size,
        coherent: false,
    })
}

fn coherent(size: u64) -> Option<BlockInfo> {
    Some(BlockInfo {
        size,
        coherent: true,
    })
}

fn stats_for(plan: &[SharedRange], invalidate: bool) -> SyncStats {
    let mut stats = SyncStats::default();
    if invalidate {
        stats.record_invalidate(plan);
    } else {
        stats.record_flush(plan);
    }
    stats
}

/// Read-only sampled texture: sampled in a render pass whose
/// attachment is Private (bound, non-Shared). The sampled
/// block must plan zero invalidate calls and zero bytes,
/// while its CPU-written range flushes for the GPU read.
#[test]
fn read_only_sampled_texture_invalidates_nothing() {
    let device = MTLDevice::default_device();
    let mut queue = device.new_command_queue();
    let mut cmd = queue.make_command_buffer();

    let sampled = device.new_texture(11, 32, 32, "VK_FORMAT_R8G8B8A8_UNORM").unwrap();
    let attachment = device
        .new_texture_with_descriptor(
            12,
            &MTLTextureDescriptor::new(32, 32, "VK_FORMAT_R8G8B8A8_UNORM")
                .with_storage_mode(MTLStorageMode::Private),
        )
        .unwrap();
    assert_eq!(sampled.shared_block(), Some(11));
    assert_eq!(attachment.shared_block(), None);

    let descriptor = MTLRenderPassDescriptor::new([0.0, 0.0, 0.0, 1.0])
        .with_color_attachment(&attachment);
    let mut enc = cmd.render_command_encoder(&descriptor);
    enc.set_fragment_texture(&sampled);
    // While the encoder is open every query is conservative.
    assert!(enc.reads_unbound());
    assert!(enc.writes_unbound());
    assert!(enc.wrote_block(11));
    enc.draw_primitives(3);
    enc.end_encoding();

    // Encoder closed, not committed: exact answers.
    assert!(!cmd.reads_unbound());
    assert!(!cmd.writes_unbound());
    assert!(!cmd.wrote_block(11), "sampled texture was not written");
    assert!(cmd.coherence_tracker().read_block(11));

    let invalidate = cmd.invalidate_plan_for(11, ATOM, noncoherent(32 * 32 * 4));
    let stats = stats_for(&invalidate, true);
    assert_eq!(stats.invalidate_calls, 0);
    assert_eq!(stats.invalidate_bytes, 0);

    // The CPU wrote the texture before sampling: flush covers
    // exactly the CPU-written range the pass reads.
    let cpu_written = [SharedRange::new(11, 0, 32 * 32 * 4)];
    let flush = cmd.flush_plan(&cpu_written, ATOM, |_| noncoherent(32 * 32 * 4));
    assert_eq!(flush, cpu_written.to_vec());
    // On a coherent device the same tracking plans nothing.
    let flush_coherent = cmd.flush_plan(&cpu_written, ATOM, |_| coherent(32 * 32 * 4));
    assert!(flush_coherent.is_empty());

    eprintln!(
        "read-only sampled texture: invalidate_calls={} invalidate_bytes={} flush_bytes={} coherent_flush_bytes={}",
        stats.invalidate_calls,
        stats.invalidate_bytes,
        flush.iter().map(|r| r.size).sum::<u64>(),
        flush_coherent.iter().map(|r| r.size).sum::<u64>(),
    );
}

/// Written-range exactness: partial blit writes invalidate
/// only the written spans (atom-aligned), a render pass
/// writes its Shared attachment, compute slots split reads
/// from writes, and readback after partial writes is exact.
#[test]
fn written_ranges_sync_exactly_and_read_back() {
    let device = MTLDevice::default_device();
    let mut queue = device.new_command_queue();
    let mut cmd = queue.make_command_buffer();

    let mut src = device.new_buffer(21, 4096).unwrap();
    src.write(0, &vec![7u8; 4096]).unwrap();
    let mut dst = device.new_buffer(22, 4096).unwrap();

    let mut blit = cmd.blit_command_encoder();
    blit.copy_buffer_to_buffer(&src, 100, &mut dst, 100, 50).unwrap();
    blit.fill_buffer(&mut dst, 1000, 24, 0xEE).unwrap();
    blit.end_encoding();

    assert!(cmd.wrote_block(22));
    assert!(!cmd.wrote_block(21));
    assert_eq!(
        cmd.written_ranges(22),
        &[ByteRange::new(100, 50), ByteRange::new(1000, 24)]
    );
    let invalidate = cmd.invalidate_plan_for(22, ATOM, noncoherent(4096));
    assert_eq!(
        invalidate,
        vec![
            SharedRange::new(22, 64, 128),
            SharedRange::new(22, 960, 64),
        ]
    );
    let stats = stats_for(&invalidate, true);
    assert_eq!(stats.invalidate_calls, 1);
    assert_eq!(stats.invalidate_bytes, 192);
    // Coherent device: same record, no sync calls.
    assert!(cmd.invalidate_plan_for(22, ATOM, coherent(4096)).is_empty());

    // Readback correctness after partial writes.
    let contents = dst.contents();
    assert!(contents[..100].iter().all(|&b| b == 0));
    assert!(contents[100..150].iter().all(|&b| b == 7));
    assert!(contents[150..1000].iter().all(|&b| b == 0));
    assert!(contents[1000..1024].iter().all(|&b| b == 0xEE));
    assert!(contents[1024..].iter().all(|&b| b == 0));

    // Render pass writes its Shared attachment; a load pass
    // also reads it.
    let attachment = device.new_texture(23, 16, 16, "VK_FORMAT_R8G8B8A8_UNORM").unwrap();
    let mut load = MTLRenderPassDescriptor::new([0.0; 4]).with_color_attachment(&attachment);
    load.load_action = "load".to_string();
    let mut enc = cmd.render_command_encoder(&load);
    enc.draw_primitives(3);
    enc.end_encoding();
    assert!(cmd.wrote_block(23));
    assert_eq!(cmd.written_ranges(23), &[ByteRange::new(0, 16 * 16 * 4)]);
    assert_eq!(cmd.read_ranges(23), &[ByteRange::new(0, 16 * 16 * 4)]);

    // Compute slots: writable slot written, read slot only read.
    let input = device.new_buffer(24, 256).unwrap();
    let output = device.new_buffer(25, 256).unwrap();
    let private = device
        .new_buffer(26, 256)
        .unwrap()
        .with_storage_mode(MTLStorageMode::Private);
    assert_eq!(private.shared_block(), None);
    let mut compute = cmd.compute_command_encoder();
    compute.set_buffer(&input, false);
    compute.set_buffer(&output, true);
    compute.set_buffer(&private, true);
    compute.dispatch_threadgroups(1, 1, 1);
    compute.end_encoding();
    assert!(cmd.wrote_block(25));
    assert!(!cmd.wrote_block(24));
    assert!(!cmd.writes_unbound(), "bound dispatch is not unbound");
    assert!(cmd.invalidate_plan_for(24, ATOM, noncoherent(256)).is_empty());
    assert_eq!(
        cmd.invalidate_plan_for(25, ATOM, noncoherent(256)),
        vec![SharedRange::new(25, 0, 256)]
    );

    eprintln!(
        "written ranges: invalidate_calls={} invalidate_bytes={} dst_written_ranges={:?}",
        stats.invalidate_calls,
        stats.invalidate_bytes,
        cmd.written_ranges(22),
    );
}

/// Conservative queries: committed and unbound states answer
/// true; `use_resource` write access records a write and
/// read access declares the block read.
#[test]
fn conservative_queries_and_use_resource() {
    let device = MTLDevice::default_device();
    let mut queue = device.new_command_queue();
    let mut cmd = queue.make_command_buffer();

    assert!(!cmd.reads_unbound());
    assert!(!cmd.writes_unbound());
    assert!(!cmd.wrote_block(31));

    cmd.use_resource(
        ArgumentResourceRef::Texture { id: 31 },
        MTLResourceUsage::Read,
    );
    assert!(!cmd.wrote_block(31));
    assert!(cmd.coherence_tracker().read_block(31));
    assert!(cmd.invalidate_plan_for(31, ATOM, noncoherent(1024)).is_empty());

    cmd.use_resource(
        ArgumentResourceRef::Buffer { id: 32, offset: 64 },
        MTLResourceUsage::Write,
    );
    assert!(cmd.wrote_block(32));
    assert_eq!(
        cmd.invalidate_plan_for(32, ATOM, noncoherent(4096)),
        vec![SharedRange::new(32, 64, 4032)],
        "whole-block write from the declared offset"
    );

    // Unbound dispatch: every block may have been written.
    cmd.dispatch_compute(1, 1, 1);
    assert!(cmd.writes_unbound());
    assert!(cmd.reads_unbound());
    assert!(cmd.wrote_block(31));
    assert!(cmd.wrote_block(999));
    assert_eq!(
        cmd.invalidate_plan_for(31, ATOM, noncoherent(1024)),
        vec![SharedRange::new(31, 0, 1024)],
        "unbound write falls back to whole-block invalidate"
    );

    // Committed: queries stay conservative, plans stay exact
    // where the record allows.
    let mut cmd2 = queue.make_command_buffer();
    let mut buf = device.new_buffer(33, 128).unwrap();
    let mut blit = cmd2.blit_command_encoder();
    blit.fill_buffer(&mut buf, 0, 16, 1).unwrap();
    blit.end_encoding();
    assert!(!cmd2.wrote_block(34));
    cmd2.commit();
    assert!(cmd2.is_committed());
    assert!(cmd2.reads_unbound());
    assert!(cmd2.writes_unbound());
    assert!(cmd2.wrote_block(34));
    assert_eq!(
        cmd2.invalidate_plan_for(33, ATOM, noncoherent(128)),
        vec![SharedRange::new(33, 0, 64)]
    );
    assert!(cmd2.invalidate_plan_for(34, ATOM, noncoherent(128)).is_empty());

    eprintln!("conservative queries: unbound+committed true, plans exact");
}

/// Textures placed directly in a Shared heap block record
/// writes against the heap block at their heap offset;
/// `use_heap` declarations resolve the same way.
#[test]
fn heap_placed_texture_tracks_heap_block() {
    let device = MTLDevice::default_device();
    let mut queue = device.new_command_queue();
    let mut cmd = queue.make_command_buffer();

    let mut heap = MTLHeap::new_shared(900, 64 * 1024).unwrap();
    let first = heap.new_texture(41, 16, 16).unwrap();
    let second = heap.new_texture(42, 16, 16).unwrap();
    assert_eq!(heap.shared_range(41), Some(first.shared_range(900)));
    assert!(second.offset > first.offset);

    let mut tex = device.new_texture(42, 16, 16, "VK_FORMAT_R8G8B8A8_UNORM").unwrap();
    tex.place_in_shared_block(900, second.offset as u64);
    assert_eq!(tex.shared_block(), Some(900));
    assert_eq!(tex.shared_range(), heap.shared_range(42));

    let mut src = device.new_buffer(43, 16 * 16 * 4).unwrap();
    src.write(0, &vec![3u8; 16 * 16 * 4]).unwrap();
    let mut blit = cmd.blit_command_encoder();
    blit.copy_buffer_to_texture(&src, &mut tex).unwrap();
    blit.end_encoding();

    assert!(cmd.wrote_block(900));
    assert!(!cmd.wrote_block(42), "writes land on the heap block, not the texture id");
    assert_eq!(
        cmd.written_ranges(900),
        &[ByteRange::new(second.offset as u64, 16 * 16 * 4)]
    );
    let invalidate = cmd.invalidate_plan_for(900, ATOM, noncoherent(64 * 1024));
    assert_eq!(
        invalidate,
        vec![SharedRange::new(900, second.offset as u64, 16 * 16 * 4)]
    );

    // use_heap with ReadWrite resolves both placements.
    let mut cmd2 = queue.make_command_buffer();
    let mut blit2 = cmd2.blit_command_encoder();
    blit2.use_heap(&heap, MTLResourceUsage::ReadWrite);
    blit2.end_encoding();
    assert!(cmd2.wrote_block(900));
    // The two placements touch (1024-byte textures back to
    // back), so the recorded ranges merge into one span.
    assert_eq!(
        cmd2.written_ranges(900),
        &[ByteRange::new(first.offset as u64, 2 * 16 * 16 * 4)]
    );

    // Region writes record the region span inside the block.
    let mut cmd3 = queue.make_command_buffer();
    let pool = metal_compat::StagingPool::new();
    let mut blit3 = cmd3.blit_command_encoder();
    blit3
        .upload_via_staging(
            &pool,
            &mut tex,
            MTLRegion::new(2, 1, 4, 2),
            &vec![9u8; 4 * 2 * 4],
            4 * 4,
        )
        .unwrap();
    blit3.end_encoding();
    let pitch = 16u64 * 4;
    let first_byte = second.offset as u64 + pitch + 2 * 4;
    let last_byte = second.offset as u64 + 2 * pitch + 6 * 4;
    assert_eq!(
        cmd3.written_ranges(900),
        &[ByteRange::new(first_byte, last_byte - first_byte)]
    );

    eprintln!(
        "heap block 900: texture 42 at offset {} invalidate_bytes={}",
        second.offset,
        invalidate.iter().map(|r| r.size).sum::<u64>(),
    );
}
