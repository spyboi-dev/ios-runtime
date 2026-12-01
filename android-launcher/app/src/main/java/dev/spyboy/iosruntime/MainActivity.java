package dev.spyboy.iosruntime;

import android.content.Intent;
import android.content.pm.PackageInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.net.Uri;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import androidx.activity.OnBackPressedCallback;
import androidx.appcompat.app.AlertDialog;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.card.MaterialCardView;
import com.google.android.material.color.MaterialColors;
import com.google.android.material.floatingactionbutton.ExtendedFloatingActionButton;
import com.google.android.material.snackbar.Snackbar;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Launcher UI. Two screens in one activity:
 *
 * Library: the imported apps as cards (icon, name, version).
 * Import IPA picks a file, loads it through the runtime, and
 * stores it in the library. Tapping an app launches it.
 *
 * Runner: the loaded app's window fills the screen. Touches
 * are hit-tested against the runtime window's view tree; only
 * a real button press updates the tap chip. Back returns to
 * the library.
 *
 * All bridge calls run on one worker thread. With no app
 * loaded the runner is never shown and no window exists.
 */
public class MainActivity extends AppCompatActivity {
    private static final int PICK_IPA = 1;
    /** The runtime window is 200x200 points; render at 3x. */
    private static final int FRAME_SIZE = 600;
    private static final float WINDOW_POINTS = 200f;

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final RuntimeBridge bridge = new RuntimeBridge();

    private AppLibrary library;
    private AppAdapter adapter;
    private TextView statusText;
    private TextView emptyText;
    private RecyclerView appList;
    private View libraryScreen;
    private View runnerScreen;
    private ImageView frameView;
    private TextView runnerTitle;
    private TextView tapChip;
    private TextView placeholderCaption;

    /** True only after an IPA loaded successfully. */
    private volatile boolean ipaLoaded;
    private volatile boolean runnerVisible;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        library = new AppLibrary(this);

        FrameLayout root = new FrameLayout(this);
        libraryScreen = buildLibraryScreen();
        runnerScreen = buildRunnerScreen();
        runnerScreen.setVisibility(View.GONE);
        root.addView(libraryScreen);
        root.addView(runnerScreen);

        // Android 15 and later draw edge to edge. Keep content
        // clear of the status bar and display cutout.
        ViewCompat.setOnApplyWindowInsetsListener(root, (view, insets) -> {
            Insets bars = insets.getInsets(
                    WindowInsetsCompat.Type.systemBars()
                            | WindowInsetsCompat.Type.displayCutout());
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return insets;
        });
        setContentView(root);

        getOnBackPressedDispatcher().addCallback(this, new OnBackPressedCallback(true) {
            @Override
            public void handleOnBackPressed() {
                if (runnerVisible) {
                    showLibrary();
                } else {
                    setEnabled(false);
                    getOnBackPressedDispatcher().onBackPressed();
                }
            }
        });

