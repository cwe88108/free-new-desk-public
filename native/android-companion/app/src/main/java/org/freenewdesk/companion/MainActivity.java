package org.freenewdesk.companion;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.*;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.*;
import android.provider.Settings;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.widget.*;
import java.net.*;
import java.util.*;

/**
 * Free New Desk Android Companion UI (V1.8.0 秋庭鎏金内置单主题，纯原生 Android SDK 零依赖).
 * Runs a foreground DexClassLoader Spider proxy service for Windows desktop.
 */
public final class MainActivity extends Activity {
    private static volatile java.lang.ref.WeakReference<Activity> activeRef = new java.lang.ref.WeakReference<>(null);
    private static volatile boolean resumedFlag = false;

    static Activity getActiveActivity() {
        Activity a = activeRef != null ? activeRef.get() : null;
        return (a != null && !a.isFinishing() && !a.isDestroyed()) ? a : null;
    }

    static boolean isActivityResumed() {
        return resumedFlag && getActiveActivity() != null;
    }

    // 秋庭鎏金色板（与桌面端 Autumn 主题 100% 同源）
    private static final int C_CANVAS = Color.parseColor("#F3EFE7");
    private static final int C_SURFACE = Color.parseColor("#FBF9F4");
    private static final int C_SURFACE_2 = Color.parseColor("#F2ECE0");
    private static final int C_LINE = Color.parseColor("#DCD4C4");
    private static final int C_LINE_SOFT = Color.parseColor("#E8E1D3");
    private static final int C_TEXT = Color.parseColor("#292620");
    private static final int C_MUTED = Color.parseColor("#6A6458");
    private static final int C_ACCENT = Color.parseColor("#9A6A35");
    private static final int C_ACCENT_STRONG = Color.parseColor("#7E5224");
    private static final int C_ACCENT_SOFT = Color.parseColor("#EFE2CF");
    private static final int C_ACCENT_LINE = Color.parseColor("#D9BF9C");
    private static final int C_GOOD = Color.parseColor("#2F7D4B");
    private static final int C_GOOD_BG = Color.parseColor("#ECF5EF");
    private static final int C_GOOD_LINE = Color.parseColor("#B5D7C0");
    private static final int C_WARN = Color.parseColor("#AD741F");
    private static final int C_WARN_BG = Color.parseColor("#FAF3E6");
    private static final int C_WARN_LINE = Color.parseColor("#E3C99D");
    private static final int C_DANGER = Color.parseColor("#B8433B");
    private static final int C_DANGER_BG = Color.parseColor("#FCF2F1");
    private static final int C_DANGER_LINE = Color.parseColor("#E6B9B5");

    private TextView statusBadge;
    private LinearLayout statusBanner;
    private TextView statusHeadline;
    private TextView statusSubline;
    private TextView metricRpcVal;
    private TextView metricJarVal;
    private TextView metricSpiderVal;
    private TextView startBtn;
    private TextView stopBtn;

    private TextView connModeBadge;
    private Switch lanSwitch;
    private LinearLayout lanBox;
    private TextView lanLabel;
    private TextView lanUrlView;
    private TextView lanCopyBtn;
    private LinearLayout adbBox;
    private TextView adbUrlView;
    private TextView adbCopyBtn;
    private TextView tokenValueView;

    private TextView overlaySubView;
    private TextView overlayActionView;
    private TextView cacheSubView;
    private TextView clearCacheBtn;

    private final Handler uiHandler = new Handler(Looper.getMainLooper());
    private final Runnable refreshTask = new Runnable() {
        @Override public void run() {
            updateUi();
            uiHandler.postDelayed(this, 1500);
        }
    };

