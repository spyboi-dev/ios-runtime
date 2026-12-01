//! AVFoundation round 4: the audio engine graph.
//!
//! An engine is a node graph: attach nodes, connect them, start
//! the engine, and the player node advances its position on a
//! caller-driven clock. The mixer sums its inputs times volume
//! and clamps to [-1, 1]; no samples leave the process, so the
//! numbers are the verification. `AVAudioUnit` is the base unit
//! with named parameters and a bypass flag.

use super::AVError;
use std::collections::HashMap;

/// One node in an engine graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AVAudioNode {
    pub id: u32,
    pub kind: String,
}

/// `AVAudioEngine`: attach and connect nodes, start and stop.
/// Starting requires at least one node; connecting requires
/// both nodes to be attached.
#[derive(Debug, Default)]
pub struct AVAudioEngine {
    nodes: Vec<AVAudioNode>,
    connections: Vec<(u32, u32)>,
    running: bool,
    next_id: u32,
}

impl AVAudioEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn attach(&mut self, kind: &str) -> u32 {
        self.next_id += 1;
        let id = self.next_id;
        self.nodes.push(AVAudioNode {
            id,
            kind: kind.to_string(),
        });
        id
    }

    pub fn node(&self, id: u32) -> Option<&AVAudioNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn connect(&mut self, from: u32, to: u32) -> Result<(), AVError> {
        if self.node(from).is_none() {
            return Err(AVError::UnknownNode(from));
        }
        if self.node(to).is_none() {
            return Err(AVError::UnknownNode(to));
        }
        self.connections.push((from, to));
        Ok(())
    }

    pub fn connections(&self) -> &[(u32, u32)] {
        &self.connections
    }

    pub fn start(&mut self) -> Result<(), AVError> {
        if self.nodes.is_empty() {
            return Err(AVError::NotStarted);
        }
        self.running = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.running = false;
    }
}

/// `AVAudioPlayerNode`: schedule buffers and play them.
/// Position advances through `advance()` at the buffer sample
/// rate; the node stops at the end of the scheduled samples.
#[derive(Debug, Clone)]
pub struct AVAudioPlayerNode {
    sample_rate: u32,
    scheduled: u64,
    played: u64,
    playing: bool,
}

impl AVAudioPlayerNode {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            scheduled: 0,
            played: 0,
            playing: false,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn schedule_buffer(&mut self, samples: u64) {
        self.scheduled += samples;
    }

    pub fn scheduled_samples(&self) -> u64 {
        self.scheduled
    }

    pub fn played_samples(&self) -> u64 {
        self.played
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn play(&mut self) -> Result<(), AVError> {
        if self.scheduled == 0 {
            return Err(AVError::EmptyBuffer);
        }
        self.playing = true;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.played = 0;
    }

    /// Advance playback by `seconds`. Returns the samples
    /// consumed; the node stops when the schedule runs out.
    pub fn advance(&mut self, seconds: f64) -> u64 {
        if !self.playing {
            return 0;
        }
        let want = (seconds * self.sample_rate as f64) as u64;
        let take = want.min(self.scheduled - self.played);
        self.played += take;
        if self.played >= self.scheduled {
            self.playing = false;
        }
        take
    }
}

/// `AVAudioMixerNode`: volume and pan over summed inputs.
#[derive(Debug, Clone)]
pub struct AVAudioMixerNode {
    pub volume: f32,
    pub pan: f32,
}

impl AVAudioMixerNode {
    pub fn new() -> Self {
        Self {
            volume: 1.0,
            pan: 0.0,
        }
    }

