package dev.spyboy.iosruntime;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.SharedPreferences;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/**
 * GPU capability check for Metal apps, run before the user needs it.
 *
 * The native bridge answers {@link #nativeGpuCapability()} with one compact
 * line: {@code device=<name>;vulkan=<major.minor>;d32=<0|1>;verdict=<ready|limited>}.
 * The verdict field is optional; without it the verdict derives from the
 * Vulkan version and D32 depth support. The native side answers from the
 * Vulkan capability report (ready when a depth format is selected, limited
 * otherwise); when the library is absent, as in unit tests, the verdict is
 * UNKNOWN and the launcher keeps working.
 *
 * Results cache in SharedPreferences so the home screen paints instantly;
 * {@link #run(Context, boolean)} with {@code force} re-queries the GPU.
 */
public final class GpuCheck {

    public enum Verdict {READY, LIMITED, UNKNOWN}

    public static final class Result {
        public final Verdict verdict;
        public final String deviceName;
        public final String vulkanVersion;
        public final boolean d32Depth;
        public final String raw;

        Result(Verdict verdict, String deviceName, String vulkanVersion,
               boolean d32Depth, String raw) {
            this.verdict = verdict;
            this.deviceName = deviceName;
            this.vulkanVersion = vulkanVersion;
            this.d32Depth = d32Depth;
            this.raw = raw;
        }

        /** The one line the home screen shows. */
        public String verdictLine() {
            switch (verdict) {
                case READY:
                    return "GPU ready for Metal apps";
                case LIMITED:
                    return "GPU limited: Metal apps use CPU rendering";
                default:
                    return "GPU check unavailable";
            }
        }
    }

    private static final String PREFS = "gpu_check";
    private static final String KEY_RAW = "raw";
    private static final String KEY_AT = "at";

    private static final boolean LIBRARY_LOADED = loadLibrary();

    private GpuCheck() {
    }

    private static boolean loadLibrary() {
        try {
            System.loadLibrary("android_bridge");
            return true;
        } catch (UnsatisfiedLinkError | SecurityException e) {
            return false;
        }
    }

    /** JNI: Java_dev_spyboy_iosruntime_GpuCheck_nativeGpuCapability. */
    public static native String nativeGpuCapability();

    /** Parses the native capability line. Pure; never throws. */
    public static Result parse(String raw) {
        if (raw == null || raw.trim().isEmpty()) {
            return new Result(Verdict.UNKNOWN, "", "", false, raw == null ? "" : raw);
        }
        String device = "";
        String vulkan = "";
        boolean d32 = false;
        String verdictField = "";
        for (String part : raw.split(";")) {
            int eq = part.indexOf('=');
            if (eq < 0) {
                continue;
            }
            String key = part.substring(0, eq).trim();
            String value = part.substring(eq + 1).trim();
            switch (key) {
                case "device":
                    device = value;
                    break;
                case "vulkan":
                    vulkan = value;
                    break;
                case "d32":
                    d32 = value.equals("1") || value.equalsIgnoreCase("true");
                    break;
                case "verdict":
                    verdictField = value;
                    break;
                default:
                    break;
            }
        }
        Verdict verdict;
        if (verdictField.equalsIgnoreCase("ready")) {
            verdict = Verdict.READY;
        } else if (verdictField.equalsIgnoreCase("limited")) {
            verdict = Verdict.LIMITED;
        } else if (vulkan.isEmpty() || vulkan.equalsIgnoreCase("none")) {
            verdict = Verdict.UNKNOWN;
        } else {
            verdict = d32 ? Verdict.READY : Verdict.LIMITED;
        }
        return new Result(verdict, device, vulkan, d32, raw);
    }

    /** Calls the native query; null when the native side is unavailable. */
    static String callNative() {
        if (!LIBRARY_LOADED) {
            return null;
        }
        try {
            return nativeGpuCapability();
        } catch (UnsatisfiedLinkError | RuntimeException e) {
            return null;
        }
    }

    /** The cached result, or null when the check has never run. */
    public static Result cached(Context context) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        if (!prefs.contains(KEY_RAW)) {
            return null;
        }
        return parse(prefs.getString(KEY_RAW, ""));
    }

    /**
     * Returns the GPU verdict, querying the native bridge and caching the
     * answer. With {@code force} false a cached answer is returned as-is.
     * The query runs in the sacrificial {@code :gpucheck} process so a
     * driver fault cannot kill the launcher; in safe mode the query is
     * skipped entirely. Safe to call off the main thread.
     */
    public static Result run(Context context, boolean force) {
        if (StartupTrail.safeMode(context)) {
            Result hit = cached(context);
            return hit != null ? hit : parse(null);
        }
        if (!force) {
            Result hit = cached(context);
            if (hit != null) {
                return hit;
            }
        }
        String raw = queryIsolated(context);
        if (raw == null) {
            // The query process died or timed out: verdict
            // unknown, and not cached, so the next launch
            // retries instead of pinning a failure.
            return parse(null);
        }
        Result result = parse(raw);
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putString(KEY_RAW, result.raw)
                .putLong(KEY_AT, System.currentTimeMillis())
                .apply();
        return result;
    }

    /**
     * Runs the native query in the {@code :gpucheck} process.
     * Returns the raw capability line ("" when the service is
     * unavailable or the native side has no answer), or null
     * when the query process died or timed out.
     */
    static String queryIsolated(Context context) {
        CountDownLatch done = new CountDownLatch(1);
        AtomicReference<String> answer = new AtomicReference<>(null);
        // Replies land on a dedicated thread so the wait works
        // from any calling thread, main included.
        android.os.HandlerThread replyThread = new android.os.HandlerThread("gpucheck-reply");
        replyThread.start();
        Messenger replyTo = new Messenger(new Handler(replyThread.getLooper()) {
            @Override
            public void handleMessage(Message msg) {
                if (msg.what == GpuCheckService.MSG_RESULT) {
                    Bundle data = msg.getData();
                    answer.set(data == null ? "" : data.getString(GpuCheckService.KEY_RAW, ""));
                    done.countDown();
                }
            }
        });
        ServiceConnection connection = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder service) {
                if (service == null) {
                    // No binder to query: same verdict as a
                    // missing native library.
                    answer.set("");
                    done.countDown();
                    return;
                }
                Message query = Message.obtain(null, GpuCheckService.MSG_QUERY);
                query.replyTo = replyTo;
                try {
                    new Messenger(service).send(query);
                } catch (RemoteException | RuntimeException e) {
                    done.countDown();
                }
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {
                done.countDown();
            }

            @Override
            public void onBindingDied(ComponentName name) {
                done.countDown();
            }

            @Override
            public void onNullBinding(ComponentName name) {
                answer.set("");
                done.countDown();
            }
        };
        Intent intent = new Intent(context, GpuCheckService.class);
        boolean bound;
        try {
            bound = context.bindService(intent, connection, Context.BIND_AUTO_CREATE);
        } catch (RuntimeException e) {
            return "";
        }
        if (!bound) {
            // Service unavailable (unit tests, manifest
            // problems): cache UNKNOWN like a missing library.
            replyThread.quitSafely();
            return "";
        }
        try {
            if (!done.await(10, TimeUnit.SECONDS)) {
                return null;
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return null;
        } finally {
            replyThread.quitSafely();
            try {
                context.unbindService(connection);
            } catch (RuntimeException ignored) {
                // Already unbound after a disconnect.
            }
        }
        return answer.get();
    }
}
