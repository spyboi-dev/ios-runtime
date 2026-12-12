//! Audio-played summary proof: per-path event and audible
//! counts match what guests played, with silent buffers
//! counting as events but not audible.
//!
//! Sources are WAV-decoded PCM (the system-sounds decoders via
//! `DecodedPcmSource`): a silent WAV and an audible WAV drive
//! system-sound plays, AudioQueue buffer plays, and offline
//! renders; guest PCM slices go through the host output
//! channel. Recording starts at the first summary call, empty
//! paths are omitted, and post-summary events accumulate into
//! running totals.

use avfoundation::audio_output::WavFileSink;
use avfoundation::audio_played::{combined_summary, AudioPath, PathCounts};
use avfoundation::{
    AudioQueueTable, AudioStreamFormat, AudioTimeStamp, DecodedPcmSource, SystemSoundTable,
};

fn wav_bytes(samples: &[i16], rate: u32, channels: u16) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

fn silent_wav() -> Vec<u8> {
    wav_bytes(&[0i16; 8], 8000, 1)
}

fn audible_wav() -> Vec<u8> {
    wav_bytes(&[0, 1200, -1200, 2400, 0, 600, -600, 0], 8000, 1)
}

#[test]
fn audio_played_counts_are_exact() {
    let mut sounds = SystemSoundTable::new();
    let mut queues = AudioQueueTable::new();
    android_bridge::audio_out::reset();
    android_bridge::audio_out::set_session_volume(0.8);

    // Events before the first summary call are not recorded.
    let silent_id = sounds.create_from_bytes(&silent_wav()).unwrap();
    let audible_id = sounds.create_from_bytes(&audible_wav()).unwrap();
    let mut sink = WavFileSink::new(1);
    sounds.play(audible_id, &mut sink).unwrap();

    // First summaries start recording and report nothing.
    let first = sounds.played_summary("Speaker", 0.8);
    assert!(first.active_paths().is_empty(), "first summary: {first}");
    queues.played_summary("Speaker", 0.8);
    let channel_first = android_bridge::audio_out::played_summary();
    assert!(channel_first.active_paths().is_empty());

    // System sounds: one silent play, one audible play.
    sounds.play(silent_id, &mut sink).unwrap();
    sounds.play(audible_id, &mut sink).unwrap();

    // AudioQueue buffers: silent + audible enqueued and played;
    // a third enqueued buffer never plays and must not count.
    let source = DecodedPcmSource::from_sound_bytes(&audible_wav()).unwrap();
    let qid = queues
        .new_output(AudioStreamFormat::pcm_i16(8000.0, 1), Box::new(source))
        .unwrap();
    queues.enqueue_buffer(qid, &[0, 0, 0, 0]).unwrap();
    queues.enqueue_buffer(qid, &[0, 900, -900, 0]).unwrap();
    queues.enqueue_buffer(qid, &[500, 500]).unwrap();
    assert_eq!(queues.play_buffer(qid, &mut sink).unwrap(), Some(4));
    assert_eq!(queues.play_buffer(qid, &mut sink).unwrap(), Some(4));
    assert_eq!(queues.buffers_queued(qid).unwrap(), 1);

    // Offline renders from the WAV decoder source: 4 frames
    // audible, then 4 more (audible), then end of stream.
    queues
        .set_offline_render_format(qid, AudioStreamFormat::pcm_i16(8000.0, 1))
        .unwrap();
    let mut buffer = [0i16; 4];
    let out = queues
        .offline_render(qid, &AudioTimeStamp::at_sample(0.0), &mut buffer, 4)
        .unwrap();
    assert_eq!(out.frames_rendered, 4);
    let out = queues
        .offline_render(qid, &AudioTimeStamp::at_sample(4.0), &mut buffer, 4)
        .unwrap();
    assert_eq!(out.frames_rendered, 4);
    // Post-EOS render produces no frames and no event.
    let out = queues
        .offline_render(qid, &AudioTimeStamp::at_sample(8.0), &mut buffer, 4)
        .unwrap();
    assert_eq!(out.frames_rendered, 0);

    // A second queue renders the silent WAV: one silent event.
    let silent_source = DecodedPcmSource::from_sound_bytes(&silent_wav()).unwrap();
    let sqid = queues
        .new_output(AudioStreamFormat::pcm_i16(8000.0, 1), Box::new(silent_source))
        .unwrap();
    queues
        .set_offline_render_format(sqid, AudioStreamFormat::pcm_i16(8000.0, 1))
        .unwrap();
    let out = queues
        .offline_render(sqid, &AudioTimeStamp::at_sample(0.0), &mut buffer, 4)
        .unwrap();
    assert_eq!(out.frames_rendered, 4);

    // Guest PCM slices through the host output channel: one
    // silent slice, one audible slice.
    android_bridge::audio_out::mix_tick(&[android_bridge::audio_out::AudioSpan {
        player: 1,
        samples: vec![0, 0, 0, 0],
        channels: 1,
        rate: 8000,
    }]);
    android_bridge::audio_out::mix_tick(&[android_bridge::audio_out::AudioSpan {
        player: 1,
        samples: vec![0, 2000, -2000, 0],
        channels: 1,
        rate: 8000,
    }]);

    // Combined summary: exact per-path counts.
    let s_sounds = sounds.played_summary("Speaker", 0.8);
    let s_queues = queues.played_summary("Speaker", 0.8);
    let s_channel = android_bridge::audio_out::played_summary();
    let mut combined = s_sounds.clone();
    combined.merge(&s_queues);
    combined.merge(&s_channel);
    assert_eq!(
        combined.counts(AudioPath::SystemSounds),
        PathCounts { events: 2, audible: 1 }
    );
    assert_eq!(
        combined.counts(AudioPath::AudioQueueBuffers),
        PathCounts { events: 2, audible: 1 }
    );
    assert_eq!(
        combined.counts(AudioPath::OfflineRenders),
        PathCounts { events: 3, audible: 2 }
    );
    assert_eq!(
        combined.counts(AudioPath::GuestPcm),
        PathCounts { events: 2, audible: 1 }
    );
    assert_eq!(
        combined.to_line(),
        "Audio played: system sounds 2 (1 audible), audioqueue buffers 2 (1 audible), \
         offline renders 3 (2 audible), guest pcm 2 (1 audible) · Speaker · volume 80%"
    );
    eprintln!("audio played summary: {combined}");

    // Post-summary events accumulate into running totals; a
    // path with nothing new keeps its totals, and the channel
    // line carries route and volume.
    sounds.play(audible_id, &mut sink).unwrap();
    let s2 = sounds.played_summary("Speaker", 0.8);
    assert_eq!(
        s2.counts(AudioPath::SystemSounds),
        PathCounts { events: 3, audible: 2 }
    );
    let line = android_bridge::audio_out::played_summary_line();
    assert_eq!(
        line,
        "Audio played: guest pcm 2 (1 audible) · Speaker · volume 80%"
    );

    // The crash record's sampled audio note carries the
    // same counts in sound-played form, refreshed by the
    // global mix path and the summary call.
    assert_eq!(
        android_bridge::crash_record::audio_note_line(),
        "sound played: guest pcm 2 (1 audible)"
    );

    // combined_summary over fresh logs omits empty paths.
    let mut log = avfoundation::AudioPlayedLog::new();
    let empty = combined_summary(&mut [&mut log], "Speaker", 1.0);
    assert!(empty.active_paths().is_empty());
    assert_eq!(empty.to_line(), "Audio played: none · Speaker · volume 100%");
}
