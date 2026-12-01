//! Android bridge round 2: a bounded frame queue, touch-sequence
//! validation, the launch state machine, and frame-rate tracking.
//!
//! Milestone 16 delivers one latest frame and one touch at a
//! time. This module adds the plumbing a real launcher needs
//! around them: frames queued with sequence numbers so a slow
//! consumer drops old frames instead of blocking the renderer,
//! touch events checked as a sequence before they reach the
//! view tree, the load → window → frame → launch order enforced
//! as a state machine, and a frame rate measured on a
//! caller-driven clock.

use crate::frame::Frame;
use crate::touch::TouchPhase;
use std::collections::VecDeque;
use std::fmt;

/// Bridge errors: out-of-order calls and malformed input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    OutOfOrder { expected: &'static str, got: &'static str },
    TouchSequence(String),
    NoFrame,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfOrder { expected, got } => {
                write!(f, "bridge call out of order: expected {expected}, got {got}")
            }
            Self::TouchSequence(m) => write!(f, "bad touch sequence: {m}"),
            Self::NoFrame => write!(f, "no frame available"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// One queued frame with its sequence number.
#[derive(Debug, Clone)]
pub struct QueuedFrame {
    pub sequence: u64,
    pub frame: Frame,
}

/// Bounded frame queue. `push` drops the oldest frame when the
/// queue is full and counts the drop, so a slow Android consumer
/// never stalls the renderer. Sequence numbers start at 1 and
/// never repeat within one queue.
#[derive(Debug)]
pub struct FrameQueue {
    capacity: usize,
    queue: VecDeque<QueuedFrame>,
    next_sequence: u64,
    dropped: u64,
    delivered: u64,
}

impl FrameQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            queue: VecDeque::new(),
            next_sequence: 1,
            dropped: 0,
            delivered: 0,
        }
    }

    pub fn push(&mut self, frame: Frame) -> u64 {
        if self.queue.len() >= self.capacity {
            self.queue.pop_front();
            self.dropped += 1;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.delivered += 1;
        self.queue.push_back(QueuedFrame { sequence, frame });
        sequence
    }

    pub fn latest(&self) -> Option<&QueuedFrame> {
        self.queue.back()
    }

    pub fn pop_oldest(&mut self) -> Option<QueuedFrame> {
        self.queue.pop_front()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn delivered(&self) -> u64 {
        self.delivered
    }
}

/// Validate a raw touch event sequence before it reaches the
/// injector: a sequence opens with Down, moves and ups only
/// follow a Down, and a second Down ends the open sequence as
/// an error. `complete_taps` counts Down→Up pairs with no Move
/// between them.
pub struct TouchSequenceValidator;

impl TouchSequenceValidator {
    pub fn validate(events: &[(TouchPhase, f32, f32)]) -> Result<(), BridgeError> {
        let mut down = false;
        for (i, (phase, _, _)) in events.iter().enumerate() {
            match phase {
                TouchPhase::Down => {
                    if down {
                        return Err(BridgeError::TouchSequence(format!(
                            "Down at index {i} while a touch is already down"
                        )));
                    }
                    down = true;
                }
                TouchPhase::Move | TouchPhase::Up | TouchPhase::Cancel => {
                    if !down {
                        return Err(BridgeError::TouchSequence(format!(
                            "{phase:?} at index {i} with no touch down"
                        )));
                    }
                    if *phase == TouchPhase::Up || *phase == TouchPhase::Cancel {
                        down = false;
                    }
                }
            }
        }
        if down {
            return Err(BridgeError::TouchSequence(
                "sequence ends with a touch still down".to_string(),
            ));
        }
        Ok(())
    }

    pub fn complete_taps(events: &[(TouchPhase, f32, f32)]) -> usize {
        let mut taps = 0;
        let mut down = false;
        let mut moved = false;
        for (phase, _, _) in events {
            match phase {
                TouchPhase::Down => {
                    down = true;
                    moved = false;
                }
                TouchPhase::Move => moved = true,
                TouchPhase::Up => {
                    if down && !moved {
                        taps += 1;
                    }
                    down = false;
                }
                TouchPhase::Cancel => {
                    down = false;
                }
            }
        }
        taps
    }
}

/// Launch order for one guest: an .ipa loads, the demo window
/// is set up, a frame renders, then the guest launches. Each
/// step records itself; a step called early is an error, and
/// `reset` returns to Idle so the next guest can launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchState {
    #[default]
    Idle,
    IpaLoaded,
    WindowReady,
    FrameRendered,
    Launched,
}

#[derive(Debug, Default)]
pub struct LaunchSession {
    state: LaunchState,
    launches: u64,
    log: Vec<String>,
}

impl LaunchSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> LaunchState {
        self.state
    }

    pub fn launches(&self) -> u64 {
        self.launches
    }

    pub fn log(&self) -> &[String] {
        &self.log
    }

    fn require(&self, expected: LaunchState, step: &'static str) -> Result<(), BridgeError> {
        if self.state != expected {
            return Err(BridgeError::OutOfOrder {
                expected: match expected {
                    LaunchState::Idle => "idle",
                    LaunchState::IpaLoaded => "ipa loaded",
                    LaunchState::WindowReady => "window ready",
                    LaunchState::FrameRendered => "frame rendered",
                    LaunchState::Launched => "launched",
                },
                got: step,
            });
        }
        Ok(())
    }

    pub fn load_ipa(&mut self, bundle_id: &str) -> Result<(), BridgeError> {
        self.require(LaunchState::Idle, "load_ipa")?;
        self.state = LaunchState::IpaLoaded;
        self.log.push(format!("loaded {bundle_id}"));
        Ok(())
    }

    pub fn setup_window(&mut self) -> Result<(), BridgeError> {
        self.require(LaunchState::IpaLoaded, "setup_window")?;
        self.state = LaunchState::WindowReady;
        self.log.push("window ready".to_string());
        Ok(())
    }

    pub fn render_frame(&mut self) -> Result<(), BridgeError> {
        self.require(LaunchState::WindowReady, "render_frame")?;
        self.state = LaunchState::FrameRendered;
        self.log.push("frame rendered".to_string());
        Ok(())
    }

    pub fn launch(&mut self) -> Result<(), BridgeError> {
        self.require(LaunchState::FrameRendered, "launch")?;
        self.state = LaunchState::Launched;
        self.launches += 1;
        self.log.push("launched".to_string());
        Ok(())
    }

    pub fn reset(&mut self) {
        self.state = LaunchState::Idle;
        self.log.push("reset".to_string());
    }
}

