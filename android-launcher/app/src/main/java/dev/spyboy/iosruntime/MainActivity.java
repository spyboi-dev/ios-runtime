package dev.spyboy.iosruntime;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;

/**
 * Minimal launcher. Initializes the runtime through the JNI bridge
 * on a worker thread. When a test-app.ipa sits in the app's files
 * directory it is loaded through the bridge (IPA launch sequence,
 * then a frame is rendered); otherwise the built-in guest proof
 * program runs and returns 42. The Import IPA button opens the
 * system file picker, copies the chosen IPA into the app's
 * internal files directory as test-app.ipa, and loads it from
 * that copied file. Anything else is an error code from the
 * bridge.
 */
public class MainActivity extends Activity {
    private static final int PICK_IPA = 1;

    private TextView statusView;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        statusView = new TextView(this);
        statusView.setTextSize(16);
        statusView.setText(appTitle() + "\nInitializing...");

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
        int pad = (int) (16 * getResources().getDisplayMetrics().density);
        layout.setPadding(pad, pad, pad, pad);
        layout.addView(statusView);
        layout.addView(importButton);
        // Android 15 and later draw edge to edge. Keep the content
        // clear of the status bar, camera cutout, and nav bar.
        layout.setOnApplyWindowInsetsListener((v, insets) -> {
            Insets bars = insets.getInsets(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            v.setPadding(pad + bars.left, pad + bars.top,
                    pad + bars.right, pad + bars.bottom);
            return WindowInsets.CONSUMED;
        });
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
        try {
            getContentResolver().takePersistableUriPermission(
                    uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
        } catch (SecurityException ignored) {
            // Not every provider offers a persistable grant. The
            // one-time grant still covers the copy below.
        }
        show("Importing IPA...");
        new Thread(() -> {
            File target = new File(getFilesDir(), "test-app.ipa");
            try {
                byte[] bytes = readAll(uri);
                File parent = target.getParentFile();
                if (parent != null && !parent.exists()) {
                    parent.mkdirs();
                }
                try (FileOutputStream out = new FileOutputStream(target)) {
                    out.write(bytes);
                }
                // Load from the copied file, so the loader input
                // is proven to exist on disk.
                loadIpa(Files.readAllBytes(target.toPath()));
            } catch (Exception e) {
                show("Import failed: " + e.getMessage()
                        + "\nPicked: " + uri
                        + "\nTarget: " + target.getAbsolutePath());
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
        File ipa = new File(getFilesDir(), "test-app.ipa");
        if (!ipa.exists()) {
            File external = getExternalFilesDir(null);
            if (external != null) {
                ipa = new File(external, "test-app.ipa");
            }
        }
        if (ipa.exists()) {
            try {
                byte[] bytes = Files.readAllBytes(ipa.toPath());
                loadIpaWithBridge(bridge, bytes);
            } catch (Exception e) {
                show("IPA read failed: " + e.getMessage()
                        + "\nPath: " + ipa.getAbsolutePath());
            }
            bridge.nativeShutdown();
            return;
        }
        int result = bridge.nativeLaunch();
        if (result == 42) {
            show(appTitle() + "\nGuest proof program returned 42.\nNo IPA yet. Tap Import IPA to load one.");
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
            show(appTitle() + "\nIPA loaded, frame rendered: " + rendered);
        }
    }

    private byte[] readAll(Uri uri) throws Exception {
        try (InputStream in = openUri(uri);
             ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[8192];
            int read;
            while ((read = in.read(buffer)) != -1) {
                out.write(buffer, 0, read);
            }
            return out.toByteArray();
        }
    }

    private InputStream openUri(Uri uri) throws Exception {
        try {
            InputStream in = getContentResolver().openInputStream(uri);
            if (in != null) {
                return in;
            }
        } catch (Exception ignored) {
            // Some providers fail openInputStream but serve a
            // file descriptor. Fall through to that path.
        }
        ParcelFileDescriptor pfd = getContentResolver().openFileDescriptor(uri, "r");
        if (pfd == null) {
            throw new IllegalStateException("could not open the selected file");
        }
        return new FileInputStream(pfd.getFileDescriptor()) {
            @Override
            public void close() throws IOException {
                try {
                    super.close();
                } finally {
                    pfd.close();
                }
            }
        };
    }

    private String appTitle() {
        try {
            PackageInfo info = getPackageManager().getPackageInfo(getPackageName(), 0);
            if (info.versionName != null) {
                return "iOS Runtime " + info.versionName;
            }
        } catch (Exception ignored) {
            // Fall through to the plain title.
        }
        return "iOS Runtime";
    }

    private void show(String text) {
        runOnUiThread(() -> statusView.setText(text));
    }
}
