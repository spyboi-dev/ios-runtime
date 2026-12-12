//! Audio-played summary: what the guest actually played, per
//! audio path, so sound output is confirmable without listening
//! (PortQuarry round 37 oracle, behavior only; that project is
//! Apache-2.0 and this is our own implementation).
//!
//! Each path counts events (one played sound, buffer, render,
//! or PCM slice) and how many of those events carried sound: a
//! buffer is audible when at least one sample is nonzero. A
//! silent buffer still counts as an event.
//!
//! Recording starts at the first summary call: events before it
//! are not counted. Each summary call drains the pending event
//! record into running totals and returns those totals, so
//! events after a summary accumulate onto the next one. Paths
//! with no events are omitted from the summary.

use std::fmt;

/// One guest audio output path the summary reports on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPath {
    /// `AudioServicesPlaySystemSound` plays.
    SystemSounds,
    /// AudioQueue buffers played to the output sink.
    AudioQueueBuffers,
    /// `AudioQueueOfflineRender` renders that produced frames.
    OfflineRenders,
    /// Guest PCM slices handed to the host output channel.
    GuestPcm,
}

impl AudioPath {
    /// All paths, in summary order.
    pub const ALL: [AudioPath; 4] = [
        AudioPath::SystemSounds,
        AudioPath::AudioQueueBuffers,
        AudioPath::OfflineRenders,
        AudioPath::GuestPcm,
    ];

    /// Short factual label used in the summary line.
    pub fn label(self) -> &'static str {
        match self {
            AudioPath::SystemSounds => "system sounds",
            AudioPath::AudioQueueBuffers => "audioqueue buffers",
            AudioPath::OfflineRenders => "offline renders",
            AudioPath::GuestPcm => "guest pcm",
        }
    }

    fn index(self) -> usize {
        match self {
            AudioPath::SystemSounds => 0,
            AudioPath::AudioQueueBuffers => 1,
            AudioPath::OfflineRenders => 2,
            AudioPath::GuestPcm => 3,
        }
    }
}

/// Event and audible counts for one path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PathCounts {
    /// Played events recorded on this path.
    pub events: u64,
    /// Events whose buffer contained a nonzero sample.
    pub audible: u64,
}

impl PathCounts {
    fn add(&mut self, other: PathCounts) {
        self.events += other.events;
        self.audible += other.audible;
    }
}

/// True when the buffer carries sound: at least one nonzero
/// sample. An empty buffer carries none.
pub fn buffer_audible(samples: &[i16]) -> bool {
    samples.iter().any(|s| *s != 0)
}

/// Per-path played-event record with running totals.
///
/// Events land in a pending record; `summary` drains that
/// record into the running totals. Recording is off until the
/// first `summary` call.
#[derive(Debug, Clone, Default)]
pub struct AudioPlayedLog {
    recording: bool,
    pending: [PathCounts; 4],
    totals: [PathCounts; 4],
}

impl AudioPlayedLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// True once the first summary call has started recording.
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Record one played event on `path`. `samples` decides
    /// audibility; the event counts even when silent. No-op
    /// until recording starts, and for empty buffers (nothing
    /// was played).
    pub fn record(&mut self, path: AudioPath, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        self.record_audible(path, buffer_audible(samples));
    }

    /// Record one played event with a precomputed audibility
    /// verdict (for paths whose samples are not i16 slices).
    pub fn record_audible(&mut self, path: AudioPath, audible: bool) {
        if !self.recording {
            return;
        }
        let counts = &mut self.pending[path.index()];
        counts.events += 1;
        if audible {
            counts.audible += 1;
        }
    }

    /// Drain the pending record into the running totals and
    /// return them with the output route and session volume.
    /// The first call starts recording, so it reports no
    /// events: everything before it went unrecorded.
    pub fn summary(&mut self, route: &str, volume: f32) -> AudioPlayedSummary {
        self.recording = true;
        for i in 0..4 {
            let drained = std::mem::take(&mut self.pending[i]);
            self.totals[i].add(drained);
        }
        AudioPlayedSummary {
            counts: self.totals,
            route: route.to_string(),
            volume,
        }
    }

    /// Running totals as of the last summary drain, without
    /// draining or starting recording.
    pub fn totals(&self) -> [PathCounts; 4] {
        self.totals
    }

    /// Totals plus the pending record, without draining: the
    /// crash-note sample. Starts recording (the note is a
    /// standing sample, so events after the first peek count),
    /// but leaves the pending record in place, so a later
    /// `summary` drain reports the same totals.
    pub fn peek_summary(&mut self, route: &str, volume: f32) -> AudioPlayedSummary {
        self.recording = true;
        let mut counts = self.totals;
        for i in 0..4 {
            counts[i].add(self.pending[i]);
        }
        AudioPlayedSummary {
            counts,
            route: route.to_string(),
            volume,
        }
    }
}

