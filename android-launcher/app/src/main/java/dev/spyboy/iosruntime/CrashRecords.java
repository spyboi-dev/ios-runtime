package dev.spyboy.iosruntime;

import android.content.Context;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;

/**
 * Next-launch surfacing for the native crash record
 * ({@code crates/android-bridge/src/crash_record.rs}):
 * reads {@code filesDir/Crashes/} for the diagnostics card
 * and assembles the shareable log export (trail +
 * previous-launch notes + newest crash record).
 */
public final class CrashRecords {

    private CrashRecords() {
    }

    /** The Crashes directory under the app files dir. */
    public static File dir(Context context) {
        return new File(context.getFilesDir(), "Crashes");
    }

    /**
     * One-line summary of the newest crash record for the
     * diagnostics card, or null when no record exists. The
     * native getter is authoritative when the library is
     * loaded; the file read covers a library that failed to
     * load (itself crash evidence worth showing).
     */
    public static String latestSummary(Context context, RuntimeBridge bridge) {
        String record = null;
        if (bridge != null) {
            try {
                record = bridge.nativeLatestCrashRecord();
            } catch (UnsatisfiedLinkError | RuntimeException ignored) {
                record = null;
            }
        }
        if (record == null || record.isEmpty()) {
            record = readNewestRecord(context);
        }
        if (record == null || record.isEmpty()) {
            return null;
        }
        String kind = field(record, "kind:");
        String doing = field(record, "doing:");
        String signal = field(record, "signal:");
        StringBuilder out = new StringBuilder("Crash record: ");
        out.append(kind != null ? kind : "recorded");
        if (signal != null) {
            out.append(", ").append(signal);
        }
        if (doing != null) {
            out.append(", while ").append(doing);
        }
        return out.toString();
    }

    /**
     * The full shareable export: startup trail,
     * previous-launch notes, and the newest crash record.
     */
    public static String exportText(Context context, RuntimeBridge bridge) {
        StringBuilder out = new StringBuilder();
        out.append("iOS Runtime diagnostics export\n\n");
        appendSection(out, "Startup trail", readFile(StartupTrail.file(context)));
        appendSection(out, "Previous launch notes",
                readFile(new File(dir(context), "previous.txt")));
        String record = null;
        if (bridge != null) {
            try {
                record = bridge.nativeLatestCrashRecord();
            } catch (UnsatisfiedLinkError | RuntimeException ignored) {
                record = null;
            }
        }
        if (record == null || record.isEmpty()) {
            record = readNewestRecord(context);
        }
        appendSection(out, "Latest crash record", record);
        return out.toString();
    }

    /** True when any crash evidence exists to share. */
    public static boolean hasEvidence(Context context) {
        File dir = dir(context);
        File[] files = dir.listFiles();
        if (files == null) {
            return false;
        }
        for (File file : files) {
            if (file.length() > 0) {
                return true;
            }
        }
        return false;
    }

    private static void appendSection(StringBuilder out, String title, String body) {
        out.append("== ").append(title).append(" ==\n");
        out.append(body != null && !body.isEmpty() ? body : "(none)\n");
        if (body != null && !body.endsWith("\n")) {
            out.append("\n");
        }
        out.append("\n");
    }

    private static String field(String record, String prefix) {
        for (String line : record.split("\n")) {
            String trimmed = line.trim();
            if (trimmed.startsWith(prefix)) {
                return trimmed.substring(prefix.length()).trim();
            }
        }
        return null;
    }

    private static String readNewestRecord(Context context) {
        File[] files = dir(context).listFiles((d, name) ->
                (name.startsWith("crash-") && name.endsWith(".txt"))
                        || name.equals("signal-record.txt"));
        if (files == null) {
            return null;
        }
        File newest = null;
        for (File file : files) {
            if (file.length() > 0
                    && (newest == null || file.lastModified() > newest.lastModified())) {
                newest = file;
            }
        }
        return newest != null ? readFile(newest) : null;
    }

    private static String readFile(File file) {
        if (file == null || !file.isFile()) {
            return null;
        }
        try {
            return new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8);
        } catch (IOException e) {
            return null;
        }
    }
}
