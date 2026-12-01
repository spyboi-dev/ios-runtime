//! `AVSpeechSynthesizer`: mock text to speech.
//!
//! Milestone 39. The synthesizer records utterances and the
//! events around them: speaking starts, finishes, pauses, and
//! cancels. Nothing is spoken aloud on this VM: there is no
//! speech engine here, so an utterance finishes when the host
//! calls `finish_current`, the way a real utterance finishes
//! when its audio ends. Rate, pitch, and voice are recorded on
//! the utterance, not applied to any audio.

use std::collections::VecDeque;

/// One utterance: text plus the speech parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct AVSpeechUtterance {
    pub text: String,
    /// 0.0 (slowest) to 1.0 (fastest); default 0.5.
    pub rate: f32,
    /// 0.5 (low) to 2.0 (high); default 1.0.
    pub pitch_multiplier: f32,
    /// 0.0 (silent) to 1.0 (loudest); default 1.0.
    pub volume: f32,
    pub voice: Option<String>,
}

impl AVSpeechUtterance {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.to_string(),
            rate: 0.5,
            pitch_multiplier: 1.0,
            volume: 1.0,
            voice: None,
        }
    }

    pub fn with_rate(mut self, rate: f32) -> Self {
        self.rate = rate.clamp(0.0, 1.0);
        self
    }

    pub fn with_pitch(mut self, pitch: f32) -> Self {
        self.pitch_multiplier = pitch.clamp(0.5, 2.0);
        self
    }

    pub fn with_voice(mut self, voice: &str) -> Self {
        self.voice = Some(voice.to_string());
        self
    }
}

/// What happened to an utterance, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechEvent {
    Started(String),
    Finished(String),
    Cancelled(String),
}

/// A speech synthesizer over a queue of utterances. Speaking
/// starts on `speak` when idle, otherwise the utterance waits
/// its turn.
#[derive(Debug, Default)]
pub struct AVSpeechSynthesizer {
    current: Option<AVSpeechUtterance>,
    queue: VecDeque<AVSpeechUtterance>,
    paused: bool,
    events: Vec<SpeechEvent>,
    spoken: Vec<String>,
}

impl AVSpeechSynthesizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_speaking(&self) -> bool {
        self.current.is_some() && !self.paused
    }

    pub fn is_paused(&self) -> bool {
        self.paused && self.current.is_some()
    }

    pub fn current_text(&self) -> Option<&str> {
        self.current.as_ref().map(|u| u.text.as_str())
    }

    pub fn queued_count(&self) -> usize {
        self.queue.len()
    }

    /// Queue an utterance. Starts it at once when idle.
    pub fn speak(&mut self, utterance: AVSpeechUtterance) {
        if self.current.is_none() {
            self.events
                .push(SpeechEvent::Started(utterance.text.clone()));
            self.current = Some(utterance);
        } else {
            self.queue.push_back(utterance);
        }
    }

    /// Finish the current utterance as if its audio ended.
    /// Starts the next queued utterance. False when nothing is
    /// speaking.
    pub fn finish_current(&mut self) -> bool {
        let Some(current) = self.current.take() else {
            return false;
        };
        self.events.push(SpeechEvent::Finished(current.text.clone()));
        self.spoken.push(current.text);
        self.paused = false;
        if let Some(next) = self.queue.pop_front() {
            self.events.push(SpeechEvent::Started(next.text.clone()));
            self.current = Some(next);
        }
        true
    }

    /// Stop speaking at once: the current utterance is cancelled
    /// and the queue is cleared. False when nothing is speaking.
    pub fn stop_speaking(&mut self) -> bool {
        let Some(current) = self.current.take() else {
            return false;
        };
        self.events
            .push(SpeechEvent::Cancelled(current.text.clone()));
        self.queue.clear();
        self.paused = false;
        true
    }

    pub fn pause_speaking(&mut self) {
        if self.current.is_some() {
            self.paused = true;
        }
    }

    pub fn continue_speaking(&mut self) {
        self.paused = false;
    }

    /// Utterance events, in order.
    pub fn events(&self) -> &[SpeechEvent] {
        &self.events
    }

    /// Texts of finished utterances, in order.
    pub fn spoken_texts(&self) -> &[String] {
        &self.spoken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utterance_parameters_clamp() {
        let u = AVSpeechUtterance::new("hello")
            .with_rate(2.0)
            .with_pitch(0.1)
            .with_voice("en-US");
        assert_eq!(u.rate, 1.0);
        assert_eq!(u.pitch_multiplier, 0.5);
        assert_eq!(u.voice.as_deref(), Some("en-US"));
    }

    #[test]
    fn speak_queues_and_finishes_in_order() {
        let mut synth = AVSpeechSynthesizer::new();
        assert!(!synth.is_speaking());
        assert!(!synth.finish_current());
        synth.speak(AVSpeechUtterance::new("one"));
        synth.speak(AVSpeechUtterance::new("two"));
        synth.speak(AVSpeechUtterance::new("three"));
        assert!(synth.is_speaking());
        assert_eq!(synth.current_text(), Some("one"));
        assert_eq!(synth.queued_count(), 2);
        assert!(synth.finish_current());
        assert_eq!(synth.current_text(), Some("two"));
        assert_eq!(synth.spoken_texts(), &["one".to_string()]);
        assert!(synth.finish_current());
        assert!(synth.finish_current());
        assert!(!synth.is_speaking());
        assert_eq!(
            synth.spoken_texts(),
            &["one".to_string(), "two".to_string(), "three".to_string()]
        );
        assert_eq!(
            synth.events(),
            &[
                SpeechEvent::Started("one".to_string()),
                SpeechEvent::Finished("one".to_string()),
                SpeechEvent::Started("two".to_string()),
                SpeechEvent::Finished("two".to_string()),
                SpeechEvent::Started("three".to_string()),
                SpeechEvent::Finished("three".to_string()),
            ]
        );
    }

    #[test]
    fn stop_cancels_current_and_clears_the_queue() {
        let mut synth = AVSpeechSynthesizer::new();
        synth.speak(AVSpeechUtterance::new("one"));
        synth.speak(AVSpeechUtterance::new("two"));
        assert!(synth.stop_speaking());
        assert!(!synth.is_speaking());
        assert_eq!(synth.queued_count(), 0);
        assert!(synth.spoken_texts().is_empty());
        assert_eq!(
            synth.events(),
            &[
                SpeechEvent::Started("one".to_string()),
                SpeechEvent::Cancelled("one".to_string()),
            ]
        );
        assert!(!synth.stop_speaking());
    }

    #[test]
    fn pause_and_continue_hold_speech() {
        let mut synth = AVSpeechSynthesizer::new();
        synth.speak(AVSpeechUtterance::new("one"));
        synth.pause_speaking();
        assert!(synth.is_paused());
        assert!(!synth.is_speaking());
        synth.continue_speaking();
        assert!(synth.is_speaking());
        assert!(!synth.is_paused());
    }
}
