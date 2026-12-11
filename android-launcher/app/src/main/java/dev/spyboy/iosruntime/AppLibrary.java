package dev.spyboy.iosruntime;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Properties;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * The on-device app library. Each imported IPA lives in
 * filesDir/apps/<bundleId>/ with app.ipa, meta.properties
 * (name, version, bundleId, addedAt) and icon.png when the
 * IPA carries an app icon.
 */
public class AppLibrary {

    public static class Entry {
        public final String bundleId;
        public final String name;
        public final String version;
        public final long addedAt;
        public final File dir;

        Entry(String bundleId, String name, String version, long addedAt, File dir) {
            this.bundleId = bundleId;
            this.name = name;
            this.version = version;
            this.addedAt = addedAt;
            this.dir = dir;
        }

        public File ipaFile() {
            return new File(dir, "app.ipa");
        }

        public File iconFile() {
            return new File(dir, "icon.png");
        }

        /** The app's guest sandbox: Documents, Library, tmp. */
        public File sandboxDir() {
            return new File(dir, "sandbox");
        }

        /** Named snapshots of the sandbox state. */
        public File snapshotsDir() {
            return new File(dir, "snapshots");
        }

        public String subtitle() {
            if (version == null || version.isEmpty()) {
                return bundleId;
            }
            return "Version " + version + "  ·  " + bundleId;
        }

        /** True when the app's executable links Metal.framework. */
        public boolean usesMetal() {
            File flag = new File(dir, "metal.flag");
            try {
                if (flag.isFile()) {
                    return new String(Files.readAllBytes(flag.toPath()),
                            StandardCharsets.UTF_8).trim().equals("1");
                }
                boolean metal = ipaUsesMetal(Files.readAllBytes(ipaFile().toPath()));
                Files.write(flag.toPath(),
                        (metal ? "1" : "0").getBytes(StandardCharsets.UTF_8));
                return metal;
            } catch (IOException e) {
                return false;
            }
        }
    }

    /**
     * True when the IPA's main executable names Metal.framework in its
     * load commands (the install name string is in the Mach-O bytes).
     */
    public static boolean ipaUsesMetal(byte[] ipaBytes) {
        byte[] needle = "Metal.framework".getBytes(StandardCharsets.US_ASCII);
        try (ZipInputStream zip = new ZipInputStream(new ByteArrayInputStream(ipaBytes))) {
            ZipEntry entry;
            while ((entry = zip.getNextEntry()) != null) {
                String name = entry.getName();
                if (!name.startsWith("Payload/") || !name.contains(".app/")) {
                    continue;
                }
                String leaf = name.substring(name.lastIndexOf('/') + 1);
                // The main executable is the extensionless file named
                // after the .app bundle; frameworks and dylibs sit in
                // subdirectories or carry extensions.
                String appName = name.substring("Payload/".length(),
                        name.indexOf(".app/"));
                if (!leaf.equals(appName)) {
                    continue;
                }
                ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int read;
                while ((read = zip.read(chunk)) != -1) {
                    buffer.write(chunk, 0, read);
                }
                return contains(buffer.toByteArray(), needle);
            }
        } catch (IOException e) {
            return false;
        }
        return false;
    }

    /** File form of {@link #ipaUsesMetal(byte[])}: streams the zip from disk. */
    public static boolean ipaUsesMetal(File ipaFile) {
        try (InputStream in = new FileInputStream(ipaFile)) {
            return ipaUsesMetal(in);
        } catch (IOException e) {
            return false;
        }
    }

    private static boolean ipaUsesMetal(InputStream in) {
        byte[] needle = "Metal.framework".getBytes(StandardCharsets.US_ASCII);
        try (ZipInputStream zip = new ZipInputStream(in)) {
            ZipEntry entry;
            while ((entry = zip.getNextEntry()) != null) {
                String name = entry.getName();
                if (!name.startsWith("Payload/") || !name.contains(".app/")) {
                    continue;
                }
                String leaf = name.substring(name.lastIndexOf('/') + 1);
                String appName = name.substring("Payload/".length(),
                        name.indexOf(".app/"));
                if (!leaf.equals(appName)) {
                    continue;
                }
                ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int read;
                while ((read = zip.read(chunk)) != -1) {
                    buffer.write(chunk, 0, read);
                }
                return contains(buffer.toByteArray(), needle);
            }
        } catch (IOException e) {
            return false;
        }
        return false;
    }

    private static boolean contains(byte[] haystack, byte[] needle) {
        outer:
        for (int i = 0; i + needle.length <= haystack.length; i++) {
            for (int j = 0; j < needle.length; j++) {
                if (haystack[i + j] != needle[j]) {
                    continue outer;
                }
            }
            return true;
        }
        return false;
    }

    private final File root;

    public AppLibrary(Context context) {
        root = new File(context.getFilesDir(), "apps");
    }

    public List<Entry> list() {
        List<Entry> entries = new ArrayList<>();
        File[] dirs = root.listFiles();
        if (dirs == null) {
            return entries;
        }
        for (File dir : dirs) {
            if (!dir.isDirectory()) {
                continue;
            }
            Entry entry = readEntry(dir);
            if (entry != null && entry.ipaFile().isFile()) {
                entries.add(entry);
            }
        }
        entries.sort(Comparator.comparingLong((Entry e) -> e.addedAt).reversed());
        return entries;
    }

    public Entry find(String bundleId) {
        for (Entry entry : list()) {
            if (entry.bundleId.equals(bundleId)) {
                return entry;
            }
        }
        return null;
    }

