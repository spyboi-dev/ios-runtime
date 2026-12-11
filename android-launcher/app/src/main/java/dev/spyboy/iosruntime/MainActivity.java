package dev.spyboy.iosruntime;

import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import androidx.activity.OnBackPressedCallback;
import androidx.appcompat.app.AlertDialog;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Launcher UI in the silike home-screen shape, rebuilt in our
 * own code. Three screens in one activity:
 *
 * Preparation: staged startup ("Checking guest system",
 * "Preparing runtime", "Installing apps") with a progress bar
 * and a Retry button on failure. The stages map to the real
 * startup steps; no download is faked.
 *
 * Home: wallpaper, status row, paged icon grid, page dots and
 * a glass dock with the Install icon (see HomeView). Tapping
 * an icon launches the app; long press edits (remove, drag,
 * dock). Installing an IPA shows a blank tile with a progress
 * pie, then an "App installed." notice.
 *
 * Runner: the loaded app's window centered on black with a
 * "Leave app" pill. Touches are hit-tested against the
 * runtime window's view tree; only a real button press
 * updates the tap chip. Back also leaves the app.
 *
 * All bridge calls run on one worker thread. With no app
 * loaded the runner is never shown and no window exists.
 */
public class MainActivity extends AppCompatActivity {
    private static final int PICK_IPA = 1;
    /** The runtime window is 200x200 points; render at 3x. */
    private static final int FRAME_SIZE = 600;
    private static final float WINDOW_POINTS = 200f;
    /** Guest render canvas: a 390x844 phone window at 2x. */
    private static final int GUEST_CANVAS_W = 780;
    private static final int GUEST_CANVAS_H = 1688;
    /** True while the runner shows a guest app's own window. */
    private boolean guestFrameMode;
    /** Guest content bounds in canvas pixels, or null. */
    private int[] guestBounds;

    // Immersive guest mode: both Android bars hidden with
    // transient-by-swipe behavior, side-edge gesture
    // exclusions held while the guest window shows. The
    // rehide is delayed and rechecked so a transient peek or
    // a keyboard opening in the meantime is never fought.
    private static final long REHIDE_DELAY_MS = 2000;
    private final Handler rehideHandler = new Handler(Looper.getMainLooper());
    private final Runnable rehideRunnable = this::rehideBarsIfStillDue;
    private boolean rehidePending;
    private boolean lastBarsVisible;
    private boolean lastImeVisible;
    private boolean windowFocused;
    // Last applied exclusion key; a refresh with the same
    // (width, height, density, showing) is a no-op.
    private int exclWidth = -1;
    private int exclHeight = -1;
    private float exclDensity = -1f;
    private boolean exclShowing;
    private static final String PREFS = "home-order";

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final RuntimeBridge bridge = new RuntimeBridge();
    private final AudioOutput audio = new AudioOutput(bridge, this);
    private HapticPlayer haptics;

    private AppLibrary library;
    private FrameLayout rootView;
    private HomeView homeView;
    private android.graphics.Rect lastIconBounds;
    private Bitmap lastIconBitmap;
    private View preparationScreen;
    private View runnerScreen;
    private View preparationBottom;
    private TextView stageText;
    private TextView stageDetail;
    private ProgressBar stageBar;
    private TextView retryButton;
    private View diagnosticsCard;
    private TextView diagnosticsTitle;
    private TextView diagnosticsText;
    private TextView safeModeButton;
    private TextView continueButton;
    private TextView shareLogButton;
    /** Previous launch outcome from the startup trail. */
    private StartupTrail.PreviousLaunch previousLaunch;
    /** True when safe mode engaged automatically this launch. */
    private boolean autoSafeMode;
    private ImageView frameView;
    private TextView runnerTitle;
    private TextView tapChip;
    private TextView placeholderCaption;
    private View homeIndicator;

    private volatile boolean ipaLoaded;
    private volatile boolean runnerVisible;
    private volatile String runtimeStatus = "Runtime starting";
    private volatile GpuCheck.Result gpuResult = GpuCheck.parse(null);

    // Frame loop state. The worker renders into
    // pendingFrame when the runtime pacer fires; the
    // Choreographer callback swaps it into frameView at
    // vsync, so the bitmap swap composites in the same
    // refresh instead of queueing behind UI work.
    private volatile Bitmap pendingFrame;
    private final java.util.concurrent.atomic.AtomicBoolean presentQueued =
            new java.util.concurrent.atomic.AtomicBoolean(false);
    private boolean frameLoopRunning;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        haptics = new HapticPlayer(this, bridge);
        haptics.start();
        previousLaunch = StartupTrail.begin(this, bridge);
        try {
            bridge.nativeTrailInit(StartupTrail.file(this).getAbsolutePath());
        } catch (UnsatisfiedLinkError | RuntimeException ignored) {
            // The trail file still records stages; only the
            // native signal line is unavailable.
        }
        StartupTrail.mark(StartupTrail.STAGE_LIBRARY_LOADED);
        // A previous launch that died before "home shown"
        // engages safe mode automatically: this launch skips
        // the Vulkan query and the proof launch and reaches
        // the home screen without user action. The card
        // offers "Retry normal launch" to clear it.
        autoSafeMode = StartupTrail.autoEngageSafeMode(this, previousLaunch);
        library = new AppLibrary(this);

        FrameLayout root = new FrameLayout(this);
        rootView = root;
        root.setBackgroundColor(Color.BLACK);
        preparationScreen = buildPreparationScreen();
        homeView = new HomeView(this, homeListener);
        homeView.setVisibility(View.GONE);
        runnerScreen = buildRunnerScreen();
        runnerScreen.setVisibility(View.GONE);
        root.addView(homeView);
        root.addView(runnerScreen);
        root.addView(preparationScreen);

