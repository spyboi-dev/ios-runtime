//! Metal round 3: capture and resource heaps.
//!
//! Milestone 37. `MTLCaptureManager` records the translated
//! Vulkan commands of committed command buffers into frames and
//! replays them, the way `MTLCaptureManager` on a real device
//! records GPU work for Xcode. `MTLHeap` places buffers and
//! textures in one backing allocation at 256-byte alignment, the
//! placement alignment Metal documents for heap resources.
//!
//! Grounded in `docs/reference/hakios-metal.md`: HakiOS draws the
//! window server on a real Adreno 642L two ways, hakios-metal
//! (AIR to NIR to ir3 through Mesa, 100 to 118 fps) and
//! metal2vulkan (AIR to SPIR-V to Turnip, 41 to 57 fps). This
//! runtime's path is the second shape with a software driver:
//! MSL to SPIR-V through rspirv, then lavapipe. The audit in
//! `docs/ARCHITECTURE.md` says what matches and what does not.

use super::{MetalError, MTLCommandBuffer, VulkanCommand};

/// Placement alignment for heap resources, in bytes.
pub const HEAP_ALIGNMENT: usize = 256;

fn align_up(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) / alignment * alignment
}

/// What a heap allocation holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeapAllocationKind {
    Buffer,
    Texture,
}

/// One placement in a heap: an id, a byte offset, a length, and
/// what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeapAllocation {
    pub id: u32,
    pub offset: usize,
    pub length: usize,
    pub kind: HeapAllocationKind,
}

impl HeapAllocation {
    /// This placement as a range in Shared block `block`.
    pub fn shared_range(
        &self,
        block: super::coherence::SharedBlockId,
    ) -> super::coherence::SharedRange {
        super::coherence::SharedRange::new(block, self.offset as u64, self.length as u64)
    }
}

/// A resource heap: one backing allocation with bump placement.
/// Offsets only grow, so two allocations can never overlap, and
/// an allocation that does not fit is an error, not a silent
/// truncation.
#[derive(Debug, Default)]
pub struct MTLHeap {
    pub size: usize,
    used: usize,
    allocations: Vec<HeapAllocation>,
    /// The Shared block this heap's backing allocation is,
    /// when the heap is Shared. Placements in a Shared heap
    /// resolve coherence to this block.
    block_id: Option<super::coherence::SharedBlockId>,
}

impl MTLHeap {
    pub fn new(size: usize) -> Result<Self, MetalError> {
        if size == 0 {
            return Err(MetalError::InvalidSize { length: 0 });
        }
        Ok(Self {
            size,
            used: 0,
            allocations: Vec::new(),
            block_id: None,
        })
    }

    /// A Shared heap whose backing allocation is Shared block
    /// `block`. Textures and buffers placed in it record
    /// coherence writes against that block at their heap
    /// offsets.
    pub fn new_shared(
        block: super::coherence::SharedBlockId,
        size: usize,
    ) -> Result<Self, MetalError> {
        let mut heap = Self::new(size)?;
        heap.block_id = Some(block);
        Ok(heap)
    }

    /// The Shared block backing this heap, when it is Shared.
    pub fn block_id(&self) -> Option<super::coherence::SharedBlockId> {
        self.block_id
    }

    /// The range allocation `id` occupies in the heap's
    /// Shared block, when the heap is Shared and the
    /// allocation exists.
    pub fn shared_range(&self, id: u32) -> Option<super::coherence::SharedRange> {
        let block = self.block_id?;
        let allocation = self.allocation(id)?;
        Some(super::coherence::SharedRange::new(
            block,
            allocation.offset as u64,
            allocation.length as u64,
        ))
    }

    /// Place a buffer of `length` bytes. The offset is the first
    /// 256-byte-aligned address at or after the current end.
    pub fn new_buffer(
        &mut self,
        id: u32,
        length: usize,
    ) -> Result<HeapAllocation, MetalError> {
        if length == 0 {
            return Err(MetalError::InvalidSize { length: 0 });
        }
        self.place(id, length, HeapAllocationKind::Buffer)
    }

    /// Place a texture of `width` by `height` pixels, 4 bytes
    /// per pixel.
    pub fn new_texture(
        &mut self,
        id: u32,
        width: u32,
        height: u32,
    ) -> Result<HeapAllocation, MetalError> {
        let length = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(MetalError::InvalidSize { length: 0 })?;
        if length == 0 {
            return Err(MetalError::InvalidSize { length: 0 });
        }
        self.place(id, length, HeapAllocationKind::Texture)
    }

