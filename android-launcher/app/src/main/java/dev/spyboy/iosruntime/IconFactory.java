package dev.spyboy.iosruntime;

import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RadialGradient;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.Typeface;

/**
 * Draws home-screen icons: squircle-clipped app icons, a
 * letter-on-gradient fallback, the blue Install icon, the
 * Settings gear, the installing placeholder with its
 * progress pie, and the edit-mode remove badge.
 *
 * Generated icons draw from a curated palette of gradient
 * pairs (system-color family) so no app lands on a muddy
 * hue, and every icon gets the same finish: a soft top
 * sheen and a hairline inner edge, the layered look of an
 * iOS app icon.
 */
final class IconFactory {
    private IconFactory() {
    }

    /** Curated gradient pairs, top-left to bottom-right. */
    private static final int[][] PALETTE = {
            {0xFF4DA3FF, 0xFF0A6CFF}, // blue
            {0xFFBF5AF2, 0xFF7D3FE0}, // purple
            {0xFFFF6482, 0xFFE8325C}, // pink
            {0xFFFF9F0A, 0xFFF17018}, // orange
            {0xFF30D158, 0xFF1FA344}, // green
            {0xFF64D2FF, 0xFF0E7CC4}, // sky
            {0xFFFFD60A, 0xFFF2A007}, // yellow
            {0xFF5E5CE6, 0xFF3634B8}, // indigo
            {0xFF40C8E0, 0xFF0E8FA8}, // teal
            {0xFFFF6961, 0xFFD92B2B}, // red
            {0xFFAC8E68, 0xFF7A5C33}, // brown
            {0xFF98989F, 0xFF5A5A5E}, // gray
    };

    /** Superellipse (exponent 5) path: the iOS icon outline. */
    static Path squirclePath(float size) {
        Path path = new Path();
        float c = size / 2f;
        int steps = 72;
        for (int i = 0; i <= steps; i++) {
            double t = 2 * Math.PI * i / steps;
            double cos = Math.cos(t);
            double sin = Math.sin(t);
            float x = c + c * (float) (Math.signum(cos) * Math.pow(Math.abs(cos), 0.4));
            float y = c + c * (float) (Math.signum(sin) * Math.pow(Math.abs(sin), 0.4));
            if (i == 0) {
                path.moveTo(x, y);
            } else {
                path.lineTo(x, y);
            }
        }
        path.close();
        return path;
    }

