package org.freenewdesk.companion;

import android.app.*;
import android.content.*;
import android.content.pm.ServiceInfo;
import android.os.*;
import java.security.SecureRandom;
import java.util.Base64;

/**
 * Foreground service hosting SpiderProxyHttpServer so the companion stays alive
 * while switched to background or screen-off on Android devices/emulators.
 */
public final class CompanionForegroundService extends Service {
    static final String ACTION_START = "org.freenewdesk.companion.START";
    static final String ACTION_STOP = "org.freenewdesk.companion.STOP";
    static final String ACTION_CLEAR_CACHE = "org.freenewdesk.companion.CLEAR_CACHE";
    static final String EXTRA_ALLOW_LAN = "allow_lan";
    static final String EXTRA_TOKEN = "token";
    private static final String CHANNEL_ID = "fnd_companion_channel";
    private static final int NOTIFY_ID = 18765;
    private static final String PREFS = "fnd_companion_prefs";

    private static volatile SpiderProxyHttpServer activeServer;
    private static volatile String activeToken = "";
    private static volatile boolean activeLan = true;

    static boolean isRunning() { return activeServer != null; }
    static String getToken(Context ctx) {
        if (activeToken != null && !activeToken.isEmpty()) return activeToken;
        SharedPreferences sp = ctx.getSharedPreferences(PREFS, MODE_PRIVATE);
        String saved = sp.getString("token", "");
        if (saved == null || saved.length() < 16) {
            saved = generateToken();
            sp.edit().putString("token", saved).apply();
        }
        activeToken = saved;
        return saved;
    }
    static String rotateToken(Context ctx) {
        String next = generateToken();
        ctx.getSharedPreferences(PREFS, MODE_PRIVATE).edit().putString("token", next).apply();
        activeToken = next;
        return next;
    }
    static void setToken(Context ctx, String next) {
        if (next == null || next.trim().length() < 16) return;
        String clean = next.trim();
        ctx.getSharedPreferences(PREFS, MODE_PRIVATE).edit().putString("token", clean).apply();
        activeToken = clean;
    }
    static boolean isAllowLan() { return activeLan; }
    static int getRequestCount() { return activeServer != null ? activeServer.getRequestCount() : 0; }
    static int getLoadedJarCount() { return activeServer != null ? activeServer.getLoadedJarCount() : 0; }
    static int getActiveSpiderCount() { return activeServer != null ? activeServer.getActiveSpiderCount() : 0; }
    static String getLastStatus() { return activeServer != null ? activeServer.getLastStatus() : "服务未启动"; }

    @Override public void onCreate() {
        super.onCreate();
        ensureChannel();
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent != null ? intent.getAction() : ACTION_START;
        if (ACTION_STOP.equals(action)) {
            stopServer();
            stopForeground(true);
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_CLEAR_CACHE.equals(action)) {
            if (activeServer != null) activeServer.clearCache();
            return START_STICKY;
        }
        boolean allowLan = intent == null || intent.getBooleanExtra(EXTRA_ALLOW_LAN, true);
        String token = intent != null && intent.hasExtra(EXTRA_TOKEN)
            ? intent.getStringExtra(EXTRA_TOKEN)
            : getToken(this);
        if (token == null || token.isEmpty()) token = getToken(this);
        activeToken = token;
        activeLan = allowLan;

        Notification notification = buildNotification(allowLan);
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFY_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(NOTIFY_ID, notification);
        }

        stopServer();
        try {
            SpiderProxyHttpServer server = new SpiderProxyHttpServer(this, token, allowLan, SpiderProxyHttpServer.DEFAULT_PORT);
            server.start();
            activeServer = server;
        } catch (Exception e) {
            stopForeground(true);
            stopSelf();
            return START_NOT_STICKY;
        }
        return START_STICKY;
    }

    private void stopServer() {
        SpiderProxyHttpServer s = activeServer;
        activeServer = null;
        if (s != null) s.close();
    }

    @Override public void onDestroy() {
        stopServer();
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent intent) { return null; }

    private void ensureChannel() {
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationManager nm = getSystemService(NotificationManager.class);
            if (nm != null && nm.getNotificationChannel(CHANNEL_ID) == null) {
                NotificationChannel ch = new NotificationChannel(CHANNEL_ID, "Free New Desk 伴侣服务", NotificationManager.IMPORTANCE_LOW);
                nm.createNotificationChannel(ch);
            }
        }
    }

    private Notification buildNotification(boolean allowLan) {
        Intent openIntent = new Intent(this, MainActivity.class);
        PendingIntent pi = PendingIntent.getActivity(this, 0, openIntent, PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder builder = Build.VERSION.SDK_INT >= 26
            ? new Notification.Builder(this, CHANNEL_ID)
            : new Notification.Builder(this);
        return builder
            .setContentTitle("Free New Desk 伴侣运行中")
            .setContentText((allowLan ? "局域网 + ADB" : "仅本机 ADB") + " · 端口 " + SpiderProxyHttpServer.DEFAULT_PORT)
            .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
            .setContentIntent(pi)
            .setOngoing(true)
            .build();
    }

    private static String generateToken() {
        byte[] bytes = new byte[24];
        new SecureRandom().nextBytes(bytes);
        return Base64.getUrlEncoder().withoutPadding().encodeToString(bytes);
    }
}
