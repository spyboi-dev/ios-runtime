package dev.spyboy.iosruntime;

import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.graphics.Shader;

import java.util.Locale;

/**
 * Draws home-screen icons the way the silike launcher does:
 * a superellipse (squircle) outline, generated letter tiles
 * for apps without an icon, a blue arrow-into-tray Install
 * icon, and a progress pie over a blank tile while an IPA
 * installs. All drawing is our own code.
 */
final class IconFactory {
    private IconFactory() {
    }

    /** Superellipse outline, exponent 5, as a path in a size x size box. */
    static Path squirclePath(float size) {
        Path path = new Path();
        float r = size / 2f;
        int steps = 72;
        for (int n = 0; n <= steps; n++) {
            double angle = 2 * Math.PI * n / steps;
            double c = Math.cos(angle);
            double s = Math.sin(angle);
            float x = r + r * (float) (Math.signum(c) * Math.pow(Math.abs(c), 0.4));
            float y = r + r * (float) (Math.signum(s) * Math.pow(Math.abs(s), 0.4));
            if (n == 0) {
                path.moveTo(x, y);
            } else {
                path.lineTo(x, y);
            }
        }
        path.close();
        return path;
    }

    /** Clips a source bitmap into the squircle outline. */
    static Bitmap squircle(Bitmap source, int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
        canvas.drawBitmap(source, null, new RectF(0, 0, size, size), paint);
        return out;
    }

    /** First letter of the name on a gradient whose hue comes from the id. */
    static Bitmap generatedIcon(String id, String name, int size) {
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        canvas.clipPath(squirclePath(size));
        float hue = Math.floorMod(id.hashCode(), 360);
        Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        fill.setShader(new LinearGradient(0, 0, 0, size,
                hsv(hue, 0.55f, 0.95f), hsv((hue + 20) % 360, 0.8f, 0.7f),
                Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, fill);
        Paint letter = new Paint(Paint.ANTI_ALIAS_FLAG);
        letter.setColor(Color.WHITE);
        letter.setTextSize(size * 0.5f);
        letter.setTextAlign(Paint.Align.CENTER);
        letter.setFakeBoldText(true);
        String text = name == null || name.isEmpty()
                ? "?" : name.substring(0, 1).toUpperCase(Locale.ROOT);
        Paint.FontMetrics metrics = letter.getFontMetrics();
        canvas.drawText(text, size / 2f,
                size / 2f - (metrics.ascent + metrics.descent) / 2f + size * 0.02f, letter);
        return bitmap;
    }

    /** The Install icon: white arrow into a tray on a blue gradient. */
    static Bitmap installIcon(int size) {
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        canvas.clipPath(squirclePath(size));
        Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        fill.setShader(new LinearGradient(0, 0, 0, size,
                0xFF5AB0FF, 0xFF1A6CF0, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, fill);
        float s = size / 60f;
        Paint stroke = new Paint(Paint.ANTI_ALIAS_FLAG);
        stroke.setStyle(Paint.Style.STROKE);
        stroke.setColor(Color.WHITE);
        stroke.setStrokeWidth(4.2f * s);
        stroke.setStrokeCap(Paint.Cap.ROUND);
        stroke.setStrokeJoin(Paint.Join.ROUND);
        Path arrow = new Path();
        arrow.moveTo(30 * s, 14 * s);
        arrow.lineTo(30 * s, 35 * s);
        arrow.moveTo(21 * s, 27 * s);
        arrow.lineTo(30 * s, 36 * s);
        arrow.lineTo(39 * s, 27 * s);
        canvas.drawPath(arrow, stroke);
        Path tray = new Path();
        tray.moveTo(15 * s, 34 * s);
        tray.lineTo(15 * s, 42 * s);
        tray.quadTo(15 * s, 46 * s, 19 * s, 46 * s);
        tray.lineTo(41 * s, 46 * s);
        tray.quadTo(45 * s, 46 * s, 45 * s, 42 * s);
        tray.lineTo(45 * s, 34 * s);
        canvas.drawPath(tray, stroke);
        return bitmap;
    }

    /** The Settings icon: a gear on a gray gradient. */
    static Bitmap settingsIcon(int size) {
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        canvas.clipPath(squirclePath(size));
        Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        fill.setShader(new LinearGradient(0, 0, 0, size,
                0xFF8E8E93, 0xFF636366, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, fill);
        float c = size / 2f;
        Paint gear = new Paint(Paint.ANTI_ALIAS_FLAG);
        gear.setColor(0xFFD1D1D6);
        float outer = size * 0.30f;
        float tooth = size * 0.075f;
        for (int i = 0; i < 8; i++) {
            double angle = Math.PI * i / 4;
            float x = c + (float) Math.cos(angle) * outer;
            float y = c + (float) Math.sin(angle) * outer;
            canvas.drawCircle(x, y, tooth, gear);
        }
        canvas.drawCircle(c, c, outer, gear);
        Paint hole = new Paint(Paint.ANTI_ALIAS_FLAG);
        hole.setColor(0xFF636366);
        canvas.drawCircle(c, c, size * 0.13f, hole);
        return bitmap;
    }

    /**
     * An app being installed: a blank tile (or the app's own
     * icon once known) dimmed, with a pie that uncovers it
     * clockwise from the top as the install goes on.
     */
    static Bitmap installingIcon(Bitmap appIcon, float progress, int size) {
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        canvas.clipPath(squirclePath(size));
        if (appIcon != null) {
            Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
            canvas.drawBitmap(appIcon, null, new RectF(0, 0, size, size), paint);
        } else {
            Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
            fill.setShader(new LinearGradient(0, 0, 0, size,
                    0xFFF2F2F7, 0xFFD8D8DE, Shader.TileMode.CLAMP));
            canvas.drawRect(0, 0, size, size, fill);
        }
        // Dim the not-yet-installed part: a dark pie covering
        // the remaining fraction, shrinking clockwise.
        float remaining = 1f - Math.max(0f, Math.min(1f, progress));
        if (remaining > 0f) {
            Paint dim = new Paint(Paint.ANTI_ALIAS_FLAG);
            dim.setColor(0x66000000);
            float inset = -size * 0.1f;
            RectF pie = new RectF(inset, inset, size - inset, size - inset);
            canvas.drawArc(pie, -90f + 360f * (1f - remaining), 360f * remaining, true, dim);
        }
        return bitmap;
    }

    /** Remove badge shown in edit mode: a gray circle with a minus. */
    static Bitmap removeBadge(int size) {
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        Paint circle = new Paint(Paint.ANTI_ALIAS_FLAG);
        circle.setColor(0xF0D1D1D6);
        canvas.drawCircle(size / 2f, size / 2f, size / 2f, circle);
        Paint minus = new Paint(Paint.ANTI_ALIAS_FLAG);
        minus.setColor(0xFF3A3A3C);
        minus.setStrokeWidth(size * 0.11f);
        minus.setStrokeCap(Paint.Cap.ROUND);
        canvas.drawLine(size * 0.28f, size / 2f, size * 0.72f, size / 2f, minus);
        return bitmap;
    }

    static int hsv(float h, float s, float v) {
        float[] hsv = {h, s, v};
        return Color.HSVToColor(hsv);
    }
}