/// Frame rate over a caller-driven clock: record the time of
/// each delivered frame in milliseconds and read the rate over
/// the last second. No wall clock is read, so tests are exact.
#[derive(Debug, Default)]
pub struct FrameRateTracker {
    times_ms: VecDeque<u64>,
}

impl FrameRateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_frame(&mut self, now_ms: u64) {
        self.times_ms.push_back(now_ms);
        while let Some(front) = self.times_ms.front() {
            if *front + 1000 <= now_ms {
                self.times_ms.pop_front();
            } else {
                break;
            }
        }
    }

    /// Frames in the last 1000 ms, as a rate per second.
    pub fn fps(&self) -> u64 {
        self.times_ms.len() as u64
    }

    pub fn frames_tracked(&self) -> usize {
        self.times_ms.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_frame(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            stride: width * 4,
            rgba: vec![255u8; (width * height * 4) as usize],
        }
    }

    #[test]
    fn frame_queue_drops_oldest_when_full() {
        let mut queue = FrameQueue::new(2);
        let s1 = queue.push(solid_frame(2, 2));
        let s2 = queue.push(solid_frame(2, 2));
        let s3 = queue.push(solid_frame(2, 2));
        assert_eq!((s1, s2, s3), (1, 2, 3));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.delivered(), 3);
        assert_eq!(queue.pop_oldest().unwrap().sequence, 2);
        assert_eq!(queue.latest().unwrap().sequence, 3);
    }

    #[test]
    fn frame_queue_latest_pixel_reads_back() {
        let mut queue = FrameQueue::new(4);
        queue.push(solid_frame(2, 2));
        let latest = queue.latest().unwrap();
        assert_eq!(latest.frame.pixel(0, 0), Some([255, 255, 255, 255]));
        assert_eq!(latest.frame.pixel(2, 0), None);
    }

    #[test]
    fn touch_sequence_validator_accepts_tap_and_drag() {
        let tap = [
            (TouchPhase::Down, 10.0, 10.0),
            (TouchPhase::Up, 10.0, 10.0),
        ];
        assert!(TouchSequenceValidator::validate(&tap).is_ok());
        assert_eq!(TouchSequenceValidator::complete_taps(&tap), 1);
        let drag = [
            (TouchPhase::Down, 10.0, 10.0),
            (TouchPhase::Move, 12.0, 10.0),
            (TouchPhase::Move, 14.0, 10.0),
            (TouchPhase::Up, 14.0, 10.0),
        ];
        assert!(TouchSequenceValidator::validate(&drag).is_ok());
        assert_eq!(TouchSequenceValidator::complete_taps(&drag), 0);
    }

    #[test]
    fn touch_sequence_validator_rejects_up_without_down() {
        let events = [(TouchPhase::Up, 10.0, 10.0)];
        assert!(TouchSequenceValidator::validate(&events).is_err());
    }

    #[test]
    fn touch_sequence_validator_rejects_double_down() {
        let events = [
            (TouchPhase::Down, 10.0, 10.0),
            (TouchPhase::Down, 12.0, 10.0),
        ];
        assert!(TouchSequenceValidator::validate(&events).is_err());
    }

    #[test]
    fn touch_sequence_validator_rejects_unfinished_sequence() {
        let events = [(TouchPhase::Down, 10.0, 10.0)];
        assert!(TouchSequenceValidator::validate(&events).is_err());
    }

    #[test]
    fn launch_session_runs_full_order() {
        let mut session = LaunchSession::new();
        assert_eq!(session.state(), LaunchState::Idle);
        session.load_ipa("com.spyboy.testapp").unwrap();
        session.setup_window().unwrap();
        session.render_frame().unwrap();
        session.launch().unwrap();
        assert_eq!(session.state(), LaunchState::Launched);
        assert_eq!(session.launches(), 1);
        assert_eq!(session.log().len(), 4);
        session.reset();
        assert_eq!(session.state(), LaunchState::Idle);
    }

    #[test]
    fn launch_session_rejects_launch_before_frame() {
        let mut session = LaunchSession::new();
        assert!(matches!(
            session.launch(),
            Err(BridgeError::OutOfOrder { .. })
        ));
        session.load_ipa("com.spyboy.testapp").unwrap();
        assert!(session.render_frame().is_err());
        assert_eq!(session.state(), LaunchState::IpaLoaded);
    }

    #[test]
    fn frame_rate_tracker_counts_last_second() {
        let mut tracker = FrameRateTracker::new();
        for i in 0..21u64 {
            tracker.record_frame(i * 50);
        }
        // Frames at 0..1000ms: the window (t, t+1000] keeps
        // 1000, 950, ... down to 50, i.e. 20 frames.
        assert_eq!(tracker.fps(), 20);
        tracker.record_frame(2000);
        assert_eq!(tracker.fps(), 1);
    }
}