    /// Mix the inputs: sum times volume, clamped to [-1, 1].
    /// Pan splits the result between left and right channels
    /// with a constant-power law.
    pub fn mix(&self, inputs: &[f32]) -> (f32, f32) {
        let sum: f32 = inputs.iter().sum::<f32>() * self.volume;
        let clamped = sum.clamp(-1.0, 1.0);
        let angle = (self.pan + 1.0) * std::f32::consts::FRAC_PI_4;
        (clamped * angle.cos(), clamped * angle.sin())
    }
}

impl Default for AVAudioMixerNode {
    fn default() -> Self {
        Self::new()
    }
}

/// `AVAudioUnit`: a named unit with parameters and a bypass.
/// A bypassed unit passes its input through unchanged; the
/// caller reads that from `bypass`.
#[derive(Debug, Clone)]
pub struct AVAudioUnit {
    pub name: String,
    pub bypass: bool,
    parameters: HashMap<String, f32>,
}

impl AVAudioUnit {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            bypass: false,
            parameters: HashMap::new(),
        }
    }

    pub fn set_parameter(&mut self, name: &str, value: f32) {
        self.parameters.insert(name.to_string(), value);
    }

    pub fn parameter(&self, name: &str) -> Option<f32> {
        self.parameters.get(name).copied()
    }

    /// Apply the unit's gain parameter to a sample, or pass it
    /// through when bypassed or when no gain is set.
    pub fn process(&self, sample: f32) -> f32 {
        if self.bypass {
            return sample;
        }
        match self.parameter("gain") {
            Some(gain) => sample * gain,
            None => sample,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_attaches_connects_and_starts() {
        let mut engine = AVAudioEngine::new();
        assert!(engine.start().is_err());
        let player = engine.attach("AVAudioPlayerNode");
        let mixer = engine.attach("AVAudioMixerNode");
        engine.connect(player, mixer).unwrap();
        assert_eq!(engine.connections(), &[(player, mixer)]);
        engine.start().unwrap();
        assert!(engine.is_running());
        engine.stop();
        assert!(!engine.is_running());
    }

    #[test]
    fn engine_rejects_unknown_nodes() {
        let mut engine = AVAudioEngine::new();
        let player = engine.attach("AVAudioPlayerNode");
        assert!(matches!(
            engine.connect(player, 99),
            Err(AVError::UnknownNode(99))
        ));
    }

    #[test]
    fn player_node_plays_to_the_end_of_the_schedule() {
        let mut node = AVAudioPlayerNode::new(44100);
        assert!(node.play().is_err());
        node.schedule_buffer(44100);
        node.play().unwrap();
        assert_eq!(node.advance(0.5), 22050);
        assert!(node.is_playing());
        assert_eq!(node.advance(0.5), 22050);
        assert!(!node.is_playing());
        assert_eq!(node.played_samples(), 44100);
    }

    #[test]
    fn mixer_sums_and_clamps() {
        let mixer = AVAudioMixerNode::new();
        let (left, right) = mixer.mix(&[0.5, 0.25]);
        assert!((left - 0.5303).abs() < 0.001);
        assert!((right - 0.5303).abs() < 0.001);
        let (left, _) = mixer.mix(&[2.0, 2.0]);
        assert_eq!(left, std::f32::consts::FRAC_1_SQRT_2);
    }

    #[test]
    fn mixer_pan_moves_between_channels() {
        let mut mixer = AVAudioMixerNode::new();
        mixer.pan = -1.0;
        let (left, right) = mixer.mix(&[1.0]);
        assert_eq!(left, 1.0);
        assert!(right.abs() < 0.0001);
        mixer.pan = 1.0;
        let (left, right) = mixer.mix(&[1.0]);
        assert!(left.abs() < 0.0001);
        assert_eq!(right, 1.0);
    }

    #[test]
    fn audio_unit_gain_and_bypass() {
        let mut unit = AVAudioUnit::new("reverb");
        unit.set_parameter("gain", 0.5);
        assert_eq!(unit.process(1.0), 0.5);
        unit.bypass = true;
        assert_eq!(unit.process(1.0), 1.0);
        assert_eq!(unit.parameter("missing"), None);
    }
}
