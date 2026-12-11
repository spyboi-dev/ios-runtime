package dev.spyboy.iosruntime;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.annotation.Config;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 34)
public class IpaImportTest {

    @Test
    public void copyToFileWritesStreamBytesAndReportsProgress() throws Exception {
        byte[] data = new byte[200_000];
        new Random(42).nextBytes(data);
        File dest = new File(Files.createTempDirectory("ipa-import").toFile(),
                "imports/import-1.ipa");
        List<Float> progress = new ArrayList<>();
        long written = IpaImport.copyToFile(
                new ByteArrayInputStream(data), dest, data.length, progress::add);
        assertEquals(data.length, written);
        assertArrayEquals(data, Files.readAllBytes(dest.toPath()));
        assertFalse(progress.isEmpty());
        assertEquals(1f, progress.get(progress.size() - 1), 0.001f);
    }

    @Test
    public void copyToFileRejectsEmptyAndDeletesPartial() throws Exception {
        File dest = new File(Files.createTempDirectory("ipa-import").toFile(),
                "empty.ipa");
        try {
            IpaImport.copyToFile(new ByteArrayInputStream(new byte[0]), dest, 0, null);
            fail("empty stream must fail");
        } catch (IOException expected) {
            assertTrue(expected.getMessage().contains("empty"));
        }
        assertFalse(dest.exists());

        InputStream broken = new InputStream() {
            private int sent;

            @Override
            public int read() throws IOException {
                throw new IOException("provider died");
            }

            @Override
            public int read(byte[] b, int off, int len) throws IOException {
                if (sent == 0) {
                    sent = 1;
                    b[off] = 1;
                    return 1;
                }
                throw new IOException("provider died");
            }
        };
        try {
            IpaImport.copyToFile(broken, dest, 100, null);
            fail("broken stream must fail");
        } catch (IOException expected) {
            assertEquals("provider died", expected.getMessage());
        }
        assertFalse(dest.exists());
    }

    @Test
    public void loadErrorMessagePrefersTypedReason() {
        assertEquals(
                "the app executable is FairPlay-encrypted (cryptid 1); "
                        + "only a decrypted copy of this app can run",
                IpaImport.loadErrorMessage(
                        "the app executable is FairPlay-encrypted (cryptid 1); "
                                + "only a decrypted copy of this app can run", -9));
        assertEquals("This file is not an IPA (it is not a zip archive). "
                        + "Pick the .ipa file itself.",
                IpaImport.loadErrorMessage(
                        "This file is not an IPA (it is not a zip archive). "
                                + "Pick the .ipa file itself.", -9));
        assertEquals("The runtime returned code -9.",
                IpaImport.loadErrorMessage("", -9));
        assertEquals("The runtime returned code -9.",
                IpaImport.loadErrorMessage(null, -9));
        assertEquals("The runtime returned code -9.",
                IpaImport.loadErrorMessage("   ", -9));
    }
}
