package dev.spyboy.iosruntime;

import android.content.Context;
import android.database.ContentObserver;
import android.media.AudioAttributes;
import android.media.AudioDeviceCallback;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioTrack;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/**
 * Plays mixed guest audio. A writer thread pulls 44.1 kHz
 * stereo PCM16 from the bridge (nativePullAudio) and writes
 * it to a stream-mode AudioTrack; the track's clock paces
 * playback, and ring shortfalls arrive as silence from the
 * bridge. Start and stop follow the guest session lifecycle:
 * start after a successful IPA load, stop before shutdown.
 *
 * Session volume syncs two ways with Android's STREAM_MUSIC
 * volume through VolumeSync: the guest AVAudioSession volume
 * sets the system stream volume (the single application
 * point; track gain stays 1.0), and Android media-volume
 * changes set the guest session back. This class is the only
 * audio sink owner, so it is the only reporter. The current
 * guest volume applies at start and reapplies on route
 * change. When no AudioManager is available the legacy
 * track-gain path applies the guest volume instead.
 */
public class AudioOutput {
    private static final int SAMPLE_RATE = 44100;
    private static final int CHANNELS = 2;
    private static final int BYTES_PER_FRAME = 4;
    /** 50 ms of audio per pull. */
    private static final int PULL_FRAMES = SAMPLE_RATE / 20;

    private final RuntimeBridge bridge;
    private final Context context;
    private final VolumeSync sync = new VolumeSync();
    private AudioTrack track;
    private Thread writer;
    private volatile boolean running;
    private AudioManager audioManager;
    private ContentObserver volumeObserver;
    private AudioDeviceCallback deviceCallback;

    public AudioOutput(RuntimeBridge bridge, Context context) {
        this.bridge = bridge;
        this.context = context;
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
        startVolumeSync();
        writer = new Thread(this::writeLoop, "iosruntime-audio");
        writer.start();
    }

    public synchronized void stop() {
        running = false;
        stopVolumeSync();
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

    /**
     * Wires the two-way volume sync: initial application of
     * the current guest volume, a settings observer for host
     * media-volume changes, and a device callback that
     * reapplies the guest volume on route change.
     */
    private void startVolumeSync() {
        if (context == null) {
            return;
        }
        Context app = context.getApplicationContext();
        audioManager = (AudioManager) app.getSystemService(Context.AUDIO_SERVICE);
        if (audioManager == null) {
            return;
        }
        // System stream volume is the single application
        // point; the track itself stays at unity gain.
        track.setVolume(1.0f);
        applyStep(sync.initialStep(bridge.nativeAudioVolumeMilli(), maxStep()));

        Handler handler = new Handler(Looper.getMainLooper());
        volumeObserver = new ContentObserver(handler) {
            @Override
            public void onChange(boolean selfChange) {
                onHostVolumeChanged();
            }
        };
        app.getContentResolver().registerContentObserver(
                Settings.System.CONTENT_URI, true, volumeObserver);

        deviceCallback = new AudioDeviceCallback() {
            @Override
            public void onAudioDevicesAdded(AudioDeviceInfo[] addedDevices) {
                reapplyGuestVolume();
            }

            @Override
            public void onAudioDevicesRemoved(AudioDeviceInfo[] removedDevices) {
                reapplyGuestVolume();
            }
        };
        audioManager.registerAudioDeviceCallback(deviceCallback, handler);
    }

    private void stopVolumeSync() {
        if (context != null && volumeObserver != null) {
            context.getApplicationContext().getContentResolver()
                    .unregisterContentObserver(volumeObserver);
        }
        volumeObserver = null;
        if (audioManager != null && deviceCallback != null) {
            audioManager.unregisterAudioDeviceCallback(deviceCallback);
        }
        deviceCallback = null;
        audioManager = null;
    }

    /** Android's media volume moved: push it to the guest session. */
    private void onHostVolumeChanged() {
        AudioManager am = audioManager;
        if (!running || am == null) {
            return;
        }
        int step = am.getStreamVolume(AudioManager.STREAM_MUSIC);
        int milli = sync.onHostStep(step, maxStep());
        if (milli >= 0) {
            bridge.nativeSetHostVolumeMilli(milli);
        }
    }

    /** Output route changed: the guest volume applies again. */
    private void reapplyGuestVolume() {
        if (!running || audioManager == null) {
            return;
        }
        applyStep(sync.reapplyStep(bridge.nativeAudioVolumeMilli(), maxStep()));
    }

    private int maxStep() {
        return audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC);
    }

    private void applyStep(int step) {
        // No FLAG_SHOW_UI: the volume HUD is the guest's.
        audioManager.setStreamVolume(AudioManager.STREAM_MUSIC, step, 0);
    }

    private void writeLoop() {
        ByteBuffer buffer = ByteBuffer.allocateDirect(PULL_FRAMES * BYTES_PER_FRAME);
        buffer.order(ByteOrder.LITTLE_ENDIAN);
        int lastVolumeMilli = -1;
        while (running) {
            int volumeMilli = bridge.nativeAudioVolumeMilli();
            AudioManager am = audioManager;
            if (am != null) {
                int step = sync.onGuestMilli(
                        volumeMilli,
                        am.getStreamVolume(AudioManager.STREAM_MUSIC),
                        maxStep());
                if (step >= 0) {
                    applyStep(step);
                }
            } else if (volumeMilli != lastVolumeMilli) {
                // No system sync: legacy track-gain path.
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
