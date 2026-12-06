package dev.spyboy.iosruntime;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.provider.Settings;
import android.view.MotionEvent;
import android.view.View;
import android.view.animation.DecelerateInterpolator;
import android.widget.TextView;

/**
 * Design tokens and shared material for the launcher.
 *
 * One accent (the Install blue), one neutral family, one
 * radius scale, and type sizes mapped to iOS text styles.
 * Glass lives only on the floating functional layer (dock,
 * pills, toast, alerts); the wallpaper and app content stay
 * in the content layer. Android Canvas has no backdrop blur,
 * so the glass material is layered translucency: a vertical
 * light gradient, a bright top edge, a soft inner shade at
 * the foot, and a hairline stroke.
 */
final class Design {
    private Design() {
    }

    // ------------------------------------------------------------ Color

    /** The single accent: primary actions and the Install icon. */
    static final int ACCENT = 0xFF0A6CFF;
    static final int ACCENT_LIGHT = 0xFF4DA3FF;
    static final int DESTRUCTIVE = 0xFFFF3B30;

    /** Aurora stops, shared by the wallpaper and the app icon. */
    static final int[] AURORA = {
            0xFF1A2E55, 0xFF2A5C84, 0xFF4B3A8F, 0xFF8E4A93, 0xFFC67B6D};
    static final float[] AURORA_POS = {0f, 0.3f, 0.55f, 0.78f, 1f};

    static final int TEXT_ON_DARK = 0xFFF2F2F7;
    static final int TEXT_ON_DARK_SECONDARY = 0xFFAEAEB2;
    static final int TEXT_ON_LIGHT = 0xFF1C1C1E;
    static final int TEXT_ON_LIGHT_SECONDARY = 0xD93C3C43;

    // ------------------------------------------------------------ Radius scale (dp)

    static final int RADIUS_PILL = 24;
    static final int RADIUS_DOCK = 30;
    static final int RADIUS_ALERT = 36;
    static final int RADIUS_CHIP = 20;

    // ------------------------------------------------------------ Motion

    /** Strong ease-out for press feedback and entrances. */
    static final DecelerateInterpolator EASE_OUT = new DecelerateInterpolator(1.6f);
    static final int PRESS_DOWN_MS = 90;
    static final int PRESS_UP_MS = 150;
    static final float PRESS_SCALE = 0.92f;
    static final float PRESS_SCALE_SOFT = 0.96f;

    /** True when the system animator scale is zero (reduced motion). */
    static boolean reducedMotion(Context context) {
        try {
            float scale = Settings.Global.getFloat(context.getContentResolver(),
                    Settings.Global.ANIMATOR_DURATION_SCALE, 1f);
            return scale == 0f;
        } catch (Exception e) {
            return false;
        }
    }

    /**
     * Press feedback that never consumes the touch: the view
     * scales down on press and springs back on release while
     * clicks, long-presses and drags keep working.
     */
    static void addPressFeedback(View view, float scale) {
        view.setOnTouchListener((v, event) -> {
            switch (event.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    v.animate().scaleX(scale).scaleY(scale)
                            .setDuration(PRESS_DOWN_MS).setInterpolator(EASE_OUT).start();
                    break;
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL:
                    v.animate().scaleX(1f).scaleY(1f)
                            .setDuration(PRESS_UP_MS).setInterpolator(EASE_OUT).start();
                    break;
                default:
                    break;
            }
            return false;
        });
    }

    // ------------------------------------------------------------ Type

    /** iOS-style text: size in sp, weight via typeface, tight tracking on large text. */
    static void text(TextView view, float sp, int color, boolean semibold) {
        view.setTextSize(sp);
        view.setTextColor(color);
        view.setTypeface(semibold
                ? Typeface.create("sans-serif-medium", Typeface.NORMAL)
                : Typeface.create("sans-serif", Typeface.NORMAL));
        if (semibold) {
            view.getPaint().setFakeBoldText(true);
        }
        view.setLetterSpacing(sp >= 20 ? -0.015f : 0.005f);
    }

    static void tabular(TextView view) {
        view.setFontFeatureSettings("tnum");
    }

    // ------------------------------------------------------------ Glass material