        // The guest window draws edge to edge around the
        // camera cutout, the way the guest status bar expects.
        WindowManager.LayoutParams windowAttrs = getWindow().getAttributes();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            windowAttrs.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            windowAttrs.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        }
        getWindow().setAttributes(windowAttrs);

        ViewCompat.setOnApplyWindowInsetsListener(root, (view, insets) -> {
            Insets bars = insets.getInsets(
                    WindowInsetsCompat.Type.systemBars()
                            | WindowInsetsCompat.Type.displayCutout());
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            lastBarsVisible = insets.isVisible(WindowInsetsCompat.Type.statusBars())
                    || insets.isVisible(WindowInsetsCompat.Type.navigationBars());
            lastImeVisible = insets.isVisible(WindowInsetsCompat.Type.ime());
            updateRehide();
            return insets;
        });
        runnerScreen.addOnLayoutChangeListener(
                (v, left, top, right, bottom, oLeft, oTop, oRight, oBottom) ->
                        refreshGestureExclusions());
        setContentView(root);

        getOnBackPressedDispatcher().addCallback(this, new OnBackPressedCallback(true) {
            @Override
            public void handleOnBackPressed() {
                if (runnerVisible) {
                    leaveApp();
                } else if (homeView.isEditing()) {
                    homeView.setEditing(false);
                } else {
                    setEnabled(false);
                    getOnBackPressedDispatcher().onBackPressed();
                }
            }
        });

        GpuCheck.Result cachedGpu = GpuCheck.cached(this);
        if (cachedGpu != null) {
            gpuResult = cachedGpu;
            homeView.setGpuResult(cachedGpu);
        }
        worker.execute(() -> {
            StartupTrail.mark(StartupTrail.STAGE_GPU_START);
            GpuCheck.Result result = GpuCheck.run(this, false);
            StartupTrail.mark(StartupTrail.STAGE_GPU_DONE);
            gpuResult = result;
            runOnUiThread(() -> homeView.setGpuResult(result));
        });
        worker.execute(this::prepare);
        handleIntent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handleIntent(intent);
    }

    /** An IPA opened from another app (Files, a share sheet) installs here. */
    private void handleIntent(Intent intent) {
        if (intent == null) {
            return;
        }
        Uri uri = null;
        if (Intent.ACTION_VIEW.equals(intent.getAction())) {
            uri = intent.getData();
        } else if (Intent.ACTION_SEND.equals(intent.getAction())) {
            uri = intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri.class);
        }
        if (uri != null) {
            Uri picked = uri;
            worker.execute(() -> importIpa(picked));
        }
    }

    // ------------------------------------------------------------ Preparation

    private View buildPreparationScreen() {
        // Preparation: near-black with a soft center light, the
        // app mark breathing gently, stage text and meter near
        // the bottom. Calm, and honest about what is running.
        FrameLayout screen = new FrameLayout(this);
        screen.setBackground(new android.graphics.drawable.Drawable() {
            @Override
            public void draw(android.graphics.Canvas canvas) {
                android.graphics.Paint paint = new android.graphics.Paint();
                int w = getBounds().width();
                int h = getBounds().height();
                paint.setShader(new android.graphics.RadialGradient(
                        w / 2f, h * 0.42f, Math.max(w, h) * 0.85f,
                        0xFF10141F, 0xFF050607,
                        android.graphics.Shader.TileMode.CLAMP));
                canvas.drawRect(getBounds(), paint);
            }

            @Override
            public void setAlpha(int alpha) {
            }

            @Override
            public void setColorFilter(android.graphics.ColorFilter colorFilter) {
            }

            @Override
            public int getOpacity() {
                return android.graphics.PixelFormat.OPAQUE;
            }
        });

        LinearLayout center = new LinearLayout(this);
        center.setOrientation(LinearLayout.VERTICAL);
        center.setGravity(Gravity.CENTER);
        ImageView mark = new ImageView(this);
        mark.setImageBitmap(IconFactory.appIcon(dp(84) * 2));
        center.addView(mark, new LinearLayout.LayoutParams(dp(84), dp(84)));
        if (!Design.reducedMotion(this)) {
            android.animation.ObjectAnimator breathe =
                    android.animation.ObjectAnimator.ofFloat(mark, "scaleX", 1f, 1.035f);
            breathe.setDuration(2400);
            breathe.setRepeatMode(android.animation.ValueAnimator.REVERSE);
            breathe.setRepeatCount(android.animation.ValueAnimator.INFINITE);
            breathe.setInterpolator(new android.view.animation.AccelerateDecelerateInterpolator());
            breathe.start();
            android.animation.ObjectAnimator breatheY =
                    android.animation.ObjectAnimator.ofFloat(mark, "scaleY", 1f, 1.035f);
            breatheY.setDuration(2400);
            breatheY.setRepeatMode(android.animation.ValueAnimator.REVERSE);
            breatheY.setRepeatCount(android.animation.ValueAnimator.INFINITE);
            breatheY.setInterpolator(new android.view.animation.AccelerateDecelerateInterpolator());
            breatheY.start();
        }
        TextView title = new TextView(this);
        title.setText("iOS Runtime");
        Design.text(title, 22, Design.TEXT_ON_DARK, true);
        title.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        titleParams.topMargin = dp(20);
        center.addView(title, titleParams);
        TextView subtitle = new TextView(this);
        subtitle.setText("by Spyboy · " + appVersion());
        Design.text(subtitle, 13, Design.TEXT_ON_DARK_SECONDARY, false);
        subtitle.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams subtitleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        subtitleParams.topMargin = dp(4);
        center.addView(subtitle, subtitleParams);
        FrameLayout.LayoutParams centerParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        centerParams.gravity = Gravity.CENTER;
        screen.addView(center, centerParams);

        LinearLayout bottom = new LinearLayout(this);
        bottom.setOrientation(LinearLayout.VERTICAL);
        bottom.setGravity(Gravity.CENTER_HORIZONTAL);
        stageText = new TextView(this);
        Design.text(stageText, 15, Design.TEXT_ON_DARK, true);
        stageText.setGravity(Gravity.CENTER);
        bottom.addView(stageText);

        stageBar = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        stageBar.setIndeterminate(true);
        android.graphics.drawable.GradientDrawable track =
                new android.graphics.drawable.GradientDrawable();
        track.setColor(0x29FFFFFF);
        track.setCornerRadius(dp(2));
        android.graphics.drawable.GradientDrawable fill =
                new android.graphics.drawable.GradientDrawable();
        fill.setColor(0xEBF2F2F7);
        fill.setCornerRadius(dp(2));
        android.graphics.drawable.LayerDrawable layers = new android.graphics.drawable.LayerDrawable(
                new android.graphics.drawable.Drawable[]{
                        track,
                        new android.graphics.drawable.ClipDrawable(
                                fill, Gravity.LEFT,
                                android.graphics.drawable.ClipDrawable.HORIZONTAL)});
        layers.setId(0, android.R.id.background);
        layers.setId(1, android.R.id.progress);
        stageBar.setProgressDrawable(layers);
        LinearLayout.LayoutParams barParams = new LinearLayout.LayoutParams(dp(176), dp(4));
        barParams.topMargin = dp(12);
        bottom.addView(stageBar, barParams);

        stageDetail = new TextView(this);
        Design.text(stageDetail, 12, Design.TEXT_ON_DARK_SECONDARY, false);
        stageDetail.setGravity(Gravity.CENTER);
        Design.tabular(stageDetail);
        LinearLayout.LayoutParams detailParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        detailParams.topMargin = dp(8);
        bottom.addView(stageDetail, detailParams);

        retryButton = new TextView(this);
        retryButton.setText("Retry");
        Design.text(retryButton, 16, Color.WHITE, true);
        retryButton.setGravity(Gravity.CENTER);
        retryButton.setPadding(dp(32), dp(12), dp(32), dp(12));
        retryButton.setMinHeight(dp(48));
        android.graphics.drawable.GradientDrawable retryBg =
                new android.graphics.drawable.GradientDrawable();
        retryBg.setColor(Design.ACCENT);
        retryBg.setCornerRadius(dp(Design.RADIUS_PILL));
        retryButton.setBackground(retryBg);
        if (!Design.reducedMotion(this)) {
            Design.addPressFeedback(retryButton, Design.PRESS_SCALE_SOFT);
        }
        retryButton.setVisibility(View.GONE);
        retryButton.setOnClickListener(v -> worker.execute(this::prepare));
        LinearLayout.LayoutParams retryParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        retryParams.topMargin = dp(16);
        bottom.addView(retryButton, retryParams);

        diagnosticsCard = buildDiagnosticsCard();
        diagnosticsCard.setVisibility(View.GONE);
        LinearLayout.LayoutParams cardParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        cardParams.topMargin = dp(20);
        cardParams.leftMargin = dp(24);
        cardParams.rightMargin = dp(24);
        bottom.addView(diagnosticsCard, cardParams);

        FrameLayout.LayoutParams bottomParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        bottomParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        bottomParams.bottomMargin = dp(56);
        screen.addView(bottom, bottomParams);
        preparationBottom = bottom;
        // Cached case: bars only, no text. The stage block
        // appears only when preparation actually takes time.
        bottom.setVisibility(View.INVISIBLE);
        return screen;
    }

    private void setStage(String stage, String detail) {
        runOnUiThread(() -> {
            stageText.setText(stage);
            stageDetail.setText(detail == null ? "" : detail);
            retryButton.setVisibility(View.GONE);
        });
    }

    /**
     * The card shown when the previous launch crashed (or
     * safe mode is on): names the stage the last launch
     * reached and offers safe mode, which skips the GPU
     * check and the guest proof launch.
     */
    private View buildDiagnosticsCard() {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setGravity(Gravity.CENTER_HORIZONTAL);
        card.setPadding(dp(20), dp(16), dp(20), dp(16));
        android.graphics.drawable.GradientDrawable cardBg =
                new android.graphics.drawable.GradientDrawable();
        cardBg.setColor(0x1FFFFFFF);
        cardBg.setCornerRadius(dp(Design.RADIUS_ALERT));
        card.setBackground(cardBg);

        diagnosticsTitle = new TextView(this);
        diagnosticsTitle.setText("Previous launch did not finish");
        Design.text(diagnosticsTitle, 15, Design.TEXT_ON_DARK, true);
        diagnosticsTitle.setGravity(Gravity.CENTER);
        card.addView(diagnosticsTitle);

        diagnosticsText = new TextView(this);
        Design.text(diagnosticsText, 12, Design.TEXT_ON_DARK_SECONDARY, false);
        diagnosticsText.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams textParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        textParams.topMargin = dp(8);
        card.addView(diagnosticsText, textParams);

        safeModeButton = diagnosticsButton(true);
        LinearLayout.LayoutParams safeParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        safeParams.topMargin = dp(14);
        card.addView(safeModeButton, safeParams);

        continueButton = diagnosticsButton(false);
        LinearLayout.LayoutParams continueParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        continueParams.topMargin = dp(8);
        card.addView(continueButton, continueParams);

        shareLogButton = diagnosticsButton(false);
        shareLogButton.setText("Share crash log");
        LinearLayout.LayoutParams shareParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        shareParams.topMargin = dp(8);
        card.addView(shareLogButton, shareParams);
        return card;
    }

    private TextView diagnosticsButton(boolean primary) {
        TextView button = new TextView(this);
        Design.text(button, 15, Color.WHITE, true);
        button.setGravity(Gravity.CENTER);
        button.setPadding(dp(28), dp(11), dp(28), dp(11));
        button.setMinHeight(dp(48));
        android.graphics.drawable.GradientDrawable bg =
                new android.graphics.drawable.GradientDrawable();
        bg.setColor(primary ? Design.ACCENT : 0x33FFFFFF);
        bg.setCornerRadius(dp(Design.RADIUS_PILL));
        button.setBackground(bg);
        if (!Design.reducedMotion(this)) {
            Design.addPressFeedback(button, Design.PRESS_SCALE_SOFT);
        }
        return button;
    }

    /**
     * Shows the diagnostics card. Safe mode has already
     * engaged automatically when the previous launch
     * crashed, so startup proceeds without waiting; the
     * card explains what happened and offers a normal-launch
     * retry. UI thread.
     */
    private void showDiagnostics() {
        diagnosticsTitle.setText(previousLaunch != null && previousLaunch.crashed
                ? "Previous launch did not finish"
                : "Safe mode is on");
        StringBuilder text = new StringBuilder();
        if (previousLaunch != null && previousLaunch.crashed) {
            text.append(previousLaunch.describe()).append("\n");
        }
        String crashSummary = CrashRecords.latestSummary(this, bridge);
        if (crashSummary != null) {
            text.append(crashSummary).append("\n");
        }
        text.append("Safe mode is on: the GPU check and the guest proof are skipped.");
        try {
            String audioPlayed = bridge.nativeAudioPlayedSummary();
            if (audioPlayed != null && !audioPlayed.isEmpty()) {
                text.append("\n").append(audioPlayed);
            }
        } catch (UnsatisfiedLinkError ignored) {
            // Native summary unavailable; the card still shows.
        }
        diagnosticsText.setText(text.toString());
        safeModeButton.setText("Retry normal launch");
        safeModeButton.setOnClickListener(v -> {
            StartupTrail.setSafeMode(this, false);
            autoSafeMode = false;
            diagnosticsCard.setVisibility(View.GONE);
            // Re-run preparation normally (GPU query + proof).
            // The single-thread worker serializes this behind
            // any preparation already in flight.
            worker.execute(() -> {
                StartupTrail.mark(StartupTrail.STAGE_GPU_START);
                GpuCheck.Result result = GpuCheck.run(this, true);
                StartupTrail.mark(StartupTrail.STAGE_GPU_DONE);
                gpuResult = result;
                runOnUiThread(() -> homeView.setGpuResult(result));
            });
            worker.execute(this::prepare);
        });
        continueButton.setText("Continue in safe mode");
        continueButton.setOnClickListener(v -> diagnosticsCard.setVisibility(View.GONE));
        shareLogButton.setVisibility(
                CrashRecords.hasEvidence(this) ? View.VISIBLE : View.GONE);
        shareLogButton.setOnClickListener(v -> {
            Intent share = new Intent(Intent.ACTION_SEND);
            share.setType("text/plain");
            share.putExtra(Intent.EXTRA_SUBJECT, "iOS Runtime crash log");
            share.putExtra(Intent.EXTRA_TEXT, CrashRecords.exportText(this, bridge));
            startActivity(Intent.createChooser(share, "Share crash log"));
        });
        preparationBottom.setVisibility(View.VISIBLE);
        preparationBottom.setAlpha(1f);
        diagnosticsCard.setVisibility(View.VISIBLE);
    }

    private void prepare() {
        if (previousLaunch != null && (previousLaunch.crashed || StartupTrail.safeMode(this))) {
            // Safe mode engaged automatically (previous crash)
            // or was already on: show what happened, but keep
            // startup moving — no user action needed to reach
            // the home screen.
            runOnUiThread(this::showDiagnostics);
        }
        runOnUiThread(() -> {
            preparationScreen.setVisibility(View.VISIBLE);
            homeView.setVisibility(View.GONE);
            stageBar.setIndeterminate(true);
            preparationBottom.setVisibility(View.INVISIBLE);
            preparationBottom.postDelayed(() -> {
                if (preparationScreen.getVisibility() == View.VISIBLE) {
                    preparationBottom.setAlpha(0f);
                    preparationBottom.setVisibility(View.VISIBLE);
                    preparationBottom.animate().alpha(1f)
                            .setDuration(250).setInterpolator(Design.EASE_OUT).start();
                }
            }, 700);
        });

        // Stage 1: the guest system image, when one is present.
        setStage("Checking guest system", "");
        File guestSystem = new File(getFilesDir(), "guest-system");
        if (guestSystem.isDirectory()) {
            long bytes = directoryBytes(guestSystem);
            setStage("Checking guest system",
                    String.format("%,d bytes on device", bytes));
        }

        // Stage 2: the runtime itself.
        setStage("Preparing runtime", "");
        int init = bridge.nativeInit();
        if (init != 0) {
            runtimeStatus = "Runtime failed to start, code: " + init;
            runOnUiThread(() -> {
                stageText.setText("Runtime failed to start");
                stageDetail.setText("The runtime returned code " + init + ".");
                stageBar.setIndeterminate(false);
                stageBar.setProgress(0);
                retryButton.setVisibility(View.VISIBLE);
            });
            return;
        }
        StartupTrail.mark(StartupTrail.STAGE_INIT_DONE);
        if (StartupTrail.safeMode(this)) {
            runtimeStatus = "Safe mode: guest proof skipped.";
        } else {
            int proof = bridge.nativeLaunch();
            runtimeStatus = proof == 42
                    ? "Runtime ready. Guest proof program returned 42."
                    : "Runtime started. Guest proof returned: " + proof;
        }
        StartupTrail.mark(StartupTrail.STAGE_PROOF_DONE);

        // Stage 3: the app library, including the legacy migration.
        setStage("Installing apps", "");
        boolean migrated = migrateLegacyIpa();
        List<AppLibrary.Entry> entries = library.list();
        runOnUiThread(() -> {
            stageBar.setIndeterminate(false);
            stageBar.setMax(Math.max(1, entries.size()));
            stageBar.setProgress(entries.size());
        });
        refreshHome();
        StartupTrail.mark(StartupTrail.STAGE_PREPARE_DONE);
        runOnUiThread(() -> {
            preparationScreen.setVisibility(View.GONE);
            homeView.setVisibility(View.VISIBLE);
            StartupTrail.markHomeShown();
            if (migrated) {
                homeView.showNotice("App installed.");
            }
        });
    }

    private long directoryBytes(File dir) {
        long total = 0;
        File[] files = dir.listFiles();
        if (files == null) {
            return 0;
        }
        for (File file : files) {
            total += file.isDirectory() ? directoryBytes(file) : file.length();
        }
        return total;
    }

    /** Older builds kept one test-app.ipa in the files dir. Returns true when it migrated. */
    private boolean migrateLegacyIpa() {
        if (!library.list().isEmpty()) {
            return false;
        }
        File legacy = findLegacyIpa();
        if (legacy == null) {
            return false;
        }
        try {
            bridge.nativeSetSandboxDir(importSandboxDir().getAbsolutePath());
            if (bridge.nativeLoadIpaFile(legacy.getAbsolutePath()) == 0) {
                String[] info = parseAppInfo(bridge.nativeLastAppInfo());
                library.add(legacy, info[0], info[1], info[2]);
                return true;
            }
        } catch (IOException ignored) {
            // The legacy file stays where it is; the library starts empty.
        }
        return false;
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

    // ------------------------------------------------------------ Home

    private final HomeView.Listener homeListener = new HomeView.Listener() {
        @Override
        public void onLaunch(HomeView.Item item, android.graphics.Rect iconBounds) {
            if (item.entry != null) {
                lastIconBounds = iconBounds;
                lastIconBitmap = item.iconSource;
                if (item.entry.usesMetal() && !gpuResult.gpuUsable()) {
                    homeView.showNotice("Metal app: CPU rendering on this GPU");
                }
                launchEntry(item.entry);
            }
        }

        @Override
        public void onGpuRecheck() {
            worker.execute(() -> {
                GpuCheck.Result result = GpuCheck.run(MainActivity.this, true);
                gpuResult = result;
                runOnUiThread(() -> homeView.setGpuResult(result));
            });
        }

        @Override
        public void onInstall() {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            startActivityForResult(intent, PICK_IPA);
        }

        @Override
        public void onSettings() {
            showAbout();
        }

        @Override
        public void onRemove(HomeView.Item item) {
            if (item.entry != null) {
                confirmRemove(item.entry);
            }
        }

        @Override
        public void onSnapshots(HomeView.Item item) {
            if (item.entry != null) {
                showSnapshots(item.entry);
            }
        }

        @Override
        public void onOrderChanged(List<String> gridIds, List<String> dockIds) {
            SharedPreferences prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
            prefs.edit()
                    .putString("grid", String.join(",", gridIds))
                    .putString("dock", String.join(",", dockIds))
                    .apply();
        }
    };

    private void refreshHome() {
        List<HomeView.Item> apps = new ArrayList<>();
        for (AppLibrary.Entry entry : library.list()) {
            HomeView.Item item = new HomeView.Item(
                    entry.bundleId, entry.name, HomeView.Kind.APP, entry);
            File iconFile = entry.iconFile();
            if (iconFile.isFile()) {
                item.iconSource = android.graphics.BitmapFactory.decodeFile(iconFile.getPath());
            }
            apps.add(item);
        }
        SharedPreferences prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
        List<String> gridOrder = splitOrder(prefs.getString("grid", ""));
        List<String> dockOrder = splitOrder(prefs.getString("dock", ""));
        runOnUiThread(() -> homeView.setItems(apps, gridOrder, dockOrder));
    }

    private List<String> splitOrder(String joined) {
        if (joined == null || joined.isEmpty()) {
            return new ArrayList<>();
        }
        return new ArrayList<>(Arrays.asList(joined.split(",")));
    }

    private void confirmRemove(AppLibrary.Entry entry) {
        showGlassAlert("Remove " + entry.name + "?",
                "The app and its imported IPA are deleted from this device.",
                new String[]{"Cancel", "Remove"},
                new boolean[]{false, true},
                new Runnable[]{null, () -> worker.execute(() -> {
                    library.remove(entry);
                    refreshHome();
                    runOnUiThread(() -> homeView.showNotice("App removed."));
                })});
    }

    /**
     * iOS 26-style glass alert: a light pane, radius 36, title
     * 17 semibold, body 15, pill buttons 48 high. The default
     * action (last button) and destructive actions are
     * semibold; Cancel stays regular. Destructive is red.
     */
    private void showGlassAlert(String title, String body, String[] buttons,
                                boolean[] destructive, Runnable[] actions) {
        runOnUiThread(() -> {
            LinearLayout pane = new LinearLayout(this);
            pane.setOrientation(LinearLayout.VERTICAL);
            pane.setBackground(Design.alertBackground(dp(Design.RADIUS_ALERT)));
            pane.setPadding(dp(24), dp(24), dp(24), dp(16));
            pane.setElevation(dp(12));

            TextView titleText = new TextView(this);
            titleText.setText(title);
            Design.text(titleText, 17, Design.TEXT_ON_LIGHT, true);
            titleText.setGravity(Gravity.CENTER);
            pane.addView(titleText);

            TextView bodyText = new TextView(this);
            bodyText.setText(body);
            Design.text(bodyText, 15, Design.TEXT_ON_LIGHT_SECONDARY, false);
            bodyText.setGravity(Gravity.CENTER);
            bodyText.setLineSpacing(0, 1.25f);
            LinearLayout.LayoutParams bodyParams = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            bodyParams.topMargin = dp(8);
            bodyParams.bottomMargin = dp(16);
            pane.addView(bodyText, bodyParams);

            pane.addView(alertButtonRow(buttons, destructive, actions));
            presentAlertPane(pane);
        });
    }

    /** Builds the alert's button row; presentAlertPane wires the dialog. */
    private View alertButtonRow(String[] buttons, boolean[] destructive,
                                Runnable[] actions) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        AlertDialog[] holder = new AlertDialog[1];
        for (int i = 0; i < buttons.length; i++) {
            TextView button = new TextView(this);
            button.setText(buttons[i]);
            boolean emphasized = destructive[i] || i == buttons.length - 1;
            Design.text(button, 17,
                    destructive[i] ? Design.DESTRUCTIVE : 0xFF0A84FF, emphasized);
            button.setGravity(Gravity.CENTER);
            android.graphics.drawable.GradientDrawable normal =
                    new android.graphics.drawable.GradientDrawable();
            normal.setColor(0x29787880);
            normal.setCornerRadius(dp(Design.RADIUS_PILL));
            android.graphics.drawable.GradientDrawable pressed =
                    new android.graphics.drawable.GradientDrawable();
            pressed.setColor(0x52787880);
            pressed.setCornerRadius(dp(Design.RADIUS_PILL));
            android.graphics.drawable.StateListDrawable states =
                    new android.graphics.drawable.StateListDrawable();
            states.addState(new int[]{android.R.attr.state_pressed}, pressed);
            states.addState(new int[]{}, normal);
            button.setBackground(states);
            int index = i;
            button.setOnClickListener(v -> {
                if (holder[0] != null) {
                    holder[0].dismiss();
                }
                if (actions[index] != null) {
                    actions[index].run();
                }
            });
            LinearLayout.LayoutParams buttonParams = new LinearLayout.LayoutParams(
                    0, dp(48), 1f);
            if (i > 0) {
                buttonParams.leftMargin = dp(10);
            }
            row.addView(button, buttonParams);
        }
        // The dialog is created by the caller after the pane is
        // complete; stash the holder on the row for wiring.
        row.setTag(holder);
        return row;
    }

    /** Shows a finished alert pane in a transparent-window dialog. */
    private void presentAlertPane(LinearLayout pane) {
        AlertDialog dialog = new AlertDialog.Builder(this)
                .setView(pane)
                .create();
        for (int i = 0; i < pane.getChildCount(); i++) {
            Object tag = pane.getChildAt(i).getTag();
            if (tag instanceof AlertDialog[]) {
                ((AlertDialog[]) tag)[0] = dialog;
            }
        }
        if (dialog.getWindow() != null) {
            dialog.getWindow().setBackgroundDrawable(
                    new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT));
        }
        dialog.show();
        if (dialog.getWindow() != null) {
            int width = Math.min(dp(300),
                    (int) (getResources().getDisplayMetrics().widthPixels * 0.82f));
            dialog.getWindow().setLayout(width, ViewGroup.LayoutParams.WRAP_CONTENT);
        }
    }

    /** About: the app mark, grouped facts, and one hint. */
    private void showAbout() {
        File guestSystem = new File(getFilesDir(), "guest-system");
        String guestValue = guestSystem.isDirectory()
                ? String.format("%,d bytes", directoryBytes(guestSystem))
                : "Built into the runtime";
        runOnUiThread(() -> {
            LinearLayout pane = new LinearLayout(this);
            pane.setOrientation(LinearLayout.VERTICAL);
            pane.setBackground(Design.alertBackground(dp(Design.RADIUS_ALERT)));
            pane.setPadding(dp(24), dp(24), dp(24), dp(16));
            pane.setElevation(dp(12));

            ImageView mark = new ImageView(this);
            mark.setImageBitmap(IconFactory.appIcon(dp(64) * 2));
            LinearLayout.LayoutParams markParams = new LinearLayout.LayoutParams(dp(64), dp(64));
            markParams.gravity = Gravity.CENTER_HORIZONTAL;
            pane.addView(mark, markParams);

            TextView title = new TextView(this);
            title.setText("iOS Runtime");
            Design.text(title, 20, Design.TEXT_ON_LIGHT, true);
            title.setGravity(Gravity.CENTER);
            LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            titleParams.topMargin = dp(12);
            pane.addView(title, titleParams);

            TextView subtitle = new TextView(this);
            subtitle.setText("Run iOS apps on this Android phone.\nby Spyboy");
            Design.text(subtitle, 13, Design.TEXT_ON_LIGHT_SECONDARY, false);
            subtitle.setGravity(Gravity.CENTER);
            subtitle.setLineSpacing(0, 1.25f);
            LinearLayout.LayoutParams subtitleParams = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            subtitleParams.topMargin = dp(4);
            subtitleParams.bottomMargin = dp(16);
            pane.addView(subtitle, subtitleParams);

            pane.addView(aboutRow("Version", appVersion(), true));
            pane.addView(aboutRow("Status", runtimeStatus, false));
            pane.addView(aboutRow("Guest system", guestValue, false));
            pane.addView(aboutRow("Apps installed",
                    String.valueOf(library.list().size()), false));
            pane.addView(aboutRow("GPU", gpuResult.deviceName.isEmpty()
                    ? gpuResult.verdictLine()
                    : gpuResult.deviceName + " · " + gpuResult.verdictLine(), false));

            TextView hint = new TextView(this);
            hint.setText("Tap Install to add an .ipa file. Long-press an icon to "
                    + "remove it or drag it into the dock.");
            Design.text(hint, 13, Design.TEXT_ON_LIGHT_SECONDARY, false);
            hint.setGravity(Gravity.CENTER);
            hint.setLineSpacing(0, 1.25f);
            LinearLayout.LayoutParams hintParams = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            hintParams.topMargin = dp(16);
            hintParams.bottomMargin = dp(16);
            pane.addView(hint, hintParams);

            pane.addView(alertButtonRow(new String[]{"Done"},
                    new boolean[]{false}, new Runnable[]{null}));
            presentAlertPane(pane);
        });
    }

    /** One label-value row in About, hairline-separated. */
    private View aboutRow(String label, String value, boolean first) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(0, dp(9), 0, dp(9));
        if (!first) {
            row.setBackground(new android.graphics.drawable.Drawable() {
                @Override
                public void draw(android.graphics.Canvas canvas) {
                    android.graphics.Paint paint = new android.graphics.Paint();
                    paint.setColor(0x1F3C3C43);
                    canvas.drawRect(0, 0, getBounds().width(),
                            Math.max(1f, getResources().getDisplayMetrics().density * 0.5f),
                            paint);
                }

                @Override
                public void setAlpha(int alpha) {
                }

                @Override
                public void setColorFilter(android.graphics.ColorFilter colorFilter) {
                }

                @Override
                public int getOpacity() {
                    return android.graphics.PixelFormat.TRANSLUCENT;
                }
            });
        }
        TextView labelText = new TextView(this);
        labelText.setText(label);
        Design.text(labelText, 14, Design.TEXT_ON_LIGHT_SECONDARY, false);
        row.addView(labelText, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        TextView valueText = new TextView(this);
        valueText.setText(value);
        Design.text(valueText, 14, Design.TEXT_ON_LIGHT, true);
        Design.tabular(valueText);
        valueText.setGravity(Gravity.RIGHT);
        LinearLayout.LayoutParams valueParams = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        valueParams.leftMargin = dp(16);
        row.addView(valueText, valueParams);
        return row;
    }

    // ------------------------------------------------------------ Runner

    private View buildRunnerScreen() {
        FrameLayout screen = new FrameLayout(this);
        // Page background behind the phone frame: deep radial.
        screen.setBackground(new android.graphics.drawable.Drawable() {
            @Override
            public void draw(android.graphics.Canvas canvas) {
                android.graphics.Paint paint = new android.graphics.Paint();
                int w = getBounds().width();
                int h = getBounds().height();
                paint.setShader(new android.graphics.RadialGradient(
                        w / 2f, h * 0.35f, Math.max(w, h) * 0.9f,
                        0xFF1B2030, 0xFF08090C,
                        android.graphics.Shader.TileMode.CLAMP));
                canvas.drawRect(getBounds(), paint);
            }

            @Override
            public void setAlpha(int alpha) {
            }

            @Override
            public void setColorFilter(android.graphics.ColorFilter colorFilter) {
            }

            @Override
            public int getOpacity() {
                return android.graphics.PixelFormat.OPAQUE;
            }
        });

        frameView = new ImageView(this) {
            @Override
            protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
                int maxW = MeasureSpec.getSize(widthMeasureSpec);
                int maxH = MeasureSpec.getSize(heightMeasureSpec);
                if (guestFrameMode) {
                    // Full-bleed: fill the width at the guest
                    // canvas aspect, capped by the height.
                    float[] rect = GuestFrameTransform.fitRect(
                            maxW, maxH, GUEST_CANVAS_W, GUEST_CANVAS_H);
                    setMeasuredDimension(Math.round(rect[2]), Math.round(rect[3]));
                } else {
                    int size = Math.min(maxW, maxH);
                    setMeasuredDimension(size, size);
                }
            }
        };
        frameView.setScaleType(ImageView.ScaleType.FIT_XY);
        frameView.setOnTouchListener(this::onFrameTouch);
        frameView.setClipToOutline(true);
        frameView.setOutlineProvider(new android.view.ViewOutlineProvider() {
            @Override
            public void getOutline(View view, android.graphics.Outline outline) {
                outline.setRoundRect(0, 0, view.getWidth(), view.getHeight(), dp(24));
            }
        });
        FrameLayout.LayoutParams frameParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        frameParams.gravity = Gravity.CENTER;
        screen.addView(frameView, frameParams);

        // App name in a glass chip: the app's own UI is the
        // content layer, so the name floats briefly, then fades.
        runnerTitle = new TextView(this);
        Design.text(runnerTitle, 14, Color.WHITE, true);
        runnerTitle.setGravity(Gravity.CENTER);
        runnerTitle.setBackground(new Design.GlassDrawable(dp(Design.RADIUS_CHIP), true));
        runnerTitle.setPadding(dp(16), dp(7), dp(16), dp(7));
        FrameLayout.LayoutParams titleParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        titleParams.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
        titleParams.topMargin = dp(12);
        screen.addView(runnerTitle, titleParams);

        placeholderCaption = new TextView(this);
        placeholderCaption.setText("Placeholder window. This app's own UI is not running yet.");
        Design.text(placeholderCaption, 13, 0xE6FFFFFF, false);
        placeholderCaption.setGravity(Gravity.CENTER);
        placeholderCaption.setLineSpacing(0, 1.25f);
        placeholderCaption.setBackground(new Design.GlassDrawable(dp(Design.RADIUS_CHIP), true));
        placeholderCaption.setPadding(dp(16), dp(10), dp(16), dp(10));
        FrameLayout.LayoutParams captionParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        captionParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        captionParams.bottomMargin = dp(96);
        captionParams.leftMargin = dp(24);
        captionParams.rightMargin = dp(24);
        screen.addView(placeholderCaption, captionParams);

        tapChip = new TextView(this);
        Design.text(tapChip, 14, Color.WHITE, true);
        Design.tabular(tapChip);
        tapChip.setBackground(new Design.GlassDrawable(dp(Design.RADIUS_CHIP), true));
        tapChip.setPadding(dp(18), dp(9), dp(18), dp(9));
        tapChip.setVisibility(View.GONE);
        FrameLayout.LayoutParams chipParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        chipParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        chipParams.bottomMargin = dp(64);
        screen.addView(tapChip, chipParams);

        // Home indicator: 134x5 pill, 8 from the bottom. Tap it,
        // swipe up from the bottom edge, or press Back to leave.
        // Grabbing it stretches it slightly, the iOS affordance.
        View indicator = new View(this);
        homeIndicator = indicator;
        setIndicatorColor(0xFFFFFFFF);
        indicator.setOnClickListener(v -> leaveApp());
        FrameLayout.LayoutParams indicatorParams = new FrameLayout.LayoutParams(dp(134), dp(5));
        indicatorParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        indicatorParams.bottomMargin = dp(8);
        screen.addView(indicator, indicatorParams);

        // Swipe-up zone over the bottom edge.
        View swipeZone = new View(this);
        swipeZone.setOnTouchListener(new View.OnTouchListener() {
            private float downY;

            @Override
            public boolean onTouch(View v, MotionEvent event) {
                switch (event.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        downY = event.getY();
                        if (!Design.reducedMotion(MainActivity.this)) {
                            homeIndicator.animate().scaleX(1.12f).scaleY(1.4f)
                                    .setDuration(120).setInterpolator(Design.EASE_OUT).start();
                        }
                        return true;
                    case MotionEvent.ACTION_UP:
                        homeIndicator.animate().scaleX(1f).scaleY(1f)
                                .setDuration(150).setInterpolator(Design.EASE_OUT).start();
                        if (downY - event.getY() > dp(40)
                                || Math.abs(downY - event.getY()) < dp(10)) {
                            leaveApp();
                        }
                        return true;
                    case MotionEvent.ACTION_CANCEL:
                        homeIndicator.animate().scaleX(1f).scaleY(1f)
                                .setDuration(150).setInterpolator(Design.EASE_OUT).start();
                        return true;
                    default:
                        return true;
                }
            }
        });
        FrameLayout.LayoutParams swipeParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(36));
        swipeParams.gravity = Gravity.BOTTOM;
        screen.addView(swipeZone, swipeParams);
        return screen;
    }

    private void leaveApp() {
        animateClose(() -> {
            runnerVisible = false;
            runnerScreen.setVisibility(View.GONE);
            homeView.setVisibility(View.VISIBLE);
            setRunnerBars(false);
        });
    }

    private void showHome() {
        runnerVisible = false;
        runnerScreen.setVisibility(View.GONE);
        homeView.setVisibility(View.VISIBLE);
        setRunnerBars(false);
    }

    /**
     * Runner bar state. A guest window runs immersive: both
     * bars hide with transient-by-swipe behavior (an edge
     * swipe peeks, the rehide puts them back) and the side
     * edges carry gesture exclusions. The placeholder window
     * keeps the older status-bar-only hide. Leaving the
     * runner restores both bars and clears the exclusions,
     * so Android Back owns the edges again.
     */
    private void setRunnerBars(boolean runnerShowing) {
        WindowInsetsControllerCompat controller =
                new WindowInsetsControllerCompat(getWindow(), rootView);
        if (runnerShowing && guestFrameMode) {
            controller.setSystemBarsBehavior(
                    WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            controller.hide(WindowInsetsCompat.Type.systemBars());
        } else if (runnerShowing) {
            controller.hide(WindowInsetsCompat.Type.statusBars());
        } else {
            cancelRehide();
            controller.show(WindowInsetsCompat.Type.systemBars());
        }
        refreshGestureExclusions();
    }

    /** True while the guest window owns the screen and its edges. */
    private boolean guestShowing() {
        return runnerVisible && guestFrameMode;
    }

    /**
     * Applies the exclusion rects for the runner's current
     * size, or clears them when no guest window shows.
     * Deduped by (width, height, density, showing).
     */
    private void refreshGestureExclusions() {
        if (runnerScreen == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return;
        }
        int width = runnerScreen.getWidth();
        int height = runnerScreen.getHeight();
        float density = getResources().getDisplayMetrics().density;
        boolean showing = guestShowing();
        if (width == exclWidth && height == exclHeight
                && density == exclDensity && showing == exclShowing) {
            return;
        }
        exclWidth = width;
        exclHeight = height;
        exclDensity = density;
        exclShowing = showing;
        List<android.graphics.Rect> rects = new ArrayList<>();
        for (int[] r : GestureExclusion.rects(width, height, density, showing)) {
            rects.add(new android.graphics.Rect(r[0], r[1], r[2], r[3]));
        }
        runnerScreen.setSystemGestureExclusionRects(rects);
    }

    /** Conditions under which visible bars should be put back. */
    private boolean rehideDue() {
        return guestShowing() && lastBarsVisible && !lastImeVisible
                && windowFocused && !isInMultiWindowMode();
    }

    /** Schedules the delayed rehide, or drops it when conditions clear. */
    private void updateRehide() {
        if (rehideDue()) {
            if (!rehidePending) {
                rehidePending = true;
                rehideHandler.postDelayed(rehideRunnable, REHIDE_DELAY_MS);
            }
        } else {
            cancelRehide();
        }
    }

    private void cancelRehide() {
        if (rehidePending) {
            rehidePending = false;
            rehideHandler.removeCallbacks(rehideRunnable);
        }
    }

    /** Fires 2 s after bars reappeared; rechecks before hiding. */
    private void rehideBarsIfStillDue() {
        rehidePending = false;
        if (rehideDue()) {
            new WindowInsetsControllerCompat(getWindow(), rootView)
                    .hide(WindowInsetsCompat.Type.systemBars());
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (runnerVisible) {
            setRunnerBars(true);
        }
    }

    @Override
    protected void onPause() {
        cancelRehide();
        super.onPause();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        windowFocused = hasFocus;
        if (hasFocus) {
            if (runnerVisible) {
                setRunnerBars(true);
            }
            updateRehide();
        } else {
            cancelRehide();
        }
    }

    /** Home indicator: dark on light apps, white on dark, from the frame's foot. */
    private void adaptIndicator(Bitmap frame) {
        if (frame == null || homeIndicator == null) {
            return;
        }
        int w = frame.getWidth();
        int h = frame.getHeight();
        long sum = 0;
        int count = 0;
        for (int x = w / 3; x < 2 * w / 3; x += 8) {
            for (int y = Math.max(0, h - 24); y < h; y += 6) {
                int pixel = frame.getPixel(x, y);
                sum += (Color.red(pixel) * 299 + Color.green(pixel) * 587
                        + Color.blue(pixel) * 114) / 1000;
                count++;
            }
        }
        boolean lightFoot = count > 0 && sum / count > 140;
        int target = lightFoot ? 0xCC000000 : 0xFFFFFFFF;
        if (target == indicatorColor) {
            indicatorAdapted = true;
            return;
        }
        if (Design.reducedMotion(this) || !indicatorAdapted) {
            // First frame of a session: land on the right color
            // at once; later changes ease.
            indicatorAdapted = true;
            setIndicatorColor(target);
            return;
        }
        // Ease between the two states instead of snapping.
        final int from = indicatorColor;
        android.animation.ValueAnimator fade = android.animation.ValueAnimator.ofFloat(0f, 1f);
        fade.setDuration(200);
        fade.setInterpolator(Design.EASE_OUT);
        fade.addUpdateListener(anim -> {
            float t = (float) anim.getAnimatedValue();
            int blended = blendColors(from, target, t);
            setIndicatorColor(blended);
        });
        fade.start();
    }

    private static int blendColors(int from, int to, float t) {
        int a = Math.round(Color.alpha(from) + t * (Color.alpha(to) - Color.alpha(from)));
        int r = Math.round(Color.red(from) + t * (Color.red(to) - Color.red(from)));
        int g = Math.round(Color.green(from) + t * (Color.green(to) - Color.green(from)));
        int b = Math.round(Color.blue(from) + t * (Color.blue(to) - Color.blue(from)));
        return Color.argb(a, r, g, b);
    }

    private int indicatorColor = 0xFFFFFFFF;
    private boolean indicatorAdapted;

    private void setIndicatorColor(int color) {
        indicatorColor = color;
        android.graphics.drawable.GradientDrawable bg =
                new android.graphics.drawable.GradientDrawable();
        bg.setColor(color);
        bg.setCornerRadius(dp(3));
        homeIndicator.setBackground(bg);
    }

    private void showRunner(String appName) {
        runnerVisible = true;
        indicatorAdapted = false;
        runnerTitle.setText(appName);
        runnerTitle.animate().cancel();
        runnerTitle.setAlpha(1f);
        runnerTitle.setVisibility(View.VISIBLE);
        tapChip.setVisibility(View.GONE);
        animateOpen(() -> {
            homeView.setVisibility(View.GONE);
            runnerScreen.setVisibility(View.VISIBLE);
            setRunnerBars(true);
            if (guestFrameMode && !Design.reducedMotion(this)) {
                // The guest app owns the screen; the name chip
                // steps aside once it has been read.
                runnerTitle.animate().alpha(0f).setStartDelay(1400)
                        .setDuration(300).setInterpolator(Design.EASE_OUT)
                        .withEndAction(() -> runnerTitle.setVisibility(View.GONE))
                        .start();
            }
        });
    }

    // ------------------------------------------------------------ Open/close springs

    /** Critically damped spring: x'' = -w^2 (x - target) - 2w x'. */
    private static class Spring {
        private final double w;
        double value;
        private double velocity;
        double target;

        Spring(double w, double start, double target) {
            this.w = w;
            this.value = start;
            this.target = target;
        }

        void step(double dt) {
            double accel = -w * w * (value - target) - 2 * w * velocity;
            velocity += accel * dt;
            value += velocity * dt;
        }

        boolean settled() {
            return Math.abs(value - target) < 0.5 && Math.abs(velocity) < 2;
        }
    }

    /**
     * The tapped icon grows into the full app card with silike's
     * springs (w=24 width, 21.5 height), then the runner shows.
     * The card's corners morph from the icon's squircle radius
     * to square, and a scrim dims the home behind it.
     */
    private void animateOpen(Runnable onDone) {
        if (lastIconBounds == null || rootView.getWidth() == 0
                || Design.reducedMotion(this)) {
            onDone.run();
            return;
        }
        final ImageView card = new ImageView(this);
        Bitmap icon = lastIconBitmap != null
                ? IconFactory.squircle(lastIconBitmap, 360)
                : IconFactory.generatedIcon("app", runnerTitle.getText().toString(), 360);
        card.setImageBitmap(icon);
        card.setScaleType(ImageView.ScaleType.CENTER_CROP);
        card.setBackgroundColor(0xFF1C1C1E);
        card.setClipToOutline(true);
        final View scrim = new View(this);
        scrim.setBackgroundColor(0xFF000000);
        scrim.setAlpha(0f);
        rootView.addView(scrim, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        rootView.addView(card);
        int[] rootLocation = new int[2];
        rootView.getLocationInWindow(rootLocation);
        final float startCx = lastIconBounds.centerX() - rootLocation[0];
        final float startCy = lastIconBounds.centerY() - rootLocation[1];
        final float startW = lastIconBounds.width();
        final float startH = lastIconBounds.height();
        final float endW = rootView.getWidth();
        final float endH = rootView.getHeight();
        final Spring springW = new Spring(24, startW, endW);
        final Spring springH = new Spring(21.5, startH, endH);
        final Spring springCx = new Spring(24, startCx, endW / 2f);
        final Spring springCy = new Spring(21.5, startCy, endH / 2f);
        final long[] lastFrame = {0};
        android.view.Choreographer.getInstance().postFrameCallback(new android.view.Choreographer.FrameCallback() {
            @Override
            public void doFrame(long frameTimeNanos) {
                double dt = lastFrame[0] == 0 ? 1.0 / 60 : Math.min(0.05, (frameTimeNanos - lastFrame[0]) / 1e9);
                lastFrame[0] = frameTimeNanos;
                springW.step(dt);
                springH.step(dt);
                springCx.step(dt);
                springCy.step(dt);
                float progress = (float) ((springW.value - startW) / Math.max(1f, endW - startW));
                setCardCorner(card, progress);
                scrim.setAlpha(0.25f * Math.max(0f, Math.min(1f, progress)));
                FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(
                        Math.round((float) springW.value), Math.round((float) springH.value));
                params.leftMargin = Math.round((float) (springCx.value - springW.value / 2));
                params.topMargin = Math.round((float) (springCy.value - springH.value / 2));
                card.setLayoutParams(params);
                if (springW.settled() && springH.settled()) {
                    rootView.removeView(card);
                    rootView.removeView(scrim);
                    onDone.run();
                } else {
                    android.view.Choreographer.getInstance().postFrameCallback(this);
                }
            }
        });
    }

    /** The app card shrinks back into its icon (w=21.8 width, 26.2 height). */
    private void animateClose(Runnable onDone) {
        if (lastIconBounds == null || rootView.getWidth() == 0
                || Design.reducedMotion(this)) {
            onDone.run();
            return;
        }
        final ImageView card = new ImageView(this);
        Bitmap icon = lastIconBitmap != null
                ? IconFactory.squircle(lastIconBitmap, 360)
                : IconFactory.generatedIcon("app", runnerTitle.getText().toString(), 360);
        card.setImageBitmap(icon);
        card.setScaleType(ImageView.ScaleType.CENTER_CROP);
        card.setBackgroundColor(0xFF1C1C1E);
        card.setClipToOutline(true);
        final View scrim = new View(this);
        scrim.setBackgroundColor(0xFF000000);
        scrim.setAlpha(0.25f);
        rootView.addView(scrim, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        rootView.addView(card);
        int[] rootLocation = new int[2];
        rootView.getLocationInWindow(rootLocation);
        final float endCx = lastIconBounds.centerX() - rootLocation[0];
        final float endCy = lastIconBounds.centerY() - rootLocation[1];
        final float startW = rootView.getWidth();
        final float endW = lastIconBounds.width();
        final Spring springW = new Spring(21.8, startW, endW);
        final Spring springH = new Spring(26.2, rootView.getHeight(), lastIconBounds.height());
        final Spring springCx = new Spring(21.8, rootView.getWidth() / 2f, endCx);
        final Spring springCy = new Spring(26.2, rootView.getHeight() / 2f, endCy);
        final long[] lastFrame = {0};
        android.view.Choreographer.getInstance().postFrameCallback(new android.view.Choreographer.FrameCallback() {
            @Override
            public void doFrame(long frameTimeNanos) {
                double dt = lastFrame[0] == 0 ? 1.0 / 60 : Math.min(0.05, (frameTimeNanos - lastFrame[0]) / 1e9);
                lastFrame[0] = frameTimeNanos;
                springW.step(dt);
                springH.step(dt);
                springCx.step(dt);
                springCy.step(dt);
                float progress = (float) ((springW.value - endW) / Math.max(1f, startW - endW));
                setCardCorner(card, progress);
                scrim.setAlpha(0.25f * Math.max(0f, Math.min(1f, progress)));
                FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(
                        Math.max(1, Math.round((float) springW.value)),
                        Math.max(1, Math.round((float) springH.value)));
                params.leftMargin = Math.round((float) (springCx.value - springW.value / 2));
                params.topMargin = Math.round((float) (springCy.value - springH.value / 2));
                card.setLayoutParams(params);
                if (springW.settled() && springH.settled()) {
                    rootView.removeView(card);
                    rootView.removeView(scrim);
                    onDone.run();
                } else {
                    android.view.Choreographer.getInstance().postFrameCallback(this);
                }
            }
        });
    }

    /** Card corners: the icon's squircle radius at rest, square at full size. */
    private void setCardCorner(ImageView card, float progress) {
        final float radius = Math.max(0f, 1f - Math.max(0f, Math.min(1f, progress)))
                * card.getWidth() * 0.2237f;
        card.setOutlineProvider(new android.view.ViewOutlineProvider() {
            @Override
            public void getOutline(View view, android.graphics.Outline outline) {
                outline.setRoundRect(0, 0, view.getWidth(), view.getHeight(), radius);
            }
        });
        card.invalidateOutline();
    }

    // ------------------------------------------------------------ Runtime flow

    private void launchEntry(AppLibrary.Entry entry) {
        worker.execute(() -> {
            if (!entry.ipaFile().isFile()) {
                showError("Could not read " + entry.name,
                        "The stored IPA file is missing.");
                return;
            }
            bridge.nativeSetSandboxDir(entry.sandboxDir().getAbsolutePath());
            bridge.nativeSetTimeZone(java.util.TimeZone.getDefault().getID());
            loadAndShow(entry.ipaFile(), entry.name);
        });
    }

    /** App-owned sandbox for import-time loads, before an entry exists. */
    private File importSandboxDir() {
        File dir = new File(getFilesDir(), "import-sandbox");
        //noinspection ResultOfMethodCallIgnored
        dir.mkdirs();
        return dir;
    }

    private void showSnapshots(AppLibrary.Entry entry) {
        worker.execute(() -> {
            String listed = bridge.nativeSnapshotList(
                    entry.bundleId, entry.snapshotsDir().getAbsolutePath());
            runOnUiThread(() -> showSnapshotSheet(entry, listed));
        });
    }

    private void showSnapshotSheet(AppLibrary.Entry entry, String listed) {
        java.util.List<String[]> rows = new java.util.ArrayList<>();
        if (listed != null && !listed.isEmpty()) {
            for (String line : listed.split("\n")) {
                String[] parts = line.split("\t");
                if (parts.length == 3) {
                    rows.add(parts);
                }
            }
        }
        String[] buttons = new String[rows.size() * 2 + 2];
        boolean[] destructive = new boolean[buttons.length];
        Runnable[] actions = new Runnable[buttons.length];
        buttons[0] = "Save snapshot";
        actions[0] = () -> worker.execute(() -> {
            String name = "snapshot-" + new java.text.SimpleDateFormat(
                    "yyyyMMdd-HHmmss", java.util.Locale.US).format(new java.util.Date());
            int code = bridge.nativeSnapshotCreate(entry.bundleId, name,
                    entry.snapshotsDir().getAbsolutePath());
            runOnUiThread(() -> homeView.showNotice(
                    code == 0 ? "Snapshot saved." : "Snapshot failed (" + code + ")."));
        });
        for (int i = 0; i < rows.size(); i++) {
            String[] row = rows.get(i);
            String when = new java.text.SimpleDateFormat("MMM d, HH:mm", java.util.Locale.US)
                    .format(new java.util.Date(Long.parseLong(row[1]) * 1000L));
            buttons[1 + i * 2] = "Restore " + row[0] + " · " + when;
            actions[1 + i * 2] = () -> worker.execute(() -> {
                int code = bridge.nativeSnapshotRestore(entry.bundleId, row[0],
                        entry.snapshotsDir().getAbsolutePath());
                runOnUiThread(() -> homeView.showNotice(
                        code == 0 ? "Snapshot restored." : "Restore failed (" + code + ")."));
            });
            buttons[2 + i * 2] = "Delete " + row[0];
            destructive[2 + i * 2] = true;
            actions[2 + i * 2] = () -> worker.execute(() -> {
                int code = bridge.nativeSnapshotDelete(entry.bundleId, row[0],
                        entry.snapshotsDir().getAbsolutePath());
                runOnUiThread(() -> homeView.showNotice(
                        code == 0 ? "Snapshot deleted." : "Delete failed (" + code + ")."));
            });
        }
        buttons[buttons.length - 1] = "Cancel";
        showGlassAlert(entry.name + " snapshots",
                rows.isEmpty() ? "No snapshots yet." : rows.size() + " saved.",
                buttons, destructive, actions);
    }

    private void loadAndShow(File ipaFile, String fallbackName) {
        int loaded = bridge.nativeLoadIpaFile(ipaFile.getAbsolutePath());
        if (loaded != 0) {
            showError("IPA load failed",
                    IpaImport.loadErrorMessage(bridge.nativeLoadError(), loaded));
            return;
        }
        ipaLoaded = true;
        audio.start();
        String[] info = parseAppInfo(bridge.nativeLastAppInfo());
        String name = info[0].isEmpty() ? fallbackName : info[0];
        boolean guestWindow = bridge.nativeWindowIsGuest() != 0;
        guestFrameMode = guestWindow;
        guestBounds = null;
        String failure = bridge.nativeLoadFailure();
        runOnUiThread(() -> {
            frameView.requestLayout();
            showRunner(name);
            placeholderCaption.setVisibility(guestWindow ? View.GONE : View.VISIBLE);
            if (guestWindow) {
                startFrameLoop();
            }
        });
        renderAndShow();
        runtimeStatus = guestWindow
                ? name + " is running. Its own UI is live."
                : name + " is loaded. The frame shows a runtime placeholder window. "
                        + (failure == null ? "" : failure);
    }

    private String[] parseAppInfo(String raw) {
        String[] parts = raw == null ? new String[0] : raw.split("\n", -1);
        String name = parts.length > 0 ? parts[0] : "";
        String version = parts.length > 1 ? parts[1] : "";
        String bundleId = parts.length > 2 ? parts[2] : "";
        return new String[]{name, version, bundleId};
    }

    private void renderAndShow() {
        int width = guestFrameMode ? GUEST_CANVAS_W
                : (frameView.getWidth() > 0 ? frameView.getWidth() : FRAME_SIZE);
        int height = guestFrameMode ? GUEST_CANVAS_H : width;
        if (bridge.nativeRenderFrame(width, height) != 0) {
            return;
        }
        Bitmap bitmap = pullFrameBitmap(width, height);
        if (bitmap == null) {
            return;
        }
        runOnUiThread(() -> {
            frameView.setImageBitmap(bitmap);
            adaptIndicator(bitmap);
        });
    }

    /** Pulls the latest delivered frame into a Bitmap. Worker thread only. */
    private Bitmap pullFrameBitmap(int width, int height) {
        ByteBuffer buffer = ByteBuffer.allocateDirect(width * height * 4);
        int copied = bridge.nativePullFrame(buffer);
        if (copied <= 0) {
            return null;
        }
        Bitmap bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
        buffer.rewind();
        bitmap.copyPixelsFromBuffer(buffer);
        if (guestFrameMode) {
            // The guest rect inside the canvas drives touch
            // mapping. A degenerate scan (all-black frame)
            // keeps the last good rect.
            int[] pixels = new int[width * height];
            bitmap.getPixels(pixels, 0, width, 0, 0, width, height);
            int[] bounds = GuestFrameTransform.contentBounds(pixels, width, height);
            if (bounds != null && bounds[2] - bounds[0] >= 8 && bounds[3] - bounds[1] >= 8) {
                guestBounds = bounds;
            }
        }
        return bitmap;
    }

    /**
     * Asks the runtime pacer for a frame and stages it for
     * the next vsync swap. Worker thread only. The pacer
     * fires on guest commits (touch delivery and layer
     * mutations post them), so renders start at commit
     * time; when nothing is due this returns at once.
     * Coalescing is the pacer's: a staged bitmap replaced
     * before the swap never reaches the screen.
     */
    private void presentAttempt() {
        if (!guestFrameMode) {
            return;
        }
        if (haptics != null) {
            haptics.poll();
        }
        if (bridge.nativePresentIfDue(GUEST_CANVAS_W, GUEST_CANVAS_H) != 1) {
            return;
        }
        Bitmap bitmap = pullFrameBitmap(GUEST_CANVAS_W, GUEST_CANVAS_H);
        if (bitmap != null) {
            pendingFrame = bitmap;
        }
    }

    /** Starts the vsync frame loop. UI thread only. */
    private void startFrameLoop() {
        if (frameLoopRunning) {
            return;
        }
        frameLoopRunning = true;
        android.view.Choreographer.getInstance().postFrameCallback(new android.view.Choreographer.FrameCallback() {
            @Override
            public void doFrame(long frameTimeNanos) {
                if (!runnerVisible || !guestFrameMode) {
                    frameLoopRunning = false;
                    return;
                }
                Bitmap frame = pendingFrame;
                if (frame != null) {
                    pendingFrame = null;
                    frameView.setImageBitmap(frame);
                    adaptIndicator(frame);
                }
                if (presentQueued.compareAndSet(false, true)) {
                    worker.execute(() -> {
                        try {
                            presentAttempt();
                        } finally {
                            presentQueued.set(false);
                        }
                    });
                }
                android.view.Choreographer.getInstance().postFrameCallback(this);
            }
        });
    }

    private boolean onFrameTouch(View view, MotionEvent event) {
        if (!ipaLoaded || !runnerVisible) {
            return false;
        }
        int width = view.getWidth();
        int height = view.getHeight();
        if (width <= 0 || height <= 0) {
            return false;
        }
        float x;
        float y;
        int[] bounds = guestBounds;
        if (guestFrameMode && bounds != null) {
            float[] rect = GuestFrameTransform.fitRect(
                    width, height, GUEST_CANVAS_W, GUEST_CANVAS_H);
            float[] square = GuestFrameTransform.screenToSquare(
                    event.getX(), event.getY(), rect,
                    GUEST_CANVAS_W, GUEST_CANVAS_H, bounds);
            x = square[0];
            y = square[1];
        } else {
            x = event.getX() * WINDOW_POINTS / width;
            y = event.getY() * WINDOW_POINTS / height;
        }
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                worker.execute(() -> {
                    bridge.nativeTouchDown(x, y);
                    presentAttempt();
                });
                return true;
            case MotionEvent.ACTION_MOVE:
                // Drags present moving frames: the touch
                // posts a commit and the pacer fires on it,
                // instead of waiting for the lift.
                worker.execute(() -> {
                    bridge.nativeTouchMove(x, y);
                    presentAttempt();
                });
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
                worker.execute(() -> {
                    bridge.nativeTouchCancel(x, y);
                    presentAttempt();
                });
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
        worker.execute(() -> importIpa(uri));
    }

    private void importIpa(Uri uri) {
        runOnUiThread(() -> {
            showHome();
            homeView.setInstalling(true);
            homeView.setInstallProgress("waiting", 0f);
            homeView.showNotice("Installing…");
        });
        // Copy the picked document into app-owned storage
        // first: the native side only ever receives a real
        // filesystem path, and the copy streams instead of
        // holding the whole IPA in memory.
        File copied = new File(new File(getCacheDir(), "imports"),
                "import-" + System.currentTimeMillis() + ".ipa");
        try {
            copyPickedDocument(uri, copied, fraction -> runOnUiThread(
                    () -> homeView.setInstallProgress("loading", fraction)));
        } catch (IOException e) {
            runOnUiThread(() -> homeView.setInstalling(false));
            showError("Import failed", "Could not read the picked file: " + e.getMessage());
            return;
        }
        try {
            Bitmap icon = AppLibrary.extractIconBitmap(copied);
            if (icon != null) {
                runOnUiThread(() -> homeView.setInstallIcon(icon));
            }
            runOnUiThread(() -> homeView.setInstallProgress("installing", 0.2f));
            bridge.nativeSetSandboxDir(importSandboxDir().getAbsolutePath());
            int loaded = bridge.nativeLoadIpaFile(copied.getAbsolutePath());
            if (loaded != 0) {
                runOnUiThread(() -> homeView.setInstalling(false));
                showError("IPA load failed",
                        IpaImport.loadErrorMessage(bridge.nativeLoadError(), loaded));
                return;
            }
            ipaLoaded = true;
            audio.start();
            runOnUiThread(() -> homeView.setInstallProgress("installing", 0.7f));
            String[] info = parseAppInfo(bridge.nativeLastAppInfo());
            AppLibrary.Entry added;
            try {
                added = library.add(copied, info[0], info[1], info[2]);
            } catch (IOException e) {
                runOnUiThread(() -> homeView.setInstalling(false));
                showError("Import failed", "Could not store the IPA: " + e.getMessage());
                return;
            }
            runOnUiThread(() -> homeView.setInstallProgress("installing", 1f));
            refreshHome();
            boolean metalCpu = added.usesMetal() && !gpuResult.gpuUsable();
            runOnUiThread(() -> {
                homeView.setInstalling(false);
                homeView.showNotice(metalCpu
                        ? "App installed. Metal apps use CPU rendering on this GPU."
                        : "App installed.");
            });
            runtimeStatus = "Runtime ready. Guest proof program returned 42.";
        } finally {
            //noinspection ResultOfMethodCallIgnored
            copied.delete();
        }
    }

    /** Opens a picked document (Downloads {@code msf:} ids included) and copies it to {@code dest}. */
    private void copyPickedDocument(Uri uri, File dest, IpaImport.Progress progress)
            throws IOException {
        InputStream in = openUriStream(uri);
        long total = queryUriSize(uri);
        try (InputStream stream = in) {
            IpaImport.copyToFile(stream, dest, total, progress);
        }
    }

    private InputStream openUriStream(Uri uri) throws IOException {
        try {
            InputStream in = getContentResolver().openInputStream(uri);
            if (in != null) {
                return in;
            }
            throw new IOException("the provider returned no stream");
        } catch (IOException | SecurityException first) {
            ParcelFileDescriptor descriptor = getContentResolver().openFileDescriptor(uri, "r");
            if (descriptor != null) {
                return new FileInputStream(descriptor.getFileDescriptor());
            }
            throw first instanceof IOException
                    ? (IOException) first
                    : new IOException(first.getMessage());
        }
    }

    private long queryUriSize(Uri uri) {
        try (android.database.Cursor cursor = getContentResolver().query(
                uri, new String[]{android.provider.OpenableColumns.SIZE}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                return cursor.getLong(0);
            }
        } catch (Exception ignored) {
            // Size unknown: progress stays at the waiting stage.
        }
        return -1;
    }

    // ------------------------------------------------------------ Helpers

    private void showError(String title, String message) {
        showGlassAlert(title, message == null ? "" : message,
                new String[]{"OK"}, new boolean[]{false}, new Runnable[]{null});
    }

    private String appVersion() {
        try {
            PackageInfo info = getPackageManager().getPackageInfo(getPackageName(), 0);
            return info.versionName == null ? "" : info.versionName;
        } catch (Exception e) {
            return "";
        }
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    @Override
    protected void onDestroy() {
        audio.stop();
        worker.execute(bridge::nativeShutdown);
        worker.shutdown();
        super.onDestroy();
    }
}
