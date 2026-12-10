package dev.spyboy.iosruntime;

import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/**
 * Plays mixed guest audio. A writer thread pulls 44.1 kHz
 * stereo PCM16 from the bridge (nativePullAudio) and writes
 * it to a stream-mode AudioTrack; the track's clock paces
 * playback, and ring shortfalls arrive as silence from the
 * bridge. Guest AVAudioSession volume applies as track
 * volume. Start and stop follow the guest session lifecycle:
 * start after a successful IPA load, stop before shutdown.
 */
public class AudioOutput {
    private static final int SAMPLE_RATE = 44100;
    private static final int CHANNELS = 2;
    private static final int BYTES_PER_FRAME = 4;
    /** 50 ms of audio per pull. */
    private static final int PULL_FRAMES = SAMPLE_RATE / 20;

    private final RuntimeBridge bridge;
    private AudioTrack track;
    private Thread writer;
    private volatile boolean running;

    public AudioOutput(RuntimeBridge bridge) {
        this.bridge = bridge;
    }

    public synchronized void start() {
        if (running) {
            return;
        }
        int minBuffer = AudioTrack.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_OUT_STEREO,
                AudioFormat.ENCODING_PCM_16BIT);
        int bufferBytes = Math.max(minBuffer, PULL_FRAMES * BYTES_PER_FRAME * 4);
        track = new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build())
                .setAudioFormat(new AudioFormat.Builder()
                        .setSampleRate(SAMPLE_RATE)
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                        .build())
                .setBufferSizeInBytes(bufferBytes)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build();
        if (track.getState() != AudioTrack.STATE_INITIALIZED) {
            track.release();
            track = null;
            return;
        }
        running = true;
        track.play();
        writer = new Thread(this::writeLoop, "iosruntime-audio");
        writer.start();
    }

    public synchronized void stop() {
        running = false;
        if (writer != null) {
            try {
                writer.join(500);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
            writer = null;
        }
        if (track != null) {
            track.pause();
            track.flush();
            track.release();
            track = null;
        }
    }

    private void writeLoop() {
        ByteBuffer buffer = ByteBuffer.allocateDirect(PULL_FRAMES * BYTES_PER_FRAME);
        buffer.order(ByteOrder.LITTLE_ENDIAN);
        int lastVolumeMilli = -1;
        while (running) {
            int volumeMilli = bridge.nativeAudioVolumeMilli();
            if (volumeMilli != lastVolumeMilli) {
                lastVolumeMilli = volumeMilli;
                track.setVolume(volumeMilli / 1000.0f);
            }
            buffer.clear();
            int bytes = bridge.nativePullAudio(buffer);
            if (bytes <= 0) {
                sleepQuietly(5);
                continue;
            }
            buffer.position(0);
            buffer.limit(bytes);
            int written = track.write(buffer, bytes, AudioTrack.WRITE_BLOCKING);
            if (written < 0) {
                sleepQuietly(5);
            }
        }
    }

    private void sleepQuietly(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }
}
