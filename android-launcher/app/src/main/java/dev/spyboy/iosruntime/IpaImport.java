package dev.spyboy.iosruntime;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * IPA import plumbing: a picked document is copied into an
 * app-owned file first, and the native side only ever
 * receives that file's path. Content URIs (Downloads
 * provider {@code msf:} ids included) never reach a
 * path-expecting native call, and the copy streams instead
 * of holding the whole IPA in memory.
 */
public final class IpaImport {

    /** Copy progress: fraction in [0, 1], or -1 when unknown. */
    public interface Progress {
        void onFraction(float fraction);
    }

    private IpaImport() {
    }

    /**
     * Streams {@code in} into {@code dest} (created or
     * truncated), reporting progress against {@code total}
     * when positive. Returns the byte count written. On
     * failure the partial file is deleted.
     */
    public static long copyToFile(InputStream in, File dest, long total,
                                  Progress progress) throws IOException {
        File parent = dest.getParentFile();
        if (parent != null && !parent.isDirectory() && !parent.mkdirs()) {
            throw new IOException("could not create " + parent);
        }
        long done = 0;
        boolean complete = false;
        try (OutputStream out = new FileOutputStream(dest)) {
            byte[] chunk = new byte[64 * 1024];
            int read;
            while ((read = in.read(chunk)) != -1) {
                out.write(chunk, 0, read);
                done += read;
                if (progress != null) {
                    progress.onFraction(total > 0
                            ? Math.min(1f, done / (float) total)
                            : -1f);
                }
            }
            complete = true;
        } finally {
            if (!complete) {
                //noinspection ResultOfMethodCallIgnored
                dest.delete();
            }
        }
        if (done == 0) {
            //noinspection ResultOfMethodCallIgnored
            dest.delete();
            throw new IOException("the picked file is empty");
        }
        return done;
    }

    /**
     * The failure dialog's message for a native load result:
     * the typed reason from the runtime when it has one,
     * else the bare code as a last resort.
     */
    public static String loadErrorMessage(String nativeReason, int code) {
        if (nativeReason != null && !nativeReason.trim().isEmpty()) {
            return nativeReason.trim();
        }
        return "The runtime returned code " + code + ".";
    }
}