    fn place(
        &mut self,
        id: u32,
        length: usize,
        kind: HeapAllocationKind,
    ) -> Result<HeapAllocation, MetalError> {
        let offset = align_up(self.used, HEAP_ALIGNMENT);
        let end = offset.checked_add(length).ok_or(MetalError::OutOfBounds {
            offset,
            length: self.size,
        })?;
        if end > self.size {
            return Err(MetalError::OutOfBounds {
                offset,
                length: self.size,
            });
        }
        let allocation = HeapAllocation {
            id,
            offset,
            length,
            kind,
        };
        self.allocations.push(allocation);
        self.used = end;
        Ok(allocation)
    }

    /// Bytes placed so far, including alignment padding.
    pub fn used(&self) -> usize {
        self.used
    }

    /// Bytes still free.
    pub fn available(&self) -> usize {
        self.size - self.used
    }

    pub fn allocations(&self) -> &[HeapAllocation] {
        &self.allocations
    }

    pub fn allocation(&self, id: u32) -> Option<HeapAllocation> {
        self.allocations.iter().find(|a| a.id == id).copied()
    }
}

/// One captured frame: a label and the translated commands a
/// command buffer recorded, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedFrame {
    pub label: String,
    pub commands: Vec<VulkanCommand>,
}

/// Capture manager: records command buffers into frames while
/// capturing, and replays frames back into fresh command
/// buffers. Nothing executes on a GPU here; the recorded
/// command list is what the host verifies, the same way the
/// lavapipe path verifies a render by its commands and pixels.
#[derive(Debug, Default)]
pub struct MTLCaptureManager {
    capturing: bool,
    current_label: String,
    current_commands: Vec<VulkanCommand>,
    frames: Vec<CapturedFrame>,
}

