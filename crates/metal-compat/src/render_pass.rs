//! In-place attachment-read barrier gate for
//! `VK_EXT_rasterization_order_attachment_access`.
//!
//! A draw that reads the attachment it writes (framebuffer
//! fetch / input-attachment reads of the current texel)
//! normally needs a per-draw in-pass barrier so each draw
//! sees the previous draw's writes. With rasterization
//! order attachment access active, the hardware already
//! guarantees rasterization-order visibility, so every
//! barrier beyond the load-to-first-read barrier is
//! redundant and skipped (iDroid #163 semantics, round 19;
//! GPL-3.0 oracle only).
//!
//! State is one flag: the first in-place read after a pass
//! begins still emits its barrier (the load-to-first-read
//! barrier), later reads in the same pass skip. The flag
//! resets on pass begin and on interrupt/teardown, so an
//! interrupted pass never leaks a skipped barrier into the
//! next pass.
//!
//! The renderer has no in-place attachment-read path yet
//! (no input attachments, no framebuffer fetch), so no
//! barrier site calls this gate today. The device owns the
//! gate, resets it at every render-pass begin and at
//! teardown, and the framebuffer-fetch work will consult
//! [`InPlaceAttachmentReadGate::should_emit_barrier`] at
//! its barrier site.

/// Barrier-skip state for in-place attachment reads in one
/// render pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlaceAttachmentReadGate {
    /// `VK_EXT_rasterization_order_attachment_access` color
    /// access is enabled on the device. When false, every
    /// in-place read emits its barrier.
    rasterization_order_active: bool,
    /// The load-to-first-read barrier is still owed: the
    /// next in-place read emits it, then clears the flag.
    in_place_first_pending: bool,
}

impl InPlaceAttachmentReadGate {
    pub fn new(rasterization_order_active: bool) -> Self {
        Self {
            rasterization_order_active,
            in_place_first_pending: true,
        }
    }

    pub fn rasterization_order_active(&self) -> bool {
        self.rasterization_order_active
    }

    /// A render pass begins: the first in-place read owes
    /// the load-to-first-read barrier again.
    pub fn begin_pass(&mut self) {
        self.in_place_first_pending = true;
    }

    /// The pass is interrupted (submission aborted, device
    /// lost, command buffer discarded): reset exactly like
    /// a fresh pass begin, so no skipped barrier leaks into
    /// later work.
    pub fn interrupt(&mut self) {
        self.in_place_first_pending = true;
    }

    /// The device is torn down: same reset as interrupt.
    pub fn teardown(&mut self) {
        self.in_place_first_pending = true;
    }

    /// Whether the next in-place attachment read must emit
    /// its in-pass barrier. With rasterization-order access
    /// active, only the first read after pass begin emits;
    /// later reads skip. Without it, every read emits.
    pub fn should_emit_barrier(&mut self) -> bool {
        if !self.rasterization_order_active {
            return true;
        }
        if self.in_place_first_pending {
            self.in_place_first_pending = false;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_read_emits_later_reads_skip_under_rasterization_order() {
        let mut gate = InPlaceAttachmentReadGate::new(true);
        gate.begin_pass();
        assert!(gate.should_emit_barrier(), "load-to-first-read barrier");
        assert!(!gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());

        // The next pass owes the first-read barrier again.
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());
    }

    #[test]
    fn interrupt_and_teardown_reset_the_pending_flag() {
        let mut gate = InPlaceAttachmentReadGate::new(true);
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());

        gate.interrupt();
        assert!(gate.should_emit_barrier());
        assert!(!gate.should_emit_barrier());

        gate.teardown();
        assert!(gate.should_emit_barrier());
    }

    #[test]
    fn without_rasterization_order_every_read_emits() {
        let mut gate = InPlaceAttachmentReadGate::new(false);
        gate.begin_pass();
        assert!(gate.should_emit_barrier());
        assert!(gate.should_emit_barrier());
        gate.interrupt();
        assert!(gate.should_emit_barrier());
    }
}