    /** Top sheen + inner edge: the shared icon finish. */
    private static void finish(Canvas canvas, int size) {
        Path clip = squirclePath(size);
        canvas.save();
        canvas.clipPath(clip);
        Paint sheen = new Paint(Paint.ANTI_ALIAS_FLAG);
        sheen.setShader(new LinearGradient(0, 0, 0, size * 0.55f,
                0x26FFFFFF, 0x00FFFFFF, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size * 0.55f, sheen);
        canvas.restore();

        Paint edge = new Paint(Paint.ANTI_ALIAS_FLAG);
        edge.setStyle(Paint.Style.STROKE);
        edge.setStrokeWidth(Math.max(1f, size * 0.008f));
        edge.setColor(0x2EFFFFFF);
        canvas.drawPath(clip, edge);
    }

    /** Clips a source bitmap into the squircle at the given size. */
    static Bitmap squircle(Bitmap source, int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
        float scale = Math.max(size / (float) source.getWidth(),
                size / (float) source.getHeight());
        float w = source.getWidth() * scale;
        float h = source.getHeight() * scale;
        canvas.drawBitmap(source, null,
                new RectF((size - w) / 2f, (size - h) / 2f,
                        (size + w) / 2f, (size + h) / 2f), paint);
        finish(canvas, size);
        return out;
    }

    /** First letter on a curated gradient: the fallback for iconless apps. */
    static Bitmap generatedIcon(String id, String name, int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        int[] pair = PALETTE[Math.floorMod(id.hashCode(), PALETTE.length)];
        Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
        bg.setShader(new LinearGradient(0, 0, size, size,
                pair[0], pair[1], Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, bg);

        String letter = "?";
        if (name != null && !name.trim().isEmpty()) {
            letter = name.trim().substring(0, 1).toUpperCase();
        }
        Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);
        text.setColor(0xFFFFFFFF);
        text.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        text.setFakeBoldText(true);
        text.setTextAlign(Paint.Align.CENTER);
        text.setTextSize(size * 0.48f);
        text.setShadowLayer(size * 0.02f, 0, size * 0.012f, 0x33000000);
        // Optical centering from the font's own metrics.
        Paint.FontMetrics metrics = text.getFontMetrics();
        float baseline = size / 2f - (metrics.ascent + metrics.descent) / 2f;
        canvas.drawText(letter, size / 2f, baseline, text);
        finish(canvas, size);
        return out;
    }

    /** White arrow-into-tray on the accent blue. */
    static Bitmap installIcon(int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
        bg.setShader(new LinearGradient(0, 0, size * 0.4f, size,
                Design.ACCENT_LIGHT, Design.ACCENT, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, bg);

        float s = size / 60f;
        Paint glyph = new Paint(Paint.ANTI_ALIAS_FLAG);
        glyph.setColor(0xFFFFFFFF);
        glyph.setStyle(Paint.Style.STROKE);
        glyph.setStrokeWidth(4.6f * s);
        glyph.setStrokeCap(Paint.Cap.ROUND);
        glyph.setStrokeJoin(Paint.Join.ROUND);
        Path arrow = new Path();
        arrow.moveTo(30 * s, 13 * s);
        arrow.lineTo(30 * s, 35 * s);
        arrow.moveTo(20.5f * s, 26.5f * s);
        arrow.lineTo(30 * s, 36 * s);
        arrow.lineTo(39.5f * s, 26.5f * s);
        canvas.drawPath(arrow, glyph);
        Path tray = new Path();
        tray.moveTo(14 * s, 33 * s);
        tray.lineTo(14 * s, 41 * s);
        tray.quadTo(14 * s, 46 * s, 19 * s, 46 * s);
        tray.lineTo(41 * s, 46 * s);
        tray.quadTo(46 * s, 46 * s, 46 * s, 41 * s);
        tray.lineTo(46 * s, 33 * s);
        canvas.drawPath(tray, glyph);
        finish(canvas, size);
        return out;
    }

    /** Gray gear: the Settings / About icon. */
    static Bitmap settingsIcon(int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
        bg.setShader(new LinearGradient(0, 0, size * 0.4f, size,
                0xFF9A9AA0, 0xFF636366, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, bg);

        float c = size / 2f;
        Paint gear = new Paint(Paint.ANTI_ALIAS_FLAG);
        gear.setColor(0xFFD1D1D6);
        // Eight rounded teeth, then the disc and the hub hole.
        float toothW = size * 0.13f;
        float toothH = size * 0.20f;
        for (int i = 0; i < 8; i++) {
            canvas.save();
            canvas.rotate(i * 45f, c, c);
            canvas.drawRoundRect(new RectF(c - toothW / 2f, c - size * 0.375f,
                    c + toothW / 2f, c - size * 0.375f + toothH),
                    toothW * 0.35f, toothW * 0.35f, gear);
            canvas.restore();
        }
        canvas.drawCircle(c, c, size * 0.29f, gear);
        Paint hole = new Paint(Paint.ANTI_ALIAS_FLAG);
        hole.setColor(0xFF636366);
        canvas.drawCircle(c, c, size * 0.125f, hole);
        finish(canvas, size);
        return out;
    }

    /**
     * The launcher's own icon: a phone outline with a play
     * triangle on the aurora gradient. Matches the adaptive
     * icon vector so in-app and launcher marks agree.
     */
    static Bitmap appIcon(int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
        bg.setShader(new LinearGradient(0, 0, size, size,
                Design.AURORA, Design.AURORA_POS, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, bg);
        // Soft glows, echoing the wallpaper.
        Paint glow = new Paint(Paint.ANTI_ALIAS_FLAG);
        glow.setShader(new RadialGradient(size * 0.85f, size * 0.2f, size * 0.75f,
                0x59FF6FA8, 0x00FF6FA8, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, glow);
        glow.setShader(new RadialGradient(size * 0.1f, size * 0.9f, size * 0.7f,
                0x4DFFC857, 0x00FFC857, Shader.TileMode.CLAMP));
        canvas.drawRect(0, 0, size, size, glow);

        float s = size / 108f;
        // Phone body: translucent glass fill, white outline.
        RectF phone = new RectF(38 * s, 20 * s, 70 * s, 88 * s);
        Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        fill.setColor(0x1FFFFFFF);
        canvas.drawRoundRect(phone, 8 * s, 8 * s, fill);
        Paint outline = new Paint(Paint.ANTI_ALIAS_FLAG);
        outline.setStyle(Paint.Style.STROKE);
        outline.setStrokeWidth(5.5f * s);
        outline.setColor(0xFFFFFFFF);
        canvas.drawRoundRect(phone, 8 * s, 8 * s, outline);
        // Play triangle, optically centered in the phone.
        Path play = new Path();
        play.moveTo(49.5f * s, 44 * s);
        play.lineTo(49.5f * s, 66 * s);
        play.lineTo(65 * s, 55 * s);
        play.close();
        Paint playPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        playPaint.setColor(0xFFFFFFFF);
        canvas.drawPath(play, playPaint);
        finish(canvas, size);
        return out;
    }

    /**
     * Installing placeholder: the app icon (or a blank tile)
     * under a dark pie that shrinks as progress advances.
     */
    static Bitmap installingIcon(Bitmap appIcon, float progress, int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        canvas.clipPath(squirclePath(size));
        if (appIcon != null) {
            Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
            canvas.drawBitmap(appIcon, null, new RectF(0, 0, size, size), paint);
        } else {
            Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
            bg.setShader(new LinearGradient(0, 0, 0, size,
                    0xFFF2F2F7, 0xFFD8D8DE, Shader.TileMode.CLAMP));
            canvas.drawRect(0, 0, size, size, bg);
        }
        float remaining = 1f - Math.max(0f, Math.min(1f, progress));
        if (remaining > 0f) {
            Paint dim = new Paint(Paint.ANTI_ALIAS_FLAG);
            dim.setColor(0x66000000);
            float sweep = remaining * 360f;
            canvas.drawArc(new RectF(0, 0, size, size), -90f, sweep, true, dim);
        }
        finish(canvas, size);
        return out;
    }

    /** Edit-mode remove badge: light disc, dark minus. */
    static Bitmap removeBadge(int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        float c = size / 2f;
        Paint shadow = new Paint(Paint.ANTI_ALIAS_FLAG);
        shadow.setColor(0x40000000);
        canvas.drawCircle(c, c + size * 0.03f, c * 0.94f, shadow);
        Paint disc = new Paint(Paint.ANTI_ALIAS_FLAG);
        disc.setColor(0xF2E9E9EE);
        canvas.drawCircle(c, c, c * 0.94f, disc);
        Paint ring = new Paint(Paint.ANTI_ALIAS_FLAG);
        ring.setStyle(Paint.Style.STROKE);
        ring.setStrokeWidth(Math.max(1f, size * 0.03f));
        ring.setColor(0x33000000);
        canvas.drawCircle(c, c, c * 0.94f, ring);
        Paint minus = new Paint(Paint.ANTI_ALIAS_FLAG);
        minus.setColor(0xFF3A3A3C);
        minus.setStrokeWidth(size * 0.10f);
        minus.setStrokeCap(Paint.Cap.ROUND);
        canvas.drawLine(size * 0.30f, c, size * 0.70f, c, minus);
        return out;
    }

    /** Edit-mode snapshot badge: light disc, clock hands. */
    static Bitmap snapshotBadge(int size) {
        Bitmap out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(out);
        float c = size / 2f;
        Paint shadow = new Paint(Paint.ANTI_ALIAS_FLAG);
        shadow.setColor(0x40000000);
        canvas.drawCircle(c, c + size * 0.03f, c * 0.94f, shadow);
        Paint disc = new Paint(Paint.ANTI_ALIAS_FLAG);
        disc.setColor(0xF2E9E9EE);
        canvas.drawCircle(c, c, c * 0.94f, disc);
        Paint ring = new Paint(Paint.ANTI_ALIAS_FLAG);
        ring.setStyle(Paint.Style.STROKE);
        ring.setStrokeWidth(Math.max(1f, size * 0.03f));
        ring.setColor(0x33000000);
        canvas.drawCircle(c, c, c * 0.94f, ring);
        Paint hands = new Paint(Paint.ANTI_ALIAS_FLAG);
        hands.setColor(0xFF3A3A3C);
        hands.setStrokeWidth(size * 0.08f);
        hands.setStrokeCap(Paint.Cap.ROUND);
        canvas.drawLine(c, c, c, size * 0.30f, hands);
        canvas.drawLine(c, c, size * 0.66f, c, hands);
        return out;
    }
}
