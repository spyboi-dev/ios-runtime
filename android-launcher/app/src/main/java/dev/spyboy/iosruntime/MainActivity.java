package dev.spyboy.iosruntime;

import android.app.Activity;
import android.os.Bundle;
import android.widget.TextView;

import java.io.File;
import java.nio.file.Files;

/**
 * Minimal launcher. Initializes the runtime through the JNI bridge
 * on a worker thread. When a test-app.ipa sits in the app's files
 * directory it is loaded through the bridge (IPA launch sequence,
 * then a frame is rendered); otherwise the built-in guest proof
 * program runs and returns 42. Anything else is an error code
 * from the bridge.
 */
public class MainActivity extends Activity {
    private TextView statusView;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        statusView = new TextView(this);
        statusView.setText("iOS Runtime 0.24.0\nInitializing...");
        setContentView(statusView);

        new Thread(() -> {
            RuntimeBridge bridge = new RuntimeBridge();
            int init = bridge.nativeInit();
            if (init != 0) {
                show("init failed: " + init);
                return;
            }
            File ipa = new File(getExternalFilesDir(null), "test-app.ipa");
            if (!ipa.exists()) {
                ipa = new File(getFilesDir(), "test-app.ipa");
            }
            if (ipa.exists()) {
                try {
                    byte[] bytes = Files.readAllBytes(ipa.toPath());
                    int loaded = bridge.nativeLoadIpa(bytes);
                    if (loaded != 0) {
                        show("IPA load failed, code: " + loaded);
                    } else {
                        int rendered = bridge.nativeRenderFrame(200, 200);
                        show("iOS Runtime 0.24.0\nIPA loaded, frame rendered: " + rendered);
                    }
                } catch (Exception e) {
                    show("IPA read failed: " + e.getMessage());
                }
                bridge.nativeShutdown();
                return;
            }
            int result = bridge.nativeLaunch();
            if (result == 42) {
                show("iOS Runtime 0.24.0\nGuest proof program returned 42.\nNo IPA yet. Put test-app.ipa in Android/data/dev.spyboy.iosruntime/files/ and reopen the app.");
            } else {
                show("launch failed, code: " + result);
            }
            bridge.nativeShutdown();
        }).start();
    }

    private void show(String text) {
        runOnUiThread(() -> statusView.setText(text));
    }
}