    private int dp(int value) {
        return Math.round(TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value, getResources().getDisplayMetrics()));
    }

    private GradientDrawable boxDrawable(int fillColor, int strokeColor, int radiusDp, int strokeWidthDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fillColor);
        d.setCornerRadius(dp(radiusDp));
        if (strokeWidthDp > 0) {
            d.setStroke(dp(strokeWidthDp), strokeColor);
        }
        return d;
    }

    private GradientDrawable dashedBoxDrawable(int fillColor, int strokeColor, int radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fillColor);
        d.setCornerRadius(dp(radiusDp));
        d.setStroke(dp(1), strokeColor, dp(5), dp(3));
        return d;
    }

    private void applySystemBarTheme() {
        try {
            Window w = getWindow();
            w.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
            w.setStatusBarColor(C_CANVAS);
            if (Build.VERSION.SDK_INT >= 23) {
                View decor = w.getDecorView();
                decor.setSystemUiVisibility(decor.getSystemUiVisibility() | View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR);
            }
        } catch (Throwable ignored) { }
    }

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        activeRef = new java.lang.ref.WeakReference<>(this);
        requestWindowFeature(Window.FEATURE_NO_TITLE);
        applySystemBarTheme();

        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(C_CANVAS);
        scroll.setFillViewport(true);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(14), dp(14), dp(14), dp(18));
        root.setBackgroundColor(C_CANVAS);

        // 顶部秋庭鎏金品牌页头（无主题切换入口）
        root.addView(buildHeroHeader());

        // 卡 1：伴侣服务状态
        root.addView(buildServiceCard(), marginTopParams(10));

        // 卡 2：桌面端连接与配对
        root.addView(buildConnectionCard(), marginTopParams(10));

        // 卡 3：权限与运行维护
        root.addView(buildMaintenanceCard(), marginTopParams(10));

        // 底部极简页脚
        LinearLayout footer = new LinearLayout(this);
        footer.setOrientation(LinearLayout.HORIZONTAL);
        footer.setPadding(dp(4), dp(12), dp(4), dp(4));
        TextView footLeft = new TextView(this);
        footLeft.setText("秋庭鎏金 · 内置单主题");
        footLeft.setTextSize(11f);
        footLeft.setTextColor(C_MUTED);
        footLeft.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView footRight = new TextView(this);
        String appVersion = "2.0.0";
        try {
            String vn = getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
            if (vn != null && !vn.trim().isEmpty()) appVersion = vn.trim();
        } catch (Throwable ignored) { }
        footRight.setText("Free New Desk Companion V" + appVersion);
        footRight.setTextSize(11f);
        footRight.setTextColor(C_MUTED);
        footer.addView(footLeft);
        footer.addView(footRight);
        root.addView(footer);

        scroll.addView(root);
        setContentView(scroll);
        updateUi();

        handleLaunchIntent(getIntent());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleLaunchIntent(intent);
    }

    private void handleLaunchIntent(Intent intent) {
        // Auto-start & optional zero-touch loopback token pairing when launched via local ADB host.
        // Security hardening: never allow external Intents to force allow_lan=true or overwrite
        // the pairing token while LAN mode is active.
        if (intent == null || !intent.getBooleanExtra("auto_start", false)) {
            return;
        }
        boolean requestedLan = intent.hasExtra(CompanionForegroundService.EXTRA_ALLOW_LAN)
            && intent.getBooleanExtra(CompanionForegroundService.EXTRA_ALLOW_LAN, false);
        if (intent.hasExtra(CompanionForegroundService.EXTRA_ALLOW_LAN) && !requestedLan && lanSwitch != null) {
            lanSwitch.setChecked(false);
        }
        String presetToken = intent.getStringExtra(CompanionForegroundService.EXTRA_TOKEN);
        boolean tokenUpdated = false;
        boolean loopbackOnlyIntent = intent.hasExtra(CompanionForegroundService.EXTRA_ALLOW_LAN) && !requestedLan;
        boolean currentlyExposingLan = CompanionForegroundService.isRunning() && CompanionForegroundService.isAllowLan();
        if (loopbackOnlyIntent && !currentlyExposingLan && presetToken != null && presetToken.trim().length() >= 16) {
            CompanionForegroundService.setToken(this, presetToken.trim());
            tokenUpdated = true;
        }
        if (!CompanionForegroundService.isRunning() || tokenUpdated) {
            startCompanion();
        } else {
            updateUi();
        }
    }

    private LinearLayout.LayoutParams marginTopParams(int topDp) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT
        );
        lp.topMargin = dp(topDp);
        return lp;
    }

    private View buildHeroHeader() {
        LinearLayout hero = new LinearLayout(this);
        hero.setOrientation(LinearLayout.HORIZONTAL);
        hero.setGravity(Gravity.CENTER_VERTICAL);
        hero.setPadding(dp(12), dp(12), dp(12), dp(12));
        GradientDrawable bg = new GradientDrawable(
            GradientDrawable.Orientation.TL_BR,
            new int[] { C_SURFACE, C_ACCENT_SOFT }
        );
        bg.setCornerRadius(dp(12));
        bg.setStroke(dp(1), C_LINE);
        hero.setBackground(bg);

        ImageView logo = new ImageView(this);
        logo.setScaleType(ImageView.ScaleType.CENTER_CROP);
        logo.setBackground(boxDrawable(C_SURFACE, C_ACCENT_LINE, 10, 1));
        logo.setClipToOutline(true);
        try {
            logo.setImageDrawable(getApplicationInfo().loadIcon(getPackageManager()));
        } catch (Throwable ignored) { }
        LinearLayout.LayoutParams logoLp = new LinearLayout.LayoutParams(dp(42), dp(42));
        logoLp.rightMargin = dp(11);
        hero.addView(logo, logoLp);

        LinearLayout copy = new LinearLayout(this);
        copy.setOrientation(LinearLayout.VERTICAL);
        copy.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));

        LinearLayout titleLine = new LinearLayout(this);
        titleLine.setOrientation(LinearLayout.HORIZONTAL);
        titleLine.setGravity(Gravity.CENTER_VERTICAL);

        TextView title = new TextView(this);
        title.setText("Free New Desk 伴侣");
        title.setTextSize(17.5f);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setTextColor(C_TEXT);
        title.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        titleLine.addView(title);

        TextView apiPill = new TextView(this);
        apiPill.setText("API " + Build.VERSION.SDK_INT);
        apiPill.setTextSize(10.5f);
        apiPill.setTypeface(Typeface.DEFAULT_BOLD);
        apiPill.setTextColor(C_ACCENT_STRONG);
        apiPill.setPadding(dp(8), dp(3), dp(8), dp(3));
        apiPill.setBackground(boxDrawable(C_SURFACE, C_ACCENT_LINE, 99, 1));
        titleLine.addView(apiPill);

        TextView sub = new TextView(this);
        sub.setText("Android ART 代理服务 · 兼容 TVBox DEX/JAR 点播源");
        sub.setTextSize(11.5f);
        sub.setTextColor(C_MUTED);
        sub.setPadding(0, dp(3), 0, 0);

        copy.addView(titleLine);
        copy.addView(sub);
        hero.addView(copy);
        return hero;
    }

    private LinearLayout createCardShell(String titleText, View rightBadge) {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setBackground(boxDrawable(C_SURFACE, C_LINE, 12, 1));

        LinearLayout head = new LinearLayout(this);
        head.setOrientation(LinearLayout.HORIZONTAL);
        head.setGravity(Gravity.CENTER_VERTICAL);
        head.setPadding(dp(13), dp(10), dp(13), dp(10));

        TextView title = new TextView(this);
        title.setText(titleText);
        title.setTextSize(13.5f);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setTextColor(C_TEXT);
        title.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        head.addView(title);
        if (rightBadge != null) {
            head.addView(rightBadge);
        }
        card.addView(head);

        View divider = new View(this);
        divider.setBackgroundColor(C_LINE_SOFT);
        card.addView(divider, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(1)));
        return card;
    }

    private View buildServiceCard() {
        statusBadge = createBadgeView("● 服务未启动", C_WARN, C_WARN_BG, C_WARN_LINE);
        LinearLayout card = createCardShell("伴侣服务状态", statusBadge);

        LinearLayout body = new LinearLayout(this);
        body.setOrientation(LinearLayout.VERTICAL);
        body.setPadding(dp(13), dp(10), dp(13), dp(12));

        // 状态横条
        statusBanner = new LinearLayout(this);
        statusBanner.setOrientation(LinearLayout.VERTICAL);
        statusBanner.setPadding(dp(11), dp(9), dp(11), dp(9));
        statusBanner.setBackground(boxDrawable(C_WARN_BG, C_WARN_LINE, 9, 1));

        statusHeadline = new TextView(this);
        statusHeadline.setTextSize(13f);
        statusHeadline.setTypeface(Typeface.DEFAULT_BOLD);
        statusHeadline.setTextColor(C_TEXT);
        statusSubline = new TextView(this);
        statusSubline.setTextSize(11f);
        statusSubline.setTextColor(C_MUTED);
        statusSubline.setPadding(0, dp(2), 0, 0);
        statusBanner.addView(statusHeadline);
        statusBanner.addView(statusSubline);
        body.addView(statusBanner);

        // 3 列遥测格
        LinearLayout metricsRow = new LinearLayout(this);
        metricsRow.setOrientation(LinearLayout.HORIZONTAL);
        metricRpcVal = addMetricCell(metricsRow, "累计 RPC", true);
        metricJarVal = addMetricCell(metricsRow, "已缓存 JAR", true);
        metricSpiderVal = addMetricCell(metricsRow, "活跃爬虫", false);
        body.addView(metricsRow, marginTopParams(9));

        // 主次按钮对
        LinearLayout ctaRow = new LinearLayout(this);
        ctaRow.setOrientation(LinearLayout.HORIZONTAL);
        startBtn = createPillButton("启动伴侣服务", Color.WHITE, C_ACCENT, C_ACCENT, 38);
        startBtn.setOnClickListener(v -> startCompanion());
        LinearLayout.LayoutParams startLp = new LinearLayout.LayoutParams(0, dp(38), 1.35f);
        startLp.rightMargin = dp(8);
        ctaRow.addView(startBtn, startLp);

        stopBtn = createPillButton("停止服务", C_DANGER, C_DANGER_BG, C_DANGER_LINE, 38);
        stopBtn.setOnClickListener(v -> stopCompanion());
        ctaRow.addView(stopBtn, new LinearLayout.LayoutParams(0, dp(38), 1f));
        body.addView(ctaRow, marginTopParams(10));

        card.addView(body);
        return card;
    }

    private TextView addMetricCell(LinearLayout parent, String label, boolean rightGap) {
        LinearLayout cell = new LinearLayout(this);
        cell.setOrientation(LinearLayout.VERTICAL);
        cell.setPadding(dp(9), dp(8), dp(9), dp(8));
        cell.setBackground(boxDrawable(C_SURFACE_2, C_LINE_SOFT, 9, 1));

        TextView k = new TextView(this);
        k.setText(label);
        k.setTextSize(10.5f);
        k.setTextColor(C_MUTED);

        TextView v = new TextView(this);
        v.setText("0");
        v.setTextSize(16f);
        v.setTypeface(Typeface.DEFAULT_BOLD);
        v.setTextColor(C_TEXT);
        v.setPadding(0, dp(2), 0, 0);

        cell.addView(k);
        cell.addView(v);

        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        if (rightGap) lp.rightMargin = dp(7);
        parent.addView(cell, lp);
        return v;
    }

    private View buildConnectionCard() {
        connModeBadge = createBadgeView("Wi-Fi + ADB", C_ACCENT_STRONG, C_ACCENT_SOFT, C_ACCENT_LINE);
        LinearLayout card = createCardShell("桌面端连接与配对", connModeBadge);

        LinearLayout body = new LinearLayout(this);
        body.setOrientation(LinearLayout.VERTICAL);
        body.setPadding(dp(13), dp(10), dp(13), dp(12));

        // 局域网开关行
        LinearLayout lanRow = new LinearLayout(this);
        lanRow.setOrientation(LinearLayout.HORIZONTAL);
        lanRow.setGravity(Gravity.CENTER_VERTICAL);
        lanRow.setPadding(0, 0, 0, dp(9));

        LinearLayout lanCopy = new LinearLayout(this);
        lanCopy.setOrientation(LinearLayout.VERTICAL);
        lanCopy.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView lanTitle = new TextView(this);
        lanTitle.setText("允许同局域网 Wi-Fi 直连");
        lanTitle.setTextSize(12.5f);
        lanTitle.setTypeface(Typeface.DEFAULT_BOLD);
        lanTitle.setTextColor(C_TEXT);
        TextView lanDesc = new TextView(this);
        lanDesc.setText("关闭则仅允许 USB 或本机模拟器 ADB 转发");
        lanDesc.setTextSize(11f);
        lanDesc.setTextColor(C_MUTED);
        lanCopy.addView(lanTitle);
        lanCopy.addView(lanDesc);
        lanRow.addView(lanCopy);

        lanSwitch = new Switch(this);
        lanSwitch.setChecked(CompanionForegroundService.isAllowLan());
        lanSwitch.setOnCheckedChangeListener((btn, checked) -> {
            updateUi();
            if (CompanionForegroundService.isRunning()) {
                startCompanion();
            }
        });
        lanRow.addView(lanSwitch);
        body.addView(lanRow);

        View sep = new View(this);
        sep.setBackgroundColor(C_LINE_SOFT);
        body.addView(sep, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(1)));

        // 局域网地址槽
        lanBox = new LinearLayout(this);
        lanBox.setOrientation(LinearLayout.HORIZONTAL);
        lanBox.setGravity(Gravity.CENTER_VERTICAL);
        lanBox.setPadding(dp(10), dp(8), dp(10), dp(8));
        LinearLayout lanTextCol = new LinearLayout(this);
        lanTextCol.setOrientation(LinearLayout.VERTICAL);
        lanTextCol.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        lanLabel = new TextView(this);
        lanLabel.setTextSize(10.5f);
        lanLabel.setTextColor(C_MUTED);
        lanUrlView = new TextView(this);
        lanUrlView.setTextSize(12f);
        lanUrlView.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        lanUrlView.setTextColor(C_TEXT);
        lanUrlView.setSingleLine(true);
        lanUrlView.setEllipsize(TextUtils.TruncateAt.END);
        lanTextCol.addView(lanLabel);
        lanTextCol.addView(lanUrlView);
        lanBox.addView(lanTextCol);

        lanCopyBtn = createMiniButton("复制", C_ACCENT_STRONG, C_ACCENT_SOFT, C_ACCENT_LINE);
        lanCopyBtn.setOnClickListener(v -> {
            String ep = lanEndpoint();
            copyText("FND LAN Endpoint", ep, "已复制局域网地址: " + ep);
        });
        lanBox.addView(lanCopyBtn);
        body.addView(lanBox, marginTopParams(9));

        // ADB 地址槽
        adbBox = new LinearLayout(this);
        adbBox.setOrientation(LinearLayout.HORIZONTAL);
        adbBox.setGravity(Gravity.CENTER_VERTICAL);
        adbBox.setPadding(dp(10), dp(8), dp(10), dp(8));
        LinearLayout adbTextCol = new LinearLayout(this);
        adbTextCol.setOrientation(LinearLayout.VERTICAL);
        adbTextCol.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView adbLabel = new TextView(this);
        adbLabel.setText("USB / 模拟器 ADB 转发地址");
        adbLabel.setTextSize(10.5f);
        adbLabel.setTextColor(C_MUTED);
        adbUrlView = new TextView(this);
        adbUrlView.setText("http://127.0.0.1:" + SpiderProxyHttpServer.DEFAULT_PORT);
        adbUrlView.setTextSize(12f);
        adbUrlView.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        adbUrlView.setTextColor(C_TEXT);
        adbTextCol.addView(adbLabel);
        adbTextCol.addView(adbUrlView);
        adbBox.addView(adbTextCol);

        adbCopyBtn = createMiniButton("复制", C_TEXT, C_SURFACE, C_LINE);
        adbCopyBtn.setOnClickListener(v -> {
            String ep = "http://127.0.0.1:" + SpiderProxyHttpServer.DEFAULT_PORT;
            copyText("FND ADB Endpoint", ep, "已复制 ADB 地址: " + ep);
        });
        adbBox.addView(adbCopyBtn);
        body.addView(adbBox, marginTopParams(8));

        // 虚线配对令牌码槽
        LinearLayout tokenBox = new LinearLayout(this);
        tokenBox.setOrientation(LinearLayout.VERTICAL);
        tokenBox.setPadding(dp(10), dp(9), dp(10), dp(9));
        tokenBox.setBackground(dashedBoxDrawable(C_SURFACE_2, C_ACCENT_LINE, 9));

        TextView tokenLabel = new TextView(this);
        tokenLabel.setText("配对令牌（填入桌面端「设置 → Android 伴侣」）");
        tokenLabel.setTextSize(10.5f);
        tokenLabel.setTextColor(C_MUTED);
        tokenBox.addView(tokenLabel);

        LinearLayout tokenValRow = new LinearLayout(this);
        tokenValRow.setOrientation(LinearLayout.HORIZONTAL);
        tokenValRow.setGravity(Gravity.CENTER_VERTICAL);
        tokenValRow.setPadding(0, dp(6), 0, 0);

        tokenValueView = new TextView(this);
        tokenValueView.setTextSize(12.5f);
        tokenValueView.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        tokenValueView.setTextColor(C_ACCENT_STRONG);
        tokenValueView.setSingleLine(true);
        tokenValueView.setEllipsize(TextUtils.TruncateAt.MIDDLE);
        LinearLayout.LayoutParams tvLp = new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        tvLp.rightMargin = dp(8);
        tokenValRow.addView(tokenValueView, tvLp);

        TextView copyTokenBtn = createMiniButton("复制", C_ACCENT_STRONG, C_ACCENT_SOFT, C_ACCENT_LINE);
        copyTokenBtn.setOnClickListener(v -> copyText("FND Token", CompanionForegroundService.getToken(this), "已复制配对令牌"));
        LinearLayout.LayoutParams ctLp = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(28));
        ctLp.rightMargin = dp(6);
        tokenValRow.addView(copyTokenBtn, ctLp);

        TextView rotateBtn = createMiniButton("重置", C_DANGER, C_DANGER_BG, C_DANGER_LINE);
        rotateBtn.setOnClickListener(v -> confirmRotateToken());
        tokenValRow.addView(rotateBtn);

        tokenBox.addView(tokenValRow);
        body.addView(tokenBox, marginTopParams(8));

        card.addView(body);
        return card;
    }

    private View buildMaintenanceCard() {
        LinearLayout card = createCardShell("权限与运行维护", null);

        LinearLayout body = new LinearLayout(this);
        body.setOrientation(LinearLayout.VERTICAL);
        body.setPadding(dp(13), dp(8), dp(13), dp(10));

        // 第 1 行：后台悬浮窗权限
        LinearLayout overlayRow = new LinearLayout(this);
        overlayRow.setOrientation(LinearLayout.HORIZONTAL);
        overlayRow.setGravity(Gravity.CENTER_VERTICAL);
        overlayRow.setPadding(0, dp(4), 0, dp(9));

        LinearLayout overlayCopy = new LinearLayout(this);
        overlayCopy.setOrientation(LinearLayout.VERTICAL);
        overlayCopy.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView overlayTitle = new TextView(this);
        overlayTitle.setText("后台弹出配置窗口（悬浮窗）");
        overlayTitle.setTextSize(12.5f);
        overlayTitle.setTypeface(Typeface.DEFAULT_BOLD);
        overlayTitle.setTextColor(C_TEXT);
        overlaySubView = new TextView(this);
        overlaySubView.setTextSize(11f);
        overlaySubView.setTextColor(C_MUTED);
        overlayCopy.addView(overlayTitle);
        overlayCopy.addView(overlaySubView);
        overlayRow.addView(overlayCopy);

        overlayActionView = createMiniButton("去授权 →", C_ACCENT_STRONG, C_ACCENT_SOFT, C_ACCENT_LINE);
        overlayActionView.setOnClickListener(v -> openOverlayPermissionSettings());
        overlayRow.addView(overlayActionView);
        body.addView(overlayRow);

        View sep = new View(this);
        sep.setBackgroundColor(C_LINE_SOFT);
        body.addView(sep, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(1)));

        // 第 2 行：清空 JAR 缓存
        LinearLayout cacheRow = new LinearLayout(this);
        cacheRow.setOrientation(LinearLayout.HORIZONTAL);
        cacheRow.setGravity(Gravity.CENTER_VERTICAL);
        cacheRow.setPadding(0, dp(9), 0, dp(2));

        LinearLayout cacheCopy = new LinearLayout(this);
        cacheCopy.setOrientation(LinearLayout.VERTICAL);
        cacheCopy.setLayoutParams(new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        TextView cacheTitle = new TextView(this);
        cacheTitle.setText("已下载 DEX / JAR 缓存");
        cacheTitle.setTextSize(12.5f);
        cacheTitle.setTypeface(Typeface.DEFAULT_BOLD);
        cacheTitle.setTextColor(C_TEXT);
        cacheSubView = new TextView(this);
        cacheSubView.setTextSize(11f);
        cacheSubView.setTextColor(C_MUTED);
        cacheCopy.addView(cacheTitle);
        cacheCopy.addView(cacheSubView);
        cacheRow.addView(cacheCopy);

        clearCacheBtn = createMiniButton("清空缓存", C_DANGER, C_DANGER_BG, C_DANGER_LINE);
        clearCacheBtn.setOnClickListener(v -> {
            Intent i = new Intent(this, CompanionForegroundService.class);
            i.setAction(CompanionForegroundService.ACTION_CLEAR_CACHE);
            startService(i);
            Toast.makeText(this, "已清理 DEX / JAR 缓存", Toast.LENGTH_SHORT).show();
            uiHandler.postDelayed(this::updateUi, 200);
        });
        cacheRow.addView(clearCacheBtn);
        body.addView(cacheRow);

        card.addView(body);
        return card;
    }

    private TextView createBadgeView(String text, int fg, int bg, int border) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextSize(11f);
        tv.setTypeface(Typeface.DEFAULT_BOLD);
        tv.setTextColor(fg);
        tv.setPadding(dp(8), dp(3), dp(8), dp(3));
        tv.setBackground(boxDrawable(bg, border, 6, 1));
        return tv;
    }

    private TextView createPillButton(String text, int fg, int bg, int border, int heightDp) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextSize(13f);
        tv.setTypeface(Typeface.DEFAULT_BOLD);
        tv.setTextColor(fg);
        tv.setGravity(Gravity.CENTER);
        tv.setMinHeight(dp(heightDp));
        tv.setPadding(dp(12), dp(8), dp(12), dp(8));
        tv.setBackground(boxDrawable(bg, border, 9, 1));
        tv.setClickable(true);
        tv.setFocusable(true);
        return tv;
    }

    private TextView createMiniButton(String text, int fg, int bg, int border) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextSize(11.5f);
        tv.setTypeface(Typeface.DEFAULT_BOLD);
        tv.setTextColor(fg);
        tv.setGravity(Gravity.CENTER);
        tv.setMinHeight(dp(28));
        tv.setPadding(dp(10), dp(4), dp(10), dp(4));
        tv.setBackground(boxDrawable(bg, border, 7, 1));
        tv.setClickable(true);
        tv.setFocusable(true);
        return tv;
    }

    private void confirmRotateToken() {
        new AlertDialog.Builder(this)
            .setTitle("重置配对令牌？")
            .setMessage("重置后将立即生成全新配对令牌，并吊销所有正在使用旧令牌连接的 Windows 桌面端会话。\n\n操作后请将新令牌复制到桌面端「设置 → Android 伴侣」并点击“保存并测试连接”。")
            .setNegativeButton("取消", null)
            .setPositiveButton("确认重置", (dialog, which) -> {
                CompanionForegroundService.rotateToken(this);
                if (CompanionForegroundService.isRunning()) startCompanion();
                else updateUi();
                Toast.makeText(this, "已生成新的配对令牌", Toast.LENGTH_SHORT).show();
            })
            .show();
    }

    private void startCompanion() {
        Intent intent = new Intent(this, CompanionForegroundService.class);
        intent.setAction(CompanionForegroundService.ACTION_START);
        intent.putExtra(CompanionForegroundService.EXTRA_ALLOW_LAN, lanSwitch.isChecked());
        intent.putExtra(CompanionForegroundService.EXTRA_TOKEN, CompanionForegroundService.getToken(this));
        if (Build.VERSION.SDK_INT >= 26) {
            startForegroundService(intent);
        } else {
            startService(intent);
        }
        uiHandler.postDelayed(this::updateUi, 350);
    }

    private void stopCompanion() {
        Intent intent = new Intent(this, CompanionForegroundService.class);
        intent.setAction(CompanionForegroundService.ACTION_STOP);
        startService(intent);
        uiHandler.postDelayed(this::updateUi, 250);
    }

    private void openOverlayPermissionSettings() {
        try {
            Intent intent = new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:" + getPackageName()));
            startActivity(intent);
        } catch (Throwable err) {
            Toast.makeText(this, "请在系统设置中允许本应用“显示在其他应用上层”", Toast.LENGTH_LONG).show();
        }
    }

    private void copyText(String label, String value, String toastMsg) {
        ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        if (cm != null) {
            cm.setPrimaryClip(ClipData.newPlainText(label, value));
            Toast.makeText(this, toastMsg, Toast.LENGTH_SHORT).show();
        }
    }

    private String lanEndpoint() {
        List<String> ips = detectLanIpv4s();
        if (!ips.isEmpty()) {
            return "http://" + ips.get(0) + ":" + SpiderProxyHttpServer.DEFAULT_PORT;
        }
        return "http://127.0.0.1:" + SpiderProxyHttpServer.DEFAULT_PORT;
    }

    private void updateUi() {
        boolean running = CompanionForegroundService.isRunning();
        boolean lanOn = lanSwitch != null && lanSwitch.isChecked();
        List<String> ips = detectLanIpv4s();
        String lanUrl = ips.isEmpty() ? "未检测到局域网 IPv4" : ("http://" + ips.get(0) + ":" + SpiderProxyHttpServer.DEFAULT_PORT);

        // 服务状态卡
        if (running) {
            statusBadge.setText("● 运行中 · 前台保活");
            statusBadge.setTextColor(C_GOOD);
            statusBadge.setBackground(boxDrawable(C_GOOD_BG, C_GOOD_LINE, 6, 1));
            statusBanner.setBackground(boxDrawable(C_GOOD_BG, C_GOOD_LINE, 9, 1));
            statusHeadline.setText("已监听端口 " + SpiderProxyHttpServer.DEFAULT_PORT + (lanOn ? "（局域网 + ADB）" : "（仅 ADB 本地）"));
            String last = CompanionForegroundService.getLastStatus();
            statusSubline.setText("运行状态：" + (last != null && !last.isEmpty() ? last : "已就绪，等待桌面端连接"));
            startBtn.setText("重启伴侣服务");
            stopBtn.setAlpha(1f);
            stopBtn.setEnabled(true);
        } else {
            statusBadge.setText("● 服务未启动");
            statusBadge.setTextColor(C_WARN);
            statusBadge.setBackground(boxDrawable(C_WARN_BG, C_WARN_LINE, 6, 1));
            statusBanner.setBackground(boxDrawable(C_WARN_BG, C_WARN_LINE, 9, 1));
            statusHeadline.setText("点击下方启动后即可与桌面端配对");
            statusSubline.setText("提示：支持通过 ADB --ez auto_start true 自动拉起");
            startBtn.setText("启动伴侣服务");
            stopBtn.setAlpha(0.45f);
            stopBtn.setEnabled(false);
        }

        int reqCount = CompanionForegroundService.getRequestCount();
        int jarCount = CompanionForegroundService.getLoadedJarCount();
        int spiderCount = CompanionForegroundService.getActiveSpiderCount();
        metricRpcVal.setText(String.valueOf(reqCount));
        metricJarVal.setText(String.valueOf(jarCount));
        metricSpiderVal.setText(String.valueOf(spiderCount));

        // 连接与配对卡
        connModeBadge.setText(lanOn ? "Wi-Fi + ADB" : "仅 USB / ADB");
        lanBox.setBackground(boxDrawable(lanOn ? C_ACCENT_SOFT : C_SURFACE_2, lanOn ? C_ACCENT_LINE : C_LINE_SOFT, 9, 1));
        lanLabel.setText(lanOn ? "局域网 Wi-Fi 地址 · 推荐填入桌面端" : "局域网 Wi-Fi 地址（开启上方开关后可用）");
        lanUrlView.setText(lanUrl);
        lanUrlView.setAlpha(lanOn ? 1f : 0.45f);
        lanCopyBtn.setAlpha(lanOn ? 1f : 0.45f);
        lanCopyBtn.setEnabled(lanOn && !ips.isEmpty());

        adbBox.setBackground(boxDrawable(lanOn ? C_SURFACE_2 : C_ACCENT_SOFT, lanOn ? C_LINE_SOFT : C_ACCENT_LINE, 9, 1));
        adbCopyBtn.setTextColor(lanOn ? C_TEXT : C_ACCENT_STRONG);
        adbCopyBtn.setBackground(boxDrawable(lanOn ? C_SURFACE : C_ACCENT_SOFT, lanOn ? C_LINE : C_ACCENT_LINE, 7, 1));

        tokenValueView.setText(CompanionForegroundService.getToken(this));

        // 权限与维护卡
        boolean overlayGranted = Build.VERSION.SDK_INT < 23 || Settings.canDrawOverlays(this);
        if (overlayGranted) {
            overlaySubView.setText("切回后台时仍可响应桌面端远程配置弹窗");
            overlayActionView.setText("✓ 已授权");
            overlayActionView.setTextColor(C_GOOD);
            overlayActionView.setBackground(boxDrawable(C_GOOD_BG, C_GOOD_LINE, 6, 1));
        } else {
            overlaySubView.setText("未授权时切回桌面将无法自动弹出爬虫配置窗");
            overlayActionView.setText("去授权 →");
            overlayActionView.setTextColor(C_ACCENT_STRONG);
            overlayActionView.setBackground(boxDrawable(C_ACCENT_SOFT, C_ACCENT_LINE, 7, 1));
        }

        cacheSubView.setText(jarCount > 0 ? ("当前已加载 " + jarCount + " 个 DEX/JAR 缓存") : "当前暂无缓存文件");
        clearCacheBtn.setAlpha(jarCount > 0 ? 1f : 0.55f);
    }

    private static List<String> detectLanIpv4s() {
        List<String> out = new ArrayList<>();
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            while (ifaces != null && ifaces.hasMoreElements()) {
                NetworkInterface nif = ifaces.nextElement();
                if (!nif.isUp() || nif.isLoopback()) continue;
                Enumeration<InetAddress> addrs = nif.getInetAddresses();
                while (addrs.hasMoreElements()) {
                    InetAddress a = addrs.nextElement();
                    if (a instanceof Inet4Address && !a.isLoopbackAddress() && a.isSiteLocalAddress()) {
                        out.add(a.getHostAddress());
                    }
                }
            }
        } catch (Exception ignored) { }
        return out;
    }

    @Override protected void onResume() {
        super.onResume();
        activeRef = new java.lang.ref.WeakReference<>(this);
        resumedFlag = true;
        uiHandler.post(refreshTask);
    }

    @Override protected void onPause() {
        resumedFlag = false;
        uiHandler.removeCallbacks(refreshTask);
        super.onPause();
    }

    @Override protected void onDestroy() {
        Activity cur = activeRef != null ? activeRef.get() : null;
        if (cur == this) {
            resumedFlag = false;
            activeRef = new java.lang.ref.WeakReference<>(null);
        }
        super.onDestroy();
    }
}