    /**
     * Stores an IPA under its bundle id, replacing any earlier
     * import of the same app. Extracts the largest app icon
     * from the IPA when one is present.
     */
    public Entry add(byte[] ipaBytes, String name, String version, String bundleId)
            throws IOException {
        String safeId = bundleId.replaceAll("[^A-Za-z0-9._-]", "_");
        if (safeId.isEmpty()) {
            safeId = "app-" + System.currentTimeMillis();
        }
        File dir = new File(root, safeId);
        if (!dir.isDirectory() && !dir.mkdirs()) {
            throw new IOException("could not create " + dir);
        }
        Files.write(new File(dir, "app.ipa").toPath(), ipaBytes);
        return finishAdd(dir, name, version, bundleId,
                ipaUsesMetal(ipaBytes), extractIconBitmap(ipaBytes));
    }

    /**
     * File form of {@link #add(byte[], String, String, String)}:
     * copies the app-owned import file into the library
     * without holding the IPA in memory.
     */
    public Entry add(File ipaFile, String name, String version, String bundleId)
            throws IOException {
        String safeId = bundleId.replaceAll("[^A-Za-z0-9._-]", "_");
        if (safeId.isEmpty()) {
            safeId = "app-" + System.currentTimeMillis();
        }
        File dir = new File(root, safeId);
        if (!dir.isDirectory() && !dir.mkdirs()) {
            throw new IOException("could not create " + dir);
        }
        File stored = new File(dir, "app.ipa");
        try (InputStream in = new FileInputStream(ipaFile);
             FileOutputStream out = new FileOutputStream(stored)) {
            byte[] chunk = new byte[64 * 1024];
            int read;
            while ((read = in.read(chunk)) != -1) {
                out.write(chunk, 0, read);
            }
        }
        return finishAdd(dir, name, version, bundleId,
                ipaUsesMetal(ipaFile), extractIconBitmap(ipaFile));
    }

    private Entry finishAdd(File dir, String name, String version, String bundleId,
                            boolean usesMetal, Bitmap icon) throws IOException {
        Files.write(new File(dir, "metal.flag").toPath(),
                (usesMetal ? "1" : "0").getBytes(StandardCharsets.UTF_8));

        Properties meta = new Properties();
        meta.setProperty("bundleId", bundleId);
        meta.setProperty("name", name);
        meta.setProperty("version", version == null ? "" : version);
        meta.setProperty("addedAt", Long.toString(System.currentTimeMillis()));
        try (FileOutputStream out = new FileOutputStream(new File(dir, "meta.properties"))) {
            meta.store(out, null);
        }

        File iconFile = new File(dir, "icon.png");
        if (icon != null) {
            try (FileOutputStream out = new FileOutputStream(iconFile)) {
                icon.compress(Bitmap.CompressFormat.PNG, 100, out);
            }
        } else if (iconFile.exists()) {
            //noinspection ResultOfMethodCallIgnored
            iconFile.delete();
        }
        return readEntry(dir);
    }

    public byte[] readIpa(Entry entry) throws IOException {
        return Files.readAllBytes(entry.ipaFile().toPath());
    }

    public void remove(Entry entry) {
        deleteRecursively(entry.dir);
    }

    private Entry readEntry(File dir) {
        File metaFile = new File(dir, "meta.properties");
        if (!metaFile.isFile()) {
            return null;
        }
        Properties meta = new Properties();
        try (InputStream in = new FileInputStream(metaFile)) {
            meta.load(in);
        } catch (IOException e) {
            return null;
        }
        long addedAt = 0;
        try {
            addedAt = Long.parseLong(meta.getProperty("addedAt", "0"));
        } catch (NumberFormatException ignored) {
        }
        return new Entry(
                meta.getProperty("bundleId", dir.getName()),
                meta.getProperty("name", dir.getName()),
                meta.getProperty("version", ""),
                addedAt,
                dir);
    }

    /**
     * Finds the largest PNG whose name looks like an app icon
     * inside Payload/*.app/. Returns null when the IPA has no
     * icon (the UI draws a letter tile instead). Public so the
     * install tile can show the icon before the install ends.
     */
    /** File form of {@link #extractIconBitmap(byte[])}. */
    public static Bitmap extractIconBitmap(File ipaFile) {
        try (InputStream in = new FileInputStream(ipaFile)) {
            return extractIconBitmap(in);
        } catch (IOException e) {
            return null;
        }
    }

    public static Bitmap extractIconBitmap(byte[] ipaBytes) {
        return extractIconBitmap(new ByteArrayInputStream(ipaBytes));
    }

    private static Bitmap extractIconBitmap(InputStream in) {
        byte[] best = null;
        try (ZipInputStream zip = new ZipInputStream(in)) {
            ZipEntry entry;
            while ((entry = zip.getNextEntry()) != null) {
                String name = entry.getName();
                if (!name.startsWith("Payload/") || !name.contains(".app/")
                        || !name.toLowerCase().endsWith(".png")) {
                    continue;
                }
                String fileName = name.substring(name.lastIndexOf('/') + 1).toLowerCase();
                if (!fileName.contains("icon")) {
                    continue;
                }
                ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int read;
                while ((read = zip.read(chunk)) != -1) {
                    buffer.write(chunk, 0, read);
                }
                byte[] data = buffer.toByteArray();
                if (best == null || data.length > best.length) {
                    best = data;
                }
            }
        } catch (IOException ignored) {
            return null;
        }
        if (best == null) {
            return null;
        }
        return BitmapFactory.decodeByteArray(best, 0, best.length);
    }

    private void deleteRecursively(File file) {
        if (file.isDirectory()) {
            File[] children = file.listFiles();
            if (children != null) {
                for (File child : children) {
                    deleteRecursively(child);
                }
            }
        }
        //noinspection ResultOfMethodCallIgnored
        file.delete();
    }
}