/// Drain several logs into one summary (one log per table or
/// channel, merged per path).
pub fn combined_summary(
    logs: &mut [&mut AudioPlayedLog],
    route: &str,
    volume: f32,
) -> AudioPlayedSummary {
    let mut merged = AudioPlayedSummary {
        counts: [PathCounts::default(); 4],
        route: route.to_string(),
        volume,
    };
    for log in logs {
        merged.merge(&log.summary(route, volume));
    }
    merged
}

/// What guests played since recording started, plus the output
/// route and session volume at summary time.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioPlayedSummary {
    counts: [PathCounts; 4],
    /// Output route name, e.g. "Speaker".
    pub route: String,
    /// Session output volume, 0.0..=1.0.
    pub volume: f32,
}

impl AudioPlayedSummary {
    /// Counts for one path.
    pub fn counts(&self, path: AudioPath) -> PathCounts {
        self.counts[path.index()]
    }

    /// Paths with at least one event, in summary order. Paths
    /// with nothing are omitted.
    pub fn active_paths(&self) -> Vec<(AudioPath, PathCounts)> {
        AudioPath::ALL
            .into_iter()
            .map(|p| (p, self.counts(p)))
            .filter(|(_, c)| c.events > 0)
            .collect()
    }

    /// Add another summary's counts into this one. Route and
    /// volume stay this summary's.
    pub fn merge(&mut self, other: &AudioPlayedSummary) {
        for i in 0..4 {
            self.counts[i].add(other.counts[i]);
        }
    }

