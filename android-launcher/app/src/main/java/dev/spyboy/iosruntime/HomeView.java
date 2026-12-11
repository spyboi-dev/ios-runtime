package dev.spyboy.iosruntime;

import android.animation.ObjectAnimator;
import android.animation.ValueAnimator;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.drawable.GradientDrawable;
import android.os.BatteryManager;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.view.DragEvent;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.animation.AccelerateDecelerateInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.PagerSnapHelper;
import androidx.recyclerview.widget.RecyclerView;

import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.Random;

/**
 * The silike-style home screen, reimplemented in our own code:
 * a soft gradient wallpaper, a status row with the real clock
 * and battery, pages of squircle app icons in four columns,
 * page dots, and a glass dock holding the Install icon.
 *
 * A tap launches an app. A long press starts editing: icons
 * jiggle, removable apps get a minus badge, icons can be
 * dragged to another place or into the dock, and a Done pill
 * ends editing. Lengths follow silike's 390-point-wide basis.
 */
public class HomeView extends FrameLayout {
    public static final String INSTALL_ID = "dev.spyboy.iosruntime.install";
    public static final String SETTINGS_ID = "dev.spyboy.iosruntime.settings";
    private static final String PLACEHOLDER_ID = "dev.spyboy.iosruntime.installing";
    private static final int COLUMNS = 4;
    private static final int DOCK_LIMIT = 4;
    private static final int MAX_ROWS = 6;

    public enum Kind {APP, INSTALL, SETTINGS, PLACEHOLDER}

    public static class Item {
        public final String id;
        public final String name;
        public final Kind kind;
        public final AppLibrary.Entry entry;
        /** Raw icon bitmap (not yet squircle-clipped), or null. */
        public Bitmap iconSource;
        /** Install progress 0..1 for the placeholder tile. */
        public float installProgress;

        Item(String id, String name, Kind kind, AppLibrary.Entry entry) {
            this.id = id;
            this.name = name;
            this.kind = kind;
            this.entry = entry;
        }

        boolean removable() {
            return kind == Kind.APP;
        }
    }

    public interface Listener {
        /** iconBounds: the tapped icon's rect in window coordinates, for the open animation. */
        void onLaunch(Item item, android.graphics.Rect iconBounds);

        void onInstall();

        void onSettings();

        void onRemove(Item item);

        default void onSnapshots(Item item) {
        }

        void onOrderChanged(List<String> gridIds, List<String> dockIds);

        /** The GPU status card was tapped: re-run the GPU check. */
        default void onGpuRecheck() {
        }
    }

    private final Listener listener;
    private final List<Item> grid = new ArrayList<>();
    private final List<Item> dock = new ArrayList<>();
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Random random = new Random();

    private RecyclerView pager;
    private PageAdapter pageAdapter;
    private LinearLayoutManager pagerLayout;
    private FrameLayout dockView;
    private DotsView dotsView;
    private TextView clockText;
    private TextView batteryText;
    private StatusGlyphs statusGlyphs;
    private TextView noticeText;
    private LinearLayout gpuCard;
    private View gpuDot;
    private TextView gpuText;
    private TextView gpuDetail;
    private LinearLayout emptyState;
    private TextView donePill;
    private TextView plusPill;

    private boolean editing;
    private float unit = 1f;
    private int iconPx = 60;
    private int rows = MAX_ROWS;
    private int currentPage = 0;

    public HomeView(Context context, Listener listener) {
        super(context);
        this.listener = listener;
        build();
    }

    // ------------------------------------------------------------ Build

