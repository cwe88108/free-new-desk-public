package com.github.catvod.crawler;

import android.util.Log;

public final class SpiderDebug {
    private static final String TAG = "FndSpider";
    public static void log(Throwable th) {
        if (th != null) Log.w(TAG, th);
    }
    public static void log(String msg) {
        if (msg != null) Log.d(TAG, msg);
    }
}