    /// One factual line for the diagnostics card, e.g.
    /// "Audio played: system sounds 2 (1 audible), offline
    /// renders 3 (3 audible) · Speaker · volume 80%". With no
    /// events the path list reads "none".
    pub fn to_line(&self) -> String {
        let paths = self.active_paths();
        let played = if paths.is_empty() {
            "none".to_string()
        } else {
            paths
                .iter()
                .map(|(p, c)| format!("{} {} ({} audible)", p.label(), c.events, c.audible))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let percent = (self.volume.clamp(0.0, 1.0) * 100.0).round() as u32;
        format!("Audio played: {played} · {} · volume {percent}%", self.route)
    }

    /// The crash-note line: what guests played, by path, or
    /// `none`. Separates a guest that never asked for sound
    /// from one whose sound was lost on the way out, in the
    /// exported record a reporter sends.
    pub fn sound_played_line(&self) -> String {
        let paths = self.active_paths();
        if paths.is_empty() {
            return "sound played: none".to_string();
        }
        let played = paths
            .iter()
            .map(|(p, c)| format!("{} {} ({} audible)", p.label(), c.events, c.audible))
            .collect::<Vec<_>>()
            .join(", ");
        format!("sound played: {played}")
    }
}

impl fmt::Display for AudioPlayedSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_line())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_starts_at_first_summary() {
        let mut log = AudioPlayedLog::new();
        log.record(AudioPath::SystemSounds, &[100, -100]);
        let first = log.summary("Speaker", 1.0);
        assert!(first.active_paths().is_empty());
        assert_eq!(first.to_line(), "Audio played: none · Speaker · volume 100%");
        assert!(log.is_recording());
    }

    #[test]
    fn silent_counts_as_event_not_audible() {
        let mut log = AudioPlayedLog::new();
        log.summary("Speaker", 1.0);
        log.record(AudioPath::OfflineRenders, &[0, 0, 0]);
        log.record(AudioPath::OfflineRenders, &[0, 5, 0]);
        let s = log.summary("Speaker", 1.0);
        assert_eq!(
            s.counts(AudioPath::OfflineRenders),
            PathCounts { events: 2, audible: 1 }
        );
    }

    #[test]
    fn post_summary_events_accumulate_into_totals() {
        let mut log = AudioPlayedLog::new();
        log.summary("Speaker", 0.5);
        log.record(AudioPath::GuestPcm, &[1]);
        let s1 = log.summary("Speaker", 0.5);
        assert_eq!(s1.counts(AudioPath::GuestPcm).events, 1);
        log.record(AudioPath::GuestPcm, &[0]);
        log.record(AudioPath::GuestPcm, &[2]);
        let s2 = log.summary("Speaker", 0.5);
        assert_eq!(
            s2.counts(AudioPath::GuestPcm),
            PathCounts { events: 3, audible: 2 }
        );
        // A summary with nothing new repeats the totals.
        let s3 = log.summary("Speaker", 0.5);
        assert_eq!(s3.counts(AudioPath::GuestPcm), s2.counts(AudioPath::GuestPcm));
    }

    #[test]
    fn empty_paths_omitted_and_empty_buffers_ignored() {
        let mut log = AudioPlayedLog::new();
        log.summary("Speaker", 1.0);
        log.record(AudioPath::SystemSounds, &[]);
        log.record(AudioPath::AudioQueueBuffers, &[9]);
        let s = log.summary("Speaker", 0.8);
        let active: Vec<AudioPath> = s.active_paths().iter().map(|(p, _)| *p).collect();
        assert_eq!(active, vec![AudioPath::AudioQueueBuffers]);
        assert_eq!(
            s.to_line(),
            "Audio played: audioqueue buffers 1 (1 audible) · Speaker · volume 80%"
        );
    }

    #[test]
    fn combined_summary_merges_logs() {
        let mut a = AudioPlayedLog::new();
        let mut b = AudioPlayedLog::new();
        a.summary("Speaker", 1.0);
        b.summary("Speaker", 1.0);
        a.record(AudioPath::SystemSounds, &[3]);
        b.record(AudioPath::SystemSounds, &[0]);
        b.record(AudioPath::GuestPcm, &[3]);
        let s = combined_summary(&mut [&mut a, &mut b], "Speaker", 1.0);
        assert_eq!(
            s.counts(AudioPath::SystemSounds),
            PathCounts { events: 2, audible: 1 }
        );
        assert_eq!(s.counts(AudioPath::GuestPcm).events, 1);
    }

    #[test]
    fn peek_counts_pending_without_draining() {
        let mut log = AudioPlayedLog::new();
        // First peek starts recording and reports nothing yet.
        let p0 = log.peek_summary("Speaker", 1.0);
        assert_eq!(p0.sound_played_line(), "sound played: none");
        log.record(AudioPath::AudioQueueBuffers, &[0, 0]);
        log.record(AudioPath::AudioQueueBuffers, &[5]);
        let p1 = log.peek_summary("Speaker", 1.0);
        assert_eq!(
            p1.sound_played_line(),
            "sound played: audioqueue buffers 2 (1 audible)"
        );
        // The peek left the pending record in place: the
        // draining summary reports the same totals.
        let s = log.summary("Speaker", 1.0);
        assert_eq!(s.counts(AudioPath::AudioQueueBuffers), p1.counts(AudioPath::AudioQueueBuffers));
        // Events after the drain accumulate onto the next peek.
        log.record(AudioPath::GuestPcm, &[1]);
        let p2 = log.peek_summary("Speaker", 1.0);
        assert_eq!(
            p2.sound_played_line(),
            "sound played: audioqueue buffers 2 (1 audible), guest pcm 1 (1 audible)"
        );
    }
}