    private void build() {
        addView(new WallpaperView(getContext()), new LayoutParams(
                LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));

        // Status row: real clock on the left; signal, Wi-Fi and
        // battery glyphs with the real level on the right.
        FrameLayout status = new FrameLayout(getContext());
        clockText = new TextView(getContext());
        Design.text(clockText, 15, Color.WHITE, true);
        Design.tabular(clockText);
        LayoutParams clockParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        clockParams.gravity = Gravity.LEFT | Gravity.CENTER_VERTICAL;
        clockParams.leftMargin = dp(28);
        status.addView(clockText, clockParams);
        LinearLayout rightCluster = new LinearLayout(getContext());
        rightCluster.setOrientation(LinearLayout.HORIZONTAL);
        rightCluster.setGravity(Gravity.CENTER_VERTICAL);
        statusGlyphs = new StatusGlyphs(getContext());
        rightCluster.addView(statusGlyphs);
        batteryText = new TextView(getContext());
        Design.text(batteryText, 13, Color.WHITE, false);
        Design.tabular(batteryText);
        LinearLayout.LayoutParams batteryParams = new LinearLayout.LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        batteryParams.leftMargin = dp(5);
        rightCluster.addView(batteryText, batteryParams);
        LayoutParams clusterParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        clusterParams.gravity = Gravity.RIGHT | Gravity.CENTER_VERTICAL;
        clusterParams.rightMargin = dp(26);
        status.addView(rightCluster, clusterParams);
        LayoutParams statusParams = new LayoutParams(
                LayoutParams.MATCH_PARENT, dp(47));
        addView(status, statusParams);
        updateStatus();
        handler.postDelayed(new Runnable() {
            @Override
            public void run() {
                updateStatus();
                handler.postDelayed(this, 15_000);
            }
        }, 15_000);

        // Edit-mode pills.
        donePill = pill("Done");
        donePill.setOnClickListener(v -> setEditing(false));
        LayoutParams doneParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        doneParams.gravity = Gravity.TOP | Gravity.RIGHT;
        doneParams.topMargin = dp(49);
        doneParams.rightMargin = dp(16);
        addView(donePill, doneParams);
        plusPill = pill("+");
        plusPill.setOnClickListener(v -> listener.onInstall());
        LayoutParams plusParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        plusParams.gravity = Gravity.TOP | Gravity.LEFT;
        plusParams.topMargin = dp(49);
        plusParams.leftMargin = dp(16);
        addView(plusPill, plusParams);
        donePill.setVisibility(GONE);
        plusPill.setVisibility(GONE);

        // Pager of icon pages.
        pager = new RecyclerView(getContext());
        pagerLayout = new LinearLayoutManager(
                getContext(), LinearLayoutManager.HORIZONTAL, false);
        pager.setLayoutManager(pagerLayout);
        pageAdapter = new PageAdapter();
        pager.setAdapter(pageAdapter);
        new PagerSnapHelper().attachToRecyclerView(pager);
        pager.addOnScrollListener(new RecyclerView.OnScrollListener() {
            @Override
            public void onScrollStateChanged(RecyclerView view, int state) {
                if (state == RecyclerView.SCROLL_STATE_IDLE) {
                    currentPage = pagerLayout.findFirstVisibleItemPosition();
                    dotsView.setPage(currentPage, pageCount());
                }
            }
        });
        LayoutParams pagerParams = new LayoutParams(
                LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT);
        addView(pager, pagerParams);

        dotsView = new DotsView(getContext());
        LayoutParams dotsParams = new LayoutParams(
                LayoutParams.MATCH_PARENT, dp(14));
        dotsParams.gravity = Gravity.BOTTOM;
        dotsParams.bottomMargin = dp(108 + 12);
        addView(dotsView, dotsParams);

        // GPU status: one verdict line in a glass capsule above the
        // dots. Tap re-runs the check.
        gpuCard = new LinearLayout(getContext());
        gpuCard.setOrientation(LinearLayout.HORIZONTAL);
        gpuCard.setGravity(Gravity.CENTER_VERTICAL);
        gpuCard.setBackground(new Design.GlassDrawable(dp(Design.RADIUS_CHIP), true));
        gpuCard.setPadding(dp(14), dp(8), dp(14), dp(8));
        gpuDot = new View(getContext());
        gpuCard.addView(gpuDot, new LinearLayout.LayoutParams(dp(8), dp(8)));
        LinearLayout gpuLines = new LinearLayout(getContext());
        gpuLines.setOrientation(LinearLayout.VERTICAL);
        gpuText = new TextView(getContext());
        Design.text(gpuText, 13, Color.WHITE, true);
        gpuLines.addView(gpuText, new LinearLayout.LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT));
        gpuDetail = new TextView(getContext());
        Design.text(gpuDetail, 11, 0xB3FFFFFF, false);
        gpuDetail.setVisibility(GONE);
        gpuLines.addView(gpuDetail, new LinearLayout.LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT));
        LinearLayout.LayoutParams gpuTextParams = new LinearLayout.LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        gpuTextParams.leftMargin = dp(8);
        gpuCard.addView(gpuLines, gpuTextParams);
        gpuCard.setOnClickListener(v -> listener.onGpuRecheck());
        if (!Design.reducedMotion(getContext())) {
            Design.addPressFeedback(gpuCard, Design.PRESS_SCALE_SOFT);
        }
        setGpuResult(GpuCheck.parse(null));
        LayoutParams gpuParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        gpuParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        gpuParams.bottomMargin = dp(108 + 12 + 14 + 8);
        addView(gpuCard, gpuParams);

        // Glass dock: layered translucency with a bright rim.
        dockView = new FrameLayout(getContext());
        dockView.setBackground(new Design.GlassDrawable(dp(Design.RADIUS_DOCK), false));
        dockView.setOnDragListener((view, event) -> onDockDrag(event));
        LayoutParams dockParams = new LayoutParams(
                LayoutParams.MATCH_PARENT, dp(96));
        dockParams.gravity = Gravity.BOTTOM;
        dockParams.leftMargin = dp(12);
        dockParams.rightMargin = dp(12);
        dockParams.bottomMargin = dp(11);
        addView(dockView, dockParams);

        // Status toast: a dark glass capsule near the top.
        noticeText = new TextView(getContext());
        Design.text(noticeText, 14, Color.WHITE, true);
        noticeText.setGravity(Gravity.CENTER);
        noticeText.setBackground(new Design.GlassDrawable(dp(Design.RADIUS_CHIP), true));
        noticeText.setPadding(dp(18), dp(10), dp(18), dp(10));
        noticeText.setVisibility(GONE);
        LayoutParams noticeParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        noticeParams.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
        noticeParams.topMargin = dp(54);
        addView(noticeText, noticeParams);

        // Empty home: the Install mark, a headline and one
        // instruction, centered at 40% height until an app lands.
        emptyState = new LinearLayout(getContext());
        emptyState.setOrientation(LinearLayout.VERTICAL);
        emptyState.setGravity(Gravity.CENTER_HORIZONTAL);
        ImageView emptyIcon = new ImageView(getContext());
        emptyIcon.setImageBitmap(IconFactory.installIcon(dp(72) * 2));
        emptyState.addView(emptyIcon, new LinearLayout.LayoutParams(dp(72), dp(72)));
        TextView emptyTitle = new TextView(getContext());
        emptyTitle.setText("No apps yet");
        Design.text(emptyTitle, 17, Color.WHITE, true);
        emptyTitle.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams emptyTitleParams = new LinearLayout.LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        emptyTitleParams.topMargin = dp(16);
        emptyState.addView(emptyTitle, emptyTitleParams);
        TextView emptyBody = new TextView(getContext());
        emptyBody.setText("Tap Install in the dock to add an .ipa file.");
        Design.text(emptyBody, 15, 0xD9FFFFFF, false);
        emptyBody.setGravity(Gravity.CENTER);
        emptyBody.setLineSpacing(0, 1.2f);
        LinearLayout.LayoutParams emptyBodyParams = new LinearLayout.LayoutParams(
                dp(260), LayoutParams.WRAP_CONTENT);
        emptyBodyParams.topMargin = dp(6);
        emptyState.addView(emptyBody, emptyBodyParams);
        emptyState.setVisibility(GONE);
        LayoutParams emptyParams = new LayoutParams(
                LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        emptyParams.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
        addView(emptyState, emptyParams);

        // Home indicator: 134x5 pill, 8 from the bottom.
        View indicator = new View(getContext());
        GradientDrawable indicatorBg = new GradientDrawable();
        indicatorBg.setColor(0xCCFFFFFF);
        indicatorBg.setCornerRadius(dp(3));
        indicator.setBackground(indicatorBg);
        LayoutParams indicatorParams = new LayoutParams(dp(134), dp(5));
        indicatorParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        indicatorParams.bottomMargin = dp(8);
        addView(indicator, indicatorParams);

        setOnClickListener(v -> {
            if (editing) {
                setEditing(false);
            }
        });
    }

    private TextView pill(String text) {
        TextView pill = new TextView(getContext());
        pill.setText(text);
        Design.text(pill, 15, Color.WHITE, true);
        pill.setGravity(Gravity.CENTER);
        pill.setBackground(new Design.GlassDrawable(dp(18), false));
        pill.setPadding(dp(16), dp(7), dp(16), dp(7));
        pill.setMinHeight(dp(36));
        if (!Design.reducedMotion(getContext())) {
            Design.addPressFeedback(pill, Design.PRESS_SCALE_SOFT);
        }
        return pill;
    }

    private void updateStatus() {
        clockText.setText(new SimpleDateFormat("HH:mm", Locale.getDefault()).format(new Date()));
        Intent battery = getContext().registerReceiver(
                null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        if (battery != null) {
            int level = battery.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = battery.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
            if (level >= 0 && scale > 0) {
                int pct = Math.round(level * 100f / scale);
                batteryText.setText(pct + "%");
                statusGlyphs.setBattery(pct);
            }
        }
    }

    // ------------------------------------------------------------ Items

    /**
     * Sets the home contents. gridOrder/dockOrder hold saved ids;
     * unknown ids drop out, new apps append to the grid, and the
     * Install icon defaults into the dock.
     */
    public void setItems(List<Item> apps, List<String> gridOrder, List<String> dockOrder) {
        List<Item> all = new ArrayList<>();
        all.add(new Item(INSTALL_ID, "Install", Kind.INSTALL, null));
        all.add(new Item(SETTINGS_ID, "Settings", Kind.SETTINGS, null));
        all.addAll(apps);
        Item placeholder = findPlaceholder();
        if (placeholder != null) {
            all.add(placeholder);
        }

        grid.clear();
        dock.clear();
        for (String id : dockOrder) {
            Item item = find(all, id);
            if (item != null && dock.size() < DOCK_LIMIT && !dock.contains(item)) {
                dock.add(item);
            }
        }
        // Install is pinned to the dock: always present, first
        // slot, whatever a saved order says. A full dock gives
        // its last slot back to the grid.
        Item install = find(all, INSTALL_ID);
        if (!dock.contains(install)) {
            if (dock.size() >= DOCK_LIMIT) {
                dock.remove(dock.size() - 1);
            }
            dock.add(0, install);
        }
        for (String id : gridOrder) {
            Item item = find(all, id);
            if (item != null && !dock.contains(item) && !grid.contains(item)) {
                grid.add(item);
            }
        }
        for (Item item : all) {
            if (!dock.contains(item) && !grid.contains(item)) {
                grid.add(item);
            }
        }
        refresh();
    }

    private Item find(List<Item> items, String id) {
        for (Item item : items) {
            if (item.id.equals(id)) {
                return item;
            }
        }
        return null;
    }

    private Item findPlaceholder() {
        for (Item item : grid) {
            if (item.kind == Kind.PLACEHOLDER) {
                return item;
            }
        }
        return null;
    }

    public List<String> gridIds() {
        List<String> ids = new ArrayList<>();
        for (Item item : grid) {
            if (item.kind != Kind.PLACEHOLDER) {
                ids.add(item.id);
            }
        }
        return ids;
    }

    public List<String> dockIds() {
        List<String> ids = new ArrayList<>();
        for (Item item : dock) {
            ids.add(item.id);
        }
        return ids;
    }

    private int perPage() {
        return COLUMNS * rows;
    }

    private int pageCount() {
        return Math.max(1, (grid.size() + perPage() - 1) / perPage());
    }

    private void refresh() {
        pageAdapter.notifyDataSetChanged();
        rebuildDock();
        dotsView.setPage(Math.min(currentPage, pageCount() - 1), pageCount());
        boolean hasApps = false;
        for (Item item : grid) {
            if (item.kind == Kind.APP || item.kind == Kind.PLACEHOLDER) {
                hasApps = true;
                break;
            }
        }
        emptyState.setVisibility(hasApps ? GONE : VISIBLE);
        if (getHeight() > 0) {
            LayoutParams params = (LayoutParams) emptyState.getLayoutParams();
            params.topMargin = (int) (getHeight() * 0.40f) - dp(70);
            emptyState.setLayoutParams(params);
        }
    }

    private void notifyOrder() {
        listener.onOrderChanged(gridIds(), dockIds());
    }

    // ------------------------------------------------------------ Installing tile

    /** Shows the blank installing tile at the end of the grid. */
    public void setInstalling(boolean on) {
        Item placeholder = findPlaceholder();
        if (on && placeholder == null) {
            placeholder = new Item(PLACEHOLDER_ID, "Installing", Kind.PLACEHOLDER, null);
            grid.add(placeholder);
            refresh();
            pager.smoothScrollToPosition(pageCount() - 1);
        } else if (!on && placeholder != null) {
            grid.remove(placeholder);
            refresh();
        }
    }

    /** Install progress: 'loading' is the first 15%, 'installing' the rest. */
    public void setInstallProgress(String stage, float progress) {
        Item placeholder = findPlaceholder();
        if (placeholder == null) {
            return;
        }
        float target = "waiting".equals(stage) ? 0f
                : "loading".equals(stage) ? 0.15f * progress
                : 0.15f + 0.85f * progress;
        placeholder.installProgress = Math.max(placeholder.installProgress, target);
        pageAdapter.notifyDataSetChanged();
    }

    /** The installing app's own icon, once its bundle has it. */
    public void setInstallIcon(Bitmap icon) {
        Item placeholder = findPlaceholder();
        if (placeholder == null || icon == null) {
            return;
        }
        placeholder.iconSource = icon;
        pageAdapter.notifyDataSetChanged();
    }

    /** Paints the GPU status card from a check result. */
    public void setGpuResult(GpuCheck.Result result) {
        gpuText.setText(result.verdictLine());
        String detail = result.detailLine();
        gpuDetail.setText(detail);
        gpuDetail.setVisibility(detail.isEmpty() ? GONE : VISIBLE);
        int dotColor;
        switch (result.verdict) {
            case READY:
                dotColor = 0xFF34C759;
                break;
            case LIMITED:
                dotColor = 0xFFFF9F0A;
                break;
            default:
                dotColor = 0xFFAEAEB2;
                break;
        }
        GradientDrawable dot = new GradientDrawable();
        dot.setShape(GradientDrawable.OVAL);
        dot.setColor(dotColor);
        gpuDot.setBackground(dot);
        gpuCard.setContentDescription(detail.isEmpty()
                ? result.verdictLine()
                : result.verdictLine() + ". " + detail);
    }

    public void showNotice(String text) {
        noticeText.setText(text);
        handler.removeCallbacksAndMessages(noticeText);
        if (Design.reducedMotion(getContext())) {
            noticeText.setAlpha(1f);
            noticeText.setTranslationY(0f);
            noticeText.setVisibility(VISIBLE);
        } else {
            // Rise in from just below its rest position; exits faster.
            noticeText.setAlpha(0f);
            noticeText.setTranslationY(dp(8));
            noticeText.setVisibility(VISIBLE);
            noticeText.animate().alpha(1f).translationY(0f)
                    .setDuration(220).setInterpolator(Design.EASE_OUT).start();
        }
        handler.postDelayed(() -> {
            if (Design.reducedMotion(getContext())) {
                noticeText.setVisibility(GONE);
            } else {
                noticeText.animate().alpha(0f).translationY(dp(4))
                        .setDuration(160).setInterpolator(Design.EASE_OUT)
                        .withEndAction(() -> noticeText.setVisibility(GONE)).start();
            }
        }, 2600);
    }

    // ------------------------------------------------------------ Edit mode

    public boolean isEditing() {
        return editing;
    }

    public void setEditing(boolean on) {
        editing = on;
        donePill.setVisibility(on ? VISIBLE : GONE);
        plusPill.setVisibility(on ? VISIBLE : GONE);
        refresh();
    }

    // ------------------------------------------------------------ Layout

    @Override
    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
        super.onSizeChanged(w, h, oldw, oldh);
        if (w <= 0 || h <= 0) {
            return;
        }
        unit = w / 390f;
        iconPx = Math.round(60 * unit);
        float top = 47 * unit + 29 * unit;
        float dotsY = h - 11 * unit - 96 * unit - 22 * unit;
        rows = Math.max(1, Math.min(MAX_ROWS,
                (int) Math.floor((dotsY - 12 * unit - top) / (92 * unit))));
        refresh();
    }

    private float pitchX(int width) {
        float marginX = 27 * unit;
        return (width - 2 * marginX - iconPx) / (COLUMNS - 1);
    }

    private float cellCenterX(int width, int column) {
        return 27 * unit + iconPx / 2f + column * pitchX(width);
    }

    private float cellCenterY(int row) {
        return 47 * unit + 29 * unit + iconPx / 2f + row * 92 * unit;
    }

    // ------------------------------------------------------------ Pages

    private class PageAdapter extends RecyclerView.Adapter<PageAdapter.Holder> {
        @Override
        public Holder onCreateViewHolder(ViewGroup parent, int viewType) {
            FrameLayout page = new FrameLayout(parent.getContext());
            page.setClipChildren(false);
            page.setLayoutParams(new RecyclerView.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            page.setOnDragListener((view, event) -> onPageDrag(view, event));
            return new Holder(page);
        }

        @Override
        public void onBindViewHolder(Holder holder, int pageIndex) {
            FrameLayout page = (FrameLayout) holder.itemView;
            page.removeAllViews();
            int start = pageIndex * perPage();
            int end = Math.min(grid.size(), start + perPage());
            for (int i = start; i < end; i++) {
                int k = i - start;
                View cell = buildCell(grid.get(i), false);
                LayoutParams params = new LayoutParams(
                        LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
                params.leftMargin = Math.round(cellCenterX(getWidth(), k % COLUMNS) - iconPx / 2f);
                params.topMargin = Math.round(cellCenterY(k / COLUMNS) - iconPx / 2f);
                page.addView(cell, params);
            }
        }

        @Override
        public int getItemCount() {
            return pageCount();
        }

        class Holder extends RecyclerView.ViewHolder {
            Holder(View itemView) {
                super(itemView);
            }
        }
    }

    private boolean dockRebuildPending;

    private void rebuildDock() {
        // Cells added during a layout pass are never measured
        // in that pass and stay 0x0 (the empty-dock device bug:
        // setItems runs while GONE, then onSizeChanged rebuilds
        // mid-layout). Defer to after layout instead.
        if (getWidth() <= 0 || isInLayout()) {
            if (!dockRebuildPending) {
                dockRebuildPending = true;
                post(() -> {
                    dockRebuildPending = false;
                    rebuildDock();
                });
            }
            return;
        }
        dockView.removeAllViews();
        int cellWidth = Math.round(78 * unit);
        for (int i = 0; i < dock.size(); i++) {
            View cell = buildCell(dock.get(i), true);
            LayoutParams params = new LayoutParams(cellWidth, iconPx);
            params.leftMargin = Math.round(cellCenterX(getWidth(), i) - cellWidth / 2f) - dp(12);
            params.topMargin = Math.round((dp(96) - iconPx) / 2f);
            dockView.addView(cell, params);
        }
    }

    private View buildCell(Item item, boolean inDock) {
        FrameLayout cell = new FrameLayout(getContext());
        // The remove badge overhangs the icon's top-left corner.
        cell.setClipChildren(false);
        int cellWidth = Math.round(78 * unit);
        ImageView icon = new ImageView(getContext());
        icon.setImageBitmap(iconBitmap(item));
        LayoutParams iconParams = new LayoutParams(iconPx, iconPx);
        iconParams.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
        cell.addView(icon, iconParams);

        if (!inDock) {
            TextView label = new TextView(getContext());
            label.setText(item.name);
            Design.text(label, 12, Color.WHITE, true);
            label.setGravity(Gravity.CENTER);
            label.setSingleLine(true);
            label.setEllipsize(TextUtils.TruncateAt.END);
            label.setShadowLayer(dp(3), 0, dp(1), 0x59000000);
            LayoutParams labelParams = new LayoutParams(cellWidth, LayoutParams.WRAP_CONTENT);
            labelParams.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
            labelParams.topMargin = iconPx + dp(5);
            cell.addView(label, labelParams);
        }

        if (editing && item.removable()) {
            ImageView badge = new ImageView(getContext());
            int badgePx = Math.round(22 * unit);
            badge.setImageBitmap(IconFactory.removeBadge(Math.max(24, badgePx * 2)));
            LayoutParams badgeParams = new LayoutParams(badgePx, badgePx);
            badgeParams.gravity = Gravity.TOP | Gravity.LEFT;
            badgeParams.leftMargin = Math.max(0, (cellWidth - iconPx) / 2 - badgePx / 2);
            badgeParams.topMargin = -badgePx / 3;
            badge.setOnClickListener(v -> listener.onRemove(item));
            cell.addView(badge, badgeParams);
        }

        if (editing && item.kind == Kind.APP) {
            ImageView badge = new ImageView(getContext());
            int badgePx = Math.round(22 * unit);
            badge.setImageBitmap(IconFactory.snapshotBadge(Math.max(24, badgePx * 2)));
            LayoutParams badgeParams = new LayoutParams(badgePx, badgePx);
            badgeParams.gravity = Gravity.TOP | Gravity.RIGHT;
            badgeParams.rightMargin = Math.max(0, (cellWidth - iconPx) / 2 - badgePx / 2);
            badgeParams.topMargin = -badgePx / 3;
            badge.setContentDescription("Snapshots");
            badge.setOnClickListener(v -> listener.onSnapshots(item));
            cell.addView(badge, badgeParams);
        }

        cell.setLayoutParams(new LayoutParams(cellWidth,
                inDock ? iconPx : iconPx + dp(22)));
        cell.setClickable(true);
        cell.setFocusable(true);
        cell.setContentDescription(item.name);
        cell.setOnClickListener(v -> {
            if (editing) {
                return;
            }
            switch (item.kind) {
                case INSTALL:
                    listener.onInstall();
                    break;
                case SETTINGS:
                    listener.onSettings();
                    break;
                case APP: {
                    int[] location = new int[2];
                    icon.getLocationInWindow(location);
                    android.graphics.Rect bounds = new android.graphics.Rect(
                            location[0], location[1],
                            location[0] + icon.getWidth(), location[1] + icon.getHeight());
                    listener.onLaunch(item, bounds);
                    break;
                }
                default:
                    break;
            }
        });
        cell.setOnLongClickListener(v -> {
            if (!editing) {
                setEditing(true);
                return true;
            }
            if (item.kind == Kind.PLACEHOLDER || item.kind == Kind.INSTALL) {
                return true;
            }
            ClipData data = ClipData.newPlainText("home-item", item.id);
            icon.animate().cancel();
            icon.setScaleX(1f);
            icon.setScaleY(1f);
            v.startDragAndDrop(data, new DragShadowBuilder(icon), item, 0);
            return true;
        });
        if (!editing && !Design.reducedMotion(getContext())) {
            // Press feedback on the icon; the listener never
            // consumes, so tap, long-press and drag still work.
            cell.setOnTouchListener((v, event) -> {
                switch (event.getActionMasked()) {
                    case android.view.MotionEvent.ACTION_DOWN:
                        icon.animate().scaleX(Design.PRESS_SCALE).scaleY(Design.PRESS_SCALE)
                                .setDuration(Design.PRESS_DOWN_MS)
                                .setInterpolator(Design.EASE_OUT).start();
                        break;
                    case android.view.MotionEvent.ACTION_UP:
                    case android.view.MotionEvent.ACTION_CANCEL:
                        icon.animate().scaleX(1f).scaleY(1f)
                                .setDuration(Design.PRESS_UP_MS)
                                .setInterpolator(Design.EASE_OUT).start();
                        break;
                    default:
                        break;
                }
                return false;
            });
        }
        if (editing && item.kind != Kind.PLACEHOLDER
                && !Design.reducedMotion(getContext())) {
            // Sine-eased wobble, each icon on its own phase.
            ObjectAnimator jiggle = ObjectAnimator.ofFloat(cell, "rotation", -1.1f, 1.1f);
            jiggle.setDuration(140);
            jiggle.setRepeatMode(ValueAnimator.REVERSE);
            jiggle.setRepeatCount(ValueAnimator.INFINITE);
            jiggle.setInterpolator(new AccelerateDecelerateInterpolator());
            jiggle.setStartDelay(random.nextInt(140));
            jiggle.start();
            cell.addOnAttachStateChangeListener(new OnAttachStateChangeListener() {
                @Override
                public void onViewAttachedToWindow(View v) {
                }

                @Override
                public void onViewDetachedFromWindow(View v) {
                    jiggle.cancel();
                    cell.setRotation(0f);
                }
            });
        }
        return cell;
    }

    private Bitmap iconBitmap(Item item) {
        int size = Math.max(96, iconPx * 2);
        switch (item.kind) {
            case INSTALL:
                return IconFactory.installIcon(size);
            case SETTINGS:
                return IconFactory.settingsIcon(size);
            case PLACEHOLDER:
                return IconFactory.installingIcon(item.iconSource, item.installProgress, size);
            default:
                if (item.iconSource != null) {
                    return IconFactory.squircle(item.iconSource, size);
                }
                return IconFactory.generatedIcon(item.id, item.name, size);
        }
    }

    // ------------------------------------------------------------ Drag and drop

    private boolean onPageDrag(View page, DragEvent event) {
        if (event.getAction() != DragEvent.ACTION_DROP) {
            return true;
        }
        Item dragged = (Item) event.getLocalState();
        if (dragged == null || dragged.kind == Kind.INSTALL) {
            // Install is pinned to the dock; it never moves out.
            return true;
        }
        int pageIndex = pagerLayout.findFirstVisibleItemPosition();
        int column = clamp(Math.round((event.getX() - cellCenterX(getWidth(), 0)) / pitchX(getWidth())), 0, COLUMNS - 1);
        int row = clamp(Math.round((event.getY() - cellCenterY(0)) / (92 * unit)), 0, rows - 1);
        int target = Math.min(grid.size(), pageIndex * perPage() + row * COLUMNS + column);
        dock.remove(dragged);
        grid.remove(dragged);
        grid.add(Math.min(target, grid.size()), dragged);
        refresh();
        notifyOrder();
        return true;
    }

    private boolean onDockDrag(DragEvent event) {
        if (event.getAction() != DragEvent.ACTION_DROP) {
            return true;
        }
        Item dragged = (Item) event.getLocalState();
        if (dragged == null || dock.contains(dragged)) {
            return true;
        }
        if (dock.size() >= DOCK_LIMIT) {
            showNotice("Dock is full");
            return true;
        }
        grid.remove(dragged);
        int column = clamp(Math.round((event.getX() - cellCenterX(getWidth(), 0)) / pitchX(getWidth())), 0, dock.size());
        dock.add(column, dragged);
        refresh();
        notifyOrder();
        return true;
    }

    private int clamp(int value, int min, int max) {
        return Math.max(min, Math.min(max, value));
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    // ------------------------------------------------------------ Wallpaper + dots

    /**
     * Aurora wallpaper: a diagonal five-stop gradient with
     * soft radial glows, drawn small and scaled up, then a
     * vignette for depth, a top scrim behind the status row,
     * and a whisper of grain so the gradient never bands.
     */
    private static class WallpaperView extends View {
        private Bitmap wallpaper;

        WallpaperView(Context context) {
            super(context);
        }

        @Override
        protected void onSizeChanged(int w, int h, int oldw, int oldh) {
            super.onSizeChanged(w, h, oldw, oldh);
            if (w <= 0 || h <= 0) {
                return;
            }
            int sw = Math.max(8, w / 8);
            int sh = Math.max(8, h / 8);
            Bitmap small = Bitmap.createBitmap(sw, sh, Bitmap.Config.ARGB_8888);
            Canvas g = new Canvas(small);
            Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
            fill.setShader(new LinearGradient(0, 0, sw * 0.7f, sh,
                    Design.AURORA, Design.AURORA_POS, Shader.TileMode.CLAMP));
            g.drawRect(0, 0, sw, sh, fill);
            float[][] glows = {
                    {0.12f, 0.18f, 0.70f, 0x5938C6C0},
                    {0.98f, 0.50f, 0.62f, 0x73FF6FA8},
                    {0.20f, 1.00f, 0.66f, 0x59FFC857},
            };
            for (float[] glow : glows) {
                Paint light = new Paint(Paint.ANTI_ALIAS_FLAG);
                int color = (int) glow[3];
                light.setShader(new RadialGradient(
                        glow[0] * sw, glow[1] * sh, glow[2] * sw,
                        color, color & 0x00FFFFFF, Shader.TileMode.CLAMP));
                g.drawRect(0, 0, sw, sh, light);
            }
            wallpaper = Bitmap.createScaledBitmap(small, w, h, true);
            Canvas full = new Canvas(wallpaper);
            Paint vignette = new Paint(Paint.ANTI_ALIAS_FLAG);
            vignette.setShader(new RadialGradient(w / 2f, h * 0.45f,
                    Math.max(w, h) * 0.75f, 0x00000000, 0x2E000000,
                    Shader.TileMode.CLAMP));
            full.drawRect(0, 0, w, h, vignette);
            Paint scrim = new Paint(Paint.ANTI_ALIAS_FLAG);
            scrim.setShader(new LinearGradient(0, 0, 0, h * 0.14f,
                    0x38000000, 0x00000000, Shader.TileMode.CLAMP));
            full.drawRect(0, 0, w, h * 0.14f, scrim);
            Paint grain = new Paint();
            grain.setColor(0x07FFFFFF);
            Random grainRandom = new Random(42);
            int dots = w * h / 64;
            for (int i = 0; i < dots; i++) {
                full.drawPoint(grainRandom.nextInt(w), grainRandom.nextInt(h), grain);
            }
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            if (wallpaper != null) {
                Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
                canvas.drawBitmap(wallpaper, 0, 0, paint);
            }
        }
    }

    /**
     * Status glyphs drawn the iOS way: four signal bars, a
     * Wi-Fi fan, and a battery outline filled to the level.
     */
    private static class StatusGlyphs extends View {
        private int batteryPct = 100;

        StatusGlyphs(Context context) {
            super(context);
        }

        void setBattery(int pct) {
            batteryPct = Math.max(0, Math.min(100, pct));
            invalidate();
        }

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            float d = getResources().getDisplayMetrics().density;
            setMeasuredDimension(Math.round(60 * d), Math.round(14 * d));
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float d = getResources().getDisplayMetrics().density;
            Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            float midY = getHeight() / 2f;
            paint.setColor(0xFFFFFFFF);
            for (int i = 0; i < 4; i++) {
                float barH = (3.5f + i * 2.2f) * d;
                float x = i * 4.4f * d;
                canvas.drawRoundRect(new RectF(
                        x, midY + 5.5f * d - barH, x + 3 * d, midY + 5.5f * d),
                        1 * d, 1 * d, paint);
            }
            float wifiX = 24 * d;
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(1.7f * d);
            paint.setStrokeCap(Paint.Cap.ROUND);
            for (int i = 0; i < 3; i++) {
                float r = (3.2f + i * 3.1f) * d;
                canvas.drawArc(new RectF(
                        wifiX - r, midY + 4.5f * d - r, wifiX + r, midY + 4.5f * d + r),
                        -135f, 90f, false, paint);
            }
            paint.setStyle(Paint.Style.FILL);
            canvas.drawCircle(wifiX, midY + 4.5f * d, 1.4f * d, paint);
            float bx = 36 * d;
            float bw = 22 * d;
            float bh = 10.5f * d;
            float by = midY - bh / 2f;
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(1.1f * d);
            paint.setColor(0x8CFFFFFF);
            canvas.drawRoundRect(new RectF(bx, by, bx + bw, by + bh),
                    3.2f * d, 3.2f * d, paint);
            paint.setStyle(Paint.Style.FILL);
            paint.setColor(0xFFFFFFFF);
            float fillW = (bw - 3 * d) * batteryPct / 100f;
            if (fillW > 0) {
                canvas.drawRoundRect(new RectF(
                        bx + 1.5f * d, by + 1.5f * d,
                        bx + 1.5f * d + fillW, by + bh - 1.5f * d),
                        2 * d, 2 * d, paint);
            }
            canvas.drawRoundRect(new RectF(
                    bx + bw + 1.2f * d, midY - 2.2f * d,
                    bx + bw + 2.6f * d, midY + 2.2f * d), 1 * d, 1 * d, paint);
        }
    }

    private static class DotsView extends View {
        private int page = 0;
        private int count = 1;

        DotsView(Context context) {
            super(context);
        }

        void setPage(int page, int count) {
            this.page = page;
            this.count = Math.max(1, count);
            invalidate();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            if (count <= 1) {
                return;
            }
            float unit = getWidth() / 390f;
            Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            paint.setShadowLayer(2 * unit, 0, unit, 0x40000000);
            for (int n = 0; n < count; n++) {
                float closeness = Math.max(0f, 1f - Math.abs(page - n));
                float alpha = 0.4f + 0.6f * closeness;
                paint.setColor(Color.argb((int) (alpha * 255), 255, 255, 255));
                float x = getWidth() / 2f + (n - (count - 1) / 2f) * 16 * unit;
                // The active dot swells slightly, as on iOS.
                float radius = (3.2f + 0.9f * closeness) * unit;
                canvas.drawCircle(x, getHeight() / 2f, radius, paint);
            }
        }
    }
}
