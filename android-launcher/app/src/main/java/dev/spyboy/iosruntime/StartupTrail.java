package dev.spyboy.iosruntime;

import android.content.Context;
import android.content.SharedPreferences;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

/**
 * Startup breadcrumb trail: the device-proof mechanism for
 * launch crashes that CI cannot see.
 *
 * Each launch writes stage markers to
 * {@code filesDir/startup-trail.txt} as startup progresses,
 * and mirrors the current stage to the native side, whose
 * signal handlers append {@code signal <n> at <stage>} if
 * the process dies on a fatal signal. The next launch reads
 * the trail before starting its own: a previous launch that
 * never reached "home shown" crashed, and its last stage
 * plus the signal line name the failing step. The
 * preparation screen then offers safe mode, which skips the
 * Vulkan capability query and the guest proof launch.
 */
public final class StartupTrail {

    public static final String STAGE_PROCESS_START = "process start";
    public static final String STAGE_LIBRARY_LOADED = "bridge library loaded";
    public static final String STAGE_GPU_START = "gpu query start";
    public static final String STAGE_GPU_DONE = "gpu query done";
    public static final String STAGE_INIT_DONE = "nativeInit done";
    public static final String STAGE_PROOF_DONE = "proof done";
    public static final String STAGE_PREPARE_DONE = "prepare done";
    public static final String STAGE_HOME_SHOWN = "home shown";

    private static final String FILE_NAME = "startup-trail.txt";
    private static final String PREFS = "startup";
    private static final String KEY_SAFE_MODE = "safe_mode";

    /** What the previous launch's trail says. */
    public static final class PreviousLaunch {
        /** True when the previous launch died before "home shown". */
        public final boolean crashed;
        /** Last stage the previous launch reached ("" when none). */
        public final String lastStage;
        /** The native signal line ("signal 11 at ..."), or null. */
        public final String signalLine;

        PreviousLaunch(boolean crashed, String lastStage, String signalLine) {
            this.crashed = crashed;
            this.lastStage = lastStage;
            this.signalLine = signalLine;
        }

        /** One line for the diagnostics card. */
        public String describe() {
            StringBuilder out = new StringBuilder("Last launch stopped at: ");
            out.append(lastStage.isEmpty() ? "unknown stage" : lastStage);
            if (signalLine != null) {
                out.append(" (").append(signalLine).append(")");
            }
            return out.toString();
        }
    }

    private static File trailFile;
    private static RuntimeBridge bridge;

    private StartupTrail() {
    }

    /** The trail file for this app's files dir. */
    public static File file(Context context) {
        return new File(context.getFilesDir(), FILE_NAME);
    }

    /**
     * Reads the previous launch's trail, starts a fresh one,
     * and marks "process start". Call once per process, as
     * early as possible.
     */
    public static synchronized PreviousLaunch begin(Context context, RuntimeBridge bridge) {
        StartupTrail.bridge = bridge;
        trailFile = file(context);
        String oldTrail = readTrail();
        PreviousLaunch previous = parse(oldTrail);
        preservePreviousNotes(context, oldTrail, previous);
        writeTrail("", false);
        mark(STAGE_PROCESS_START);
        return previous;
    }

    /**
     * A previous launch that ended without reaching "home
     * shown" and left no signal line was ended by the system
     * (killed, not crashed): preserve its breadcrumb tail as
     * {@code Crashes/previous.txt} before the trail resets.
     * A crashed launch has the native signal record instead.
     */
    private static void preservePreviousNotes(
            Context context, String oldTrail, PreviousLaunch previous) {
        if (oldTrail == null || oldTrail.trim().isEmpty()) {
            return;
        }
        boolean unclean = previous.crashed;
        if (!unclean || previous.signalLine != null) {
            return;
        }
        try {
            File dir = new File(context.getFilesDir(), "Crashes");
            if (!dir.isDirectory() && !dir.mkdirs()) {
                return;
            }
            String tail = oldTrail.length() > 4096
                    ? oldTrail.substring(oldTrail.length() - 4096)
                    : oldTrail;
            String notes = "Previous launch ended without a clean exit "
                    + "(system-ended or killed; no fatal signal record).\n"
                    + "Breadcrumb tail:\n" + tail;
            Files.write(new File(dir, "previous.txt").toPath(),
                    notes.getBytes(StandardCharsets.UTF_8));
        } catch (IOException ignored) {
            // Diagnostics must never block startup.
        }
    }

    /** Appends a stage marker and mirrors it to the native handler. */
    public static synchronized void mark(String stage) {
        writeTrail(stage + "\n", true);
        if (bridge != null) {
            try {
                bridge.nativeTrailStage(stage);
            } catch (UnsatisfiedLinkError | RuntimeException ignored) {
                // The trail file still carries the stage; the
                // native mirror only names it in signal lines.
            }
        }
    }

    /** Marks a clean launch: home is on screen. */
    public static synchronized void markHomeShown() {
        mark(STAGE_HOME_SHOWN);
        writeTrail("clean\n", true);
        if (bridge != null) {
            try {
                bridge.nativeCrashMarkClean();
            } catch (UnsatisfiedLinkError | RuntimeException ignored) {
                // The trail's own clean marker still applies.
            }
        }
    }

    /** Parses trail text into the previous launch's outcome. Pure. */
    static PreviousLaunch parse(String text) {
        if (text == null || text.trim().isEmpty()) {
            return new PreviousLaunch(false, "", null);
        }
        String lastStage = "";
        String signal = null;
        boolean homeShown = false;
        for (String line : text.split("\n")) {
            String trimmed = line.trim();
            if (trimmed.isEmpty() || trimmed.equals("clean")) {
                continue;
            }
            if (trimmed.startsWith("signal ")) {
                signal = trimmed;
                continue;
            }
            lastStage = trimmed;
            if (trimmed.equals(STAGE_HOME_SHOWN)) {
                homeShown = true;
            }
        }
        boolean crashed = !homeShown && !lastStage.isEmpty();
        return new PreviousLaunch(crashed, lastStage, signal);
    }

    /**
     * Engages safe mode automatically when the previous
     * launch died before "home shown", so this launch reaches
     * the home screen without user action. Returns true when
     * safe mode was engaged by this call. A first-ever launch
     * (no trail) and a clean previous launch change nothing.
     */
    public static boolean autoEngageSafeMode(Context context, PreviousLaunch previous) {
        if (previous != null && previous.crashed && !safeMode(context)) {
            setSafeMode(context, true);
            return true;
        }
        return false;
    }

    /** Safe mode skips the Vulkan query and the proof launch. */
    public static boolean safeMode(Context context) {
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .getBoolean(KEY_SAFE_MODE, false);
    }

    public static void setSafeMode(Context context, boolean on) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putBoolean(KEY_SAFE_MODE, on)
                .apply();
    }

    private static String readTrail() {
        if (trailFile == null || !trailFile.isFile()) {
            return "";
        }
        try {
            return new String(Files.readAllBytes(trailFile.toPath()), StandardCharsets.UTF_8);
        } catch (IOException e) {
            return "";
        }
    }

    private static void writeTrail(String text, boolean append) {
        if (trailFile == null) {
            return;
        }
        try (FileOutputStream out = new FileOutputStream(trailFile, append)) {
            out.write(text.getBytes(StandardCharsets.UTF_8));
            out.flush();
            out.getFD().sync();
        } catch (IOException ignored) {
            // A trail that cannot be written degrades to no
            // diagnostics; startup must not fail over it.
        }
    }
}