    /**
     * Frosted-glass approximation for Canvas: layered gradient
     * fill, bright top edge highlight, inner foot shade and a
     * hairline stroke. Two variants: light (dock, pills over
     * the wallpaper) and dark (toast, chips over app content).
     */
    static final class GlassDrawable extends Drawable {
        private final float radiusPx;
        private final int fillTop;
        private final int fillBottom;
        private final int edgeColor;
        private final int strokeColor;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path clip = new Path();

        GlassDrawable(float radiusPx, boolean dark) {
            this.radiusPx = radiusPx;
            if (dark) {
                fillTop = 0xA63A3A3E;
                fillBottom = 0x94242428;
                edgeColor = 0x40FFFFFF;
                strokeColor = 0x26FFFFFF;
            } else {
                fillTop = 0x4DFFFFFF;
                fillBottom = 0x2BFFFFFF;
                edgeColor = 0x8CFFFFFF;
                strokeColor = 0x4DFFFFFF;
            }
        }

        /** Light pane for alerts: near-opaque, brighter edge. */
        static GlassDrawable alertPane(float radiusPx) {
            GlassDrawable d = new GlassDrawable(radiusPx, false);
            return d;
        }

        @Override
        public void draw(Canvas canvas) {
            RectF r = new RectF(getBounds());
            clip.reset();
            clip.addRoundRect(r, radiusPx, radiusPx, Path.Direction.CW);
            canvas.save();
            canvas.clipPath(clip);

            paint.setStyle(Paint.Style.FILL);
            paint.setShader(new LinearGradient(r.left, r.top, r.left, r.bottom,
                    fillTop, fillBottom, Shader.TileMode.CLAMP));
            canvas.drawRect(r, paint);

            // Inner foot shade: depth without a cast shadow.
            paint.setShader(new LinearGradient(r.left, r.bottom - r.height() * 0.45f,
                    r.left, r.bottom, 0x00000000, 0x14000000, Shader.TileMode.CLAMP));
            canvas.drawRect(r, paint);
            paint.setShader(null);

            // Bright top edge: light catching the rim.
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(Math.max(1f, r.height() * 0.012f));
            paint.setColor(edgeColor);
            float inset = paint.getStrokeWidth() / 2f;
            RectF edge = new RectF(r.left + inset, r.top + inset,
                    r.right - inset, r.bottom - inset);
            canvas.save();
            canvas.clipRect(r.left, r.top, r.right, r.top + r.height() * 0.5f);
            canvas.drawRoundRect(edge, radiusPx, radiusPx, paint);
            canvas.restore();

            // Hairline stroke around the whole pane.
            paint.setColor(strokeColor);
            canvas.drawRoundRect(edge, radiusPx, radiusPx, paint);
            canvas.restore();
        }

        @Override
        public void setAlpha(int alpha) {
            paint.setAlpha(alpha);
        }

        @Override
        public void setColorFilter(ColorFilter colorFilter) {
            paint.setColorFilter(colorFilter);
        }

        @Override
        public int getOpacity() {
            return PixelFormat.TRANSLUCENT;
        }
    }

    /** Alert pane: the light glass at near-opaque density for text legibility. */
    static Drawable alertBackground(float radiusPx) {
        return new Drawable() {
            private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);

            @Override
            public void draw(Canvas canvas) {
                RectF r = new RectF(getBounds());
                paint.setStyle(Paint.Style.FILL);
                paint.setShader(new LinearGradient(r.left, r.top, r.left, r.bottom,
                        0xE0F6F6FA, 0xD9ECECF2, Shader.TileMode.CLAMP));
                canvas.drawRoundRect(r, radiusPx, radiusPx, paint);
                paint.setShader(null);
                paint.setStyle(Paint.Style.STROKE);
                paint.setStrokeWidth(Math.max(1f, r.height() * 0.006f));
                paint.setColor(0x99FFFFFF);
                float inset = paint.getStrokeWidth() / 2f;
                canvas.save();
                canvas.clipRect(r.left, r.top, r.right, r.top + r.height() * 0.5f);
                canvas.drawRoundRect(new RectF(r.left + inset, r.top + inset,
                        r.right - inset, r.bottom - inset), radiusPx, radiusPx, paint);
                canvas.restore();
            }

            @Override
            public void setAlpha(int alpha) {
                paint.setAlpha(alpha);
            }

            @Override
            public void setColorFilter(ColorFilter colorFilter) {
                paint.setColorFilter(colorFilter);
            }

            @Override
            public int getOpacity() {
                return PixelFormat.TRANSLUCENT;
            }
        };
    }
}
