package dev.spyboy.iosruntime;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.annotation.Config;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 34)
public class AppLibraryMetalTest {

    private static byte[] ipa(String entryName, String body) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (ZipOutputStream zip = new ZipOutputStream(bytes)) {
            zip.putNextEntry(new ZipEntry(entryName));
            zip.write(body.getBytes(StandardCharsets.US_ASCII));
            zip.closeEntry();
        }
        return bytes.toByteArray();
    }

    @Test
    public void detectsMetalInMainExecutable() throws IOException {
        byte[] ipa = ipa("Payload/Game.app/Game",
                "..../System/Library/Frameworks/Metal.framework/Metal....");
        assertTrue(AppLibrary.ipaUsesMetal(ipa));
    }

    @Test
    public void noMetalNoFlag() throws IOException {
        byte[] ipa = ipa("Payload/Notes.app/Notes",
                "..../System/Library/Frameworks/UIKit.framework/UIKit....");
        assertFalse(AppLibrary.ipaUsesMetal(ipa));
    }

    @Test
    public void metalInFrameworkBinaryDoesNotCount() throws IOException {
        // Only the main executable's load commands decide; a bundled
        // framework mentioning Metal is not the app linking it.
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (ZipOutputStream zip = new ZipOutputStream(bytes)) {
            zip.putNextEntry(new ZipEntry("Payload/App.app/App"));
            zip.write("plain".getBytes(StandardCharsets.US_ASCII));
            zip.closeEntry();
            zip.putNextEntry(new ZipEntry(
                    "Payload/App.app/Frameworks/Foo.framework/Foo"));
            zip.write("Metal.framework".getBytes(StandardCharsets.US_ASCII));
            zip.closeEntry();
        }
        assertFalse(AppLibrary.ipaUsesMetal(bytes.toByteArray()));
    }

    @Test
    public void garbageBytesAreNotMetal() {
        assertFalse(AppLibrary.ipaUsesMetal(new byte[]{1, 2, 3}));
        assertFalse(AppLibrary.ipaUsesMetal(new byte[0]));
    }
}
