package dev.spyboy.iosruntime;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.graphics.Bitmap;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.view.MotionEvent;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Minimal launcher. Initializes the runtime through the JNI bridge
 * on a worker thread. When a test-app.ipa sits in the app's files
 * directory it is loaded through the bridge and its window is
 * rendered into the image view; otherwise the built-in guest
 * proof program runs and returns 42, and no window is shown.
 * The Import IPA button opens the system file picker, copies the
 * chosen IPA into the app's internal files directory as
 * test-app.ipa, and loads it from that copied file. While an IPA
 * is loaded, touches on the rendered frame are forwarded to the
 * runtime window and hit-tested against its view tree; with no
 * IPA loaded the frame ignores touches.
 */
public class MainActivity extends Activity {
    private static final int PICK_IPA = 1;
    /** The runtime window is 200x200 points; render at 3x. */
    private static final int FRAME_SIZE = 600;
    private static final float WINDOW_POINTS = 200f;

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final RuntimeBridge bridge = new RuntimeBridge();

    private TextView statusView;
    private ImageView frameView;
    /** True only after an IPA loaded successfully. Touches are
     * forwarded to the runtime only while an app is loaded. */
    private volatile boolean ipaLoaded;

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

        // Square frame view: the runtime window is square, and a
        // square view keeps the touch mapping exact (view pixels
        // map linearly to window points on both axes).
        frameView = new ImageView(this) {
            @Override
            protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
                int width = MeasureSpec.getSize(widthMeasureSpec);
                setMeasuredDimension(width, width);
            }
        };
        frameView.setScaleType(ImageView.ScaleType.FIT_XY);
        frameView.setOnTouchListener(this::onFrameTouch);

        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int pad = (int) (16 * getResources().getDisplayMetrics().density);
        layout.setPadding(pad, pad, pad, pad);
        layout.addView(statusView);
        layout.addView(importButton);
        layout.addView(frameView);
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

        // Keep the frame square so touch coordinates map 1:1.
        frameView.post(() -> {
            int width = frameView.getWidth();
            if (width > 0) {
                frameView.getLayoutParams().height = width;
                frameView.requestLayout();
            }
        });

        worker.execute(this::runStartup);
    }

    @Override
    protected void onDestroy() {
        worker.execute(bridge::nativeShutdown);
        worker.shutdown();
        super.onDestroy();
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
        worker.execute(() -> {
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
        });
    }

    private void runStartup() {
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
                loadIpa(Files.readAllBytes(ipa.toPath()));
            } catch (Exception e) {
                show("IPA read failed: " + e.getMessage()
                        + "\nPath: " + ipa.getAbsolutePath());
            }
            return;
        }
        int result = bridge.nativeLaunch();
        if (result == 42) {
            // No IPA loaded: no window is created and frame
            // touches do nothing until an app is imported.
            show(appTitle() + "\nGuest proof program returned 42.\nNo IPA loaded. Tap Import IPA to load an app.");
        } else {
            show("launch failed, code: " + result);
        }
    }

    private void loadIpa(byte[] bytes) {
        int loaded = bridge.nativeLoadIpa(bytes);
        if (loaded != 0) {
            show("IPA load failed, code: " + loaded);
            return;
        }
        ipaLoaded = true;
        renderAndShow();
        show(appTitle() + "\nIPA loaded. Tap the button in the frame; taps elsewhere do nothing.");
    }

    /** Render the runtime window and display the pulled frame. */
    private void renderAndShow() {
        // Render at the frame view's pixel size so the guest
        // window fills it at full sharpness. Before layout the
        // view has no size yet; fall back to the fixed size.
        int size = frameView.getWidth();
        if (size <= 0) {
            size = FRAME_SIZE;
        }
        int rendered = bridge.nativeRenderFrame(size, size);
        if (rendered != 0) {
            show("Render failed, code: " + rendered);
            return;
        }
        ByteBuffer buffer = ByteBuffer.allocateDirect(size * size * 4);
        int copied = bridge.nativePullFrame(buffer);
        if (copied < 0) {
            show("Frame pull failed, code: " + copied);
            return;
        }
        buffer.rewind();
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        bitmap.copyPixelsFromBuffer(buffer);
        runOnUiThread(() -> frameView.setImageBitmap(bitmap));
    }

    private boolean onFrameTouch(android.view.View view, MotionEvent event) {
        // No app loaded: the frame is inert.
        if (!ipaLoaded) {
            return false;
        }
        int width = view.getWidth();
        int height = view.getHeight();
        if (width <= 0 || height <= 0) {
            return false;
        }
        float x = event.getX() * WINDOW_POINTS / width;
        float y = event.getY() * WINDOW_POINTS / height;
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                worker.execute(() -> bridge.nativeTouchDown(x, y));
                return true;
            case MotionEvent.ACTION_MOVE:
                worker.execute(() -> bridge.nativeTouchMove(x, y));
                return true;
            case MotionEvent.ACTION_UP:
                worker.execute(() -> {
                    int pressed = bridge.nativeTouchUp(x, y);
                    renderAndShow();
                    if (pressed == 1) {
                        int buttonId = bridge.nativeDemoButtonId();
                        int taps = buttonId >= 0 ? bridge.nativeButtonTapCount(buttonId) : -1;
                        show(appTitle() + "\nButton pressed. Tap count: " + taps);
                    }
                });
                return true;
            case MotionEvent.ACTION_CANCEL:
                worker.execute(() -> bridge.nativeTouchCancel(x, y));
                return true;
            default:
                return false;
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