        setStatus("Starting runtime...");
        worker.execute(this::startRuntime);
    }

    // ------------------------------------------------------------ Library UI

    private View buildLibraryScreen() {
        LinearLayout screen = new LinearLayout(this);
        screen.setOrientation(LinearLayout.VERTICAL);
        int pad = dp(20);
        screen.setPadding(pad, dp(16), pad, pad);

        TextView title = new TextView(this);
        title.setText("iOS Runtime");
        title.setTextSize(28);
        title.setTextColor(MaterialColors.getColor(
                title, com.google.android.material.R.attr.colorOnBackground));
        screen.addView(title);

        TextView subtitle = new TextView(this);
        subtitle.setText("Run iOS apps on this Android phone  ·  " + appVersion());
        subtitle.setTextSize(14);
        subtitle.setTextColor(MaterialColors.getColor(
                subtitle, com.google.android.material.R.attr.colorOnSurfaceVariant));
        LinearLayout.LayoutParams subtitleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        subtitleParams.bottomMargin = dp(16);
        screen.addView(subtitle, subtitleParams);

        MaterialCardView statusCard = new MaterialCardView(this);
        statusCard.setRadius(dp(16));
        statusCard.setCardElevation(0);
        statusText = new TextView(this);
        statusText.setTextSize(15);
        int cardPad = dp(16);
        statusText.setPadding(cardPad, cardPad, cardPad, cardPad);
        statusCard.addView(statusText);
        LinearLayout.LayoutParams statusParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        statusParams.bottomMargin = dp(16);
        screen.addView(statusCard, statusParams);

        TextView libraryTitle = new TextView(this);
        libraryTitle.setText("Your apps");
        libraryTitle.setTextSize(18);
        LinearLayout.LayoutParams libraryTitleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        libraryTitleParams.bottomMargin = dp(8);
        screen.addView(libraryTitle, libraryTitleParams);

        emptyText = new TextView(this);
        emptyText.setText("No apps yet. Tap Import IPA and pick an .ipa file.");
        emptyText.setTextSize(15);
        emptyText.setTextColor(MaterialColors.getColor(
                emptyText, com.google.android.material.R.attr.colorOnSurfaceVariant));
        screen.addView(emptyText);

        appList = new RecyclerView(this);
        appList.setLayoutManager(new LinearLayoutManager(this));
        adapter = new AppAdapter();
        appList.setAdapter(adapter);
        screen.addView(appList, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));

        ExtendedFloatingActionButton importButton = new ExtendedFloatingActionButton(this);
        importButton.setText("Import IPA");
        importButton.setIconResource(android.R.drawable.ic_menu_add);
        importButton.setOnClickListener(v -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            startActivityForResult(intent, PICK_IPA);
        });
        LinearLayout.LayoutParams importParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        importParams.gravity = Gravity.CENTER_HORIZONTAL;
        importParams.topMargin = dp(12);
        screen.addView(importButton, importParams);
        return screen;
    }

    private class AppAdapter extends RecyclerView.Adapter<AppAdapter.Holder> {
        private final List<AppLibrary.Entry> entries = new ArrayList<>();

        void setEntries(List<AppLibrary.Entry> next) {
            entries.clear();
            entries.addAll(next);
            notifyDataSetChanged();
        }

        @Override
        public Holder onCreateViewHolder(ViewGroup parent, int viewType) {
            MaterialCardView card = new MaterialCardView(parent.getContext());
            card.setRadius(dp(16));
            card.setCardElevation(0);
            card.setClickable(true);
            card.setFocusable(true);
            LinearLayout row = new LinearLayout(parent.getContext());
            row.setOrientation(LinearLayout.HORIZONTAL);
            row.setGravity(Gravity.CENTER_VERTICAL);
            int cardPad = dp(12);
            row.setPadding(cardPad, cardPad, cardPad, cardPad);

            ImageView icon = new ImageView(parent.getContext());
            icon.setLayoutParams(new LinearLayout.LayoutParams(dp(56), dp(56)));
            row.addView(icon);

            LinearLayout texts = new LinearLayout(parent.getContext());
            texts.setOrientation(LinearLayout.VERTICAL);
            LinearLayout.LayoutParams textsParams = new LinearLayout.LayoutParams(
                    0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
            textsParams.leftMargin = dp(12);
            textsParams.rightMargin = dp(8);
            TextView name = new TextView(parent.getContext());
            name.setTextSize(17);
            TextView detail = new TextView(parent.getContext());
            detail.setTextSize(13);
            detail.setTextColor(MaterialColors.getColor(
                    detail, com.google.android.material.R.attr.colorOnSurfaceVariant));
            texts.addView(name);
            texts.addView(detail);
            row.addView(texts, textsParams);

            MaterialButton launch = new MaterialButton(
                    parent.getContext(), null,
                    com.google.android.material.R.attr.materialButtonStyle);
            launch.setText("Launch");
            row.addView(launch);
            card.addView(row);

            RecyclerView.LayoutParams cardParams = new RecyclerView.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            cardParams.bottomMargin = dp(10);
            card.setLayoutParams(cardParams);
            return new Holder(card, icon, name, detail, launch);
        }

        @Override
        public void onBindViewHolder(Holder holder, int position) {
            AppLibrary.Entry entry = entries.get(position);
            holder.name.setText(entry.name);
            holder.detail.setText(entry.subtitle());
            holder.icon.setImageBitmap(iconFor(entry));
            View.OnClickListener open = v -> launchEntry(entry);
            holder.itemView.setOnClickListener(open);
            holder.launch.setOnClickListener(open);
            holder.itemView.setOnLongClickListener(v -> {
                confirmRemove(entry);
                return true;
            });
        }

        @Override
        public int getItemCount() {
            return entries.size();
        }

        class Holder extends RecyclerView.ViewHolder {
            final ImageView icon;
            final TextView name;
            final TextView detail;
            final MaterialButton launch;

            Holder(View itemView, ImageView icon, TextView name, TextView detail,
                   MaterialButton launch) {
                super(itemView);
                this.icon = icon;
                this.name = name;
                this.detail = detail;
                this.launch = launch;
            }
        }
    }

    private Bitmap iconFor(AppLibrary.Entry entry) {
        File iconFile = entry.iconFile();
        if (iconFile.isFile()) {
            Bitmap bitmap = android.graphics.BitmapFactory.decodeFile(iconFile.getPath());
            if (bitmap != null) {
                return bitmap;
            }
        }
        // Letter tile: first letter of the app name on the
        // theme's primary container color.
        int size = 168;
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        paint.setColor(MaterialColors.getColor(
                statusText, com.google.android.material.R.attr.colorPrimaryContainer));
        canvas.drawRoundRect(new RectF(0, 0, size, size), size / 5f, size / 5f, paint);
        paint.setColor(MaterialColors.getColor(
                statusText, com.google.android.material.R.attr.colorOnPrimaryContainer));
        paint.setTextSize(size * 0.5f);
        paint.setTextAlign(Paint.Align.CENTER);
        String letter = entry.name.isEmpty() ? "?" : entry.name.substring(0, 1).toUpperCase();
        Paint.FontMetrics metrics = paint.getFontMetrics();
        canvas.drawText(letter, size / 2f,
                size / 2f - (metrics.ascent + metrics.descent) / 2f, paint);
        return bitmap;
    }

    private void confirmRemove(AppLibrary.Entry entry) {
        new AlertDialog.Builder(this)
                .setTitle("Remove " + entry.name + "?")
                .setMessage("The app and its imported IPA are deleted from this device.")
                .setPositiveButton("Remove", (dialog, which) -> worker.execute(() -> {
                    library.remove(entry);
                    refreshLibrary();
                    runOnUiThread(() -> Snackbar.make(libraryScreen,
                            entry.name + " removed", Snackbar.LENGTH_SHORT).show());
                }))
                .setNegativeButton("Cancel", null)
                .show();
    }

    // ------------------------------------------------------------ Runner UI

    private View buildRunnerScreen() {
        FrameLayout screen = new FrameLayout(this);
        screen.setBackgroundColor(Color.BLACK);

        // Square frame view, centered: the runtime window is
        // square, and a square view keeps the touch mapping
        // exact on both axes.
        frameView = new ImageView(this) {
            @Override
            protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
                int size = Math.min(
                        MeasureSpec.getSize(widthMeasureSpec),
                        MeasureSpec.getSize(heightMeasureSpec));
                setMeasuredDimension(size, size);
            }
        };
        frameView.setScaleType(ImageView.ScaleType.FIT_XY);
        frameView.setOnTouchListener(this::onFrameTouch);
        FrameLayout.LayoutParams frameParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        frameParams.gravity = Gravity.CENTER;
        screen.addView(frameView, frameParams);

        LinearLayout topBar = new LinearLayout(this);
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        int barPad = dp(12);
        topBar.setPadding(barPad, barPad, barPad, barPad);
        MaterialButton back = new MaterialButton(
                this, null, com.google.android.material.R.attr.materialButtonStyle);
        back.setText("Library");
        back.setIconResource(android.R.drawable.ic_menu_revert);
        back.setOnClickListener(v -> showLibrary());
        topBar.addView(back);
        runnerTitle = new TextView(this);
        runnerTitle.setTextSize(17);
        runnerTitle.setTextColor(Color.WHITE);
        LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        titleParams.leftMargin = dp(12);
        topBar.addView(runnerTitle, titleParams);
        FrameLayout.LayoutParams topParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        topParams.gravity = Gravity.TOP;
        screen.addView(topBar, topParams);

        // Honest caption, shown only while the frame holds the
        // runtime placeholder window. It hides when the guest
        // app's own window is live.
        placeholderCaption = new TextView(this);
        placeholderCaption.setText("Runtime placeholder window. This app's own UI is not running yet.");
        placeholderCaption.setTextSize(13);
        placeholderCaption.setTextColor(0xFF9AA5A1);
        placeholderCaption.setGravity(Gravity.CENTER);
        FrameLayout.LayoutParams captionParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        captionParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        captionParams.bottomMargin = dp(72);
        captionParams.leftMargin = dp(24);
        captionParams.rightMargin = dp(24);
        screen.addView(placeholderCaption, captionParams);

        tapChip = new TextView(this);
        tapChip.setTextSize(14);
        tapChip.setTextColor(Color.WHITE);
        tapChip.setBackgroundColor(0xCC222222);
        int chipPad = dp(10);
        tapChip.setPadding(chipPad * 2, chipPad, chipPad * 2, chipPad);
        tapChip.setVisibility(View.GONE);
        FrameLayout.LayoutParams chipParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        chipParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        chipParams.bottomMargin = dp(24);
        screen.addView(tapChip, chipParams);
        return screen;
    }

    private void showLibrary() {
        runnerVisible = false;
        runnerScreen.setVisibility(View.GONE);
        libraryScreen.setVisibility(View.VISIBLE);
    }

    private void showRunner(String appName) {
        runnerVisible = true;
        runnerTitle.setText(appName);
        tapChip.setVisibility(View.GONE);
        libraryScreen.setVisibility(View.GONE);
        runnerScreen.setVisibility(View.VISIBLE);
    }

    // ------------------------------------------------------------ Runtime flow

    private void startRuntime() {
        int init = bridge.nativeInit();
        if (init != 0) {
            setStatus("Runtime failed to start, code: " + init);
            return;
        }
        migrateLegacyIpa();
        int result = bridge.nativeLaunch();
        if (result == 42) {
            setStatus("Runtime ready. Guest proof program returned 42.");
        } else {
            setStatus("Runtime started. Guest proof returned: " + result);
        }
        refreshLibrary();
    }

    /** Older builds kept one test-app.ipa in the files dir. */
    private void migrateLegacyIpa() {
        if (!library.list().isEmpty()) {
            return;
        }
        File legacy = findLegacyIpa();
        if (legacy == null) {
            return;
        }
        try {
            byte[] bytes = Files.readAllBytes(legacy.toPath());
            if (bridge.nativeLoadIpa(bytes) == 0) {
                String[] info = parseAppInfo(bridge.nativeLastAppInfo());
                library.add(bytes, info[0], info[1], info[2]);
            }
        } catch (IOException ignored) {
            // The legacy file stays where it is; the library
            // simply starts empty.
        }
    }

    private File findLegacyIpa() {
        File internal = new File(getFilesDir(), "test-app.ipa");
        if (internal.isFile()) {
            return internal;
        }
        File externalDir = getExternalFilesDir(null);
        if (externalDir != null) {
            File external = new File(externalDir, "test-app.ipa");
            if (external.isFile()) {
                return external;
            }
        }
        return null;
    }

    private void launchEntry(AppLibrary.Entry entry) {
        setStatus("Loading " + entry.name + "...");
        worker.execute(() -> {
            byte[] bytes;
            try {
                bytes = library.readIpa(entry);
            } catch (IOException e) {
                showError("Could not read " + entry.name, e.getMessage());
                return;
            }
            loadAndShow(bytes, entry.name);
        });
    }

    private void loadAndShow(byte[] bytes, String fallbackName) {
        int loaded = bridge.nativeLoadIpa(bytes);
        if (loaded != 0) {
            showError("IPA load failed", "The runtime returned code " + loaded + ".");
            return;
        }
        ipaLoaded = true;
        String[] info = parseAppInfo(bridge.nativeLastAppInfo());
        String name = info[0].isEmpty() ? fallbackName : info[0];
        boolean guestWindow = bridge.nativeWindowIsGuest() != 0;
        String failure = bridge.nativeLoadFailure();
        runOnUiThread(() -> {
            showRunner(name);
            placeholderCaption.setVisibility(guestWindow ? View.GONE : View.VISIBLE);
        });
        renderAndShow();
        if (guestWindow) {
            setStatus(name + " is running. Its own UI is live.");
        } else {
            setStatus(name + " is loaded. The frame shows a runtime placeholder window. "
                    + (failure == null || failure.isEmpty() ? "" : failure));
        }
    }

    private String[] parseAppInfo(String raw) {
        String[] parts = raw == null ? new String[0] : raw.split("\n", -1);
        String name = parts.length > 0 ? parts[0] : "";
        String version = parts.length > 1 ? parts[1] : "";
        String bundleId = parts.length > 2 ? parts[2] : "";
        return new String[]{name, version, bundleId};
    }

    private void refreshLibrary() {
        List<AppLibrary.Entry> entries = library.list();
        runOnUiThread(() -> {
            adapter.setEntries(entries);
            emptyText.setVisibility(entries.isEmpty() ? View.VISIBLE : View.GONE);
            appList.setVisibility(entries.isEmpty() ? View.GONE : View.VISIBLE);
        });
    }

    private void renderAndShow() {
        int size = frameView.getWidth() > 0 ? frameView.getWidth() : FRAME_SIZE;
        if (bridge.nativeRenderFrame(size, size) != 0) {
            return;
        }
        ByteBuffer buffer = ByteBuffer.allocateDirect(size * size * 4);
        int copied = bridge.nativePullFrame(buffer);
        if (copied <= 0) {
            return;
        }
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        buffer.rewind();
        bitmap.copyPixelsFromBuffer(buffer);
        runOnUiThread(() -> frameView.setImageBitmap(bitmap));
    }

    private boolean onFrameTouch(View view, MotionEvent event) {
        // No app loaded or runner hidden: the frame is inert.
        if (!ipaLoaded || !runnerVisible) {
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
                        int taps;
                        if (bridge.nativeWindowIsGuest() != 0) {
                            taps = bridge.nativeGuestPressCount();
                        } else {
                            int buttonId = bridge.nativeDemoButtonId();
                            taps = buttonId >= 0 ? bridge.nativeButtonTapCount(buttonId) : -1;
                        }
                        runOnUiThread(() -> {
                            tapChip.setText("Button pressed  ·  Tap count: " + taps);
                            tapChip.setVisibility(View.VISIBLE);
                        });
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

    // ------------------------------------------------------------ Import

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
            // Some pickers do not offer a persistable grant; the
            // read below still works with the transient one.
        }
        setStatus("Importing...");
        worker.execute(() -> importIpa(uri));
    }

    private void importIpa(Uri uri) {
        byte[] bytes;
        try {
            bytes = readAll(uri);
        } catch (IOException e) {
            showError("Import failed", "Could not read the picked file: " + e.getMessage());
            return;
        }
        int loaded = bridge.nativeLoadIpa(bytes);
        if (loaded != 0) {
            showError("IPA load failed",
                    "The runtime returned code " + loaded + " for " + uri);
            return;
        }
        ipaLoaded = true;
        String[] info = parseAppInfo(bridge.nativeLastAppInfo());
        AppLibrary.Entry entry;
        try {
            entry = library.add(bytes, info[0], info[1], info[2]);
        } catch (IOException e) {
            showError("Import failed", "Could not store the IPA: " + e.getMessage());
            return;
        }
        refreshLibrary();
        runOnUiThread(() -> showRunner(entry.name));
        renderAndShow();
        setStatus(entry.name + " imported and loaded.");
    }

    private byte[] readAll(Uri uri) throws IOException {
        InputStream in = null;
        try {
            in = getContentResolver().openInputStream(uri);
        } catch (IOException | SecurityException first) {
            ParcelFileDescriptor descriptor = getContentResolver().openFileDescriptor(uri, "r");
            if (descriptor != null) {
                in = new FileInputStream(descriptor.getFileDescriptor());
            }
            if (in == null) {
                throw first instanceof IOException
                        ? (IOException) first
                        : new IOException(first.getMessage());
            }
        }
        try (InputStream stream = in) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] chunk = new byte[64 * 1024];
            int read;
            while ((read = stream.read(chunk)) != -1) {
                out.write(chunk, 0, read);
            }
            return out.toByteArray();
        }
    }

    // ------------------------------------------------------------ Helpers

    private void setStatus(String text) {
        runOnUiThread(() -> statusText.setText(text));
    }

    private void showError(String title, String message) {
        runOnUiThread(() -> new AlertDialog.Builder(this)
                .setTitle(title)
                .setMessage(message)
                .setPositiveButton("OK", null)
                .show());
    }

    private String appVersion() {
        try {
            PackageInfo info = getPackageManager().getPackageInfo(getPackageName(), 0);
            return "Version " + info.versionName;
        } catch (Exception e) {
            return "";
        }
    }

    private int dp(int value) {
        return (int) (value * getResources().getDisplayMetrics().density);
    }

    @Override
    protected void onDestroy() {
        worker.execute(bridge::nativeShutdown);
        worker.shutdown();
        super.onDestroy();
    }
}
