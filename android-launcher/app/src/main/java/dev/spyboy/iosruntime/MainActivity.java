package dev.spyboy.iosruntime;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.nio.file.Files;

/**
 * Minimal launcher. Initializes the runtime through the JNI bridge
 * on a worker thread. When a test-app.ipa sits in the app's files
 * directory it is loaded through the bridge (IPA launch sequence,
 * then a frame is rendered); otherwise the built-in guest proof
 * program runs and returns 42. The Import IPA button opens the
 * system file picker, saves the chosen IPA as test-app.ipa in the
 * external files directory, and loads it. Anything else is an
 * error code from the bridge.
 */
public class MainActivity extends Activity {
    private static final int PICK_IPA = 1;

    private TextView statusView;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        statusView = new TextView(this);
        statusView.setText("iOS Runtime 0.24.0\nInitializing...");

        Button importButton = new Button(this);
        importButton.setText("Import IPA");
        importButton.setOnClickListener(v -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            startActivityForResult(intent, PICK_IPA);
        });

        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.addView(statusView);
        layout.addView(importButton);
        setContentView(layout);

        new Thread(this::runStartup).start();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != PICK_IPA || resultCode != RESULT_OK || data == null) {
            return;
        }
        Uri uri = data.getData();
        if (uri == null) {
            return;
        }
        show("Importing IPA...");
        new Thread(() -> {
            try {
                byte[] bytes = readAll(uri);
                File target = new File(getExternalFilesDir(null), "test-app.ipa");
                try (FileOutputStream out = new FileOutputStream(target)) {
                    out.write(bytes);
                }
                loadIpa(bytes);
            } catch (Exception e) {
                show("Import failed: " + e.getMessage());
            }
        }).start();
    }

    private void runStartup() {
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
                loadIpaWithBridge(bridge, bytes);
            } catch (Exception e) {
                show("IPA read failed: " + e.getMessage());
            }
            bridge.nativeShutdown();
            return;
        }
        int result = bridge.nativeLaunch();
        if (result == 42) {
            show("iOS Runtime 0.24.0\nGuest proof program returned 42.\nNo IPA yet. Tap Import IPA to load one.");
        } else {
            show("launch failed, code: " + result);
        }
        bridge.nativeShutdown();
    }

    private void loadIpa(byte[] bytes) {
        RuntimeBridge bridge = new RuntimeBridge();
        int init = bridge.nativeInit();
        if (init != 0) {
            show("init failed: " + init);
            return;
        }
        loadIpaWithBridge(bridge, bytes);
        bridge.nativeShutdown();
    }

    private void loadIpaWithBridge(RuntimeBridge bridge, byte[] bytes) {
        int loaded = bridge.nativeLoadIpa(bytes);
        if (loaded != 0) {
            show("IPA load failed, code: " + loaded);
        } else {
            int rendered = bridge.nativeRenderFrame(200, 200);
            show("iOS Runtime 0.24.0\nIPA loaded, frame rendered: " + rendered);
        }
    }

    private byte[] readAll(Uri uri) throws Exception {
        try (InputStream in = getContentResolver().openInputStream(uri);
             ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            if (in == null) {
                throw new IllegalStateException("could not open the selected file");
            }
            byte[] buffer = new byte[8192];
            int read;
            while ((read = in.read(buffer)) != -1) {
                out.write(buffer, 0, read);
            }
            return out.toByteArray();
        }
    }

    private void show(String text) {
        runOnUiThread(() -> statusView.setText(text));
    }
}