impl MTLCaptureManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start capturing a frame with `label`. Fails when a
    /// capture is already in progress.
    pub fn start_capture(&mut self, label: &str) -> Result<(), MetalError> {
        if self.capturing {
            return Err(MetalError::AlreadyCapturing);
        }
        self.capturing = true;
        self.current_label = label.to_string();
        self.current_commands.clear();
        Ok(())
    }

    /// Record one command buffer's commands into the frame in
    /// progress. The buffer must be committed first.
    pub fn capture_command_buffer(
        &mut self,
        buffer: &MTLCommandBuffer,
    ) -> Result<(), MetalError> {
        if !self.capturing {
            return Err(MetalError::NotCapturing);
        }
        if !buffer.is_committed() {
            return Err(MetalError::NotCommitted);
        }
        self.current_commands.extend_from_slice(buffer.commands());
        Ok(())
    }

    /// Stop capturing and keep the frame. Returns the frame.
    pub fn stop_capture(&mut self) -> Result<CapturedFrame, MetalError> {
        if !self.capturing {
            return Err(MetalError::NotCapturing);
        }
        self.capturing = false;
        let frame = CapturedFrame {
            label: std::mem::take(&mut self.current_label),
            commands: std::mem::take(&mut self.current_commands),
        };
        self.frames.push(frame.clone());
        Ok(frame)
    }

    pub fn is_capturing(&self) -> bool {
        self.capturing
    }

    pub fn frames(&self) -> &[CapturedFrame] {
        &self.frames
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Commands across all captured frames.
    pub fn command_count(&self) -> usize {
        self.frames.iter().map(|f| f.commands.len()).sum()
    }

    /// Replay one frame's commands into `buffer`, in order.
    pub fn replay_frame_into(
        &self,
        index: usize,
        buffer: &mut MTLCommandBuffer,
    ) -> Result<(), MetalError> {
        let frame = self
            .frames
            .get(index)
            .ok_or(MetalError::UnknownFrame(index))?;
        for command in &frame.commands {
            buffer.replay_command(command.clone());
        }
        Ok(())
    }

    /// Replay every captured frame into `buffer`, in order.
    pub fn replay_all_into(&self, buffer: &mut MTLCommandBuffer) {
        for frame in &self.frames {
            for command in &frame.commands {
                buffer.replay_command(command.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        translate_triangle, MTLDevice, MTLRenderPipelineState,
    };

    #[test]
    fn heap_places_buffers_at_256_byte_alignment() {
        let mut heap = MTLHeap::new(1024).unwrap();
        let a = heap.new_buffer(1, 100).unwrap();
        assert_eq!(a.offset, 0);
        assert_eq!(a.length, 100);
        let b = heap.new_buffer(2, 100).unwrap();
        assert_eq!(b.offset, 256);
        let c = heap.new_buffer(3, 512).unwrap();
        assert_eq!(c.offset, 512);
        assert_eq!(heap.used(), 1024);
        assert_eq!(heap.available(), 0);
        assert_eq!(heap.allocation(2), Some(b));
        assert_eq!(heap.allocation(99), None);
        // Nothing more fits.
        assert!(heap.new_buffer(4, 1).is_err());
    }

    #[test]
    fn heap_places_textures_and_rejects_bad_sizes() {
        let mut heap = MTLHeap::new(4096).unwrap();
        let tex = heap.new_texture(1, 16, 16).unwrap();
        assert_eq!(tex.kind, HeapAllocationKind::Texture);
        assert_eq!(tex.length, 1024);
        assert_eq!(tex.offset, 0);
        assert!(heap.new_buffer(2, 0).is_err());
        assert!(MTLHeap::new(0).is_err());
        assert!(heap.new_texture(3, 0, 16).is_err());
        // A 4096-byte texture does not fit after the first one.
        assert!(heap.new_texture(4, 32, 32).is_err());
    }

    fn triangle_buffer() -> MTLCommandBuffer {
        let device = MTLDevice::default_device();
        let pipeline =
            MTLRenderPipelineState::new(7, "triangle", "vs", "fs");
        let buffer = device.new_buffer(1, 36).unwrap();
        let mut queue = device.new_command_queue();
        let mut cmd = queue.make_command_buffer();
        translate_triangle(&mut cmd, &pipeline, &buffer, [0.0, 0.0, 0.0, 1.0]);
        cmd
    }

    #[test]
    fn capture_records_and_replays_a_frame_exactly() {
        let cmd = triangle_buffer();
        assert_eq!(cmd.commands().len(), 6);
        let mut manager = MTLCaptureManager::new();
        manager.start_capture("frame 1").unwrap();
        assert!(manager.is_capturing());
        manager.capture_command_buffer(&cmd).unwrap();
        let frame = manager.stop_capture().unwrap();
        assert!(!manager.is_capturing());
        assert_eq!(frame.label, "frame 1");
        assert_eq!(frame.commands, cmd.commands());
        assert_eq!(manager.frame_count(), 1);
        assert_eq!(manager.command_count(), 6);

        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let mut replayed = queue.make_command_buffer();
        manager.replay_frame_into(0, &mut replayed).unwrap();
        assert_eq!(replayed.commands(), cmd.commands());
        assert!(manager.replay_frame_into(1, &mut replayed).is_err());
    }

    #[test]
    fn capture_state_errors() {
        let cmd = triangle_buffer();
        let mut manager = MTLCaptureManager::new();
        assert!(manager.capture_command_buffer(&cmd).is_err());
        assert!(manager.stop_capture().is_err());
        manager.start_capture("a").unwrap();
        assert!(matches!(
            manager.start_capture("b"),
            Err(MetalError::AlreadyCapturing)
        ));
        // An uncommitted buffer cannot be captured.
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let fresh = queue.make_command_buffer();
        assert!(matches!(
            manager.capture_command_buffer(&fresh),
            Err(MetalError::NotCommitted)
        ));
        manager.stop_capture().unwrap();
    }

    #[test]
    fn replay_all_replays_every_frame_in_order() {
        let cmd = triangle_buffer();
        let mut manager = MTLCaptureManager::new();
        for label in ["one", "two", "three"] {
            manager.start_capture(label).unwrap();
            manager.capture_command_buffer(&cmd).unwrap();
            manager.stop_capture().unwrap();
        }
        assert_eq!(manager.command_count(), 18);
        let device = MTLDevice::default_device();
        let mut queue = device.new_command_queue();
        let mut replayed = queue.make_command_buffer();
        manager.replay_all_into(&mut replayed);
        assert_eq!(replayed.commands().len(), 18);
        let mut expected = Vec::new();
        for _ in 0..3 {
            expected.extend_from_slice(cmd.commands());
        }
        assert_eq!(replayed.commands(), expected.as_slice());
    }
}
